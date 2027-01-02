//! The graphics card lost on purpose, to see what the game does then.
//!
//! `OXIDE_DEBUG_GPU_LOSS=1` gives the card, some seconds after the start, a pass that never
//! comes to an end in the time that the system allows it. Windows then resets the card: the
//! screen stops for some seconds, and every program that draws may have to start again. What
//! the log must say of the pass is in `third_party/wgpu-hal/OXIDE.md`.

use bevy::prelude::*;
use bevy::render::render_resource::{
    BindGroupEntry, BindGroupLayout, BufferDescriptor, BufferUsages, CommandEncoderDescriptor, ComputePassDescriptor,
    PipelineCompilationOptions, RawComputePipelineDescriptor, ShaderModuleDescriptor, ShaderSource,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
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
    if std::env::var_os("OXIDE_DEBUG_GPU_LOSS").is_none_or(|value| value == "0") {
        return;
    }
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        render_app.add_systems(Render, lose.in_set(RenderSystems::Cleanup));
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
    }

    #[test]
    fn the_shader_is_valid() {
        use naga::valid::{Capabilities, ValidationFlags, Validator};
        let module = naga::front::wgsl::parse_str(ENDLESS).unwrap_or_else(|error| panic!("{}", error.emit_to_string(ENDLESS)));
        Validator::new(ValidationFlags::all(), Capabilities::empty()).validate(&module).unwrap();
    }
}
