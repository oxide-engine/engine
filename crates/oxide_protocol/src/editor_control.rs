//! External control of the editor: used by the CLI (`oxide editor …`) and by
//! AI agents to drive the editor without a mouse.
//!
//! The editor listens for JSON-RPC 2.0 over HTTP on `127.0.0.1`, on the port chosen
//! at startup, and publishes it in a discovery file ([`discovery_path`]).
//! Every request is `{"jsonrpc":"2.0","id":…,"method":…,"params":…}`.
//!
//! The methods are listed in [`methods`]; the parameters are JSON objects and are
//! described next to each constant. `editor.help` returns the same
//! list at runtime.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The control API version, checked by the CLI against the editor: the same
/// source fingerprint as [`crate::PROTOCOL_VERSION`]. Never bumped by hand.
pub const CONTROL_VERSION: u32 = crate::PROTOCOL_VERSION;

/// Environment variable that fixes the port of the control server.
/// Without it, the editor picks a free port.
pub const ENV_CONTROL_PORT: &str = "OXIDE_EDITOR_CONTROL_PORT";

/// Contents of the discovery file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Discovery {
    pub pid: u32,
    pub port: u16,
    pub control_version: u32,
}

/// `%LOCALAPPDATA%\OxideEngine\editor-control.json`. With several editors open
/// the last one started wins; the CLI also accepts `--port`.
pub fn discovery_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("OxideEngine").join("editor-control.json"))
}

pub mod methods {
    /// The list of methods with their parameters.
    pub const HELP: &str = "editor.help";
    /// General state: game, simulation, scene, selection, windows.
    pub const STATUS: &str = "editor.status";
    /// The editor windows with the panels they contain.
    pub const WINDOWS: &str = "editor.windows";
    /// `{ "path"?: string, "window"?: "main" | id | panel | "project_browser" |
    /// "import_dialog" | "new_scene" | "preferences" | "project_settings" | "readme" | "changelog" | "splash" | "addons" | "addon_dialog" }` → PNG of the window.
    pub const SCREENSHOT: &str = "editor.screenshot";
    /// `{ "at": [x, y], "to"?: [x, y], "button"?: "Left" | "Right" | "Middle", "clicks"?: n,
    /// "press"?: "tap" | "down" | "up" | "none", "scroll"?: [x, y], "held"?: ["ctrl" | "shift" |
    /// "alt"], "window"? }`: the mouse in a window of the editor, in the pixels of its
    /// `editor.screenshot`; `to` drags. The pointer of the computer does not move. For what
    /// has a method of its own use that one: this is to try the interface.
    pub const MOUSE: &str = "editor.mouse";
    /// `{ "key"?: "ctrl-z" | "delete" | "f" | .., "text"?: string, "window"? }`: a key, or
    /// typed text, for what has the focus in a window of the editor.
    pub const KEY: &str = "editor.key";
    /// Closes the editor, saving the layout.
    pub const QUIT: &str = "editor.quit";
    /// The version of the editor, the latest one found and the download in
    /// progress: `state` is `idle`, `checking`, `up_to_date`, `available`,
    /// `downloading`, `ready` or `failed`.
    pub const UPDATE_STATUS: &str = "update.status";
    /// Looks for a new version, as Help > Check for Updates: the answer is in
    /// `update.status`.
    pub const UPDATE_CHECK: &str = "update.check";
    /// Downloads the version found, closes the editors, installs it and opens
    /// the editor again. Unsaved changes are asked about, as in the menu.
    pub const UPDATE_INSTALL: &str = "update.install";

    /// `{ "panel": "viewport" | "outliner" | "details" | "output_log" |
    ///   "content_browser" | "import_settings" | "render_settings" | "lights" |
    ///   "audio_mixer" | "particles" | "profiler" | "live" | "find_in_project" | … }`.
    pub const PANEL_SHOW: &str = "panel.show";
    /// `{ "panel", "x"?, "y"? }`: detaches the panel into a floating window
    /// (screen coordinates in physical pixels).
    pub const PANEL_FLOAT: &str = "panel.float";
    /// `{ "panel", "window"?: "main" | id, "next_to"?: panel,
    ///   "zone"?: "center" | "left" | "right" | "top" | "bottom" }`.
    pub const PANEL_DOCK: &str = "panel.dock";
    /// `{ "panel" }`: closes the panel, like the X of its tab.
    pub const PANEL_CLOSE: &str = "panel.close";
    pub const LAYOUT_RESET: &str = "layout.reset";
    /// Opens or closes the Output Log drawer (like a click on the button of the
    /// status bar). If the Output Log is in the layout, it shows it there.
    pub const DRAWER_OUTPUT_LOG_TOGGLE: &str = "drawer.output_log.toggle";
    /// `{ "fraction": 0..1 }`: height of the drawer relative to the window
    /// (then clamped to a minimum of 120 px and a maximum of 80%).
    pub const DRAWER_OUTPUT_LOG_SET_HEIGHT: &str = "drawer.output_log.set_height";
    /// Like the "Dock in Layout" button of the drawer: the Output Log goes back into
    /// the dock, below the viewport.
    pub const DRAWER_OUTPUT_LOG_DOCK: &str = "drawer.output_log.dock";
    /// `{ "window": <id> | <panel>, "x"?, "y"? }`: like releasing a floating
    /// window dragged to the point `x, y` of the screen (physical pixels; without
    /// them, the centre of the main window). Its panels dock there and the window
    /// closes.
    pub const WINDOW_DROP: &str = "window.drop";
    /// `{ "on"?: bool }`: Window > Fullscreen (F11) on the active editor
    /// window (the main one when none is active); without `on` it toggles.
    /// Answers `{ "fullscreen": bool }`, the state it goes to.
    pub const WINDOW_FULLSCREEN: &str = "window.fullscreen";

    /// Entities of the game world (id, name, parent).
    pub const ENTITIES: &str = "entity.list";
    /// `{ "entity": id | null }` or `{ "name": string }`.
    pub const SELECT: &str = "entity.select";
    /// `{ "entity": id }` → components with their values, and the default
    /// value of each component that has one (`defaults`).
    pub const COMPONENTS: &str = "entity.components";
    /// `{ "entity", "component", "path", "value" }`: like the inspector, with
    /// undo. `path` is a reflect path, for example `.translation.x`.
    pub const SET_FIELD: &str = "entity.set_field";
    /// `{ "entity", "component", "path" }`: Reset to Default, with undo: the
    /// field takes the value it has in the component's default.
    pub const RESET_FIELD: &str = "entity.reset_field";

    /// Undoes the last edit of the level. The answer comes when it is over: `{ "done": what it
    /// was | null when there is nothing, "can_undo", "can_redo" }`.
    pub const UNDO: &str = "edit.undo";
    /// The same, ahead.
    pub const REDO: &str = "edit.redo";
    /// `{ "paused": bool }`.
    pub const SIMULATION: &str = "sim.set_paused";
    /// `{ "mode": "translate" | "rotate" | "scale" }`.
    pub const GIZMO: &str = "gizmo.set_mode";
    /// `{ "space": "world" | "local" }`: the axes Move and Rotate work along.
    pub const GIZMO_SPACE: &str = "gizmo.set_space";
    /// `{ "viewport"?: [x, y], "entity"?: <id> }`: opens the menu of a right click
    /// at a point of the viewport (0 to 1; its centre without), on an object or on
    /// nothing. The window stays where it is among the others.
    pub const VIEWPORT_MENU: &str = "viewport.menu";
    pub const RESTART_GAME: &str = "game.restart";
    /// `{ "method", "params"?, "player"?: n }`: raw BRP call to the game, or to that of
    /// another player during a Play with several. The `play.*` input methods take `player` too.
    pub const BRP: &str = "game.brp";

    /// `{ "path" }`: a level (`.scn.ron`), relative to the Content folder as in
    /// `level.open`; an absolute path must be inside the project.
    pub const SCENE_SAVE: &str = "scene.save";
    /// `{ "path" }`: absolute, or relative to the Content folder.
    pub const SCENE_LOAD: &str = "scene.load";
    /// `{ "preset"?: id, "force"? }`: a new level from a preset of `scene.presets`, the empty
    /// one without `preset` (*File › New Scene*). An empty one is open when this answers; the
    /// level of a template is copied into the project with the assets it needs, and opens when
    /// they are imported: `{ "path": <level> }`, then `level.current`.
    pub const SCENE_NEW: &str = "scene.new";
    /// `{}`: what a new level can start from: `{ "presets": [{ "id", "name", "description" }] }`.
    pub const SCENE_PRESETS: &str = "scene.presets";

    /// `{ "since"?: index, "limit"?: n, "min_level"?: "trace"…"error",
    ///   "log"?: "editor" | "package" }`.
    pub const LOG: &str = "log.read";
    pub const LOG_CLEAR: &str = "log.clear";
    /// The log files of the open project (`.oxide/logs/`), the one of this
    /// session and those kept of the previous ones, the most recent first.
    pub const LOG_FILES: &str = "log.files";

    /// The editor's notices, oldest first: also the ones already closed, which
    /// stay in the bell. The other methods answer the same way.
    pub const TOAST_LIST: &str = "toast.list";
    /// `{ "kind"?: "info" | "success" | "warning" | "error", "title"?, "text"?,
    ///   "progress"?: 0..1 | null, "id"? }`: with `id` it replaces that notice.
    pub const TOAST_SHOW: &str = "toast.show";
    /// `{ "id" }`: takes it off the screen, like its X.
    pub const TOAST_DISMISS: &str = "toast.dismiss";
    /// `{ "id", "index"? }`: presses one of its buttons.
    pub const TOAST_ACTION: &str = "toast.action";

