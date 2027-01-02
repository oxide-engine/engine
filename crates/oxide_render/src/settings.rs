//! Rendering settings of a scene: post-processing, sky and fog.
//!
//! [`RenderSettings`] is a component of plain data, saved in the scene and
//! editable from the editor (Render Settings panel, Details, control API):
//! - on a camera it applies to that camera;
//! - on an entity without a camera (usually called "Render Settings") it applies to
//!   all the 3D cameras that do not have their own.
//!
//! [`RenderSettingsPlugin`] translates it into Bevy's components (`Tonemapping`,
//! `Exposure`/`AutoExposure`, `Bloom`, SSAO, TAA/SMAA/FXAA, `ColorGrading`,
//! `DistanceFog`, `VolumetricFog`, `AtmosphereSettings`) only when it changes.
//! Cameras without settings (neither their own nor global) stay as the game
//! created them. Everything works with the deferred path, Facet and Patina.
//!
//! The physical sky uses Bevy's `Atmosphere`: an internal entity (planet)
//! created here, and as the sun the most intense `DirectionalLight` of the scene, to which
//! are added the disk (`SunDisk`) and, with volumetric fog, the
//! `VolumetricLight`. The volumetric fog boxes are entities with
//! `FogVolume`, saved in the scene. The volumetric height fog
//! ([`HeightFogSettings`]) is an Oxide pass: [`crate::height_fog`].
//! Depth of field, motion blur, lens effects, screen-space reflections
//! and contact shadows live in [`post`].

use bevy::anti_alias::fxaa::Fxaa;
use bevy::anti_alias::smaa::Smaa;
use bevy::anti_alias::taa::TemporalAntiAliasing;
use bevy::camera::{Exposure, Hdr};
use bevy::core_pipeline::prepass::DeferredPrepass;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::light::atmosphere::ScatteringMedium;
use bevy::light::{
    Atmosphere, AtmosphereEnvironmentMapLight, EnvironmentMapLight, GeneratedEnvironmentMapLight, SunDisk, VolumetricFog, VolumetricLight,
};
use bevy::pbr::{AtmosphereEnvironmentMap, AtmosphereSettings, DistanceFog, FogFalloff, ScreenSpaceAmbientOcclusion, ScreenSpaceAmbientOcclusionQualityLevel};
use bevy::curve::cubic_splines::LinearSpline;
use bevy::post_process::auto_exposure::{AutoExposure, AutoExposureCompensationCurve, AutoExposurePlugin};
use bevy::post_process::bloom::{Bloom, BloomCompositeMode, BloomPrefilter};
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::camera::{MipBias, TemporalJitter};
use bevy::render::extract_component::ExtractComponent;
use bevy::render::view::{ColorGrading, Msaa};

mod post;
pub use post::*;

pub use crate::resolved::{LevelRenderSettings, ResolvedRenderSettings};
use crate::fsr::WantsFsr;
use crate::view_resolution::SuperResolution;

/// The entities created by the renderer on behalf of the scene (atmosphere
/// planet): they are not the game's, the runtime hides them from the editor and
/// does not save them. On cameras it also applies in the renderer: the
/// viewport visualizers skip them.
#[derive(Component, Clone, Default, ExtractComponent)]
#[extract_component_filter(With<Camera>)]
#[extract_app(RenderApp)]
pub struct RenderInternal;

/// An internal camera that shoots the scene (probe bake): it sees the
/// physical sky, the height fog and the clouds of the global settings,
/// but no post-processing. It goes together with [`RenderInternal`].
#[derive(Component, Clone, Default)]
pub struct SceneCapture;

#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct RenderSettings {
    pub tonemapping: Tonemapping,
    pub exposure: ExposureSettings,
    pub bloom: BloomSettings,
    pub ambient_occlusion: AmbientOcclusionSettings,
    pub anti_aliasing: AntiAliasing,
    pub color_grading: ColorGradingSettings,
    pub sky: SkySettings,
    pub fog: FogSettings,
    pub volumetric_fog: VolumetricFogSettings,
    /// Scenes saved before the height fog do not have it.
    #[reflect(default)]
    pub height_fog: HeightFogSettings,
    /// Scenes saved before the clouds do not have them.
    #[reflect(default)]
    pub clouds: CloudsSettings,
    pub global_illumination: GlobalIlluminationSettings,
    // Lens and screen effects (`post`): scenes saved before do not have them.
    #[reflect(default)]
    pub depth_of_field: DepthOfFieldSettings,
    #[reflect(default)]
    pub motion_blur: MotionBlurSettings,
    #[reflect(default)]
    pub chromatic_aberration: ChromaticAberrationSettings,
    #[reflect(default)]
    pub vignette: VignetteSettings,
    #[reflect(default)]
    pub lens_distortion: LensDistortionSettings,
    #[reflect(default)]
    pub sharpening: SharpeningSettings,
    #[reflect(default)]
    pub film_grain: FilmGrainSettings,
    /// Scenes saved before lens flares do not have it.
    #[reflect(default)]
    pub lens_flare: LensFlareSettings,
    #[reflect(default)]
    pub screen_space_reflections: ScreenSpaceReflectionsSettings,
    #[reflect(default)]
    pub contact_shadows: ContactShadowsSettings,
}

/// The antialiasing of a camera in place of that of the [`RenderSettings`]:
/// the editor view chooses its own without touching the scene.
#[derive(Component, Clone, Copy, PartialEq, Debug)]
pub struct ViewAntiAliasing(pub AntiAliasing);

/// Who decides whether the camera uses Patina.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum GlobalIlluminationMode {
    /// As the game created it; if it has Patina, the quality below applies.
    #[default]
    Game,
    /// No Patina: Bevy's ambient light.
    Off,
    /// Patina on with the quality below.
    Patina,
}

/// Global illumination (Patina) and its scalability levels.
#[derive(Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct GlobalIlluminationSettings {
    pub mode: GlobalIlluminationMode,
    pub quality: crate::patina::PatinaQuality,
    /// With Patina, the share of the open sky that lights also what the sky does not reach.
    /// 0 is the light there is: a room is as dark as its windows
    /// leave it. A little (0.02 to 0.1) makes the depth of an interior readable, evenly and from
    /// nowhere.
    pub sky_leaking: f32,
}

