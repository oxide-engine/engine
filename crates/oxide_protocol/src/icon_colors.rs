//! The colours of the actor icons, by family
//! classes: the same in the editor (Add menu, Outliner, Reference Viewer) and in
//! the icons the game draws over the viewport. The icons are one-colour masks:
//! these colours tint them, so they are light enough for the dark theme.

/// Actors made to be used many times (`docs/actors.md`): the blue of the Content
/// Browser, of the names in the Outliner and of their window.
pub const ACTOR: u32 = 0x4f7dff;

/// An object with nothing in it: neutral.
pub const EMPTY: u32 = 0x8c8c8c;
/// An empty actor with children.
pub const GROUP: u32 = 0xa89a7a;

/// Shapes and meshes (Cube, Sphere, Plane, Cylinder, Capsule, the physics
/// shapes, models): clay orange.
pub const MESH: u32 = 0xeba062;
/// A decal: a picture laid on meshes, a darker clay.
pub const DECAL: u32 = 0xd2875a;
/// An animated character: teal.
pub const ANIMATED: u32 = 0x4fc3a1;
/// A level placed in another one.
pub const SCENE: u32 = 0xd9cc8a;

/// Lights: warm yellow (the viewport icon of a light takes the light's colour).
pub const LIGHT: u32 = 0xf5cf4f;
/// Cameras and camera rigs: white, like a lens.
pub const CAMERA: u32 = 0xe6e9ee;
/// Where the player starts: green.
pub const PLAYER_START: u32 = 0x7fd08a;

/// The AI: teams, senses, queries: rose.
pub const AI: u32 = 0xf28ba8;

/// Sky, fog, reflection probes and Render Settings: the blue family.
pub const SKY: u32 = 0x6fb8f2;
pub const FOG: u32 = 0xa3c6e6;
pub const REFLECTION_PROBE: u32 = 0x5fcff0;
pub const RENDER_SETTINGS: u32 = 0x8ea6f7;
/// Zones, which change those values by place.
pub const ZONE: u32 = 0x7fdccf;
/// Water: oceans, lakes, rivers, Flow domains and their sources.
pub const WATER: u32 = 0x3d97e8;
/// The landscape: green.
pub const TERRAIN: u32 = 0x8cc86a;

/// What a graph places: lime, near the green of the landscape it stands on.
pub const PROCEDURAL: u32 = 0xc5d85a;

/// Sound, particles and splats: the violet family.
pub const AUDIO: u32 = 0xa98bf5;
pub const PARTICLES: u32 = 0xd98af0;
pub const SPLAT: u32 = 0xe58ac3;

/// The game's UI: cyan.
pub const UI: u32 = 0x4fc1c9;
/// Tarsia scripts: a lighter cyan.
pub const SCRIPT: u32 = 0x56d4dd;
/// The level's own settings.
pub const LEVEL_SETTINGS: u32 = SCENE;

/// The stage devices of the Live module (fixtures, projectors, screens,
/// lasers, laser zones): coral.
pub const LIVE: u32 = 0xff7a66;