    /// `{ "players"?: n }`: Play-In-Editor (saves the scene and starts it). With several
    /// players the viewport shows the first and the others have windows of their own;
    /// without the parameter, as many as `play.players` says. With `at` they start from that point
    /// of the level, on the ground, and not from the Player Starts.
    pub const PLAY_START: &str = "play.start";
    /// `{ "players"?: n, "network"?: "perfect" | "near" | "far" | "bad" | { "delay_ms"?,
    /// "jitter_ms"?, "lost_percent"? } }`: how many play when Play begins, and the network
    /// between them (at once, also during Play). Without parameters it only answers.
    pub const PLAY_PLAYERS: &str = "play.players";
    /// `{ "player"?: n }`: the match as the game of a player sees it (1, the default, is the
    /// viewport): who plays, delay, traffic, level, how many objects are shared.
    pub const NET_STATUS: &str = "net.status";
    /// No parameters: runs the level without a player, seen from the editor's camera, as
    /// the usual Simulate. `play.possess` brings the player in, `play.stop` ends it.
    pub const PLAY_SIMULATE: &str = "play.simulate";
    /// No parameters: stops Play and puts the scene back as it was.
    pub const PLAY_STOP: &str = "play.stop";
    /// No parameters: during Play, detaches from the game camera (F8).
    pub const PLAY_EJECT: &str = "play.eject";
    /// No parameters: goes back to the game camera and the player's input.
    pub const PLAY_POSSESS: &str = "play.possess";
    /// `{ "key": "KeyW" | "Space" | "ArrowUp" | ..., "press"?: "tap" | "down" | "up", "seconds"?: n }`:
    /// a key for the running game. `tap` holds it for the seconds given. As the
    /// other input methods it answers when it is over, with what is still held,
    /// and never takes the user's keyboard or pointer.
    pub const PLAY_KEY: &str = "play.key";
    /// `{ "at"?: [x, y], "by"?: [x, y], "button"?: "Left" | "Right" | "Middle", "press"?,
    /// "scroll"?: [x, y], "seconds"?: n }`: `at` in the pixels of `editor.screenshot`
    /// of the window with the viewport, `by` is movement for the games that hold the mouse.
    pub const PLAY_MOUSE: &str = "play.mouse";
    /// `{ "text" }`: characters for the text field in use in the game.
    pub const PLAY_TEXT: &str = "play.text";
    /// `{ "button"?: "South" | ..., "axis"?: "LeftStickX" | ..., "value"?: -1..1, "press"?, "seconds"? }`:
    /// a gamepad of its own, that the game sees as a real one.
    pub const PLAY_GAMEPAD: &str = "play.gamepad";
    /// `{ "steps": [{ "do": "key" | "mouse" | "text" | "gamepad" | "wait", ... }] }`: the
    /// methods above one after the other, with the times kept by the game.
    pub const PLAY_SEQUENCE: &str = "play.sequence";
    /// No parameters: lets go of everything held and drops what is being played.
    pub const PLAY_RELEASE: &str = "play.release";
    /// `{ "kind": "empty" | "cube" | "sphere" | "plane" | "cylinder" | "capsule"
    ///   | "physics_cube" | "physics_sphere" | "directional_light" | "point_light"
    ///   | "spot_light" | "camera" | ... (every `EntityKind::key`), "parent"?: id,
    ///   "viewport"?: [x, y] }`: on what is seen at that point of the viewport (0 to 1), or
    /// in front of the camera.
    pub const ENTITY_CREATE: &str = "entity.create";
    /// `{ "entities"?: [id] }` (without it: the selection).
    pub const ENTITY_DUPLICATE: &str = "entity.duplicate";
    pub const ENTITY_DELETE: &str = "entity.delete";
    pub const ENTITY_COPY: &str = "entity.copy";
    /// No parameters: pastes what was copied with `entity.copy`.
    pub const ENTITY_PASTE: &str = "entity.paste";
    /// `{ "entity", "name" }`.
    pub const ENTITY_RENAME: &str = "entity.rename";
    /// `{ "entities": [id], "parent": id | null }`.
    pub const ENTITY_REPARENT: &str = "entity.reparent";
    /// `{ "entities"?: [ids], "to": shape | model | id }`: other mesh, same
    /// objects (name, place, children, components), in one undo step; by
    /// default the selection. `to` is `"cube"`, `"sphere"`, `"plane"`,
    /// `"cylinder"`, `"capsule"`, the Content path of a glTF model or the id
    /// of an object whose mesh to take. Answers with the components changed.
    pub const ENTITY_CHANGE_MESH: &str = "entity.change_mesh";
    /// `{}`: the Outliner folders (also the empty ones) and the folder of
    /// each root entity that has one.
    pub const FOLDER_LIST: &str = "folder.list";
    /// `{ "parent"?: <folder>, "entities"?: [<id>] }`: a new folder
    /// ("New Folder", "New Folder 2"…), containing the given entities.
    pub const FOLDER_CREATE: &str = "folder.create";
    /// `{ "entities": [<id>], "folder": <folder> | null }`: moves the entities
    /// into a folder (children become roots), `null` takes them out.
    pub const FOLDER_MOVE_ENTITIES: &str = "folder.move_entities";
    /// `{ "path", "name" }`: renames a folder.
    pub const FOLDER_RENAME: &str = "folder.rename";
    /// `{ "path", "into": <folder> | null }`: moves a folder into another one.
    pub const FOLDER_REPARENT: &str = "folder.reparent";
    /// `{ "path" }`: deletes a folder; its contents go up one level.
    pub const FOLDER_DELETE: &str = "folder.delete";
    /// `{ "entities": [id] }`: multiple selection (the last one is the primary).
    pub const SELECT_MANY: &str = "entity.select_many";
    /// `{ "entity"?: id, "component": type path }` → default value inserted.
    pub const COMPONENT_ADD: &str = "component.add";
    /// `{ "entity"?: id, "component": type path }`.
    pub const COMPONENT_REMOVE: &str = "component.remove";
    /// `{ "filter"?: string }`: the components that can be added.
    pub const COMPONENT_TYPES: &str = "component.types";
    /// `{ "text": string }`: the Outliner search filter.
    pub const OUTLINER_FILTER: &str = "outliner.filter";
    /// `{ "text" }`: the quick search of the Details panel (components and
    /// rows whose name contains it).
    pub const DETAILS_SEARCH: &str = "details.search";
    /// `{ "open"?: bool, "search"?: string }`: opens (by default) or closes
    /// the Add Component list of the Details panel, with a search.
    pub const DETAILS_ADD_COMPONENT: &str = "details.add_component";
    /// `{ "locked"?: bool }`: the scale lock of Details (editing one axis of a
    /// Transform's scale scales the others in proportion). Answers the state.
    pub const DETAILS_SCALE_LOCK: &str = "details.scale_lock";
    /// `{ "entity", "component", "path", "x"?, "y"?, "eyedropper"?: bool }`: opens
    /// the colour picker of Details on a colour field (at the window point
    /// `x, y`); `eyedropper` also starts picking from the screen.
    /// `{ "close": true }` closes it.
    pub const DETAILS_COLOR_PICKER: &str = "details.color_picker";
    /// `{ "entity", "component", "path", "x"?, "y"? }`: opens the curve editor
    /// of Details on a curve field (`.blend_in.curve` of a Camera Rail) at the
    /// window point `x, y`. `{ "close": true }` closes it. To change a curve
    /// use `entity.set_field`: a curve takes the name of a preset (`"Ease
    /// Out"`) or four numbers as in CSS (`"0.4, 0, 0.2, 1"`).
    pub const DETAILS_CURVE_EDITOR: &str = "details.curve_editor";
    /// The presets of the easing curves: `{ presets: [{ name, css, value }] }`.
    pub const CURVE_PRESETS: &str = "curve.presets";
    /// `{ "path"?: <content path>, "index"?: n }`: opens in its editor an asset
    /// the Details panel shows for the selected entity (its mesh, material,
    /// material slots, script, textures…), like a double click on the field.
    /// Without parameters it only lists them. Answers with the assets (path and
    /// kind) and the asset opened.
    pub const DETAILS_OPEN_ASSET: &str = "details.open_asset";
    /// `{ "clear"?: bool }`: the recent colours of the colour pickers (linear
    /// RGBA, the most recent first).
    pub const COLOR_RECENT: &str = "color.recent";
    /// `{ "x"?, "y"? }`: the colour of a pixel of the screen (physical
    /// pixels; without them, under the mouse), as the eyedropper reads it.
    pub const COLOR_SAMPLE: &str = "color.sample";
    /// `{ "translate"?: m | null, "rotate"?: deg | null, "scale"?: n | null }`.
    pub const VIEWPORT_SNAP: &str = "viewport.snap";
    /// `{ "mode": "lit" | "unlit" | "wireframe" | id of a visualizer }`, for
    /// example `patina.gbuffer.normal`. Without `mode` it answers with the current mode.
    pub const VIEWPORT_VIEW_MODE: &str = "viewport.view_mode";
    /// No parameters: the visualizers that the connected game can draw
    /// (`[{ id, label, group, description }]`).
    pub const VIEWPORT_VIEW_MODES: &str = "viewport.view_modes";
    /// `{ "limit"?: n }`: the materials of the meshes in view in the viewport,
    /// the most expensive first, with the estimated cost the Shader Complexity
    /// view (`optimization.shader_complexity`) colours them by:
    /// `{ scale, texture_sample_weight, materials: [{ path, name, kind, cost,
    /// instructions, texture_samples, fraction, coverage, meshes, facet,
    /// entities }] }`. Works in any view mode.
    pub const VIEWPORT_SHADER_COMPLEXITY: &str = "viewport.shader_complexity";
    /// `{ "path"?: folder, "configuration"?: "shipping" | "development", "zip"?: bool }`:
    /// starts packaging the open project and answers at once.
    pub const PROJECT_PACKAGE: &str = "project.package";
    /// No parameters: `{ "state": "idle" | "running" | "done" | "failed", … }`.
    pub const PROJECT_PACKAGE_STATUS: &str = "project.package_status";
    /// Stops the packaging in progress.
    pub const PROJECT_PACKAGE_CANCEL: &str = "project.package_cancel";
    /// `{ "entity" | "name" }`: the viewport shows what that camera of the level
    /// sees, a Camera Rail included. `{ "off": true }` goes back to the
    /// editor's own view. Without parameters only answers `{ entity }`.
    pub const VIEWPORT_LOOK_THROUGH: &str = "viewport.look_through";
    /// `{ "colliders"?, "navmesh"?, "grid"?, "gizmos"?, "skeletons"?, "motion_paths"?, "icons"?,
    /// "volumes"?, "zones"?, "zone_weights"?, "game_view"?, "outline"?, "audio_radii"?,
    /// "ai_sight"?, "ai_memory"?, "ai_noises"?, "ai_queries"?, "ai_all"? }`
    /// (bool): what is shown over the scene (`icons`: the actor icons;
    /// `volumes`: the outlines of triggers, fog volumes and reflection probes;
    /// `zones`: a faint outline of every zone; `zone_weights`: the weight of
    /// the zones painted over the ground, one colour per zone; `game_view`:
    /// Game View, G; `outline`: the selection outline and the highlight under
    /// the cursor; `audio_radii`: the attenuation radii of every sound, not
    /// only of the selected ones). Answers with the state; without parameters
    /// it only reads it.
    pub const VIEWPORT_SHOW: &str = "viewport.show";
    /// `{ "color"?: "#rrggbb", "width"?: px, "hover"?: bool }`: the colour and
    /// width of the selection outline (editor preferences, 1 to 5 logical
    /// pixels) and the highlight under the cursor (off by default). Answers
    /// `{ color, width, hover }`; without parameters it only reads them.
    pub const VIEWPORT_SELECTION_STYLE: &str = "viewport.selection_style";
    /// `{ "section"?, "search"? }`: the Editor Preferences, as the window
    /// lists them: `{ sections: [{ id, title, description }], settings: [{ key,
    /// section, title, description, kind, value, default, modified, options?,
    /// min?, max?, step?, unit? }] }`. Keys are `<section>.<name>`; keyboard
    /// shortcuts are `keyboard.<command id>`.
    pub const PREFERENCES_LIST: &str = "preferences.list";
    /// `{ "key" }`: one preference, described as in `preferences.list`.
    pub const PREFERENCES_GET: &str = "preferences.get";
    /// `{ "key", "value" }`: changes a preference (`null` puts its default
    /// back) and answers it as in `preferences.get`.
    pub const PREFERENCES_SET: &str = "preferences.set";
    /// `{ "section"?, "key"?, "search"? }`: opens the Editor Preferences (or
    /// brings them forward) on a section; with `key`, on that setting,
    /// scrolled to and highlighted; with `search`, on the matching settings.
    /// Answers `{ open, section, highlighted, search }`.
    pub const PREFERENCES_OPEN: &str = "preferences.open";
    /// `{ "section"? }`: puts every preference (or those of a section) back
    /// to its default.
    pub const PREFERENCES_RESET: &str = "preferences.reset";
    /// `{ "intensity"? }`: the light controls next to the selected light
    /// (point, spot or directional). Answers `{ entity, component, intensity,
    /// unit, color, shown, at }` (`shown`: the controls are in the viewport,
    /// `at`: where the light is in it); `intensity` changes it, one undo step.
    pub const VIEWPORT_LIGHT: &str = "viewport.light";
    /// `{ "speed": m/s }`: the camera speed. Without parameters it reads it.
    pub const VIEWPORT_CAMERA_SPEED: &str = "viewport.camera_speed";
    /// `{ "anti_aliasing"?, "textures"?, "shadows"?, "effects"?, "resolution"? }`:
    /// how the viewport is drawn (`oxide_protocol::editing::ViewQuality`).
    /// Without parameters it reads it.
    pub const VIEWPORT_QUALITY: &str = "viewport.quality";
    /// No parameters: FPS, frame time, entities.
    pub const VIEWPORT_STATS: &str = "viewport.stats";
    /// No parameters: cameras, global settings, lights, probes, decals, fog
    /// volumes and last bake (`oxide_protocol::render::RenderState`).
    /// Values are changed with `entity.set_field` on the components.
    pub const RENDER_STATE: &str = "render.state";
    /// `{ "camera"?: <id> }`: the entity with the rendering settings of the scene
    /// (created if missing) or of the camera (component added if missing).
    /// Answers `{ "entity": <id> }`.
    pub const RENDER_ENSURE_SETTINGS: &str = "render.ensure_settings";
    /// `{ "entity": <id> }`: bake of the reflection probe in `Content/probes`.
    pub const RENDER_BAKE_PROBE: &str = "render.bake_probe";
    /// No parameters: the lights of the scene (type, intensity, colour, shadows, sun).
    pub const LIGHTS_LIST: &str = "lights.list";
    /// `{ "prefix"?: string }`: the game's console variables, with a readable
    /// list in `text` (name, value, source, help).
    pub const CVAR_LIST: &str = "cvar.list";
    /// `{ "name" }`: a console variable (value, default, source, type, flags).
    pub const CVAR_GET: &str = "cvar.get";
    /// `{ "name", "value", "save"?: bool }`: sets a console variable. Without
    /// `save` it lasts as long as the editor stays open, even after `game.restart`;
    /// with `save` it goes into the project's `Saved/cvars.toml`.
    pub const CVAR_SET: &str = "cvar.set";
    /// `{ "name", "save"?: bool }`: removes the values set in this session
    /// (and with `save` the one in `Saved/cvars.toml`).
    pub const CVAR_RESET: &str = "cvar.reset";
    /// `{ "line": string }`: runs a line of the game console (a command like
    /// `stat fps`, `screenshot`, `help`, or a variable) and returns
    /// `{ "text" }`. It is not `command.run`, which runs the editor
    /// commands.
    pub const CONSOLE_RUN: &str = "console.run";
    /// `{ "path" } | { "entity" }` plus `referencers`, `dependencies` (steps),
    /// `level`, `code` (bool): opens the Reference Viewer on an asset or on
    /// an entity of the level and recomputes the references.
    pub const REFERENCES_SHOW: &str = "references.show";
    /// `{}`: the Reference Viewer graph (nodes with column and row, arrows
    /// from the user to the used) and whether it is still searching.
    pub const REFERENCES_STATE: &str = "references.state";
    /// `{}`: everything the Live panel shows (`oxide_protocol::live::LiveState`):
    /// analysis of the buses, clock, music, level, controllers, patches.
    pub const LIVE_STATE: &str = "live.state";
    /// `{ "path": <track>, "waveform"?: columns }`: the offline analysis of a
    /// music track (`oxide_protocol::track::TrackAnalysisView`: tempo, grid,
    /// sections with times, confidences, corrections), and with `waveform`
    /// the peak and low-band share of each column.
    pub const TRACK_ANALYSIS: &str = "track.analysis";
    /// `{ "path": <track> }`: analyses the track again (the corrections by
    /// hand stay) and reimports it.
    pub const TRACK_ANALYZE: &str = "track.analyze";
    /// `oxide_protocol::track::TrackEdit`: corrects the analysis by hand
    /// (tempo, first beat, downbeat, sections: move, set, remove, reset),
    /// saved in the `manual` block of `<track>.oxbeat`, then reimports.
    pub const TRACK_EDIT: &str = "track.edit";
    /// `{}`: the clips open in the waveform editor and whether they have
    /// unsaved edits.
    pub const WAVE_LIST: &str = "wave.list";
    /// `{ "path": <clip>, "waveform"?: columns, "view"?: [start, end],
    /// "selection"?: [start, end] | null, "units"?: "seconds" | "frames" }`:
    /// opens the waveform editor on a clip and answers with its edits
    /// (`oxide_protocol::wave::WaveEdit`), the measures before and after them
    /// (LUFS, sample peak, RMS, clipping…), the markers and loops the game
    /// sees, and with `waveform` the low, high and RMS of each column of each
    /// channel.
    pub const WAVE_SHOW: &str = "wave.show";
    /// Edits a clip: any field of `WaveEdit` (times in seconds of the source
    /// file), one marker or loop region at a time, undo, redo, reset. Saved in
    /// `<clip>.oxwave` and reimported, unless `save` is false. The clip itself
    /// never changes.
    pub const WAVE_EDIT: &str = "wave.edit";
    /// `{ "path": <clip>, "from"?: s, "loop"?: bool, "stop"?: bool }`: plays
    /// the edited clip in the editor.
    pub const WAVE_PLAY: &str = "wave.play";
    /// `{ "path": <clip>, "to"?: file, "channels"?: 1 | 2, "format"?:
    /// "pcm16" | "pcm24" | "float32", "metadata"?: bool }`: writes the edited
    /// clip in a new WAV file (next to the clip if `to` is a name), with
    /// markers, loops and title.
    pub const WAVE_EXPORT: &str = "wave.export";
    /// `{ "path": <clip>, "from"?: file }`: reads the clip again, or puts
    /// another file in its place. The edits stay.
    pub const WAVE_REIMPORT: &str = "wave.reimport";
    /// `{}`: levels, bands, spectrum, onsets of every bus and the estimated tempo.
    pub const LIVE_ANALYSIS: &str = "live.analysis";
    /// `{ "bpm"?, "beats_per_bar"?, "playing"?, "beats"?, "source"?: "internal" |
    /// "music" | "analysis" | "midi_clock", "follow_analysis"?, "tempo_bus"? }`:
    /// reads or sets the clock (`tempo_bus`: the bus whose hits give the
    /// estimated tempo, empty = automatic).
    pub const LIVE_CLOCK: &str = "live.clock";
    /// `{}`: one tap of tap tempo.
    pub const LIVE_CLOCK_TAP: &str = "live.clock.tap";
    /// `{ "refresh"?: bool }`: the line-in or microphone input
    /// (`oxide_protocol::live::LineInState`): input devices, the one in use,
    /// status, gain, monitor, input peak. Its levels, bands and hits are the
    /// bus "Line In" of `live.analysis`.
    pub const LIVE_LINE_IN: &str = "live.line_in";
    /// `{ "enabled"?: bool, "device"?: name ("" = system default),
    /// "gain_db"?: -20..40, "monitor"?: bool, "save"?: true }`: sets the
    /// line-in (console variables `a.line_in.*`, saved on this machine unless
    /// `save` is false) and answers with the new state.
    pub const LIVE_LINE_IN_SET: &str = "live.line_in.set";
    /// `{}`: MIDI ports, OSC port, last messages, named controls, MIDI learn.
    pub const LIVE_CONTROLLERS: &str = "live.controllers";
    /// `{ "ports"?: [name], "all"?: bool }`: opens MIDI inputs (none: closes them).
    pub const LIVE_MIDI_CONNECT: &str = "live.midi.connect";
    /// `{ "port": n }`: the UDP port for OSC (0 closes it).
    pub const LIVE_OSC_LISTEN: &str = "live.osc.listen";
    /// `{ "name" } | { "cancel": true }`: MIDI learn, the next MIDI or OSC
    /// message becomes the control `name` (`midi.control("name")` in Tarsia).
    pub const LIVE_LEARN: &str = "live.learn";
    /// `{ "name", "source"?: "cc 1/21" | "note 1/60" | "bend 1" | "/osc/address",
    /// "rename"?, "remove"?: true }`: edits a named control by hand.
    pub const LIVE_MAPPING: &str = "live.mapping";
    /// `{}`: the patches with their signals and binds (values of this frame).
    pub const LIVE_PATCHES: &str = "live.patches";
    /// `{ "patch", "enabled": bool }`.
    pub const LIVE_PATCH_SET: &str = "live.patch.set";
    /// `{ "entity"?: id }` (the selection if missing): the binds that drive it, with values.
    pub const LIVE_ENTITY: &str = "live.entity";
    /// `{ "patches": [name] }`: the level patches that run in the open level
    /// (saved with it; empty: all of them), with undo. Without `patches`:
    /// reads the choice.
    pub const LIVE_LEVEL_PATCHES: &str = "live.level_patches";
    /// `{ "patch" }`: the value of every node of a running patch this frame.
    pub const LIVE_PATCH_VALUES: &str = "live.patch.values";
    /// `{ "path": <.ox>, "patch"? }`: the patch graph of the file (nodes with
    /// pins, values, positions; wires), from the open text (unsaved changes
    /// included), with live values while the game runs the same version.
    pub const LIVE_GRAPH: &str = "live.graph";
    /// `{ "path", "patch"?, "op", "x"?, "y"?, "name"?, "into"?: [node, pin],
    /// "from"?: node }`: adds a node (`oxide tarsia nodes` lists `op`).
    pub const LIVE_GRAPH_ADD: &str = "live.graph.add";
    /// `{ "path", "patch"?, "from": node, "to": node, "pin" }`: a wire.
    pub const LIVE_GRAPH_CONNECT: &str = "live.graph.connect";
    /// `{ "path", "patch"?, "node", "pin" }`: the pin goes back to its default.
    pub const LIVE_GRAPH_DISCONNECT: &str = "live.graph.disconnect";
    /// `{ "path", "patch"?, "node", "pin", "value": text }`: a constant.
    pub const LIVE_GRAPH_SET_VALUE: &str = "live.graph.set_value";
    /// `{ "path", "patch"?, "node", "x", "y" }`: writes `@node(x, y)`.
    pub const LIVE_GRAPH_MOVE: &str = "live.graph.move";
    /// `{ "path", "patch"?, "node" }`.
    pub const LIVE_GRAPH_REMOVE: &str = "live.graph.remove";
    /// `{ "path", "patch"?, "node", "name" }`: renames a signal or a field.
    pub const LIVE_GRAPH_RENAME: &str = "live.graph.rename";
    /// `{ "path" }`: undoes the last graph edit of the file.
    pub const LIVE_GRAPH_UNDO: &str = "live.graph.undo";
    /// `{ "path" }`.
    pub const LIVE_GRAPH_REDO: &str = "live.graph.redo";
    /// `{ "path", "view"?: "graph" | "text" }`: opens the file in the Tarsia
    /// editor and shows the graph or the text.
    pub const LIVE_GRAPH_VIEW: &str = "live.graph.view";
    /// `{}`: the virtual stage (`oxide_protocol::stage::StageState`): fixtures,
    /// projectors, screens, lasers with their warnings, laser zones, laser
    /// safety, DMX ports.
    pub const LIVE_STAGE: &str = "live.stage";
    /// `{ "universe"? }`: DMX monitor, the 512 values of every universe that
    /// arrives from a console or that the game sends, and the fixture patch.
    pub const LIVE_DMX: &str = "live.dmx";
    /// `{ "artnet_port"?, "sacn_port"? (0 closes), "lan"?: bool,
    /// "output"?: "off" | "art_net" | "sacn", "output_address"? }`.
    pub const LIVE_DMX_CONFIG: &str = "live.dmx.config";
    /// `{ "universe", "start"?: 1, "values": [0..255] }`: DMX values received
    /// as if a console had sent them.
    pub const LIVE_DMX_INJECT: &str = "live.dmx.inject";
    /// `{}`: the fixture profiles (built-in and `Content/live/fixtures/*.ron`).
    pub const LIVE_PROFILES: &str = "live.profiles";
    /// `{ "armed": bool }`: arms or disarms the lasers. They are always
    /// disarmed when the game starts and when Play starts or stops.
    pub const LIVE_LASER_ARM: &str = "live.laser.arm";
    /// `{}`: emergency stop of every laser (also F12 in the editor and F12 or
    /// Pause in the game window).
    pub const LIVE_LASER_STOP: &str = "live.laser.stop";
    /// `{ "laser": name, "points": [{ "x", "y", "r", "g", "b" }] }`: a frame
    /// for a laser whose source is the network (x, y in -1..1).
    pub const LIVE_LASER_FRAME: &str = "live.laser.frame";
    /// `{}`: the outputs of the project (`oxide_protocol::outputs::OutputsState`):
    /// every output with its window, picture, warp, blend, Spout and
    /// recording, the monitors, show mode.
    pub const LIVE_OUTPUTS: &str = "live.outputs";
    /// `{ "name"?, "copy_of"? }`: a new output (a window on the main monitor
    /// showing the main camera), or a copy of one.
    pub const LIVE_OUTPUTS_ADD: &str = "live.outputs.add";
    /// `{ "output" }`.
    pub const LIVE_OUTPUTS_REMOVE: &str = "live.outputs.remove";
    /// `{ "output", "changes": { … } }` or `{ "output", <field>: … }`: fields of
    /// the output to change (`name`, `enabled`, `window`, `source`, `canvas`,
    /// `region`, `warp`, `blend`, `brightness`, `spout`); objects are merged.
    pub const LIVE_OUTPUTS_SET: &str = "live.outputs.set";
    /// `{ "open": bool }`: opens or closes the output windows.
    pub const LIVE_OUTPUTS_OPEN: &str = "live.outputs.open";
    /// `{ "output"?: name | null }`: shows the warp handles on that output
    /// (drag them there, arrows nudge, Tab picks, Esc ends), or hides them.
    pub const LIVE_OUTPUTS_CALIBRATE: &str = "live.outputs.calibrate";
    /// `{ "output", "corner"?: 0..3, "point"?: [column, row], "x", "y",
    /// "relative"?: bool, "grid"?: [columns, rows], "reset"?: "corners" | "grid" | "all" }`.
    pub const LIVE_OUTPUTS_WARP: &str = "live.outputs.warp";
    /// `{ "redo"?: bool }`: undoes the last change of the outputs.
    pub const LIVE_OUTPUTS_UNDO: &str = "live.outputs.undo";
    /// `{ "output", "record": bool, "path"?: <.mp4> }`: records the picture of
    /// an output (default `Saved/Recordings/<output> <time>.mp4`).
    pub const LIVE_OUTPUTS_RECORD: &str = "live.outputs.record";
    /// `{ "output", "path" }`: saves what an output window shows now (after
    /// warp and blend) to a PNG, written a frame or two later.
    pub const LIVE_OUTPUTS_SCREENSHOT: &str = "live.outputs.screenshot";
    /// `{}`: Spout senders of this computer.
    pub const LIVE_SPOUT_SENDERS: &str = "live.spout.senders";
    /// `{}`: show mode: Play starts (if needed) and every enabled output opens
    /// on its monitor; the editor stays the operator's console.
    pub const SHOW_START: &str = "show.start";
    /// `{}`: ends show mode and Play.
    pub const SHOW_STOP: &str = "show.stop";
    /// `{}`: runs the game on its own in show mode (outputs on their
    /// monitors, its window as the operator's view); it keeps running when
    /// the editor closes. Answers `{ "pid", "port" }`.
    pub const SHOW_LAUNCH: &str = "show.launch";
    /// `{}`: whether a show launched with `show.launch` is running.
    pub const SHOW_STATUS: &str = "show.status";
    /// `{}`: closes the show launched with `show.launch`.
    pub const SHOW_CLOSE: &str = "show.close";
    /// `{ "method", "params"? }`: a call to the show launched with
    /// `show.launch` (e.g. `oxide.live.clock.tap`, `oxide.live.laser.stop`).
    pub const SHOW_BRP: &str = "show.brp";
    /// `{}`: the music player (current and queued track, position, tempo).
    pub const MUSIC_STATE: &str = "music.state";
    /// `{ "path", "fade"?: s, "at"?: "now" | "next_beat" | "next_bar" | "end",
    /// "bpm"?, "looping"?: bool, "volume_db"? }`: plays a track on the Music bus.
    pub const MUSIC_PLAY: &str = "music.play";
    /// `{ "path", "seconds"?: 2, "bpm"? }`: crossfade to a track.
    pub const MUSIC_CROSSFADE: &str = "music.crossfade";
    /// `{ "path", "at"?: "next_bar" | "next_beat" | "end", "bpm"? }`.
    pub const MUSIC_QUEUE: &str = "music.queue";
    /// `{ "fade"?: s }`.
    pub const MUSIC_STOP: &str = "music.stop";
    /// `{ "path": <.scn.ron content path>, "at"?: "now" | "next_beat" | "next_bar" }`:
    /// during Play the game changes level by itself (`@persistent` patches,
    /// clock and music go on); otherwise the editor opens the level.
    pub const LEVEL_OPEN: &str = "level.open";
    /// `{}`: the level the game opened last and the pending change.
    pub const LEVEL_CURRENT: &str = "level.current";
    /// No parameters: the state of the game audio (`oxide_protocol::audio::AudioState`):
    /// backend, listener, buses with VU (peak and RMS in dBFS), emitters, voices.
    pub const AUDIO_STATE: &str = "audio.state";
    /// `{ "bus", "volume_db"?, "muted"?, "solo"?, "pause_with_game"?, "parent"? }`.
    pub const AUDIO_SET_BUS: &str = "audio.set_bus";
    /// `{ "name", "parent"? }`: a new bus (under Master if not given).
    pub const AUDIO_ADD_BUS: &str = "audio.add_bus";
    /// `{ "bus" }`: removes a custom bus with its children.
    pub const AUDIO_REMOVE_BUS: &str = "audio.remove_bus";
    /// `{ "bus", "effects": [{ "type": "low_pass" | "high_pass" | "reverb", ... }] }`.
    pub const AUDIO_SET_EFFECTS: &str = "audio.set_effects";
    /// `{ "path"? }`: writes the mixer in the Content (`audio/main.oxmixer`).
    pub const AUDIO_SAVE_MIXER: &str = "audio.save_mixer";
    /// `{ "entity", "action": "play" | "stop" }`: starts or stops an Audio Emitter.
    pub const AUDIO_EMITTER: &str = "audio.emitter";
    /// `{ "clip", "bus"?, "position"?: [x, y, z], "volume_db"?, "looping"? }`:
    /// the game plays a Content clip.
    pub const AUDIO_PLAY: &str = "audio.play";
    /// No parameters: stops the `audio.play` clips and the editor preview.
    pub const AUDIO_STOP: &str = "audio.stop";
    /// `{ "path": <content path> }`: the editor plays a Content sound
    /// (Content Browser preview, no game needed). With
    /// `{ "stop": true }` it stops it. Answers with what is playing.
    pub const AUDIO_PREVIEW: &str = "audio.preview";
    /// No parameters: the animated entities of the game (name, graph, current
    /// state of each state machine, errors).
    pub const ANIMATION_LIST: &str = "animation.list";
    /// `{ "entity": <id> }`: animation state of an entity: state machines
    /// (state, time, last transition), how much each node counts, clips with weight and
    /// time, curves, parameters, events, root motion.
    pub const ANIMATION_INSPECT: &str = "animation.inspect";
    /// `{ "entity": <id>, "name", "value": number | bool | [x, y, z] |
    /// {"entity": <id>} | null }`: changes a parameter (a `Trigger` is fired with
    /// `true`; a `Target` is a point, an object or nothing).
    pub const ANIMATION_SET_PARAM: &str = "animation.set_param";
    /// `{ "path": <.oxanim or glTF> }`: definition, errors, clips (duration,
    /// root motion, retarget, events) and bones of the model.
    pub const ANIMATION_GRAPH: &str = "animation.graph";
    /// `{ "path": <.oxanim>, "graph": <definition as in animation.graph> }`:
    /// writes the file in the Content and reloads it in the game.
    pub const ANIMATION_SAVE: &str = "animation.save_graph";
    /// `{ "path": <.oxanim or glTF with clips>, "place"?: "Body/Combat", "select"?:
    /// [names] | {"transition": n}, "watch"?: <entity> | null }`: opens the animation
    /// editor (like the double click in the Content Browser), on a state machine, the
    /// graph of a state or a blend space. `watch`: shows the live values of a character
    /// of the level instead of the preview's. Answers with what is open and chosen.
    pub const ANIMATION_OPEN: &str = "animation.open";
    /// `{ "path": <.oxanim>, "edits": [..], "then"?: "save" | "revert" | "undo" | "redo" }`:
    /// changes the graph as the editor does (a draft, played at once, one step to
    /// undo). Each edit has `op` and `place` ("" = the main graph): `add_node`
    /// (`kind`, `name`?, `inputs`?, `at`?), `connect` (`from`, `to`: "" = the output,
    /// `pin`?), `disconnect` (`to`, `pin`), `rename` (`old`, `new`), `remove`
    /// (`nodes` | `states` | `transition`), `add_state` (`name`, `clip` | `motion`),
    /// `add_transition` (`from`, `to`), `add_clip` (`value`: name, source, retarget…), `add_param` (`name`, `default`),
    /// `add_clips` (`file`: a glTF of the Content, `retarget`?, `root_motion`?: all its animations that
    /// the graph does not have, the two flags chosen from the skeletons if not given; made: the names),
    /// `add_motion_set` (`name`?, `value`?: clips, weights…; without it, all the clips), `remove_motion_set` (`name`),
    /// `remove_param` (`name`), `set` (`node` | `state` | `transition` | `clip` | `motion_set`,
    /// `value`: the fields to change). All of them, or none.
    pub const ANIMATION_EDIT: &str = "animation.edit";
    /// Controls the animation editor preview: `{ "clip"?: <name,
    /// "" = whole graph>, "playing"?, "looping"?, "time"?: s, "speed"?,
    /// "params"?: { name: value }, "orbit"?: [degrees, degrees, m], "in_place"?,
    /// "restart"? }`. Answers with the preview state (without the image) and, if the preview is
    /// on the screen, with its `pace` in the last second: `images_per_second`, `age_ms` (from
    /// when the game begins an image to when the panel has it), `worst_gap_ms`.
    pub const ANIMATION_PREVIEW: &str = "animation.preview";
    /// `{ "path": <content path> }`: opens the asset like the double click of the
    /// Content Browser (a tab of the Asset Editor; a scene in the level).
    /// `{ "close": <content path> }` closes the tab. Answers with the tabs.
    /// A scene with unsaved changes in the level needs `"force": true`.
    pub const ASSET_OPEN: &str = "asset.open";
    /// No parameters: the documents of the top bar (the scene, id 0, and the
    /// asset editors and tools open as documents).
    pub const DOCUMENT_LIST: &str = "document.list";
    /// `{ "config"?: "debug" | "development" | "release" }`: the configuration
    /// the editor builds the game with (editor preference; a project
    /// can fix it with `[game] profile`). Changing it rebuilds and restarts the
    /// game. Answers with the wanted one, where it comes from and that of the running game.
    pub const GAME_BUILD_CONFIG: &str = "game.build_config";
    /// `{ "enabled"?: bool }`: builds the game with Tracy (feature
    /// `oxide_runtime/tracy`); changing it rebuilds and restarts the game.
    /// Answers with the preference and with the state of the running game.
    pub const GAME_TRACY: &str = "game.tracy";
    /// No parameters: CPU times per schedule and per render phase, GPU
    /// times per pass, memory (process, VRAM per group, textures) and
    /// counts (`oxide_protocol::profiler::ProfilerSnapshot`).
    pub const PROFILER_SNAPSHOT: &str = "profiler.snapshot";
    /// `{ "since"?: <frame> }`: the frame history (duration, game and
    /// render CPU, GPU), up to the last 1200.
    pub const PROFILER_HISTORY: &str = "profiler.history";
    /// `{ "frames": N, "path"?: <file .csv> }`: captures the next N frames with
    /// the times per schedule and per pass, waits for it to finish and writes the
    /// CSV (without `path`, in the project's `Saved/Profiling`). Answers with the
    /// path, the frames and the averages.
    pub const PROFILER_CAPTURE: &str = "profiler.capture";
    /// `{ "mode": "off" | "fps" | "unit" | "unitgraph" | "gpu", "corner"?, "graph_corner"? }`: the
    /// statistics overlay in the viewport (like `stat unit` / `stat unitgraph` / `stat gpu`). The
    /// corners are the Editor Preferences `viewport.stats_position` and
    /// `viewport.stats_graph_position` (`with_values` puts the graph under the values).
    pub const PROFILER_OVERLAY: &str = "profiler.overlay";
    /// `{ "path": <content path> }` opens the editor of an asset (a scene goes into the
    /// level, `force` if there are changes) or `{ "panel": <name> }` makes a
    /// tool a document.
    pub const DOCUMENT_OPEN: &str = "document.open";
    /// `{ "id" | "path" | "panel", "save"?: bool, "discard"?: bool }`: closes the
    /// document (a tool goes back into the dock where it was). With unsaved
    /// changes `save` or `discard` is needed.
    pub const DOCUMENT_CLOSE: &str = "document.close";
    /// `{ "id" | "path" | "panel" }`: brings the document to the front; `id: 0` is the scene.
    pub const DOCUMENT_FOCUS: &str = "document.focus";
    /// `{ "id" | "path" | "panel" }`: detaches the document into its own window.
    pub const DOCUMENT_DETACH: &str = "document.detach";
    /// `{ "id" | "path" | "panel" }`: puts the document back in the bar of the main window.
    pub const DOCUMENT_ATTACH: &str = "document.attach";
    /// `{ "id", "before"?: <document id> }`: moves the tab in the bar
    /// (before `before`, or at the end).
    pub const DOCUMENT_MOVE: &str = "document.move";
    /// No parameters: the particle effects (`[{ entity, name, effect, playing }]`).
    /// An effect from a `.oxfx` is edited with `effect.*` on its file; an
    /// inline one is saved to a file first (`vfx.save`).
    pub const VFX_LIST: &str = "vfx.list";
    /// `{ "entity": <id> }`: the effect restarts from zero.
    pub const VFX_RESTART: &str = "vfx.restart";
    /// `{ "entity": <id>, "path"?: <content path .oxfx> }`: saves the
    /// definition in a Content file and links the effect to the file.
    pub const VFX_SAVE: &str = "vfx.save";
    /// No parameters: the Gaussian splats of the level (`[{ entity, name,
    /// splat, status, count, sh_degree, min, max }]`). Their values change
    /// with `entity.set_field` on `GaussianSplat` (`path=.opacity`,
    /// `.deform.noise`); a new one comes from `entity.create kind=gaussian_splat`
    /// or `content.spawn` of a `.ply`/`.spz`.
    pub const SPLAT_LIST: &str = "splat.list";
    /// `{ "position"?: [x, y, z] }`: what the zones do at a position, by
    /// default where the viewport camera is (`{ position, zones: [{ entity,
    /// name, weight, strength, overrides }], fields: [{ field, level, value }] }`).
    /// A zone comes from `entity.create kind=zone_sphere` or
    /// `kind=zone_region`; its values change with `entity.set_field` on
    /// `ZoneSphere` (`path=.radius`, `.falloff.edge`), `ZoneRegion` (`.fade`),
    /// `Spline` (`.points`, the outline of a region) and `Zone` (`.strength`,
    /// `.overrides`).
    pub const ZONE_STATE: &str = "zone.state";
    /// `{ "cells"?: bool }`: the open level as a Large World (`oxide_protocol::mosaic::WorldState`):
    /// how many objects it has and how many are loaded, what they are loaded around and, with
    /// `cells`, every cell as `[x, y, side, "loaded" | "arriving" | "leaving" | "away", objects]`.
    pub const WORLD_STATE: &str = "world.state";
    /// `{ "on": bool }`: makes the open level a Large World (only what is around the player and
    /// the camera is loaded; at the next save it becomes many files), or one loaded whole again.
    pub const WORLD_SET: &str = "world.set";
    /// `{ "entity": id }` or `{ "name": string }`: why an object is loaded, or is not.
    pub const WORLD_WHY: &str = "world.why";
    /// `{ "entities": [id] }`: loads the objects that are not, with what stands near them. Every
    /// method that names an object does it by itself.
    pub const WORLD_LOAD: &str = "world.load";
    /// `{ "x", "y" }`: takes the camera of the viewport above a point of the level, in metres.
    pub const WORLD_GO: &str = "world.go";
    /// `{ "x", "y" }`: that point on the landscape, `[x, y, z]`.
    pub const WORLD_GROUND: &str = "world.ground";
    /// `{ "x", "y", "on"?: bool }`: keeps loaded what is around a point wherever the camera goes,
    /// up to eight places, until the level is closed; with `on` false lets it go.
    pub const WORLD_KEEP: &str = "world.keep";
    /// `{ "x", "y" }`: selects what stands in the square of the map that the point is in, loaded
    /// or not.
    pub const WORLD_SELECT: &str = "world.select";
    /// `{ "show"?: "whole" | "camera", "zoom"?: number, "player_starts"?: bool }`: the map of the
    /// Large World panel. The whole level, or the camera in the middle with the same zoom; then
    /// `zoom` times as large. Replies `{ center, metres_per_pixel, whole, camera_in_view,
    /// player_starts }`.
    pub const WORLD_MAP: &str = "world.map";
    /// The Camera Rails of the level (`entity.create kind=camera_rail`):
    /// `{ rails: [{ entity, name, playing, time, seconds, distance, length,
    /// position, rotation }] }`. The rail is the `Spline` of the entity above
    /// it (`spline.edit`); how it travels is in `CameraRail`
    /// (`entity.set_field`). `docs/camera-rail.md`.
    pub const CAMERA_RAIL_STATE: &str = "camera_rail.state";
    /// `{ "entity"? | "name"? }` (neither: every rail): runs it. Outside Play
    /// it is a preview, which changes nothing of the level.
    pub const CAMERA_RAIL_PLAY: &str = "camera_rail.play";
    pub const CAMERA_RAIL_PAUSE: &str = "camera_rail.pause";
    /// Back to the distance set in Details.
    pub const CAMERA_RAIL_STOP: &str = "camera_rail.stop";
    /// `{ "seconds", "entity"? | "name"? }`: to that moment of the run.
    pub const CAMERA_RAIL_SEEK: &str = "camera_rail.seek";
    /// During Play: `{ "camera": <id> | "name": string, "transition"?, "seconds"?, "curve"? }`
    /// takes the view of the game to that camera with a smooth transition
    /// (`glide`) or through black (`fade_to_black`); without `camera` and
    /// `name` back to the player's. `curve`: a preset of
    /// `curve.presets` or four numbers as in CSS.
    pub const CAMERA_VIEW: &str = "camera.view";
    /// `{ "entity", "field", "value"? }`: makes a zone override a field of
    /// the level (one of `catalog` in `zone.state`, as
    /// `RenderSettings.height_fog.density`), or changes the value it wants: a
    /// number, `true`/`false`, the name of a choice, `[x, y, z]`, or
    /// `[r, g, b, a]` linear for a colour. Without `value` the override starts
    /// from the level's value. With undo; answers `{ edit, overrides }`.
    pub const ZONE_ADD_OVERRIDE: &str = "zone.add_override";
    /// `{ "entity", "field" }`: the zone stops overriding the field. With undo.
    pub const ZONE_REMOVE_OVERRIDE: &str = "zone.remove_override";
    /// No parameters: the weather of the level now (`docs/weather.md`): preset, values,
    /// surface state (wetness, puddles, snow and dust cover), the wind with its gust,
    /// which values the Sky and gameplay pin, season and temperature, recent strikes.
    pub const WEATHER_STATE: &str = "weather.state";
    /// `{ "preset"?, "transition"?, "wind_direction"?, "forecast"?, "seed"?,
    /// "days_per_year"?, "surface"?: "Simulated" | "Manual", "wetness"?, "puddles"?,
    /// "snow_cover"?, "dust_cover"?, "wet_time"?, … }`: changes the Sky of the level,
    /// with undo. `preset` takes `rain`, `Light Snow`, `engine://weather/rain` or a
    /// `.oxweather` of the Content; `forecast` a climate (`temperate`, …) or `""`.
    pub const WEATHER_SET: &str = "weather.set";
    /// `{ "field", "value", "direction"?, "gameplay"? }`: pins a weather value
    /// (`rain`, `wind` in m/s with its direction in degrees, …) whatever the preset
    /// says. On the Sky with undo, or for gameplay (`"gameplay": true`, not saved).
    pub const WEATHER_SET_VALUE: &str = "weather.set_value";
    /// `{ "field", "gameplay"? }`: the preset decides the value again.
    pub const WEATHER_RELEASE_VALUE: &str = "weather.release_value";
    /// `{ "preset"?, "transition"? }`: gameplay changes the weather (as a game would:
    /// not saved in the level); without `preset` the Sky decides again.
    pub const WEATHER_CHANGE: &str = "weather.change";
    /// `{ "position"?: [x, y, z] }`: lightning strikes now (near the camera without a position).
    pub const WEATHER_STRIKE: &str = "weather.strike";
    /// `{ "hours"? }`: what the Sky's climate has in store (`[{ preset, from, to, season }]`).
    pub const WEATHER_FORECAST: &str = "weather.forecast";
    /// `{ "preset"? }`: Preview Weather: shows a preset in the viewport without
    /// changing the level; without `preset` it turns off.
    pub const WEATHER_PREVIEW: &str = "weather.preview";
    /// No parameters: the presets, the engine's first (`[{ path, name, icon, engine }]`).
    pub const WEATHER_PRESETS: &str = "weather.presets";
    /// `{ "path" }`: a preset with its values.
    pub const WEATHER_PRESET_GET: &str = "weather.preset.get";
    /// `{ "path", "name"?, "icon"?, "cloud_coverage"?, "fog"?, "rain"?, "snow"?,
    /// "dust"?, "thunder"?, "gusts"?, "wind"?: speed | [x, y], "wind_from_sky"? }`:
    /// changes a project preset (`.oxweather`).
    pub const WEATHER_PRESET_SET: &str = "weather.preset.set";
    /// `{ "path", "from"?, "overwrite"?, …values }`: a new project preset, empty or a
    /// copy of another (*Copy to Project* of an engine preset).
    pub const WEATHER_PRESET_NEW: &str = "weather.preset.new";
    /// `{ "panel"?: bool }`: how the project is with git (`docs/git.md`): `{ state, branch,
    /// files: [{ path, change, size }], not_pushed, identity, suggestions, unsaved }`. The
    /// paths are from the folder of the project. `panel` opens or closes the panel.
    pub const GIT_STATUS: &str = "git.status";
    /// `{ "message", "paths"? }`: commits files or folders of the project as they are on the
    /// disk (default: everything), and nothing else; answers `{ commit, files, left }`.
    pub const GIT_COMMIT: &str = "git.commit";
    /// `{ "paths" }`: takes files or folders back to the last commit. What was changed is
    /// lost; new files go to the Recycle Bin.
    pub const GIT_DISCARD: &str = "git.discard";
    /// `{ "apply"?: bool }`: the lines `.gitignore` and `.gitattributes` should have and do
    /// not; with `apply` they are added.
    pub const GIT_IGNORE: &str = "git.ignore";
    /// No parameters: makes a git repository of the project ("Start Version Control").
    pub const GIT_START: &str = "git.start";
    /// No parameters: the nodes of the procedural graphs (`docs/procedural.md`), each with its
    /// inputs, properties and what comes out of it: `{ nodes }`.
    pub const PROCEDURAL_NODES: &str = "procedural.nodes";
    /// `{ "path" }`: a procedural graph (`.oxproc`): `{ graph, text, problems, parameters }`.
    pub const PROCEDURAL_GET: &str = "procedural.get";
    /// `{ "path", "graph" }`: writes a graph, given as JSON or as the text of the file; a new
    /// file is made. The level that uses it follows at once.
    pub const PROCEDURAL_SET: &str = "procedural.set";
    /// `{ "path", "edits" }`: changes some nodes and links, all of them or none; a new file is
    /// made. `add` can give a node a name (`as`) for the edits after it; answers as
    /// `procedural.get`, and `names`, the numbers of those nodes.
    pub const PROCEDURAL_EDIT: &str = "procedural.edit";
    /// No parameters: what every object with a graph has made in the level: `{ contents,
    /// splines, layers }`, with the models, the parts that wait, the problems, and the points
    /// and the milliseconds of each node.
    pub const PROCEDURAL_STATE: &str = "procedural.state";
    /// `{ "entity" }`: Convert to Objects, with undo: in the place of an object with a graph an
    /// ordinary object for each model that the graph puts in its area. Answers at once.
    pub const PROCEDURAL_CONVERT: &str = "procedural.convert";
    /// `{ "path", "node" }`: Show Points: the points that come out of a node of a graph are drawn
    /// in the level, around where the camera looks; of a node that places models, those it puts
    /// them on. Without a `node` they go away.
    pub const PROCEDURAL_SHOW: &str = "procedural.show";
    /// `{ "path" }`: an AI query (`.oxquery`, `docs/ai.md`): `{ query, text }`, as JSON and
    /// as the text of its file.
    pub const AI_QUERY_GET: &str = "ai.query.get";
    /// `{ "path", "query" }`: writes a query, given as JSON or as the text of the file; a
    /// new file is made. What the game would refuse (too many points) is an error.
    pub const AI_QUERY_SET: &str = "ai.query.set";
    /// `{ "path" | "query", "entity"? | "at"?, "target"?, "limit"? }`: runs a query now and
    /// answers `{ picked, good, count, candidates, tests, ms, … }`: the candidates from the
    /// best, each with the value and the score of every test, or the test that dropped it.
    /// Without `entity` and `at` the selected object asks.
    pub const AI_QUERY_RUN: &str = "ai.query.run";
    /// `{ "entity"?, "ago"? }`: the agents of the running game (`{ agents, chosen, … }`)
    /// and, of one, what it knows of the others and how, its blackboard, state, behavior
    /// tree and queries; now or up to twenty seconds ago.
    pub const AI_DEBUG: &str = "ai.debug";
    /// `{ "entity" }`: the points of a spline (`{ entity, closed, length,
    /// points: [{ position, world, mode, tangent, width, roll }], selected }`).
    /// A spline is the outline of a region zone (`entity.create kind=zone_region`).
    pub const SPLINE_GET: &str = "spline.get";
    /// `{ "entity", "change", … }`: one change to a spline, with undo; answers
    /// `{ edit, state }` (`state` as `spline.get`). The changes:
    /// `set_point` (`index`, and any of `position`, `world` = the position is
    /// in the world, `mode` = `Auto` | `Linear` | `Free`, `tangent`, `width`,
    /// `roll`), `insert_point` (`t` on the curve, `1.5` = halfway between the
    /// second and the third point, or `position` to add at the end),
    /// `remove_point` (`index`), `set_closed` (`closed`), `select_point`
    /// (`index` or nothing: the point the viewport gizmo is on). In the
    /// viewport: drag a point, Shift+drag up and down, Alt+drag to pull out a
    /// copy, Ctrl+click on the curve to add a point, Delete to remove the
    /// selected one.
    pub const SPLINE_EDIT: &str = "spline.edit";
    /// `{ "position"?: [x, y, z] }`: the water at a position, by default
    /// where the viewport camera is (`{ position, water: { entity, name,
    /// height, normal, velocity, depth, submersion, deterministic } | null }`).
    /// Water comes from `entity.create kind=ocean | lake | river |
    /// flow_domain`; its values change with `entity.set_field` on `WaterBody`
    /// (`.waves.wind_speed`, `.look.clarity`…), `FlowDomain` (`.size`,
    /// `.cell`, `.edges.front`…), `FlowModifier` (`.rate`, `.radius`) and
    /// `Buoyancy` (on a dynamic body, to make it float).
    pub const WATER_QUERY: &str = "water.query";
    /// No parameters: every water body and Flow domain of the level, with
    /// waves (significant height, period), mode, cells, memory, time per
    /// frame and warnings with their fix.
    pub const WATER_BODIES: &str = "water.bodies";
    /// No parameters: as `water.bodies`, with the totals (CPU and GPU ms,
    /// memory) and the frame budget they compare with.
    pub const WATER_COST: &str = "water.cost";
    /// `{ "entity", "seconds"?, "reset"? }`: runs a Flow domain in the
    /// background until its water settles (or for `seconds` of water time);
    /// `reset` starts from a dry bed captured again from the colliders.
    /// `water.bodies` shows it settling.
    pub const FLOW_SIMULATE: &str = "flow.simulate";
    /// `{ "entity", "path"? }`: saves the domain's water as `.oxflow` in the
    /// Content (`water/<name>.oxflow` by default) and points the domain at
    /// it. With undo.
    pub const FLOW_BAKE: &str = "flow.bake";
    /// `{ "entity", "mode": "Baked" | "BakedLocal" | "Live" }`: what the
    /// domain runs. With undo.
    pub const FLOW_SET_MODE: &str = "flow.set_mode";
    /// `{ "entity" }`: spawns a Flow domain sized along a River water body's
    /// spline path.
    pub const FLOW_PROPOSE_DOMAIN: &str = "flow.propose_domain";
    /// No parameters: the actors that can be placed: their file (or name, if the code or
    /// the engine declares them), label, category, base, error.
    pub const ACTOR_LIST: &str = "actor.list";
    /// `{ "path", "entities"? , "base"? }`: a new `.oxactor`. `entities`: objects of the
    /// level become it and an instance takes their place, with undo. `base`: a variant of
    /// that actor. Neither: an empty one.
    pub const ACTOR_CREATE: &str = "actor.create";
    /// `{ "entity" }`: the objects of an instance of the level (or of an open actor), with
    /// the values they change.
    pub const ACTOR_TREE: &str = "actor.tree";
    /// `{ "entity", "component"? }`: back to the values of the actor: a component, an
    /// object, or all the instance (its root). With undo.
    pub const ACTOR_RESET: &str = "actor.reset";
    /// `{ "entity" }`: what an instance (or one of its objects) changes becomes its actor's: the
    /// file is written and every other instance follows. With undo.
    pub const ACTOR_APPLY: &str = "actor.apply";
    /// `{ "entity" }`: an instance becomes ordinary objects. With undo.
    pub const ACTOR_UNPACK: &str = "actor.unpack";
    /// `{ "path" }`: opens the window of an actor and reports its objects, the selection
    /// and whether there is something to save. The others below report the same. The ids of
    /// the objects work with `entity.components`, `entity.set_field`, `component.add`….
    pub const ACTOR_OPEN: &str = "actor.open";
    /// `{ "path", "entities" }`: selects objects in the window (the main one last).
    pub const ACTOR_SELECT: &str = "actor.select";
    /// `{ "path", "kind" | "asset", "parent"?, "position"? }`: adds an object of a kind of
    /// `entity.create`, or a model, a sound, another actor.
    pub const ACTOR_ADD: &str = "actor.add";
    /// `{ "path", "entities"? }`: the selected ones without `entities`.
    pub const ACTOR_DUPLICATE: &str = "actor.duplicate";
    pub const ACTOR_DELETE: &str = "actor.delete";
    /// `{ "path", "entity", "name" }`.
    pub const ACTOR_RENAME: &str = "actor.rename";
    /// `{ "path", "entities", "parent" }`.
    pub const ACTOR_REPARENT: &str = "actor.reparent";
    /// `{ "path", "entities"?, "by"?, "turn"?: { "axis", "degrees" }, "scale"? }`: moves
    /// objects as the handles do, in the axes of the actor.
    pub const ACTOR_MOVE: &str = "actor.move";
    /// `{ "path", "yaw"?, "pitch"?, "distance"?, "floor"?, "frame"?: "all" | "selected" }`.
    pub const ACTOR_VIEW: &str = "actor.view";
    /// `{ "path" }`.
    pub const ACTOR_UNDO: &str = "actor.undo";
    pub const ACTOR_REDO: &str = "actor.redo";
    /// `{ "path" }`: writes the file (every instance follows) / goes back to it.
    pub const ACTOR_SAVE: &str = "actor.save";
    pub const ACTOR_REVERT: &str = "actor.revert";
    /// No parameters: the open effect editors (`[{ path, dirty }]`).
    pub const EFFECT_LIST: &str = "effect.list";
    /// `{ "path" }`: opens the effect document and reports its fields,
    /// unsaved changes and preview (the other `effect.*` report them too).
    pub const EFFECT_STATE: &str = "effect.state";
    /// `{ "path", "field", "value" }`: changes a parameter, `<module id>.<param>`
    /// (`gravity.acceleration`, `spawn_rate.rate`, `attractor_2.strength`,
    /// `sprite.lighting` = `"Lit"` for particles lit by the scene), a module id
    /// alone for its first parameter, or `capacity`; with undo, seen at once in
    /// the preview.
    pub const EFFECT_SET: &str = "effect.set";
    /// No parameters: every kind of module, by stage, with its parameters.
    pub const EFFECT_MODULES: &str = "effect.modules";
    /// `{ "path", "kind", "index"? }`: adds a module (by default at the end of
    /// its stage) and reports its id.
    pub const EFFECT_MODULE_ADD: &str = "effect.module.add";
    /// `{ "path", "module": <id or index> }`.
    pub const EFFECT_MODULE_REMOVE: &str = "effect.module.remove";
    /// `{ "path", "module", "to": <index> }`: moves a module in the stack.
    pub const EFFECT_MODULE_MOVE: &str = "effect.module.move";
    /// `{ "path", "module", "enabled": bool }`: switches a module on or off.
    pub const EFFECT_MODULE_ENABLE: &str = "effect.module.enable";
    /// `{ "path", "module"?, "collapsed"?: bool }`: selects a module in the
    /// panel (`null`: none) and opens or closes it.
    pub const EFFECT_MODULE_SELECT: &str = "effect.module.select";
    /// `{ "path" }`: the shader generated for the stack of modules (WESL).
    pub const EFFECT_SHADER: &str = "effect.shader";
    /// `{ "path", "restart"?, "paused"?, "speed"?, "looping"?, "floor"?,
    /// "yaw"?, "pitch"?, "distance"?, "reset"? }`: the preview.
    pub const EFFECT_PREVIEW: &str = "effect.preview";
    /// `{ "path", "text"?, "edit"? }`: reads or replaces the text of the file;
    /// `edit` shows the text instead of the modules, or vice versa.
    pub const EFFECT_TEXT: &str = "effect.text";
    /// `{ "path" }`.
    pub const EFFECT_UNDO: &str = "effect.undo";
    pub const EFFECT_REDO: &str = "effect.redo";
    /// `{ "path" }`: saves (the effects of the scene are updated) / goes back to the file.
    pub const EFFECT_SAVE: &str = "effect.save";
    pub const EFFECT_REVERT: &str = "effect.revert";
    /// No parameters: the open string tables (`[{ folder, dirty }]`).
    pub const STRINGS_LIST: &str = "strings.list";
    /// `{ "path": <.oxloc> }`: opens the table (all the languages of the folder)
    /// and reports languages, visible rows, counts and unsaved changes
    /// (the other `strings.*` report them too).
    pub const STRINGS_STATE: &str = "strings.state";
    /// `{ "path", "filter"?: "all" | "missing" | "unused", "search"?, "select"?: key | null }`.
    pub const STRINGS_VIEW: &str = "strings.view";
    /// `{ "path", "key", "language", "text": string | null }`: `null` removes the text.
    pub const STRINGS_SET: &str = "strings.set";
    /// `{ "path", "key", "text"? }`: a new key, the text in the first language.
    pub const STRINGS_ADD_KEY: &str = "strings.add_key";
    /// `{ "path", "key", "to" }`: on save, whoever uses it changes too.
    pub const STRINGS_RENAME: &str = "strings.rename";
    /// `{ "path", "keys": [..] }` o `{ "path", "unused": true }`.
    pub const STRINGS_REMOVE: &str = "strings.remove";
    /// `{ "path", "code", "name"? }`: a new language, a file in the folder.
    pub const STRINGS_ADD_LANGUAGE: &str = "strings.add_language";
    /// `{ "path", "key" }`: where the key is used (Content and game code).
    pub const STRINGS_REFERENCES: &str = "strings.references";
    /// `{ "path", "file": <.csv path> }`: the translators' sheet.
    pub const STRINGS_EXPORT: &str = "strings.export";
    /// `{ "path", "file": <.csv path> }`: reads the translations (to be saved).
    pub const STRINGS_IMPORT: &str = "strings.import";
    /// `{ "path" }`.
    pub const STRINGS_UNDO: &str = "strings.undo";
    pub const STRINGS_REDO: &str = "strings.redo";
    pub const STRINGS_SAVE: &str = "strings.save";
    pub const STRINGS_REVERT: &str = "strings.revert";
    /// No parameters: the open Materia Editor tabs (`[{ path, dirty }]`).
    pub const MATERIAL_LIST: &str = "material.list";
    /// No parameters: the node library (kind, pins, properties, the placement
    /// `shortcut` key and the `icon`).
    pub const MATERIAL_NODE_TYPES: &str = "material.node_types";
    /// `{ "kind"?: "material" | "function" | "instance", "folder"?, "parent"? }`:
    /// creates the asset in the Content and opens its document when the import is done.
    pub const MATERIAL_NEW: &str = "material.new";
    /// `{ "path" }`: the open graph (nodes with pins and values, links,
    /// parameters, settings, errors per node). Opens the document if needed.
    pub const MATERIAL_STATE: &str = "material.state";
    /// `{ "path", "kind", "x"?, "y"?, "props"?: {..}, "function"?: <.oxmatfn> }` → `{ node }`.
    /// `kind: "comment"` adds a box.
    pub const MATERIAL_ADD_NODE: &str = "material.add_node";
    /// `{ "path", "key", "x"?, "y"? }`: like holding a placement key (S, V, M,
    /// A, 1–4, T, L, P…, see `material.node_types`) and clicking the graph at
    /// `x, y` (graph units): its node, selected → `{ node, kind }`.
    pub const MATERIAL_PLACE: &str = "material.place";
    /// `{ "path", "nodes": [id] }`: deletes nodes and comments.
    pub const MATERIAL_REMOVE: &str = "material.remove";
    /// `{ "path", "from": [node, "pin"], "to": [node, "pin"] }`: connects
    /// an output to an input; error if the types do not fit or a cycle would appear.
    pub const MATERIAL_CONNECT: &str = "material.connect";
    /// `{ "path", "node", "pin", "output"?: bool }`: removes the links of the pin.
    pub const MATERIAL_DISCONNECT: &str = "material.disconnect";
    /// `{ "path", "node", "prop" | "input" | "pos", "value" }`:
    /// a property, the value of an unconnected input or the position. The
    /// `stops` of a Smooth Ramp are `[{ "position": 0..1, "color": [r, g, b, a] }]`.
    pub const MATERIAL_SET: &str = "material.set";
    /// `{ "path", "node", "prop" | "input" }`: Reset to Default of a property
    /// (the node library's default) or of an unconnected input.
    pub const MATERIAL_RESET: &str = "material.reset";
    /// `{ "path", "node", "to": "parameter" | "constant" }`: Convert to
    /// Parameter (a constant, or the texture of a Texture Sample) / Convert to
    /// Constant. Answers `{ node }`: the parameter node.
    pub const MATERIAL_CONVERT: &str = "material.convert";
    /// `{ "path", "node", "pin", "x"?, "y"? }`: Promote to Parameter on an
    /// unconnected input: a parameter node with the pin's value, wired to it →
    /// `{ node }`. With `x, y` it is a wire pulled from the pin and dropped
    /// there: the parameter's output lands on that point.
    pub const MATERIAL_PROMOTE: &str = "material.promote";
    /// `{ "path", "asset": <content path>, "x"?, "y"? }`: like dropping an
    /// asset of the Content Browser on the graph at `x, y` (graph units): a
    /// texture becomes a Texture Sample, a material function a call → `{ node }`.
    pub const MATERIAL_DROP_ASSET: &str = "material.drop_asset";
    /// `{ "path", "blend"?, "shading"?, "two_sided"?, "weather"?, "mask_threshold"?,
    /// "max_wpo_displacement"?, "displacement_magnitude"?, "displacement_center"?,
    /// "tessellation_edge"?, "displacement_distance"? }`: the settings of the Material Output.
    pub const MATERIAL_SETTINGS: &str = "material.settings";
    /// `{ "path", "mesh"?, "unlit"?, "yaw"?, "pitch"?, "distance"?, "reset"?, "node_previews"? }`:
    /// the preview view (material or instance) and the previews in the nodes;
    /// it also reports how long the image took to follow the last gesture.
    pub const MATERIAL_PREVIEW: &str = "material.preview";
    /// `{ "path" }`: undoes / redoes the last change of the document.
    pub const MATERIAL_UNDO: &str = "material.undo";
    pub const MATERIAL_REDO: &str = "material.redo";
    /// `{ "path" }`: saves the document (the game reloads the material) /
    /// goes back to the saved file.
    pub const MATERIAL_SAVE: &str = "material.save";
    pub const MATERIAL_REVERT: &str = "material.revert";
    /// `{ "path" }`: an open instance (parent, chain, parameters with value and override).
    pub const MATERIAL_INSTANCE_STATE: &str = "material.instance_state";
    /// `{ "path", "parent"?, "name"?, "value"?: <json> | null }`: changes the
    /// parent or the override of a parameter (`null` removes it).
    pub const MATERIAL_INSTANCE_SET: &str = "material.instance_set";
    /// `{ "entity", "material": <.oxmat | .oxmatinst | "">, "slot"? }`:
    /// assigns the material to a mesh of the scene (empty: removes it), with
    /// undo. With `slot`, the entity is a model placed in the level and the
    /// material goes to that slot (see `material.slots`), saved on the model.
    pub const MATERIAL_ASSIGN: &str = "material.assign";
    /// `{ "entity" }`: the material slots of a model placed in the level, one
    /// per material of its glTF: `{ "slots": [{ "name", "material", "meshes",
    /// "imported" }] }`. `material` is empty while the slot shows the material
    /// imported with the model; `imported` describes that one (`base_color`
    /// sRGB, `textured`).
    pub const MATERIAL_SLOTS: &str = "material.slots";
    /// Edit Pivot on a model placed in the level. `{ "entity" }` starts it: a
    /// marker (answered as `marker`) appears on the pivot, to move with
    /// `game.brp` or the gizmo. `{ "apply": true }` writes where the marker is
    /// as the model's pivot (`pivot_offset` in its import settings; the
    /// instances in the level stay where they are), `{ "cancel": true }`
    /// removes the marker. `{}` answers the edit in progress. While it is in
    /// progress the marker jumps with `{ "preset": "center" | "bottom_center"
    /// | "top" | "front_left_bottom" | … }` (a place of the model's box: the
    /// words center, bottom, top, back, front, left, right; axes not named
    /// stay at the centre), `{ "axis": "x" | "y" | "z", "side": "min" |
    /// "center" | "max" }` (that axis only) or `{ "snap_vertex": [x, y],
    /// "axes"?: "xyz" }` (the mesh vertex nearest to that point of the
    /// viewport, physical pixels, only on the world axes named).
    pub const MODEL_EDIT_PIVOT: &str = "model.edit_pivot";
    /// No parameters: the editor commands with the shortcuts in force.
    pub const COMMANDS: &str = "command.list";
    /// `{ "command": id }`: runs a command as from the menu or the palette. One of an add-on
    /// takes its arguments too (`args` in `command.list`), here or in `args`, and answers with
    /// its result; if the work goes on, with `{ "task": n }`, or at the end with `wait`.
    pub const COMMAND_RUN: &str = "command.run";

