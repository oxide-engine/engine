//! Gaussian splatting.
//!
//! - [`core`]: `.ply` / `.spz` readers and the `.oxsplat` runtime format. No Bevy.
//! - [`GaussianSplat`]: the scene component (feature `bevy`). It names a splat
//!   source of the Content (`splats/plant.ply`); the game loads the imported
//!   `<source>.oxsplat`.
//! - Rendering (`render.rs`, `splat.wesl`): per view, one compute pass projects
//!   every splat of every cloud into a shared list, a counting sort on the GPU
//!   orders them back to front, one indirect draw blends them over the lit
//!   scene with the depth test of Bevy and Facet. See `docs/live.md`,
//!   "Phase 6 decisions: Gaussian splatting".

pub mod core;

#[cfg(feature = "bevy")]
mod render;

#[cfg(feature = "bevy")]
pub use plugin::*;

#[cfg(feature = "bevy")]
mod plugin {
    use bevy::asset::io::Reader;
    use bevy::asset::{AssetLoader, LoadContext};
    use bevy::platform::collections::HashMap;
    use bevy::camera::primitives::Aabb;
    use bevy::prelude::*;

    use super::core::{OxSplatHeader, read_oxsplat_header};

    /// Extension of the imported runtime file, appended to the source path.
    pub const RUNTIME_EXTENSION: &str = "oxsplat";

    /// The runtime path of a splat source: `splats/plant.ply` →
    /// `splats/plant.ply.oxsplat`.
    pub fn runtime_path(source: &str) -> String {
        let path = source.trim().replace('\\', "/");
        format!("{}.{RUNTIME_EXTENSION}", path.trim_start_matches('/'))
    }

    /// A Gaussian splat in the scene.
    ///
    /// Every field but `splat` can be driven by a Live binding
    /// (`Entity("Plant").GaussianSplat.opacity`): they are uniforms, nothing is
    /// rebuilt when they change.
    #[derive(Component, Reflect, Clone, PartialEq, Debug)]
    #[reflect(Component, Default, Clone, PartialEq)]
    #[require(Transform, Visibility)]
    pub struct GaussianSplat {
        /// Splat source in the Content (`.ply` or `.spz`).
        pub splat: String,
        /// Multiplies the size of every splat (1 = as captured).
        pub size: f32,
        /// Multiplies the opacity of every splat.
        pub opacity: f32,
        /// Multiplies the colour.
        pub tint: Color,
        /// Brightness (HDR multiplier of the colour).
        pub intensity: f32,
        /// 0 = the captured colour, 1 = lit by Patina's indirect light where
        /// the scene has it.
        pub lighting: f32,
        /// Bands of spherical harmonics used for the view-dependent colour
        /// (0–3, at most what the file has). Lower is cheaper.
        pub sh_degree: u32,
        /// Animated deformations.
        pub deform: SplatDeform,
    }

    impl Default for GaussianSplat {
        fn default() -> Self {
            Self {
                splat: String::new(),
                size: 1.0,
                opacity: 1.0,
                tint: Color::WHITE,
                intensity: 1.0,
                lighting: 0.0,
                sh_degree: 3,
                deform: SplatDeform::default(),
            }
        }
    }

    /// Deformations of a [`GaussianSplat`], in the entity's local space (Z up).
    #[derive(Reflect, Clone, PartialEq, Debug)]
    #[reflect(Default, Clone, PartialEq)]
    pub struct SplatDeform {
        /// Displacement by a smooth noise field, in metres.
        pub noise: f32,
        /// Spatial frequency of the noise (waves per metre).
        pub noise_frequency: f32,
        /// How fast the noise moves (per second).
        pub noise_speed: f32,
        /// Pushes every splat away from the centre of the cloud, in metres.
        pub explode: f32,
        /// Turns the cloud around its local Z axis, in radians per metre of
        /// height (positive: X towards Y, clockwise from above).
        pub twist: f32,
        /// Hides a random share of the splats (0–1).
        pub dissolve: f32,
    }

    impl Default for SplatDeform {
        fn default() -> Self {
            Self { noise: 0.0, noise_frequency: 1.0, noise_speed: 1.0, explode: 0.0, twist: 0.0, dissolve: 0.0 }
        }
    }

