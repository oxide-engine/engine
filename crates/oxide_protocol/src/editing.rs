//! Messages for the editing operations on the game world: Play-In-Editor,
//! creation, copy, deletion and hierarchy of entities, default components,
//! snapping, view modes and statistics.
//!
//! Entities travel as `u64` ids (the bits of `Entity`). A group of entities
//! that is copied or deleted travels as opaque text (`data`): only the runtime
//! knows the format, and it knows how to read it back.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Parameters: [`super::PlayStart`]. Saves the scene and starts the simulation (Play).
    pub const PLAY_START: &str = "oxide.play.start";
    /// No parameters. Stops the simulation and puts the scene back as it was at Play.
    pub const PLAY_STOP: &str = "oxide.play.stop";
    /// Parameters: [`super::PlayView`]. In Play: detaches from the game camera
    /// or frees the mouse. Replies with the new state.
    pub const PLAY_VIEW: &str = "oxide.play.view";
    /// Parameters: [`super::PlayInput`]. In Play: keys, mouse and gamepad for the game,
    /// as if a player used them. Replies at once with [`super::PlayInputState`].
    pub const PLAY_INPUT: &str = "oxide.play.input";
    /// Parameters: [`super::PlayInputState`] with the `id` to ask about.
    pub const PLAY_INPUT_STATE: &str = "oxide.play.input_state";
    /// No parameters. Replies with [`super::SceneCopy`]: the scene as it is,
    /// to put it back in a new process.
    pub const SCENE_COPY: &str = "oxide.scene.copy";
    /// Parameters: [`super::SceneCopy`]. Puts the scene of the copy over the
    /// one the game has just created; replies with [`super::SceneRecovered`].
    pub const SCENE_RECOVER: &str = "oxide.scene.recover";
    /// Parameters: [`super::CameraPose`]. Puts the editor camera there.
    pub const VIEW_CAMERA: &str = "oxide.view.camera";
    /// Parameters: [`super::CameraSpeed`]. How fast the editor camera moves.
    pub const VIEW_CAMERA_SPEED: &str = "oxide.view.camera_speed";
    /// Parameters: [`super::LookThrough`]. The viewport shows what a camera of
    /// the level sees; replies with the new state.
    pub const VIEW_LOOK_THROUGH: &str = "oxide.view.look_through";
    /// No parameters. The editor camera frames the selection.
    pub const VIEW_FRAME: &str = "oxide.view.frame";
    /// Parameters: [`super::ViewHint`]. A text in the viewport that disappears by itself.
    pub const VIEW_HINT: &str = "oxide.view.hint";
    /// Parameters: [`super::CreateEntity`]. Replies with [`super::EntityList`]:
    /// the new entity, then what came with it (the sun of a sky, the camera of a player).
    pub const ENTITY_CREATE: &str = "oxide.entity.create";
    /// Parameters: [`super::EntityList`]. Replies with [`super::SerializedEntities`]:
    /// the entities and their descendants, to copy or to regenerate after a deletion.
    pub const ENTITY_SERIALIZE: &str = "oxide.entity.serialize";
    /// Parameters: [`super::SpawnEntities`]. Replies with [`super::SpawnedEntities`].
    pub const ENTITY_SPAWN: &str = "oxide.entity.spawn";
    /// Parameters: [`super::EntityList`]. Deletes the entities with their descendants and
    /// replies with [`super::SerializedEntities`] (to undo).
    pub const ENTITY_DESPAWN: &str = "oxide.entity.despawn";
    /// Parameters: [`super::Reparent`]. Replies with [`super::EntityList`]: the
    /// entities that really changed parent.
    pub const ENTITY_REPARENT: &str = "oxide.entity.reparent";
    /// Parameters: [`super::ChangeMesh`]. Replies with [`super::ChangedMeshes`]:
    /// the components that changed, to undo it.
    pub const ENTITY_CHANGE_MESH: &str = "oxide.entity.change_mesh";
    /// Parameters: [`super::ListEntities`]. Replies with [`super::ListedEntities`]: what the
    /// Outliner shows of every entity of the level.
    pub const ENTITY_LIST: &str = "oxide.entity.list";
    /// Parameters: [`super::EntityId`]. Replies with [`super::EntityAssets`].
    pub const ENTITY_ASSETS: &str = "oxide.entity.assets";
    /// No parameters. Replies with [`super::LevelAssets`]: for each entity
    /// of the level, the assets it uses (for the Reference Viewer).
    pub const LEVEL_ASSETS: &str = "oxide.level.assets";
    /// `{ "entity" }`: the editable fields of the entity's Tarsia script
    /// (`{ script, component, fields: [{ name, kind, doc, unit, range, default,
    /// value, overridden }] }`), for the Details panel.
    pub const TARSIA_FIELDS: &str = "oxide.tarsia.fields";
    /// Parameters: [`super::ComponentRef`]. Inserts the component with its
    /// default value and replies with the inserted value (JSON).
    pub const COMPONENT_ADD_DEFAULT: &str = "oxide.component.add_default";
    /// Parameters: [`super::ComponentDefaultsRequest`]. Replies with
    /// [`super::ComponentDefaults`]: the default value of each component
    /// that has one (Details compares the fields with it: Reset to Default).
    pub const COMPONENT_DEFAULTS: &str = "oxide.component.defaults";
    /// Parameters: [`super::Snap`].
    pub const GIZMO_SET_SNAP: &str = "oxide.gizmo.set_snap";
    /// Parameters: [`crate::GizmoSpace`].
    pub const GIZMO_SET_SPACE: &str = "oxide.gizmo.set_space";
    /// Parameters: [`super::ViewMode`].
    pub const VIEW_SET_MODE: &str = "oxide.view.set_mode";
    /// Parameters: [`super::ViewQuality`]. How the editor view is drawn.
    pub const VIEW_QUALITY: &str = "oxide.view.quality";
    /// Parameters: [`super::ShowFlags`]. Visual aids of the editor in the viewport.
    pub const VIEW_SET_SHOW: &str = "oxide.view.set_show";
    /// No parameters. Replies with [`super::Stats`].
    pub const STATS: &str = "oxide.stats";
    /// Parameters: [`super::SpawnAsset`]. Creates an instance of an asset of the
    /// project (the scene of a glTF) and replies with [`super::EntityId`].
    pub const ASSET_SPAWN: &str = "oxide.asset.spawn";
    /// Parameters: [`super::ReloadAssets`]. Re-reads the manifest of the processed
    /// assets and reloads the given ones; replies with [`super::ReloadedAssets`].
    pub const ASSET_RELOAD: &str = "oxide.asset.reload";
    /// Parameters: [`super::EntityId`]. Replies with [`super::EntityBounds`]
    /// (or null without meshes): the box around the entity, its children and
    /// its parts, in its own axes (Edit Pivot presets).
    pub const ENTITY_BOUNDS: &str = "oxide.entity.bounds";
    /// Parameters: [`super::VertexPickRequest`]. Replies with
    /// [`super::VertexPick`] or null: the mesh vertex nearest on screen to a
    /// viewport point (vertex snap).
    pub const PICK_VERTEX: &str = "oxide.pick.vertex";
}

