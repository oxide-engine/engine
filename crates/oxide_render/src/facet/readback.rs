//! Lettura dalla GPU dei contatori di Facet (e, con lo streaming, delle
//! richieste di pagine): copia in un buffer di staging a fine frame, mappa
//! dopo l'invio, risultato qualche frame dopo. Non blocca mai.

use std::sync::{Arc, Mutex};

use bevy::prelude::*;
use bevy::render::render_resource::{Buffer, BufferDescriptor, BufferUsages, MapMode, PollType};
use bevy::render::renderer::{RenderContext, RenderDevice};

/// Stato di un buffer di staging.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Free,
    /// Copia registrata in questo frame: va mappata dopo l'invio.
    Copied,
    /// In attesa della mappatura.
    Mapping,
}

struct Slot {
    buffer: Buffer,
    state: State,
    result: Arc<Mutex<Option<Vec<u8>>>>,
}

/// Un anello di buffer di staging della stessa dimensione.
pub(crate) struct ReadbackRing {
    slots: Vec<Slot>,
    size: u64,
}

impl ReadbackRing {
    pub(crate) fn new(device: &RenderDevice, label: &'static str, size: u64, count: usize) -> Self {
        let slots = (0..count)
            .map(|_| Slot {
                buffer: device.create_buffer(&BufferDescriptor {
                    label: Some(label),
                    size,
                    usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                state: State::Free,
                result: Arc::default(),
            })
            .collect();
        Self { slots, size }
    }

    /// Registra le copie in un buffer libero, se c'è. `copy` riceve il buffer
    /// di destinazione.
    pub(crate) fn copy(&mut self, ctx: &mut RenderContext, copy: impl FnOnce(&mut RenderContext, &Buffer)) -> bool {
        let Some(slot) = self.slots.iter_mut().find(|s| s.state == State::Free) else {
            return false;
        };
        copy(ctx, &slot.buffer);
        slot.state = State::Copied;
        true
    }

    /// Dopo l'invio del frame: avvia le mappature e restituisce i risultati
    /// arrivati (dal più vecchio).
    pub(crate) fn poll(&mut self, device: &RenderDevice) -> Vec<Vec<u8>> {
        let _ = device.poll(PollType::Poll);
        let mut ready = Vec::new();
        for slot in &mut self.slots {
            match slot.state {
                State::Copied => {
                    let buffer = slot.buffer.clone();
                    let result = slot.result.clone();
                    let size = self.size;
                    slot.buffer.slice(..).map_async(MapMode::Read, move |outcome| {
                        let bytes = match outcome {
                            Ok(()) => {
                                let bytes = match buffer.slice(..size).get_mapped_range() {
                                    Ok(range) => range.to_vec(),
                                    Err(_) => Vec::new(),
                                };
                                buffer.unmap();
                                bytes
                            }
                            Err(_) => Vec::new(),
                        };
                        *result.lock().unwrap() = Some(bytes);
                    });
                    slot.state = State::Mapping;
                }
                State::Mapping => {
                    if let Some(bytes) = slot.result.lock().unwrap().take() {
                        if !bytes.is_empty() {
                            ready.push(bytes);
                        }
                        slot.state = State::Free;
                    }
                }
                State::Free => {}
            }
        }
        ready
    }
}
