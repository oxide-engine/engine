//! Rendering scalability: the quality limits of the game, as console
//! variables `r.*` (see `docs/console-variables.md`).
//!
//! The [`RenderSettings`] decide the look of the scene; [`RenderScalability`]
//! puts a cap on the cost and applies to all cameras. The defaults are the
//! quality a game starts with, High (`scalability_groups`): what a scene asks
//! above it waits for Ultra. The editor view has its own limits on top (`editor_quality` in
//! `oxide_runtime`): the lowest one always applies.
//!
//! - virtual geometry: in the extraction of Facet ([`FacetScalability`]);
//! - clouds and height fog: in the extraction ([`RenderScalability::clouds`],
//!   [`RenderScalability::height_fog`]);
//! - SSR, contact shadows, motion blur, SSAO, Patina quality: on the cameras, before putting the
//!   Bevy components ([`RenderScalability::limit_camera`]);
//! - the resolution the game is drawn in: on the cameras that draw in a window
//!   ([`view_resolution`](crate::view_resolution));
//! - the relief of the ground: read by the terrain ([`TerrainScalability`]);
//! - shadow maps: the `DirectionalLightShadowMap` and
//!   `PointLightShadowMap` resources ([`apply_shadow_maps`]);
//! - water: read by the water's drawing, wakes and spray, and by Patina for
//!   the water's reflection rays ([`WaterScalability`]).

use crate::patina::PatinaQuality;
use crate::settings::{AmbientOcclusionQuality, CloudsSettings, HeightFogSettings, RenderSettings};
use bevy::light::{DirectionalLightShadowMap, PointLightShadowMap};
use bevy::prelude::*;
use oxide_cvar::{CvarAppExt, CvarHelp, CvarName, CvarRange, CvarZeroIsNoLimit};

/// The rendering quality limits, registered as `r.*`.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Default, Clone)]
pub struct RenderScalability {
    #[reflect(@CvarRange::new(0.0, 100.0), @CvarHelp("How much of the resolution of the window the game is drawn in, per side (25 to 100). 0 is what the antialiasing wants: 67 with TSR and FSR, 100 with the others. Below 100, with TSR, FSR or TAA, the frames before fill in the rest."))]
    pub screen_percentage: f32,
    #[reflect(@CvarRange::new(1.0, 12.0), @CvarHelp("With TSR or TAA, how close to a pixel a sample must fall to count for it: higher is sharper, lower is smoother. 2.3 is the wide filter of most temporal anti-aliasing."))]
    pub temporal_sharpness: f32,
    pub fsr: FsrScalability,
    pub clouds: CloudsScalability,
    pub facet: FacetScalability,
    pub height_fog: HeightFogScalability,
    pub ssr: ScreenSpaceReflectionsScalability,
    pub contact_shadows: ContactShadowsScalability,
    pub motion_blur: MotionBlurScalability,
    pub shadows: ShadowsScalability,
    pub ssao: AmbientOcclusionScalability,
    pub streaming: StreamingScalability,
    pub vt: VirtualTextureScalability,
    pub patina: PatinaScalability,
    pub terrain: TerrainScalability,
    pub weather: WeatherScalability,
    pub water: WaterScalability,
    pub displacement: DisplacementScalability,
}

impl Default for RenderScalability {
    fn default() -> Self {
        Self {
            screen_percentage: 0.0,
            temporal_sharpness: 6.0,
            fsr: default(),
            clouds: default(),
            facet: default(),
            height_fog: default(),
            ssr: default(),
            contact_shadows: default(),
            motion_blur: default(),
            shadows: default(),
            ssao: default(),
            streaming: default(),
            vt: default(),
            patina: default(),
            terrain: default(),
            weather: default(),
            water: default(),
            displacement: default(),
        }
    }
}

/// `r.fsr.*`: AMD FSR 3.1, when it is the antialiasing of a camera ([`fsr`](crate::fsr)).
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct FsrScalability {
    #[reflect(@CvarRange::new(0.0, 4.0), @CvarHelp("With FSR, how much less the frames before count where see-through things (particles, glass, water) changed the picture: they have no motion of their own. Higher leaves less of a trail behind them, lower is steadier. 0: they are treated like the rest, and the pass that finds them does not run."))]
    pub reactive_mask: f32,
}

