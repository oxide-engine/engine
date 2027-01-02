//! What goes wrong in the rendering, on purpose, to see what the game does then.
//!
//! `OXIDE_DEBUG_GPU_LOSS=1` gives the card, some seconds after the start, a pass that never
//! comes to an end in the time that the system allows it. Windows then resets the card: the
//! screen stops for some seconds, and every program that draws may have to start again. What
//! the log must say of the pass is in `third_party/wgpu-hal/OXIDE.md`.
//!
//! `OXIDE_DEBUG_RENDER_ERROR=1` asks the card for something that wgpu does not accept, and
//! `OXIDE_DEBUG_PANIC=render` panics while a frame is half drawn: nothing happens to the card.

use bevy::core_pipeline::schedule::camera_driver;
use bevy::prelude::*;
use bevy::render::render_resource::{
    BindGroupEntry, BindGroupLayout, BufferDescriptor, BufferUsages, CommandEncoderDescriptor, ComputePassDescriptor,
    PipelineCompilationOptions, RawComputePipelineDescriptor, ShaderModuleDescriptor, ShaderSource,
};
use bevy::render::renderer::{RenderDevice, RenderGraph, RenderGraphSystems, RenderQueue};
use bevy::render::{Render, RenderApp, RenderSystems};

/// The frames drawn before, for the level to be on the screen.
const AFTER: u32 = 600;

/// What the log must name.
const PASS: &str = "card_loss_on_purpose";

/// Each step needs the one before: the compiler cannot skip the loop.
const ENDLESS: &str = "
@group(0) @binding(0) var<storage, read_write> result: array<u32, 64>;

@compute @workgroup_size(64)
fn main(@builtin(local_invocation_index) index: u32) {
    var x = index + 1u;
    for (var i = 0u; i < 0xfffffff0u; i++) {
        x = x * 1664525u + (x >> 7u) + i;
    }
    result[index] = x;
}
";

pub(crate) fn plugin(app: &mut App) {
    let asked = |name: &str| std::env::var_os(name).is_some_and(|value| value != "0");
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    if asked("OXIDE_DEBUG_GPU_LOSS") {
        render_app.add_systems(Render, lose.in_set(RenderSystems::Cleanup));
    }
    if asked("OXIDE_DEBUG_RENDER_ERROR") {
        render_app.add_systems(Render, ask_for_nonsense.in_set(RenderSystems::Cleanup));
    }
    if std::env::var_os("OXIDE_DEBUG_PANIC").is_some_and(|value| value == "render") {
        // The cameras have drawn in the image of the window, and nothing was submitted.
        render_app.add_systems(RenderGraph, panic_half_way.in_set(RenderGraphSystems::Render).after(camera_driver));
    }
}

/// A buffer for no use.
fn ask_for_nonsense(device: Res<RenderDevice>, mut frames: Local<u32>) {
    *frames = frames.saturating_add(1);
    if *frames == AFTER {
        device.create_buffer(&BufferDescriptor { label: Some("render_error_on_purpose"), size: 16, usage: BufferUsages::empty(), mapped_at_creation: false });
    }
}

fn panic_half_way(mut frames: Local<u32>) {
    *frames = frames.saturating_add(1);
    if *frames == AFTER {
        panic!("test panic requested by OXIDE_DEBUG_PANIC=render");
    }
}

fn lose(device: Res<RenderDevice>, queue: Res<RenderQueue>, mut frames: Local<u32>) {
    *frames = frames.saturating_add(1);
    if *frames != AFTER {
        return;
    }
    warn!("the graphics card is about to be lost, as OXIDE_DEBUG_GPU_LOSS asks");
    let shader = device.wgpu_device().create_shader_module(ShaderModuleDescriptor { label: Some(PASS), source: ShaderSource::Wgsl(ENDLESS.into()) });
    let pipeline = device.create_compute_pipeline(&RawComputePipelineDescriptor {
        label: Some(PASS),
        layout: None,
        module: &shader,
        entry_point: Some("main"),
        compilation_options: PipelineCompilationOptions::default(),
        cache: None,
    });
    let result = device.create_buffer(&BufferDescriptor { label: Some(PASS), size: 256, usage: BufferUsages::STORAGE, mapped_at_creation: false });
    let layout = BindGroupLayout::from(pipeline.get_bind_group_layout(0));
    let group = device.create_bind_group(PASS, &layout, &[BindGroupEntry { binding: 0, resource: result.as_entire_binding() }]);
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label: Some(PASS) });
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some(PASS), timestamp_writes: None });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(1024, 64, 1);
    }
    queue.submit([encoder.finish()]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_has_no_access_conflicts() {
        IntoSystem::into_system(lose).initialize(&mut World::new());
        IntoSystem::into_system(ask_for_nonsense).initialize(&mut World::new());
        IntoSystem::into_system(panic_half_way).initialize(&mut World::new());
    }

    #[test]
    fn the_shader_is_valid() {
        use naga::valid::{Capabilities, ValidationFlags, Validator};
        let module = naga::front::wgsl::parse_str(ENDLESS).unwrap_or_else(|error| panic!("{}", error.emit_to_string(ENDLESS)));
        Validator::new(ValidationFlags::all(), Capabilities::empty()).validate(&module).unwrap();
    }
}