/// A box in the axes of an entity, from its origin (its scale included).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct EntityBounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

/// A point of the viewport, in physical pixels from its corner.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VertexPickRequest {
    pub x: f32,
    pub y: f32,
    /// How far from the point a vertex is taken, in logical pixels (24 if absent).
    #[serde(default)]
    pub radius: Option<f32>,
    /// Entities whose meshes do not count (and their children and parts).
    #[serde(default)]
    pub exclude: Vec<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct VertexPick {
    /// The vertex, in the world.
    pub position: [f32; 3],
    /// The entity the mesh belongs to: the model for a mesh of a model.
    pub entity: u64,
}

/// How Play begins.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PlayStart {
    /// The level runs without a player: the view and the input stay the editor's.
    /// Possess ([`PlayView`]) brings the player in.
    pub simulate: bool,
    /// How many play. With more than one the game in the viewport hosts a match that only
    /// this machine can join, and the others are games of their own that the editor starts.
    /// 0 and 1 are the same.
    pub players: u32,
    /// X and Y of a point of the level: the players start and come back there, on the ground,
    /// turned as the camera of the editor is, and not at the Player Starts.
    pub at: Option<[f32; 2]>,
}

/// What Play answers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PlayStarted {
    /// Where the other players join; `None` when there are none.
    pub join: Option<String>,
}

/// Who looks and who receives the input during Play; absent fields stay as
/// they were.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PlayView {
    /// Editor camera, with the simulation continuing.
    pub ejected: Option<bool>,
    /// Free mouse: the camera stays the game's.
    pub mouse_released: Option<bool>,
}

