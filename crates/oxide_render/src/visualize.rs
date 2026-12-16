//! Common infrastructure of the viewport visualizers.
//!
//! Each subsystem of the renderer (Patina, Facet) registers the modes it knows how to
//! draw in [`VisualizationRegistry`] and draws them itself when
//! [`ActiveVisualization`] picks them. Whoever picks the mode (the editor via BRP, a
//! command-line argument) writes only [`ActiveVisualization`].

use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_component::ExtractComponentPlugin;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use oxide_protocol::visualization::{Visualization, VisualizationInfo};

use crate::settings::RenderInternal;

/// The visualizers available in this game, in the order of the menu.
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

/// The visualizer to draw in place of the final image; `None` for
/// the normal image. It applies to 3D cameras, except the internal ones (previews).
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

/// `--oxide-view <id>` picks a visualizer at start: it is used for
/// screenshots and benchmarks without the editor.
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

/// Exit after the screenshot: the saving happens a few frames after the request.
#[derive(Resource, Default)]
struct ScreenshotSaved(std::sync::Arc<std::sync::atomic::AtomicBool>);

/// `--oxide-screenshot <file.png>`: after `--oxide-screenshot-delay` seconds (5 by
/// default) saves a screenshot of the window; with `--oxide-exit-after-screenshot`
/// it closes as soon as the file is written. It is used to check the visualizers without the editor.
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