impl Default for FsrScalability {
    fn default() -> Self {
        Self { reactive_mask: 1.0 }
    }
}

/// `r.displacement.*`: the meshes that a material with Displacement subdivides.
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct DisplacementScalability {
    #[reflect(@CvarRange::new(100_000.0, 100_000_000.0), @CvarHelp("Most triangles that the meshes subdivided for Displacement have together. Beyond it the heaviest get longer edges."))]
    pub max_triangles: u32,
    #[reflect(@CvarRange::new(0.0, 1000.0), @CvarZeroIsNoLimit, @CvarHelp("How far from the camera Displacement moves and subdivides the meshes, in metres: it fades before it ends. 0 has no end. A material can have a distance of its own."))]
    pub max_distance: f32,
}

impl Default for DisplacementScalability {
    fn default() -> Self {
        Self { max_triangles: 8_000_000, max_distance: 25.0 }
    }
}

/// `r.water.*`: what the water draws and simulates around the camera. The
/// waves the gameplay reads do not change: the query keeps every cascade.
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct WaterScalability {
    #[reflect(@CvarRange::new(1.0, 4.0), @CvarHelp("Most wave cascades the water draws (1 to 4): fewer drops the finest ripples first. Floating bodies still feel every cascade."))]
    pub max_cascades: u32,
    #[reflect(@CvarHelp("The water reflects what is on screen (0: only the sky and Patina's rays)."))]
    pub screen_reflections: bool,
    #[reflect(@CvarHelp("Patina's rays reflect what is off screen in the water, when the camera has Patina (0 turns them off)."))]
    pub traced_reflections: bool,
    #[reflect(@CvarHelp("Caustics: the sunlight the waves focus on what is under them (0 turns them off)."))]
    pub caustics: bool,
    #[reflect(@CvarRange::new(0.0, 1.0), @CvarHelp("Scales the spray of bows and falls (0 to 1)."))]
    pub spray_density: f32,
    #[reflect(@CvarHelp("Wakes of floating bodies around the camera (0 turns them off: no waves behind boats)."))]
    pub wakes: bool,
}