/// Input for the running game, one step after the other. It comes after what
/// is still being played.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PlayInput {
    pub steps: Vec<InputStep>,
    /// First drops what is still being played and lets go of everything held.
    #[serde(default)]
    pub release: bool,
}

/// What happens to a key or a button.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Press {
    /// Down, and up after the `seconds` of the step.
    #[default]
    Tap,
    /// Down, and it stays down until an `up`, Stop or a release.
    Down,
    Up,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputStep {
    /// A key by the name of its place on the keyboard (`KeyW`, `Space`, `ArrowUp`).
    Key {
        key: String,
        #[serde(default)]
        press: Press,
        seconds: Option<f32>,
    },
    /// In this order: the pointer goes to `at`, the button goes down, the
    /// mouse moves by `by` over the `seconds`, the button comes up, the wheel turns.
    Mouse {
        /// Pixels of a picture of the window that holds the viewport.
        at: Option<[f32; 2]>,
        /// Movement in pixels, for the games that hold the mouse.
        by: Option<[f32; 2]>,
        button: Option<String>,
        #[serde(default)]
        press: Press,
        /// Lines of the wheel, right and up.
        scroll: Option<[f32; 2]>,
        seconds: Option<f32>,
    },
    /// Characters for the text field in use.
    Text { text: String },
    /// A button (`South`) or an axis (`LeftStickX`, -1..1) of a gamepad of its own.
    Gamepad {
        button: Option<String>,
        axis: Option<String>,
        value: Option<f32>,
        #[serde(default)]
        press: Press,
        seconds: Option<f32>,
    },
    Wait { seconds: f32 },
}

/// How a [`PlayInput`] is going.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PlayInputState {
    pub id: u64,
    pub done: bool,
    /// Why it ended before its time.
    pub interrupted: Option<String>,
    /// Keys and buttons still held.
    pub held: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneCopy {
    /// Runtime format, to be sent back to it as it is.
    pub data: String,
    /// The file of the level the copy belongs to, when the editor knows it:
    /// a game restored after a restart knows which level is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// The objects of the actor instances, which are not in `data`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<PartInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct SceneRecovered {
    /// Pairs `(id in the copy, new id)`.
    pub entities: Vec<(u64, u64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CameraPose {
    pub translation: [f32; 3],
    /// Quaternion xyzw.
    pub rotation: [f32; 4],
}

/// The camera the viewport looks through (`null`: back to the editor camera).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LookThrough {
    #[serde(default)]
    pub entity: Option<u64>,
}

/// Antialiasing of the editor view.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ViewAntiAliasing {
    /// That of the scene: the view looks like the game.
    #[default]
    Scene,
    Off,
    Fxaa,
    Smaa,
    Taa,
    /// Fewer pixels, and the frames before fill in the rest.
    Tsr,
    /// The same with AMD FSR 3.1.
    Fsr,
}

/// How much the editor view gives up compared to the scene.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum QualityLevel {
    Low,
    Medium,
    /// As in the game.
    #[default]
    High,
}

/// How the editor view is drawn, to work more fluidly: it does not change
/// the scene, and during Play the game is seen as it is.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ViewQuality {
    pub anti_aliasing: ViewAntiAliasing,
    pub textures: QualityLevel,
    pub shadows: QualityLevel,
    /// Global illumination, reflections, ambient occlusion, volumetric fog.
    pub effects: QualityLevel,
    /// Internal resolution, as a percentage per side, or [`AUTOMATIC`](Self::AUTOMATIC).
    pub resolution: u32,
}

impl ViewQuality {
    /// The resolution the antialiasing wants: that of the game with TSR and FSR, every pixel with
    /// those that cannot rebuild them.
    pub const AUTOMATIC: u32 = 0;
    pub const RESOLUTIONS: [u32; 4] = [Self::AUTOMATIC, 50, 75, 100];

    /// An unexpected resolution goes back to the automatic one.
    pub fn sanitized(mut self) -> Self {
        if !Self::RESOLUTIONS.contains(&self.resolution) {
            self.resolution = Self::AUTOMATIC;
        }
        self
    }

    /// With another antialiasing. TSR, FSR and that of the game bring their resolution with them.
    pub fn with_anti_aliasing(mut self, wanted: ViewAntiAliasing) -> Self {
        self.anti_aliasing = wanted;
        if matches!(wanted, ViewAntiAliasing::Tsr | ViewAntiAliasing::Fsr | ViewAntiAliasing::Scene) {
            self.resolution = Self::AUTOMATIC;
        }
        self
    }
}

