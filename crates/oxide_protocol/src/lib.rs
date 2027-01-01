//! Contract between the editor and the game process.
//!
//! This crate depends neither on Bevy nor on GPUI: it is the only thing the two
//! processes share.

use serde::{Deserialize, Serialize};

pub mod actors;
pub mod addon;
pub mod ai;
pub mod animation;
pub mod audio;
pub mod cvar;
pub mod devloop;
pub mod editing;
pub mod editor_control;
pub mod fingerprint;
pub mod icon_colors;
pub mod gameplay;
pub mod live;
pub mod outputs;
pub mod paint;
pub mod procedural;
pub mod profiler;
#[cfg_attr(not(windows), path = "shared_image_none.rs")]
pub mod shared_image;
pub mod splat;
pub mod spline;
pub mod zones;
pub mod water;
pub mod stage;
pub mod material;
pub mod mosaic;
pub mod net;
pub mod render;
pub mod terrain;
pub mod thumbnail;
pub mod track;
pub mod ui;
pub mod vfx;
pub mod visualization;
pub mod wave;
pub mod weather;
pub mod window;

/// The editor ⇄ game protocol version: the fingerprint of this crate's
/// sources, computed at build time ([`fingerprint`]). Never bumped by hand.
pub const PROTOCOL_VERSION: u32 = fingerprint::parse_u32(env!("OXIDE_PROTOCOL_FINGERPRINT"));

/// BRP port (HTTP on localhost) of a game that nobody gave another one. A Shipping game
/// opens a port only when it is started with `--oxide-brp-port`.
pub const DEFAULT_BRP_PORT: u16 = 15702;

/// BRP methods added by Oxide to the standard ones of `bevy_remote`.
pub mod methods {
    /// No parameters. Replies with [`super::Hello`].
    pub const HELLO: &str = "oxide.hello";
    /// Parameters: [`super::ViewportBounds`]. Moves and resizes the game window
    /// inside the window that hosts it at that moment.
    pub const VIEWPORT_SET_BOUNDS: &str = "oxide.viewport.set_bounds";
    /// Parameters: [`super::ViewportAttach`]. Makes the game window a child
    /// of `parent_hwnd` (if it is not already), positions it and shows or hides it.
    /// Needed when the viewport moves to a floating window.
    pub const VIEWPORT_ATTACH: &str = "oxide.viewport.attach";
    /// Parameters: [`super::PickRequest`]. Raycast from the editor camera.
    /// Replies with [`super::PickResult`] and updates the runtime selection.
    pub const PICK: &str = "oxide.pick";
    /// Parameters: [`super::Selection`]. The selection decided by the editor.
    pub const EDITOR_SELECT: &str = "oxide.editor.select";
    /// Parameters: [`super::EditorPollRequest`], or none. Replies with
    /// [`super::EditorPoll`]: what happened in the viewport (selection,
    /// gizmo edits) since the last time.
    pub const EDITOR_POLL: &str = "oxide.editor.poll";
    /// Parametri: [`super::GizmoMode`].
    pub const GIZMO_SET_MODE: &str = "oxide.gizmo.set_mode";
    /// Parameters: [`super::Simulation`]. Pauses or resumes game time.
    pub const SIMULATION_SET: &str = "oxide.simulation.set";
    /// Parameters: [`super::ScenePath`]. Replies with [`super::SceneSaved`].
    pub const SCENE_SAVE: &str = "oxide.scene.save";
    /// Parameters: [`super::ScenePath`]. Replies with [`super::SceneLoaded`].
    pub const SCENE_LOAD: &str = "oxide.scene.load";
    /// Optional parameters: [`super::NewScene`]. Replaces the scene with an empty one, with a
    /// sky, its sun and a camera. Replies with [`super::SceneLoaded`].
    pub const SCENE_NEW: &str = "oxide.scene.new";
    /// No parameters. Which files of the level somebody else has changed since they were read
    /// or written. Replies with [`super::LevelOnDisk`].
    pub const SCENE_ON_DISK: &str = "oxide.scene.on_disk";
    /// Optional parameters: [`super::PhysicsDebugDraw`]; without parameters it
    /// toggles the state. Replies with [`super::PhysicsDebugDraw`]: whether the
    /// collider drawing is on. Exists only in games with physics.
    pub const PHYSICS_DEBUG_DRAW: &str = "oxide.physics.debug_draw";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hello {
    pub protocol_version: u32,
    /// The graphics card has not what virtual geometry needs: models are drawn as normal
    /// meshes. With a default, because the answer of a game of another version is read too.
    #[serde(default)]
    pub without_virtual_geometry: bool,
}

/// Rectangle of the viewport in physical pixels, relative to the client area of
/// the window that hosts it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ViewportBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Where the game window must be.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ViewportAttach {
    /// Editor window (main or floating) that hosts the viewport.
    pub parent_hwnd: isize,
    pub bounds: ViewportBounds,
    /// False when something of the editor must appear over the viewport
    /// (drags, menus) or when the viewport tab is not visible.
    pub visible: bool,
    /// How many physical pixels, from the top, stay visible. The rest is clipped
    /// (without changing the size of the game) because the editor draws
    /// something over it there, like the Output Log drawer. `None`: all visible.
    #[serde(default)]
    pub clip_height: Option<u32>,
    /// The rectangles (x, y, width, height in physical pixels, relative to the
    /// viewport) to clip: there the editor shows menus and notices over the
    /// game, which stays visible all around.
    #[serde(default)]
    pub holes: Vec<[i32; 4]>,
    /// While a material is dragged over the viewport: where the pointer is
    /// (x, y in physical pixels, relative to the viewport). The game outlines
    /// the mesh that would take it.
    #[serde(default)]
    pub drop_point: Option<[i32; 2]>,
}

