//! The camera component [`Patina`] and the global settings [`PatinaSettings`].
//!
//! The field names follow the tunables of the specification (`gi.X.Y` → `patina.X.Y`):
//! the documentation of each field gives the matching tunable. They are
//! reflected types, so they can be changed from the editor and via BRP
//! (`world.mutate_resources` / `world.mutate_components`).

use bevy::camera::Hdr;
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass, MotionVectorPrepass};
use bevy::prelude::*;
use bevy::render::extract_component::ExtractComponent;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::RenderApp;
use oxide_cvar::{CvarHelp, CvarRange};

use super::core::units;

/// Turns Patina on for a 3D camera.
///
/// Requires HDR, the depth prepass, the deferred prepass (the G-buffer) and
/// motion vectors; the deferred prepass forces `Msaa::Off`.
#[derive(Component, Reflect, Clone, Debug, ExtractComponent)]
#[reflect(Component, Default, Clone)]
#[extract_app(RenderApp)]
#[require(Hdr, DepthPrepass, DeferredPrepass, MotionVectorPrepass)]
pub struct Patina {
    /// Maximum ray distance, in metres (post-process `MaxTraceDistance`,
    /// scaled by `gi.TraceDistanceScale`).
    pub max_trace_distance: f32,
    /// Detail of the proxy scene (post-process), clamped to [0.125, 8].
    pub scene_detail: f32,
    /// Update speed of the cache light (post-process), clamped to [0.5, 16].
    pub scene_lighting_update_speed: f32,
    /// Scalability level (R01-29): see [`PatinaQuality`].
    pub quality: PatinaQuality,
    /// The share of the open sky that also lights what the sky does not reach, 0 to 1: see
    /// `GlobalIlluminationSettings::sky_leaking`, which sets it where a level has rendering
    /// settings.
    pub sky_leaking: f32,
}

/// Short-range occlusion of the indirect light of a camera with [`Patina`] (R09-01…10, in
/// its screen-space version): what stands next to a pixel on the screen and is too small
/// for the final gather to know about (a pebble, the gap between two boards, the foot of a
/// tuft) dims the light that Patina adds there. Never the light of the sun and the lamps.
///
/// The rendering settings put it on the camera (`ambient_occlusion`); a game without them
/// can add it by itself.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq, ExtractComponent)]
#[reflect(Component, Default, Clone, PartialEq)]
#[extract_app(RenderApp)]
pub struct ShortRangeOcclusion {
    /// How far something hides the light from a pixel, in metres at most. Whatever this
    /// says it is never farther than the spacing of the screen probes (16 pixels): the
    /// gather has the occlusion of everything larger, and adding it twice leaves a dark
    /// halo around every corner.
    pub radius: f32,
    /// Directions on the screen looked along, per pixel.
    pub slices: u32,
    /// Samples on each side of a direction.
    pub steps: u32,
}

impl Default for ShortRangeOcclusion {
    fn default() -> Self {
        Self { radius: 0.7285, slices: 2, steps: 4 }
    }
}

/// The scalability levels of Patina (R01-29, ch. 01 §1.3). "Off" is
/// removing the [`Patina`] component from the camera (Bevy uses its own light).
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Hash, Debug, Default, PartialOrd, Ord)]
#[reflect(Default, Clone, PartialEq)]
pub enum PatinaQuality {
    /// Gather as an irradiance field (radiance cache probes, no screen
    /// probes) and surface cache light updated at half speed.
    Low,
    /// Screen probes without mesh SDFs (global SDF only), no reflection rays.
    Medium,
    /// Screen probes with mesh SDFs and reflections.
    #[default]
    High,
    /// Like High, plus hardware ray tracing if the GPU allows it and
    /// twice the radiance cache probes per frame.
    Ultra,
}

impl Default for Patina {
    fn default() -> Self {
        Self {
            max_trace_distance: units::MAX_TRACE_DISTANCE,
            scene_detail: 1.0,
            scene_lighting_update_speed: 1.0,
            quality: PatinaQuality::default(),
            sky_leaking: 0.0,
        }
    }
}

