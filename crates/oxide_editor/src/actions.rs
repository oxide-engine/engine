//! The editor commands. Every command is a GPUI action with a stable id, a
//! name and a default shortcut: menus, command palette (Ctrl+P),
//! custom shortcuts (Editor Preferences) and external control all go
//! through here, so they do the same thing.

use crate::i18n::tr;
use crate::session::Session;
use crate::workspace::unsaved::{Leaving, confirm_leaving};
use crate::workspace::{OutputDrawer, Workspace};
use gpui::{Action, App, KeyBinding, NoAction, PathPromptOptions, actions};
use oxide_protocol::GizmoMode;
use oxide_protocol::editing::{EntityKind, ViewMode};
use std::path::PathBuf;
use std::sync::RwLock;

// Those of the graph come with it: the same types here and in the browser.
pub use oxide_materia::actions::{Copy, Delete, Duplicate, GizmoRotate, GizmoScale, GizmoTranslate, GraphAddNode, GraphComment, GraphFrame, GraphNodePreview, Paste, Redo, SaveScene, SelectAll, SelectNone, ToggleGameView, Undo};

actions!(
    oxide_editor,
    [
        OpenProject,
        ImportAssets,
        PackageProject,
        InstallBlenderAddon,
        NewScene,
        OpenScene,
        SaveSceneAs,
        ResetLayout,
        RestartGame,
        ReloadLevel,
        TogglePlay,
        Stop,
        ToggleEject,
        Simulate,
        ReleaseMouse,
        OpenPreferences,
        OpenAddons,
        OpenProjectSettings,
        ShowShortcuts,
        OpenLogsFolder,
        ProjectReadme,
        ShowChangelog,
        CheckForUpdates,
        ShowAbout,
        Quit,
        Rename,
        CreateActor,
        ApplyActor,
        UnpackActor,
        BrowseToAsset,
        EditAsset,
        CommandPalette,
        ShowLandscape,
        ShowConsoleVariables,
        ShowWater,
        ShowPlayers,
        ShowAiDebugger,
        ToggleGit,
        ShowVertexPaint,
        ShowReferenceViewer,
        ShowLive,
        ShowFindInProject,
        ShowTrackTimeline,
        ShowLevelSettings,
        ShowLargeWorld,
        ShowReferences,
        ToggleOutputLog,
        ToggleFullscreen,
        AddEmpty,
        AddCube,
        AddSphere,
        AddPlane,
        AddCylinder,
        AddCapsule,
        AddPhysicsCube,
        AddPhysicsSphere,
        AddDirectionalLight,
        AddPointLight,
        AddSpotLight,
        AddCamera,
        AddCameraRail,
        AddThirdPersonPlayer,
        AddFirstPersonPlayer,
        AddPlayerStart,
        AddRenderSettings,
        AddSky,
        AddZoneSphere,
        AddZoneRegion,
        AddOcean,
        AddLake,
        AddRiver,
        AddFlowDomain,
        AddFlowSource,
        AddFlowDrain,
        AddFogVolume,
        AddReflectionProbe,
        AddDecal,
        AddGroundDecal,
        AddLandscapePath,
        AddProcedural,
        AddAudioEmitter,
        AddParticleEffect,
        AddGaussianSplat,
        AddTerrain,
        AddUiRoot,
        AddFixture,
        AddProjector,
        AddScreen,
        AddLaser,
        AddLaserZone,
        LaserStop,
        ToggleShow,
        LaunchShow,
        ShowOutputs,
        GizmoSpaceToggle,
        FrameSelected,
        ToggleLookThrough,
        PreviewWeatherOff,
        ViewLit,
        ViewUnlit,
        ViewWireframe,
        ViewShaderComplexity,
        ToggleOverviewFinal,
    ]
);

/// An editor command.
pub struct CommandDef {
    /// Stable id, used in the preferences and by external control.
    pub id: &'static str,
    /// English name (translated with `tr`).
    pub label: &'static str,
    pub category: &'static str,
    pub default_key: Option<&'static str>,
    pub action: Act,
}

/// What a command does.
#[derive(Clone, Copy)]
pub enum Act {
    Own(fn() -> Box<dyn Action>),
    /// It belongs to an add-on (`addons`).
    Addon(AddonAct),
}

#[derive(Clone, Copy)]
pub struct AddonAct {
    pub icon: &'static str,
    pub tooltip: &'static str,
    /// The menus it is in, as in the manifest.
    pub menus: &'static [&'static str],
}

/// The command of an add-on, by id.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = oxide_editor, no_json)]
pub struct RunAddonCommand(pub &'static str);

impl CommandDef {
    pub fn action(&self) -> Box<dyn Action> {
        match self.action {
            Act::Own(make) => make(),
            Act::Addon(_) => Box::new(RunAddonCommand(self.id)),
        }
    }

    pub fn addon(&self) -> Option<AddonAct> {
        match self.action {
            Act::Own(_) => None,
            Act::Addon(act) => Some(act),
        }
    }
}

/// The commands of the add-ons that are on.
static ADDON_COMMANDS: RwLock<Vec<&'static CommandDef>> = RwLock::new(Vec::new());

/// Replaces the commands of the add-ons, with their shortcuts.
pub fn set_addon_commands(commands: Vec<&'static CommandDef>, cx: &mut App) {
    let gone = std::mem::replace(&mut *ADDON_COMMANDS.write().unwrap(), commands);
    // GPUI does not forget a shortcut: one that nobody has any more does nothing.
    let gone = gone.iter().filter_map(|command| keystroke_for(command, cx)).filter_map(|key| KeyBinding::load(&key, Box::new(NoAction), None, false, None, cx).ok()).collect::<Vec<_>>();
    cx.bind_keys(gone);
    apply_keybindings(cx);
}

pub fn addon_commands() -> Vec<&'static CommandDef> {
    ADDON_COMMANDS.read().unwrap().clone()
}

