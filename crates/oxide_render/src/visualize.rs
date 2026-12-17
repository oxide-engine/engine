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

use oxide_cvar::{CvarAppExt, CvarHelp};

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

/// Options of the visualizers, registered as the console variables `r.visualize.*`.
#[derive(Resource, Reflect, Clone, Debug, PartialEq, ExtractResource)]
#[reflect(Resource, Default, Clone)]
#[extract_app(RenderApp)]
pub struct VisualizeOptions {
    /// The Patina Overview shows the final image in the middle, between its
    /// rows of tiles; off, the tiles get the whole view
    /// ([`oxide_protocol::visualization::OVERVIEW_FINAL_CVAR`]).
    #[reflect(@CvarHelp("Show the final image in the middle of the Patina Overview."))]
    pub overview_final: bool,
}

impl Default for VisualizeOptions {
    fn default() -> Self {
        Self { overview_final: true }
    }
}

/// The overlay labels of a visualizer: its name, the tiles of a grid and, when
/// the mode has nothing to show in this level, why. Each subsystem draws the
/// labels of its own modes with [`spawn_labels`]; the value says whose they are.
#[derive(Component)]
pub struct VisualizeLabel(pub &'static str);

/// Replaces the visualizer labels: `title` in the top-left corner, `tiles` at
/// the top-left corner of their tile (left and top as fractions of the view,
/// as in the Overview), `notice` in the middle of the view in place of the
/// tiles. Only ASCII characters: the game font may not have the symbols.
pub fn spawn_labels<'a>(
    commands: &mut Commands,
    owner: &'static str,
    old: impl IntoIterator<Item = (Entity, &'a VisualizeLabel)>,
    title: Option<String>,
    tiles: &[(&str, Vec2)],
    notice: Option<&str>,
) {
    for (entity, label) in old {
        if label.0 == owner {
            commands.entity(entity).try_despawn();
        }
    }
    let label = |text: String, node: Node, size: f32| {
        (
            VisualizeLabel(owner),
            Name::new("Visualizer Label"),
            Text::new(text),
            TextFont { font_size: FontSize::Px(size), ..default() },
            TextColor(Color::WHITE),
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
            Node { position_type: PositionType::Absolute, margin: UiRect::all(Val::Px(6.0)), padding: UiRect::axes(Val::Px(4.0), Val::Px(1.0)), ..node },
        )
    };
    let corner = |left: f32, top: f32| Node { left: Val::Percent(left), top: Val::Percent(top), ..default() };
    if let Some(notice) = notice {
        if let Some(title) = title {
            commands.spawn(label(title, corner(0.0, 0.0), 14.0));
        }
        // A veil over the whole view, the text in the middle: the picture
        // behind it is the normal one and must not look like the mode.
        commands
            .spawn((
                VisualizeLabel(owner),
                Name::new("Visualizer Notice"),
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    right: Val::Px(0.0),
                    top: Val::Px(0.0),
                    bottom: Val::Px(0.0),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    ..default()
                },
                BackgroundColor(Color::srgba(0.02, 0.02, 0.03, 0.9)),
                GlobalZIndex(-1),
            ))
            .with_children(|veil| {
                veil.spawn((
                    Text::new(notice),
                    TextFont { font_size: FontSize::Px(30.0), ..default() },
                    TextColor(Color::WHITE),
                    TextLayout::justify(Justify::Center),
                    Node { max_width: Val::Percent(80.0), ..default() },
                ));
            });
        return;
    }
    if tiles.is_empty() {
        if let Some(title) = title {
            commands.spawn(label(title, corner(0.0, 0.0), 14.0));
        }
        return;
    }
    for (name, corner_at) in tiles {
        commands.spawn(label((*name).to_owned(), corner(corner_at.x * 100.0, corner_at.y * 100.0), 14.0));
    }
}

pub struct VisualizePlugin;

