//! The editor icons, in one place: the SVGs are in
//! `assets/icons/` (generated with VectorCraft from `docs/brand/icons/build.ps1`),
//! are embedded in the executable and served to GPUI by [`EditorAssets`]
//! with the path `icons/oxide/<name>.svg`. The `gpui-component` icons
//! (Lucide) go through the `gpui-kit-assets` source.
//!
//! To add one: the SVG in `assets/icons/`, a row in [`ICONS`] and,
//! if needed, an entry in [`EntityIcon`].

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

use oxide_protocol::icon_colors as colors;

/// Semantic color of scenes (Outliner, Content Browser, tabs): a
/// faded light yellow.
pub const SCENE_COLOR: u32 = colors::SCENE;
/// The colour of Gaussian splats (Content Browser, Outliner).
pub const SPLAT_COLOR: u32 = colors::SPLAT;
/// The color of Tarsia scripts (Content Browser, Outliner, Reference Viewer).
pub const SCRIPT_COLOR: u32 = colors::SCRIPT;

/// Actors: their files, their instances in the Outliner, their window.
pub const ACTOR_COLOR: u32 = colors::ACTOR;
/// The same blue for text: lighter, to be read on the panels.
pub const ACTOR_NAME_COLOR: u32 = 0x8fb0ff;