/// The tone curve of a level that does not choose one: filmic, with a toe that lets
/// shadows go dark and a slope above one around middle grey, so a picture keeps the
/// contrast of its light instead of flattening it. The other curves stay a choice of the
/// level (`tonemapping`).
pub const DEFAULT_TONEMAPPING: Tonemapping = Tonemapping::AcesFitted;

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            tonemapping: DEFAULT_TONEMAPPING,
            exposure: ExposureSettings::default(),
            bloom: BloomSettings::default(),
            ambient_occlusion: AmbientOcclusionSettings::default(),
            anti_aliasing: AntiAliasing::Smaa,
            color_grading: ColorGradingSettings::default(),
            sky: SkySettings::default(),
            fog: FogSettings::default(),
            volumetric_fog: VolumetricFogSettings::default(),
            height_fog: HeightFogSettings::default(),
            clouds: CloudsSettings::default(),
            global_illumination: GlobalIlluminationSettings::default(),
            depth_of_field: DepthOfFieldSettings::default(),
            motion_blur: MotionBlurSettings::default(),
            chromatic_aberration: ChromaticAberrationSettings::default(),
            vignette: VignetteSettings::default(),
            lens_distortion: LensDistortionSettings::default(),
            sharpening: SharpeningSettings::default(),
            film_grain: FilmGrainSettings::default(),
            lens_flare: LensFlareSettings::default(),
            screen_space_reflections: ScreenSpaceReflectionsSettings::default(),
            contact_shadows: ContactShadowsSettings::default(),
        }
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum ExposureMode {
    #[default]
    Manual,
    /// Automatic adaptation to the luminance histogram (`AutoExposure`), on top of the
    /// exposure of the Sky when it sets one: the light of the day, then the eye.
    Auto,
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct ExposureSettings {
    pub mode: ExposureMode,
    /// Manual EV100 (9.7 is Bevy's default; 15 for direct sun).
    pub ev100: f32,
    /// Range of the automatic exposure, in EV.
    pub auto_min_ev: f32,
    pub auto_max_ev: f32,
    /// How much of the difference in light the camera makes up for: with 1 every
    /// picture is as bright as any other (its average at [`exposure_key`]), with
    /// 0.5 a wood stays darker than a meadow, as for an eye.
    pub auto_strength: f32,
    /// Adaptation speed (EV per second) towards light and towards dark.
    pub auto_speed_brighten: f32,
    pub auto_speed_darken: f32,
}

impl ExposureSettings {
    /// The range of the automatic exposure, in order and never empty.
    fn auto_range(&self) -> (f32, f32) {
        let min = self.auto_min_ev.min(self.auto_max_ev);
        (min, self.auto_max_ev.max(self.auto_min_ev).max(min + 0.01))
    }
}

impl Default for ExposureSettings {
    fn default() -> Self {
        Self {
            mode: ExposureMode::Manual,
            ev100: Exposure::default().ev100,
            auto_min_ev: -8.0,
            auto_max_ev: 8.0,
            auto_strength: 1.0,
            auto_speed_brighten: 3.0,
            auto_speed_darken: 1.0,
        }
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum BloomMode {
    #[default]
    EnergyConserving,
    Additive,
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct BloomSettings {
    pub enabled: bool,
    pub intensity: f32,
    pub low_frequency_boost: f32,
    /// Luminance threshold below which the pixels do not contribute (0 = all).
    pub threshold: f32,
    pub threshold_softness: f32,
    pub mode: BloomMode,
}

impl Default for BloomSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: Bloom::NATURAL.intensity,
            low_frequency_boost: Bloom::NATURAL.low_frequency_boost,
            threshold: 0.0,
            threshold_softness: 0.0,
            mode: BloomMode::EnergyConserving,
        }
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum AmbientOcclusionQuality {
    Low,
    Medium,
    #[default]
    High,
    Ultra,
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct AmbientOcclusionSettings {
    /// On by default: it is what ties small things to what they stand on.
    pub enabled: bool,
    pub quality: AmbientOcclusionQuality,
    /// Maximum distance of the samples, in metres. On a camera with Patina the occlusion is
    /// short-range ([`crate::patina::ShortRangeOcclusion`]): never farther than the spacing
    /// of the screen probes either, whatever this says.
    pub radius: f32,
    /// Estimated thickness of the objects, in metres (Bevy's occlusion only: a camera
    /// without Patina).
    pub thickness: f32,
}

impl Default for AmbientOcclusionSettings {
    fn default() -> Self {
        let bevy = ScreenSpaceAmbientOcclusion::default();
        Self { enabled: true, quality: AmbientOcclusionQuality::High, radius: bevy.radius, thickness: bevy.constant_object_thickness }
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum AntiAliasing {
    None,
    Fxaa,
    #[default]
    Smaa,
    /// Temporal: uses the motion vectors (Facet's too).
    Taa,
    /// Temporal super resolution: draws fewer pixels than the window has (two thirds per
    /// side, or `r.screen_percentage`) and the frames before fill in the rest.
    Tsr,
    /// AMD FSR 3.1: like TSR, with the algorithm of AMD, on every graphics card.
    Fsr,
}

impl AntiAliasing {
    /// It puts the frames together: motion vectors, jitter, no MSAA.
    pub fn is_temporal(self) -> bool {
        matches!(self, Self::Taa | Self::Tsr | Self::Fsr)
    }
}

/// Color correction, like Bevy's `ColorGrading` (which cannot be saved:
/// it has a `Range`). The default values do not change the image.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct ColorGradingSettings {
    /// Exposure in EV added after the camera's.
    pub exposure: f32,
    /// White balance: warm/cool and green/magenta.
    pub temperature: f32,
    pub tint: f32,
    /// Rotation of the hue, in radians.
    pub hue: f32,
    /// Saturation after tonemapping.
    pub post_saturation: f32,
    pub shadows: GradingSection,
    pub midtones: GradingSection,
    pub highlights: GradingSection,
}

impl Default for ColorGradingSettings {
    fn default() -> Self {
        Self {
            exposure: 0.0,
            temperature: 0.0,
            tint: 0.0,
            hue: 0.0,
            post_saturation: 1.0,
            shadows: GradingSection::default(),
            midtones: GradingSection::default(),
            highlights: GradingSection::default(),
        }
    }
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct GradingSection {
    pub saturation: f32,
    pub contrast: f32,
    pub gamma: f32,
    pub gain: f32,
    pub lift: f32,
}

impl Default for GradingSection {
    fn default() -> Self {
        Self { saturation: 1.0, contrast: 1.0, gamma: 1.0, gain: 1.0, lift: 0.0 }
    }
}

impl ColorGradingSettings {
    fn to_bevy(&self) -> ColorGrading {
        let section = |s: &GradingSection| bevy::render::view::ColorGradingSection {
            saturation: s.saturation,
            contrast: s.contrast,
            gamma: s.gamma,
            gain: s.gain,
            lift: s.lift,
        };
        let mut grading = ColorGrading {
            shadows: section(&self.shadows),
            midtones: section(&self.midtones),
            highlights: section(&self.highlights),
            ..default()
        };
        grading.global.exposure = self.exposure;
        grading.global.temperature = self.temperature;
        grading.global.tint = self.tint;
        grading.global.hue = self.hue;
        grading.global.post_saturation = self.post_saturation;
        grading
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum SkyMode {
    /// The background color of the camera.
    #[default]
    None,
    /// Physical sky (Bevy's `Atmosphere`) lit by the scene's sun.
    Atmosphere,
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct SkySettings {
    pub mode: SkyMode,
    /// Average color of the ground, for multiple scattering.
    pub ground_albedo: Color,
    /// Apparent size of the sun disk, in degrees (0 = no disk).
    pub sun_disk_degrees: f32,
    pub sun_disk_intensity: f32,
    /// Ambient light and reflections from the sky (generated environment map).
    pub environment_lighting: bool,
    pub environment_intensity: f32,
}

impl Default for SkySettings {
    fn default() -> Self {
        Self {
            mode: SkyMode::None,
            ground_albedo: Color::linear_rgb(0.3, 0.3, 0.3),
            sun_disk_degrees: 0.53,
            sun_disk_intensity: 1.0,
            environment_lighting: true,
            environment_intensity: 1.0,
        }
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum FogFalloffMode {
    Linear,
    #[default]
    Exponential,
    ExponentialSquared,
    /// Extinction and scattering separate, from the visibility (Koschmieder style).
    Atmospheric,
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct FogSettings {
    pub enabled: bool,
    pub color: Color,
    /// Color of the fog looking towards the sun, and how concentrated it is.
    pub sun_color: Color,
    pub sun_exponent: f32,
    pub falloff: FogFalloffMode,
    /// `Linear`: where it starts and where it is full, in metres.
    pub start: f32,
    pub end: f32,
    /// `Exponential` and `ExponentialSquared`.
    pub density: f32,
    /// `Atmospheric`: distance at which an object blends into the sky, in metres.
    pub visibility: f32,
}

impl Default for FogSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            color: Color::srgb(0.6, 0.65, 0.72),
            sun_color: Color::srgb(1.0, 0.92, 0.75),
            sun_exponent: 8.0,
            falloff: FogFalloffMode::Exponential,
            start: 10.0,
            end: 200.0,
            density: 0.02,
            visibility: 300.0,
        }
    }
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct VolumetricFogSettings {
    /// Volumetric fog in the entities with `FogVolume`, lit by the sun.
    pub enabled: bool,
    pub ambient_color: Color,
    pub ambient_intensity: f32,
    pub step_count: u32,
    pub jitter: f32,
}

impl Default for VolumetricFogSettings {
    fn default() -> Self {
        let bevy = VolumetricFog::default();
        Self {
            enabled: false,
            ambient_color: bevy.ambient_color,
            ambient_intensity: bevy.ambient_intensity,
            step_count: bevy.step_count,
            jitter: bevy.jitter,
        }
    }
}

/// Volumetric height fog:
/// dense low down, ever thinner going up, lit by the sun with its
/// shadows (the light rays between the trees) and by the sky.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct HeightFogSettings {
    pub enabled: bool,
    /// Density at the base height: how much light is lost per metre.
    pub density: f32,
    /// Height at which the density equals `density`, in metres.
    pub base_height: f32,
    /// How fast the fog thins going up (1/m): with 0.2 the density
    /// halves every 3.5 m.
    pub falloff: f32,
    /// How many times denser than `density` the fog may get below the base height. 1
    /// keeps it even: a mist that fills a valley up to the base height.
    pub max_growth: f32,
    /// Color of the fog (how much it scatters the light it receives).
    pub color: Color,
    /// Sky light on the fog: color and illuminance in lux. With a Sky in the level
    /// it follows the hour and the clouds, and this is how strong it is: 4000 is
    /// the light of the day as it is, 8000 twice that.
    pub ambient_color: Color,
    pub ambient_intensity: f32,
    /// Multiplies the sun light in the fog.
    pub sun_intensity: f32,
    /// Multiplies the light of point and spot lights in the fog (0 = off).
    #[reflect(default = "one")]
    pub local_lights_intensity: f32,
    /// How much the light keeps going forward (0 uniform, towards 1 halo around the sun).
    pub anisotropy: f32,
    /// Samples along each ray near the camera, up to where the sun shadows
    /// end (past them the fog goes on analytically to the surface): more
    /// means less noise and more cost.
    pub steps: u32,
}

impl Default for HeightFogSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            density: 0.02,
            base_height: 0.0,
            falloff: 0.2,
            max_growth: 8.0,
            color: Color::srgb(0.85, 0.88, 0.92),
            ambient_color: Color::srgb(0.55, 0.65, 0.8),
            ambient_intensity: 4000.0,
            sun_intensity: 1.0,
            local_lights_intensity: 1.0,
            anisotropy: 0.2,
            steps: 32,
        }
    }
}

/// Volumetric clouds: a layer between
/// two heights that follows the curvature of the Earth, lit by the sun and by the
/// sky, moved by the wind (Oxide pass, `clouds.rs`).
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct CloudsSettings {
    pub enabled: bool,
    /// How much sky they cover (0 clear, 1 overcast).
    pub coverage: f32,
    /// How dense they are: how much light is lost per metre inside a cloud.
    pub density: f32,
    /// Height of the base of the clouds, in metres.
    pub bottom_altitude: f32,
    /// Thickness of the layer, in metres.
    pub thickness: f32,
    /// Color of the clouds (how much they scatter the light).
    pub color: Color,
    /// Multiplies the sun light in the clouds.
    pub sun_intensity: f32,
    /// How much sun light bounces inside the clouds: it brightens them at the sides and
    /// below (0 = single scattering only, dark).
    #[reflect(default = "multiple_scattering")]
    pub multiple_scattering: f32,
    /// How much the clouds darken the sun on the ground (0 = no shadows). Only
    /// on deferred cameras.
    #[reflect(default = "one")]
    pub shadow_strength: f32,
    /// Sky light on the clouds: color and intensity as a fraction of the sun.
    #[reflect(default = "sky_blue")]
    pub ambient_color: Color,
    pub ambient_intensity: f32,
    /// Where the wind blows on the ground (X forward, Y right) and its speed in m/s.
    pub wind_direction: Vec2,
    pub wind_speed: f32,
    /// Size of the large shapes, in metres (how wide a pattern of the noise is).
    pub shape_size: f32,
    /// Size of the details on the edges, in metres.
    pub detail_size: f32,
    /// How much the details erode the edges (0..1).
    pub detail_strength: f32,
    /// How far they can be seen, in metres from the camera.
    pub distance: f32,
    /// Samples along each ray: the more there are, the less noise and the higher the cost.
    pub steps: u32,
}

impl CloudsSettings {
    /// The average fraction of the sun light that passes the clouds, for whoever does not
    /// read the shadow map (Patina's GI): the overcast sky for
    /// `coverage`, with clouds the more opaque the denser and thicker they are.
    pub fn average_sun_transmittance(&self) -> f32 {
        if !self.enabled {
            return 1.0;
        }
        // A ray crosses on average a third of the thickness at full density.
        let opacity = 1.0 - (-self.density.max(0.0) * self.thickness.max(0.0) / 3.0).exp();
        1.0 - self.coverage.clamp(0.0, 1.0) * opacity * self.shadow_strength.clamp(0.0, 1.0)
    }
}

impl Default for CloudsSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            coverage: 0.35,
            density: 0.03,
            bottom_altitude: 1500.0,
            thickness: 2000.0,
            color: Color::WHITE,
            sun_intensity: 1.0,
            multiple_scattering: 0.6,
            shadow_strength: 1.0,
            ambient_color: sky_blue(),
            ambient_intensity: 0.12,
            wind_direction: Vec2::new(1.0, 0.0),
            wind_speed: 10.0,
            shape_size: 8000.0,
            detail_size: 600.0,
            detail_strength: 0.35,
            distance: 40_000.0,
            steps: 64,
        }
    }
}

fn multiple_scattering() -> f32 {
    0.6
}

fn sky_blue() -> Color {
    Color::srgb(0.62, 0.74, 0.95)
}

fn one() -> f32 {
    1.0
}

/// What [`apply`] last put on a camera.
struct Applied {
    /// The settings, without the values that are read on every frame elsewhere.
    key: RenderSettings,
    /// Which effects are on ([`crate::resolved::structure`]).
    structure: Vec<u8>,
    /// Whether the physical sky (when there is one) was ready.
    sky: bool,
    /// Whether the camera drew with Patina: Bevy's screen-space reflections depend on it.
    patina: bool,
}

/// The settings already translated on a camera (to avoid redoing it on every frame).
/// Internal state, in a resource and not in components: the editor would show
/// components not readable via BRP.
#[derive(Resource, Default)]
struct Managed {
    /// What is already translated on each camera.
    applied: bevy::platform::collections::HashMap<Entity, Applied>,
    /// The cameras that draw the physical sky.
    sky_cameras: Vec<Entity>,
    /// The light that was given the sun disk.
    sun: Option<Entity>,
    /// The light that was given the `VolumetricLight`.
    volumetric_light: Option<Entity>,
    /// The last curve of the automatic exposure, with what it was made from.
    adaptation: Option<([f32; 4], Handle<AutoExposureCompensationCurve>)>,
    /// The Patina the game gave a camera (`None`: it gave none), kept while the
    /// settings say otherwise ([`patina_for`]).
    game_patina: bevy::platform::collections::HashMap<Entity, Option<crate::patina::Patina>>,
}

impl Managed {
    /// The curve that makes the automatic exposure aim at `key` ([`exposure_key`]) and stop
    /// at `auto_strength` of the way.
    fn adaptation(
        &mut self,
        s: &ExposureSettings,
        key: f32,
        curves: Option<&mut Assets<AutoExposureCompensationCurve>>,
    ) -> Handle<AutoExposureCompensationCurve> {
        let (Some(curves), true) = (curves, s.mode == ExposureMode::Auto) else { return default() };
        let wanted = [s.auto_min_ev, s.auto_max_ev, s.auto_strength, key];
        if let Some((made_from, curve)) = &self.adaptation
            && *made_from == wanted
        {
            return curve.clone();
        }
        let curve = curves.add(adaptation_curve(s, key));
        self.adaptation = Some((wanted, curve.clone()));
        curve
    }
}

/// Where the automatic exposure brings the average of a picture at full strength, in the
/// linear values of the scene after the camera's exposure.
///
/// Under the default tone curve it is 0.26: the value that curve shows as middle grey on
/// the display (code 118 of 255; it shows the 0.18 of a grey card at 96), measured on
/// the calibration scene of the study of 2026-12-29 and checked on the Landscape template
/// (`docs/rendering.md`). The other curves
/// keep the 1.0 of Bevy's meter, two stops and a half above a grey card, because the
/// levels that choose them were tuned with it: for them nothing changes.
pub fn exposure_key(tonemapping: Tonemapping) -> f32 {
    match tonemapping {
        Tonemapping::AcesFitted => 0.26,
        _ => 1.0,
    }
}

/// How much the exposure that a sky gives by the height of the sun
/// ([`crate::sky::daylight_ev100`]) is opened for a tone curve, in stops. The filmic
/// default shows the middle grey half a stop darker than a neutral curve, and at the same
/// exposure faces in the shade go dark. Opening by all of that half stop washes pale
/// ground in the sun and takes the red of a saturated object to the top of its channel;
/// a third of a stop keeps ground in the sun where a neutral curve shows it and the
/// shade readable.
///
/// Measured on the calibration scene of the study of 2026-12-29 (ground of albedo 0.18,
/// sun at 40°, clear sky) and on the start level of a first-person demo, with the opening
/// at 0, 0.3 and 0.53 stops: the ground in the sun at code 119, 135 and 146 of 255 (133
/// under the neutral curve); the shaded front of a crate at 0.036, 0.049 and 0.063 of the
/// display's luminance (0.088); the red channel of a saturated red sphere at 255 on 0,
/// 6.7 and 12.5 % of a close-up (15.6 % in a path tracer).
pub fn daylight_opening(tonemapping: Tonemapping) -> f32 {
    match tonemapping {
        Tonemapping::AcesFitted => 0.3,
        _ => 0.0,
    }
}

/// The compensation, by brightness of the picture in EV: the way to `key`
/// ([`exposure_key`]) for the part the strength asks for, and what is left out of the
/// adaptation for the rest.
fn adaptation_curve(s: &ExposureSettings, key: f32) -> AutoExposureCompensationCurve {
    let strength = s.auto_strength.clamp(0.0, 1.0);
    let key = key.max(1e-4).log2() * strength;
    let (min, max) = s.auto_range();
    AutoExposureCompensationCurve::from_curve(LinearSpline::new([min, max].map(|ev| Vec2::new(ev, ev * (1.0 - strength) + key)))).unwrap_or_default()
}

/// The medium of the Earth's atmosphere (Mars would want a dust phase
/// texture: for now only Earth).
#[derive(Resource)]
struct Media {
    earth: Handle<ScatteringMedium>,
}

pub struct RenderSettingsPlugin;

impl Plugin for RenderSettingsPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<AutoExposurePlugin>() {
            app.add_plugins(AutoExposurePlugin);
        }
        crate::scalability::build(app);
        if !app.is_plugin_added::<oxide_zones::ZonesPlugin>() {
            app.add_plugins(oxide_zones::ZonesPlugin);
        }
        app.register_type::<RenderSettings>()
            .register_type::<GlobalIlluminationSettings>()
            .register_type::<GlobalIlluminationMode>()
            .init_resource::<Managed>()
            .init_resource::<LevelRenderSettings>()
            .add_systems(Startup, create_media)
            .add_observer(forget_view_anti_aliasing)
            // First the planet, then the cameras: the atmosphere's environment probe
            // without the atmosphere already extracted makes Bevy panic.
            .add_systems(
                PostUpdate,
                (crate::resolved::resolve, apply_to_scene, apply_to_cameras, apply_to_captures, default_anti_aliasing)
                    .chain()
                    .after(crate::sky::update_sky)
                    .before(TransformSystems::Propagate),
            );
    }
}

/// Newly created [`SceneCapture`] cameras take sky and readable
/// depth (for height fog and clouds) from the global settings.
fn apply_to_captures(
    mut commands: Commands,
    level: Res<LevelRenderSettings>,
    planets: Query<(), (With<Atmosphere>, With<RenderInternal>)>,
    captures: Query<Entity, Added<SceneCapture>>,
) {
    let Some(s) = level.0.as_ref() else { return };
    for camera in &captures {
        let mut camera = commands.entity(camera);
        if s.height_fog.enabled || s.clouds.enabled {
            let v = &s.volumetric_fog;
            camera.insert(VolumetricFog {
                ambient_color: v.ambient_color,
                ambient_intensity: v.ambient_intensity,
                step_count: v.step_count.max(1),
                jitter: v.jitter,
            });
        }
        if s.sky.mode == SkyMode::Atmosphere && !planets.is_empty() {
            camera.insert(AtmosphereSettings::default());
        }
    }
}

/// Base antialiasing for 3D cameras without [`RenderSettings`] (neither their own
/// nor global). Deferred cameras (Patina, Facet) have MSAA off: without
/// this the games that do not put the settings in the scene (Sponza, the
/// template) would have no antialiasing at all. SMAA is also the default of
/// `RenderSettings`; an antialiasing set by the game itself is respected.
fn default_anti_aliasing(
    mut commands: Commands,
    settings: Query<(), (With<RenderSettings>, Without<Camera>)>,
    cameras: Query<
        (Entity, Option<&Msaa>, Has<Fxaa>, Has<Smaa>, Has<TemporalAntiAliasing>, Option<Ref<ViewAntiAliasing>>),
        (With<Camera3d>, Without<RenderSettings>, Without<RenderInternal>, Without<crate::patina::surface_cache::PatinaInternal>),
    >,
) {
    if !settings.is_empty() {
        return;
    }
    for (camera, msaa, fxaa, smaa, taa, own) in &cameras {
        if let Some(own) = own {
            if own.is_changed() {
                set_anti_aliasing(&mut commands.entity(camera), own.0);
            }
            continue;
        }
        let msaa_off = msaa.is_none_or(|msaa| *msaa == Msaa::Off);
        if msaa_off && !fxaa && !smaa && !taa {
            commands.entity(camera).insert(Smaa::default());
        }
    }
}

/// With the view's choice removed, the antialiasing goes back to the scene's.
fn forget_view_anti_aliasing(removed: On<Remove<ViewAntiAliasing>>, mut commands: Commands, mut managed: ResMut<Managed>) {
    managed.applied.remove(&removed.entity);
    if let Ok(mut camera) = commands.get_entity(removed.entity) {
        camera.remove::<AnyAntiAliasing>();
    }
}

/// Everything an antialiasing puts on the camera. The temporal one brings a jitter and
/// sharper textures with it: left behind, they fill the picture of the others with grain.
type AnyAntiAliasing = (Fxaa, Smaa, TemporalAntiAliasing, SuperResolution, WantsFsr, TemporalJitter, MipBias);

/// Puts an antialiasing in the place of the one the camera has. One that is there already is
/// not touched: a temporal one put back forgets the frames before.
fn set_anti_aliasing(camera: &mut EntityCommands, wanted: AntiAliasing) {
    camera.queue(move |mut camera: EntityWorldMut| {
        let temporal = wanted.is_temporal();
        let there = camera.contains::<Fxaa>() == (wanted == AntiAliasing::Fxaa)
            && camera.contains::<Smaa>() == (wanted == AntiAliasing::Smaa)
            && camera.contains::<TemporalAntiAliasing>() == temporal
            && camera.contains::<TemporalJitter>() == temporal
            && camera.contains::<MipBias>() == temporal
            && camera.contains::<SuperResolution>() == matches!(wanted, AntiAliasing::Tsr | AntiAliasing::Fsr)
            && camera.contains::<WantsFsr>() == (wanted == AntiAliasing::Fsr);
        if there {
            return;
        }
        camera.remove::<AnyAntiAliasing>();
        match wanted {
            AntiAliasing::None => {}
            AntiAliasing::Fxaa => {
                camera.insert(Fxaa::default());
            }
            AntiAliasing::Smaa => {
                camera.insert(Smaa::default());
            }
            AntiAliasing::Taa => {
                camera.insert(TemporalAntiAliasing::default());
            }
            AntiAliasing::Tsr => {
                camera.insert((TemporalAntiAliasing::default(), SuperResolution));
            }
            AntiAliasing::Fsr => {
                camera.insert((TemporalAntiAliasing::default(), SuperResolution, WantsFsr));
            }
        }
    });
}

fn create_media(mut commands: Commands, mut media: ResMut<Assets<ScatteringMedium>>) {
    commands.insert_resource(Media { earth: media.add(ScatteringMedium::default()) });
}

/// The internal cameras (probe bake, card capture) stay out:
/// they want the light without post-processing.
type CameraQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Option<&'static ResolvedRenderSettings>,
        Option<&'static Msaa>,
        &'static Camera,
        Option<&'static crate::patina::Patina>,
    ),
    (With<Camera3d>, Without<RenderInternal>, Without<crate::patina::surface_cache::PatinaInternal>),
