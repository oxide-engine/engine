//! Terreno e foliage di Oxide Engine. Vedi `docs/terrain.md`.

mod collision;
pub mod core;
pub mod render;
pub mod store;

pub use render::{TerrainChunk, TerrainSystems};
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
            .add_plugins(render::TerrainRenderPlugin);
    }
}

/// I tipi che il hot-restart conserva: il terreno è un dato della scena.
pub fn persistent_type_paths() -> [&'static str; 1] {
    [<Terrain as bevy::reflect::TypePath>::type_path()]
}