/// All the commands: those of the editor, then those of the add-ons.
pub fn all() -> impl Iterator<Item = &'static CommandDef> {
    COMMANDS.iter().chain(addon_commands())
}

macro_rules! command {
    ($id:literal, $label:literal, $category:literal, $key:expr, $action:expr) => {
        CommandDef {
            id: $id,
            label: $label,
            category: $category,
            default_key: $key,
            action: Act::Own(|| Box::new($action)),
        }
    };
}

/// The commands of the editor, in palette order.
pub const COMMANDS: &[CommandDef] = &[
    command!("file.open_project", "Open Project…", "File", None, OpenProject),
    command!("file.import_assets", "Import All Assets", "File", None, ImportAssets),
    command!("file.package_project", "Package Project…", "File", None, PackageProject),
    command!("tools.install_blender_addon", "Install Blender Add-on…", "Tools", None, InstallBlenderAddon),
    command!("file.new_scene", "New Scene…", "File", Some("ctrl-n"), NewScene),
    command!("file.open_scene", "Open Scene…", "File", Some("ctrl-o"), OpenScene),
    command!("file.save_scene", "Save Scene", "File", Some("ctrl-s"), SaveScene),
    command!("file.save_scene_as", "Save Scene As…", "File", None, SaveSceneAs),
    command!("file.exit", "Exit", "File", None, Quit),
    command!("edit.undo", "Undo", "Edit", Some("ctrl-z"), Undo),
    command!("edit.redo", "Redo", "Edit", Some("ctrl-y"), Redo),
    command!("edit.copy", "Copy", "Edit", Some("ctrl-c"), Copy),
    command!("edit.paste", "Paste", "Edit", Some("ctrl-v"), Paste),
    command!("edit.duplicate", "Duplicate", "Edit", Some("ctrl-d"), Duplicate),
    command!("edit.delete", "Delete", "Edit", Some("delete"), Delete),
    command!("edit.rename", "Rename", "Edit", Some("f2"), Rename),
    command!("edit.browse", "Show in Content Browser", "Edit", Some("ctrl-b"), BrowseToAsset),
    command!("edit.edit_asset", "Edit Asset", "Edit", Some("ctrl-e"), EditAsset),
    command!("edit.create_actor", "Create Actor…", "Edit", None, CreateActor),
    command!("edit.apply_actor", "Apply to Actor", "Edit", None, ApplyActor),
    command!("edit.unpack_actor", "Unpack Actor", "Edit", None, UnpackActor),
    command!("edit.references", "Show References", "Edit", Some("alt-shift-r"), ShowReferences),
    command!("edit.select_all", "Select All", "Edit", Some("ctrl-a"), SelectAll),
    command!("edit.select_none", "Select None", "Edit", None, SelectNone),
    command!("edit.preferences", "Editor Preferences…", "Edit", None, OpenPreferences),
    command!("edit.addons", "Add-ons…", "Edit", None, OpenAddons),
    command!("edit.project_settings", "Project Settings…", "Edit", None, OpenProjectSettings),
    command!("help.shortcuts", "Keyboard Shortcuts", "Help", None, ShowShortcuts),
    command!("help.project_readme", "Project README", "Help", None, ProjectReadme),
    command!("help.open_logs_folder", "Open Logs Folder", "Help", None, OpenLogsFolder),
    command!("help.changelog", "Changelog", "Help", None, ShowChangelog),
    command!("help.check_updates", "Check for Updates", "Help", None, CheckForUpdates),
    command!("help.about", "About OxideEngine", "Help", None, ShowAbout),
    command!("add.empty", "Add Empty", "Add", None, AddEmpty),
    command!("add.cube", "Add Cube", "Add", None, AddCube),
    command!("add.sphere", "Add Sphere", "Add", None, AddSphere),
    command!("add.plane", "Add Plane", "Add", None, AddPlane),
    command!("add.cylinder", "Add Cylinder", "Add", None, AddCylinder),
    command!("add.capsule", "Add Capsule", "Add", None, AddCapsule),
    command!("add.physics_cube", "Add Physics Cube", "Add", None, AddPhysicsCube),
    command!("add.physics_sphere", "Add Physics Sphere", "Add", None, AddPhysicsSphere),
    command!("add.directional_light", "Add Directional Light", "Add", None, AddDirectionalLight),
    command!("add.point_light", "Add Point Light", "Add", None, AddPointLight),
    command!("add.spot_light", "Add Spot Light", "Add", None, AddSpotLight),
    command!("add.camera", "Add Camera", "Add", None, AddCamera),
    command!("add.camera_rail", "Add Camera Rail", "Add", None, AddCameraRail),
    command!("add.third_person_player", "Add Third Person Player", "Add", None, AddThirdPersonPlayer),
    command!("add.first_person_player", "Add First Person Player", "Add", None, AddFirstPersonPlayer),
    command!("add.player_start", "Add Player Start", "Add", None, AddPlayerStart),
    command!("add.render_settings", "Add Render Settings", "Add", None, AddRenderSettings),
    command!("add.sky", "Add Sky", "Add", None, AddSky),
    command!("add.zone_sphere", "Add Sphere Zone", "Add", None, AddZoneSphere),
    command!("add.zone_region", "Add Region Zone", "Add", None, AddZoneRegion),
    command!("add.ocean", "Add Ocean", "Add", None, AddOcean),
    command!("add.lake", "Add Lake", "Add", None, AddLake),
    command!("add.river", "Add River", "Add", None, AddRiver),
    command!("add.flow_domain", "Add Flow Domain", "Add", None, AddFlowDomain),
    command!("add.flow_source", "Add Flow Source", "Add", None, AddFlowSource),
    command!("add.flow_drain", "Add Flow Drain", "Add", None, AddFlowDrain),
    command!("add.fog_volume", "Add Fog Volume", "Add", None, AddFogVolume),
    command!("add.reflection_probe", "Add Reflection Probe", "Add", None, AddReflectionProbe),
    command!("add.decal", "Add Decal", "Add", None, AddDecal),
    command!("add.ground_decal", "Add Ground Decal", "Add", None, AddGroundDecal),
    command!("add.landscape_path", "Add Landscape Path", "Add", None, AddLandscapePath),
    command!("add.procedural", "Add Procedural Content", "Add", None, AddProcedural),
    command!("add.audio_emitter", "Add Audio Emitter", "Add", None, AddAudioEmitter),
    command!("add.particle_effect", "Add Particle Effect", "Add", None, AddParticleEffect),
    command!("add.gaussian_splat", "Add Gaussian Splat", "Add", None, AddGaussianSplat),
    command!("add.terrain", "Add Terrain", "Add", None, AddTerrain),
    command!("add.ui_root", "Add UI Root", "Add", None, AddUiRoot),
    command!("add.fixture", "Add Fixture", "Add", None, AddFixture),
    command!("add.projector", "Add Projector", "Add", None, AddProjector),
    command!("add.screen", "Add Screen", "Add", None, AddScreen),
    command!("add.laser", "Add Laser", "Add", None, AddLaser),
    command!("add.laser_zone", "Add Laser Zone", "Add", None, AddLaserZone),
    command!("play.toggle", "Play / Pause", "Play", Some("alt-p"), TogglePlay),
    command!("play.simulate", "Simulate", "Play", Some("alt-s"), Simulate),
    command!("play.stop", "Stop", "Play", Some("shift-escape"), Stop),
    command!("play.eject", "Eject / Possess", "Play", Some("f8"), ToggleEject),
    command!("play.release_mouse", "Release Mouse", "Play", Some("shift-f1"), ReleaseMouse),
    // Works everywhere in the editor, in Play and out: the lasers blank at once.
    command!("live.laser_stop", "Laser Emergency Stop", "Play", Some("f12"), LaserStop),
    // Show mode: Play with every output on its monitor (Stop ends it).
    command!("live.show", "Start Show", "Play", Some("alt-shift-p"), ToggleShow),
    command!("live.show_launch", "Launch Show Without Editor", "Play", None, LaunchShow),
    command!("game.restart", "Compile", "Build", Some("ctrl-alt-f11"), RestartGame),
    command!("game.reload", "Reload Level", "Build", None, ReloadLevel),
    command!("viewport.translate", "Gizmo: Move", "Viewport", Some("w"), GizmoTranslate),
    command!("viewport.rotate", "Gizmo: Rotate", "Viewport", Some("e"), GizmoRotate),
    command!("viewport.scale", "Gizmo: Scale", "Viewport", Some("r"), GizmoScale),
    command!("viewport.gizmo_space", "Gizmo: World / Local Axes", "Viewport", Some("x"), GizmoSpaceToggle),
    command!("viewport.frame", "Frame Selected", "Viewport", Some("f"), FrameSelected),
    // The scene as the game shows it, without actor icons and grid.
    command!("viewport.game_view", "Game View", "Viewport", Some("g"), ToggleGameView),
    // The shortcut of the usual Pilot Actor.
    command!("viewport.look_through", "Look Through Camera", "Viewport", Some("ctrl-shift-p"), ToggleLookThrough),
    command!("viewport.preview_weather_off", "Preview Weather: Back to the Level's Weather", "Viewport", Some("alt-shift-w"), PreviewWeatherOff),
    // F1, F2, F3 in the viewport (F2 elsewhere renames).
    command!("viewport.lit", "View Mode: Lit", "Viewport", Some("f1"), ViewLit),
    command!("viewport.unlit", "View Mode: Unlit", "Viewport", Some("f2"), ViewUnlit),
    command!("viewport.wireframe", "View Mode: Wireframe", "Viewport", Some("f3"), ViewWireframe),
    command!("viewport.shader_complexity", "View Mode: Shader Complexity", "Viewport", Some("alt-8"), ViewShaderComplexity),
    command!("viewport.overview_final", "Patina Overview: Show Final Image", "Viewport", None, ToggleOverviewFinal),
    command!("window.command_palette", "Command Palette", "Window", Some("ctrl-p"), CommandPalette),
    command!("window.landscape", "Landscape", "Window", Some("shift-2"), ShowLandscape),
    command!("window.console_variables", "Console Variables", "Window", None, ShowConsoleVariables),
    command!("window.water", "Water", "Window", Some("shift-7"), ShowWater),
    command!("window.players", "Players", "Window", None, ShowPlayers),
    command!("window.ai_debugger", "AI Debugger", "Window", Some("shift-8"), ShowAiDebugger),
    command!("window.git", "Git: Commit…", "Window", Some("ctrl-alt-g"), ToggleGit),
    command!("window.vertex_paint", "Vertex Paint", "Window", Some("shift-3"), ShowVertexPaint),
    command!("window.reference_viewer", "Reference Viewer", "Window", None, ShowReferenceViewer),
    command!("window.live", "Live", "Window", Some("shift-5"), ShowLive),
    command!("window.outputs", "Outputs", "Window", Some("shift-6"), ShowOutputs),
    command!("window.find_in_project", "Find in Project", "Window", Some("ctrl-shift-f"), ShowFindInProject),
    command!("window.track_timeline", "Track Timeline", "Window", None, ShowTrackTimeline),
    command!("window.level_settings", "Level Settings", "Window", None, ShowLevelSettings),
    command!("window.large_world", "Large World", "Window", None, ShowLargeWorld),
    command!("window.output_log", "Output Log", "Window", Some("ctrl-space"), ToggleOutputLog),
    command!("window.reset_layout", "Reset Layout", "Window", None, ResetLayout),
    // F11 fills the screen with the editor window, again to go back.
    command!("window.fullscreen", "Fullscreen", "Window", Some("f11"), ToggleFullscreen),
    // Materia Editor (graph materials): they apply with the graph in focus. There Undo,
    // Redo, Copy, Paste, Duplicate, Delete, Select All and Save act on the graph.
    command!("graph.add_node", "Material Graph: Add Node", "Material Graph", Some("tab"), GraphAddNode),
    command!("graph.frame", "Material Graph: Frame Selection", "Material Graph", Some("f"), GraphFrame),
    command!("graph.comment", "Material Graph: Add Comment", "Material Graph", Some("c"), GraphComment),
    // Shift+P: P held with a click places a Panner.
    command!("graph.node_preview", "Material Graph: Node Preview", "Material Graph", Some("shift-p"), GraphNodePreview),
];

