//! Quando c'è qualcosa da vedere. Con un eseguibile nuovo gli shader si
//! compilano nei primi secondi e intanto gli oggetti non compaiono: l'editor
//! mostra il livello solo quando il gioco ha finito.

use bevy::prelude::*;
use bevy::render::render_resource::PipelineCache;
use bevy::render::{Render, RenderApp, RenderSystems};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Per quanti frame di fila non si deve compilare niente.
const QUIET_FRAMES: u32 = 8;
/// Uno shader che non compila resta in attesa per sempre: il resto si mostra.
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