/// The embedded SVGs, by name.
const ICONS: &[(&str, &[u8])] = &[
    // Actors (docs/actors.md), drawn by hand: one for each kind that says it.
    ("actor", include_bytes!("../assets/icons/actor.svg")),
    ("actor-character", include_bytes!("../assets/icons/actor-character.svg")),
    ("actor-door", include_bytes!("../assets/icons/actor-door.svg")),
    ("actor-platform", include_bytes!("../assets/icons/actor-platform.svg")),
    ("actor-jump-pad", include_bytes!("../assets/icons/actor-jump-pad.svg")),
    ("actor-pickup", include_bytes!("../assets/icons/actor-pickup.svg")),
    ("actor-trigger", include_bytes!("../assets/icons/actor-trigger.svg")),
    ("actor-light", include_bytes!("../assets/icons/actor-light.svg")),
    ("actor-turret", include_bytes!("../assets/icons/actor-turret.svg")),
    ("unpack", include_bytes!("../assets/icons/unpack.svg")),
    ("actor-apply", include_bytes!("../assets/icons/actor-apply.svg")),
    ("camera", include_bytes!("../assets/icons/camera.svg")),
    // The shapes of the Add menu (icons-shapes.ps1).
    ("shape-cube", include_bytes!("../assets/icons/shape-cube.svg")),
    ("shape-sphere", include_bytes!("../assets/icons/shape-sphere.svg")),
    ("shape-plane", include_bytes!("../assets/icons/shape-plane.svg")),
    ("shape-cylinder", include_bytes!("../assets/icons/shape-cylinder.svg")),
    ("shape-capsule", include_bytes!("../assets/icons/shape-capsule.svg")),
    // The Cameraman camera rig (icons-cameraman.ps1).
    ("cameraman", include_bytes!("../assets/icons/cameraman.svg")),
    // The Camera Rail, Look Through and the curve editor (icons-camera-rail.ps1).
    ("camera-rail", include_bytes!("../assets/icons/camera-rail.svg")),
    ("look-through", include_bytes!("../assets/icons/look-through.svg")),
    ("curve", include_bytes!("../assets/icons/curve.svg")),
    // The viewport (icons-viewport.ps1): the Player Start actor icon, Game View (G)
    // and the entries of the Show menu.
    ("player-start", include_bytes!("../assets/icons/player-start.svg")),
    ("player-third-person", include_bytes!("../assets/icons/player-third-person.svg")),
    ("player-first-person", include_bytes!("../assets/icons/player-first-person.svg")),
    ("game-view", include_bytes!("../assets/icons/game-view.svg")),
    ("show-outline", include_bytes!("../assets/icons/show-outline.svg")),
    ("show-audio-radii", include_bytes!("../assets/icons/show-audio-radii.svg")),
    ("light-directional", include_bytes!("../assets/icons/light-directional.svg")),
    ("light-point", include_bytes!("../assets/icons/light-point.svg")),
    ("light-spot", include_bytes!("../assets/icons/light-spot.svg")),
    ("light-pattern", include_bytes!("../assets/icons/light-pattern.svg")),
    ("mesh", include_bytes!("../assets/icons/mesh.svg")),
    ("scene", include_bytes!("../assets/icons/scene.svg")),
    ("group", include_bytes!("../assets/icons/group.svg")),
    ("empty", include_bytes!("../assets/icons/empty.svg")),
    ("particles", include_bytes!("../assets/icons/particles.svg")),
    ("splat", include_bytes!("../assets/icons/splat.svg")),
    ("animation", include_bytes!("../assets/icons/animation.svg")),
    ("pose-graph", include_bytes!("../assets/icons/pose-graph.svg")),
    ("state-machine", include_bytes!("../assets/icons/state-machine.svg")),
    ("blend-space", include_bytes!("../assets/icons/blend-space.svg")),
    ("ui", include_bytes!("../assets/icons/ui.svg")),
    ("font", include_bytes!("../assets/icons/font.svg")),
    ("audio", include_bytes!("../assets/icons/audio.svg")),
    ("decal", include_bytes!("../assets/icons/decal.svg")),
    ("landscape-path", include_bytes!("../assets/icons/landscape-path.svg")),
    ("probe", include_bytes!("../assets/icons/probe.svg")),
    ("fog", include_bytes!("../assets/icons/fog.svg")),
    ("render-settings", include_bytes!("../assets/icons/render-settings.svg")),
    ("sky", include_bytes!("../assets/icons/sky.svg")),
    ("zone-sphere", include_bytes!("../assets/icons/zone-sphere.svg")),
    ("zone-region", include_bytes!("../assets/icons/zone-region.svg")),
    ("water-ocean", include_bytes!("../assets/icons/water-ocean.svg")),
    ("water-lake", include_bytes!("../assets/icons/water-lake.svg")),
    ("water-river", include_bytes!("../assets/icons/water-river.svg")),
    ("flow-domain", include_bytes!("../assets/icons/flow-domain.svg")),
    ("flow-source", include_bytes!("../assets/icons/flow-source.svg")),
    ("flow-drain", include_bytes!("../assets/icons/flow-drain.svg")),
    ("references", include_bytes!("../assets/icons/references.svg")),
    ("find-in-project", include_bytes!("../assets/icons/find-in-project.svg")),
    ("content-list", include_bytes!("../assets/icons/content-list.svg")),
    ("content-tiles", include_bytes!("../assets/icons/content-tiles.svg")),
    ("live", include_bytes!("../assets/icons/live.svg")),
    ("track-timeline", include_bytes!("../assets/icons/track-timeline.svg")),
    // The waveform editor (icons-wave.ps1).
    ("waveform", include_bytes!("../assets/icons/waveform.svg")),
    ("wave-trim", include_bytes!("../assets/icons/wave-trim.svg")),
    ("wave-marker", include_bytes!("../assets/icons/wave-marker.svg")),
    ("wave-loop-region", include_bytes!("../assets/icons/wave-loop-region.svg")),
    ("wave-zero", include_bytes!("../assets/icons/wave-zero.svg")),
    // Live outputs (icons-outputs.ps1).
    ("outputs", include_bytes!("../assets/icons/outputs.svg")),
    ("show-mode", include_bytes!("../assets/icons/show-mode.svg")),
    ("show-launch", include_bytes!("../assets/icons/show-launch.svg")),
    ("record", include_bytes!("../assets/icons/record.svg")),
    ("warp", include_bytes!("../assets/icons/warp.svg")),
    ("spout", include_bytes!("../assets/icons/spout.svg")),
    ("patch-graph", include_bytes!("../assets/icons/patch-graph.svg")),
    ("level-patches", include_bytes!("../assets/icons/level-patches.svg")),
    ("level-settings", include_bytes!("../assets/icons/level-settings.svg")),
    ("large-world", include_bytes!("../assets/icons/large-world.svg")),
    ("midi-learn", include_bytes!("../assets/icons/midi-learn.svg")),
    ("script", include_bytes!("../assets/icons/script.svg")),
    ("code", include_bytes!("../assets/icons/code.svg")),
    ("arrow-left", include_bytes!("../assets/icons/arrow-left.svg")),
    ("arrow-right", include_bytes!("../assets/icons/arrow-right.svg")),
    ("profiler", include_bytes!("../assets/icons/profiler.svg")),
    ("material", include_bytes!("../assets/icons/material.svg")),
    ("material-instance", include_bytes!("../assets/icons/material-instance.svg")),
    ("material-function", include_bytes!("../assets/icons/material-function.svg")),
    // Material graph nodes (icons-material.ps1).
    ("smooth-ramp", include_bytes!("../assets/icons/smooth-ramp.svg")),
    ("parallax-occlusion", include_bytes!("../assets/icons/parallax-occlusion.svg")),
    ("collision", include_bytes!("../assets/icons/collision.svg")),
    ("tessellation", include_bytes!("../assets/icons/tessellation.svg")),
    // The logo of the Materia Editor (icons-material.ps1), in ui::MATERIA_VIOLET.
    ("materia", include_bytes!("../assets/icons/materia.svg")),
    ("save", include_bytes!("../assets/icons/save.svg")),
    ("noise-texture", include_bytes!("../assets/icons/noise-texture.svg")),
    ("voronoi-texture", include_bytes!("../assets/icons/voronoi-texture.svg")),
    ("brick-texture", include_bytes!("../assets/icons/brick-texture.svg")),
    ("checker-texture", include_bytes!("../assets/icons/checker-texture.svg")),
    ("stripes-texture", include_bytes!("../assets/icons/stripes-texture.svg")),
    ("grunge-texture", include_bytes!("../assets/icons/grunge-texture.svg")),
    // Interface: panels, asset types, toolbar, menus (icons-ui.ps1).
    ("viewport", include_bytes!("../assets/icons/viewport.svg")),
    ("outliner", include_bytes!("../assets/icons/outliner.svg")),
    ("details", include_bytes!("../assets/icons/details.svg")),
    ("content-browser", include_bytes!("../assets/icons/content-browser.svg")),
    ("output-log", include_bytes!("../assets/icons/output-log.svg")),
    // The files of a project beside its assets (icons-project.ps1).
    ("change-mesh", include_bytes!("../assets/icons/change-mesh.svg")),
    ("readme", include_bytes!("../assets/icons/readme.svg")),
    ("changelog", include_bytes!("../assets/icons/changelog.svg")),
    ("project-settings", include_bytes!("../assets/icons/project-settings.svg")),
    ("logs-folder", include_bytes!("../assets/icons/logs-folder.svg")),
    ("console-variables", include_bytes!("../assets/icons/console-variables.svg")),
    ("import-settings", include_bytes!("../assets/icons/import-settings.svg")),
    ("audio-mixer", include_bytes!("../assets/icons/audio-mixer.svg")),
    ("document", include_bytes!("../assets/icons/document.svg")),
    ("project-browser", include_bytes!("../assets/icons/project-browser.svg")),
    ("project-template", include_bytes!("../assets/icons/project-template.svg")),
    ("folder", include_bytes!("../assets/icons/folder.svg")),
    ("folder-open", include_bytes!("../assets/icons/folder-open.svg")),
    ("folder-up", include_bytes!("../assets/icons/folder-up.svg")),
    ("folder-new", include_bytes!("../assets/icons/folder-new.svg")),
    ("edit-pivot", include_bytes!("../assets/icons/edit-pivot.svg")),
    ("browse", include_bytes!("../assets/icons/browse.svg")),
    ("reset", include_bytes!("../assets/icons/reset.svg")),
    // Drawn by hand (no VectorCraft source): Reset to Default, the scale lock,
    // the colour picker's eyedropper, material parameters.
    ("reset-default", include_bytes!("../assets/icons/reset-default.svg")),
    ("undo", include_bytes!("../assets/icons/undo.svg")),
    ("redo", include_bytes!("../assets/icons/redo.svg")),
    ("frame", include_bytes!("../assets/icons/frame.svg")),
    ("copy", include_bytes!("../assets/icons/copy.svg")),
    ("paste", include_bytes!("../assets/icons/paste.svg")),
    ("axes-actor", include_bytes!("../assets/icons/axes-actor.svg")),
    ("select-all", include_bytes!("../assets/icons/select-all.svg")),
    ("simulate", include_bytes!("../assets/icons/simulate.svg")),
    ("ai-all", include_bytes!("../assets/icons/ai-all.svg")),
    ("ai-debugger", include_bytes!("../assets/icons/ai-debugger.svg")),
    ("ai-memory", include_bytes!("../assets/icons/ai-memory.svg")),
    ("ai-noise", include_bytes!("../assets/icons/ai-noise.svg")),
    ("ai-query", include_bytes!("../assets/icons/ai-query.svg")),
    ("procedural-graph", include_bytes!("../assets/icons/procedural-graph.svg")),
    ("ai-senses", include_bytes!("../assets/icons/ai-senses.svg")),
    ("ai-smoke", include_bytes!("../assets/icons/ai-smoke.svg")),
    ("git-branch", include_bytes!("../assets/icons/git-branch.svg")),
    ("git-commit", include_bytes!("../assets/icons/git-commit.svg")),
    ("players", include_bytes!("../assets/icons/players.svg")),
    ("vertex-paint", include_bytes!("../assets/icons/vertex-paint.svg")),
    ("erase", include_bytes!("../assets/icons/erase.svg")),
    ("show-volumes", include_bytes!("../assets/icons/show-volumes.svg")),
    ("show-points", include_bytes!("../assets/icons/show-points.svg")),
    ("axes-world", include_bytes!("../assets/icons/axes-world.svg")),
    ("axes-local", include_bytes!("../assets/icons/axes-local.svg")),
    ("scale-lock", include_bytes!("../assets/icons/scale-lock.svg")),
    ("scale-unlock", include_bytes!("../assets/icons/scale-unlock.svg")),
    ("eyedropper", include_bytes!("../assets/icons/eyedropper.svg")),
    ("promote-parameter", include_bytes!("../assets/icons/promote-parameter.svg")),
    // Drawn by hand too: Fullscreen (F11), vertex snap of Edit Pivot.
    ("fullscreen", include_bytes!("../assets/icons/fullscreen.svg")),
    ("snap-vertex", include_bytes!("../assets/icons/snap-vertex.svg")),
    ("convert-constant", include_bytes!("../assets/icons/convert-constant.svg")),
    ("texture", include_bytes!("../assets/icons/texture.svg")),
    ("hdr", include_bytes!("../assets/icons/hdr.svg")),
    ("shader", include_bytes!("../assets/icons/shader.svg")),
    ("buffer", include_bytes!("../assets/icons/buffer.svg")),
    ("add-on", include_bytes!("../assets/icons/add-on.svg")),
    ("play", include_bytes!("../assets/icons/play.svg")),
    ("pause", include_bytes!("../assets/icons/pause.svg")),
    ("stop", include_bytes!("../assets/icons/stop.svg")),
    ("restart", include_bytes!("../assets/icons/restart.svg")),
    ("move", include_bytes!("../assets/icons/move.svg")),
    ("rotate", include_bytes!("../assets/icons/rotate.svg")),
    ("scale", include_bytes!("../assets/icons/scale.svg")),
    ("snap-grid", include_bytes!("../assets/icons/snap-grid.svg")),
    ("snap-angle", include_bytes!("../assets/icons/snap-angle.svg")),
    ("snap-scale", include_bytes!("../assets/icons/snap-scale.svg")),
    ("lit", include_bytes!("../assets/icons/lit.svg")),
    ("unlit", include_bytes!("../assets/icons/unlit.svg")),
    ("wireframe", include_bytes!("../assets/icons/wireframe.svg")),
    ("camera-speed", include_bytes!("../assets/icons/camera-speed.svg")),
    ("view-quality", include_bytes!("../assets/icons/view-quality.svg")),
    ("virtual-shadow", include_bytes!("../assets/icons/virtual-shadow.svg")),
    ("visualize", include_bytes!("../assets/icons/visualize.svg")),
    ("overview-final", include_bytes!("../assets/icons/overview-final.svg")),
    ("shader-complexity", include_bytes!("../assets/icons/shader-complexity.svg")),
    ("eject", include_bytes!("../assets/icons/eject.svg")),
    ("possess", include_bytes!("../assets/icons/possess.svg")),
    ("layers", include_bytes!("../assets/icons/layers.svg")),
    ("compile", include_bytes!("../assets/icons/compile.svg")),
    ("compile-stale", include_bytes!("../assets/icons/compile-stale.svg")),
    ("compile-error", include_bytes!("../assets/icons/compile-error.svg")),
    ("package", include_bytes!("../assets/icons/package.svg")),
    ("success", include_bytes!("../assets/icons/success.svg")),
    ("warning", include_bytes!("../assets/icons/warning.svg")),
    ("error", include_bytes!("../assets/icons/error.svg")),
    ("drop-not-allowed", include_bytes!("../assets/icons/drop-not-allowed.svg")),
    ("tree-lines", include_bytes!("../assets/icons/tree-lines.svg")),
    ("sticky-parents", include_bytes!("../assets/icons/sticky-parents.svg")),
    ("more-vertical", include_bytes!("../assets/icons/more-vertical.svg")),
    ("bell", include_bytes!("../assets/icons/bell.svg")),
    ("create", include_bytes!("../assets/icons/create.svg")),
    ("duplicate", include_bytes!("../assets/icons/duplicate.svg")),
    ("trash", include_bytes!("../assets/icons/trash.svg")),
    ("rename", include_bytes!("../assets/icons/rename.svg")),
    ("open", include_bytes!("../assets/icons/open.svg")),
    ("search", include_bytes!("../assets/icons/search.svg")),
    ("skeleton", include_bytes!("../assets/icons/skeleton.svg")),
    ("motion-set", include_bytes!("../assets/icons/motion-set.svg")),
    ("tag", include_bytes!("../assets/icons/tag.svg")),
    ("show", include_bytes!("../assets/icons/show.svg")),
    ("facet", include_bytes!("../assets/icons/facet.svg")),
    ("patina", include_bytes!("../assets/icons/patina.svg")),
    ("appearance", include_bytes!("../assets/icons/appearance.svg")),
    ("startup", include_bytes!("../assets/icons/startup.svg")),
    ("language", include_bytes!("../assets/icons/language.svg")),
    ("keyboard", include_bytes!("../assets/icons/keyboard.svg")),
    ("info", include_bytes!("../assets/icons/info.svg")),
    ("update", include_bytes!("../assets/icons/update.svg")),
    ("export", include_bytes!("../assets/icons/export.svg")),
    ("import", include_bytes!("../assets/icons/import.svg")),
    // The OxideEngine Link add-on for Blender (icons-blender.ps1).
    ("blender-link", include_bytes!("../assets/icons/blender-link.svg")),
    ("physics-cube", include_bytes!("../assets/icons/physics-cube.svg")),
    ("physics-sphere", include_bytes!("../assets/icons/physics-sphere.svg")),
    // Particle effects editor (handwritten, not from icons-ui.ps1).
    ("loop", include_bytes!("../assets/icons/loop.svg")),
    ("fx-emission", include_bytes!("../assets/icons/fx-emission.svg")),
    ("fx-shape", include_bytes!("../assets/icons/fx-shape.svg")),
    ("fx-motion", include_bytes!("../assets/icons/fx-motion.svg")),
    ("fx-color", include_bytes!("../assets/icons/fx-color.svg")),
    ("fx-size", include_bytes!("../assets/icons/fx-size.svg")),
    ("fx-blending", include_bytes!("../assets/icons/fx-blending.svg")),
    ("fx-spawn-rate", include_bytes!("../assets/icons/fx-spawn-rate.svg")),
    ("fx-burst", include_bytes!("../assets/icons/fx-burst.svg")),
    ("fx-lifetime", include_bytes!("../assets/icons/fx-lifetime.svg")),
    ("fx-mesh-surface", include_bytes!("../assets/icons/fx-mesh-surface.svg")),
    ("fx-rotation", include_bytes!("../assets/icons/fx-rotation.svg")),
    ("fx-gravity", include_bytes!("../assets/icons/fx-gravity.svg")),
    ("fx-drag", include_bytes!("../assets/icons/fx-drag.svg")),
    ("fx-turbulence", include_bytes!("../assets/icons/fx-turbulence.svg")),
    ("fx-attractor", include_bytes!("../assets/icons/fx-attractor.svg")),
    ("fx-vortex", include_bytes!("../assets/icons/fx-vortex.svg")),
    ("fx-vector-field", include_bytes!("../assets/icons/fx-vector-field.svg")),
    ("fx-collision", include_bytes!("../assets/icons/fx-collision.svg")),
    // The weather (docs/brand/icons/icons-weather.ps1).
    ("weather-clear", include_bytes!("../assets/icons/weather-clear.svg")),
    ("weather-partly_cloudy", include_bytes!("../assets/icons/weather-partly_cloudy.svg")),
    ("weather-cloudy", include_bytes!("../assets/icons/weather-cloudy.svg")),
    ("weather-overcast", include_bytes!("../assets/icons/weather-overcast.svg")),
    ("weather-foggy", include_bytes!("../assets/icons/weather-foggy.svg")),
    ("weather-light_rain", include_bytes!("../assets/icons/weather-light_rain.svg")),
    ("weather-rain", include_bytes!("../assets/icons/weather-rain.svg")),
    ("weather-thunderstorm", include_bytes!("../assets/icons/weather-thunderstorm.svg")),
    ("weather-light_snow", include_bytes!("../assets/icons/weather-light_snow.svg")),
    ("weather-snow", include_bytes!("../assets/icons/weather-snow.svg")),
    ("weather-blizzard", include_bytes!("../assets/icons/weather-blizzard.svg")),
    ("weather-dust", include_bytes!("../assets/icons/weather-dust.svg")),
    ("weather-dust_storm", include_bytes!("../assets/icons/weather-dust_storm.svg")),
    ("weather-preset", include_bytes!("../assets/icons/weather-preset.svg")),
    ("climate", include_bytes!("../assets/icons/climate.svg")),
    ("preview-weather", include_bytes!("../assets/icons/preview-weather.svg")),
    ("fx-camera-box", include_bytes!("../assets/icons/fx-camera-box.svg")),
    ("fx-ground-surface", include_bytes!("../assets/icons/fx-ground-surface.svg")),
    ("fx-wind", include_bytes!("../assets/icons/fx-wind.svg")),
    ("fx-sprite", include_bytes!("../assets/icons/fx-sprite.svg")),
    ("fx-ribbon", include_bytes!("../assets/icons/fx-ribbon.svg")),
    ("move-up", include_bytes!("../assets/icons/move-up.svg")),
    ("move-down", include_bytes!("../assets/icons/move-down.svg")),
    // Terreno (icons-terrain.ps1).
    ("terrain", include_bytes!("../assets/icons/terrain.svg")),
    ("terrain-raise", include_bytes!("../assets/icons/terrain-raise.svg")),
    ("terrain-lower", include_bytes!("../assets/icons/terrain-lower.svg")),
    ("terrain-smooth", include_bytes!("../assets/icons/terrain-smooth.svg")),
    ("terrain-flatten", include_bytes!("../assets/icons/terrain-flatten.svg")),
    ("terrain-noise", include_bytes!("../assets/icons/terrain-noise.svg")),
    ("terrain-ramp", include_bytes!("../assets/icons/terrain-ramp.svg")),
    ("terrain-paint", include_bytes!("../assets/icons/terrain-paint.svg")),
    ("foliage", include_bytes!("../assets/icons/foliage.svg")),
    // Dock tab bar: tabs on several rows (handwritten).
    ("tabs-wrap", include_bytes!("../assets/icons/tabs-wrap.svg")),
    // Live stage (icons-stage.ps1).
    ("fixture", include_bytes!("../assets/icons/fixture.svg")),
    ("projector", include_bytes!("../assets/icons/projector.svg")),
    ("screen", include_bytes!("../assets/icons/screen.svg")),
    ("laser", include_bytes!("../assets/icons/laser.svg")),
    ("laser-zone", include_bytes!("../assets/icons/laser-zone.svg")),
    ("laser-stop", include_bytes!("../assets/icons/laser-stop.svg")),
    ("dmx", include_bytes!("../assets/icons/dmx.svg")),
    // Live inputs (icons-stage.ps1).
    ("line-in", include_bytes!("../assets/icons/line-in.svg")),
    ("midi-clock", include_bytes!("../assets/icons/midi-clock.svg")),
];