    /// The editor add-ons of this computer (`docs/addons.md`): which are on, which run; `update`
    /// is the newer version that is there for one, if the editor has looked.
    pub const ADDON_LIST: &str = "addon.list";
    /// Opens Edit > Add-ons; with `file` (a zip) or `address`, on what is to be installed: only
    /// the user can accept it.
    pub const ADDON_OPEN: &str = "addon.open";
    /// Turns an add-on on or off.
    pub const ADDON_ENABLE: &str = "addon.enable";
    /// Starts the program of an add-on again (or for the first time).
    pub const ADDON_RESTART: &str = "addon.restart";
    /// Stops the program of an add-on, which stays on.
    pub const ADDON_STOP: &str = "addon.stop";
    /// The last lines that an add-on wrote.
    pub const ADDON_LOG: &str = "addon.log";
    /// The settings of an add-on; with `setting` and `value`, changes one (`null`: the default).
    pub const ADDON_SETTINGS: &str = "addon.settings";
    /// What a panel of an add-on shows, as data; without `panel`, the panels that are open.
    pub const ADDON_VIEW: &str = "addon.view";
    /// Does in a panel of an add-on what the user would do: `click`, `change`, `select`…
    pub const ADDON_EVENT: &str = "addon.event";
    /// The large files of an add-on; with `download`, `start` or `pause`. Its licences, if they
    /// were not accepted yet, are shown to the user, who is the only one who can.
    pub const ADDON_DOWNLOADS: &str = "addon.downloads";
    /// The work that add-ons are doing, and what just ended.
    pub const TASK_LIST: &str = "task.list";
    /// The task once it is over.
    pub const TASK_WAIT: &str = "task.wait";
    pub const TASK_CANCEL: &str = "task.cancel";
    /// `{ "open"?: bool }`: opens or closes the command palette.
    pub const COMMAND_PALETTE: &str = "command.palette";
    /// `{ "command": id, "keystroke": "ctrl-shift-d" | "" | null }`: null
    /// goes back to the default, "" removes the shortcut.
    pub const KEYBINDING_SET: &str = "keybinding.set";