pub fn find(id: &str) -> Option<&'static CommandDef> {
    all().find(|command| command.id == id)
}

/// The shortcut in force for a command: the custom one, or the default.
pub fn keystroke_for(command: &CommandDef, cx: &App) -> Option<String> {
    let custom = crate::settings::Settings::global(cx).keybindings.get(command.id).cloned();
    match custom {
        Some(key) if key.is_empty() => None,
        Some(key) => Some(key),
        None => command.default_key.map(str::to_owned),
    }
}

/// Text of a tooltip: what the button does and the shortcut in force.
pub fn tip(text: &str, command: &str, cx: &App) -> String {
    match find(command).and_then(|command| keystroke_for(command, cx)) {
        Some(key) => format!("{text} ({})", crate::workspace::display_keystroke(&key)),
        None => text.to_owned(),
    }
}

/// The command for a key pressed in the viewport (the keyboard there belongs to the game).
/// During Play only the Play commands apply: the rest belongs to the game.
pub fn for_viewport_keystroke(text: &str, playing: bool, cx: &App) -> Option<&'static CommandDef> {
    let pressed = gpui::Keystroke::parse_with_os(text, gpui::OperatingSystem::Windows).ok()?;
    let matches = |key: &str| gpui::Keystroke::parse_with_os(key, gpui::OperatingSystem::Windows).is_ok_and(|key| key.key == pressed.key && key.modifiers == pressed.modifiers);
    if !playing && text == "ctrl-shift-z" {
        return find("edit.redo");
    }
    all()
        // The graph materials commands share keys with others (Tab, F, C, P).
        // Fullscreen is the editor's, not the game's: it works during Play too.
        .filter(|command| command.category != "Material Graph" && (!playing || command.category == "Play" || command.id == "window.fullscreen"))
        .filter(|command| keystroke_for(command, cx).is_some_and(|key| matches(&key)))
        // A key of the viewport wins over the same key elsewhere (F2: Unlit, not Rename).
        .min_by_key(|command| command.category != "Viewport")
}

