//! Renderer visualizers: view modes that show the intermediate buffers
//! (Patina, Facet), modelled on the viewport visualizations of another engine.
//!
//! Every mode has a stable id (`patina.surface_cache.albedo`, `facet.clusters`, …),
//! which is also its serde form. The game declares which modes it can draw with
//! [`methods::VIEW_MODES`]: the editor builds the menu from that list, so a new
//! mode in the enum needs no other code in the editor.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// No parameters. Replies with `Vec<`[`super::VisualizationInfo`]`>`: the
    /// visualizers the game can draw, in menu order.
    pub const VIEW_MODES: &str = "oxide.view.modes";
    /// [`super::ShaderComplexityParams`]. Replies with
    /// [`super::ShaderComplexityReport`]: the materials of the meshes in view,
    /// the most expensive first, with the cost the Shader Complexity view
    /// colours them by.
    pub const SHADER_COMPLEXITY: &str = "oxide.view.shader_complexity";
}

/// Parameters of [`methods::SHADER_COMPLEXITY`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ShaderComplexityParams {
    /// At most this many materials (all of them without it).
    #[serde(default)]
    pub limit: Option<usize>,
}

/// How a material covers what is behind it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MaterialCoverage {
    Opaque,
    Masked,
    /// Its cost adds up with what is behind (overdraw).
    Translucent,
}

/// A material of the meshes in view, with its estimated cost.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MaterialCostRow {
    /// Path in the Content of the graph material or instance, or of the model
    /// the material comes from; empty for materials made by code.
    pub path: String,
    /// The name of the material (the file name, the glTF material, or the kind).
    pub name: String,
    /// `graph`, `standard` or `other` (a material type without an estimate:
    /// it gets the cost of a plain lit material).
    pub kind: String,
    /// The estimated cost: instructions plus the weighted texture samples.
    pub cost: f32,
    pub instructions: f32,
    pub texture_samples: f32,
    /// `cost` as a fraction of [`ShaderComplexityReport::scale`].
    pub fraction: f32,
    pub coverage: MaterialCoverage,
    /// Meshes in view that use it.
    pub meshes: usize,
    /// Some of them are drawn by Facet (virtual geometry).
    #[serde(default)]
    pub facet: bool,
    /// Up to a few of those entities, to select them.
    #[serde(default)]
    pub entities: Vec<u64>,
}

/// Reply of [`methods::SHADER_COMPLEXITY`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShaderComplexityReport {
    /// The cost at which the view turns white.
    pub scale: f32,
    /// What a texture sample weighs in `cost`.
    pub texture_sample_weight: f32,
    /// The most expensive first.
    pub materials: Vec<MaterialCostRow>,
}

/// Console variable (bool) of the game: whether the Patina Overview shows the
/// final image in the middle of its tiles. The editor's toggle sets it.
pub const OVERVIEW_FINAL_CVAR: &str = "r.visualize.overview_final";

/// A visualizer available in the game.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VisualizationInfo {
    pub id: Visualization,
    /// Name in the menu, in English.
    pub label: String,
    /// Submenu (for example "Patina · Surface Cache").
    pub group: String,
    /// One line of explanation for the tooltip and the CLI.
    pub description: String,
}

