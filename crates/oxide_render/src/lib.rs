//! Oxide's renderer on top of Bevy.
//!
//! - [`facet`]: virtualized geometry (clusters, LOD DAG, streaming).
//! - [`patina`]: dynamic global illumination and reflections.
//! - [`material_graph`]: graph materials (`.oxmat`), from the model to WESL.
//! - [`effect_model`]: particle effects (`.oxfx`) as the editor sees them.
//! - [`splat`]: Gaussian splats, from `.ply`/`.spz` to the GPU sort and draw.
//! - [`view_style`]: how a camera shows the scene (Lit, Unlit, Wireframe).
//! - [`water`]: the water material, the waves on the GPU, under water.
//! - [`visualize`]: the viewport visualizers (intermediate buffers), shared by
//!   all the renderer's subsystems.
//! - [`shader_cost`], [`shader_complexity`]: the estimated cost of the materials'
//!   pixel shaders and the Shader Complexity view.
//!
//! With `default-features = false` the crate does not depend on Bevy and offers only the
//! CPU cores (`facet::core`, `patina::core`, `material_graph::core`, `effect_model`): used by the asset importer,
//! the CLI and the editor.

/// The axes of the world: cameras, generated meshes, conversions.
#[cfg(feature = "bevy")]
pub mod axes;
pub mod effect_model;
pub mod facet;
pub mod material_graph;
pub mod patina;
/// The estimated cost of the pixel shader of a material (Shader Complexity).
pub mod shader_cost;
/// Gaussian splatting (`.ply`, `.spz`).
pub mod splat;
#[cfg(feature = "bevy")]
pub mod decals;
/// The runtime virtual texture of the ground.
#[cfg(feature = "bevy")]
pub mod ground;
#[cfg(feature = "bevy")]
pub mod ground_pages;
#[cfg(feature = "bevy")]
pub mod ground_writers;
#[cfg(feature = "bevy")]
pub mod height_fog;
#[cfg(feature = "bevy")]
pub mod film_grain;
#[cfg(feature = "bevy")]
pub mod foliage_sss;
#[cfg(feature = "bevy")]
pub mod clouds;
#[cfg(feature = "bevy")]
pub mod lens_flare;
/// Water on the lens: drops and the sheet after coming out of the water.
#[cfg(feature = "bevy")]
pub mod lens_wetness;
pub mod clouds_noise;
#[cfg(feature = "bevy")]
pub mod materials;
#[cfg(feature = "bevy")]
pub mod outline;
#[cfg(feature = "bevy")]
pub mod probes;
/// The graphics card lost on purpose (`OXIDE_DEBUG_GPU_LOSS`).
#[cfg(feature = "bevy")]
mod card_loss;
#[cfg(feature = "bevy")]
mod gpu_frame;
#[cfg(feature = "bevy")]
pub mod profiler;
#[cfg(feature = "bevy")]
mod profiler_views;
#[cfg(feature = "bevy")]
pub mod scalability;
/// Scalability groups `sg.*`.
#[cfg(feature = "bevy")]
pub mod scalability_groups;
#[cfg(feature = "bevy")]
pub mod resolved;
/// Zones: shapes with a weight that change values of the level by place.
#[cfg(feature = "bevy")]
pub use oxide_zones as zones;
#[cfg(feature = "bevy")]
pub mod settings;
/// The Shader Complexity view: pixels coloured by the cost of their shaders.
#[cfg(feature = "bevy")]
pub mod shader_complexity;
/// The sky of the level: time of day, sun and weather.
#[cfg(feature = "bevy")]
pub mod sky;
#[cfg(feature = "bevy")]
mod sun_shadows;
#[cfg(feature = "bevy")]
pub mod light_patterns;
#[cfg(all(test, feature = "bevy"))]
mod composed_shaders;
#[cfg(feature = "bevy")]
pub mod light_shadows;
#[cfg(feature = "bevy")]
mod environment_pace;
#[cfg(feature = "bevy")]
mod frame_commands;
/// Shaders compiled before they are needed, and how far they are.
#[cfg(feature = "bevy")]
pub mod shader_preparation;
#[cfg(feature = "bevy")]
pub mod weather;
#[cfg(feature = "bevy")]
pub mod camera_memory;
/// Vertex colours painted on one object of a level.
#[cfg(feature = "bevy")]
pub mod vertex_paint;
/// The weather for the shaders, shared by its passes and the material graph.
pub use oxide_material::weather as weather_shader;
#[cfg(feature = "bevy")]
mod fsr;
#[cfg(feature = "bevy")]
mod temporal_upscale;
#[cfg(feature = "bevy")]
pub mod vfx;
/// The files of the imported textures: levels and tiles.
pub mod texture_files;
#[cfg(feature = "bevy")]
pub mod texture_streaming;
#[cfg(feature = "bevy")]
pub mod view_resolution;
/// Virtual shadow maps for the sun.
#[cfg(feature = "bevy")]
pub mod virtual_shadows;
#[cfg(feature = "bevy")]
pub mod virtual_texture;
#[cfg(feature = "bevy")]
pub mod view_style;
#[cfg(feature = "bevy")]
pub mod visualize;
/// Drawing water: the material, the waves on the GPU, under water.
#[cfg(feature = "bevy")]
pub mod water;

