//! Infrastruttura comune dei visualizer del viewport.
//!
//! Ogni sottosistema del renderer (Patina, Facet) registra i modi che sa
//! disegnare in [`VisualizationRegistry`] e li disegna da sé quando
//! [`ActiveVisualization`] li sceglie. Chi sceglie il modo (l'editor via BRP, un
//! argomento da riga di comando) scrive solo [`ActiveVisualization`].

use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_component::ExtractComponentPlugin;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use oxide_protocol::visualization::{Visualization, VisualizationInfo};

use crate::settings::RenderInternal;

/// I visualizer disponibili in questo gioco, nell'ordine del menu.
#[derive(Resource, Default, Clone, Debug)]
pub struct VisualizationRegistry {
    modes: Vec<VisualizationInfo>,
}

impl VisualizationRegistry {
    pub fn register(&mut self, id: Visualization, group: &str, label: &str, description: &str) {
        if self.modes.iter().any(|info| info.id == id) {
            return;
        }
        self.modes.push(VisualizationInfo {
            id,
            label: label.to_owned(),
            group: group.to_owned(),
            description: description.to_owned(),
        });
    }

    pub fn modes(&self) -> &[VisualizationInfo] {
        &self.modes
    }

    pub fn contains(&self, id: Visualization) -> bool {
        self.modes.iter().any(|info| info.id == id)
    }
}

/// Il visualizer da disegnare al posto dell'immagine finale; `None` per
/// l'immagine normale. Vale per le camere 3D, tranne quelle interne (anteprime).
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct ActiveVisualization(pub Option<Visualization>);

pub struct VisualizePlugin;

impl Plugin for VisualizePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VisualizationRegistry>()
            .init_resource::<ActiveVisualization>()
            .add_plugins((
                ExtractResourcePlugin::<ActiveVisualization>::default(),
                ExtractComponentPlugin::<RenderInternal>::default(),
            ))
            .add_systems(Startup, visualization_from_args)
            .add_systems(Update, screenshot_from_args);
    }
}

/// `--oxide-view <id>` sceglie un visualizer all'avvio: serve per gli
/// screenshot e i benchmark senza editor.
fn visualization_from_args(mut active: ResMut<ActiveVisualization>, registry: Res<VisualizationRegistry>) {
    let args: Vec<String> = std::env::args().collect();
    let Some(id) = args.iter().position(|a| a == "--oxide-view").and_then(|i| args.get(i + 1)) else {
        return;
    };
    match Visualization::from_id(id) {
        Some(mode) if registry.contains(mode) => active.0 = Some(mode),
        _ => warn!("--oxide-view {id}: unknown or unavailable visualizer"),
    }
}

/// Uscita dopo lo screenshot: il salvataggio avviene qualche frame dopo la richiesta.
#[derive(Resource, Default)]
struct ScreenshotSaved(std::sync::Arc<std::sync::atomic::AtomicBool>);

/// `--oxide-screenshot <file.png>`: dopo `--oxide-screenshot-delay` secondi (5 di
/// default) salva uno screenshot della finestra; con `--oxide-exit-after-screenshot`
/// chiude appena il file è scritto. Serve a verificare i visualizer senza editor.
fn screenshot_from_args(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut state: Local<Option<(String, f32, bool, bool)>>,
    mut exit: MessageWriter<AppExit>,
    saved: Local<ScreenshotSaved>,
) {
    use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured, save_to_disk};
    use std::sync::atomic::Ordering;
    if state.is_none() {
        let args: Vec<String> = std::env::args().collect();
        let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
        let Some(path) = value("--oxide-screenshot") else {
            *state = Some((String::new(), 0.0, true, false));
            return;
        };
        let delay = value("--oxide-screenshot-delay").and_then(|v| v.parse().ok()).unwrap_or(5.0);
        let exit_after = args.iter().any(|a| a == "--oxide-exit-after-screenshot");
        *state = Some((path, delay, false, exit_after));
    }
    let Some((path, delay, done, exit_after)) = state.as_mut() else { return };
    if !*done && time.elapsed_secs() >= *delay {
        *done = true;
        info!("screenshot in {path}");
        let flag = saved.0.clone();
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(path.clone()))
            .observe(move |_: On<ScreenshotCaptured>| flag.store(true, Ordering::Release));
    }
    if *exit_after && saved.0.load(Ordering::Acquire) {
        exit.write(AppExit::Success);
    }
}
