//! The pages the shaders would like, back from the GPU without blocking it.
//!
//! The buffer has the number of requests, their list, and a bit for each page of the table:
//! a shader adds a page to the list only if it is the one that turns its bit on, so a page
//! that fills the screen is written once. It is cleared at every frame, and the list comes
//! back a few frames later.

use bevy::render::render_resource::{Buffer, BufferDescriptor, BufferUsages};
use bevy::render::renderer::{RenderContext, RenderDevice};

use crate::facet::ReadbackRing;

/// Requests a frame can hold (`REQUEST_CAPACITY` in the shaders). The ones beyond are asked
/// again at the next frame.
pub(crate) const REQUEST_CAPACITY: u32 = 8191;
/// Words before the bits: the count and the list.
const LIST_WORDS: u64 = REQUEST_CAPACITY as u64 + 1;

pub(crate) struct Requests {
    pub(crate) buffer: Buffer,
    /// Pages of the table the bits are for.
    pages: u32,
    ring: ReadbackRing,
}

impl Requests {
    pub(crate) fn new(device: &RenderDevice, label: &'static str, pages: u32) -> Self {
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some(label),
            size: (LIST_WORDS + u64::from(pages.div_ceil(32).max(1))) * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { buffer, pages, ring: ReadbackRing::new(device, label, LIST_WORDS * 4, 3) }
    }

    /// Whether it has a bit for every page of a table of `pages` words.
    pub(crate) fn holds(&self, pages: u32) -> bool {
        pages <= self.pages
    }

    /// Before the first shader that asks.
    pub(crate) fn clear(&self, ctx: &mut RenderContext) {
        ctx.command_encoder().clear_buffer(&self.buffer, 0, None);
    }

    /// After the last shader that asks.
    pub(crate) fn copy(&mut self, ctx: &mut RenderContext) {
        let buffer = &self.buffer;
        self.ring.copy(ctx, |ctx, to| ctx.command_encoder().copy_buffer_to_buffer(buffer, 0, to, 0, Some(LIST_WORDS * 4)));
    }

    /// The requests that arrived since the last call.
    pub(crate) fn read(&mut self, device: &RenderDevice) -> Vec<u32> {
        let mut all = Vec::new();
        for bytes in self.ring.poll(device) {
            all.extend(requests_of(&bytemuck::pod_collect_to_vec::<u8, u32>(&bytes)));
        }
        all
    }
}

fn requests_of(words: &[u32]) -> &[u32] {
    let Some((&count, list)) = words.split_first() else { return &[] };
    &list[..(count as usize).min(list.len())]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_requests_that_fit_are_read() {
        assert_eq!(requests_of(&[]), &[] as &[u32]);
        assert_eq!(requests_of(&[0, 7, 7]), &[] as &[u32]);
        assert_eq!(requests_of(&[2, 7, 8, 9]), &[7, 8]);
        assert_eq!(requests_of(&[100, 7, 8]), &[7, 8], "the count goes on when the list is full");
    }
}