#[cfg(feature = "bevy")]
pub use plugin::OxideRenderPlugin;

#[cfg(feature = "bevy")]
mod plugin {
    use bevy::prelude::*;

    /// The whole Oxide renderer: the visualizers, Facet and Patina.
    pub struct OxideRenderPlugin {
        /// Opaque deferred materials for all cameras (Patina needs it). It is
        /// turned off with the `--oxide-forward` argument, for comparison.
        pub deferred_by_default: bool,
    }

    impl Default for OxideRenderPlugin {
        fn default() -> Self {
            Self { deferred_by_default: !std::env::args().any(|arg| arg == "--oxide-forward") }
        }
    }

    impl Plugin for OxideRenderPlugin {
        fn build(&self, app: &mut App) {
            bevy::shader::load_shader_library!(app, "sun_light.wesl");
            app.add_plugins((
                crate::axes::AxesPlugin,
                crate::visualize::VisualizePlugin,
                (crate::view_style::ViewStylePlugin, crate::view_resolution::ViewResolutionPlugin, crate::camera_memory::CameraMemoryPlugin, crate::temporal_upscale::TemporalUpscalePlugin, crate::fsr::FsrPlugin),
                (crate::settings::RenderSettingsPlugin, crate::height_fog::HeightFogPlugin, crate::film_grain::FilmGrainPlugin, crate::clouds::CloudsPlugin),
                (crate::sky::SkyPlugin, crate::weather::WeatherPlugin, crate::lens_flare::LensFlarePlugin, crate::lens_wetness::LensWetnessPlugin),
                (crate::water::WaterRenderPlugin, crate::foliage_sss::FoliageSubsurfacePlugin),
                (crate::decals::DecalPlugin, crate::light_patterns::LightPatternPlugin, crate::ground::GroundPlugin, crate::virtual_texture::VirtualTexturePlugin),
                crate::materials::CustomMaterialPlugin,
                crate::material_graph::MaterialGraphPlugin,
                crate::vfx::VfxPlugin,
                crate::splat::SplatPlugin,
                crate::probes::ProbePlugin,
                (crate::facet::FacetPlugin, crate::shader_complexity::ShaderComplexityPlugin, crate::texture_streaming::TextureStreamingPlugin),
                (crate::outline::OutlinePlugin, crate::sun_shadows::SunShadowsPlugin, crate::virtual_shadows::VirtualShadowsPlugin, crate::light_shadows::plugin, crate::environment_pace::EnvironmentPacePlugin, crate::frame_commands::FrameCommandsPlugin, crate::shader_preparation::ShaderPreparationPlugin, crate::card_loss::plugin),
                crate::patina::PatinaPlugin { deferred_by_default: self.deferred_by_default },
            ));
        }
    }
}
