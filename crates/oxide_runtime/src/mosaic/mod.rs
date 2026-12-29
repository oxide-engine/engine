//! Large World: a level of kilometres, of which only what is near who plays it or edits it is
//! in the game (`docs/large-worlds.md`). The name of the system is Mosaic.
//!
//! - **Which level is one**: the one with a [`LargeWorld`] among its objects. Its other
//!   objects are in files of their own, one for each square of the world ([`level`]).
//! - **What is always there**: what belongs to the whole of it ([`belongs_to_the_level`]), and
//!   what the user marks [`AlwaysLoaded`]. Everything else comes and goes with the cell it
//!   stands in ([`stream`]), and nothing but a distance decides when.
//! - **An object is the same entity** for as long as the level is open, also when it is not
//!   loaded: the entity is then empty and [`Away`]. Who refers to it does not have to know.

#[cfg(feature = "render")]
pub(crate) mod far;
#[cfg(feature = "gameplay")]
mod ground;
pub(crate) mod level;
pub(crate) mod methods;
#[cfg(feature = "net")]
pub(crate) mod names;
pub(crate) mod stream;
#[cfg(test)]
mod tests;

use bevy::prelude::*;

pub use level::Mosaic;
/// Of an object that is not loaded there is only its number ([`crate::numbers::LevelObject`]).
pub use oxide_remote::Away;
pub use stream::MosaicSystems;

/// The level is a large world: this is how it is loaded and how it is written.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct LargeWorld {
    /// How far around every player and camera the world is loaded, in metres.
    pub loading_range: f32,
    /// How many seconds of its way a player who moves fast finds loaded already.
    pub look_ahead: f32,
    /// The side of the squares that are loaded at once, in metres (a power of two, from 32).
    pub cell_size: f32,
    /// The side of the square of the world that each file of the level holds, in metres (a
    /// power of two, from 32).
    pub tile_size: f32,
}

impl Default for LargeWorld {
    fn default() -> Self {
        Self { loading_range: 256.0, look_ahead: 1.5, cell_size: 64.0, tile_size: 256.0 }
    }
}

/// The object is there however far everybody is.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct AlwaysLoaded;

/// The world is loaded around this too: a camera that films from afar, a place where the
/// player is about to appear.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct StreamingSource {
    /// Metres; 0 for the range of the level.
    pub range: f32,
}

impl Default for StreamingSource {
    fn default() -> Self {
        Self { range: 0.0 }
    }
}

pub(crate) const LARGE_WORLD: &str = "oxide_runtime::mosaic::LargeWorld";
pub(crate) const ALWAYS_LOADED: &str = "oxide_runtime::mosaic::AlwaysLoaded";

/// What a component like these is on belongs to the whole level: who plays, what lights it,
/// what is as large as the world or changes how all of it looks.
const OF_THE_LEVEL: &[&str] = &[
    LARGE_WORLD,
    ALWAYS_LOADED,
    "oxide_runtime::mosaic::StreamingSource",
    "bevy_camera::components::Camera2d",
    "bevy_camera::components::Camera3d",
    "bevy_light::directional_light::DirectionalLight",
    "oxide_render::settings::RenderSettings",
    "oxide_render::sky::Sky",
    "oxide_terrain::store::Terrain",
    "oxide_terrain::writers::LandscapeSpline",
    "oxide_water::body::WaterBody",
    "oxide_water::flow::FlowDomain",
    "oxide_water::flow::FlowModifier",
    "oxide_zones::ZoneRegion",
    "oxide_zones::ZoneSphere",
    "oxide_gameplay::camera_rail::CameraRail",
    "oxide_gameplay::character::FirstPersonController",
    "oxide_gameplay::character::ThirdPersonController",
    "oxide_gameplay::flow::PlayerStart",
    "oxide_gameplay::nav::NavMeshSettings",
    "oxide_audio::music::LevelMusic",
    "oxide_live::patches::LevelPatches",
    "oxide_ui::root::UiRoot",
];

/// Whether an object with a component of this type is always loaded, and with it all the
/// hierarchy it is in.
pub fn belongs_to_the_level(type_path: &str) -> bool {
    OF_THE_LEVEL.contains(&type_path)
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<LargeWorld>().register_type::<AlwaysLoaded>().register_type::<StreamingSource>();
    stream::plugin(app);
}