>;

fn apply_to_cameras(
    mut commands: Commands,
    cameras: CameraQuery,
    planets: Query<(), (With<Atmosphere>, With<RenderInternal>)>,
    deferred: Query<(), With<DeferredPrepass>>,
    scalability: Option<Res<crate::scalability::RenderScalability>>,
    exposures: Query<&Exposure>,
    mut curves: Option<ResMut<Assets<AutoExposureCompensationCurve>>>,
    mut managed: ResMut<Managed>,
) {
    let planet_ready = !planets.is_empty();
    let mut seen = Vec::new();
    let mut sky_cameras = Vec::new();
    for (camera, resolved, msaa, view, current_patina) in &cameras {
        let mut wanted = resolved.map(|resolved| resolved.settings.clone());
        seen.push(camera);
        // The `r.*` limits enter the compared state: changing them
        // makes it reapply.
        if let (Some(wanted), Some(scalability)) = (wanted.as_mut(), scalability.as_deref()) {
            scalability.limit_camera(wanted);
        }
        // The atmosphere only on the cameras that are on. Bevy takes the sky tables
        // for the ambient light from the first camera that has them: those of an
        // off camera (the game one, while editing) are never computed,
        // and the shadows of all the others stayed black.
        let sky_ready = planet_ready && view.is_active;
        match wanted {
            None => {
                if managed.applied.remove(&camera).is_some() {
                    clear(&mut commands.entity(camera));
                }
            }
            Some(wanted) => {
                // Turning a camera without a physical sky on or off does not touch it.
                // Clouds and height fog are read on every frame in the extraction:
                // here it only matters whether they are on, so the fading weather does not make
                // the whole camera reapply on every frame.
                let mut key = wanted.clone();
                key.clouds = CloudsSettings { enabled: key.clouds.enabled, ..default() };
                key.height_fog = HeightFogSettings { enabled: key.height_fog.enabled, ..default() };
                // The same for the exposure, which with the sky follows the sun: only
                // the `Exposure` component changes.
                key.exposure.ev100 = 0.0;
                let sky = sky_ready || wanted.sky.mode != SkyMode::Atmosphere;
                let mut kept = managed.game_patina.remove(&camera);
                let patina = patina_for(&wanted.global_illumination, current_patina, &mut kept);
                if let Some(kept) = kept {
                    managed.game_patina.insert(camera, kept);
                }
                let has_patina = patina.is_some();
                let applied = managed.applied.get(&camera);
                if applied.is_none_or(|applied| applied.key != key || applied.sky != sky || applied.patina != has_patina) {
                    // Only the numbers changed (a zone or the weather fading a
                    // value): the effects stay on the camera and take the new
                    // values. Anything else rebuilds them.
                    let structure = crate::resolved::structure(&key);
                    let rebuild = applied.is_none_or(|applied| applied.structure != structure || applied.sky != sky || applied.patina != has_patina);
                    let adaptation = managed.adaptation(&wanted.exposure, exposure_key(wanted.tonemapping), curves.as_deref_mut());
                    apply(&mut commands.entity(camera), &wanted, msaa, sky_ready, deferred.contains(camera), patina, rebuild, adaptation);
                    managed.applied.insert(camera, Applied { key, structure, sky, patina: has_patina });
                } else if exposures.get(camera).is_ok_and(|exposure| (exposure.ev100 - wanted.exposure.ev100).abs() > 1e-4) {
                    commands.entity(camera).insert(Exposure { ev100: wanted.exposure.ev100 });
                }
                if sky_ready && wanted.sky.mode == SkyMode::Atmosphere {
                    sky_cameras.push(camera);
                    // If a camera has stopped drawing the physical sky, the others
                    // might still use its tables, now frozen: they choose again.
                    let lost = managed.sky_cameras.iter().any(|old| !is_sky_camera(*old, &cameras));
                    if lost && wanted.sky.environment_lighting {
                        choose_sky_tables_again(&mut commands.entity(camera));
                    }
                }
            }
        }
    }
    managed.applied.retain(|camera, _| seen.contains(camera));
    managed.game_patina.retain(|camera, _| seen.contains(camera));
    managed.sky_cameras = sky_cameras;
}

