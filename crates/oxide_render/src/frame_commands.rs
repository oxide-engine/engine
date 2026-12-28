//! The commands of a frame, in a few command buffers.
//!
//! Each system that draws had a command buffer of its own, fifty in a frame, and every one costs
//! when it is submitted, however little is in it. Here the systems that draw run one at a time
//! (most of them only write down what to do: waking other threads for them cost more), and each
//! goes on in the encoder of the one before (`third_party/bevy_render/OXIDE.md`). The part that
//! is long, turning what is written down into the commands of Vulkan, is done by other threads
//! meanwhile, and so is the submission, while the next frame begins.

use bevy::ecs::schedule::{ScheduleLabel, Schedules, SingleThreadedExecutor};
use bevy::prelude::*;
use bevy::render::renderer::{PendingCommandBuffers, RenderGraph, RenderGraphSystems};
#[cfg(not(target_arch = "wasm32"))]
use bevy::render::{renderer::{RenderAdapterInfo, RenderQueue}, settings::Backends};
use bevy::render::{ExtractSchedule, Render, RenderApp, RenderStartup};

pub(crate) struct FrameCommandsPlugin;

impl Plugin for FrameCommandsPlugin {
    fn build(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app.add_systems(
            RenderGraph,
            (
                begin.in_set(RenderGraphSystems::Begin),
                submit.after(RenderGraphSystems::Render).before(RenderGraphSystems::Submit),
            ),
        );
    }

    // The schedules of the cameras are all there.
    fn finish(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        let many_threads = [Render.intern(), ExtractSchedule.intern(), RenderStartup.intern()];
        for (_, schedule) in render_app.world_mut().resource_mut::<Schedules>().iter_mut() {
            if !many_threads.contains(&schedule.label()) {
                schedule.set_executor(SingleThreadedExecutor::new());
            }
        }
    }
}

fn begin(mut pending: ResMut<PendingCommandBuffers>) {
    pending.set_in_order(true);
}

/// In a browser there is nobody to give the submission to.
#[cfg(target_arch = "wasm32")]
pub(crate) fn submit(mut pending: ResMut<PendingCommandBuffers>) {
    pending.set_in_order(false);
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn submit(mut pending: ResMut<PendingCommandBuffers>, queue: Res<RenderQueue>, adapter: Res<RenderAdapterInfo>) {
    pending.set_in_order(false);
    // Only there it is known when the driver has the frame.
    if Backends::from(adapter.backend) == Backends::VULKAN {
        pending.submit_aside(&queue);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(begin).initialize(&mut World::new());
        IntoSystem::into_system(submit).initialize(&mut World::new());
    }
}
