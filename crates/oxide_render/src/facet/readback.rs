//! GPU readback of the Facet counters (and, with streaming, of the
//! page requests): copy into a staging buffer at the end of the frame, map
//! after submission, result a few frames later. Never blocks.

use std::sync::{Arc, Mutex};

use bevy::prelude::*;
use bevy::render::render_resource::{Buffer, BufferDescriptor, BufferUsages, MapMode, PollType};
use bevy::render::renderer::{RenderContext, RenderDevice};

/// State of a staging buffer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Free,
    /// Copy recorded in this frame: it must be mapped after submission.
    Copied,
    /// Waiting for the mapping.
    Mapping,
}

struct Slot {
    buffer: Buffer,
    state: State,
    result: Arc<Mutex<Option<Vec<u8>>>>,
}

/// A ring of staging buffers of the same size.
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

    /// Records the copies into a free buffer, if there is one. `copy` receives the
    /// destination buffer.
    pub(crate) fn copy(&mut self, ctx: &mut RenderContext, copy: impl FnOnce(&mut RenderContext, &Buffer)) -> bool {
        let Some(slot) = self.slots.iter_mut().find(|s| s.state == State::Free) else {
            return false;
        };
        copy(ctx, &slot.buffer);
        slot.state = State::Copied;
        true
    }

    /// After submission of the frame: starts the mappings and returns the results
    /// that arrived (oldest first).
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