use oxide_materia::icons::PREFIX;

/// Source of the GPUI resources: the OxideEngine icons, then those of
/// `gpui-component`.
pub struct EditorAssets;

impl AssetSource for EditorAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(name) = path.strip_prefix(PREFIX).and_then(|rest| rest.strip_suffix(".svg")) {
            if name.starts_with(crate::addons::ICON_PREFIX) {
                return Ok(crate::addons::icon_bytes(name).map(Cow::Owned));
            }
            return Ok(ICONS.iter().find(|(icon, _)| *icon == name).map(|(_, bytes)| Cow::Borrowed(*bytes)));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut out: Vec<SharedString> = ICONS
            .iter()
            .map(|(name, _)| SharedString::from(format!("{PREFIX}{name}.svg")))
            .filter(|full| full.starts_with(path))
            .collect();
        out.extend(gpui_kit_assets::Assets.list(path)?);
        Ok(out)
    }
}

pub fn exists(name: &str) -> bool {
    ICONS.iter().any(|(icon, _)| *icon == name)
}

pub use oxide_materia::icons::{component, icon};

/// The type of an Outliner entity, deduced from its components.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EntityIcon {
    /// An instance of an actor (`Actor`): the actor says which icon (`actor_icon`).
    Actor,
    /// A camera on a rail (`CameraRail`).
    CameraRail,
    Camera,
    /// Where the player starts (`PlayerStart`).
    PlayerStart,
    DirectionalLight,
    PointLight,
    SpotLight,
    RenderSettings,
    Sky,
    ZoneSphere,
    ZoneRegion,
    /// A water body (`WaterBody`): ocean, lake or river.
    Water,
    /// A Flow domain and its modifiers.
    FlowDomain,
    FlowModifier,
    FogVolume,
    ReflectionProbe,
    Decal,
    AudioEmitter,
    /// Entity with a Tarsia script (`TarsiaScript`).
    Script,
    Particles,
    /// A Gaussian splat cloud (`GaussianSplat`).
    Splat,
    /// Entity with an `Animator` (animated character).
    Animated,
    Terrain,
    LandscapePath,
    /// What a graph places in an area (`ProceduralContent`).
    Procedural,
    /// Asks an AI query from where it stands (`AiQueryTester`).
    QueryTester,
    /// Root of the game UI.
    UiRoot,
    /// The level's settings (`LevelMusic`, `LevelPatches`): under the Level
    /// row of the Outliner, edited in Level Settings.
    LevelSettings,
    /// Stage devices of the Live module.
    Fixture,
    Projector,
    Screen,
    Laser,
    LaserZone,
    /// Instance of a glTF (imported scene).
    Scene,
    /// A shape described by data (`Shape`), one icon per shape: the game says which
    /// (`shape_called`).
    Cube,
    Sphere,
    Plane,
    Cylinder,
    Capsule,
    Mesh,
    /// Empty entity with children.
    Group,
    #[default]
    Empty,
}