    /// The open project: name, folder, game crate, import in progress,
    /// number of assets, last import.
    pub const PROJECT_STATUS: &str = "project.status";
    /// The recent projects of the Project Browser.
    pub const PROJECT_RECENT: &str = "project.recent";
    /// `{ "path": folder or .oxideprj file, "game"?: exe, "force"? }`: opens the project
    /// (closes the Project Browser, builds and launches the game). With unsaved
    /// changes `force` is needed.
    pub const PROJECT_OPEN: &str = "project.open";
    /// Moves the open project to the engine of this editor (if it used
    /// another version) and rebuilds it.
    pub const PROJECT_UPDATE: &str = "project.update";
    /// `{ "path"?: <.scn.ron in the Content> | null }`: the level the game starts
    /// with outside the editor (`[game] start_level`); without `path` it reads it.
    pub const PROJECT_START_LEVEL: &str = "project.start_level";
    /// `{}`: the `README.md` of the open project: `{ "path", "text",
    /// "show_on_open": bool, "open": bool }`; `path` and `text` are null
    /// when it has none.
    pub const PROJECT_README: &str = "project.readme";
    /// `{ "open"?: bool }`: opens the Project README window, whatever the
    /// setting of the project (`false` closes it).
    pub const PROJECT_README_OPEN: &str = "project.readme.open";
    /// `{}`: what changed in each release, the newest first: `{ "releases":
    /// [{ "date", "title", "summary", "highlight": [{ "title", "text",
    /// "media", "docs" }], "also", "fixed" }], "unseen": how many the user
    /// was not shown yet, "open": bool }`. It needs no project.
    pub const CHANGELOG: &str = "changelog";
    /// `{ "open"?: bool }`: opens the Changelog window (`false` closes it).
    pub const CHANGELOG_OPEN: &str = "changelog.open";
    /// `{}`: the settings in the project file, as in the Project Settings
    /// window: `[{ "key": "<table>.<name>", "section", "title", "description",
    /// "kind": "text" | "toggle" | "choice" | "icon" | "level", "value" (null:
    /// the default), "default", "choices"? }]`.
    pub const PROJECT_SETTINGS: &str = "project.settings";
    /// `{ "key", "value" }`: changes a setting of `project.settings` and saves
    /// the project file (null puts the default back). `package.icon` takes a
    /// PNG, ICO or JPEG; one from outside the project is copied into it.
    /// Answers with the setting.
    pub const PROJECT_SET: &str = "project.set";
    /// `{ "open"?: bool, "section"?: "game" | "project" | "packaging" |
    /// "import" }`: opens the Project Settings window (`false` closes it).
    pub const PROJECT_SETTINGS_OPEN: &str = "project.settings.open";
    /// `{ "name", "location"?, "template"?: id, "force"? }`: creates a project
    /// from a template (like `oxide new`; the default template without
    /// `template`) in `location/name` and opens it.
    pub const PROJECT_NEW: &str = "project.new";
    /// `{}`: the project templates, in the Project Browser's order: `{
    /// "templates": [{ "id", "name", "description", "default", "preview",
    /// "start_level", "dir" }], "default": id }`.
    pub const PROJECT_TEMPLATES: &str = "project.templates";
    /// `{ "template"?: id, "name"?, "location"? }`: opens the Project Browser;
    /// the optional fields fill in its New Project form (the template card
    /// selected, the name and the folder) as if typed. Answers with the form.
    pub const PROJECT_BROWSER: &str = "project.browser";