/// Runs a command as if it had been chosen from the menu.
pub fn run(id: &str, cx: &mut App) -> bool {
    match find(id) {
        Some(command) => {
            let action = command.action();
            // Deferred to the end of the event: called from a click on a menu entry
            // (or from the palette) the active window is already being updated, and
            // `dispatch_action` would fail silently trying to update it
            // again (File › Open Project and Edit › Preferences did not open).
            cx.defer(move |cx| cx.dispatch_action(action.as_ref()));
            true
        }
        None => false,
    }
}

/// Registers the shortcuts: the default ones, then the custom ones. A
/// replaced default is deactivated with `NoAction`. It can be
/// called again after every change: bindings added later win.
pub fn apply_keybindings(cx: &mut App) {
    let mut bindings = Vec::new();
    for command in all() {
        let current = keystroke_for(command, cx);
        if let Some(default) = command.default_key
            && current.as_deref() != Some(default)
        {
            bindings.push(KeyBinding::new(default, NoAction, binding_context(command.id, default)));
        }
        if let Some(key) = current
            && let Ok(binding) = KeyBinding::load(&key, command.action(), binding_predicate(command.id, &key), false, None, cx)
        {
            bindings.push(binding);
        }
    }
    // Ctrl+Shift+Z as a second Redo, as in many editors.
    bindings.push(KeyBinding::new("ctrl-shift-z", Redo, None));
    cx.bind_keys(bindings);
}

/// Shortcuts without Ctrl, Alt or Cmd (W/E/R, Del, F2…) apply only
/// outside text fields, otherwise they would steal keys from whoever is typing.
/// Function keys write nothing: F8 returns to the game from anywhere. F2
/// stays out, it would rename something while a name is already being typed.
fn binding_context(command_id: &str, key: &str) -> Option<&'static str> {
    // The view modes on F1-F3 belong to the viewport: elsewhere F2 renames.
    if matches!(command_id, "viewport.lit" | "viewport.unlit" | "viewport.wireframe") {
        return Some("Viewport");
    }
    if matches!(
        command_id,
        "edit.copy" | "edit.paste" | "edit.select_all" | "edit.undo" | "edit.redo" | "edit.delete" | "edit.duplicate"
    ) {
        return Some("!Input");
    }
    let function_key = |chord: &str| {
        let name = chord.rsplit('-').next().unwrap_or(chord);
        name != "f2" && name.strip_prefix('f').is_some_and(|number| number.parse::<u8>().is_ok())
    };
    let plain = key
        .split(' ')
        .all(|chord| !function_key(chord) && !["ctrl-", "alt-", "cmd-"].iter().any(|modifier| chord.contains(modifier)));
    plain.then_some("!Input")
}

