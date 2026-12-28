//! When there is something to see. With a new executable the shaders
//! compile in the first seconds and meanwhile objects do not show up: the editor
//! shows the level only when the game has finished.

use bevy::prelude::*;
use bevy::render::render_resource::PipelineCache;
use bevy::render::{Render, RenderApp, RenderSystems};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use oxide_platform::time::{Duration, Instant};

/// For how many frames in a row nothing must be compiling.
const QUIET_FRAMES: u32 = 8;
/// A shader that does not compile waits forever: the rest is shown.
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Resource, Clone, Default)]
pub(super) struct Ready(Arc<AtomicBool>);

impl Ready {
    pub(super) fn get(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

pub(super) fn plugin(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    let ready = Ready::default();
    render_app.insert_resource(ready.clone()).add_systems(Render, watch.in_set(RenderSystems::Cleanup));
    app.insert_resource(ready);
}

fn watch(cache: Res<PipelineCache>, ready: Res<Ready>, mut quiet: Local<u32>, mut start: Local<Option<Instant>>) {
    let late = start.get_or_insert_with(Instant::now).elapsed() > TIMEOUT;
    *quiet = if cache.waiting_pipelines().next().is_some() { 0 } else { *quiet + 1 };
    ready.0.store(late || *quiet >= QUIET_FRAMES, Ordering::Relaxed);
}