    /// `{}`: the Blender installations of this computer and whether this
    /// engine copy has the OxideEngine Link add-on: `{ "installations": [{
    /// "exe", "version", "label", "method": "extension" | "addon" }],
    /// "addon_available": bool, "addon_version": "1.0.0" | null }` (the add-on's
    /// own version, from its `blender_manifest.toml`).
    pub const BLENDER_STATUS: &str = "blender.status";
    /// `{ "blender"?: <blender.exe> }`: installs and enables the add-on in that
    /// Blender (the newest one without `blender`). Runs in the background:
    /// answers `{ "started": true, "blender" }` at once, the result is a notice.
    pub const BLENDER_INSTALL: &str = "blender.install";

    /// `{ "folder"?: "", "recursive"?: bool, "kind"?: "gltf" | "texture" |
    ///   "hdr" | "buffer" }`: folders and assets of `Content`.
    pub const CONTENT_LIST: &str = "content.list";
    /// `{ "text", "kind"? }`: searches the assets (path, case-insensitive).
    pub const CONTENT_SEARCH: &str = "content.search";
    /// `{ "text", "kinds"?: [kind], "limit"?: n (200), "show"?: bool }`:
    /// project-wide search through the index (Find in Project): asset names,
    /// folders and the text of levels, materials, scripts, UI and string
    /// tables. Every word must match as a word prefix. Answers
    /// `{ "hits": [{ "path", "kind", "snippet", "highlights" }] }`, best
    /// first; `snippet` is the matching text (empty when only the name or the
    /// folder matched) and `highlights` the `[start, end]` byte ranges of the
    /// matching words in it. `show` also opens the Find in
    /// Project panel with this search.
    pub const CONTENT_FIND: &str = "content.find";
    /// `{ "path" }`: an asset with settings, processed files, dependencies.
    pub const CONTENT_INFO: &str = "content.info";
    /// `{ "folder"?, "search"?, "kind"?: type | null, "kinds"?: [type],
    /// "select"?: path | [path] | null }`: changes what the Content Browser
    /// (and Import Settings) shows. `select` takes assets and folders; with a
    /// list the last one is the one Details shows. Answers with `selection`.
    pub const CONTENT_BROWSE: &str = "content.browse";
    /// `{ "thumbnail_size"?: n }`: how big the Content Browser draws its
    /// thumbnails, in pixels; 0 is the list view. Other sizes snap to the
    /// nearest of `sizes`. Answers `{ "thumbnail_size", "view": "list" |
    /// "tiles", "sizes": [n] }`.
    pub const CONTENT_VIEW: &str = "content.view";
    /// Parameters: `path`. Like "Show in Content Browser": opens the panel
    /// in the folder of the asset and selects it.
    pub const CONTENT_REVEAL: &str = "content.reveal";
    /// `{ "kind", "name", "folder"?, "parent"? }`: creates an asset and opens it.
    /// `parent`: the material of an instance, the character of an animation.
    /// `kind: "patch"` makes a Live Patch (a `.ox` script with a `patch`).
    pub const CONTENT_CREATE: &str = "content.create";
    /// `{ "path" }`: a copy next to the original.
    pub const CONTENT_DUPLICATE: &str = "content.duplicate";
    /// `{ "path", "name" }`: an asset (name without extension) or a folder;
    /// updates whoever uses what moved.
    pub const CONTENT_RENAME: &str = "content.rename";
    /// `{ "path" } | { "paths": [..] }`: assets and folders (with everything
    /// inside) to the Recycle Bin, without asking. Answers with whoever used them.
    pub const CONTENT_DELETE: &str = "content.delete";
    /// `{ "name", "folder"?: parent }`: a new, empty folder. Answers `{ "path" }`.
    pub const CONTENT_CREATE_FOLDER: &str = "content.create_folder";
    /// `{ "paths": [asset or folder], "folder": destination }`: moves them,
    /// keeping their GUIDs and settings and updating whoever names them.
    /// Answers `{ "paths" }`, the new paths.
    pub const CONTENT_MOVE: &str = "content.move";
    /// `{}`: scan and import of the whole project (with the cache).
    /// `{ "files": [<file or folder> | { "path", <setting>… }], "folder"? }`:
    /// copies files from outside into `Content/<folder>` (the open folder by
    /// default) and imports them with their settings, as the Import dialog
    /// does. The settings: `"split"` (one model per object), `"pivot"`,
    /// `"virtual_geometry"`, `"alpha_blend_as_mask"`, `"ignore_vertex_colors"`
    /// and the options of a model (below) for models; `"role"`, `"max_size"`,
    /// `"virtual_texture"` for textures.
    ///
    /// The options of a model, also in `content.settings`; `null` puts one
    /// back to its default. `"scale"` (1) multiplies its size; `"axes"`
    /// (`"y_up"`, `"z_up"`) says which axis of the file is up, for files that
    /// declare a wrong one; `"turn"` (0, 90, 180, 270) turns it around the
    /// vertical, clockwise from above; `"animations"` and `"materials"`
    /// (true) leave them out when false; `"normals"` and `"tangents"`
    /// (`"file"`, `"compute"`) say whether to make them again, keeping hard
    /// the edges sharper than `"smoothing_angle"` (60); `"collision"` is how
    /// the model collides (see `mesh.collision.set`) with at most
    /// `"max_hulls"` (16) convex pieces.
    /// Given at the top
    /// level they apply to every file they fit; inside a file's object, to
    /// that file. Answers `{ "assets", "missing_textures": [{ "file",
    /// "textures" }] }`: the textures an FBX names that were neither inside
    /// it nor next to it. With `"dialog": true` it opens the Import dialog
    /// instead, as a drop from Explorer does, and answers `{ "dialog" }`.
    pub const CONTENT_IMPORT: &str = "content.import";
    /// `{ "action"?: "import" | "advanced" | "cancel", <setting>… }`: the
    /// open Import dialog. The settings (the keys of `content.import`)
    /// change every file they fit; `advanced` turns the dialog for several
    /// files into the table. Answers `{ "mode": "single" | "bulk" | "table",
    /// "folder", "files": [{ "source", "kind", "split", "gltf", "texture" }] }`,
    /// or `null` once it is closed.
    pub const CONTENT_IMPORT_DIALOG: &str = "content.import_dialog";
    /// `{ "path" | "paths": [..] }`: redoes the processed files even if the cache is valid.
    pub const CONTENT_REIMPORT: &str = "content.reimport";
    /// `{ "path", "role"?: "auto" | "color" | "color_alpha" | "normal" |
    ///   "linear", "max_size"?: n | null, "virtual_texture"?: bool | null,
    ///   "merge_point_lights"?: bool | null,
    ///   "max_point_lights"?: n | null, "pivot"?: "file" | "center" |
    ///   "bottom_center" | null, "pivot_offset"?: [x, y, z] | null,
    ///   "virtual_geometry"?: bool | null, "alpha_blend_as_mask"?: bool | null,
    ///   "ignore_vertex_colors"?: bool | null, "facet_tessellation"?: metres | null,
    ///   "facet_fallback_triangles"?: triangles | null }`:
    /// import settings of the asset (in the asset registry, `Content/.oxassets`),
    /// then reimport. The pivot settings move the origin of a model;
    /// `virtual_geometry` draws it with Facet, the next two are for foliage
    /// from Fab, `facet_tessellation` subdivides its clusters until no edge
    /// is longer than that for the Displacement of graph materials, and
    /// `facet_fallback_triangles` sets the triangle budget of the fallback mesh
    /// used by ray tracing, distance fields and GI cards (null = automatic 1/16).
    /// It also takes the options of a model that `content.import` describes
    /// (`scale`, `axes`, `turn`, `animations`, `materials`, `normals`,
    /// `smoothing_angle`, `tangents`, `collision`, `max_hulls`).
    pub const CONTENT_SETTINGS: &str = "content.settings";
    /// `{ "path": <model> }`: what a model collides with. Answers `{ "collision":
    /// <mode>, "max_hulls", "shapes": [{ "name", "shape": "box" | "sphere" |
    /// "capsule" | "hull" | "mesh", "position", "rotation" (quaternion),
    /// "added", … }], "added", "removed", "importing", "shown" }`: `shapes` is
    /// what the last import made, `importing` says that another one is running.
    pub const MESH_COLLISION_GET: &str = "mesh.collision.get";
    /// `{ "path", "collision"?: <mode> | null, "max_hulls"?: 1..128 | null }`:
    /// how the collision of a model is made, then reimport. `auto`: the shapes
    /// of the file (`UCX_`, `UBX_`, `USP_`, `UCP_`), else what suits the model;
    /// `file`: only those of the file; `box`, `sphere`, `capsule`, `hull`: one
    /// around the model; `hulls`: up to `max_hulls` convex pieces; `mesh`: its
    /// triangles, for what stays still; `none`. Answers like `mesh.collision.get`.
    pub const MESH_COLLISION_SET: &str = "mesh.collision.set";
    /// `{ "path", "shape": "box" | "sphere" | "capsule", "name"?, "position"?:
    /// [x, y, z], "rotation"?: [roll, pitch, yaw] in degrees, "size"?: [x, y, z] }`:
    /// one more shape, in metres in the axes of the model; what is left out
    /// fits the model. Answers like `mesh.collision.get`, with its `name`.
    pub const MESH_COLLISION_ADD: &str = "mesh.collision.add";
    /// `{ "path", "name" | "names": [..] }`: takes shapes away, also after the
    /// next reimports.
    pub const MESH_COLLISION_REMOVE: &str = "mesh.collision.remove";
    /// `{ "path", "collision"?, "max_hulls"? }`: makes the shapes again from
    /// the model: the removed ones come back, the added ones stay.
    pub const MESH_COLLISION_REGENERATE: &str = "mesh.collision.regenerate";
    /// `{ "path"?: <model to open>, "show"?: bool }`: draws the collision over
    /// the models in their view. In the level: `viewport.show` of the colliders.
    pub const MESH_COLLISION_VIEW: &str = "mesh.collision.view";
    /// `{ "path" }`: a GLB with several objects becomes one GLB per object, in
    /// a folder named after it next to it; the file itself stays. Answers
    /// `{ "folder", "paths" }`.
    pub const CONTENT_SPLIT: &str = "content.split";
    /// `{ "path" }`: the thumbnail (PNG) if it is ready.
    pub const CONTENT_THUMBNAIL: &str = "content.thumbnail";
    /// `{ "path", "x"?, "y"? (0..1 in the viewport), "position"?: [x, y, z] }`:
    /// puts the asset (or an actor made in code, by name) in the scene as if dragged into the viewport, with undo.
    pub const CONTENT_SPAWN: &str = "content.spawn";

    /// `{ "path": <.oxui> }`: opens the UI Editor on the document (like the double
    /// click in the Content Browser). Answers with the tree.
    pub const UI_OPEN: &str = "ui.open";
    /// `{ "path": <.oxui> }`: creates a new document (a minimal screen)
    /// in the Content; open it with `ui.open` once the import has seen it.
    pub const UI_NEW: &str = "ui.new";
    /// `{ "path" }`: widgets (address, depth, id, type, classes),
    /// selection, errors, preview options, whether undo is possible.
    pub const UI_TREE: &str = "ui.tree";
    /// `{ "path", "widget": "0/1" | "id": string }`.
    pub const UI_SELECT: &str = "ui.select";
    /// `{ "path", "kind": "button" | "text" | ..., "parent"?: "0/1", "index"?: n, "id"?: string }`:
    /// adds a widget (without `parent`: like the Add button, inside or after the selection).
    pub const UI_ADD: &str = "ui.add";
    /// `{ "path", "widget" }`.
    pub const UI_REMOVE: &str = "ui.remove";
    /// `{ "path", "widget", "delta": ±n }` or `{ "path", "widget", "parent", "index" }`.
    pub const UI_MOVE: &str = "ui.move";
    /// `{ "path", "widget", "field", "value" }`: writes a field (JSON; `null` removes
    /// it). Fields: `id`, `kind` (type name), `kind.<parameter>`,
    /// `class`, `focus`, `style.<field>`, `bind`, `on_click`, `on_change`;
    /// of the document (without `widget`): `theme`, `styles`, `on_open`, `on_back`.
    pub const UI_SET: &str = "ui.set";
    /// `{ "path", "widget", "field" }`.
    pub const UI_GET: &str = "ui.get";
    /// `{ "path" }`.
    pub const UI_UNDO: &str = "ui.undo";
    /// `{ "path" }`.
    pub const UI_REDO: &str = "ui.redo";
    /// `{ "path" }`: writes the unsaved changes to the Content.
    pub const UI_SAVE: &str = "ui.save";
    /// `{ "path" }`: throws away the changes and rereads the file.
    pub const UI_REVERT: &str = "ui.revert";
    /// `{ "path", "language"?: code | null, "resolution"?: [w, h] | null, "select_mode"?: bool }`:
    /// options of the preview in the game.
    pub const UI_PREVIEW: &str = "ui.preview";