fn binding_predicate(command_id: &str, key: &str) -> Option<std::rc::Rc<gpui::KeyBindingContextPredicate>> {
    binding_context(command_id, key).and_then(|context| gpui::KeyBindingContextPredicate::parse(context).ok()).map(std::rc::Rc::new)
}

/// A shortcut in GPUI syntax (`ctrl-shift-d`, `f2`, `alt-p`).
pub fn is_valid_keystroke(text: &str) -> bool {
    const MODIFIERS: [&str; 5] = ["ctrl", "shift", "alt", "cmd", "fn"];
    !text.trim().is_empty()
        && text.split(' ').all(|chord| {
            let parts: Vec<&str> = chord.split('-').collect();
            let (key, modifiers) = parts.split_last().expect("split yields at least one piece");
            !key.is_empty() && modifiers.iter().all(|modifier| MODIFIERS.contains(modifier))
        })
}

pub fn init(cx: &mut App) {
    apply_keybindings(cx);

    cx.on_action(|command: &RunAddonCommand, cx| crate::addons::run_from_menu(command.0, serde_json::Map::new(), cx));
    cx.on_action(|_: &OpenAddons, cx| crate::addons::window::open(None, cx));
    let session = |cx: &mut App| Session::global(cx);
    cx.on_action(move |_: &Undo, cx| session(cx).update(cx, |session, cx| session.undo(cx)));
    cx.on_action(move |_: &Redo, cx| session(cx).update(cx, |session, cx| session.redo(cx)));
    cx.on_action(move |_: &ReloadLevel, cx| session(cx).update(cx, |session, cx| session.reload_level(cx)));
    cx.on_action(move |_: &RestartGame, cx| session(cx).update(cx, |session, cx| session.compile(cx)));
    cx.on_action(move |_: &TogglePlay, cx| {
        session(cx).update(cx, |session, cx| {
            if session.playing {
                let paused = session.paused;
                session.set_paused(!paused, cx);
            } else {
                session.play(cx);
            }
        })
    });
    cx.on_action(move |_: &Stop, cx| session(cx).update(cx, |session, cx| session.stop(cx)));
    cx.on_action(move |_: &Simulate, cx| session(cx).update(cx, |session, cx| session.simulate(cx)));
    cx.on_action(move |_: &ToggleEject, cx| session(cx).update(cx, |session, cx| session.toggle_eject(cx)));
    cx.on_action(move |_: &ReleaseMouse, cx| session(cx).update(cx, |session, cx| session.release_mouse(cx)));
    cx.on_action(|_: &ShowLandscape, cx| Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::Landscape, cx)));
    cx.on_action(|_: &ShowConsoleVariables, cx| {
        Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::ConsoleVariables, cx))
    });
    cx.on_action(|_: &ShowVertexPaint, cx| Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::VertexPaint, cx)));
    cx.on_action(|_: &ShowWater, cx| Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::Water, cx)));
    cx.on_action(|_: &ToggleGit, cx| crate::git::ProjectGit::global(cx).update(cx, |git, cx| git.toggle(cx)));
    cx.on_action(|_: &ShowPlayers, cx| Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::Players, cx)));
    cx.on_action(|_: &ShowAiDebugger, cx| Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::AiDebugger, cx)));
    cx.on_action(|_: &LaserStop, cx| laser_stop(cx));
    cx.on_action(move |_: &ToggleShow, cx| {
        session(cx).update(cx, |session, cx| {
            if session.showing() {
                session.stop_show(cx);
            } else if let Err(err) = session.start_show(cx) {
                session.log.editor(crate::log::Level::Warn, format!("{err:#}"));
            }
        })
    });
    cx.on_action(move |_: &LaunchShow, cx| {
        let result = session(cx).update(cx, |session, cx| session.launch_show(cx));
        match result {
            Ok(_) => crate::toasts::Toast::info(tr("The show runs on its own: you can close the editor")).show(cx),
            Err(err) => crate::toasts::Toast::error(format!("{err:#}")).show(cx),
        };
    });
    cx.on_action(|_: &ShowOutputs, cx| Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::Outputs, cx)));
    cx.on_action(|_: &ShowFindInProject, cx| crate::panels::find_in_project::show(None, cx));
    cx.on_action(|_: &ShowTrackTimeline, cx| Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::TrackTimeline, cx)));
    cx.on_action(|_: &ShowLevelSettings, cx| crate::panels::level_settings::show(cx));
    cx.on_action(|_: &ShowLargeWorld, cx| crate::panels::large_world::show(cx));
    cx.on_action(|_: &ShowLive, cx| Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::Live, cx)));
    cx.on_action(|_: &ShowReferenceViewer, cx| {
        Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::ReferenceViewer, cx))
    });
    // The asset chosen in the Content Browser, otherwise the selected entity.
    cx.on_action(|_: &ShowReferences, cx| {
        if let Some(path) = crate::project::ProjectState::global(cx).read(cx).selected.clone() {
            crate::panels::reference_viewer::show_references(crate::references::RefNode::asset(path), cx);
            return;
        }
        let session = Session::global(cx).read(cx);
        let entity = session.selected.and_then(|id| session.entities.iter().find(|row| row.id == id)).map(|row| (row.id, row.name.clone().unwrap_or_else(|| crate::brp::entity_label(row.id))));
        match entity {
            Some((id, name)) => crate::panels::reference_viewer::show_entity_references(id, name, cx),
            None => Workspace::global(cx).update(cx, |this, cx| this.show_panel(crate::panels::PanelKind::ReferenceViewer, cx)),
        }
    });
    cx.on_action(|_: &ResetLayout, cx| Workspace::global(cx).update(cx, |this, cx| this.reset_layout(cx)));
    cx.on_action(|_: &Quit, cx| Workspace::global(cx).update(cx, |this, cx| this.request_quit(cx)));
    cx.on_action(|_: &NewScene, cx| crate::new_scene::open(cx));
    cx.on_action(move |_: &FrameSelected, cx| session(cx).update(cx, |session, cx| session.frame_selection(cx)));
    cx.on_action(move |_: &ToggleGameView, cx| session(cx).update(cx, |session, cx| session.toggle_game_view(cx)));
    cx.on_action(move |_: &ToggleLookThrough, cx| session(cx).update(cx, |session, cx| session.toggle_look_through(cx)));
    cx.on_action(move |_: &PreviewWeatherOff, cx| crate::panels::viewport::send_weather_preview(None, cx));
    cx.on_action(|_: &OpenScene, cx| confirm_leaving(Leaving::Level, open_scene, cx));
    cx.on_action(|_: &OpenProject, cx| crate::project_browser::open(cx));
    cx.on_action(|_: &ImportAssets, cx| {
        crate::project::ProjectState::global(cx).update(cx, |state, cx| state.import_all(tr("File menu").to_string(), cx))
    });
    cx.on_action(|_: &PackageProject, cx| crate::packaging::open(cx));
    cx.on_action(|_: &InstallBlenderAddon, cx| crate::control_blender::install_command(cx));
    cx.on_action(|_: &OpenPreferences, cx| crate::preferences::open(cx));
    cx.on_action(|_: &OpenProjectSettings, cx| crate::project_settings::open(cx));
    cx.on_action(|_: &ShowShortcuts, cx| crate::help::open_shortcuts(cx));
    cx.on_action(|_: &ProjectReadme, cx| crate::readme::open_or_explain(cx));
    cx.on_action(|_: &OpenLogsFolder, cx| crate::log_files::open_folder(cx));
    cx.on_action(|_: &CheckForUpdates, cx| crate::updates::check(true, cx));
    cx.on_action(|_: &ShowChangelog, cx| crate::changelog::open_or_log(cx));
    cx.on_action(|_: &ShowAbout, cx| crate::help::open_about(cx));
    cx.on_action(|_: &SaveScene, cx| save_scene(|_| {}, cx));
    cx.on_action(|_: &SaveSceneAs, cx| save_scene_as(|_| {}, cx));

    cx.on_action(move |_: &Duplicate, cx| {
        session(cx).update(cx, |session, cx| {
            let selection = session.selection.clone();
            session.duplicate(selection, cx)
        })
    });
    cx.on_action(move |_: &Delete, cx| {
        session(cx).update(cx, |session, cx| {
            let selection = session.selection.clone();
            session.delete(selection, cx)
        })
    });
    cx.on_action(move |_: &Copy, cx| {
        session(cx).update(cx, |session, cx| {
            let selection = session.selection.clone();
            session.copy(selection, cx)
        })
    });
    cx.on_action(move |_: &Paste, cx| session(cx).update(cx, |session, cx| session.paste(cx)));
    cx.on_action(move |_: &SelectAll, cx| {
        session(cx).update(cx, |session, cx| {
            let all = session.entities.iter().map(|row| row.id).collect();
            session.set_selection(all, cx)
        })
    });
    cx.on_action(move |_: &SelectNone, cx| session(cx).update(cx, |session, cx| session.set_selection(Vec::new(), cx)));
    cx.on_action(|_: &Rename, cx| crate::panels::OutlinerPanel::start_rename_selected(cx));
    cx.on_action(|_: &CreateActor, cx| crate::actors::ask_create(cx));
    cx.on_action(|_: &ApplyActor, cx| {
        if let Some((entity, _)) = crate::actors::selected_instances(cx).last() {
            let done = Session::global(cx).update(cx, |session, cx| session.apply_actor(*entity, cx));
            crate::asset_actions::report(done, tr("Cannot change the actor"), cx);
        }
    });
    cx.on_action(|_: &UnpackActor, cx| {
        for (entity, _) in crate::actors::selected_instances(cx) {
            Session::global(cx).update(cx, |session, cx| session.unpack_actor(entity, cx));
        }
    });
    cx.on_action(|_: &BrowseToAsset, cx| match crate::asset_actions::assets_of_selected(cx).first() {
        Some(path) => crate::asset_actions::show_in_content_browser(path, cx),
        None => {
            crate::toasts::Toast::info(tr("The selection uses no asset of the project")).show(cx);
        }
    });
    // Like the usual Edit Asset: the editor of the first asset the selection uses.
    cx.on_action(|_: &EditAsset, cx| {
        // An instance is edited in its actor, not in the first thing it is made of.
        if let Some((_, actor)) = crate::actors::selected_instances(cx).last() {
            return crate::actors::edit(actor, cx);
        }
        match crate::asset_actions::assets_of_selected(cx).first() {
            Some(path) => crate::asset_actions::open_asset(&path.clone(), cx),
            None => {
                crate::toasts::Toast::info(tr("The selection uses no asset of the project")).show(cx);
            }
        }
    });
    cx.on_action(|_: &CommandPalette, cx| crate::workspace::CommandPaletteState::toggle(cx));
    cx.on_action(|_: &ToggleOutputLog, cx| OutputDrawer::toggle(cx));
    cx.on_action(|_: &ToggleFullscreen, cx| {
        toggle_fullscreen(cx);
    });

    for kind in EntityKind::ALL {
        register_add(kind, cx);
    }

    for (mode, gizmo) in [
        (GizmoMode::Translate, 0),
        (GizmoMode::Rotate, 1),
        (GizmoMode::Scale, 2),
    ] {
        let set = move |cx: &mut App| session(cx).update(cx, |session, cx| session.set_gizmo_mode(mode, cx));
        match gizmo {
            0 => cx.on_action(move |_: &GizmoTranslate, cx| set(cx)),
            1 => cx.on_action(move |_: &GizmoRotate, cx| set(cx)),
            _ => cx.on_action(move |_: &GizmoScale, cx| set(cx)),
        };
    }
    cx.on_action(move |_: &GizmoSpaceToggle, cx| session(cx).update(cx, |session, cx| session.toggle_gizmo_space(cx)));
    cx.on_action(move |_: &ViewLit, cx| session(cx).update(cx, |session, cx| session.set_view_mode(ViewMode::Lit, cx)));
    cx.on_action(move |_: &ViewUnlit, cx| session(cx).update(cx, |session, cx| session.set_view_mode(ViewMode::Unlit, cx)));
    cx.on_action(move |_: &ViewWireframe, cx| session(cx).update(cx, |session, cx| session.set_view_mode(ViewMode::Wireframe, cx)));
    cx.on_action(move |_: &ViewShaderComplexity, cx| {
        let mode = ViewMode::Visualize(oxide_protocol::visualization::Visualization::ShaderComplexity);
        // Only when the game can draw it (its renderer may be older or reduced).
        session(cx).update(cx, |session, cx| {
            if session.view_modes.iter().any(|info| ViewMode::Visualize(info.id) == mode) {
                session.set_view_mode(mode, cx);
            }
        });
    });
    cx.on_action(move |_: &ToggleOverviewFinal, cx| crate::cvars::toggle_overview_final(cx));
}