    /// An imported splat (`.oxsplat`). Its bytes move to the GPU on
    /// extraction (`RenderAssetUsages::RENDER_WORLD`): the main world keeps the
    /// header, with the bounds and the count.
    #[derive(Asset, TypePath, Clone)]
    pub struct SplatAsset {
        pub header: OxSplatHeader,
        /// The `.oxsplat` without its header: splat records, then SH words.
        pub data: Vec<u8>,
    }

    impl SplatAsset {
        /// Bounds of the centres, local space.
        pub fn bounds(&self) -> (Vec3, Vec3) {
            (Vec3::from_array(self.header.min), Vec3::from_array(self.header.max))
        }

        /// Bounds of the bulk of the cloud, without the floaters (local space):
        /// what framing and picking use.
        pub fn core_bounds(&self) -> (Vec3, Vec3) {
            (Vec3::from_array(self.header.core_min), Vec3::from_array(self.header.core_max))
        }
    }

    /// The splat file of each entity (a resource, not a component, so the
    /// Details panel does not show it).
    #[derive(Resource, Default)]
    pub struct SplatHandles(pub HashMap<Entity, (String, Handle<SplatAsset>)>);

    impl SplatHandles {
        /// The loaded asset of an entity's splat (header only in the main world).
        pub fn get<'a>(&self, entity: Entity, assets: &'a Assets<SplatAsset>) -> Option<&'a SplatAsset> {
            self.0.get(&entity).and_then(|(_, handle)| assets.get(handle))
        }
    }

    #[derive(Default, TypePath)]
    pub struct SplatLoader;

    impl AssetLoader for SplatLoader {
        type Asset = SplatAsset;
        type Settings = ();
        type Error = std::io::Error;

        async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            let header = read_oxsplat_header(&bytes).map_err(std::io::Error::other)?;
            bytes.truncate(header.sh_range().end);
            bytes.drain(..super::core::HEADER_BYTES);
            Ok(SplatAsset { header, data: bytes })
        }

        fn extensions(&self) -> &[&str] {
            &[RUNTIME_EXTENSION]
        }
    }

    pub struct SplatPlugin;

    impl Plugin for SplatPlugin {
        fn build(&self, app: &mut App) {
            app.init_asset::<SplatAsset>()
                .init_asset_loader::<SplatLoader>()
                .register_type::<GaussianSplat>()
                .register_type::<SplatDeform>()
                .init_resource::<SplatHandles>()
                .add_systems(PostUpdate, (load_splats, splat_bounds).chain());
            super::render::build(app);
        }
    }

    /// Loads (or loads again, when the path changes) the file of every splat.
    pub fn load_splats(splats: Query<(Entity, &GaussianSplat)>, assets: Res<AssetServer>, mut handles: ResMut<SplatHandles>) {
        let mut seen = bevy::platform::collections::HashSet::new();
        for (entity, splat) in &splats {
            let path = splat.splat.trim();
            if path.is_empty() {
                continue;
            }
            seen.insert(entity);
            if handles.0.get(&entity).is_some_and(|(p, _)| p == path) {
                continue;
            }
            let handle = assets.load(runtime_path(path));
            handles.0.insert(entity, (path.to_owned(), handle));
        }
        handles.0.retain(|entity, _| seen.contains(entity));
    }

    /// The bulk of a loaded cloud as its `Aabb`: what the editor frames, picks
    /// and outlines. Floaters stay out, so a stray splat far away does not
    /// make the box huge.
    pub fn splat_bounds(
        mut commands: Commands,
        splats: Query<(Entity, Option<&Aabb>), With<GaussianSplat>>,
        handles: Res<SplatHandles>,
        assets: Res<Assets<SplatAsset>>,
    ) {
        for (entity, aabb) in &splats {
            let Some(asset) = handles.get(entity, &assets) else {
                if aabb.is_some() && !handles.0.contains_key(&entity) {
                    commands.entity(entity).remove::<Aabb>();
                }
                continue;
            };
            let (min, max) = asset.core_bounds();
            let bounds = Aabb::from_min_max(min, max);
            if aabb != Some(&bounds) {
                commands.entity(entity).insert(bounds);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn systems_initialize() {
            IntoSystem::into_system(load_splats).initialize(&mut World::new());
            IntoSystem::into_system(splat_bounds).initialize(&mut World::new());
        }

        #[test]
        fn runtime_paths() {
            assert_eq!(runtime_path("splats\\plant.ply"), "splats/plant.ply.oxsplat");
            assert_eq!(runtime_path(" /a.spz "), "a.spz.oxsplat");
        }
    }
}