impl Default for ViewQuality {
    fn default() -> Self {
        Self {
            anti_aliasing: ViewAntiAliasing::default(),
            textures: QualityLevel::default(),
            shadows: QualityLevel::default(),
            effects: QualityLevel::default(),
            resolution: Self::AUTOMATIC,
        }
    }
}

/// Speed of the editor camera, in metres per second.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CameraSpeed {
    pub speed: f32,
}

impl CameraSpeed {
    pub const MIN: f32 = 0.5;
    pub const MAX: f32 = 200.0;
    pub const DEFAULT: f32 = 5.0;

    /// Within the limits; a value that is not a number goes back to the default.
    pub fn clamp(speed: f32) -> f32 {
        if speed.is_finite() { speed.clamp(Self::MIN, Self::MAX) } else { Self::DEFAULT }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ViewHint {
    pub text: String,
}

/// What the editor draws over the scene (Show menu of the viewport).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ShowFlags {
    pub grid: bool,
    /// The transform gizmo on the selection (and the handles of radii).
    pub gizmos: bool,
    /// The skeleton of animated entities.
    pub skeletons: bool,
    /// Of the characters with motion matching: the way they want and the one of the clip.
    pub motion_paths: bool,
    /// The icons of the actors that have no mesh (lights, cameras, sounds…).
    pub icons: bool,
    /// Game View (G): the scene as the game shows it, without
    /// actor icons, grid, selection outline and radii.
    pub game_view: bool,
    /// A faint outline of every zone, not only of the selected ones.
    pub zones: bool,
    /// The outline of what has a size but nothing to see: triggers, fog
    /// volumes, reflection probes. The selected ones always show theirs.
    pub volumes: bool,
    /// The weight of the zones painted over the ground, one colour per zone.
    pub zone_weights: bool,
    /// The outline around the selected meshes, and the highlight of the
    /// mesh under the cursor when `selection.hover` is on.
    pub outline: bool,
    /// The attenuation radii of every sound emitter, faint; the selected
    /// emitters always show theirs.
    pub audio_radii: bool,
    /// Colours every Flow water domain by its simulation cost (green cheap,
    /// yellow moderate, red heavy).
    pub water_cost: bool,
    /// Of the agents: what they see and what hides the others.
    pub ai_sight: bool,
    /// The last known places of who they do not see, and how they know.
    pub ai_memory: bool,
    /// The noises, when they are made.
    pub ai_noises: bool,
    /// The candidates of the last queries, coloured by score.
    pub ai_queries: bool,
    /// The four above for every agent, not only for the selected ones.
    pub ai_all: bool,
    /// The style of the selection outline.
    pub selection: SelectionStyle,
}

impl Default for ShowFlags {
    fn default() -> Self {
        Self {
            grid: true,
            gizmos: true,
            skeletons: false,
            motion_paths: false,
            icons: true,
            game_view: false,
            outline: true,
            audio_radii: false,
            water_cost: false,
            ai_sight: false,
            ai_memory: false,
            ai_noises: false,
            ai_queries: false,
            ai_all: false,
            zones: false,
            volumes: true,
            zone_weights: false,
            selection: SelectionStyle::default(),
        }
    }
}

/// How the selection outline is drawn (editor preferences).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SelectionStyle {
    /// sRGB colour of the main selection; the other selected meshes take a
    /// dimmer shade of it.
    pub color: [f32; 3],
    /// Width of the outline in logical pixels.
    pub width: f32,
    /// Highlight the mesh under the cursor (a ray every time the mouse
    /// moves): off by default, it costs on heavy levels.
    pub hover: bool,
}

impl SelectionStyle {
    pub const MIN_WIDTH: f32 = 1.0;
    pub const MAX_WIDTH: f32 = 5.0;

    /// The width inside its range, the colour inside 0..1.
    pub fn sanitized(self) -> Self {
        let width = if self.width.is_finite() { self.width.clamp(Self::MIN_WIDTH, Self::MAX_WIDTH) } else { Self::default().width };
        let color = self.color.map(|channel| if channel.is_finite() { channel.clamp(0.0, 1.0) } else { 1.0 });
        Self { color, width, hover: self.hover }
    }
}