impl EntityIcon {
    /// In order of precedence: the first one the entity has wins. First the
    /// "main" types (camera, lights, volumes, decal, mesh), then those that
    /// are usually added to an object (sound, particles): a cube with an
    /// Audio Emitter stays a cube, with the sound as a badge next to the name.
    pub const DETECTED: [EntityIcon; 40] = [
        Self::Actor,
        Self::LevelSettings,
        Self::CameraRail,
        Self::Camera,
        Self::PlayerStart,
        Self::DirectionalLight,
        Self::PointLight,
        Self::SpotLight,
        Self::RenderSettings,
        Self::Sky,
        Self::ZoneSphere,
        Self::ZoneRegion,
        Self::Water,
        Self::FlowDomain,
        Self::FlowModifier,
        Self::FogVolume,
        Self::ReflectionProbe,
        Self::Decal,
        Self::Terrain,
        Self::LandscapePath,
        Self::Procedural,
        Self::QueryTester,
        Self::UiRoot,
        Self::Fixture,
        Self::Projector,
        Self::Screen,
        Self::Laser,
        Self::LaserZone,
        Self::Animated,
        Self::Cube,
        Self::Sphere,
        Self::Plane,
        Self::Cylinder,
        Self::Capsule,
        Self::Mesh,
        Self::Splat,
        Self::Particles,
        Self::AudioEmitter,
        Self::Script,
        Self::Scene,
    ];