/// The window Fullscreen acts on: the active editor window, else the main one.
fn fullscreen_target(cx: &App) -> Option<gpui::AnyWindowHandle> {
    let workspace = Workspace::try_global(cx)?;
    let windows = workspace.read(cx).windows();
    let active = cx.active_window().filter(|active| windows.iter().any(|entry| entry.handle.window_id() == active.window_id()));
    active.or_else(|| workspace.read(cx).main_entry().map(|entry| entry.handle))
}

/// Whether the editor window Fullscreen acts on fills the screen.
pub fn is_fullscreen(cx: &mut App) -> bool {
    fullscreen_target(cx).and_then(|handle| handle.update(cx, |_, window, _| window.is_fullscreen()).ok()).unwrap_or(false)
}

/// Fullscreen (F11): the editor window fills the screen, without the
/// Windows frame and taskbar, or goes back to how it was. The answer is the
/// state it is going to: Windows applies it a moment later.
pub fn toggle_fullscreen(cx: &mut App) -> bool {
    let Some(handle) = fullscreen_target(cx) else { return false };
    handle
        .update(cx, |_, window, _| {
            let next = !window.is_fullscreen();
            window.toggle_fullscreen();
            next
        })
        .unwrap_or(false)
}

/// Emergency stop of the lasers: every laser of the game blanks until
/// someone arms them again (Live panel, `live.laser.arm`).
pub fn laser_stop(cx: &mut App) {
    let Some(client) = Session::global(cx).read(cx).client() else { return };
    cx.background_executor()
        .spawn(async move {
            if let Err(err) = client.call(oxide_protocol::stage::methods::LASER_STOP, None) {
                eprintln!("laser emergency stop: {err:#}");
            }
        })
        .detach();
    crate::toasts::Toast::info(tr("Lasers stopped: arm them again in the Live panel")).show(cx);
}