/// Coordinates in physical pixels, relative to the corner of the viewport.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PickRequest {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PickResult {
    /// The entity hit, in the `Entity` bit format used by BRP.
    pub entity: Option<u64>,
    /// When the entity is the instance of an asset (a glTF): the mesh of it
    /// under the point.
    #[serde(default)]
    pub part: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Selection {
    /// The main entity (that of the gizmo and of the Details panel).
    pub entity: Option<u64>,
    /// The whole selection, main one included (last). Empty with a single
    /// element: `entity` applies.
    #[serde(default)]
    pub entities: Vec<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum GizmoMode {
    #[default]
    Translate,
    Rotate,
    Scale,
}

/// The axes the handles of the gizmo follow. Scale is always along the object's own.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum GizmoSpace {
    #[default]
    World,
    Local,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Simulation {
    pub paused: bool,
}

/// Physics debug drawing (colliders, contacts) in the viewport.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PhysicsDebugDraw {
    pub enabled: bool,
}

/// A `Transform` in a neutral form, without depending on Bevy.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct TransformData {
    pub translation: [f32; 3],
    /// Quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

/// An edit made in the viewport (with the gizmo), which the editor records in
/// its command log so it can be undone.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct TransformEdit {
    pub entity: u64,
    pub before: TransformData,
    pub after: TransformData,
}

/// A field of a component changed in the viewport (a handle dragged, such as
/// the radius of a sound), which the editor records so it can be undone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FieldEdit {
    pub entity: u64,
    /// Full name of the component type.
    pub component: String,
    /// Reflection path inside the component (`.min_distance`).
    pub path: String,
    /// What changed, in English (the editor translates it): `Inner Radius`.
    pub label: String,
    pub before: serde_json::Value,
    pub after: serde_json::Value,
}