/// The camera is on and uses the physical sky.
fn is_sky_camera(camera: Entity, cameras: &CameraQuery) -> bool {
    cameras
        .get(camera)
        .is_ok_and(|(_, resolved, _, view, _)| view.is_active && resolved.is_some_and(|resolved| resolved.settings.sky.mode == SkyMode::Atmosphere))
}

/// The light of the sky, in reflections and all around. Bevy makes a new map, black until the
/// sky is drawn in it, every time the component is put on the camera: on one that has it only
/// its strength changes, where it is.
fn light_from_the_sky(camera: &mut EntityCommands, s: &RenderSettings) {
    let wanted = AtmosphereEnvironmentMapLight { intensity: s.sky.environment_intensity, ..default() };
    camera.queue(move |mut camera: EntityWorldMut| {
        let intensity = wanted.intensity;
        match camera.get_mut::<AtmosphereEnvironmentMapLight>() {
            Some(mut now) if now.size == wanted.size => {
                if now.intensity == intensity {
                    return;
                }
                now.intensity = intensity;
            }
            _ => {
                camera.insert(wanted);
                return;
            }
        }
        // What Bevy made from it: who fills the map, and who reads it.
        if let Some(mut map) = camera.get_mut::<GeneratedEnvironmentMapLight>() {
            map.intensity = intensity;
        }
        if let Some(mut light) = camera.get_mut::<EnvironmentMapLight>() {
            light.intensity = intensity;
        }
    });
}

