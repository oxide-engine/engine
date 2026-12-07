//! Il componente di camera [`Patina`] e le impostazioni globali [`PatinaSettings`].
//!
//! I nomi dei campi seguono i tunable della specifica (`gi.X.Y` → `patina.X.Y`):
//! nella documentazione di ogni campo c'è il tunable corrispondente. Sono tipi
//! riflessi, quindi si cambiano dall'editor e via BRP
//! (`world.mutate_resources` / `world.mutate_components`).

use bevy::camera::Hdr;
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass, MotionVectorPrepass};
use bevy::prelude::*;
use bevy::render::extract_component::ExtractComponent;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::RenderApp;
use oxide_cvar::{CvarHelp, CvarRange};

use super::core::units;

/// Accende Patina su una camera 3D.
///
/// Richiede HDR, il prepass di profondità, il prepass deferred (il G-buffer) e i
/// motion vector; il prepass deferred costringe `Msaa::Off`.
#[derive(Component, Reflect, Clone, Debug, ExtractComponent)]
#[reflect(Component, Default, Clone)]
#[extract_app(RenderApp)]
#[require(Hdr, DepthPrepass, DeferredPrepass, MotionVectorPrepass)]
pub struct Patina {
    /// Distanza massima dei raggi, in metri (post-process `MaxTraceDistance`,
    /// scalata da `gi.TraceDistanceScale`).
    pub max_trace_distance: f32,
    /// Dettaglio della scena proxy (post-process `LumenSceneDetail`), limitato a [0.125, 8].
    pub scene_detail: f32,
    /// Velocità di aggiornamento della luce della cache (post-process), limitata a [0.5, 16].
    pub scene_lighting_update_speed: f32,
    /// Livello di scalabilità (R01-29): vedi [`PatinaQuality`].
    pub quality: PatinaQuality,
}

/// I livelli di scalabilità di Patina (R01-29, cap. 01 §1.3). "Spento" è
/// togliere il componente [`Patina`] dalla camera (Bevy usa la sua luce).
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Hash, Debug, Default, PartialOrd, Ord)]
#[reflect(Default, Clone, PartialEq)]
pub enum PatinaQuality {
    /// Gather a irradiance field (probe della radiance cache, niente screen
    /// probe) e luce della surface cache aggiornata a metà velocità.
    Low,
    /// Screen probe senza mesh SDF (solo global SDF), niente raggi di riflessione.
    Medium,
    /// Screen probe con mesh SDF e riflessioni.
    #[default]
    High,
    /// Come High, più il ray tracing hardware se la GPU lo permette e il
    /// doppio dei probe della radiance cache per frame.
    Epic,
}

impl Default for Patina {
    fn default() -> Self {
        Self {
            max_trace_distance: units::MAX_TRACE_DISTANCE,
            scene_detail: 1.0,
            scene_lighting_update_speed: 1.0,
            quality: PatinaQuality::default(),
        }
    }
}

/// Formato delle texture che contengono luce (`gi.LightingDataFormat`, R01-08).
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LightingDataFormat {
    /// 11:11:10 float. Il default della specifica; se la GPU non lo sa scrivere
    /// come storage, Patina ripiega su `Float16` (vedi `docs/patina.md`).
    #[default]
    Float11_11_10,
    Float16,
    /// Riferimento: 32 bit per canale.
    Float32,
}

/// Impostazioni globali di Patina.
#[derive(Resource, Reflect, Clone, Debug, ExtractResource)]
#[reflect(Resource, Default, Clone)]
#[extract_app(RenderApp)]
pub struct PatinaSettings {
    /// `gi.LightingDataFormat`.
    #[reflect(@CvarHelp("Precision of the cached lighting (Float11_11_10 is the lightest)."))]
    pub lighting_data_format: LightingDataFormat,
    /// `r.EyeAdaptation.CachedLightingPreExposure`: EV della pre-esposizione fissa
    /// con cui si salva tutta la luce in cache (R01-08). Limitato a [-16, 16].
    #[reflect(@CvarRange::new(-16.0, 16.0), @CvarHelp("Fixed exposure, in EV, used to store cached lighting."))]
    pub cached_lighting_pre_exposure_ev: f32,
    /// `gi.TraceDistanceScale`: scala tutte le distanze dei raggi (scalabilità).
    #[reflect(@CvarHelp("Scales how far global illumination rays travel (lower is faster)."))]
    pub trace_distance_scale: f32,
    /// `gi.ScreenProbeGather.RadianceCache`: il final gather traccia solo fino a
    /// due celle e prende il resto dalla radiance cache.
    #[reflect(@CvarHelp("Reuse distant lighting from the radiance cache (0 traces every ray in full)."))]
    pub radiance_cache: bool,
    /// `gi.HardwareRayTracing`: i raggi attraversano la TLAS con le ray query
    /// invece delle distance field, se la GPU lo permette (R01-04). Spento di
    /// default: richiede una copia RT di ogni mesh.
    #[reflect(@CvarHelp("Trace global illumination with hardware ray tracing when the GPU supports it."))]
    pub hardware_ray_tracing: bool,
}

impl Default for PatinaSettings {
    fn default() -> Self {
        Self {
            lighting_data_format: LightingDataFormat::default(),
            cached_lighting_pre_exposure_ev: 4.0,
            trace_distance_scale: 1.0,
            radiance_cache: true,
            hardware_ray_tracing: false,
        }
    }
}

impl PatinaSettings {
    /// `preExposure = 1 / 2^EV`: moltiplica la luce prima di salvarla in cache.
    pub fn cached_lighting_pre_exposure(&self) -> f32 {
        (-self.cached_lighting_pre_exposure_ev.clamp(-16.0, 16.0)).exp2()
    }
}

pub(super) fn build(_app: &mut App) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_exposure_is_two_to_minus_ev() {
        let settings = PatinaSettings::default();
        assert_eq!(settings.cached_lighting_pre_exposure(), 1.0 / 16.0);
        let extreme = PatinaSettings { cached_lighting_pre_exposure_ev: 40.0, ..default() };
        assert_eq!(extreme.cached_lighting_pre_exposure(), (-16.0f32).exp2());
    }
}
