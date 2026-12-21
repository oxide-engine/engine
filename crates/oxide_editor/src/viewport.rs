//! Keeps the game window aligned with the editor viewport panel,
//! even when the panel moves from one window to another.

use crate::brp::BrpClient;
use gpui::{Bounds, Pixels};
use oxide_protocol::{ViewportAttach, ViewportBounds};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

enum Message {
    State(ViewportAttach),
    /// The game was restarted: new client, and the state must be sent again.
    Client(Option<Arc<BrpClient>>),
}

/// Receives the wanted state of the viewport (host window, position,
/// visibility) and forwards it to the game from a dedicated thread, so the drawing
/// of the interface never waits for the network.
#[derive(Clone)]
pub struct ViewportSync {
    last: Arc<Mutex<Option<ViewportAttach>>>,
    sender: Sender<Message>,
}

impl ViewportSync {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::channel::<Message>();
        let last = Arc::new(Mutex::new(None::<ViewportAttach>));
        let thread_last = last.clone();
        thread::Builder::new()
            .name("oxide-viewport-sync".into())
            .spawn(move || {
                let mut client: Option<Arc<BrpClient>> = None;
                let mut pending: Option<ViewportAttach> = None;
                loop {
                    // With a failed send pending (the game is not yet
                    // ready) it is retried at intervals; otherwise it waits.
                    let received = match &pending {
                        Some(_) => receiver.recv_timeout(Duration::from_millis(100)),
                        None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    };
                    match received {
                        Ok(Message::State(state)) => pending = Some(state),
                        Ok(Message::Client(new_client)) => {
                            client = new_client;
                            pending = thread_last.lock().unwrap().clone();
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    // During a resize many values arrive: only the last counts.
                    while let Ok(message) = receiver.try_recv() {
                        match message {
                            Message::State(state) => pending = Some(state),
                            Message::Client(new_client) => {
                                client = new_client;
                                pending = thread_last.lock().unwrap().clone();
                            }
                        }
                    }
                    if let (Some(state), Some(client)) = (&pending, &client)
                        && client.attach_viewport(state.clone()).is_ok()
                    {
                        pending = None;
                    }
                }
            })
            .expect("cannot start the viewport thread");
        Self { last, sender }
    }

    pub fn set_client(&self, client: Option<Arc<BrpClient>>) {
        let _ = self.sender.send(Message::Client(client));
    }

    /// To call at every draw of the viewport panel.
    /// `clip_bottom`: where something of the editor drawn over the viewport
    /// begins, in window coordinates (the Output Log drawer).
    pub fn update(
        &self,
        parent_hwnd: isize,
        bounds: Bounds<Pixels>,
        scale_factor: f32,
        visible: bool,
        clip_bottom: Option<Pixels>,
    ) {
        let physical = |value: Pixels| (f32::from(value) * scale_factor).round();
        let bounds = ViewportBounds {
            x: physical(bounds.origin.x) as i32,
            y: physical(bounds.origin.y) as i32,
            width: physical(bounds.size.width).max(1.0) as u32,
            height: physical(bounds.size.height).max(1.0) as u32,
        };
        let clip_height = clip_bottom.map(|bottom| physical(bottom).max(0.0) as i32 - bounds.y).filter(|height| *height < bounds.height as i32).map(|height| height.max(0) as u32);
        // In a statement of its own: `send` takes the same lock again.
        let holes = self.last.lock().unwrap().as_ref().map(|last| last.holes.clone()).unwrap_or_default();
        let drop_point = self.last.lock().unwrap().as_ref().and_then(|last| last.drop_point);
        self.send(ViewportAttach { parent_hwnd, bounds, visible, clip_height, holes, drop_point });
    }

    /// The rectangles of the `parent_hwnd` window, in its coordinates, where
    /// the editor draws over the game.
    pub fn set_holes(&self, parent_hwnd: isize, holes: Vec<Bounds<Pixels>>, scale_factor: f32) {
        let last = self.last.lock().unwrap().clone();
        let Some(state) = last.filter(|last| last.parent_hwnd == parent_hwnd) else { return };
        let physical = |value: Pixels| (f32::from(value) * scale_factor).round() as i32;
        let holes = holes
            .into_iter()
            .map(|hole| {
                let (x, y) = (physical(hole.left()), physical(hole.top()));
                [x - state.bounds.x, y - state.bounds.y, physical(hole.right()) - x, physical(hole.bottom()) - y]
            })
            .collect();
        self.send(ViewportAttach { holes, ..state });
    }

    /// Where a dragged material would land (physical pixels from the corner of
    /// the viewport), `None` when no material is over it: the game outlines
    /// the mesh under that point.
    pub fn set_drop_point(&self, drop_point: Option<[f32; 2]>) {
        let drop_point = drop_point.map(|[x, y]| [x.round() as i32, y.round() as i32]);
        let last = self.last.lock().unwrap().clone();
        let Some(state) = last.filter(|last| last.drop_point != drop_point) else { return };
        self.send(ViewportAttach { drop_point, ..state });
    }

    /// Hides the game window leaving it where it is (tab not visible,
    /// panel closed).
    pub fn hide(&self) {
        let last = self.last.lock().unwrap().clone();
        if let Some(state) = last {
            self.send(ViewportAttach { visible: false, ..state });
        }
    }

    /// Asks the game to attach to `parent_hwnd`, hidden. Needed before
    /// closing the window that hosts it: only the game can move its
    /// own window.
    pub fn park(&self, parent_hwnd: isize) {
        let bounds = self.last.lock().unwrap().as_ref().map(|state| state.bounds).unwrap_or_default();
        self.send(ViewportAttach {
            parent_hwnd,
            bounds,
            visible: false,
            clip_height: None,
            holes: Vec::new(),
            drop_point: None,
        });
    }

    fn send(&self, state: ViewportAttach) {
        let mut last = self.last.lock().unwrap();
        if last.as_ref() != Some(&state) {
            *last = Some(state.clone());
            // It fails only if the thread is dead: there is nothing to recover here.
            let _ = self.sender.send(Message::State(state));
        }
    }
}