/// Who draws the sky in the map of the camera takes again the tables of a camera that draws
/// it. The map stays, with the sky it has.
fn choose_sky_tables_again(camera: &mut EntityCommands) {
    camera.queue(|mut camera: EntityWorldMut| {
        if let Some(map) = camera.take::<AtmosphereEnvironmentMap>() {
            camera.insert(map);
        }
    });
}

/// Removes everything [`apply`] can add (Hdr, Msaa and the prepasses stay).
fn clear(camera: &mut EntityCommands) {
    camera.remove::<(Bloom, AutoExposure, ScreenSpaceAmbientOcclusion, crate::patina::ShortRangeOcclusion, AnyAntiAliasing)>();
    camera.remove::<(DistanceFog, VolumetricFog, AtmosphereSettings, AtmosphereEnvironmentMapLight)>();
    camera.insert((Tonemapping::default(), Exposure::default(), ColorGrading::default()));
    post::clear(camera);
}

/// Gives an effect its values, or takes it off (`None`) when which effects are on changed
/// (`rebuild`). Never off and on again: an effect that stays keeps what it has in the renderer.
fn put<C: Component>(camera: &mut EntityCommands, wanted: Option<C>, rebuild: bool) {
    match wanted {
        Some(wanted) => {
            camera.insert(wanted);
        }
        None if rebuild => {
            camera.remove::<C>();
        }
        None => {}
    }
}