impl Default for SelectionStyle {
    fn default() -> Self {
        // A warm orange.
        Self { color: [1.0, 0.56, 0.12], width: 2.0, hover: false }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum EntityKind {
    Empty,
    Cube,
    Sphere,
    Plane,
    Cylinder,
    Capsule,
    /// A cube that falls and is pushed (dynamic `RigidBody` with its collider).
    PhysicsCube,
    /// A ball that falls, rolls and is pushed (dynamic `RigidBody` with its collider).
    PhysicsSphere,
    DirectionalLight,
    PointLight,
    SpotLight,
    Camera,
    /// A rail (`Spline`) with a camera that travels on it (`CameraRail`).
    CameraRail,
    /// A player seen from behind (`ThirdPersonController`), and its camera.
    ThirdPersonPlayer,
    /// A player seen through its eyes (`FirstPersonController`), and its camera.
    FirstPersonPlayer,
    /// Where the player starts (`PlayerStart`), and the actor it is made from.
    PlayerStart,
    /// Global rendering settings (post-processing, sky, fog).
    RenderSettings,
    /// Volumetric fog box.
    FogVolume,
    /// Reflection probe (volume with cubemap, baked).
    ReflectionProbe,
    /// Decal projected onto surfaces.
    Decal,
    /// A decal drawn in the virtual texture of the terrain (`Decal` of the kind `Ground`).
    GroundDecal,
    /// A path on the terrain along a spline (`LandscapeSpline`).
    LandscapePath,
    /// What a graph places in an area (`ProceduralContent`).
    Procedural,
    /// Sound source (`AudioEmitter`), spatial.
    AudioEmitter,
    /// Particle effect.
    ParticleEffect,
    /// Root of the in-game UI (`UiRoot`): an `.oxui` document in the scene.
    UiRoot,
    /// Terrain to sculpt (`Terrain`), with its `.oxterrain`.
    Terrain,
    /// The sky of the level (`Sky`): time of day, sun and weather.
    Sky,
    /// A zone shaped as a sphere (`ZoneSphere`): changes values of the level
    /// around a point, fading with distance.
    ZoneSphere,
    /// A zone shaped as a region of the ground (`ZoneRegion`): the inside of
    /// an outline drawn as a closed spline, fading inwards from it.
    ZoneRegion,
    /// An ocean (`WaterBody`): unbounded water with waves, at its height.
    Ocean,
    /// A lake (`WaterBody`): water inside a closed spline.
    Lake,
    /// A river (`WaterBody`): water along an open spline, flowing.
    River,
    /// A Flow domain (`FlowDomain`): real shallow water over the level.
    FlowDomain,
    /// A Flow source (`FlowModifier`): adds water to the domains it is in.
    FlowSource,
    /// A Flow drain (`FlowModifier`): removes water.
    FlowDrain,
    /// Live stage: a DMX light (`Fixture`) with its channel profile.
    Fixture,
    /// Live stage: a video projector that projects a texture on the stage.
    Projector,
    /// Live stage: a surface that shows a texture (LED wall, monitor).
    Screen,
    /// Live stage: a simulated laser projector (`LaserProjector`).
    Laser,
    /// Live stage: a zone where laser beams are cut or limited (`LaserZone`).
    LaserZone,
    /// A Gaussian splat (`GaussianSplat`), from a `.ply` or `.spz`.
    GaussianSplat,
    /// The settings of the level (`LevelMusic`, and the level patches of
    /// the Live module): shown as Level Settings, not in the Outliner.
    LevelSettings,
    /// The settings of a large world (`LargeWorld`): with them only what is around the player
    /// is loaded. Shown in the Large World panel, not in the Outliner.
    LargeWorld,
}

impl EntityKind {
    pub const ALL: [EntityKind; 44] = [
        Self::Empty,
        Self::Cube,
        Self::Sphere,
        Self::Plane,
        Self::Cylinder,
        Self::Capsule,
        Self::PhysicsCube,
        Self::PhysicsSphere,
        Self::DirectionalLight,
        Self::PointLight,
        Self::SpotLight,
        Self::Camera,
        Self::CameraRail,
        Self::ThirdPersonPlayer,
        Self::FirstPersonPlayer,
        Self::PlayerStart,
        Self::RenderSettings,
        Self::FogVolume,
        Self::ReflectionProbe,
        Self::Decal,
        Self::GroundDecal,
        Self::LandscapePath,
        Self::Procedural,
        Self::AudioEmitter,
        Self::ParticleEffect,
        Self::UiRoot,
        Self::Terrain,
        Self::Sky,
        Self::ZoneSphere,
        Self::ZoneRegion,
        Self::Ocean,
        Self::Lake,
        Self::River,
        Self::FlowDomain,
        Self::FlowSource,
        Self::FlowDrain,
        Self::Fixture,
        Self::Projector,
        Self::Screen,
        Self::Laser,
        Self::LaserZone,
        Self::GaussianSplat,
        Self::LevelSettings,
        Self::LargeWorld,
    ];

    /// The English name, also used as the name of the new entity.
    pub fn label(self) -> &'static str {
        match self {
            Self::Empty => "Empty",
            Self::Cube => "Cube",
            Self::Sphere => "Sphere",
            Self::Plane => "Plane",
            Self::Cylinder => "Cylinder",
            Self::Capsule => "Capsule",
            Self::PhysicsCube => "Physics Cube",
            Self::PhysicsSphere => "Physics Sphere",
            Self::DirectionalLight => "Directional Light",
            Self::PointLight => "Point Light",
            Self::SpotLight => "Spot Light",
            Self::Camera => "Camera",
            Self::CameraRail => "Camera Rail",
            Self::ThirdPersonPlayer => "Third Person Player",
            Self::FirstPersonPlayer => "First Person Player",
            Self::PlayerStart => "Player Start",
            Self::RenderSettings => "Render Settings",
            Self::FogVolume => "Fog Volume",
            Self::ReflectionProbe => "Reflection Probe",
            Self::Decal => "Decal",
            Self::GroundDecal => "Ground Decal",
            Self::LandscapePath => "Landscape Path",
            Self::Procedural => "Procedural Content",
            Self::AudioEmitter => "Audio Emitter",
            Self::ParticleEffect => "Particle Effect",
            Self::UiRoot => "UI Root",
            Self::Terrain => "Terrain",
            Self::Sky => "Sky",
            Self::ZoneSphere => "Sphere Zone",
            Self::ZoneRegion => "Region Zone",
            Self::Ocean => "Ocean",
            Self::Lake => "Lake",
            Self::River => "River",
            Self::FlowDomain => "Flow Domain",
            Self::FlowSource => "Flow Source",
            Self::FlowDrain => "Flow Drain",
            Self::Fixture => "Fixture",
            Self::Projector => "Projector",
            Self::Screen => "Screen",
            Self::Laser => "Laser",
            Self::LaserZone => "Laser Zone",
            Self::GaussianSplat => "Gaussian Splat",
            Self::LevelSettings => "Level Settings",
            Self::LargeWorld => "Large World",
        }
    }

    /// Short name for the command line (`cube`, `point_light`...).
    pub fn key(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Cube => "cube",
            Self::Sphere => "sphere",
            Self::Plane => "plane",
            Self::Cylinder => "cylinder",
            Self::Capsule => "capsule",
            Self::PhysicsCube => "physics_cube",
            Self::PhysicsSphere => "physics_sphere",
            Self::DirectionalLight => "directional_light",
            Self::PointLight => "point_light",
            Self::SpotLight => "spot_light",
            Self::Camera => "camera",
            Self::CameraRail => "camera_rail",
            Self::ThirdPersonPlayer => "third_person_player",
            Self::FirstPersonPlayer => "first_person_player",
            Self::PlayerStart => "player_start",
            Self::RenderSettings => "render_settings",
            Self::FogVolume => "fog_volume",
            Self::ReflectionProbe => "reflection_probe",
            Self::Decal => "decal",
            Self::GroundDecal => "ground_decal",
            Self::LandscapePath => "landscape_path",
            Self::Procedural => "procedural",
            Self::AudioEmitter => "audio_emitter",
            Self::ParticleEffect => "particle_effect",
            Self::UiRoot => "ui_root",
            Self::Terrain => "terrain",
            Self::Sky => "sky",
            Self::ZoneSphere => "zone_sphere",
            Self::ZoneRegion => "zone_region",
            Self::Ocean => "ocean",
            Self::Lake => "lake",
            Self::River => "river",
            Self::FlowDomain => "flow_domain",
            Self::FlowSource => "flow_source",
            Self::FlowDrain => "flow_drain",
            Self::Fixture => "fixture",
            Self::Projector => "projector",
            Self::Screen => "screen",
            Self::Laser => "laser",
            Self::LaserZone => "laser_zone",
            Self::GaussianSplat => "gaussian_splat",
            Self::LevelSettings => "level_settings",
            Self::LargeWorld => "large_world",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CreateEntity {
    pub kind: EntityKind,
    /// Parent; without it, the entity is a root in front of the editor camera.
    #[serde(default)]
    pub parent: Option<u64>,
    /// Where, in the axes of the parent; without it, at the parent or in front of the camera.
    #[serde(default)]
    pub position: Option<[f32; 3]>,
    /// A point of the viewport, from 0 to 1 (top left = 0, 0): the object rests on
    /// what is seen there, or on the plane at height 0. `position` comes first.
    #[serde(default)]
    pub viewport: Option<[f32; 2]>,
    /// X and Y of a point of the level, in metres: it rests on the landscape there, or on the
    /// plane at height 0. The other two come first.
    #[serde(default)]
    pub ground: Option<[f32; 2]>,
}

/// The shapes an object can take with Change Mesh.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Primitive {
    Cube,
    Sphere,
    Plane,
    Cylinder,
    Capsule,
}

impl Primitive {
    pub const ALL: [Self; 5] = [Self::Cube, Self::Sphere, Self::Plane, Self::Cylinder, Self::Capsule];

    /// The name in the control API.
    pub fn key(self) -> &'static str {
        match self {
            Self::Cube => "cube",
            Self::Sphere => "sphere",
            Self::Plane => "plane",
            Self::Cylinder => "cylinder",
            Self::Capsule => "capsule",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|primitive| primitive.key() == key)
    }
}

/// What the objects show from now on.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MeshTarget {
    /// A basic shape, as large as the one it replaces.
    Primitive(Primitive),
    /// A model of the Content (`.gltf`, `.glb`).
    Model(String),
    /// The mesh of another object of the level.
    Entity(u64),
}