impl Default for WaterScalability {
    fn default() -> Self {
        Self { max_cascades: 4, screen_reflections: true, traced_reflections: true, caustics: true, spray_density: 1.0, wakes: true }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct WeatherScalability {
    #[reflect(@CvarRange::new(0.0, 1.0), @CvarHelp("Scales how many drops, flakes and grains of dust the weather draws (0 to 1)."))]
    pub precipitation_density: f32,
    #[reflect(@CvarHelp("Heavy rain beyond the drops around the camera, drawn as layers (0 turns them off)."))]
    pub far_rain: bool,
    #[reflect(@CvarRange::new(0.0, 1.0), @CvarHelp("Strength of lightning flashes: lower it for players sensitive to them (0 leaves a soft glow)."))]
    pub lightning_flash: f32,
}

impl Default for WeatherScalability {
    fn default() -> Self {
        Self { precipitation_density: 1.0, far_rain: true, lightning_flash: 1.0 }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct CloudsScalability {
    #[reflect(@CvarRange::new(8.0, 256.0), @CvarHelp("Maximum ray-marching steps of the volumetric clouds."))]
    pub max_steps: u32,
    #[reflect(@CvarHelp("Cloud shadows on the ground (0 skips the shadow pass)."))]
    pub shadows: bool,
    /// With fewer steps the ray must be shortened: 24 steps over 40 km are steps of
    /// 1.6 km, bigger than the clouds, and bands show at the horizon.
    #[reflect(@CvarRange::new(0.0, 1000000.0), @CvarZeroIsNoLimit, @CvarHelp("Farthest cloud distance in meters (0 means no limit)."))]
    pub max_distance: f32,
}

impl Default for CloudsScalability {
    fn default() -> Self {
        // The maximum the clouds use anyway (`GpuClouds`).
        Self { max_steps: 128, shadows: true, max_distance: 0.0 }
    }
}

/// `r.facet.*`: the detail of virtual geometry.
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct FacetScalability {
    #[reflect(@CvarRange::new(0.25, 8.0), @CvarHelp("Pixels the shape of a model may be off when it is simplified from afar: higher is faster, lower is finer."))]
    pub pixel_error: f32,
    #[reflect(@CvarRange::new(0.25, 16.0), @CvarHelp("Texels of a shadow map the shape of what casts the shadow may be off: higher is faster, lower is finer."))]
    pub shadow_error: f32,
    #[reflect(@CvarHelp("Writes in the log every two seconds what virtual geometry examines and draws."))]
    pub stats: bool,
}

impl Default for FacetScalability {
    fn default() -> Self {
        Self { pixel_error: 1.5, shadow_error: 4.0, stats: std::env::args().any(|a| a == "--facet-stats") }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct HeightFogScalability {
    #[reflect(@CvarRange::new(4.0, 128.0), @CvarHelp("Maximum ray-marching steps of the volumetric height fog."))]
    pub max_steps: u32,
}

impl Default for HeightFogScalability {
    fn default() -> Self {
        // The maximum the fog uses anyway (`GpuHeightFog`).
        Self { max_steps: 64 }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct ScreenSpaceReflectionsScalability {
    #[reflect(@CvarHelp("Allows screen-space reflections (0 turns them off on every camera)."))]
    pub enabled: bool,
}

impl Default for ScreenSpaceReflectionsScalability {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct ContactShadowsScalability {
    #[reflect(@CvarHelp("Allows contact shadows (0 turns them off on every camera)."))]
    pub enabled: bool,
}

impl Default for ContactShadowsScalability {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct MotionBlurScalability {
    #[reflect(@CvarRange::new(0.0, 32.0), @CvarHelp("Maximum motion blur samples per side (0 turns motion blur off)."))]
    pub max_samples: u32,
}

impl Default for MotionBlurScalability {
    fn default() -> Self {
        // The maximum the motion blur uses anyway (`settings::post`).
        Self { max_samples: 16 }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct ShadowsScalability {
    #[reflect(@CvarRange::new(128.0, 16384.0), @CvarHelp("Shadow map size of directional lights, rounded to a power of two."))]
    pub directional_map_size: u32,
    #[reflect(@CvarRange::new(64.0, 8192.0), @CvarHelp("Shadow map size of point and spot lights, rounded to a power of two."))]
    pub point_map_size: u32,
    #[reflect(@CvarHelp("Shadows of the sun as soft as its size makes them: sharp next to what casts them, softer farther away. Off: the same edge everywhere."))]
    pub soft_sun: bool,
    #[reflect(@CvarHelp("The shadow map of a spot or point light is drawn again only when something in front of it changes. Off: at every frame."))]
    pub still_lights: bool,
    #[reflect(@CvarRange::new(1.0, 10.0), @CvarHelp("The most cascades the shadows of a sun are split in. A sun gets as many as it takes for no cascade to be more than three times as deep as the one before, up to this."))]
    pub sun_cascades: u32,
    #[reflect(@CvarRange::new(0.05, 4.0), @CvarHelp("How far the shadows of a sun reach, as a share of what its level asks for."))]
    pub sun_distance: f32,
    #[reflect(@CvarRange::new(0.0, 2000.0), @CvarZeroIsNoLimit, @CvarHelp("How far from the camera a plant casts a shadow, in times its height: grass near, trees far. 0: as far as it is seen."))]
    pub plant_reach: f32,
    #[reflect(@CvarName("virtual"), @CvarHelp("Virtual shadow maps for the sun: every pixel gets a shadow texel of about its own size, near and far, and only what the screen looks at is drawn. Off: the cascades. Needs a graphics card that runs Facet."))]
    pub virtual_maps: bool,
    #[reflect(@CvarRange::new(-2.0, 4.0), @CvarHelp("Virtual shadow maps: 0 is a shadow texel of about a screen pixel; each step up halves the resolution and takes a quarter of the pages."))]
    pub virtual_resolution_bias: f32,
    #[reflect(@CvarRange::new(256.0, 8190.0), @CvarHelp("Virtual shadow maps: pages of 128 texels in the pool, 64 kB each."))]
    pub virtual_pool_pages: u32,
    #[reflect(@CvarRange::new(64.0, 4096.0), @CvarHelp("Virtual shadow maps: the most pages drawn in one frame. The others wait, and show a coarser level meanwhile."))]
    pub virtual_pages_per_frame: u32,
    #[reflect(@CvarHelp("Virtual shadow maps: writes how many pages are asked for, kept and drawn in the log, every two seconds."))]
    pub virtual_stats: bool,
    #[reflect(@CvarRange::new(0.0, 64.0), @CvarHelp("Virtual shadow maps: how far off a surface its shadow is read, along its normal, in shadow texels. Less shows stripes on surfaces the sun grazes, more detaches the shadow from what casts it."))]
    pub virtual_normal_offset: f32,
    #[reflect(@CvarRange::new(0.0, 64.0), @CvarHelp("Virtual shadow maps: how far off a surface its shadow is read, towards the sun, in shadow texels."))]
    pub virtual_depth_offset: f32,
    #[reflect(@CvarRange::new(0.0, 1000.0), @CvarHelp("Virtual shadow maps: where a shadow texel is up to this many millimetres wide, what moves (leaves in the wind, objects) is drawn again at every frame and its shadow moves with it. Farther away the shadow of what sways stands still. 0: nothing is drawn again."))]
    pub virtual_moving_texel: f32,
    #[reflect(@CvarRange::new(0.0, 2048.0), @CvarHelp("Virtual shadow maps: the most pages drawn again at every frame for what moves."))]
    pub virtual_moving_pages: u32,
    #[reflect(@CvarRange::new(0.0, 100.0), @CvarHelp("Virtual shadow maps: what moves is not drawn with shadow texels finer than this many millimetres, however near the camera is. Finer costs more at every frame; what stands still is as fine as the screen either way."))]
    pub virtual_moving_finest_texel: f32,
    #[reflect(@CvarRange::new(1.0, 8.0), @CvarHelp("Virtual shadow maps: shadow texels the shape of what moves may be off by. What stands still is drawn once, to a texel; what moves is drawn at every frame, and its shadow goes through a penumbra and moves. With more than 2 one of the levels near the camera is not drawn, but filled from the next."))]
    pub virtual_moving_error: f32,
}

impl Default for ShadowsScalability {
    fn default() -> Self {
        Self {
            directional_map_size: 2048,
            point_map_size: 512,
            soft_sun: true,
            still_lights: true,
            sun_cascades: 6,
            sun_distance: 1.0,
            plant_reach: 150.0,
            virtual_maps: true,
            virtual_resolution_bias: 0.0,
            virtual_pool_pages: 2048,
            virtual_pages_per_frame: 512,
            virtual_stats: false,
            virtual_normal_offset: 1.5,
            virtual_depth_offset: 1.5,
            virtual_moving_texel: 50.0,
            virtual_moving_pages: 1024,
            virtual_moving_finest_texel: 5.0,
            virtual_moving_error: 3.0,
        }
    }
}

impl ShadowsScalability {
    /// The sizes to give to the shadow maps: powers of two. The pool of the virtual shadow maps
    /// is made of layers of the size of the sun's, each drawn by a pass of its own: not of
    /// small ones, whatever the cascades would have. `virtual_sun`:
    /// [`crate::virtual_shadows::wanted`].
    pub fn sizes(&self, virtual_sun: bool) -> (usize, usize) {
        let sun = power_of_two(self.directional_map_size);
        (if virtual_sun { sun.max(2048) } else { sun }, power_of_two(self.point_map_size))
    }
}

/// `r.streaming.*`: the mips of the textures of the models that stay on the GPU
/// (`texture_streaming`).
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct StreamingScalability {
    #[reflect(@CvarHelp("Loads the large mips of the textures of the models only while they are seen. Off: all of them are always loaded."))]
    pub enabled: bool,
    #[reflect(@CvarRange::new(64.0, 32768.0), @CvarHelp("Memory for the textures of the models, in MiB. When what is seen does not fit, the largest textures lose a mip first."))]
    pub pool_mib: u32,
    #[reflect(@CvarRange::new(1.0, 1024.0), @CvarHelp("How much of the textures on their way is copied to the GPU in a frame, in MiB."))]
    pub upload_mib: u32,
}

impl Default for StreamingScalability {
    fn default() -> Self {
        Self { enabled: true, pool_mib: 2048, upload_mib: 16 }
    }
}

/// `r.vt.*`: the streaming virtual textures ([`virtual_texture::stream`](crate::virtual_texture::stream)).
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct VirtualTextureScalability {
    #[reflect(@CvarRange::new(16.0, 4096.0), @CvarHelp("Video memory of the tiles of the virtual textures, in MiB, however many and large the textures are. When what is seen does not fit, everything gets a little blurred."))]
    pub pool_mib: u32,
    #[reflect(@CvarRange::new(1.0, 512.0), @CvarHelp("Tiles of the virtual textures copied to the GPU in a frame at most, 18 KiB each. More of them make the picture sharp sooner when the camera turns."))]
    pub upload_tiles: u32,
}

impl Default for VirtualTextureScalability {
    fn default() -> Self {
        Self { pool_mib: 256, upload_tiles: 64 }
    }
}

/// `r.terrain.*`: the shape of the ground near the camera ([`ground`](crate::ground)).
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct TerrainScalability {
    #[reflect(@CvarHelp("Gives the ground near the camera the relief of its layers (their Displacement). Off: the ground is as smooth as its samples."))]
    pub displacement: bool,
    #[reflect(@CvarRange::new(8.0, 512.0), @CvarHelp("Metres from the camera where the relief of the ground has gone flat."))]
    pub displacement_distance: f32,
    #[reflect(@CvarRange::new(256.0, 4096.0), @CvarHelp("Texels per side of each level of the shape of the ground (relief and height), rounded to a power of two: 1024 is a centimetre near the camera and 50 MB."))]
    pub virtual_texture_size: u32,
    #[reflect(@CvarHelp("The terrains with a virtual texture read their look from its pages. Off: they work out their layers at every pixel, as those without one."))]
    pub virtual_texture: bool,
    #[reflect(@CvarRange::new(8.0, 2048.0), @CvarHelp("Video memory of the pages of the virtual texture of the ground, in MiB, for the terrains that do not say their own. Less than what is seen needs makes the ground blurred."))]
    pub virtual_texture_mib: u32,
    #[reflect(@CvarRange::new(1.0, 64.0), @CvarHelp("Pages of the virtual texture of the ground drawn in a frame at most, of 128 texels per side. More of them make the ground sharp sooner when the camera turns, and take more time in those frames."))]
    pub virtual_texture_pages: u32,
    #[reflect(@CvarHelp("Compresses the pages of the virtual texture of the ground (BC7 and BC5): 3 bytes per texel in place of 8."))]
    pub virtual_texture_compression: bool,
}

impl Default for TerrainScalability {
    fn default() -> Self {
        Self {
            displacement: true,
            displacement_distance: 64.0,
            virtual_texture_size: 1024,
            virtual_texture: true,
            virtual_texture_mib: 160,
            virtual_texture_pages: 32,
            virtual_texture_compression: true,
        }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct AmbientOcclusionScalability {
    #[reflect(@CvarHelp("Highest SSAO quality: Low, Medium, High or Ultra."))]
    pub max_quality: AmbientOcclusionQuality,
}

impl Default for AmbientOcclusionScalability {
    fn default() -> Self {
        Self { max_quality: AmbientOcclusionQuality::High }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct PatinaScalability {
    #[reflect(@CvarHelp("Highest global illumination quality: Low, Medium, High or Ultra."))]
    pub max_quality: PatinaQuality,
    #[reflect(@CvarRange::new(16.0, 256.0), @CvarHelp("Video memory of the distance fields of the meshes, in MiB. A level that needs more gets coarser fields, the heaviest meshes first."))]
    pub distance_field_mib: u32,
}

impl Default for PatinaScalability {
    fn default() -> Self {
        Self { max_quality: PatinaQuality::High, distance_field_mib: 64 }
    }
}

impl RenderScalability {
    /// The settings of a camera within the limits (SSR, contact shadows,
    /// motion blur, SSAO, Patina). Clouds and fog are limited in the extraction.
    pub fn limit_camera(&self, s: &mut RenderSettings) {
        s.global_illumination.quality = s.global_illumination.quality.min(self.patina.max_quality);
        s.screen_space_reflections.enabled &= self.ssr.enabled;
        s.contact_shadows.enabled &= self.contact_shadows.enabled;
        s.motion_blur.samples = s.motion_blur.samples.min(self.motion_blur.max_samples);
        if quality_rank(s.ambient_occlusion.quality) > quality_rank(self.ssao.max_quality) {
            s.ambient_occlusion.quality = self.ssao.max_quality;
        }
    }

    /// The clouds within the limits.
    pub fn clouds(&self, clouds: &CloudsSettings) -> CloudsSettings {
        let mut clouds = clouds.clone();
        clouds.steps = clouds.steps.min(self.clouds.max_steps);
        if self.clouds.max_distance > 0.0 {
            clouds.distance = clouds.distance.min(self.clouds.max_distance);
        }
        if !self.clouds.shadows {
            clouds.shadow_strength = 0.0;
        }
        clouds
    }

    /// The height fog within the limits.
    pub fn height_fog(&self, fog: &HeightFogSettings) -> HeightFogSettings {
        let mut fog = fog.clone();
        fog.steps = fog.steps.min(self.height_fog.max_steps);
        fog
    }
}

fn quality_rank(quality: AmbientOcclusionQuality) -> u8 {
    match quality {
        AmbientOcclusionQuality::Low => 0,
        AmbientOcclusionQuality::Medium => 1,
        AmbientOcclusionQuality::High => 2,
        AmbientOcclusionQuality::Ultra => 3,
    }
}

/// The nearest power of two (at equal distance, the larger one).
fn power_of_two(size: u32) -> usize {
    let size = size.max(1);
    let up = size.next_power_of_two();
    let down = up >> 1;
    let nearest = if down > 0 && size - down < up - size { down } else { up };
    nearest as usize
}

/// Where the shadow maps are applied: whoever changes them afterwards (the editor
/// view) must be put `.after` this set.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScalabilitySystems;

/// Registers the resource as `r.*` and the shadow map system.
pub(crate) fn build(app: &mut App) {
    app.register_type::<RenderScalability>()
        .register_cvars::<RenderScalability>("r")
        .add_systems(PostUpdate, apply_shadow_maps.in_set(ScalabilitySystems));
    crate::scalability_groups::build(app);
}

/// The shadow maps take the sizes of `r.shadows.*` when they change
/// (also on the first frame).
pub fn apply_shadow_maps(
    scalability: Res<RenderScalability>,
    support: Option<Res<crate::facet::FacetSupport>>,
    directional: Option<ResMut<DirectionalLightShadowMap>>,
    point: Option<ResMut<PointLightShadowMap>>,
) {
    if !scalability.is_changed() {
        return;
    }
    let (sun, lamps) = scalability.shadows.sizes(crate::virtual_shadows::wanted(&scalability.shadows, support.as_deref()));
    if let Some(mut directional) = directional
        && directional.size != sun
    {
        directional.size = sun;
    }
    if let Some(mut point) = point
        && point.size != lamps
    {
        point.size = lamps;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::IntoSystem;

    #[test]
    fn what_high_allows_stays() {
        let scalability = RenderScalability::default();
        let mut settings = RenderSettings::default();
        settings.ambient_occlusion.quality = AmbientOcclusionQuality::High;
        settings.screen_space_reflections.enabled = true;
        settings.contact_shadows.enabled = true;
        settings.motion_blur.samples = 16;
        settings.clouds.steps = 128;
        settings.height_fog.steps = 64;
        let before = settings.clone();
        scalability.limit_camera(&mut settings);
        assert_eq!(settings, before);
        assert_eq!(scalability.clouds(&settings.clouds), settings.clouds);
        assert_eq!(scalability.height_fog(&settings.height_fog), settings.height_fog);
    }

    #[test]
    fn limits_only_lower() {
        let mut scalability = RenderScalability::default();
        scalability.clouds.max_steps = 8;
        scalability.clouds.shadows = false;
        scalability.height_fog.max_steps = 16;
        scalability.ssr.enabled = false;
        scalability.contact_shadows.enabled = false;
        scalability.motion_blur.max_samples = 1;
        scalability.ssao.max_quality = AmbientOcclusionQuality::Medium;
        scalability.patina.max_quality = PatinaQuality::Low;

        let mut settings = RenderSettings::default();
        settings.screen_space_reflections.enabled = true;
        settings.contact_shadows.enabled = true;
        settings.motion_blur.samples = 4;
        settings.ambient_occlusion.quality = AmbientOcclusionQuality::Ultra;
        scalability.limit_camera(&mut settings);
        assert!(!settings.screen_space_reflections.enabled);
        assert!(!settings.contact_shadows.enabled);
        assert_eq!(settings.motion_blur.samples, 1);
        assert_eq!(settings.ambient_occlusion.quality, AmbientOcclusionQuality::Medium);
        assert_eq!(settings.global_illumination.quality, PatinaQuality::Low);

        // A quality that is already lower stays.
        settings.ambient_occlusion.quality = AmbientOcclusionQuality::Low;
        scalability.limit_camera(&mut settings);
        assert_eq!(settings.ambient_occlusion.quality, AmbientOcclusionQuality::Low);

        let clouds = scalability.clouds(&CloudsSettings { steps: 64, ..default() });
        assert_eq!(clouds.steps, 8);
        assert_eq!(clouds.distance, CloudsSettings::default().distance, "0 means no limit");
        scalability.clouds.max_distance = 15000.0;
        let clouds = scalability.clouds(&CloudsSettings { distance: 40000.0, ..default() });
        assert_eq!(clouds.distance, 15000.0);
        assert_eq!(scalability.clouds(&CloudsSettings { distance: 9000.0, ..default() }).distance, 9000.0);
        assert_eq!(clouds.shadow_strength, 0.0);
        assert_eq!(scalability.height_fog(&HeightFogSettings { steps: 12, ..default() }).steps, 12);
        assert_eq!(scalability.height_fog(&HeightFogSettings { steps: 64, ..default() }).steps, 16);
    }

    #[test]
    fn shadow_sizes_are_powers_of_two() {
        assert_eq!(power_of_two(2048), 2048);
        assert_eq!(power_of_two(3000), 2048);
        assert_eq!(power_of_two(3072), 4096);
        assert_eq!(power_of_two(1), 1);
        let shadows = ShadowsScalability { directional_map_size: 1000, point_map_size: 500, ..default() };
        assert_eq!(shadows.sizes(false), (1024, 512));
        assert_eq!(shadows.sizes(true), (2048, 512));
    }

    #[test]
    fn cvars_drive_the_shadow_maps() {
        let mut app = App::new();
        app.add_plugins(oxide_cvar::CvarPlugin)
            .init_resource::<DirectionalLightShadowMap>()
            .init_resource::<PointLightShadowMap>();
        build(&mut app);
        let names = app.world().resource::<oxide_cvar::CvarRegistry>().names().join(" ");
        for name in [
            "r.fsr.reactive_mask",
            "r.clouds.max_steps",
            "r.clouds.shadows",
            "r.clouds.max_distance",
            "r.height_fog.max_steps",
            "r.ssr.enabled",
            "r.contact_shadows.enabled",
            "r.motion_blur.max_samples",
            "r.shadows.directional_map_size",
            "r.shadows.soft_sun",
            "r.shadows.still_lights",
            "r.shadows.virtual",
            "r.shadows.virtual_resolution_bias",
            "r.shadows.point_map_size",
            "r.ssao.max_quality",
            "r.patina.max_quality",
            "r.patina.distance_field_mib",
        ] {
            assert!(names.contains(name), "{name} missing from {names}");
        }
        app.update();
        assert_eq!(app.world().resource::<DirectionalLightShadowMap>().size, 2048);
        oxide_cvar::set_cvar(app.world_mut(), "r.shadows.directional_map_size", "1000", oxide_cvar::CvarSource::Runtime).unwrap();
        oxide_cvar::set_cvar(app.world_mut(), "r.ssao.max_quality", "low", oxide_cvar::CvarSource::Runtime).unwrap();
        app.update();
        assert_eq!(app.world().resource::<DirectionalLightShadowMap>().size, 1024);
        assert_eq!(app.world().resource::<RenderScalability>().ssao.max_quality, AmbientOcclusionQuality::Low);
    }

    #[test]
    fn systems_initialize_without_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(apply_shadow_maps).initialize(&mut world);
    }
}