/// A change to a component made in the viewport by a handle (a point of a
/// spline, the radius of a zone), already applied by the game: the editor
/// records it in its command log so it can be undone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ComponentEdit {
    pub entity: u64,
    /// Type path of the component.
    pub component: String,
    /// What the user did, for the Edit menu ("Move Spline Point").
    pub label: String,
    /// The whole component before and after, as the reflection writes it.
    pub before: serde_json::Value,
    pub after: serde_json::Value,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct EditorPollRequest {
    /// The last [`EditorPoll::selection_revision`] that who asks has seen.
    pub selection_revision: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct EditorPoll {
    /// Grows at every selection change made in the viewport.
    pub selection_revision: u64,
    pub selected: Option<u64>,
    pub transform_edits: Vec<TransformEdit>,
    /// Changes made with the handles of a component since the last time.
    #[serde(default)]
    pub component_edits: Vec<ComponentEdit>,
    pub gizmo_mode: GizmoMode,
    pub paused: bool,
    /// Grows when the set of entities changes (spawn, despawn, hierarchy,
    /// loading of a scene): the editor then re-reads the outliner.
    pub world_revision: u64,
    /// The level is a large world, and how much of it is loaded.
    #[serde(default)]
    pub large_world: Option<mosaic::WorldPoll>,
    /// The whole selection of the viewport, main one included (last), if it is not the one that
    /// was asked with.
    #[serde(default)]
    pub selection: Option<Vec<u64>>,
    /// Play-In-Editor running.
    #[serde(default)]
    pub playing: bool,
    /// Grows at every Play and every Stop: the earlier entities no longer exist.
    #[serde(default)]
    pub play_revision: u64,
    /// In Play but detached from the game camera.
    #[serde(default)]
    pub ejected: bool,
    /// In Play without a player so far (Simulate).
    #[serde(default)]
    pub simulating: bool,
    /// In Play with the mouse free: input does not go to the game.
    #[serde(default)]
    pub mouse_released: bool,
    #[serde(default)]
    pub snap: editing::Snap,
    #[serde(default)]
    pub view_mode: editing::ViewMode,
    /// Keys pressed in the viewport and not used by the game, in the syntax of
    /// the shortcuts (`ctrl-z`, `delete`): focus belongs to the game window,
    /// so the editor does not receive them by itself.
    #[serde(default)]
    pub keystrokes: Vec<String>,
    /// Where the editor camera is: it returns there if the game restarts.
    #[serde(default)]
    pub camera: Option<editing::CameraPose>,
    /// The camera of the level the viewport looks through, if any.
    #[serde(default)]
    pub look_through: Option<u64>,
    /// The camera speed, if the scroll wheel changed it since the last time.
    #[serde(default)]
    pub camera_speed: Option<f32>,
    /// Terrain brush strokes finished since the last time.
    #[serde(default)]
    pub terrain_edits: Vec<terrain::TerrainEdit>,
    /// The shaders of what is seen are compiled (or take too long).
    #[serde(default)]
    pub ready: bool,
    /// Copies made by dragging the gizmo with Alt, one list of roots per
    /// drag: the editor records each list as one undo step.
    #[serde(default)]
    pub duplicated: Vec<Vec<u64>>,
    /// A mouse button went down in the viewport since the last poll, also during Play:
    /// for what is open in the editor (a menu, a drawer, a field being typed in) it is a
    /// click outside.
    #[serde(default)]
    pub viewport_pressed: bool,
    /// A right click since the last poll: the editor opens the menu of what is there.
    #[serde(default)]
    pub context_click: Option<ContextClick>,
    /// Where the main selected entity is in the viewport (logical pixels
    /// from the top left), when it is in front of the camera.
    #[serde(default)]
    pub selected_on_screen: Option<[f32; 2]>,
    /// Fields changed with handles in the viewport since the last poll.
    #[serde(default)]
    pub field_edits: Vec<FieldEdit>,
}

/// A right click in the viewport.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct ContextClick {
    /// The object under it, which is now selected; none on the empty sky.
    pub entity: Option<u64>,
    /// Logical pixels from the top left of the viewport.
    pub at: [f32; 2],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScenePath {
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewScene {
    /// Its objects come and go around who looks ([`mosaic`]).
    #[serde(default)]
    pub large_world: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LevelOnDisk {
    /// Files that are not as this process last read or wrote them: changed, added or deleted.
    /// The level itself is the empty name, the others are its tiles.
    pub changed: Vec<String>,
    /// The level is in tiles: what others changed in some goes with what was changed here in
    /// others.
    pub large_world: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneSaved {
    pub entities: usize,
    /// Non-serializable components, left out of the file.
    pub skipped_components: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneLoaded {
    pub entities: usize,
}

/// Arguments with which the editor starts the game process.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LaunchArgs {
    /// HWND of the editor window that hosts the viewport.
    /// `None` when the game starts on its own, with a normal window.
    pub parent_hwnd: Option<isize>,
    pub brp_port: Option<u16>,
    /// Show mode (`--oxide-show`, Live module): the game opens its outputs
    /// on their monitors at start and its own window is the operator's view.
    pub show: bool,
    /// The game goes straight into a match with others.
    pub into_match: Option<net::MatchLaunch>,
    /// What the others call who plays (`--oxide-player-name`).
    pub player_name: Option<String>,
    /// Several games of the same person on one machine (`--oxide-player <n>`): the second is
    /// somebody else for the server.
    pub player: u32,
    /// The world that whoever hosts keeps (`--oxide-world <slot>`): it goes on from there,
    /// and saves it.
    pub world: Option<String>,
    /// Of the match, for whoever hosts and for whoever joins (`--oxide-password`).
    pub password: Option<String>,
    /// Whoever hosts included (`--oxide-max-players`).
    pub max_players: Option<u32>,
    /// What others read in the list of servers (`--oxide-server-name`).
    pub server_name: Option<String>,
    /// Servers of the game that keep a list, to which this one says that it is there
    /// (`--oxide-announce play.mygame.com,…`).
    pub announce: Vec<String>,
}

const ARG_HOST: &str = "--oxide-host";
const ARG_SERVER: &str = "--oxide-server";
const ARG_JOIN: &str = "--oxide-join";
const ARG_PLAYER_NAME: &str = "--oxide-player-name";
const ARG_PLAYER: &str = "--oxide-player";
const ARG_WORLD: &str = "--oxide-world";
const ARG_PASSWORD: &str = "--oxide-password";
const ARG_MAX_PLAYERS: &str = "--oxide-max-players";
const ARG_SERVER_NAME: &str = "--oxide-server-name";
const ARG_ANNOUNCE: &str = "--oxide-announce";
const ARG_SHOW: &str = "--oxide-show";
const ARG_PARENT_HWND: &str = "--oxide-parent-hwnd";
const ARG_BRP_PORT: &str = "--oxide-brp-port";

impl LaunchArgs {
    pub fn to_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(hwnd) = self.parent_hwnd {
            args.push(ARG_PARENT_HWND.to_owned());
            args.push(hwnd.to_string());
        }
        if let Some(port) = self.brp_port {
            args.push(ARG_BRP_PORT.to_owned());
            args.push(port.to_string());
        }
        if self.show {
            args.push(ARG_SHOW.to_owned());
        }
        match &self.into_match {
            Some(net::MatchLaunch::Host { port }) => args.extend([ARG_HOST.to_owned(), port.to_string()]),
            Some(net::MatchLaunch::Serve { port }) => args.extend([ARG_SERVER.to_owned(), port.to_string()]),
            Some(net::MatchLaunch::Join { address }) => args.extend([ARG_JOIN.to_owned(), address.clone()]),
            None => {}
        }
        if let Some(name) = &self.player_name {
            args.extend([ARG_PLAYER_NAME.to_owned(), name.clone()]);
        }
        if self.player != 0 {
            args.extend([ARG_PLAYER.to_owned(), self.player.to_string()]);
        }
        if let Some(world) = &self.world {
            args.extend([ARG_WORLD.to_owned(), world.clone()]);
        }
        if let Some(password) = &self.password {
            args.extend([ARG_PASSWORD.to_owned(), password.clone()]);
        }
        if let Some(players) = self.max_players {
            args.extend([ARG_MAX_PLAYERS.to_owned(), players.to_string()]);
        }
        if let Some(name) = &self.server_name {
            args.extend([ARG_SERVER_NAME.to_owned(), name.clone()]);
        }
        if !self.announce.is_empty() {
            args.extend([ARG_ANNOUNCE.to_owned(), self.announce.join(",")]);
        }
        args
    }

    /// Unknown or malformed arguments are ignored: they belong to the game.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Self {
        let mut out = Self::default();
        let mut args = args.into_iter().peekable();
        while let Some(arg) = args.next() {
            // The port can be left out.
            let port = args.peek().and_then(|next| next.parse::<u16>().ok()).unwrap_or(net::DEFAULT_PORT);
            match arg.as_str() {
                ARG_HOST => out.into_match = Some(net::MatchLaunch::Host { port }),
                ARG_SERVER => out.into_match = Some(net::MatchLaunch::Serve { port }),
                ARG_JOIN => out.into_match = args.next().map(|address| net::MatchLaunch::Join { address }),
                ARG_PLAYER_NAME => out.player_name = args.next(),
                ARG_PLAYER => out.player = args.next().and_then(|v| v.parse().ok()).unwrap_or(0),
                ARG_WORLD => out.world = args.next(),
                ARG_PASSWORD => out.password = args.next(),
                ARG_MAX_PLAYERS => out.max_players = args.next().and_then(|v| v.parse().ok()),
                ARG_SERVER_NAME => out.server_name = args.next(),
                ARG_ANNOUNCE => out.announce.extend(net::addresses(&args.next().unwrap_or_default())),
                ARG_PARENT_HWND => out.parent_hwnd = args.next().and_then(|v| v.parse().ok()),
                ARG_BRP_PORT => out.brp_port = args.next().and_then(|v| v.parse().ok()),
                ARG_SHOW => out.show = true,
                _ => {}
            }
        }
        out
    }

    pub fn from_env() -> Self {
        Self::parse(std::env::args().skip(1))
    }

    /// Of a dedicated server: a program that is started by hand, or by a machine, with
    /// words of its own. It opens a match whatever they are.
    pub fn parse_server(args: impl IntoIterator<Item = String>) -> Self {
        let words = args.into_iter().map(|arg| match arg.as_str() {
            "--port" => ARG_SERVER.to_owned(),
            "--world" => ARG_WORLD.to_owned(),
            "--password" => ARG_PASSWORD.to_owned(),
            "--max-players" => ARG_MAX_PLAYERS.to_owned(),
            "--name" => ARG_SERVER_NAME.to_owned(),
            "--announce" => ARG_ANNOUNCE.to_owned(),
            _ => arg,
        });
        let mut out = Self::parse(words);
        let port = match out.into_match {
            Some(net::MatchLaunch::Serve { port } | net::MatchLaunch::Host { port }) => port,
            _ => net::DEFAULT_PORT,
        };
        out.into_match = Some(net::MatchLaunch::Serve { port });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_args_round_trip() {
        let args = LaunchArgs {
            parent_hwnd: Some(0x1234_5678),
            brp_port: Some(4242),
            show: true,
            into_match: Some(net::MatchLaunch::Join { address: "10.0.0.2:4000".to_owned() }),
            player_name: Some("Ada".to_owned()),
            player: 2,
            world: Some("island".to_owned()),
            password: Some("a b".to_owned()),
            max_players: Some(16),
            server_name: Some("Forest camp".to_owned()),
            announce: vec!["play.example.com".to_owned(), "10.0.0.3:7778".to_owned()],
        };
        assert_eq!(LaunchArgs::parse(args.to_args()), args);
    }

    #[test]
    fn a_server_has_words_of_its_own() {
        let args = |text: &str| text.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        let port = |port| Some(net::MatchLaunch::Serve { port });
        assert_eq!(LaunchArgs::parse_server(args("")).into_match, port(net::DEFAULT_PORT));
        let server = LaunchArgs::parse_server(args("--port 9000 --world island --max-players 16 --password dwarfs --data /data"));
        assert_eq!((server.into_match, server.world.as_deref(), server.max_players, server.password.as_deref()), (port(9000), Some("island"), Some(16), Some("dwarfs")));
    }

    #[test]
    fn launch_args_ignore_unknown() {
        let parsed = LaunchArgs::parse(["--fullscreen".to_owned(), "--oxide-brp-port".to_owned(), "x".to_owned()]);
        assert_eq!(parsed, LaunchArgs::default());
    }

    #[test]
    fn messages_round_trip_through_json() {
        let attach = ViewportAttach {
            parent_hwnd: 0x00ab_cdef,
            bounds: ViewportBounds { x: 10, y: 20, width: 640, height: 480 },
            visible: false,
            clip_height: Some(300),
            holes: vec![[10, 20, 200, 300], [400, 20, 50, 60]],
            drop_point: Some([320, 240]),
        };
        let json = serde_json::to_value(&attach).unwrap();
        assert_eq!(serde_json::from_value::<ViewportAttach>(json).unwrap(), attach);

        let poll = EditorPoll {
            selected: Some(4_294_966_830),
            transform_edits: vec![TransformEdit {
                entity: 7,
                before: TransformData { translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] },
                after: TransformData { translation: [1.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] },
            }],
            ..EditorPoll::default()
        };
        let json = serde_json::to_string(&poll).unwrap();
        assert_eq!(serde_json::from_str::<EditorPoll>(&json).unwrap(), poll);
    }
}