    /// Short names of the components that identify the type: the game's
    /// reflection schema gives the full path (which changes between
    /// Bevy versions and OxideEngine crates).
    pub fn component_names(self) -> &'static [&'static str] {
        match self {
            Self::Actor => &["Actor"],
            Self::CameraRail => &["CameraRail"],
            Self::Camera => &["Camera3d", "Camera2d"],
            Self::PlayerStart => &["PlayerStart"],
            Self::DirectionalLight => &["DirectionalLight"],
            Self::PointLight => &["PointLight"],
            Self::SpotLight => &["SpotLight"],
            Self::RenderSettings => &["RenderSettings"],
            Self::Sky => &["Sky"],
            Self::ZoneSphere => &["ZoneSphere"],
            Self::ZoneRegion => &["ZoneRegion"],
            Self::Water => &["WaterBody"],
            Self::FlowDomain => &["FlowDomain"],
            Self::FlowModifier => &["FlowModifier"],
            Self::FogVolume => &["FogVolume"],
            Self::ReflectionProbe => &["ReflectionProbe"],
            Self::Decal => &["Decal", "ForwardDecal", "ClusteredDecal"],
            Self::AudioEmitter => &["AudioEmitter"],
            Self::Script => &["TarsiaScript"],
            Self::Particles => &["ParticleEffect"],
            Self::Splat => &["GaussianSplat"],
            Self::Animated => &["Animator"],
            // In Bevy 0.20 the root of an instantiated glTF is `WorldAssetRoot`.
            Self::Scene => &["SceneRoot", "WorldAssetRoot", "ImportedScene", "AssetInstance"],
            Self::Terrain => &["Terrain"],
            Self::LandscapePath => &["LandscapeSpline"],
            Self::Procedural => &["ProceduralContent"],
            Self::QueryTester => &["AiQueryTester"],
            Self::UiRoot => &["UiRoot"],
            Self::LevelSettings => &["LevelMusic", "LevelPatches", "LargeWorld"],
            Self::Fixture => &["Fixture"],
            Self::Projector => &["Projector"],
            Self::Screen => &["Screen"],
            Self::Laser => &["LaserProjector"],
            Self::LaserZone => &["LaserZone"],
            // Every shape has the same component: the first one is detected,
            // then the value of `Shape` says which (`shape_called`).
            Self::Cube | Self::Sphere | Self::Plane | Self::Cylinder | Self::Capsule => &["Shape"],
            Self::Mesh => &["Mesh3d"],
            Self::Group | Self::Empty => &[],
        }
    }

    pub fn svg_name(self) -> &'static str {
        match self {
            Self::Actor => "actor",
            Self::CameraRail => "camera-rail",
            Self::Camera => "camera",
            Self::PlayerStart => "player-start",
            Self::DirectionalLight => "light-directional",
            Self::PointLight => "light-point",
            Self::SpotLight => "light-spot",
            Self::RenderSettings => "render-settings",
            Self::Sky => "sky",
            Self::ZoneSphere => "zone-sphere",
            Self::ZoneRegion => "zone-region",
            Self::Water => "water-ocean",
            Self::FlowDomain => "flow-domain",
            Self::FlowModifier => "flow-source",
            Self::FogVolume => "fog",
            Self::ReflectionProbe => "probe",
            Self::Decal => "decal",
            Self::AudioEmitter => "audio",
            Self::Script => "script",
            Self::Particles => "particles",
            Self::Splat => "splat",
            Self::Animated => "animation",
            Self::Terrain => "terrain",
            Self::LandscapePath => "landscape-path",
            Self::Procedural => "procedural-graph",
            Self::QueryTester => "ai-query",
            Self::UiRoot => "ui",
            Self::LevelSettings => "level-settings",
            Self::Fixture => "fixture",
            Self::Projector => "projector",
            Self::Screen => "screen",
            Self::Laser => "laser",
            Self::LaserZone => "laser-zone",
            Self::Scene => "scene",
            Self::Cube => "shape-cube",
            Self::Sphere => "shape-sphere",
            Self::Plane => "shape-plane",
            Self::Cylinder => "shape-cylinder",
            Self::Capsule => "shape-capsule",
            Self::Mesh => "mesh",
            Self::Group => "group",
            Self::Empty => "empty",
        }
    }

    /// Icon colour, by family (`oxide_protocol::icon_colors`, shared with the
    /// viewport icons): clay meshes, warm lights, white cameras, blue
    /// environment, violet sound and effects, cyan UI, coral stage devices.
    pub fn color(self) -> u32 {
        match self {
            Self::Actor => colors::ACTOR,
            Self::Camera | Self::CameraRail => colors::CAMERA,
            Self::PlayerStart => colors::PLAYER_START,
            Self::DirectionalLight | Self::PointLight | Self::SpotLight => colors::LIGHT,
            Self::RenderSettings => colors::RENDER_SETTINGS,
            Self::Sky => colors::SKY,
            Self::ZoneSphere | Self::ZoneRegion => colors::ZONE,
            Self::Water | Self::FlowDomain | Self::FlowModifier => colors::WATER,
            Self::FogVolume => colors::FOG,
            Self::ReflectionProbe => colors::REFLECTION_PROBE,
            Self::Decal => colors::DECAL,
            Self::AudioEmitter => colors::AUDIO,
            Self::Script => colors::SCRIPT,
            Self::Particles => colors::PARTICLES,
            Self::Splat => colors::SPLAT,
            Self::Animated => colors::ANIMATED,
            Self::Terrain | Self::LandscapePath => colors::TERRAIN,
            Self::Procedural => colors::PROCEDURAL,
            Self::QueryTester => colors::AI,
            Self::UiRoot => colors::UI,
            Self::LevelSettings => colors::LEVEL_SETTINGS,
            Self::Fixture | Self::Projector | Self::Screen | Self::Laser | Self::LaserZone => colors::LIVE,
            Self::Scene => colors::SCENE,
            Self::Cube | Self::Sphere | Self::Plane | Self::Cylinder | Self::Capsule | Self::Mesh => colors::MESH,
            Self::Group => colors::GROUP,
            Self::Empty => colors::EMPTY,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Actor => oxide_protocol::actors::LABEL,
            Self::CameraRail => "Camera Rail",
            Self::Camera => "Camera",
            Self::PlayerStart => "Player Start",
            Self::DirectionalLight => "Directional Light",
            Self::PointLight => "Point Light",
            Self::SpotLight => "Spot Light",
            Self::RenderSettings => "Render Settings",
            Self::Sky => "Sky",
            Self::ZoneSphere => "Sphere Zone",
            Self::ZoneRegion => "Region Zone",
            Self::Water => "Water",
            Self::FlowDomain => "Flow Domain",
            Self::FlowModifier => "Flow Modifier",
            Self::FogVolume => "Fog Volume",
            Self::ReflectionProbe => "Reflection Probe",
            Self::Decal => "Decal",
            Self::AudioEmitter => "Audio Emitter",
            Self::Particles => "Particle Effect",
            Self::Splat => "Gaussian Splat",
            Self::Script => "Tarsia Script",
            Self::Animated => "Animated Character",
            Self::Terrain => "Terrain",
            Self::LandscapePath => "Landscape Path",
            Self::Procedural => "Procedural Content",
            Self::QueryTester => "AI Query Tester",
            Self::UiRoot => "UI Root",
            Self::LevelSettings => "Level Settings",
            Self::Fixture => "Fixture",
            Self::Projector => "Projector",
            Self::Screen => "Screen",
            Self::Laser => "Laser",
            Self::LaserZone => "Laser Zone",
            Self::Scene => "Scene Instance",
            Self::Cube => "Cube",
            Self::Sphere => "Sphere",
            Self::Plane => "Plane",
            Self::Cylinder => "Cylinder",
            Self::Capsule => "Capsule",
            Self::Mesh => "Mesh",
            Self::Group => "Group",
            Self::Empty => "Empty",
        }
    }

    pub fn is_shape(self) -> bool {
        matches!(self, Self::Cube | Self::Sphere | Self::Plane | Self::Cylinder | Self::Capsule)
    }
}

