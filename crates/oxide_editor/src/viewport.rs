//! Tiene la finestra di gioco allineata al pannello viewport dell'editor.

use crate::brp::BrpClient;
use gpui::{Bounds, Pixels};
use oxide_protocol::ViewportBounds;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Riceve i bounds a ogni layout e li inoltra al gioco da un thread dedicato,
/// così il disegno dell'interfaccia non aspetta mai la rete.
#[derive(Clone)]
pub struct ViewportSync {
    last: Arc<Mutex<Option<ViewportBounds>>>,
    sender: Sender<ViewportBounds>,
}

impl ViewportSync {
    pub fn new(client: Arc<BrpClient>) -> Self {
        let (sender, receiver) = mpsc::channel::<ViewportBounds>();
        thread::Builder::new()
            .name("oxide-viewport-sync".into())
            .spawn(move || {
                let mut pending: Option<ViewportBounds> = None;
                loop {
                    // Con un invio fallito in sospeso (il gioco non è ancora
                    // pronto) si riprova a intervalli; altrimenti si aspetta.
                    let received = match pending {
                        Some(_) => receiver.recv_timeout(Duration::from_millis(100)),
                        None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    };
                    match received {
                        Ok(bounds) => pending = Some(bounds),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    // Durante un resize arrivano molti valori: conta solo l'ultimo.
                    while let Ok(bounds) = receiver.try_recv() {
                        pending = Some(bounds);
                    }
                    if let Some(bounds) = pending
                        && client.set_viewport_bounds(bounds).is_ok()
                    {
                        pending = None;
                    }
                }
            })
            .expect("impossibile avviare il thread del viewport");
        Self {
            last: Arc::new(Mutex::new(None)),
            sender,
        }
    }

    /// Da chiamare a ogni layout del pannello viewport.
    pub fn update(&self, bounds: Bounds<Pixels>, scale_factor: f32) {
        let physical = |value: Pixels| (f32::from(value) * scale_factor).round();
        let bounds = ViewportBounds {
            x: physical(bounds.origin.x) as i32,
            y: physical(bounds.origin.y) as i32,
            width: physical(bounds.size.width).max(1.0) as u32,
            height: physical(bounds.size.height).max(1.0) as u32,
        };
        let mut last = self.last.lock().unwrap();
        if *last != Some(bounds) {
            *last = Some(bounds);
            // Fallisce solo se il thread è morto: non c'è nulla da recuperare qui.
            let _ = self.sender.send(bounds);
        }
    }
}