/// Another mesh for these entities, which stay the same: place, name, children,
/// components. Those without a mesh are left alone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChangeMesh {
    pub entities: Vec<u64>,
    pub to: MeshTarget,
}

/// A component written, added (`before` missing) or removed (`after` missing).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ComponentChange {
    pub entity: u64,
    /// Type path of the component.
    pub component: String,
    pub before: Option<serde_json::Value>,
    pub after: Option<serde_json::Value>,
}

/// In the order in which they were made.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ChangedMeshes {
    pub changes: Vec<ComponentChange>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct EntityId {
    pub entity: u64,
}

/// The assets in the Content that an entity uses (model, materials, textures).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct EntityAssets {
    pub assets: Vec<String>,
}

/// The assets used by the entities of the level. Besides the handles there are
/// the texts of the components that have the shape of a path (`ai/hunter.ox`):
/// the editor keeps only those that really are assets of the project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct LevelAssets {
    pub entities: Vec<LevelEntityAssets>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct LevelEntityAssets {
    pub entity: u64,
    pub name: String,
    pub assets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct EntityList {
    pub entities: Vec<u64>,
}

/// What to say of the entities of the level, besides their names and parents.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListEntities {
    /// Types of components: which of them each entity has.
    pub has: Vec<String>,
    /// Words to read: the type of a component and one of its fields, a text. Without a field
    /// it is the name of the variant of an enum.
    pub read: Vec<(String, String)>,
}