/// The icon of an actor by the name it gives (`door`, `character`…). Without one of its
/// own it is that of any actor.
pub fn actor_icon(name: &str) -> &'static str {
    let own = |icon: &&(&'static str, &[u8])| icon.0.strip_prefix("actor-") == Some(name);
    if let Some((icon, _)) = ICONS.iter().find(own) {
        return icon;
    }
    match name {
        "camera" => "camera",
        "effect" => "particles",
        "ai-agent" => "ai-debugger",
        "sound" => "audio",
        "player" => "player-start",
        "player-third-person" => "player-third-person",
        "player-first-person" => "player-first-person",
        _ => "actor",
    }
}

/// The full path of every recognized type, looked up in the schema by
/// short name. Only the registered components: an unknown type would make
/// the whole BRP query fail.
pub fn detection_types(type_paths: impl Iterator<Item = String>) -> Vec<(EntityIcon, String)> {
    let mut out = Vec::new();
    for path in type_paths {
        // `bevy_light::point_light::PointLight` → `PointLight`; the generics are left out.
        if path.contains('<') {
            continue;
        }
        let short = path.rsplit("::").next().unwrap_or(&path);
        if let Some(kind) = EntityIcon::DETECTED.into_iter().find(|kind| kind.component_names().contains(&short)) {
            out.push((kind, path));
        }
    }
    out.sort_by_key(|(kind, path)| (EntityIcon::DETECTED.iter().position(|k| k == kind), path.clone()));
    out
}