/// The Add entries create the entity in front of the camera, child of the selection
/// if there is one.
fn register_add(kind: EntityKind, cx: &mut App) {
    let create = move |cx: &mut App| {
        Session::global(cx).update(cx, |session, cx| session.create_entity(kind, None, None, cx));
    };
    match kind {
        EntityKind::Empty => cx.on_action(move |_: &AddEmpty, cx| create(cx)),
        EntityKind::Cube => cx.on_action(move |_: &AddCube, cx| create(cx)),
        EntityKind::Sphere => cx.on_action(move |_: &AddSphere, cx| create(cx)),
        EntityKind::Plane => cx.on_action(move |_: &AddPlane, cx| create(cx)),
        EntityKind::Cylinder => cx.on_action(move |_: &AddCylinder, cx| create(cx)),
        EntityKind::Capsule => cx.on_action(move |_: &AddCapsule, cx| create(cx)),
        EntityKind::PhysicsCube => cx.on_action(move |_: &AddPhysicsCube, cx| create(cx)),
        EntityKind::PhysicsSphere => cx.on_action(move |_: &AddPhysicsSphere, cx| create(cx)),
        EntityKind::DirectionalLight => cx.on_action(move |_: &AddDirectionalLight, cx| create(cx)),
        EntityKind::PointLight => cx.on_action(move |_: &AddPointLight, cx| create(cx)),
        EntityKind::SpotLight => cx.on_action(move |_: &AddSpotLight, cx| create(cx)),
        EntityKind::Camera => cx.on_action(move |_: &AddCamera, cx| create(cx)),
        EntityKind::CameraRail => cx.on_action(move |_: &AddCameraRail, cx| create(cx)),
        EntityKind::ThirdPersonPlayer => cx.on_action(move |_: &AddThirdPersonPlayer, cx| create(cx)),
        EntityKind::FirstPersonPlayer => cx.on_action(move |_: &AddFirstPersonPlayer, cx| create(cx)),
        EntityKind::PlayerStart => cx.on_action(move |_: &AddPlayerStart, cx| create(cx)),
        EntityKind::RenderSettings => cx.on_action(move |_: &AddRenderSettings, cx| create(cx)),
        EntityKind::FogVolume => cx.on_action(move |_: &AddFogVolume, cx| create(cx)),
        EntityKind::ReflectionProbe => cx.on_action(move |_: &AddReflectionProbe, cx| create(cx)),
        EntityKind::Decal => cx.on_action(move |_: &AddDecal, cx| create(cx)),
        EntityKind::GroundDecal => cx.on_action(move |_: &AddGroundDecal, cx| create(cx)),
        EntityKind::LandscapePath => cx.on_action(move |_: &AddLandscapePath, cx| create(cx)),
        EntityKind::Procedural => cx.on_action(move |_: &AddProcedural, cx| create(cx)),
        EntityKind::AudioEmitter => cx.on_action(move |_: &AddAudioEmitter, cx| create(cx)),
        EntityKind::ParticleEffect => cx.on_action(move |_: &AddParticleEffect, cx| create(cx)),
        EntityKind::GaussianSplat => cx.on_action(move |_: &AddGaussianSplat, cx| create(cx)),
        EntityKind::Terrain => cx.on_action(move |_: &AddTerrain, cx| create(cx)),
        EntityKind::Sky => cx.on_action(move |_: &AddSky, cx| create(cx)),
        EntityKind::ZoneSphere => cx.on_action(move |_: &AddZoneSphere, cx| create(cx)),
        EntityKind::ZoneRegion => cx.on_action(move |_: &AddZoneRegion, cx| create(cx)),
        EntityKind::Ocean => cx.on_action(move |_: &AddOcean, cx| create(cx)),
        EntityKind::Lake => cx.on_action(move |_: &AddLake, cx| create(cx)),
        EntityKind::River => cx.on_action(move |_: &AddRiver, cx| create(cx)),
        EntityKind::FlowDomain => cx.on_action(move |_: &AddFlowDomain, cx| create(cx)),
        EntityKind::FlowSource => cx.on_action(move |_: &AddFlowSource, cx| create(cx)),
        EntityKind::FlowDrain => cx.on_action(move |_: &AddFlowDrain, cx| create(cx)),
        EntityKind::UiRoot => cx.on_action(move |_: &AddUiRoot, cx| create(cx)),
        EntityKind::Fixture => cx.on_action(move |_: &AddFixture, cx| create(cx)),
        EntityKind::Projector => cx.on_action(move |_: &AddProjector, cx| create(cx)),
        EntityKind::Screen => cx.on_action(move |_: &AddScreen, cx| create(cx)),
        EntityKind::Laser => cx.on_action(move |_: &AddLaser, cx| create(cx)),
        EntityKind::LaserZone => cx.on_action(move |_: &AddLaserZone, cx| create(cx)),
        // Created from their panels, not from the Add menu.
        EntityKind::LevelSettings | EntityKind::LargeWorld => return,
    };
}