impl Plugin for VisualizePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VisualizationRegistry>()
            .init_resource::<ActiveVisualization>()
            .register_type::<VisualizeOptions>()
            .register_cvars::<VisualizeOptions>("r.visualize")
            .add_plugins((
                ExtractResourcePlugin::<ActiveVisualization>::default(),
                ExtractResourcePlugin::<VisualizeOptions>::default(),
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

/// Screenshots saved so far: the exit waits for all of them, which are written a
/// few frames after the request.
#[derive(Resource, Default)]
struct ScreenshotSaved(std::sync::Arc<std::sync::atomic::AtomicU32>);

/// What `--oxide-screenshot` asks for.
struct ScreenshotRequest {
    path: String,
    delay: f32,
    count: u32,
    interval: f32,
    taken: u32,
    exit_after: bool,
}

/// `--oxide-screenshot <file.png>`: after `--oxide-screenshot-delay` seconds (5 by
/// default) saves a screenshot of the window; with `--oxide-screenshot-count <n>`
/// it saves `n` frames as `<file>-0.png`, `<file>-1.png`…, consecutive or
/// `--oxide-screenshot-interval <seconds>` apart (to measure what changes over
/// time); with `--oxide-exit-after-screenshot` it
/// closes as soon as the files are written. It is used to check the visualizers without the editor.
fn screenshot_from_args(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut state: Local<Option<Option<ScreenshotRequest>>>,
    mut exit: MessageWriter<AppExit>,
    saved: Local<ScreenshotSaved>,
) {
    use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured, save_to_disk};
    use std::sync::atomic::Ordering;
    let request = state.get_or_insert_with(|| {
        let args: Vec<String> = std::env::args().collect();
        let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
        let path = value("--oxide-screenshot")?;
        Some(ScreenshotRequest {
            path,
            delay: value("--oxide-screenshot-delay").and_then(|v| v.parse().ok()).unwrap_or(5.0),
            count: value("--oxide-screenshot-count").and_then(|v| v.parse().ok()).unwrap_or(1).max(1),
            interval: value("--oxide-screenshot-interval").and_then(|v| v.parse().ok()).unwrap_or(0.0),
            taken: 0,
            exit_after: args.iter().any(|a| a == "--oxide-exit-after-screenshot"),
        })
    });
    let Some(request) = request else { return };
    if request.taken < request.count && time.elapsed_secs() >= request.delay + request.taken as f32 * request.interval {
        let path = if request.count == 1 {
            request.path.clone()
        } else {
            let file = std::path::Path::new(&request.path);
            let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("screenshot");
            let extension = file.extension().and_then(|s| s.to_str()).unwrap_or("png");
            file.with_file_name(format!("{stem}-{}.{extension}", request.taken)).to_string_lossy().into_owned()
        };
        request.taken += 1;
        info!("screenshot in {path}");
        let flag = saved.0.clone();
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(path))
            .observe(move |_: On<ScreenshotCaptured>| {
                flag.fetch_add(1, Ordering::AcqRel);
            });
    }
    if request.exit_after && saved.0.load(Ordering::Acquire) >= request.count {
        exit.write(AppExit::Success);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    fn labels_of(world: &mut World, owner: &'static str) -> usize {
        world.query::<&VisualizeLabel>().iter(world).filter(|label| label.0 == owner).count()
    }

    fn respawn(world: &mut World, owner: &'static str, title: Option<&str>, tiles: &'static [(&'static str, Vec2)], notice: Option<&'static str>) {
        let title = title.map(str::to_owned);
        world
            .run_system_once(move |mut commands: Commands, labels: Query<(Entity, &VisualizeLabel)>| {
                spawn_labels(&mut commands, owner, &labels, title.clone(), tiles, notice);
            })
            .unwrap();
    }

    #[test]
    fn each_subsystem_replaces_only_its_own_labels() {
        let mut world = World::new();
        respawn(&mut world, "Patina", None, &[("A", Vec2::ZERO), ("B", Vec2::X), ("C", Vec2::Y)], None);
        respawn(&mut world, "Facet", Some("Facet / Clusters"), &[], None);
        assert_eq!(labels_of(&mut world, "Patina"), 3);
        assert_eq!(labels_of(&mut world, "Facet"), 1);
        // A notice takes the place of the tiles; the title stays.
        respawn(&mut world, "Patina", Some("Patina / Overview"), &[("A", Vec2::ZERO), ("B", Vec2::X), ("C", Vec2::Y)], Some("off"));
        assert_eq!(labels_of(&mut world, "Patina"), 2);
        assert_eq!(labels_of(&mut world, "Facet"), 1);
        respawn(&mut world, "Patina", None, &[], None);
        assert_eq!(labels_of(&mut world, "Patina"), 0);
        assert_eq!(labels_of(&mut world, "Facet"), 1);
    }
}