/// The other recognized types besides the icon one, for the badges.
pub fn extras(found: &[EntityIcon], primary: EntityIcon) -> Vec<EntityIcon> {
    let mut out: Vec<EntityIcon> = Vec::new();
    // What an actor is made of is its own business.
    if primary == EntityIcon::Actor {
        return out;
    }
    for kind in EntityIcon::DETECTED {
        // A decal also has internal mesh components, and a shape makes its
        // own mesh, and a Camera Rail is a camera: they do not count.
        let implied = (kind == EntityIcon::Mesh && (primary == EntityIcon::Decal || primary.is_shape())) || (kind == EntityIcon::Camera && primary == EntityIcon::CameraRail);
        if kind != primary && !implied && found.contains(&kind) && !out.contains(&kind) {
            out.push(kind);
        }
    }
    out
}

/// The shape with this name; one that it does not know is a cube, `Shape`'s default.
pub fn shape_called(name: Option<&str>) -> EntityIcon {
    match name {
        Some("Sphere") => EntityIcon::Sphere,
        Some("Plane") => EntityIcon::Plane,
        Some("Cylinder") => EntityIcon::Cylinder,
        Some("Capsule") => EntityIcon::Capsule,
        _ => EntityIcon::Cube,
    }
}

/// The type of an entity given the components found (`has`) and whether it has children.
pub fn classify(found: &[EntityIcon], has_children: bool) -> EntityIcon {
    EntityIcon::DETECTED
        .into_iter()
        .find(|kind| found.contains(kind))
        .unwrap_or(if has_children { EntityIcon::Group } else { EntityIcon::Empty })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_embedded() {
        for kind in EntityIcon::DETECTED.into_iter().chain([EntityIcon::Group, EntityIcon::Empty]) {
            assert!(ICONS.iter().any(|(name, _)| *name == kind.svg_name()), "{kind:?}");
        }
        // The icons of Add Component.
        use crate::component_info::{CAMERA_RAIL, CAMERAMAN, DRAW_IN_VIRTUAL_TEXTURE, LANDSCAPE_SPLINE};
        for component in [CAMERAMAN, CAMERA_RAIL, LANDSCAPE_SPLINE, DRAW_IN_VIRTUAL_TEXTURE] {
            let name = crate::component_info::icon(component).unwrap();
            assert!(ICONS.iter().any(|(embedded, _)| *embedded == name), "{component}");
        }
        for kind in crate::panels::PanelKind::OWN {
            assert!(ICONS.iter().any(|(name, _)| *name == kind.icon()), "the panel {}", kind.title());
        }
        for (name, bytes) in ICONS {
            let text = std::str::from_utf8(bytes).unwrap();
            assert!(text.contains("<svg"), "{name}");
        }
        // One that is in the folder and not in the list is never seen, and nobody says it.
        for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons")).unwrap() {
            let path = file.unwrap().path();
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            assert!(path.extension().is_none_or(|kind| kind != "svg") || ICONS.iter().any(|(embedded, _)| *embedded == name), "{name}");
        }
    }

    #[test]
    fn detection_uses_short_names_and_precedence() {
        let types = detection_types(
            [
                "bevy_mesh::components::Mesh3d",
                "bevy_camera::components::Camera3d",
                "bevy_light::point_light::PointLight",
                "bevy_asset::handle::Handle<Mesh>",
                "bevy_transform::components::transform::Transform",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        let kinds: Vec<EntityIcon> = types.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds, vec![EntityIcon::Camera, EntityIcon::PointLight, EntityIcon::Mesh]);
        // The template cube also has an Audio Emitter: it stays a mesh, the sound is a badge.
        let cube = [EntityIcon::AudioEmitter, EntityIcon::Mesh];
        assert_eq!(classify(&cube, false), EntityIcon::Mesh);
        assert_eq!(extras(&cube, EntityIcon::Mesh), vec![EntityIcon::AudioEmitter]);
        assert_eq!(classify(&[EntityIcon::Mesh, EntityIcon::Camera], false), EntityIcon::Camera);
        assert_eq!(classify(&[], true), EntityIcon::Group);
        assert_eq!(classify(&[], false), EntityIcon::Empty);
    }

    #[test]
    fn shapes_have_their_own_icon() {
        // `Shape` is detected once (as the cube), not once per shape.
        let types = detection_types(
            ["oxide_runtime::primitives::Shape", "bevy_mesh::components::Mesh3d"].into_iter().map(str::to_owned),
        );
        let kinds: Vec<EntityIcon> = types.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds, vec![EntityIcon::Cube, EntityIcon::Mesh]);
        let shapes = ["Sphere", "Plane", "Cylinder", "Capsule", "Cuboid"].map(|name| shape_called(Some(name)));
        assert_eq!(shapes, [EntityIcon::Sphere, EntityIcon::Plane, EntityIcon::Cylinder, EntityIcon::Capsule, EntityIcon::Cube]);
        assert_eq!(shape_called(None), EntityIcon::Cube);
        // A sphere with its mesh is a sphere, without a Mesh badge; a camera still wins.
        let sphere = [EntityIcon::Sphere, EntityIcon::Mesh, EntityIcon::AudioEmitter];
        assert_eq!(classify(&sphere, false), EntityIcon::Sphere);
        assert_eq!(extras(&sphere, EntityIcon::Sphere), vec![EntityIcon::AudioEmitter]);
        assert_eq!(classify(&[EntityIcon::Camera, EntityIcon::Capsule], false), EntityIcon::Camera);
    }
}
