//! Visualizer del renderer: modi di vista che mostrano i buffer intermedi
//! (Patina, Facet), sul modello delle visualizzazioni del viewport di Unreal.
//!
//! Ogni modo ha un id stabile (`patina.surface_cache.albedo`, `facet.clusters`, …),
//! che è anche la sua forma serde. Il gioco dichiara quali modi sa disegnare con
//! [`methods::VIEW_MODES`]: l'editor costruisce il menu da quell'elenco, quindi un
//! modo nuovo nell'enum non richiede altro codice nell'editor.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Nessun parametro. Risponde con `Vec<`[`super::VisualizationInfo`]`>`: i
    /// visualizer che il gioco sa disegnare, nell'ordine del menu.
    pub const VIEW_MODES: &str = "oxide.view.modes";
}

/// Un visualizer disponibile nel gioco.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VisualizationInfo {
    pub id: Visualization,
    /// Nome nel menu, in inglese.
    pub label: String,
    /// Sottomenu (ad esempio "Patina · Surface Cache").
    pub group: String,
    /// Una riga di spiegazione per il tooltip e per la CLI.
    pub description: String,
}

macro_rules! visualizations {
    ($($(#[$doc:meta])* $variant:ident = $id:literal,)*) => {
        /// I visualizer conosciuti dal protocollo. Il gioco può disegnarne solo
        /// una parte: vedi [`methods::VIEW_MODES`].
        #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
        pub enum Visualization {
            $($(#[$doc])* #[serde(rename = $id)] $variant,)*
        }

        impl Visualization {
            pub const ALL: &[Visualization] = &[$(Visualization::$variant,)*];

            /// L'id stabile, uguale alla forma serde.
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
    /// Griglia con i passaggi principali di Patina, come la "Lumen Overview".
    PatinaOverview = "patina.overview",
    /// Split screen: metà sinistra senza Patina, metà destra con.
    PatinaCompare = "patina.compare",

    // G-buffer (F0): il punto di partenza di ogni passaggio.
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

    // Scena proxy e surface cache (F2).
    CardPlacement = "patina.card_placement",
    SurfaceCacheAlbedo = "patina.surface_cache.albedo",
    SurfaceCacheNormal = "patina.surface_cache.normal",
    SurfaceCacheEmissive = "patina.surface_cache.emissive",
    SurfaceCacheDepth = "patina.surface_cache.depth",
    SurfaceCacheCoverage = "patina.surface_cache.coverage",
    SurfaceCacheResolution = "patina.surface_cache.resolution",
    SurfaceCacheFeedback = "patina.surface_cache.feedback",
    SurfaceCacheAtlas = "patina.surface_cache.atlas",

    // Lighting della surface cache (F3).
    SurfaceCacheDirect = "patina.surface_cache.direct",
    SurfaceCacheIndirect = "patina.surface_cache.indirect",
    SurfaceCacheFinal = "patina.surface_cache.final",
    SurfaceCacheUpdates = "patina.surface_cache.updates",
    /// Quello che vedono i raggi: la luce finale della cache sulla scena proxy.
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

    // Riflessioni (F6).
    Reflections = "patina.reflections",
    ReflectionRays = "patina.reflection_rays",
    ReflectionsDenoiser = "patina.reflections.denoiser",

    // Ray tracing hardware (F7).
    RtCompare = "patina.rt_compare",
    WorldCache = "patina.world_cache",

    // Volume per traslucidi e nebbia (F8).
    TranslucencyVolume = "patina.translucency_volume",

    // Facet: geometria virtualizzata (modi di `FacetDebugView`).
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for &mode in Visualization::ALL {
            assert!(seen.insert(mode.id()), "id ripetuto: {}", mode.id());
            assert_eq!(Visualization::from_id(mode.id()), Some(mode));
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{}\"", mode.id()));
            assert_eq!(serde_json::from_str::<Visualization>(&json).unwrap(), mode);
        }
    }
}
