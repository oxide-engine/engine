//! Terrain and foliage of Oxide Engine. See `docs/terrain.md`.

mod collision;
pub mod core;
pub mod foliage;
mod gi;
mod horizon;
pub mod query;
pub mod remote;
pub mod render;
pub mod store;
pub mod tool;
mod virtual_texture;

pub use query::{TerrainPoint, TerrainQuery};
pub use render::{TerrainChunk, TerrainSystems};
pub use remote::{TerrainContent, register_methods};
/// The requests of [`TerrainQuery`].
pub use oxide_protocol::terrain::{TerrainArea, TerrainScatter};
pub use store::{Terrain, TerrainAsset, Terrains};

use bevy::camera::visibility::VisibilitySystems;
use bevy::prelude::*;

pub struct OxideTerrainPlugin;

impl Plugin for OxideTerrainPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Terrain>()
            .init_asset::<TerrainAsset>()
            .init_asset_loader::<store::TerrainLoader>()
            .init_resource::<Terrains>()
            .configure_sets(
                PostUpdate,
                (TerrainSystems::Begin, TerrainSystems::Follow, TerrainSystems::Render)
                    .chain()
                    .after(TransformSystems::Propagate)
                    .after(VisibilitySystems::VisibilityPropagate)
                    .before(VisibilitySystems::CalculateBounds)
                    .before(VisibilitySystems::CheckVisibility),
            )
            .add_systems(PreUpdate, store::load_terrains)
            .add_systems(PostUpdate, store::begin_frame.in_set(TerrainSystems::Begin))
            .init_resource::<collision::TerrainColliders>()
            .add_systems(PostUpdate, collision::update_colliders.in_set(TerrainSystems::Follow))
            .init_resource::<gi::TerrainProxies>()
            .add_systems(PostUpdate, gi::update_proxies.after(TerrainSystems::Render))
            .init_resource::<horizon::TerrainHorizons>()
            .add_systems(PostUpdate, horizon::update_horizons.after(TerrainSystems::Render))
            .add_plugins((render::TerrainRenderPlugin, virtual_texture::VirtualTexturePlugin, foliage::plugin, tool::plugin));
    }
}

/// The types hot-restart keeps: the terrain is scene data.
pub fn persistent_type_paths() -> [&'static str; 1] {
    [<Terrain as bevy::reflect::TypePath>::type_path()]
}
