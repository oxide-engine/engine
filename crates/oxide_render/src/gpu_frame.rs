//! How long the GPU works on a whole frame, how many command buffers it gets
//! and how many views are drawn.
//!
//! The sum of the passes is not the frame: it leaves out what no span measures
//! and the time between one pass and the next, and with several views it keeps
//! one value per pass name. Here there are two timestamps, before the first
//! command of the frame and after the last.

use std::sync::{Arc, Mutex};

use bevy::prelude::*;
use bevy::render::camera::SortedCameras;
use bevy::render::render_resource::{
    Buffer, BufferDescriptor, BufferUsages, CommandEncoderDescriptor, MapMode, WgpuFeatures,
};
use bevy::render::renderer::{PendingCommandBuffers, RenderDevice, RenderGraph, RenderGraphSystems, RenderQueue};
use bevy::render::{RenderApp, RenderStartup};
use wgpu::{QuerySet, QuerySetDescriptor, QueryType};

/// Frames whose timestamps can be on their way back at the same time.
const SLOTS: usize = 4;

/// The last figures read, shared with the main world.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuFrame {
    /// From the first command of the frame to the last, in ms. `None` without timestamps.
    pub ms: Option<f32>,
    /// Command buffers handed over in the frame.
    pub command_buffers: u32,
    /// Cameras drawn, those of the captures of Patina included.
    pub views: u32,
}

#[derive(Resource, Clone, Default)]
pub struct GpuFrameShared(Arc<Mutex<GpuFrame>>);

impl GpuFrameShared {
    pub fn read(&self) -> GpuFrame {
        self.0.lock().map(|frame| *frame).unwrap_or_default()
    }
}

struct Slot {
    queries: QuerySet,
    resolved: Buffer,
    back: Buffer,
    /// The buffer is mapped or waits to be.
    busy: Arc<Mutex<bool>>,
}

#[derive(Resource)]
struct Timestamps {
    slots: Vec<Slot>,
    /// The slot of the frame in progress.
    open: Option<usize>,
    /// Nanoseconds per tick.
    period: f32,
}

pub(crate) fn plugin(app: &mut App) {
    let shared = GpuFrameShared::default();
    app.insert_resource(shared.clone());
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app.insert_resource(shared).add_systems(RenderStartup, create).add_systems(
        RenderGraph,
        (
            begin.in_set(RenderGraphSystems::Begin),
            end.after(RenderGraphSystems::Render).before(RenderGraphSystems::Submit),
            read_back.in_set(RenderGraphSystems::Finish),
        ),
    );
}

fn create(mut commands: Commands, device: Res<RenderDevice>, queue: Res<RenderQueue>) {
    if !device.features().contains(WgpuFeatures::TIMESTAMP_QUERY | WgpuFeatures::TIMESTAMP_QUERY_INSIDE_ENCODERS) {
        return;
    }
    let slots = (0..SLOTS)
        .map(|_| Slot {
            queries: device.wgpu_device().create_query_set(&QuerySetDescriptor { label: Some("gpu_frame"), ty: QueryType::Timestamp, count: 2 }),
            resolved: device.create_buffer(&BufferDescriptor {
                label: Some("gpu_frame_resolved"),
                size: 256,
                usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            back: device.create_buffer(&BufferDescriptor {
                label: Some("gpu_frame_back"),
                size: 16,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            busy: Arc::default(),
        })
        .collect();
    commands.insert_resource(Timestamps { slots, open: None, period: queue.get_timestamp_period() });
}

fn begin(timestamps: Option<ResMut<Timestamps>>, device: Res<RenderDevice>, mut pending: ResMut<PendingCommandBuffers>) {
    let Some(mut timestamps) = timestamps else { return };
    timestamps.open = timestamps.slots.iter().position(|slot| slot.busy.lock().is_ok_and(|busy| !*busy));
    let Some(slot) = timestamps.open.map(|open| &timestamps.slots[open]) else { return };
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label: Some("gpu_frame_begin") });
    encoder.write_timestamp(&slot.queries, 0);
    pending.push_encoder(encoder, "gpu_frame_begin");
}

fn end(
    timestamps: Option<Res<Timestamps>>,
    device: Res<RenderDevice>,
    cameras: Option<Res<SortedCameras>>,
    shared: Res<GpuFrameShared>,
    mut pending: ResMut<PendingCommandBuffers>,
) {
    if let Ok(mut frame) = shared.0.lock() {
        // Without the two of this file.
        frame.command_buffers = (pending.len() as u32).saturating_sub(1);
        frame.views = cameras.map_or(0, |cameras| cameras.0.len() as u32);
    }
    let Some(timestamps) = timestamps else { return };
    let Some(slot) = timestamps.open.map(|open| &timestamps.slots[open]) else { return };
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label: Some("gpu_frame_end") });
    encoder.write_timestamp(&slot.queries, 1);
    encoder.resolve_query_set(&slot.queries, 0..2, &slot.resolved, 0);
    encoder.copy_buffer_to_buffer(&slot.resolved, 0, &slot.back, 0, 16);
    pending.push_encoder(encoder, "gpu_frame_end");
}

fn read_back(timestamps: Option<ResMut<Timestamps>>, shared: Res<GpuFrameShared>) {
    let Some(mut timestamps) = timestamps else { return };
    let period = timestamps.period;
    let Some(slot) = timestamps.open.take().map(|open| &timestamps.slots[open]) else { return };
    if let Ok(mut busy) = slot.busy.lock() {
        *busy = true;
    }
    let (busy, back, shared) = (slot.busy.clone(), slot.back.clone(), shared.clone());
    slot.back.slice(..).map_async(MapMode::Read, move |result| {
        if result.is_ok() {
            let ticks = back.slice(..).get_mapped_range().ok().and_then(|bytes| {
                let (start, end) = bytes.first_chunk::<8>().zip(bytes.last_chunk::<8>())?;
                Some([u64::from_le_bytes(*start), u64::from_le_bytes(*end)])
            });
            back.unmap();
            if let (Some([start, end]), Ok(mut frame)) = (ticks, shared.0.lock()) {
                frame.ms = Some(end.saturating_sub(start) as f32 * period * 1e-6);
            }
        }
        if let Ok(mut busy) = busy.lock() {
            *busy = false;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(create).initialize(&mut world);
        IntoSystem::into_system(begin).initialize(&mut world);
        IntoSystem::into_system(end).initialize(&mut world);
        IntoSystem::into_system(read_back).initialize(&mut world);
    }
}