/// The entities of the level. Thousands have the same components and the same words.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListedEntities {
    /// The lists of components, as places in [`ListEntities::has`].
    pub kinds: Vec<Vec<u32>>,
    pub words: Vec<String>,
    pub entities: Vec<ListedEntity>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListedEntity {
    #[serde(rename = "e")]
    pub entity: u64,
    #[serde(rename = "n", default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u64>,
    /// Its list among [`ListedEntities::kinds`].
    #[serde(rename = "k")]
    pub kind: u32,
    /// For each of [`ListEntities::read`] its place in [`ListedEntities::words`]. Empty: none.
    #[serde(rename = "w", default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<Option<u32>>,
}

/// A root of a serialized group and the parent it had.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct RootInfo {
    pub entity: u64,
    pub parent: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SerializedEntities {
    /// Runtime format, to be sent back to it as it is.
    pub data: String,
    /// The roots, in the order of the data, with their parent.
    pub roots: Vec<RootInfo>,
    /// The objects of the actor instances: they are not in the data (the
    /// instance makes them again), but undo names them.
    #[serde(default)]
    pub parts: Vec<PartInfo>,
}

impl From<&SerializedEntities> for SpawnEntities {
    /// The same entities again, where they were.
    fn from(group: &SerializedEntities) -> Self {
        Self { data: group.data.clone(), roots: group.roots.clone(), parts: group.parts.clone(), offset: None }
    }
}