    /// The terrains of the level, with layers, vegetation and active tool.
    pub const TERRAIN_LIST: &str = "terrain.list";
    /// A new terrain in the level; `size` in metres per side.
    pub const TERRAIN_CREATE: &str = "terrain.create";
    /// Dimensions and heights: the fields of `TerrainDef`.
    pub const TERRAIN_SET: &str = "terrain.set";
    /// Changes, adds or removes a layer: the fields of `TerrainLayer`.
    pub const TERRAIN_LAYER: &str = "terrain.layer";
    /// Heights from an image (16-bit PNG, R16, RAW).
    pub const TERRAIN_IMPORT: &str = "terrain.import_heightmap";
    /// The mouse tool in the viewport; `null` leaves it.
    pub const TERRAIN_TOOL: &str = "terrain.tool";
    /// A brush stroke that passes through the points (x, z of the world).
    pub const TERRAIN_STROKE: &str = "terrain.stroke";
    /// Height, normal and layer at a point.
    pub const TERRAIN_SAMPLE: &str = "terrain.sample";
    /// Heights, slopes and layers of an area.
    pub const TERRAIN_AREA: &str = "terrain.area";
    /// Points distributed over an area, with filters.
    pub const TERRAIN_SCATTER: &str = "terrain.scatter";
    /// Changes, adds or removes a plant type: the fields of `FoliageType`.
    pub const FOLIAGE_SET: &str = "foliage.set";
    /// Paints or erases plants along the points.
    pub const FOLIAGE_PAINT: &str = "foliage.paint";

    /// The vertex colour brush, and the selected objects with their painted vertices.
    pub const PAINT_STATE: &str = "paint.state";
    /// Chooses the brush used with the mouse in the viewport, and what the selection shows.
    pub const PAINT_TOOL: &str = "paint.tool";
    /// Paints the vertices of an object along points of the level.
    pub const PAINT_STROKE: &str = "paint.stroke";
    /// One colour on every vertex.
    pub const PAINT_FILL: &str = "paint.fill";
    /// The vertex colours of an object on others with the same model.
    pub const PAINT_COPY: &str = "paint.copy";
    /// Takes the paint off: back to the colours of the model.
    pub const PAINT_CLEAR: &str = "paint.clear";

