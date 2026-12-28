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
pub mod writers;

pub use query::{TerrainPoint, TerrainQuery};
pub use render::{TerrainChunk, TerrainSystems};
pub use remote::{TerrainContent, register_methods};
/// The requests of [`TerrainQuery`].
pub use oxide_protocol::terrain::{TerrainArea, TerrainScatter};
pub use store::{Terrain, TerrainAsset, Terrains};
pub use writers::{DrawInVirtualTexture, LandscapeSpline};

use bevy::prelude::*;

pub struct OxideTerrainPlugin;

impl Plugin for OxideTerrainPlugin {
    fn build(&self, app: &mut App) {
        render::order_systems(app);
        app.register_type::<Terrain>()
            .init_asset::<TerrainAsset>()
            .init_asset_loader::<store::TerrainLoader>()
            .init_resource::<Terrains>()
            .add_systems(PreUpdate, store::load_terrains)
            .add_systems(PostUpdate, store::begin_frame.in_set(TerrainSystems::Begin))
            .init_resource::<collision::TerrainColliders>()
            .add_systems(PostUpdate, collision::update_colliders.in_set(TerrainSystems::Follow))
            .init_resource::<gi::TerrainProxies>()
            .add_systems(PostUpdate, gi::update_proxies.in_set(TerrainSystems::Around))
            .init_resource::<horizon::TerrainHorizons>()
            .add_systems(PostUpdate, horizon::update_horizons.in_set(TerrainSystems::Around))
            .add_plugins((render::TerrainRenderPlugin, virtual_texture::VirtualTexturePlugin, foliage::plugin, tool::plugin, writers::plugin));
    }
}

/// The types hot-restart keeps: the terrain, and what is drawn in it, are scene data.
pub fn persistent_type_paths() -> [&'static str; 3] {
    use bevy::reflect::TypePath;
    [Terrain::type_path(), LandscapeSpline::type_path(), DrawInVirtualTexture::type_path()]
}
