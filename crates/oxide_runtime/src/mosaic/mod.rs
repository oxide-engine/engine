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
pub(crate) mod hung;
#[cfg(feature = "net")]
pub(crate) mod names;
#[cfg(feature = "net")]
pub(crate) mod online;
mod pace;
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

/// What a component like these is on belongs to the whole level: who plays, what lights it,
/// what is as large as the world or changes how all of it looks.
fn of_the_level() -> &'static bevy::platform::collections::HashSet<&'static str> {
    use bevy::platform::sync::OnceLock;
    use bevy::reflect::TypePath;
    static PATHS: OnceLock<bevy::platform::collections::HashSet<&'static str>> = OnceLock::new();
    // The paths are asked of the types: some of them are not where the module would say.
    macro_rules! paths {
        ($($(#[$when:meta])* $type:ty,)*) => { [$($(#[$when])* <$type as TypePath>::type_path(),)*] };
    }
    PATHS.get_or_init(|| {
        paths![
            LargeWorld,
            AlwaysLoaded,
            StreamingSource,
            Camera2d,
            Camera3d,
            DirectionalLight,
            #[cfg(feature = "render")]
            oxide_render::settings::RenderSettings,
            #[cfg(feature = "render")]
            oxide_render::sky::Sky,
            #[cfg(feature = "render")]
            oxide_render::zones::ZoneRegion,
            #[cfg(feature = "render")]
            oxide_render::zones::ZoneSphere,
            #[cfg(feature = "terrain")]
            oxide_terrain::Terrain,
            #[cfg(feature = "terrain")]
            oxide_terrain::LandscapeSpline,
            // What it makes comes by itself, around who looks.
            #[cfg(feature = "terrain")]
            crate::procedural::ProceduralContent,
            #[cfg(feature = "water")]
            oxide_water::WaterBody,
            #[cfg(feature = "water")]
            oxide_water::FlowDomain,
            #[cfg(feature = "water")]
            oxide_water::FlowModifier,
            #[cfg(feature = "gameplay")]
            oxide_gameplay::camera_rail::CameraRail,
            #[cfg(feature = "gameplay")]
            oxide_gameplay::character::FirstPersonController,
            #[cfg(feature = "gameplay")]
            oxide_gameplay::character::ThirdPersonController,
            #[cfg(feature = "gameplay")]
            oxide_gameplay::flow::PlayerStart,
            #[cfg(feature = "gameplay")]
            oxide_gameplay::nav::NavMeshSettings,
            #[cfg(feature = "audio")]
            oxide_audio::LevelMusic,
            #[cfg(feature = "live")]
            oxide_live::LevelPatches,
            #[cfg(feature = "ui")]
            oxide_ui::UiRoot,
        ]
        .into_iter()
        .collect()
    })
}

/// Whether an object with a component of this type is always loaded, and with it all the
/// hierarchy it is in.
pub fn belongs_to_the_level(type_path: &str) -> bool {
    of_the_level().contains(type_path)
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<LargeWorld>().register_type::<AlwaysLoaded>().register_type::<StreamingSource>();
    stream::plugin(app);
}