    /// All the methods, in the order in which `editor.help` lists them.
    pub const ALL: &[(&str, &str)] = &[
        (HELP, "{}"),
        (STATUS, "{}"),
        (WINDOWS, "{}"),
        (MOUSE, r#"{ "at": [x, y] (pixels of editor.screenshot), "to"?: [x, y] (drags there), "button"?: "Left" | "Right" | "Middle", "clicks"?: n, "press"?: "tap" | "down" | "up" | "none", "scroll"?: [x, y], "held"?: ["ctrl" | "shift" | "alt"], "window"? }"#),
        (KEY, r#"{ "key"?: "ctrl-z" | "delete" | "f" | .., "text"?: string, "window"? }"#),
        (SCREENSHOT, r#"{ "path"?: string, "window"?: "main" | <id> | <panel> | "project_browser" | "import_dialog" | "new_scene" | "preferences" | "project_settings" | "readme" | "changelog" | "splash" | "addons" | "addon_dialog" }"#),
        (QUIT, "{}"),
        (UPDATE_STATUS, "{}"),
        (UPDATE_CHECK, "{}"),
        (UPDATE_INSTALL, "{}"),
        (LIVE_STATE, "{}"),
        (TRACK_ANALYSIS, r#"{ "path": <track>, "waveform"?: columns }"#),
        (TRACK_ANALYZE, r#"{ "path": <track> }"#),
        (TRACK_EDIT, r#"{ "path": <track>, "bpm"?, "first_beat"?: s, "downbeat"?: beat, "move_bar"?, "to_bar"?, "bar"?, "kind"?: "Intro" | "Build" | "Drop" | "Break" | "Outro", "remove_bar"?, "reset"?: bool }"#),
        (WAVE_LIST, "{}"),
        (WAVE_SHOW, r#"{ "path": <clip>, "waveform"?: columns, "view"?: [start, end], "selection"?: [start, end] | null, "units"?: "seconds" | "frames" }"#),
        (WAVE_EDIT, r#"{ "path": <clip>, "trim_start"?: s, "trim_end"?: s | null, "fade_in"? / "fade_out"?: { "seconds"?, "curve"?: "linear" | "exponential" | "logarithmic" | "sigmoid" }, "normalize"?: { "mode"?: "peak" | "rms" | "lufs", "target"?: dB, "max_gain"?: dB } | null, "add_marker"?: s, "add_loop"?: [start, end], "name"?: of the new one, "remove_marker"? / "remove_loop"?: name, "play_loop"?: name | null, "markers"?: [{ "name", "at" }], "loops"?: [{ "name", "start", "end" }], "undo"? / "redo"? / "reset"?: true, "save"?: bool }"#),
        (WAVE_PLAY, r#"{ "path": <clip>, "from"?: s, "loop"?: bool, "stop"?: bool }"#),
        (WAVE_EXPORT, r#"{ "path": <clip>, "to"?: Content path or full path, "channels"?: 1 | 2, "format"?: "pcm16" | "pcm24" | "float32", "metadata"?: bool }"#),
        (WAVE_REIMPORT, r#"{ "path": <clip>, "from"?: file }"#),
        (LIVE_ANALYSIS, "{}"),
        (LIVE_CLOCK, r#"{ "bpm"?, "beats_per_bar"?, "playing"?: bool, "beats"?, "source"?: "internal" | "music" | "analysis" | "midi_clock", "follow_analysis"?: bool, "tempo_bus"?: bus | "" }"#),
        (LIVE_CLOCK_TAP, "{}"),
        (LIVE_LINE_IN, r#"{ "refresh"?: bool }"#),
        (LIVE_LINE_IN_SET, r#"{ "enabled"?: bool, "device"?: name | "", "gain_db"?: -20..40, "monitor"?: bool, "save"?: bool }"#),
        (LIVE_CONTROLLERS, "{}"),
        (LIVE_MIDI_CONNECT, r#"{ "ports"?: [<name or part of it>], "all"?: bool }"#),
        (LIVE_OSC_LISTEN, r#"{ "port": n }"#),
        (LIVE_LEARN, r#"{ "name": string } | { "cancel": true }"#),
        (LIVE_MAPPING, r#"{ "name", "source"?: "cc 1/21" | "note 1/60" | "bend 1" | "/osc/address", "rename"?, "remove"?: true }"#),
        (LIVE_PATCHES, "{}"),
        (LIVE_PATCH_SET, r#"{ "patch": string, "enabled": bool }"#),
        (LIVE_ENTITY, r#"{ "entity"?: id }"#),
        (LIVE_LEVEL_PATCHES, r#"{ "patches"?: [name] }"#),
        (LIVE_PATCH_VALUES, r#"{ "patch": string }"#),
        (LIVE_GRAPH, r#"{ "path": <.ox>, "patch"? }"#),
        (LIVE_GRAPH_ADD, r#"{ "path", "patch"?, "op", "x"?, "y"?, "name"?, "into"?: [node, pin], "from"?: node }"#),
        (LIVE_GRAPH_CONNECT, r#"{ "path", "patch"?, "from": node, "to": node, "pin" }"#),
        (LIVE_GRAPH_DISCONNECT, r#"{ "path", "patch"?, "node", "pin" }"#),
        (LIVE_GRAPH_SET_VALUE, r#"{ "path", "patch"?, "node", "pin", "value": text }"#),
        (LIVE_GRAPH_MOVE, r#"{ "path", "patch"?, "node", "x", "y" }"#),
        (LIVE_GRAPH_REMOVE, r#"{ "path", "patch"?, "node" }"#),
        (LIVE_GRAPH_RENAME, r#"{ "path", "patch"?, "node", "name" }"#),
        (LIVE_GRAPH_UNDO, r#"{ "path" }"#),
        (LIVE_GRAPH_REDO, r#"{ "path" }"#),
        (LIVE_GRAPH_VIEW, r#"{ "path", "view"?: "graph" | "text" }"#),
        (LIVE_STAGE, "{}"),
        (LIVE_DMX, r#"{ "universe"?: n }"#),
        (LIVE_DMX_CONFIG, r#"{ "artnet_port"?: n, "sacn_port"?: n, "lan"?: bool, "output"?: "off" | "art_net" | "sacn", "output_address"?: ip }"#),
        (LIVE_DMX_INJECT, r#"{ "universe": n, "start"?: 1, "values": [0..255] }"#),
        (LIVE_PROFILES, "{}"),
        (LIVE_LASER_ARM, r#"{ "armed": bool }"#),
        (LIVE_LASER_STOP, "{}"),
        (LIVE_LASER_FRAME, r#"{ "laser": name, "points": [{ "x": -1..1, "y": -1..1, "r"?, "g"?, "b"? }] }"#),
        (LIVE_OUTPUTS, "{}"),
        (LIVE_OUTPUTS_ADD, r#"{ "name"?, "copy_of"? }"#),
        (LIVE_OUTPUTS_REMOVE, r#"{ "output" }"#),
        (LIVE_OUTPUTS_SET, r#"{ "output", "changes"?: { "name"?, "enabled"?, "window"?: "off" | { "fullscreen": { "monitor": { "index", "name"? } } } | { "window": { "monitor", "x", "y", "width", "height" } }, "source"?: "main_camera" | "test_pattern" | { "camera": { "name" } } | { "spout": { "sender" } }, "canvas"?: [w, h], "region"?: [x, y, w, h], "warp"?, "blend"?: { "left", "right", "top", "bottom", "gamma", "curve" }, "brightness"?, "spout"?: name } }"#),
        (LIVE_OUTPUTS_OPEN, r#"{ "open": bool }"#),
        (LIVE_OUTPUTS_CALIBRATE, r#"{ "output"?: name | null }"#),
        (LIVE_OUTPUTS_WARP, r#"{ "output", "corner"?: 0..3, "point"?: [col, row], "x"?, "y"?, "relative"?: bool, "grid"?: [cols, rows], "reset"?: "corners" | "grid" | "all" }"#),
        (LIVE_OUTPUTS_UNDO, r#"{ "redo"?: bool }"#),
        (LIVE_OUTPUTS_RECORD, r#"{ "output", "record": bool, "path"?: <.mp4> }"#),
        (LIVE_OUTPUTS_SCREENSHOT, r#"{ "output", "path": <.png> }"#),
        (LIVE_SPOUT_SENDERS, "{}"),
        (SHOW_START, "{}"),
        (SHOW_STOP, "{}"),
        (SHOW_LAUNCH, "{}"),
        (SHOW_STATUS, "{}"),
        (SHOW_CLOSE, "{}"),
        (SHOW_BRP, r#"{ "method", "params"? }"#),
        (MUSIC_STATE, "{}"),
        (MUSIC_PLAY, r#"{ "path": <content path>, "fade"?: seconds, "at"?: "now" | "next_beat" | "next_bar" | "end", "bpm"?, "looping"?: bool, "volume_db"? }"#),
        (MUSIC_CROSSFADE, r#"{ "path": <content path>, "seconds"?: 2, "bpm"? }"#),
        (MUSIC_QUEUE, r#"{ "path": <content path>, "at"?: "next_bar" | "next_beat" | "end", "bpm"? }"#),
        (MUSIC_STOP, r#"{ "fade"?: seconds }"#),
        (LEVEL_OPEN, r#"{ "path": <.scn.ron content path>, "at"?: "now" | "next_beat" | "next_bar" }"#),
        (LEVEL_CURRENT, "{}"),
        (PANEL_SHOW, r#"{ "panel": "viewport" | "outliner" | "details" | "output_log" | "content_browser" | "import_settings" | "render_settings" | "lights" | "audio_mixer" | "particles" | "profiler" | "animation" | "landscape" | "console_variables" | "reference_viewer" | "live" | "outputs" | "find_in_project" | "track_timeline" | "level_settings" | "water" | "vertex_paint" | "players" | "ai_debugger" | "large_world" }"#),
        (PANEL_FLOAT, r#"{ "panel", "x"?: px, "y"?: px }"#),
        (PANEL_DOCK, r#"{ "panel", "window"?: "main" | <id>, "next_to"?: <panel>, "zone"?: "center" | "left" | "right" | "top" | "bottom" }"#),
        (PANEL_CLOSE, r#"{ "panel": <panel> }"#),
        (LAYOUT_RESET, "{}"),
        (DRAWER_OUTPUT_LOG_TOGGLE, "{}"),
        (DRAWER_OUTPUT_LOG_SET_HEIGHT, r#"{ "fraction": number }"#),
        (DRAWER_OUTPUT_LOG_DOCK, "{}"),
        (WINDOW_DROP, r#"{ "window": <id> | <panel>, "x"?: px, "y"?: px }"#),
        (WINDOW_FULLSCREEN, r#"{ "on"?: bool }"#),
        (ENTITIES, "{}"),
        (SELECT, r#"{ "entity": <id> | null } | { "name": string }"#),
        (COMPONENTS, r#"{ "entity": <id> }"#),
        (SET_FIELD, r#"{ "entity": <id>, "component": <type path>, "path": ".translation.x", "value": <json> }"#),
        (RESET_FIELD, r#"{ "entity": <id>, "component": <type path>, "path": ".scale" }"#),
        (UNDO, "{}"),
        (REDO, "{}"),
        (SIMULATION, r#"{ "paused": bool }"#),
        (GIZMO, r#"{ "mode": "translate" | "rotate" | "scale" }"#),
        (GIZMO_SPACE, r#"{ "space": "world" | "local" }"#),
        (VIEWPORT_MENU, r#"{ "viewport"?: [x, y] (0 to 1), "entity"?: <id> }"#),
        (RESTART_GAME, "{}"),
        (BRP, r#"{ "method": string, "params"?: <json>, "player"?: n }"#),
        (SCENE_SAVE, r#"{ "path": string }"#),
        (SCENE_LOAD, r#"{ "path": string }"#),
        (SCENE_NEW, r#"{ "preset"?: "empty" | "empty_large_world" | <id from scene.presets>, "force"?: bool }"#),
        (SCENE_PRESETS, "{}"),
        (LOG, r#"{ "since"?: <index>, "limit"?: n, "min_level"?: "trace" | "debug" | "info" | "warn" | "error", "log"?: "editor" | "package" }"#),
        (LOG_CLEAR, "{}"),
        (LOG_FILES, "{}"),
        (TOAST_LIST, "{}"),
        (TOAST_SHOW, r#"{ "kind"?: "info" | "success" | "warning" | "error", "title"?: string, "text"?: string, "progress"?: 0..1 | null, "id"?: <toast> }"#),
        (TOAST_DISMISS, r#"{ "id": <toast> }"#),
        (TOAST_ACTION, r#"{ "id": <toast>, "index"?: 0 | 1 }"#),
        (PLAY_START, r#"{ "players"?: n, "at"?: [x, y] (metres) }"#),
        (PLAY_PLAYERS, r#"{ "players"?: 1..8, "network"?: "perfect" | "near" | "far" | "bad" | { "delay_ms"?, "jitter_ms"?, "lost_percent"? } }"#),
        (NET_STATUS, r#"{ "player"?: n }"#),
        (PLAY_SIMULATE, "{}"),
        (PLAY_STOP, "{}"),
        (PLAY_EJECT, "{}"),
        (PLAY_POSSESS, "{}"),
        (PLAY_KEY, r#"{ "key": "KeyW" | "Space" | "ArrowUp" | ..., "press"?: "tap" | "down" | "up", "seconds"?: n }"#),
        (PLAY_MOUSE, r#"{ "at"?: [x, y] (pixels of editor.screenshot), "by"?: [x, y], "button"?: "Left" | "Right" | "Middle", "press"?: "tap" | "down" | "up", "scroll"?: [x, y], "seconds"?: n }"#),
        (PLAY_TEXT, r#"{ "text": string }"#),
        (PLAY_GAMEPAD, r#"{ "button"?: "South" | ..., "axis"?: "LeftStickX" | ..., "value"?: -1..1, "press"?: "tap" | "down" | "up", "seconds"?: n }"#),
        (PLAY_SEQUENCE, r#"{ "steps": [{ "do": "key" | "mouse" | "text" | "gamepad" | "wait", ...the parameters of that method }] }"#),
        (PLAY_RELEASE, "{}"),
        (ENTITY_CREATE, r#"{ "kind": "cube" | "sphere" | ... | "physics_cube" | "physics_sphere" | "third_person_player" | "first_person_player" | "player_start" | "camera_rail" | "audio_emitter" | ... | "ui_root" | "fixture" | "projector" | "screen" | "laser" | "laser_zone" | "gaussian_splat" | "zone_sphere" | "zone_region" | "ocean" | "lake" | "river" | "flow_domain" | "flow_source" | "flow_drain", "parent"?: <id>, "viewport"?: [x, y] (0 to 1), "ground"?: [x, y] (metres) }"#),
        (ENTITY_DUPLICATE, r#"{ "entities"?: [<id>] }"#),
        (ENTITY_DELETE, r#"{ "entities"?: [<id>] }"#),
        (ENTITY_COPY, r#"{ "entities"?: [<id>] }"#),
        (ENTITY_PASTE, "{}"),
        (ENTITY_RENAME, r#"{ "entity": <id>, "name": string }"#),
        (ENTITY_REPARENT, r#"{ "entities": [<id>], "parent": <id> | null }"#),
        (ENTITY_CHANGE_MESH, r#"{ "entities"?: [<id>], "to": "cube" | "sphere" | "plane" | "cylinder" | "capsule" | <glTF content path> | <id> }"#),
        (FOLDER_LIST, "{}"),
        (FOLDER_CREATE, r#"{ "parent"?: "A/B", "entities"?: [<id>] }"#),
        (FOLDER_MOVE_ENTITIES, r#"{ "entities": [<id>], "folder": "A/B" | null }"#),
        (FOLDER_RENAME, r#"{ "path": "A/B", "name": string }"#),
        (FOLDER_REPARENT, r#"{ "path": "A/B", "into": "C" | null }"#),
        (FOLDER_DELETE, r#"{ "path": "A/B" }"#),
        (SELECT_MANY, r#"{ "entities": [<id>] }"#),
        (COMPONENT_ADD, r#"{ "entity"?: <id>, "component": <type path> }"#),
        (COMPONENT_REMOVE, r#"{ "entity"?: <id>, "component": <type path> }"#),
        (COMPONENT_TYPES, r#"{ "filter"?: string }"#),
        (OUTLINER_FILTER, r#"{ "text": string }"#),
        (DETAILS_SEARCH, r#"{ "text": string }"#),
        (DETAILS_ADD_COMPONENT, r#"{ "open"?: bool, "search"?: string }"#),
        (DETAILS_SCALE_LOCK, r#"{ "locked"?: bool }"#),
        (DETAILS_COLOR_PICKER, r#"{ "entity": <id>, "component": <type path>, "path": string, "x"?: px, "y"?: px, "eyedropper"?: bool } | { "close": true }"#),
        (DETAILS_CURVE_EDITOR, r#"{ "entity": <id>, "component": <type path>, "path": string, "x"?: px, "y"?: px } | { "close": true }"#),
        (CURVE_PRESETS, "{}"),
        (DETAILS_OPEN_ASSET, r#"{ "path"?: <content path>, "index"?: n } | {}"#),
        (COLOR_RECENT, r#"{ "clear"?: bool }"#),
        (COLOR_SAMPLE, r#"{ "x"?: px, "y"?: px }"#),
        (VIEWPORT_SNAP, r#"{ "translate"?: m | null, "rotate"?: deg | null, "scale"?: n | null }"#),
        (VIEWPORT_VIEW_MODE, r#"{ "mode": "lit" | "unlit" | "wireframe" }"#),
        (PROJECT_PACKAGE, r#"{ "path"?: <folder>, "configuration"?: "shipping" | "development", "zip"?: bool }"#),
        (PROJECT_PACKAGE_STATUS, "{}"),
        (PROJECT_PACKAGE_CANCEL, "{}"),
        (VIEWPORT_CAMERA_SPEED, r#"{ "speed"?: m/s }"#),
        (VIEWPORT_QUALITY, r#"{ "anti_aliasing"?: "scene" | "off" | "fxaa" | "smaa" | "taa" | "tsr", "textures"?, "shadows"?, "effects"?: "low" | "medium" | "high", "resolution"?: 0 (what the antialiasing wants) | 50 | 75 | 100 }"#),
        (VIEWPORT_LOOK_THROUGH, r#"{ "entity"?: <id> | "name"?: string } | { "off": true } | {}"#),
        (VIEWPORT_SHOW, r#"{ "colliders"?: bool, "navmesh"?: bool, "grid"?: bool, "gizmos"?: bool, "skeletons"?: bool, "motion_paths"?: bool, "icons"?: bool, "volumes"?: bool, "zones"?: bool, "zone_weights"?: bool, "game_view"?: bool, "outline"?: bool, "audio_radii"?: bool, "water_cost"?: bool, "ai_sight"?: bool, "ai_memory"?: bool, "ai_noises"?: bool, "ai_queries"?: bool, "ai_all"?: bool }"#),
        (VIEWPORT_SELECTION_STYLE, r##"{ "color"?: "#rrggbb", "width"?: px, "hover"?: bool }"##),
        (PREFERENCES_LIST, r#"{ "section"?: "appearance" | "viewport" | "build" | "startup" | "language" | "keyboard", "search"?: string }"#),
        (PREFERENCES_GET, r#"{ "key": "<section>.<name>" }"#),
        (PREFERENCES_SET, r#"{ "key": "<section>.<name>", "value": any | null (default) }"#),
        (PREFERENCES_OPEN, r#"{ "section"?: string, "key"?: "<section>.<name>", "search"?: string }"#),
        (PREFERENCES_RESET, r#"{ "section"?: string }"#),
        (VIEWPORT_LIGHT, r#"{ "intensity"?: number }"#),
        (VIEWPORT_STATS, "{}"),
        (VIEWPORT_VIEW_MODES, "{}"),
        (VIEWPORT_SHADER_COMPLEXITY, r#"{ "limit"?: n }"#),
        (RENDER_STATE, "{}"),
        (RENDER_ENSURE_SETTINGS, r#"{ "camera"?: <id> }"#),
        (RENDER_BAKE_PROBE, r#"{ "entity": <id> }"#),
        (LIGHTS_LIST, "{}"),
        (CVAR_LIST, r#"{ "prefix"?: string }"#),
        (CVAR_GET, r#"{ "name": string }"#),
        (CVAR_SET, r#"{ "name": string, "value": string | number | bool, "save"?: bool }"#),
        (CVAR_RESET, r#"{ "name": string, "save"?: bool }"#),
        (CONSOLE_RUN, r#"{ "line": string }"#),
        (REFERENCES_SHOW, r#"{ "path": <content path> } | { "entity": <id> }, "referencers"?: 1..6, "dependencies"?: 1..6, "level"?: bool, "code"?: bool"#),
        (REFERENCES_STATE, "{}"),
        (AUDIO_STATE, "{}"),
        (AUDIO_SET_BUS, r#"{ "bus", "volume_db"?: dB, "muted"?: bool, "solo"?: bool, "pause_with_game"?: bool, "parent"?: <bus> }"#),
        (AUDIO_ADD_BUS, r#"{ "name", "parent"?: <bus> }"#),
        (AUDIO_REMOVE_BUS, r#"{ "bus" }"#),
        (AUDIO_SET_EFFECTS, r#"{ "bus", "effects": [{ "type": "low_pass" | "high_pass", "cutoff_hz", "resonance"?, "mix"? } | { "type": "reverb", "feedback", "damping", "stereo_width"?, "mix" }] }"#),
        (AUDIO_SAVE_MIXER, r#"{ "path"?: <content path .oxmixer> }"#),
        (AUDIO_EMITTER, r#"{ "entity": <id>, "action": "play" | "stop" }"#),
        (AUDIO_PLAY, r#"{ "clip": <content path>, "bus"?: <bus>, "position"?: [x, y, z], "volume_db"?: dB, "looping"?: bool }"#),
        (AUDIO_STOP, "{}"),
        (AUDIO_PREVIEW, r#"{ "path": <content path> } | { "stop": true }"#),
        (ANIMATION_LIST, "{}"),
        (ANIMATION_INSPECT, r#"{ "entity": <id> }"#),
        (ANIMATION_SET_PARAM, r#"{ "entity": <id>, "name", "value": number | bool | [x, y, z] | {"entity": <id>} | null }"#),
        (ANIMATION_GRAPH, r#"{ "path": <.oxanim or glTF> }"#),
        (ANIMATION_SAVE, r#"{ "path": <.oxanim>, "graph": <definition> }"#),
        (ANIMATION_OPEN, r#"{ "path": <.oxanim or glTF with clips>, "place"?: <"Body/Combat">, "select"?: [names] | {"transition": n}, "watch"?: <entity> | null }"#),
        (ANIMATION_EDIT, r#"{ "path": <.oxanim>, "edits": [{ "op": "add_node" | "connect" | "disconnect" | "rename" | "remove" | "add_state" | "add_transition" | "add_clip" | "add_clips" | "add_param" | "remove_param" | "add_motion_set" | "remove_motion_set" | "set", "place"?: <"Body">, .. }], "then"?: "save" | "revert" | "undo" | "redo" }"#),
        (ANIMATION_PREVIEW, r#"{ "clip"?: <name, "" = whole graph>, "playing"?, "looping"?, "time"?, "speed"?, "params"?: {..}, "orbit"?: [yaw, pitch, dist], "in_place"?, "steer"?: [metres per second ahead, to the right, degrees per second] (motion matching), "restart"? }"#),
        (ASSET_OPEN, r#"{ "path": <content path>, "force"?: bool } | { "close": <content path> }"#),
        (ACTOR_LIST, "{}"),
        (ACTOR_CREATE, r#"{ "path": <.oxactor>, "entities"?: [id], "base"?: <actor> }"#),
        (ACTOR_TREE, r#"{ "entity" }"#),
        (ACTOR_RESET, r#"{ "entity", "component"?: <type> }"#),
        (ACTOR_APPLY, r#"{ "entity" }"#),
        (ACTOR_UNPACK, r#"{ "entity" }"#),
        (ACTOR_OPEN, r#"{ "path": <.oxactor> }"#),
        (ACTOR_SELECT, r#"{ "path", "entities": [id] }"#),
        (ACTOR_ADD, r#"{ "path", "kind"?: <kind, see entity.create>, "asset"?: <model, sound, actor…>, "parent"?: id, "position"?: [x, y, z] }"#),
        (ACTOR_DUPLICATE, r#"{ "path", "entities"?: [id] }"#),
        (ACTOR_DELETE, r#"{ "path", "entities"?: [id] }"#),
        (ACTOR_RENAME, r#"{ "path", "entity", "name" }"#),
        (ACTOR_REPARENT, r#"{ "path", "entities": [id], "parent": id }"#),
        (ACTOR_MOVE, r#"{ "path", "entities"?: [id], "by"?: [x, y, z], "turn"?: { "axis": [x, y, z], "degrees": number }, "scale"?: [x, y, z] }"#),
        (ACTOR_VIEW, r#"{ "path", "yaw"?, "pitch"?: degrees, "distance"?: metres, "floor"?: bool, "frame"?: "all" | "selected" }"#),
        (ACTOR_UNDO, r#"{ "path" }"#),
        (ACTOR_REDO, r#"{ "path" }"#),
        (ACTOR_SAVE, r#"{ "path" }"#),
        (ACTOR_REVERT, r#"{ "path" }"#),
        (EFFECT_LIST, "{}"),
        (EFFECT_STATE, r#"{ "path": <.oxfx> }"#),
        (EFFECT_SET, r#"{ "path", "field": "<module id>.<param>" | "<module id>" | "capacity", "value": <json> }"#),
        (EFFECT_MODULES, "{}"),
        (EFFECT_MODULE_ADD, r#"{ "path", "kind": <module kind, see effect.modules>, "index"?: number }"#),
        (EFFECT_MODULE_REMOVE, r#"{ "path", "module": <id> | <index> }"#),
        (EFFECT_MODULE_MOVE, r#"{ "path", "module": <id> | <index>, "to": number }"#),
        (EFFECT_MODULE_ENABLE, r#"{ "path", "module": <id> | <index>, "enabled": bool }"#),
        (EFFECT_MODULE_SELECT, r#"{ "path", "module"?: <id> | <index> | null, "collapsed"?: bool }"#),
        (EFFECT_SHADER, r#"{ "path" }"#),
        (EFFECT_PREVIEW, r#"{ "path", "restart"?: bool, "paused"?: bool, "speed"?: number, "looping"?: bool, "floor"?: bool, "yaw"?, "pitch"?: degrees, "distance"?, "reset"?: bool }"#),
        (EFFECT_TEXT, r#"{ "path", "text"?: string, "edit"?: bool }"#),
        (EFFECT_UNDO, r#"{ "path" }"#),
        (EFFECT_REDO, r#"{ "path" }"#),
        (EFFECT_SAVE, r#"{ "path" }"#),
        (EFFECT_REVERT, r#"{ "path" }"#),
        (STRINGS_LIST, "{}"),
        (STRINGS_STATE, r#"{ "path": <.oxloc> }"#),
        (STRINGS_VIEW, r#"{ "path", "filter"?: "all" | "missing" | "unused", "search"?: string, "select"?: key | null }"#),
        (STRINGS_SET, r#"{ "path", "key", "language", "text": string | null }"#),
        (STRINGS_ADD_KEY, r#"{ "path", "key", "text"?: string }"#),
        (STRINGS_RENAME, r#"{ "path", "key", "to" }"#),
        (STRINGS_REMOVE, r#"{ "path", "keys": [key] } | { "path", "unused": true }"#),
        (STRINGS_ADD_LANGUAGE, r#"{ "path", "code", "name"? }"#),
        (STRINGS_REFERENCES, r#"{ "path", "key" }"#),
        (STRINGS_EXPORT, r#"{ "path", "file": <.csv path> }"#),
        (STRINGS_IMPORT, r#"{ "path", "file": <.csv path> }"#),
        (STRINGS_UNDO, r#"{ "path" }"#),
        (STRINGS_REDO, r#"{ "path" }"#),
        (STRINGS_SAVE, r#"{ "path" }"#),
        (STRINGS_REVERT, r#"{ "path" }"#),
        (MATERIAL_LIST, "{}"),
        (MATERIAL_NODE_TYPES, "{}"),
        (MATERIAL_NEW, r#"{ "kind"?: "material" | "function" | "instance", "folder"?: string, "parent"?: <content path> }"#),
        (MATERIAL_STATE, r#"{ "path": <content path> }"#),
        (MATERIAL_ADD_NODE, r#"{ "path", "kind": <node kind> | "comment", "x"?, "y"?, "props"?: {..}, "function"?: <.oxmatfn> }"#),
        (MATERIAL_PLACE, r#"{ "path", "key": "S" | "V" | "M" | "A" | "1".."4" | "T" | "L" | "P" | …, "x"?, "y"? }"#),
        (MATERIAL_REMOVE, r#"{ "path", "nodes": [<node id>] }"#),
        (MATERIAL_CONNECT, r#"{ "path", "from": [<node id>, "pin"], "to": [<node id>, "pin"] }"#),
        (MATERIAL_DISCONNECT, r#"{ "path", "node": <id>, "pin": string, "output"?: bool }"#),
        (MATERIAL_SET, r#"{ "path", "node": <id>, "prop" | "input": string, "value": <json> } | { .., "pos": [x, y] }"#),
        (MATERIAL_RESET, r#"{ "path", "node": <id>, "prop" | "input": string }"#),
        (MATERIAL_CONVERT, r#"{ "path", "node": <id>, "to": "parameter" | "constant" }"#),
        (MATERIAL_PROMOTE, r#"{ "path", "node": <id>, "pin": string, "x"?, "y"? }"#),
        (MATERIAL_DROP_ASSET, r#"{ "path", "asset": <content path>, "x"?, "y"? }"#),
        (MATERIAL_SETTINGS, r#"{ "path", "blend"?: "opaque" | "masked" | "translucent" | "additive", "shading"?: "lit" | "unlit", "two_sided"?: bool, "weather"?: "automatic" | "none" | "custom", "mask_threshold"?: number, "max_wpo_displacement"?: metres, "displacement_magnitude"?: metres, "displacement_center"?: 0..1, "tessellation_edge"?: metres (0 = off), "displacement_distance"?: metres from the camera (0 = as the quality level) }"#),
        (MATERIAL_PREVIEW, r#"{ "path", "mesh"?: "sphere" | "cube" | "plane" | "cylinder", "unlit"?: bool, "yaw"?, "pitch"?: degrees, "distance"?, "reset"?: bool, "node_previews"?: bool }"#),
        (MATERIAL_UNDO, r#"{ "path" }"#),
        (MATERIAL_REDO, r#"{ "path" }"#),
        (MATERIAL_SAVE, r#"{ "path" }"#),
        (MATERIAL_REVERT, r#"{ "path" }"#),
        (MATERIAL_INSTANCE_STATE, r#"{ "path": <.oxmatinst> }"#),
        (MATERIAL_INSTANCE_SET, r#"{ "path", "parent"?: <content path>, "name"?: <parameter>, "value"?: <json> | null }"#),
        (MATERIAL_ASSIGN, r#"{ "entity": <id>, "material": <content path> | "", "slot"?: <slot name> }"#),
        (MATERIAL_SLOTS, r#"{ "entity": <id> }"#),
        (MODEL_EDIT_PIVOT, r#"{ "entity": <id> } | { "apply": true } | { "cancel": true } | { "preset": "bottom_center" | … } | { "axis": "x" | "y" | "z", "side": "min" | "center" | "max" } | { "snap_vertex": [x, y], "axes"?: "xyz" } | {}"#),
        (DOCUMENT_LIST, "{}"),
        (GAME_BUILD_CONFIG, r#"{ "config"?: "debug" | "development" | "release" }"#),
        (GAME_TRACY, r#"{ "enabled"?: bool }"#),
        (PROFILER_SNAPSHOT, "{}"),
        (PROFILER_HISTORY, r#"{ "since"?: <frame> }"#),
        (PROFILER_CAPTURE, r#"{ "frames": N, "path"?: <file .csv> }"#),
        (PROFILER_OVERLAY, r#"{ "mode": "off" | "fps" | "unit" | "unitgraph" | "gpu", "corner"?: "top_left" | "top_right" | "bottom_left" | "bottom_right", "graph_corner"?: <corner> | "with_values" }"#),
        (DOCUMENT_OPEN, r#"{ "path": <content path>, "force"?: bool } | { "panel": <panel name> }"#),
        (DOCUMENT_CLOSE, r#"{ "id": <document id> } | { "path": <content path> } | { "panel": <panel name> }, "save"?: bool, "discard"?: bool"#),
        (DOCUMENT_FOCUS, r#"{ "id": <document id, 0 = scene> } | { "path" } | { "panel" }"#),
        (DOCUMENT_DETACH, r#"{ "id" } | { "path" } | { "panel" }"#),
        (DOCUMENT_ATTACH, r#"{ "id" } | { "path" } | { "panel" }"#),
        (DOCUMENT_MOVE, r#"{ "id": <document id>, "before"?: <document id> }"#),
        (VFX_LIST, "{}"),
        (VFX_RESTART, r#"{ "entity": <id> }"#),
        (VFX_SAVE, r#"{ "entity": <id>, "path"?: <content path .oxfx> }"#),
        (SPLAT_LIST, "{}"),
        (CAMERA_RAIL_STATE, "{}"),
        (CAMERA_RAIL_PLAY, r#"{ "entity"?: <id> | "name"?: string }"#),
        (CAMERA_RAIL_PAUSE, r#"{ "entity"?: <id> | "name"?: string }"#),
        (CAMERA_RAIL_STOP, r#"{ "entity"?: <id> | "name"?: string }"#),
        (CAMERA_RAIL_SEEK, r#"{ "seconds": s, "entity"?: <id> | "name"?: string }"#),
        (CAMERA_VIEW, r#"{ "camera"?: <id> | "name"?: string, "transition"?: "glide" | "fade_to_black", "seconds"?: s, "curve"?: <preset> | "x1, y1, x2, y2" }"#),
        (ZONE_STATE, r#"{ "position"?: [x, y, z] }"#),
        (WORLD_STATE, r#"{ "cells"?: bool }"#),
        (WORLD_SET, r#"{ "on": bool }"#),
        (WORLD_WHY, r#"{ "entity": <id> } | { "name": string }"#),
        (WORLD_LOAD, r#"{ "entities": [<id>] }"#),
        (WORLD_GO, r#"{ "x": m, "y": m }"#),
        (WORLD_GROUND, r#"{ "x": m, "y": m }"#),
        (WORLD_KEEP, r#"{ "x": m, "y": m, "on"?: bool }"#),
        (WORLD_SELECT, r#"{ "x": m, "y": m }"#),
        (WORLD_MAP, r#"{ "show"?: "whole" | "camera", "zoom"?: number, "player_starts"?: bool }"#),
        (ZONE_ADD_OVERRIDE, r#"{ "entity": <id>, "field": "RenderSettings.height_fog.density", "value"?: number | bool | <choice> | [x, y, z] | [r, g, b, a] }"#),
        (ZONE_REMOVE_OVERRIDE, r#"{ "entity": <id>, "field": "RenderSettings.height_fog.density" }"#),
        (WEATHER_STATE, r#"{ "position"?: [x, y, z] (default: the camera; `here` in the answer is the weather there, zones included) }"#),
        (WEATHER_SET, r#"{ "preset"?: "rain" | "engine://weather/rain" | <content path .oxweather>, "transition"?: s, "wind_direction"?: deg, "forecast"?: "temperate" | <content path .oxclimate> | "", "seed"?: n, "days_per_year"?: n, "surface"?: "Simulated" | "Manual", "wetness"?: 0-1, "puddles"?: 0-1, "snow_cover"?: 0-1, "dust_cover"?: 0-1, "wet_time"?: s, "dry_time"?: s, "snow_time"?: s, "melt_time"?: s }"#),
        (WEATHER_SET_VALUE, r#"{ "field": "cloud_coverage" | "fog" | "rain" | "snow" | "dust" | "thunder" | "wind" | "gusts", "value": number, "direction"?: deg, "gameplay"?: bool }"#),
        (WEATHER_RELEASE_VALUE, r#"{ "field": "rain", "gameplay"?: bool }"#),
        (WEATHER_CHANGE, r#"{ "preset"?: "thunderstorm" | <path>, "transition"?: s }"#),
        (WEATHER_STRIKE, r#"{ "position"?: [x, y, z] }"#),
        (WEATHER_FORECAST, r#"{ "hours"?: n }"#),
        (WEATHER_PREVIEW, r#"{ "preset"?: "blizzard" | <path> }"#),
        (WEATHER_PRESETS, "{}"),
        (WEATHER_PRESET_GET, r#"{ "path": "rain" | <content path .oxweather> }"#),
        (WEATHER_PRESET_SET, r#"{ "path": <content path .oxweather>, "name"?: s, "icon"?: "Rain", "cloud_coverage"?: 0-1, "fog"?: 0-1, "rain"?: 0-1, "snow"?: 0-1, "dust"?: 0-1, "thunder"?: 0-1, "gusts"?: 0-1, "wind"?: m/s | [x, y], "wind_from_sky"?: bool }"#),
        (WEATHER_PRESET_NEW, r#"{ "path": <content path .oxweather>, "from"?: "rain" | <path>, "overwrite"?: bool, ...values }"#),
        (GIT_STATUS, r#"{ "panel"?: bool }"#),
        (GIT_COMMIT, r#"{ "message", "paths"?: [<file or folder of the project>] (default: all) }"#),
        (GIT_DISCARD, r#"{ "paths": [<file or folder of the project>] }"#),
        (GIT_IGNORE, r#"{ "apply"?: bool }"#),
        (GIT_START, "{}"),
        (PROCEDURAL_NODES, "{}"),
        (PROCEDURAL_GET, r#"{ "path": <.oxproc> }"#),
        (PROCEDURAL_SET, r#"{ "path": <.oxproc>, "graph": <text of the file> | { "nodes": […], "links": […] } }"#),
        (PROCEDURAL_EDIT, r#"{ "path": <.oxproc>, "edits": [{ "add": { "kind": "scatter", "as"?: name, "at"?: [x, y], "set"?: { "spacing": 6 } } } | { "set": { "node": n | name, "spacing": 6 } } | { "reset": { "node", "name" } } | { "link": { "from", "to", "output"?, "input"? } } | { "unlink": { "node", "input" } } | { "remove": { "node" } } | { "move": { "node", "to": [x, y] } } | { "describe": { "text" } }] }"#),
        (PROCEDURAL_STATE, "{}"),
        (PROCEDURAL_CONVERT, r#"{ "entity": id }"#),
        (PROCEDURAL_SHOW, r#"{ "path": <.oxproc>, "node": n | null }"#),
        (AI_QUERY_GET, r#"{ "path": <.oxquery> }"#),
        (AI_QUERY_SET, r#"{ "path": <.oxquery>, "query": <text of the file> | { "generators": […], "tests": […], "pick": "Best" } }"#),
        (AI_QUERY_RUN, r#"{ "path"?: <.oxquery>, "query"?: <text> | {…}, "entity"?: id (default: the selected one), "at"?: [x, y, z], "target"?: id, "limit"?: n }"#),
        (AI_DEBUG, r#"{ "entity"?: id, "ago"?: seconds }"#),
        (SPLINE_GET, r#"{ "entity": <id> }"#),
        (WATER_QUERY, r#"{ "position"?: [x, y, z] }"#),
        (WATER_BODIES, "{}"),
        (WATER_COST, "{}"),
        (FLOW_SIMULATE, r#"{ "entity": <id>, "seconds"?: n, "reset"?: bool }"#),
        (FLOW_BAKE, r#"{ "entity": <id>, "path"?: <content path .oxflow> }"#),
        (FLOW_SET_MODE, r#"{ "entity": <id>, "mode": "Baked" | "BakedLocal" | "Live" }"#),
        (FLOW_PROPOSE_DOMAIN, r#"{ "entity": <id> }"#),
        (SPLINE_EDIT, r#"{ "entity": <id>, "change": "set_point" | "insert_point" | "remove_point" | "set_closed" | "select_point", "index"?: n, "position"?: [x, y, z], "world"?: bool, "mode"?: "Auto" | "Linear" | "Free", "tangent"?: [x, y, z], "width"?: n, "roll"?: n, "t"?: n, "closed"?: bool }"#),
        (COMMANDS, "{}"),
        (COMMAND_RUN, r#"{ "command": <id from command.list>, "args"?: {..} (add-ons), "wait"?: bool }"#),
        (ADDON_LIST, "{}"),
        (ADDON_OPEN, r#"{ "addon"?: <id>, "file"?: <zip>, "address"?: <https …/release.json> }"#),
        (ADDON_ENABLE, r#"{ "addon": <id>, "enabled"?: bool }"#),
        (ADDON_RESTART, r#"{ "addon": <id> }"#),
        (ADDON_STOP, r#"{ "addon": <id> }"#),
        (ADDON_LOG, r#"{ "addon": <id>, "count"?: number }"#),
        (ADDON_SETTINGS, r#"{ "addon": <id>, "setting"?: <id>, "value"?: <json> | null }"#),
        (ADDON_VIEW, r#"{ "addon": <id>, "panel"?: <id>, "document"?: <content path> }"#),
        (ADDON_EVENT, r#"{ "addon": <id>, "panel": <id>, "document"?: <content path>, "element": <id>, "event"?: "click" | "change" | "select" | "menu" | .., "value"?: <json>, "done"?: bool }"#),
        (ADDON_DOWNLOADS, r#"{ "addon": <id>, "download"?: <id>, "action"?: "start" | "pause" }"#),
        (TASK_LIST, "{}"),
        (TASK_WAIT, r#"{ "task": <number>, "timeout"?: seconds }"#),
        (TASK_CANCEL, r#"{ "task": <number> }"#),
        (COMMAND_PALETTE, r#"{ "open"?: bool }"#),
        (KEYBINDING_SET, r#"{ "command": <id>, "keystroke": "ctrl-shift-d" | "" | null }"#),
        (PROJECT_STATUS, "{}"),
        (PROJECT_RECENT, "{}"),
        (PROJECT_OPEN, r#"{ "path": <folder or .oxideprj file>, "game"?: <exe>, "force"?: bool }"#),
        (PROJECT_UPDATE, "{}"),
        (PROJECT_START_LEVEL, r#"{ "path"?: <.scn.ron content path> | null }"#),
        (CHANGELOG, "{}"),
        (CHANGELOG_OPEN, r#"{ "open"?: bool }"#),
        (PROJECT_README, "{}"),
        (PROJECT_README_OPEN, r#"{ "open"?: bool }"#),
        (PROJECT_SETTINGS, "{}"),
        (PROJECT_SET, r#"{ "key": "<table>.<name>", "value": any | null (default) }"#),
        (PROJECT_SETTINGS_OPEN, r#"{ "open"?: bool, "section"?: "game" | "project" | "packaging" | "import" }"#),
        (PROJECT_NEW, r#"{ "name": string, "location"?: <folder>, "template"?: <id from project.templates>, "force"?: bool }"#),
        (PROJECT_TEMPLATES, "{}"),
        (PROJECT_BROWSER, r#"{ "template"?: <id>, "name"?: string, "location"?: <folder> }"#),
        (BLENDER_STATUS, "{}"),
        (BLENDER_INSTALL, r#"{ "blender"?: <blender.exe from blender.status> }"#),
        (CONTENT_LIST, r#"{ "folder"?: string, "recursive"?: bool, "kind"?: "gltf" | "texture" | "hdr" | "buffer" | "shader" | "effect" | "audio" | "audio_mixer" | "material" | "material_instance" | "material_function" | "splat" }"#),
        (CONTENT_SEARCH, r#"{ "text": string, "kind"?: <kind> }"#),
        (CONTENT_FIND, r#"{ "text": string, "kinds"?: [<kind>], "limit"?: number, "show"?: bool }"#),
        (CONTENT_INFO, r#"{ "path": <content path> }"#),
        (CONTENT_BROWSE, r#"{ "folder"?: string, "search"?: string, "kind"?: <kind> | null, "kinds"?: [<kind>], "select"?: <asset or folder> | [<asset or folder>] | null, "in_level"?: bool (only the .ox files that run in the open level), "not_committed"?: bool (only what is new or changed for git) }"#),
        (CONTENT_VIEW, r#"{ "thumbnail_size"?: number (0 = list) }"#),
        (CONTENT_REVEAL, r#"{ "path": <content path> }"#),
        (CONTENT_CREATE, r#"{ "kind": "scene" | "script" | "patch" | "material" | "material_instance" | "material_function" | "effect" | "animation" | "ui" | "ui_theme" | "locale" | <a type of document of an add-on>, "name": string, "folder"?: string, "parent"?: <content path> }"#),
        (CONTENT_DUPLICATE, r#"{ "path": <content path> }"#),
        (CONTENT_RENAME, r#"{ "path": <asset or folder>, "name": string }"#),
        (CONTENT_DELETE, r#"{ "path": <asset or folder> } | { "paths": [<asset or folder>] }"#),
        (CONTENT_CREATE_FOLDER, r#"{ "name": string, "folder"?: <parent folder> }"#),
        (CONTENT_SPLIT, r#"{ "path": <GLB> }"#),
        (MESH_COLLISION_GET, r#"{ "path": <model> }"#),
        (MESH_COLLISION_SET, r#"{ "path": <model>, "collision"?: "auto" | "file" | "box" | "sphere" | "capsule" | "hull" | "hulls" | "mesh" | "none" | null, "max_hulls"?: 1..128 | null }"#),
        (MESH_COLLISION_ADD, r#"{ "path": <model>, "shape": "box" | "sphere" | "capsule", "name"?: string, "position"?: [x, y, z], "rotation"?: [roll, pitch, yaw], "size"?: [x, y, z] }"#),
        (MESH_COLLISION_REMOVE, r#"{ "path": <model>, "name": string } | { "path", "names": [string] }"#),
        (MESH_COLLISION_REGENERATE, r#"{ "path": <model>, "collision"?: <mode>, "max_hulls"?: 1..128 }"#),
        (MESH_COLLISION_VIEW, r#"{ "path"?: <model>, "show"?: bool }"#),
        (CONTENT_MOVE, r#"{ "paths": [<asset or folder>], "folder": <destination folder> }"#),
        (CONTENT_IMPORT, r#"{} | { "files": <path> | [<path> | { "path", <setting>… }], "folder"?: <content folder>, "split"?: bool (one model per object), "pivot"?, "virtual_geometry"?: bool, "alpha_blend_as_mask"?: bool, "ignore_vertex_colors"?: bool, "scale"?: number, "axes"?: "y_up" | "z_up", "turn"?: 0 | 90 | 180 | 270, "animations"?: bool, "materials"?: bool, "normals"?: "file" | "compute", "smoothing_angle"?: degrees, "tangents"?: "file" | "compute", "collision"?: "auto" | "file" | "box" | "sphere" | "capsule" | "hull" | "hulls" | "mesh" | "none", "max_hulls"?: 1..128, "role"?, "max_size"?, "virtual_texture"?: bool | null, "dialog"?: bool (open the Import dialog) }"#),
        (CONTENT_IMPORT_DIALOG, r#"{ "action"?: "import" | "advanced" | "cancel", "split"?, "pivot"?, "virtual_geometry"?, "alpha_blend_as_mask"?, "ignore_vertex_colors"?, "scale"?, "axes"?, "turn"?, "animations"?, "materials"?, "normals"?, "smoothing_angle"?, "tangents"?, "collision"?, "max_hulls"?, "role"?, "max_size"?, "virtual_texture"? }"#),
        (CONTENT_REIMPORT, r#"{ "path": <content path> } | { "paths": [<content path>] }"#),
        (CONTENT_SETTINGS, r#"{ "path", "role"?: "auto" | "color" | "color_alpha" | "normal" | "linear", "max_size"?: n | null, "virtual_texture"?: bool | null (tiles of which only the ones that are seen are in video memory; null = by size), "merge_point_lights"?: bool | null, "max_point_lights"?: n | null, "pivot"?: "file" | "center" | "bottom_center" | null, "pivot_offset"?: [x, y, z] | null, "virtual_geometry"?: bool | null, "alpha_blend_as_mask"?: bool | null, "ignore_vertex_colors"?: bool | null, "facet_tessellation"?: metres | null (subdivide the Facet clusters for Displacement), "facet_fallback_triangles"?: 128..500000 | null (triangle budget of the Facet fallback mesh for ray tracing and GI), "scale"?: number, "axes"?: "y_up" | "z_up" (models) | "y_down" (splats) | null, "turn"?: 0 | 90 | 180 | 270, "animations"?: bool, "materials"?: bool, "normals"?: "file" | "compute", "smoothing_angle"?: degrees, "tangents"?: "file" | "compute", "collision"?: "auto" | "file" | "box" | "sphere" | "capsule" | "hull" | "hulls" | "mesh" | "none", "max_hulls"?: 1..128, "max_sh_degree"?: 0..3 | null }"#),
        (CONTENT_THUMBNAIL, r#"{ "path": <content path> }"#),
        (CONTENT_SPAWN, r#"{ "path": <glTF, sound, .oxui, .oxactor or splat (.ply, .spz) content path> | <name of an actor made in code>, "x"?: 0..1, "y"?: 0..1, "position"?: [x, y, z] }"#),
        (TERRAIN_LIST, "{}"),
        (TERRAIN_CREATE, r#"{ "size"?: meters, "heightmap"?: <file>, "asset"?: <content path .oxterrain> }"#),
        (TERRAIN_SET, r#"{ "terrain"?: <content path or name>, "chunks"?: [x, y], "spacing"?: m, "min_height"?: m, "max_height"?: m, "height_blend"?: 0..1, "horizon"?: bool, "virtual_texture"?: { "enabled"?: bool, "texel_size"?: m, "memory"?: MiB (0 = r.terrain.virtual_texture_mib), "area"?: [min x, min y, max x, max y] | null } }"#),
        (TERRAIN_LAYER, r#"{ "terrain"?, "layer": <name or index, new name to add>, "name"?, "material"?: <.oxmat or .oxmatinst>, "albedo"?, "normal"?, "surface"?, "height"?, "color"?: [r, g, b], "roughness"?, "metallic"?, "tiling"?: m, "normal_strength"?, "displacement"?: m, "canopy_color"?: [r, g, b], "canopy_distance"?: m, "canopy_height"?: m, "triplanar"?: bool, "anti_tiling"?: bool, "remove"?: true }"#),
        (TERRAIN_IMPORT, r#"{ "terrain"?, "file": <PNG, R16 or RAW file> }"#),
        (TERRAIN_TOOL, r#"{ "tool": "raise" | "lower" | "smooth" | "flatten" | "noise" | "ramp" | "paint" | "foliage" | null, "radius"?: m, "strength"?: 0..1, "falloff"?: 0..1, "layer"?: <name or index>, "noise_size"?: m, "foliage"?: [<plant>], "erase"?: bool }"#),
        (TERRAIN_STROKE, r#"{ "terrain"?, "tool", "points": [[x, y]], "seconds"?: per point, ...the brush fields of terrain.tool }"#),
        (TERRAIN_SAMPLE, r#"{ "x", "y", "z"?: height, for the distance } or { "entity": id }"#),
        (TERRAIN_AREA, r#"{ "x", "y", "radius": m }"#),
        (TERRAIN_SCATTER, r#"{ "center": [x, y], "radius": m, "spacing"?: m, "seed"?, "slope"?: [min, max] degrees, "altitude"?: [min, max], "layer"?, "layer_threshold"? }"#),
        (FOLIAGE_SET, r#"{ "terrain"?, "name": string, "mesh"?: <glTF>, "material"?: <.oxmat|.oxmatinst|"">, "density"?: plants per 100 m², "scale"?: [min, max], "random_yaw"?, "align"?, "offset"?, "slope"?: [min, max] degrees, "altitude"?: [min, max], "layer"?: <layer where it grows by itself>, "layer_threshold"?, "draw_distance"?: m, "cast_shadows"?, "wind"?, "color_variation"?: 0..0.5, "subsurface"?: 0..1, "ground_blend"?: m, "patches"?: 0..1, "patch_size"?: m, "patch_gaps"?: bool, "remove"?: true }"#),
        (FOLIAGE_PAINT, r#"{ "terrain"?, "points": [[x, y]], "radius"?, "strength"?, "foliage"?: [<plant>], "erase"?: bool, "seconds"? }"#),
        (PAINT_STATE, "{}"),
        (PAINT_TOOL, r#"{ "active"?: bool, "view"?: "materials" | "colors" | "red" | "green" | "blue" | "alpha", "color"?: [r, g, b, a], "erase_color"?: [r, g, b, a], "erase"?: bool, "channels"?: [r, g, b, a] bool, "radius"?: m, "strength"?: 0..1, "falloff"?: 0..1, "back_faces"?: bool }"#),
        (PAINT_STROKE, r#"{ "entity"?: <id, or the selection>, "points": [[x, y, z]], "seconds"?: per point, ...the brush fields of paint.tool }"#),
        (PAINT_FILL, r#"{ "entity"?: <id> or "entities"?: [<id>], or the selection, "color": [r, g, b, a], "channels"?: [r, g, b, a] bool }"#),
        (PAINT_COPY, r#"{ "from": <id>, "entity"?: <id> or "entities"?: [<id>], or the selection }"#),
        (PAINT_CLEAR, r#"{ "entity"?: <id> or "entities"?: [<id>], or the selection }"#),
        (UI_OPEN, r#"{ "path": <.oxui> }"#),
        (UI_NEW, r#"{ "path": <.oxui> }"#),
        (UI_TREE, r#"{ "path" }"#),
        (UI_SELECT, r#"{ "path", "widget": "0/1" | "id": string }"#),
        (UI_ADD, r#"{ "path", "kind": <widget type>, "parent"?: "0/1", "index"?: n, "id"?: string }"#),
        (UI_REMOVE, r#"{ "path", "widget" }"#),
        (UI_MOVE, r#"{ "path", "widget", "delta": n } | { "path", "widget", "parent", "index" }"#),
        (UI_SET, r#"{ "path", "widget"?, "field", "value": <json> }"#),
        (UI_GET, r#"{ "path", "widget"?, "field" }"#),
        (UI_UNDO, r#"{ "path" }"#),
        (UI_REDO, r#"{ "path" }"#),
        (UI_SAVE, r#"{ "path" }"#),
        (UI_REVERT, r#"{ "path" }"#),
        (UI_PREVIEW, r#"{ "path", "language"?: code | null, "resolution"?: [w, h] | null, "select_mode"?: bool }"#),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_names_are_unique() {
        let mut names: Vec<_> = methods::ALL.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len());
    }
}