/// Folder proposed in the dialogs: that of the current scene or `scenes`
/// in the working folder.
fn scenes_dir(cx: &App) -> PathBuf {
    Session::global(cx)
        .read(cx)
        .scene_path
        .as_ref()
        .and_then(|path| path.parent().map(PathBuf::from))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default().join("scenes"))
}

fn open_scene(cx: &mut App) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(tr("Open Scene")),
    });
    let session = Session::global(cx);
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = receiver.await
            && let Some(path) = paths.into_iter().next()
        {
            let _ = session.update(cx, |session, cx| session.load_scene(path, cx));
        }
    })
    .detach();
}

/// Play ends, then `then`: the level is there again.
pub fn stop_playing(then: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    let session = Session::global(cx);
    session.update(cx, |session, cx| session.stop(cx));
    cx.spawn(async move |cx| {
        for _ in 0..100 {
            cx.background_executor().timer(std::time::Duration::from_millis(50)).await;
            if !session.update(cx, |session, _| session.playing) {
                break;
            }
        }
        cx.update(|cx| {
            if !session.read(cx).playing {
                then(cx);
            }
        });
    })
    .detach();
}

/// What there is while playing is of the match, and not of the level.
fn is_playing(cx: &mut App) -> bool {
    let playing = Session::global(cx).read(cx).playing;
    if playing {
        crate::toasts::Toast::info(tr("The level is being played"))
            .text(tr("What happens while playing is not part of the level. Stop, and it can be saved as you left it."))
            .action(tr("Stop and Save"), |cx| stop_playing(|cx| save_scene(|_| {}, cx), cx))
            .show(cx);
    }
    playing
}

/// Saves the level (the first time it asks where), then `then`.
pub fn save_scene(then: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    if is_playing(cx) {
        return;
    }
    match Session::global(cx).read(cx).scene_path.clone() {
        Some(path) => Session::global(cx).update(cx, |session, cx| session.save_scene_then(path, then, cx)),
        None => save_scene_as(then, cx),
    }
}

fn save_scene_as(then: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    if is_playing(cx) {
        return;
    }
    let dir = scenes_dir(cx);
    let _ = std::fs::create_dir_all(&dir);
    let receiver = cx.prompt_for_new_path(&dir, Some("scene.scn.ron"));
    let session = Session::global(cx);
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(path))) = receiver.await {
            let _ = session.update(cx, |session, cx| session.save_scene_then(path, then, cx));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_ids_are_unique_and_default_keys_parse() {
        let mut ids: Vec<_> = COMMANDS.iter().map(|command| command.id).collect();
        ids.sort_unstable();
        let count = ids.len();
        ids.dedup();
        assert_eq!(count, ids.len());
        for command in COMMANDS {
            if let Some(key) = command.default_key {
                assert!(is_valid_keystroke(key), "{key}");
            }
        }
    }
}