/// Format of the textures that hold light (`gi.LightingDataFormat`, R01-08).
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LightingDataFormat {
    /// 11:11:10 float. The default of the specification; if the GPU cannot write it
    /// as storage, Patina falls back to `Float16` (see `docs/patina.md`).
    #[default]
    Float11_11_10,
    Float16,
    /// Reference: 32 bits per channel.
    Float32,
}

/// Global settings of Patina.
#[derive(Resource, Reflect, Clone, Debug, ExtractResource)]
#[reflect(Resource, Default, Clone)]
#[extract_app(RenderApp)]
pub struct PatinaSettings {
    /// `gi.LightingDataFormat`.
    #[reflect(@CvarHelp("Precision of the cached lighting (Float11_11_10 is the lightest)."))]
    pub lighting_data_format: LightingDataFormat,
    /// `r.EyeAdaptation.CachedLightingPreExposure`: EV of the fixed pre-exposure
    /// with which all the light is stored in the cache (R01-08). Clamped to [-16, 16].
    #[reflect(@CvarRange::new(-16.0, 16.0), @CvarHelp("Fixed exposure, in EV, used to store cached lighting."))]
    pub cached_lighting_pre_exposure_ev: f32,
    /// `gi.TraceDistanceScale`: scales all ray distances (scalability).
    #[reflect(@CvarHelp("Scales how far global illumination rays travel (lower is faster)."))]
    pub trace_distance_scale: f32,
    /// `gi.ScreenProbeGather.RadianceCache`: the final gather traces only up to
    /// two cells and takes the rest from the radiance cache.
    #[reflect(@CvarHelp("Reuse distant lighting from the radiance cache (0 traces every ray in full)."))]
    pub radiance_cache: bool,
    /// `gi.HardwareRayTracing`: rays go through the TLAS with ray queries
    /// instead of the distance fields, if the GPU allows it (R01-04). Off by
    /// default: it requires an RT copy of every mesh.
    #[reflect(@CvarHelp("Trace global illumination with hardware ray tracing when the GPU supports it."))]
    pub hardware_ray_tracing: bool,
    /// `gi.ScreenProbeGather.SpatialFilterNumPasses` (R07-10): 3×3 filter passes
    /// between neighbouring screen probes on the same surface. Each pass widens
    /// the filter by one probe on every side; 0 turns it off.
    #[reflect(
        @CvarRange::new(0.0, 8.0),
        @CvarHelp("Smoothing passes between neighbouring lighting samples (more is steadier, 0 is off).")
    )]
    pub screen_probe_spatial_filter_passes: u32,
    /// `gi.ScreenProbeGather.Temporal.MaxFramesAccumulated` (R07-16): frames the
    /// indirect light averages over once a pixel has a steady history. A
    /// disoccluded pixel starts again from one frame.
    #[reflect(
        @CvarRange::new(1.0, 64.0),
        @CvarHelp("Frames the indirect light averages over (more is steadier, fewer reacts faster).")
    )]
    pub screen_probe_max_frames_accumulated: f32,
    /// Spatial denoise of the indirect light after the temporal accumulation:
    /// how much nearby pixels on the same surface count. It weighs by
    /// 1/√frames, so it acts mostly where the history is short (motion,
    /// disocclusions) and a still image keeps its detail; 0 turns it off.
    #[reflect(
        @CvarRange::new(0.0, 4.0),
        @CvarHelp("Smoothing of the indirect light across nearby pixels, strongest while the view moves (0 is off).")
    )]
    pub screen_probe_denoise: f32,
    /// `gi.Reflections.Temporal.MaxFramesAccumulated` (R08-19): frames the
    /// traced reflections average over once a pixel has a steady history. The
    /// history is held within the spread of the rays of this frame (tighter
    /// while the view moves), so reflections follow moving lights and do not
    /// trail behind.
    #[reflect(
        @CvarRange::new(1.0, 64.0),
        @CvarHelp("Frames the reflections average over (more is steadier, fewer reacts faster).")
    )]
    pub reflections_max_frames_accumulated: f32,
    /// Spatial filter of the traced reflections after the accumulation: each
    /// pixel averages its neighbours on the same surface over the footprint of
    /// its specular lobe (roughness × hit distance), so rough reflections lose
    /// their noise and mirrors stay sharp. Scales that footprint; 0 turns it off.
    #[reflect(
        @CvarRange::new(0.0, 4.0),
        @CvarHelp("Smoothing of rough reflections across nearby pixels (0 is off).")
    )]
    pub reflections_denoise: f32,
    /// Maximum distance from the active Patina camera, in metres, at which bulk
    /// Facet foliage instances (`FacetInstances`) enter Patina's SDF, surface
    /// cache and hardware ray tracing. 0 disables foliage proxies.
    /// Every tree is an entity with tens of cards: 256 of them within 120 m cost
    /// up to ten milliseconds of CPU a frame in a wood, for light that beyond the
    /// nearest trees is hardly seen.
    #[reflect(
        @CvarRange::new(0.0, 500.0),
        @CvarHelp("Distance limit (in metres) for Facet foliage in Patina GI and hardware RT (0 disables).")
    )]
    pub foliage_rt_distance: f32,
    /// Maximum number of bulk Facet foliage instances simultaneously active in
    /// Patina's SDF, surface cache and hardware ray tracing.
    #[reflect(
        @CvarRange::new(0.0, 4096.0),
        @CvarHelp("Maximum number of nearby Facet foliage instances tracked by Patina GI and hardware RT.")
    )]
    pub foliage_rt_max_instances: u32,
    /// The share of the sky that the crown of a tree lets through to what is under it.
    /// The trees of the foliage are in Patina's scene as solid shapes with the outline of
    /// their crowns: a ray that ends in one would bring no sky at all, and the ground of a
    /// wood, which no ray leaves without meeting a crown, would be black. A real crown has
    /// gaps. 0 makes the crowns solid.
    #[reflect(
        @CvarRange::new(0.0, 1.0),
        @CvarHelp("How much of the light of the sky gets through the crown of a tree to what is under it (0: the crowns are solid).")
    )]
    pub crown_openness: f32,
    /// How much of the shadow that the characters leave in the indirect light there is, 0 to 1
    /// (see [`super::body_shadows`]). 0 turns it off, and then it costs nothing.
    #[reflect(
        @CvarRange::new(0.0, 1.0),
        @CvarHelp("Strength of the soft shadow of characters in the indirect light, on the ground, on walls and on each other (0 is off).")
    )]
    pub character_shadows: f32,
    /// Ceiling of the folder where the distance fields of the meshes are kept from one run to
    /// the next, in MiB: beyond it, those that no game read for longest go away. All the games
    /// of the user share it. 0 keeps nothing, and every run makes its fields again.
    #[reflect(
        @CvarRange::new(0.0, 65536.0),
        @CvarHelp("Disk space for the distance fields kept between runs, in MiB (0 keeps nothing).")
    )]
    pub saved_fields_mib: u32,
}

impl Default for PatinaSettings {
    fn default() -> Self {
        Self {
            lighting_data_format: LightingDataFormat::default(),
            cached_lighting_pre_exposure_ev: 4.0,
            trace_distance_scale: 1.0,
            radiance_cache: true,
            hardware_ray_tracing: false,
            screen_probe_spatial_filter_passes: 3,
            screen_probe_max_frames_accumulated: 20.0,
            screen_probe_denoise: 2.0,
            crown_openness: 0.2,
            reflections_max_frames_accumulated: 32.0,
            reflections_denoise: 1.0,
            foliage_rt_distance: 70.0,
            foliage_rt_max_instances: 96,
            character_shadows: 1.0,
            saved_fields_mib: 2048,
        }
    }
}

impl PatinaSettings {
    /// `preExposure = 1 / 2^EV`: multiplies the light before storing it in the cache.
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