/// Puts the settings on the camera as Bevy's components. `rebuild`: which effects are on
/// changed ([`crate::resolved::structure`]), and those that are off now are taken off.
///
/// What was on and still is only takes its new values. The antialiasing and the light of the
/// sky, which start again when they are put on a camera, are not touched by a change of
/// anything else.
fn apply(
    camera: &mut EntityCommands,
    s: &RenderSettings,
    msaa: Option<&Msaa>,
    sky_ready: bool,
    deferred: bool,
    patina: Option<crate::patina::Patina>,
    rebuild: bool,
    adaptation: Handle<AutoExposureCompensationCurve>,
) {
    let atmosphere = s.sky.mode == SkyMode::Atmosphere;
    if rebuild {
        let needs_hdr = s.bloom.enabled || s.exposure.mode == ExposureMode::Auto || atmosphere;
        if needs_hdr {
            camera.insert(Hdr);
        }
        // SSAO and TAA want the camera without MSAA (the deferred ones already are, and
        // those with Patina among them, which do not get Bevy's SSAO).
        let needs_no_msaa = (s.ambient_occlusion.enabled && patina.is_none()) || s.anti_aliasing.is_temporal();
        if needs_no_msaa && msaa.is_none_or(|m| *m != Msaa::Off) {
            camera.insert(Msaa::Off);
        }
        set_anti_aliasing(camera, s.anti_aliasing);
    }
    let with_patina = patina.is_some();
    post::apply(camera, s, deferred, with_patina, rebuild);
    camera.insert((s.tonemapping, s.color_grading.to_bevy(), Exposure { ev100: s.exposure.ev100 }));
    match patina {
        Some(patina) => camera.insert(patina),
        None => camera.remove::<crate::patina::Patina>(),
    };
    let (min, max) = s.exposure.auto_range();
    let auto_exposure = (s.exposure.mode == ExposureMode::Auto).then(|| AutoExposure {
        range: min..=max,
        speed_brighten: s.exposure.auto_speed_brighten,
        speed_darken: s.exposure.auto_speed_darken,
        compensation_curve: adaptation,
        ..default()
    });
    put(camera, auto_exposure, rebuild);
    let bloom = s.bloom.enabled.then(|| Bloom {
        intensity: s.bloom.intensity,
        low_frequency_boost: s.bloom.low_frequency_boost,
        prefilter: BloomPrefilter { threshold: s.bloom.threshold, threshold_softness: s.bloom.threshold_softness },
        composite_mode: match s.bloom.mode {
            BloomMode::EnergyConserving => BloomCompositeMode::EnergyConserving,
            BloomMode::Additive => BloomCompositeMode::Additive,
        },
        ..Bloom::NATURAL
    });
    put(camera, bloom, rebuild);
    // With Patina the occlusion is its own, short-range and on its light alone: Bevy's reaches
    // as far as the radius says, and there the gather has already put the shade.
    let short_range = (s.ambient_occlusion.enabled && with_patina).then(|| {
        let (slices, steps) = match s.ambient_occlusion.quality {
            AmbientOcclusionQuality::Low => (1, 3),
            AmbientOcclusionQuality::Medium => (2, 3),
            AmbientOcclusionQuality::High => (2, 4),
            AmbientOcclusionQuality::Ultra => (3, 6),
        };
        crate::patina::ShortRangeOcclusion { radius: s.ambient_occlusion.radius.max(1e-3), slices, steps }
    });
    put(camera, short_range, rebuild);
    let screen_space = (s.ambient_occlusion.enabled && !with_patina).then(|| ScreenSpaceAmbientOcclusion {
        quality_level: match s.ambient_occlusion.quality {
            AmbientOcclusionQuality::Low => ScreenSpaceAmbientOcclusionQualityLevel::Low,
            AmbientOcclusionQuality::Medium => ScreenSpaceAmbientOcclusionQualityLevel::Medium,
            AmbientOcclusionQuality::High => ScreenSpaceAmbientOcclusionQualityLevel::High,
            AmbientOcclusionQuality::Ultra => ScreenSpaceAmbientOcclusionQualityLevel::Ultra,
        },
        radius: s.ambient_occlusion.radius.max(1e-3),
        constant_object_thickness: s.ambient_occlusion.thickness.max(1e-3),
    });
    put(camera, screen_space, rebuild);
    let f = &s.fog;
    let fog = f.enabled.then(|| DistanceFog {
        color: f.color,
        directional_light_color: f.sun_color,
        directional_light_exponent: f.sun_exponent,
        falloff: match f.falloff {
            FogFalloffMode::Linear => FogFalloff::Linear { start: f.start, end: f.end.max(f.start + 1e-3) },
            FogFalloffMode::Exponential => FogFalloff::Exponential { density: f.density.max(0.0) },
            FogFalloffMode::ExponentialSquared => FogFalloff::ExponentialSquared { density: f.density.max(0.0) },
            FogFalloffMode::Atmospheric => FogFalloff::from_visibility_color(f.visibility.max(1e-3), f.color),
        },
    });
    put(camera, fog, rebuild);
    // Height fog and clouds want the readable depth, which Bevy gives to
    // cameras with `VolumetricFog`; the fog boxes stay off if
    // the volumetric fog is not on (without `FogVolume` Bevy does not draw).
    let v = &s.volumetric_fog;
    let volumetric = (v.enabled || s.height_fog.enabled || s.clouds.enabled).then(|| VolumetricFog {
        ambient_color: v.ambient_color,
        ambient_intensity: v.ambient_intensity,
        step_count: v.step_count.max(1),
        jitter: v.jitter,
    });
    put(camera, volumetric, rebuild);
    if atmosphere && sky_ready {
        camera.insert_if_new(AtmosphereSettings::default());
    } else if rebuild {
        camera.remove::<AtmosphereSettings>();
    }
    if atmosphere && sky_ready && s.sky.environment_lighting {
        light_from_the_sky(camera, s);
    } else if rebuild {
        camera.remove::<AtmosphereEnvironmentMapLight>();
    }
}

/// The Patina a camera has to draw with: what the settings ask for, given what
/// the camera has now and what `kept` remembers of the game's own (`None`: nothing
/// set aside; `Some(None)`: the game gave the camera no Patina).
///
/// `Off` and `Patina` set aside what the game gave and `Game` brings it back: after
/// `Off` the camera of a level made with Patina has it again, with its own trace
/// distance and detail, and one that never had it loses the one `Patina` gave.
fn patina_for(
    settings: &GlobalIlluminationSettings,
    current: Option<&crate::patina::Patina>,
    kept: &mut Option<Option<crate::patina::Patina>>,
) -> Option<crate::patina::Patina> {
    let mut wanted = match settings.mode {
        GlobalIlluminationMode::Game => match kept.take() {
            Some(own) => own,
            None => current.cloned(),
        },
        GlobalIlluminationMode::Off => {
            kept.get_or_insert_with(|| current.cloned());
            None
        }
        GlobalIlluminationMode::Patina => {
            let own = kept.get_or_insert_with(|| current.cloned());
            Some(current.cloned().or_else(|| own.clone()).unwrap_or_default())
        }
    };
    if let Some(patina) = &mut wanted {
        patina.quality = settings.quality;
        patina.sky_leaking = settings.sky_leaking;
    }
    wanted
}

