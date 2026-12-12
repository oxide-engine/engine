//! Il renderer di Oxide sopra Bevy.
//!
//! - [`facet`]: geometria virtualizzata (cluster, DAG di LOD, streaming).
//! - [`patina`]: illuminazione globale dinamica e riflessioni.
//! - [`material_graph`]: i materiali a grafo (`.oxmat`), dal modello al WESL.
//! - [`effect_model`]: gli effetti di particelle (`.oxfx`) come li vede l'editor.
//! - [`splat`]: Gaussian splats, from `.ply`/`.spz` to the GPU sort and draw.
//! - [`view_style`]: come una camera mostra la scena (Lit, Unlit, Wireframe).
//! - [`visualize`]: i visualizer del viewport (buffer intermedi), condivisi da
//!   tutti i sottosistemi del renderer.
//!
//! Con `default-features = false` il crate non dipende da Bevy e offre solo i
//! nuclei CPU (`facet::core`, `patina::core`, `material_graph::core`, `effect_model`): li usano l'import degli asset,
//! la CLI e l'editor.

/// The axes of the world: cameras, generated meshes, conversions.
#[cfg(feature = "bevy")]
pub mod axes;
pub mod effect_model;
pub mod facet;
pub mod material_graph;
pub mod patina;
/// Gaussian splatting (`.ply`, `.spz`).
pub mod splat;
#[cfg(feature = "bevy")]
pub mod decals;
#[cfg(feature = "bevy")]
pub mod height_fog;
#[cfg(feature = "bevy")]
pub mod film_grain;
#[cfg(feature = "bevy")]
pub mod clouds;
#[cfg(feature = "bevy")]
pub mod lens_flare;
pub mod clouds_noise;
#[cfg(feature = "bevy")]
pub mod materials;
#[cfg(feature = "bevy")]
pub mod probes;
#[cfg(feature = "bevy")]
pub mod profiler;
#[cfg(feature = "bevy")]
pub mod scalability;
/// Gruppi di scalabilità `sg.*`.
#[cfg(feature = "bevy")]
pub mod scalability_groups;
#[cfg(feature = "bevy")]
pub mod settings;
/// Il cielo del livello: ora del giorno, sole e meteo.
#[cfg(feature = "bevy")]
pub mod sky;
#[cfg(feature = "bevy")]
pub mod vfx;
#[cfg(feature = "bevy")]
pub mod view_resolution;
#[cfg(feature = "bevy")]
pub mod view_style;
#[cfg(feature = "bevy")]
pub mod visualize;

#[cfg(feature = "bevy")]
pub use plugin::OxideRenderPlugin;

#[cfg(feature = "bevy")]
mod plugin {
    use bevy::prelude::*;

    /// Tutto il renderer di Oxide: i visualizer, Facet e Patina.
    pub struct OxideRenderPlugin {
        /// Materiali opachi deferred per tutte le camere (serve a Patina). Si
        /// spegne con l'argomento `--oxide-forward`, per confronto.
        pub deferred_by_default: bool,
    }

    impl Default for OxideRenderPlugin {
        fn default() -> Self {
            Self { deferred_by_default: !std::env::args().any(|arg| arg == "--oxide-forward") }
        }
    }

    impl Plugin for OxideRenderPlugin {
        fn build(&self, app: &mut App) {
            app.add_plugins((
                crate::axes::AxesPlugin,
                crate::visualize::VisualizePlugin,
                (crate::view_style::ViewStylePlugin, crate::view_resolution::ViewResolutionPlugin),
                (crate::settings::RenderSettingsPlugin, crate::height_fog::HeightFogPlugin, crate::film_grain::FilmGrainPlugin, crate::clouds::CloudsPlugin),
                (crate::sky::SkyPlugin, crate::lens_flare::LensFlarePlugin),
                crate::decals::DecalPlugin,
                crate::materials::CustomMaterialPlugin,
                crate::material_graph::MaterialGraphPlugin,
                crate::vfx::VfxPlugin,
                crate::splat::SplatPlugin,
                crate::probes::ProbePlugin,
                crate::facet::FacetPlugin,
                crate::patina::PatinaPlugin { deferred_by_default: self.deferred_by_default },
            ));
        }
    }
}