macro_rules! visualizations {
    ($($(#[$doc:meta])* $variant:ident = $id:literal,)*) => {
        /// The visualizers known to the protocol. The game can draw only some
        /// of them: see [`methods::VIEW_MODES`].
        #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
        pub enum Visualization {
            $($(#[$doc])* #[serde(rename = $id)] $variant,)*
        }

        impl Visualization {
            pub const ALL: &[Visualization] = &[$(Visualization::$variant,)*];

            /// The stable id, equal to the serde form.
            pub fn id(self) -> &'static str {
                match self {
                    $(Visualization::$variant => $id,)*
                }
            }

            pub fn from_id(id: &str) -> Option<Self> {
                match id {
                    $($id => Some(Visualization::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

visualizations! {
    /// Grid with the main passes of Patina, like the "Lumen Overview".
    PatinaOverview = "patina.overview",
    /// Split screen: left half without Patina, right half with.
    PatinaCompare = "patina.compare",

    // G-buffer (F0): the starting point of every pass.
    GBufferBaseColor = "patina.gbuffer.base_color",
    GBufferNormal = "patina.gbuffer.normal",
    GBufferRoughness = "patina.gbuffer.roughness",
    GBufferMetallic = "patina.gbuffer.metallic",
    GBufferEmissive = "patina.gbuffer.emissive",
    GBufferDepth = "patina.gbuffer.depth",

    // Distance field (F1).
    MeshSdf = "patina.mesh_sdf",
    GlobalSdf = "patina.global_sdf",
    SdfCullGrid = "patina.sdf_cull_grid",

    // Proxy scene and surface cache (F2).
    CardPlacement = "patina.card_placement",
    SurfaceCacheAlbedo = "patina.surface_cache.albedo",
    SurfaceCacheNormal = "patina.surface_cache.normal",
    SurfaceCacheEmissive = "patina.surface_cache.emissive",
    SurfaceCacheDepth = "patina.surface_cache.depth",
    SurfaceCacheCoverage = "patina.surface_cache.coverage",
    SurfaceCacheResolution = "patina.surface_cache.resolution",
    SurfaceCacheFeedback = "patina.surface_cache.feedback",
    SurfaceCacheAtlas = "patina.surface_cache.atlas",

    // Lighting of the surface cache (F3).
    SurfaceCacheDirect = "patina.surface_cache.direct",
    SurfaceCacheIndirect = "patina.surface_cache.indirect",
    SurfaceCacheFinal = "patina.surface_cache.final",
    SurfaceCacheUpdates = "patina.surface_cache.updates",
    /// What the rays see: the final light of the cache on the proxy scene.
    Scene = "patina.scene",

    // Final gather (F4).
    ScreenProbes = "patina.screen_probes",
    ScreenProbeRadiance = "patina.screen_probe_radiance",
    TraceStage = "patina.trace_stage",
    IndirectDiffuse = "patina.indirect_diffuse",
    ShortRangeAo = "patina.short_range_ao",
    ScreenTrace = "patina.screen_trace",

    // Radiance cache (F5).
    RadianceCache = "patina.radiance_cache",
    RadianceCacheAtlas = "patina.radiance_cache.atlas",

    // Reflections (F6).
    Reflections = "patina.reflections",
    ReflectionRays = "patina.reflection_rays",
    ReflectionsDenoiser = "patina.reflections.denoiser",

    // Hardware ray tracing (F7).
    RtCompare = "patina.rt_compare",
    WorldCache = "patina.world_cache",

    // Volume for translucents and fog (F8).
    TranslucencyVolume = "patina.translucency_volume",

    // Facet: virtualized geometry (modes of `FacetDebugView`).
    FacetTriangles = "facet.triangles",
    FacetClusters = "facet.clusters",
    FacetInstances = "facet.instances",
    FacetVisBuffer = "facet.vis_buffer",
    FacetGroups = "facet.groups",
    FacetLodLevel = "facet.lod_level",
    FacetRasterMode = "facet.raster_mode",
    FacetOverdraw = "facet.overdraw",
    FacetOcclusionPass = "facet.occlusion_pass",
    FacetPages = "facet.pages",

    // Virtual textures: the ground in pages and the textures in tiles.
    /// Each page (or tile) of a colour of its own.
    VirtualTexturePages = "virtual_texture.pages",
    /// The level each pixel reads.
    VirtualTextureLevels = "virtual_texture.levels",
    /// How far what is there is from what each pixel would like: green to red.
    VirtualTextureMissing = "virtual_texture.missing",

    // The virtual shadow map of the sun.
    /// The shadow of the sun by itself.
    VirtualShadowMask = "virtual_shadow.mask",
    /// The level each pixel reads: how fine its shadow is.
    VirtualShadowLevels = "virtual_shadow.levels",
    /// Each page of a colour of its own.
    VirtualShadowPages = "virtual_shadow.pages",
    /// Which pages are kept, and which are being drawn.
    VirtualShadowCache = "virtual_shadow.cache",
    /// The memory of the pages, all of them side by side.
    VirtualShadowPool = "virtual_shadow.physical_pages",

    // Optimization: what the pixels cost (the usual Optimization Viewmodes).
    /// Each pixel coloured by the estimated cost of the shaders that draw it,
    /// green to red to white; translucent layers add up.
    ShaderComplexity = "optimization.shader_complexity",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for &mode in Visualization::ALL {
            assert!(seen.insert(mode.id()), "repeated id: {}", mode.id());
            assert_eq!(Visualization::from_id(mode.id()), Some(mode));
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{}\"", mode.id()));
            assert_eq!(serde_json::from_str::<Visualization>(&json).unwrap(), mode);
        }
    }
}
