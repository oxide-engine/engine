//! Patina: dynamic global illumination and reflections.
//!
//! The plan is in `docs/patina-plan.md`, the specification is a
//! document of its own, which is not in the repository. The requirements quoted as `Rnn-mm` are
//! those of chapter 10 of the specification.
//!
//! Patina is turned on per camera with the [`Patina`] component. Cameras without
//! it use Bevy's standard lighting.

pub mod core;

#[cfg(feature = "bevy")]
mod atmosphere;
#[cfg(feature = "bevy")]
pub mod body_shadows;
#[cfg(feature = "bevy")]
pub mod facet_fallback;
#[cfg(feature = "bevy")]
pub mod gather;
#[cfg(feature = "bevy")]
pub mod hardware_rt;
#[cfg(feature = "bevy")]
pub mod lighting;
#[cfg(feature = "bevy")]
mod light_pictures;
#[cfg(feature = "bevy")]
mod lists;
#[cfg(feature = "bevy")]
pub mod radiance_cache;
#[cfg(feature = "bevy")]
mod saved;
#[cfg(feature = "bevy")]
pub mod scene;
#[cfg(feature = "bevy")]
pub mod sdf;
#[cfg(feature = "bevy")]
mod sdf_fit;
#[cfg(feature = "bevy")]
mod sdf_gpu;
#[cfg(feature = "bevy")]
mod settings;
#[cfg(feature = "bevy")]
pub mod surface_cache;
#[cfg(feature = "bevy")]
mod surface_cache_gpu;
#[cfg(feature = "bevy")]
mod reference;
#[cfg(feature = "bevy")]
mod translucency_volume;
#[cfg(feature = "bevy")]
mod visualize;

#[cfg(feature = "bevy")]
pub use settings::{LightingDataFormat, Patina, PatinaQuality, PatinaSettings, ShortRangeOcclusion};

#[cfg(feature = "bevy")]
pub use plugin::{PatinaPlugin, PatinaPrepares};

#[cfg(feature = "bevy")]
mod plugin {
    use super::settings::{self, Patina, PatinaSettings, ShortRangeOcclusion};
    use super::visualize;
    use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
    use bevy::pbr::DefaultOpaqueRendererMethod;
    use bevy::prelude::*;
    use bevy::render::extract_component::ExtractComponentPlugin;
    use bevy::render::extract_resource::ExtractResourcePlugin;

    /// What the main world makes ready for the light: distance fields, cards and the meshes
    /// they are taken from. A game that draws nothing turns it off (`Startup`, `PostUpdate`).
    #[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct PatinaPrepares;

    pub struct PatinaPlugin {
        /// Makes the opaque materials of all cameras deferred (and adds the
        /// deferred prepass to the 3D cameras that do not have it). Patina reads the
        /// G-buffer, so without this it only sees the materials that are already deferred.
        pub deferred_by_default: bool,
    }

    impl Default for PatinaPlugin {
        fn default() -> Self {
            Self { deferred_by_default: true }
        }
    }

    impl Plugin for PatinaPlugin {
        fn build(&self, app: &mut App) {
            app.register_type::<Patina>()
                .register_type::<ShortRangeOcclusion>()
                .register_type::<settings::PatinaQuality>()
                .register_type::<PatinaSettings>()
                .init_resource::<PatinaSettings>()
                .add_plugins((
                    ExtractComponentPlugin::<Patina>::default(),
                    ExtractComponentPlugin::<ShortRangeOcclusion>::default(),
                    ExtractResourcePlugin::<PatinaSettings>::default(),
                ));
            if self.deferred_by_default {
                // Materials with `OpaqueRendererMethod::Deferred` are not drawn
                // on cameras without the deferred prepass: so they all get it.
                app.insert_resource(DefaultOpaqueRendererMethod::deferred())
                    .add_systems(PostUpdate, deferred_prepass_everywhere);
            }
            // `--oxide-patina-no-radiance-cache`: gather without the cache, for comparisons.
            if std::env::args().any(|arg| arg == "--oxide-patina-no-radiance-cache") {
                app.world_mut().resource_mut::<PatinaSettings>().radiance_cache = false;
            }
            // `--oxide-patina-hardware-rt`: hardware ray tracing (F7) if the GPU allows it.
            if std::env::args().any(|arg| arg == "--oxide-patina-hardware-rt") {
                app.world_mut().resource_mut::<PatinaSettings>().hardware_ray_tracing = true;
            }
            // `--oxide-patina-quality low|medium|high|ultra`: level of the Patina cameras.
            if let Some(quality) = cli_quality() {
                app.add_systems(PostUpdate, move |mut cameras: Query<&mut Patina, Added<Patina>>| {
                    for mut patina in &mut cameras {
                        patina.quality = quality;
                    }
                });
            }
            // `--oxide-timing`: GPU times of the passes in the log, once per second.
            if std::env::args().any(|arg| arg == "--oxide-timing") {
                crate::profiler::enable_gpu_timings(app, true);
            }
            settings::build(app);
            super::facet_fallback::build(app);
            super::sdf::build(app);
            super::sdf_gpu::build(app);
            super::surface_cache::build(app);
            super::surface_cache_gpu::build(app);
            super::light_pictures::build(app);
            super::lighting::build(app);
            super::hardware_rt::build(app);
            super::radiance_cache::build(app);
            super::gather::build(app);
            super::body_shadows::build(app);
            super::translucency_volume::build(app);
            super::reference::build(app);
            visualize::build(app);
        }

        fn finish(&self, app: &mut App) {
            visualize::finish(app);
        }
    }

    fn cli_quality() -> Option<settings::PatinaQuality> {
        let args: Vec<String> = std::env::args().collect();
        let value = args.iter().position(|a| a == "--oxide-patina-quality").and_then(|i| args.get(i + 1))?;
        Some(match value.to_lowercase().as_str() {
            "low" => settings::PatinaQuality::Low,
            "medium" => settings::PatinaQuality::Medium,
            "ultra" => settings::PatinaQuality::Ultra,
            _ => settings::PatinaQuality::High,
        })
    }

    /// With deferred materials by default, a 3D camera without the deferred prepass
    /// would see no opaque: we add it for them.
    fn deferred_prepass_everywhere(
        mut commands: Commands,
        cameras: Query<Entity, (With<Camera3d>, Without<DeferredPrepass>)>,
    ) {
        for camera in &cameras {
            // Together: the deferred prepass does not support MSAA, and if they arrive in
            // different frames the prepass textures are born with different sample counts.
            commands.entity(camera).insert((DepthPrepass, DeferredPrepass, Msaa::Off));
        }
    }
}