/// Atmosphere planet and sun: from the settings of the first camera that
/// uses the physical sky.
fn apply_to_scene(
    mut commands: Commands,
    cameras: CameraQuery,
    media: Option<Res<Media>>,
    mut planets: Query<(Entity, &mut Atmosphere), With<RenderInternal>>,
    lights: Query<(Entity, &DirectionalLight, Option<&SunDisk>, Has<VolumetricLight>)>,
    mut managed: ResMut<Managed>,
) {
    let Some(media) = media else { return };
    let wanted: Vec<&RenderSettings> = cameras.iter().filter_map(|(_, resolved, _, _, _)| resolved.map(|resolved| &resolved.settings)).collect();
    let sky = wanted.iter().find(|s| s.sky.mode == SkyMode::Atmosphere);
    let volumetric = wanted.iter().any(|s| s.volumetric_fog.enabled);

    // The planet.
    match sky {
        Some(s) => {
            let ground = s.sky.ground_albedo.to_linear();
            let mut wanted = Atmosphere::earth(media.earth.clone());
            wanted.ground_albedo = Vec3::new(ground.red, ground.green, ground.blue);
            match planets.iter_mut().next() {
                Some((_, mut planet)) => {
                    if planet.ground_albedo != wanted.ground_albedo {
                        planet.ground_albedo = wanted.ground_albedo;
                    }
                }
                None => {
                    // The centre of the planet is under the origin, so that the
                    // ground is at z = 0 (Bevy's default puts it along -Y).
                    let center = Transform::from_translation(crate::axes::DOWN * wanted.inner_radius);
                    commands.spawn((Name::new("Atmosphere"), RenderInternal, wanted, center));
                }
            }
        }
        None => {
            for (entity, _) in &planets {
                commands.entity(entity).despawn();
            }
        }
    }

    // The sun: the most intense directional light.
    let sun = lights.iter().max_by(|a, b| a.1.illuminance.total_cmp(&b.1.illuminance)).map(|l| l.0);
    let disk_on = sky.and(sun);
    if managed.sun.is_some() && managed.sun != disk_on {
        if let Some(old) = managed.sun.take()
            && let Ok(mut e) = commands.get_entity(old)
        {
            e.remove::<SunDisk>();
        }
    }
    if let (Some(s), Some(sun)) = (sky, disk_on) {
        let wanted = SunDisk { angular_size: s.sky.sun_disk_degrees.max(0.0).to_radians(), intensity: s.sky.sun_disk_intensity };
        let current = lights.get(sun).ok().and_then(|l| l.2);
        if current.is_none_or(|d| d.angular_size != wanted.angular_size || d.intensity != wanted.intensity) {
            commands.entity(sun).insert(wanted);
        }
        managed.sun = Some(sun);
    }
    // The volumetric light: only the one added from here is removed.
    let volumetric_on = sun.filter(|_| volumetric);
    if managed.volumetric_light != volumetric_on {
        if let Some(old) = managed.volumetric_light.take()
            && let Ok(mut e) = commands.get_entity(old)
        {
            e.remove::<VolumetricLight>();
        }
        // If the game already gave it, it is not ours and stays.
        if let Some(light) = volumetric_on
            && lights.get(light).is_ok_and(|l| !l.3)
        {
            commands.entity(light).insert(VolumetricLight);
            managed.volumetric_light = Some(light);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_equality() {
        let a = RenderSettings::default();
        let mut b = a.clone();
        assert_eq!(a, b);
        b.bloom.enabled = true;
        assert_ne!(a, b);
    }

    #[test]
    fn cameras_have_compatible_access() {
        let mut world = World::new();
        let mut system = IntoSystem::into_system(apply_to_cameras);
        system.initialize(&mut world);
    }

    #[test]
    fn a_new_antialiasing_leaves_nothing_of_the_one_before() {
        let mut world = World::new();
        let camera = world.spawn_empty().id();
        for wanted in [AntiAliasing::Taa, AntiAliasing::Fxaa, AntiAliasing::Fsr, AntiAliasing::Tsr, AntiAliasing::Taa, AntiAliasing::None] {
            set_anti_aliasing(&mut world.commands().entity(camera), wanted);
            world.flush();
            let temporal = wanted.is_temporal();
            let camera = world.entity(camera);
            assert_eq!(camera.contains::<TemporalAntiAliasing>(), temporal);
            assert_eq!(camera.contains::<TemporalJitter>(), temporal);
            assert_eq!(camera.contains::<MipBias>(), temporal, "sharper textures without the frames to blend");
            assert_eq!(camera.contains::<SuperResolution>(), matches!(wanted, AntiAliasing::Tsr | AntiAliasing::Fsr));
            assert_eq!(camera.contains::<WantsFsr>(), wanted == AntiAliasing::Fsr);
            assert_eq!(camera.contains::<Fxaa>(), wanted == AntiAliasing::Fxaa);
        }
    }

    /// One that is there already is not put there again, and the others replace it whole.
    #[test]
    fn the_same_antialiasing_is_put_once() {
        #[derive(Resource, Default)]
        struct Started(u32);
        let mut world = World::new();
        world.init_resource::<Started>();
        world.add_observer(|_: On<Insert<TemporalAntiAliasing>>, mut started: ResMut<Started>| started.0 += 1);
        let camera = world.spawn_empty().id();
        for (times, wanted) in [(1, AntiAliasing::Fsr), (2, AntiAliasing::Tsr), (3, AntiAliasing::Fsr), (4, AntiAliasing::Taa), (4, AntiAliasing::None)] {
            for _ in 0..3 {
                set_anti_aliasing(&mut world.commands().entity(camera), wanted);
                world.flush();
            }
            assert_eq!(world.resource::<Started>().0, times, "{wanted:?}");
            assert_eq!(world.entity(camera).contains::<WantsFsr>(), wanted == AntiAliasing::Fsr);
        }
    }

    /// What starts again when it is put on a camera is put there once: a change of anything
    /// else, of a value or of which effects are on, leaves it alone.
    #[test]
    fn a_change_of_something_else_does_not_start_the_sky_and_the_frames_again() {
        #[derive(Resource, Default, Clone, Copy, Debug, PartialEq)]
        struct Put {
            skies: u32,
            antialiasing: u32,
            taken_off: u32,
        }
        let mut app = App::new();
        app.init_resource::<Managed>().init_resource::<Put>().add_systems(Update, apply_to_cameras);
        // In the place of Bevy's: a new map at every insertion.
        app.add_observer(|sky: On<Insert<AtmosphereEnvironmentMapLight>>, mut put: ResMut<Put>, mut commands: Commands| {
            put.skies += 1;
            commands.entity(sky.entity).insert((GeneratedEnvironmentMapLight::default(), EnvironmentMapLight::default()));
        });
        app.add_observer(|_: On<Insert<TemporalAntiAliasing>>, mut put: ResMut<Put>| put.antialiasing += 1);
        app.add_observer(|_: On<Remove<AtmosphereEnvironmentMapLight>>, mut put: ResMut<Put>| put.taken_off += 1);
        app.add_observer(|_: On<Remove<TemporalAntiAliasing>>, mut put: ResMut<Put>| put.taken_off += 1);
        app.add_observer(|_: On<Remove<AtmosphereSettings>>, mut put: ResMut<Put>| put.taken_off += 1);
        app.add_observer(|_: On<Remove<VolumetricFog>>, mut put: ResMut<Put>| put.taken_off += 1);

        let mut settings = RenderSettings { anti_aliasing: AntiAliasing::Tsr, ..default() };
        settings.sky.mode = SkyMode::Atmosphere;
        settings.sky.environment_lighting = true;
        settings.clouds.enabled = true;
        app.world_mut().spawn((RenderInternal, Atmosphere::earth(Handle::default())));
        let camera = app.world_mut().spawn((Camera3d::default(), ResolvedRenderSettings { settings: settings.clone(), sky: None })).id();
        let mut change = |app: &mut App, change: &dyn Fn(&mut RenderSettings)| {
            change(&mut settings);
            app.world_mut().get_mut::<ResolvedRenderSettings>(camera).unwrap().settings = settings.clone();
            app.update();
            *app.world().resource::<Put>()
        };
        let once = Put { skies: 1, antialiasing: 1, taken_off: 0 };
        assert_eq!(change(&mut app, &|_| ()), once);
        // Values, and effects that come and go.
        assert_eq!(change(&mut app, &|s| s.vignette.intensity += 0.1), once);
        assert_eq!(change(&mut app, &|s| s.bloom.intensity += 0.1), once);
        assert_eq!(change(&mut app, &|s| s.bloom.enabled = !s.bloom.enabled), once);
        assert_eq!(change(&mut app, &|s| s.vignette.enabled = !s.vignette.enabled), once);
        assert_eq!(change(&mut app, &|s| s.ambient_occlusion.enabled = !s.ambient_occlusion.enabled), once);
        assert_eq!(change(&mut app, &|s| s.exposure.mode = ExposureMode::Auto), once);
        // The strength of the light of the sky reaches the map it has.
        assert_eq!(change(&mut app, &|s| s.sky.environment_intensity = 0.25), once);
        let on = |app: &App| {
            let camera = app.world().entity(camera);
            (
                camera.get::<AtmosphereEnvironmentMapLight>().unwrap().intensity,
                camera.get::<GeneratedEnvironmentMapLight>().unwrap().intensity,
                camera.get::<EnvironmentMapLight>().unwrap().intensity,
            )
        };
        assert_eq!(on(&app), (0.25, 0.25, 0.25));
        // What is turned off goes, and nothing else with it.
        assert_eq!(change(&mut app, &|s| s.sky.environment_lighting = false), Put { taken_off: 1, ..once });
        assert!(!app.world().entity(camera).contains::<AtmosphereEnvironmentMapLight>());
        assert!(app.world().entity(camera).contains::<AtmosphereSettings>());
        assert_eq!(change(&mut app, &|s| s.anti_aliasing = AntiAliasing::Smaa), Put { taken_off: 2, ..once });
        assert!(!app.world().entity(camera).contains::<SuperResolution>());
        assert_eq!(change(&mut app, &|s| s.clouds.enabled = false), Put { taken_off: 3, ..once });
    }

    /// Who fills the map of the sky chooses its tables again, and the map is the one of before.
    #[test]
    fn the_tables_of_the_sky_are_chosen_again_for_the_same_map() {
        #[derive(Resource, Default)]
        struct TakenOff(u32);
        let mut world = World::new();
        world.init_resource::<TakenOff>();
        world.add_observer(|_: On<Remove<AtmosphereEnvironmentMap>>, mut taken: ResMut<TakenOff>| taken.0 += 1);
        let image = Assets::<Image>::default().add(Image::default());
        let map = AtmosphereEnvironmentMap { environment_map: image.clone(), size: UVec2::splat(128) };
        let camera = world.spawn((AtmosphereEnvironmentMapLight::default(), map, EnvironmentMapLight::default())).id();
        choose_sky_tables_again(&mut world.commands().entity(camera));
        world.flush();
        // Taken off the camera, which drops the tables in the renderer, and put back.
        assert_eq!(world.resource::<TakenOff>().0, 1);
        assert_eq!(world.get::<AtmosphereEnvironmentMap>(camera).unwrap().environment_map, image);
        assert!(world.entity(camera).contains::<EnvironmentMapLight>());
        // A camera without the light of the sky has nothing to choose for.
        let other = world.spawn_empty().id();
        choose_sky_tables_again(&mut world.commands().entity(other));
        world.flush();
        assert!(!world.entity(other).contains::<AtmosphereEnvironmentMap>());
    }

    /// An effect that is turned off leaves the camera.
    #[test]
    fn what_is_turned_off_leaves_the_camera() {
        let mut world = World::new();
        let camera = world.spawn_empty().id();
        let mut settings = RenderSettings::default();
        for on in [true, false, true] {
            settings.bloom.enabled = on;
            settings.fog.enabled = on;
            settings.vignette.enabled = on;
            settings.volumetric_fog.enabled = on;
            settings.exposure.mode = if on { ExposureMode::Auto } else { ExposureMode::Manual };
            apply(&mut world.commands().entity(camera), &settings, None, false, true, None, true, default());
            world.flush();
            let camera = world.entity(camera);
            let there = [
                camera.contains::<Bloom>(),
                camera.contains::<DistanceFog>(),
                camera.contains::<bevy::post_process::effect_stack::Vignette>(),
                camera.contains::<VolumetricFog>(),
                camera.contains::<AutoExposure>(),
            ];
            assert_eq!(there, [on; 5]);
        }
    }

    /// With Patina the ambient occlusion is Patina's short-range one, without it Bevy's.
    #[test]
    fn ambient_occlusion_follows_who_lights_the_shade() {
        use crate::patina::{Patina, ShortRangeOcclusion};
        let mut world = World::new();
        let camera = world.spawn_empty().id();
        let mut settings = RenderSettings::default();
        assert!(settings.ambient_occlusion.enabled, "on by default");
        for (patina, enabled) in [(true, true), (false, true), (true, false), (true, true)] {
            settings.ambient_occlusion.enabled = enabled;
            apply(&mut world.commands().entity(camera), &settings, None, false, true, patina.then(Patina::default), true, default());
            world.flush();
            let camera = world.entity(camera);
            assert_eq!(camera.contains::<ShortRangeOcclusion>(), enabled && patina, "Patina {patina}, enabled {enabled}");
            assert_eq!(camera.contains::<ScreenSpaceAmbientOcclusion>(), enabled && !patina, "Patina {patina}, enabled {enabled}");
        }
    }

    /// `Off` and back to `Game`: the camera has the Patina of its level again, and
    /// a camera that never had one does not keep the one `Patina` gave it.
    #[test]
    fn game_brings_back_the_patina_of_the_level() {
        use crate::patina::{Patina, PatinaQuality};
        use GlobalIlluminationMode::{Game, Off, Patina as On};
        let own = Patina { max_trace_distance: 120.0, quality: PatinaQuality::Medium, ..default() };
        // Two cameras, one made with Patina and one without: what each has, and what is kept of it.
        let mut cameras = [(Some(own), None), (None, None)];
        let mut set = |mode| {
            let settings = GlobalIlluminationSettings { mode, quality: PatinaQuality::High, sky_leaking: 0.05 };
            cameras.each_mut().map(|(current, kept)| {
                *current = patina_for(&settings, current.as_ref(), kept);
                assert!(current.as_ref().is_none_or(|patina| patina.sky_leaking == 0.05));
                current.as_ref().map(|patina| (patina.max_trace_distance, patina.quality))
            })
        };
        let level = Some((120.0, PatinaQuality::High));
        let given = Some((Patina::default().max_trace_distance, PatinaQuality::High));
        assert_eq!(set(Game), [level, None]);
        assert_eq!(set(Off), [None, None]);
        assert_eq!(set(Off), [None, None], "twice: what the game gave is not forgotten");
        assert_eq!(set(Game), [level, None]);
        assert_eq!(set(On), [level, given]);
        assert_eq!(set(Off), [None, None]);
        assert_eq!(set(On), [level, given]);
        assert_eq!(set(Game), [level, None]);
        assert_eq!(set(Game), [level, None]);
    }

    #[test]
    fn an_eye_adapts_part_of_the_way() {
        use bevy::reflect::structs::GetField;
        let key = exposure_key(DEFAULT_TONEMAPPING);
        let ends = |s: &ExposureSettings| {
            let curve = adaptation_curve(s, key);
            ["min_compensation", "max_compensation"].map(|field| *curve.get_field::<f32>(field).unwrap())
        };
        let close = |ends: [f32; 2], wanted: [f32; 2]| assert!((ends[0] - wanted[0]).abs() < 1e-4 && (ends[1] - wanted[1]).abs() < 1e-4, "{ends:?} {wanted:?}");
        let key = key.log2();
        let half = ExposureSettings { mode: ExposureMode::Auto, auto_strength: 0.5, ..default() };
        // Bevy's meter adds the compensation less the brightness of the picture. Eight stops
        // under 1.0 the picture comes up by four, plus half of the way to the key.
        close(ends(&half), [-4.0 + key / 2.0, 4.0 + key / 2.0]);
        // At full strength every picture ends at the key.
        close(ends(&ExposureSettings { auto_strength: 1.0, ..half.clone() }), [key, key]);
        // Without strength nothing moves: the compensation is the brightness itself.
        close(ends(&ExposureSettings { auto_strength: 0.0, ..half.clone() }), [-8.0, 8.0]);
        // An empty range does not break the curve.
        adaptation_curve(&ExposureSettings { auto_min_ev: 1.0, auto_max_ev: 1.0, ..half }, key.exp2());
    }

    #[test]
    fn exposure_follows_the_tone_curve() {
        use bevy::reflect::structs::GetField;
        assert_eq!(DEFAULT_TONEMAPPING, Tonemapping::AcesFitted);
        assert_eq!(RenderSettings::default().tonemapping, DEFAULT_TONEMAPPING);
        // A level that chooses another curve meters as it always did, and its day is not opened.
        for curve in [Tonemapping::TonyMcMapface, Tonemapping::AgX, Tonemapping::BlenderFilmic, Tonemapping::Reinhard, Tonemapping::None] {
            assert_eq!((exposure_key(curve), daylight_opening(curve)), (1.0, 0.0), "{curve:?}");
        }
        // The default one aims at what it shows as middle grey, above a grey card, and opens
        // the day by less than the half stop it takes away.
        let key = exposure_key(DEFAULT_TONEMAPPING);
        assert!(key > 0.18 && key < 1.0);
        let opening = daylight_opening(DEFAULT_TONEMAPPING);
        assert!(opening > 0.0 && opening < (key / 0.18).log2());
        // Switching the curve of a camera switches where its meter ends.
        let auto = ExposureSettings { mode: ExposureMode::Auto, ..default() };
        let ends = |curve| *adaptation_curve(&auto, exposure_key(curve)).get_field::<f32>("min_compensation").unwrap();
        assert_eq!(ends(Tonemapping::TonyMcMapface), 0.0);
        assert!((ends(DEFAULT_TONEMAPPING) - key.log2()).abs() < 1e-4);
    }

    #[test]
    fn scene_capture_has_compatible_access() {
        let mut world = World::new();
        let mut system = IntoSystem::into_system(apply_to_captures);
        system.initialize(&mut world);
    }

    #[test]
    fn clouds_remove_the_covered_part_of_the_sun() {
        let mut clouds = CloudsSettings::default();
        assert_eq!(clouds.average_sun_transmittance(), 1.0, "disabled clouds take nothing away");
        clouds.enabled = true;
        // Dense and thick cumulus: the sun drops by about the coverage.
        let t = clouds.average_sun_transmittance();
        assert!((t - (1.0 - clouds.coverage)).abs() < 0.02, "{t}");
        clouds.shadow_strength = 0.0;
        assert_eq!(clouds.average_sun_transmittance(), 1.0);
    }
}