/// An object of an actor instance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PartInfo {
    pub instance: u64,
    /// Which object of the actor.
    pub object: String,
    pub entity: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpawnEntities {
    pub data: String,
    /// For each root (id in the data) the parent to give it; a root not
    /// listed or with a parent that no longer exists stays without a parent.
    #[serde(default)]
    pub roots: Vec<RootInfo>,
    /// The [`SerializedEntities::parts`] of the group: the reply tells their new ids too.
    #[serde(default)]
    pub parts: Vec<PartInfo>,
    /// Displacement of the roots in the world (to paste next to the original).
    #[serde(default)]
    pub offset: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct SpawnedEntities {
    /// Pairs `(id in the data, new id)` for the roots, in the order of the data.
    pub roots: Vec<(u64, u64)>,
    /// The same pairs for all the entities created (roots and descendants).
    pub all: Vec<(u64, u64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reparent {
    pub entities: Vec<u64>,
    /// `None` to make them roots.
    pub parent: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComponentRef {
    pub entity: u64,
    /// Full name of the type.
    pub component: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ComponentDefaultsRequest {
    /// Full names of the types.
    pub components: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ComponentDefaults {
    /// Default value by full type name, in the form `world.get_components`
    /// serves the components. Types without a default are left out.
    pub defaults: std::collections::BTreeMap<String, serde_json::Value>,
}

/// Snapping steps; `None` turns it off.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct Snap {
    /// Metres.
    pub translate: Option<f32>,
    /// Degrees.
    pub rotate: Option<f32>,
    /// Scale step.
    pub scale: Option<f32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    Lit,
    Unlit,
    Wireframe,
    /// A renderer visualizer (intermediate buffers of Patina, Facet, …).
    Visualize(crate::visualization::Visualization),
}

impl ViewMode {
    /// The name used by the control API: `lit`, `unlit`, `wireframe` or the id of the visualizer.
    pub fn name(self) -> &'static str {
        match self {
            ViewMode::Lit => "lit",
            ViewMode::Unlit => "unlit",
            ViewMode::Wireframe => "wireframe",
            ViewMode::Visualize(mode) => mode.id(),
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "lit" => Some(ViewMode::Lit),
            "unlit" => Some(ViewMode::Unlit),
            "wireframe" => Some(ViewMode::Wireframe),
            other => crate::visualization::Visualization::from_id(other).map(ViewMode::Visualize),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct Stats {
    pub fps: Option<f64>,
    /// Milliseconds.
    pub frame_time: Option<f64>,
    pub entities: u64,
    /// Draw calls of the last frame, if the renderer exposes them.
    pub draw_calls: Option<u64>,
}

/// An asset of the project to put in the scene.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpawnAsset {
    /// Logical path in `Content` (`props/chair.gltf`).
    pub path: String,
    /// Point of the viewport where it was dropped, from 0 to 1 (top
    /// left = 0, 0): the instance goes where the ray from the editor camera
    /// meets the scene or the plane at height 0.
    #[serde(default)]
    pub viewport: Option<[f32; 2]>,
    /// Position in the world; takes precedence over `viewport`. Without
    /// either, in front of the editor camera.
    #[serde(default)]
    pub position: Option<[f32; 3]>,
    /// X and Y in the world: on the landscape there, or on the plane at height 0. The other two
    /// come first.
    #[serde(default)]
    pub ground: Option<[f32; 2]>,
    /// Name of the entity; by default the file name without extension.
    #[serde(default)]
    pub name: Option<String>,
    /// An object of an actor open in its window: the asset goes in the actor, and
    /// `position` is in its axes.
    #[serde(default)]
    pub parent: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ReloadAssets {
    /// Logical paths that changed.
    pub paths: Vec<String>,
    /// Assets with a new path, as (from, to): the open level, saved or not,
    /// names the new ones from now on.
    #[serde(default)]
    pub moved: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ReloadedAssets {
    /// Paths the game had loaded and has reloaded.
    pub reloaded: Vec<String>,
    /// `true` if the manifest of the processed assets was re-read (development).
    pub manifest: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_kinds_have_unique_keys() {
        for kind in EntityKind::ALL {
            assert_eq!(EntityKind::from_key(kind.key()), Some(kind));
        }
    }

    #[test]
    fn spawn_defaults() {
        let spawn: SpawnEntities = serde_json::from_str(r#"{ "data": "x" }"#).unwrap();
        assert!(spawn.roots.is_empty());
        assert_eq!(spawn.offset, None);
    }
}
