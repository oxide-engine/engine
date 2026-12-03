//! Patina: illuminazione globale dinamica e riflessioni.
//!
//! Il piano è in `docs/patina-plan.md`, la specifica in
//! `C:\Users\paolo\realtime-gi-spec`. I requisiti citati come `Rnn-mm` sono
//! quelli del capitolo 10 della specifica.
//!
//! Patina si accende per camera con il componente [`Patina`]. Le camere senza
//! usano l'illuminazione standard di Bevy.

pub mod core;

#[cfg(feature = "bevy")]
pub mod gather;
#[cfg(feature = "bevy")]
pub mod hardware_rt;
#[cfg(feature = "bevy")]
pub mod lighting;
#[cfg(feature = "bevy")]
pub mod radiance_cache;
#[cfg(feature = "bevy")]
pub mod sdf;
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
pub use settings::{LightingDataFormat, Patina, PatinaQuality, PatinaSettings};

#[cfg(feature = "bevy")]
pub use plugin::PatinaPlugin;

#[cfg(feature = "bevy")]
mod plugin {
    use super::settings::{self, Patina, PatinaSettings};
    use super::visualize;
    use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
    use bevy::pbr::DefaultOpaqueRendererMethod;
    use bevy::prelude::*;
    use bevy::render::extract_component::ExtractComponentPlugin;
    use bevy::render::extract_resource::ExtractResourcePlugin;

    pub struct PatinaPlugin {
        /// Rende deferred i materiali opachi di tutte le camere (e aggiunge il
        /// prepass deferred alle camere 3D che non ce l'hanno). Patina legge il
        /// G-buffer, quindi senza questo vede solo i materiali già deferred.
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
                .register_type::<settings::PatinaQuality>()
                .register_type::<PatinaSettings>()
                .init_resource::<PatinaSettings>()
                .add_plugins((
                    ExtractComponentPlugin::<Patina>::default(),
                    ExtractResourcePlugin::<PatinaSettings>::default(),
                ));
            if self.deferred_by_default {
                // I materiali con `OpaqueRendererMethod::Deferred` non si disegnano
                // sulle camere senza prepass deferred: quindi tutte lo ricevono.
                app.insert_resource(DefaultOpaqueRendererMethod::deferred())
                    .add_systems(PostUpdate, deferred_prepass_everywhere);
            }
            // `--oxide-patina-no-radiance-cache`: gather senza cache, per i confronti.
            if std::env::args().any(|arg| arg == "--oxide-patina-no-radiance-cache") {
                app.world_mut().resource_mut::<PatinaSettings>().radiance_cache = false;
            }
            // `--oxide-patina-hardware-rt`: ray tracing hardware (F7) se la GPU lo permette.
            if std::env::args().any(|arg| arg == "--oxide-patina-hardware-rt") {
                app.world_mut().resource_mut::<PatinaSettings>().hardware_ray_tracing = true;
            }
            // `--oxide-patina-quality low|medium|high|epic`: livello delle camere Patina.
            if let Some(quality) = cli_quality() {
                app.add_systems(PostUpdate, move |mut cameras: Query<&mut Patina, Added<Patina>>| {
                    for mut patina in &mut cameras {
                        patina.quality = quality;
                    }
                });
            }
            // `--oxide-timing`: tempi GPU delle passate nel log, una volta al secondo.
            if std::env::args().any(|arg| arg == "--oxide-timing")
                && !app.is_plugin_added::<bevy::render::diagnostic::RenderDiagnosticsPlugin>()
            {
                app.add_plugins((
                    bevy::render::diagnostic::RenderDiagnosticsPlugin,
                    bevy::diagnostic::LogDiagnosticsPlugin::default(),
                ));
            }
            settings::build(app);
            super::sdf::build(app);
            super::sdf_gpu::build(app);
            super::surface_cache::build(app);
            super::surface_cache_gpu::build(app);
            super::lighting::build(app);
            super::hardware_rt::build(app);
            super::radiance_cache::build(app);
            super::gather::build(app);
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
            "epic" => settings::PatinaQuality::Epic,
            _ => settings::PatinaQuality::High,
        })
    }

    /// Con i materiali deferred per default, una camera 3D senza prepass deferred
    /// non vedrebbe nessun opaco: glielo aggiungiamo.
    fn deferred_prepass_everywhere(
        mut commands: Commands,
        cameras: Query<Entity, (With<Camera3d>, Without<DeferredPrepass>)>,
    ) {
        for camera in &cameras {
            // Insieme: il prepass deferred non regge MSAA, e se arrivano in frame
            // diversi le texture del prepass nascono con campioni diversi.
            commands.entity(camera).insert((DepthPrepass, DeferredPrepass, Msaa::Off));
        }
    }
}
