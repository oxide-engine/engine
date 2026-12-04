//! Tiene la finestra di gioco allineata al pannello viewport dell'editor,
//! anche quando il pannello passa da una finestra all'altra.

use crate::brp::BrpClient;
use gpui::{Bounds, Pixels};
use oxide_protocol::{ViewportAttach, ViewportBounds};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

enum Message {
    State(ViewportAttach),
    /// Il gioco è stato riavviato: nuovo client, e lo stato va rimandato.
    Client(Option<Arc<BrpClient>>),
}

/// Riceve lo stato voluto del viewport (finestra ospite, posizione,
/// visibilità) e lo inoltra al gioco da un thread dedicato, così il disegno
/// dell'interfaccia non aspetta mai la rete.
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
                    // Con un invio fallito in sospeso (il gioco non è ancora
                    // pronto) si riprova a intervalli; altrimenti si aspetta.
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
                    // Durante un resize arrivano molti valori: conta solo l'ultimo.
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
            .expect("impossibile avviare il thread del viewport");
        Self { last, sender }
    }

    pub fn set_client(&self, client: Option<Arc<BrpClient>>) {
        let _ = self.sender.send(Message::Client(client));
    }

    /// Da chiamare a ogni disegno del pannello viewport.
    /// `clip_bottom`: dove comincia, in coordinate della finestra, qualcosa
    /// dell'editor disegnato sopra il viewport (il cassetto dell'Output Log).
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
        // In un'istruzione a sé: `send` riprende lo stesso lucchetto.
        let holes = self.last.lock().unwrap().as_ref().map(|last| last.holes.clone()).unwrap_or_default();
        self.send(ViewportAttach { parent_hwnd, bounds, visible, clip_height, holes });
    }

    /// I rettangoli della finestra `parent_hwnd`, in coordinate sue, dove
    /// l'editor disegna sopra il gioco.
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

    /// Nasconde la finestra di gioco lasciandola dov'è (scheda non visibile,
    /// pannello chiuso).
    pub fn hide(&self) {
        let last = self.last.lock().unwrap().clone();
        if let Some(state) = last {
            self.send(ViewportAttach { visible: false, ..state });
        }
    }

    /// Chiede al gioco di agganciarsi a `parent_hwnd`, nascosto. Serve prima
    /// di chiudere la finestra che lo ospita: solo il gioco può spostare la
    /// propria finestra.
    pub fn park(&self, parent_hwnd: isize) {
        let bounds = self.last.lock().unwrap().as_ref().map(|state| state.bounds).unwrap_or_default();
        self.send(ViewportAttach {
            parent_hwnd,
            bounds,
            visible: false,
            clip_height: None,
            holes: Vec::new(),
        });
    }

    fn send(&self, state: ViewportAttach) {
        let mut last = self.last.lock().unwrap();
        if last.as_ref() != Some(&state) {
            *last = Some(state.clone());
            // Fallisce solo se il thread è morto: non c'è nulla da recuperare qui.
            let _ = self.sender.send(Message::State(state));
        }
    }
}
