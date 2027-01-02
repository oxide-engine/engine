//! Lens and screen effects of the [`RenderSettings`](super::RenderSettings):
//! depth of field, motion blur, chromatic aberration, vignette,
//! lens distortion, sharpening, film grain, screen-space reflections and
//! contact shadows.
//!
//! Each one is a group of plain data, saveable in the scene (no `Range` or
//! `Handle`), that becomes Bevy's component on the camera only if it is on.
//! Scenes saved before these groups take them off
//! (`#[reflect(default)]` in `RenderSettings`).

use bevy::anti_alias::contrast_adaptive_sharpening::ContrastAdaptiveSharpening;
use bevy::pbr::{ContactShadows, ScreenSpaceReflections};
use bevy::post_process::dof::{DepthOfField, DepthOfFieldMode};
use bevy::post_process::effect_stack::{ChromaticAberration, LensDistortion, Vignette};
use bevy::post_process::motion_blur::MotionBlur;
use bevy::prelude::*;

use super::put;

/// How what is out of focus is blurred.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum DepthOfFieldStyle {
    /// Gaussian blur: fast, soft.
    #[default]
    Gaussian,
    /// Bokeh: out-of-focus bright points become discs, as in a real lens.
    Bokeh,
}

/// Depth of field of a physical camera: in focus at `focal_distance`,
/// blurred in front and behind the more the larger the aperture (low f).
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct DepthOfFieldSettings {
    pub enabled: bool,
    pub style: DepthOfFieldStyle,
    /// Focus distance, in metres.
    pub focal_distance: f32,
    /// Aperture of the diaphragm in stops (f/1.4 blurs a lot, f/16 almost nothing).
    pub aperture_f_stops: f32,
    /// Height of the sensor in millimetres: with the field of view it gives the focal length
    /// (18.66 mm is the cinema Super 35).
    pub sensor_height_mm: f32,
    /// Maximum blur, in pixels of diameter.
    pub max_blur: f32,
    /// Beyond this distance (sky included) the blur no longer grows, in metres.
    pub max_depth: f32,
}

impl Default for DepthOfFieldSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            style: DepthOfFieldStyle::Gaussian,
            focal_distance: 10.0,
            aperture_f_stops: 2.8,
            sensor_height_mm: 18.66,
            max_blur: 64.0,
            max_depth: 1000.0,
        }
    }
}

/// Trail of moving objects (and of the camera), from the motion vectors.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct MotionBlurSettings {
    pub enabled: bool,
    /// How much of the interval between two frames the shutter stays open: 0.5 is
    /// the cinema 180°; above 1 the trail is longer than the movement.
    pub shutter_angle: f32,
    /// Samples per side: the more there are, the smoother the trail and the higher the cost.
    pub samples: u32,
}

impl Default for MotionBlurSettings {
    fn default() -> Self {
        Self { enabled: false, shutter_angle: 0.5, samples: 2 }
    }
}

/// Colored fringes on the edges, stronger towards the sides of the screen.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct ChromaticAberrationSettings {
    pub enabled: bool,
    /// Width of the fringes, as a fraction of the screen.
    pub intensity: f32,
    /// Samples at most: the more there are, the smoother the fringes.
    pub max_samples: u32,
}

impl Default for ChromaticAberrationSettings {
    fn default() -> Self {
        Self { enabled: false, intensity: 0.01, max_samples: 8 }
    }
}

/// Screen edges darkened (or colored) towards the corners.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct VignetteSettings {
    pub enabled: bool,
    /// 0 none, 1 corners entirely of the color.
    pub intensity: f32,
    /// Size of the free central part (0 small, 2 large).
    pub radius: f32,
    /// Softness of the transition.
    pub smoothness: f32,
    /// 1 is a circle.
    pub roundness: f32,
    /// Center in screen coordinates (0.5; 0.5 is the center).
    pub center: Vec2,
    /// How much the shape follows the proportions of the screen (0..1).
    pub edge_compensation: f32,
    pub color: Color,
}

impl Default for VignetteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 0.5,
            radius: 0.75,
            smoothness: 5.0,
            roundness: 1.0,
            center: Vec2::splat(0.5),
            edge_compensation: 1.0,
            color: Color::BLACK,
        }
    }
}

/// Gives back the fine detail that antialiasing softens, TAA above all: leaves, grass,
/// gravel. It follows the local contrast, so edges that are already sharp stay as they
/// are (contrast-adaptive sharpening).
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct SharpeningSettings {
    pub enabled: bool,
    /// 0 none, 1 the most. Past 0.5 leaves from afar turn into noise.
    pub strength: f32,
}

impl Default for SharpeningSettings {
    fn default() -> Self {
        Self { enabled: false, strength: 0.3 }
    }
}

/// Film grain: fine noise that changes on every frame (Oxide pass,
/// `film_grain.rs`).
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct FilmGrainSettings {
    pub enabled: bool,
    /// 0 none, 1 very strong.
    pub intensity: f32,
    /// Side of a grain, in pixels.
    pub size: f32,
    /// How much grain is left in the highlights (0 none, 1 as in the shadows).
    pub highlights: f32,
}

impl Default for FilmGrainSettings {
    fn default() -> Self {
        Self { enabled: false, intensity: 0.3, size: 1.5, highlights: 0.3 }
    }
}

/// Straight lines curved by the lens: barrel (positive) or pincushion (negative).
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct LensDistortionSettings {
    pub enabled: bool,
    pub intensity: f32,
    /// Enlarges the image to crop the stretched edges.
    pub scale: f32,
    /// How much it applies on X and on Y (different = anamorphic).
    pub multiplier: Vec2,
    pub center: Vec2,
    /// Extra curvature towards the edges.
    pub edge_curvature: f32,
}

impl Default for LensDistortionSettings {
    fn default() -> Self {
        Self { enabled: false, intensity: 0.2, scale: 1.1, multiplier: Vec2::ONE, center: Vec2::splat(0.5), edge_curvature: 0.0 }
    }
}

/// Reflections of what is on the screen on glossy surfaces. Only in
/// deferred cameras (those of Facet and Patina are); on the others it does nothing.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct ScreenSpaceReflectionsSettings {
    pub enabled: bool,
    /// Assumed thickness of the surfaces, in metres.
    pub thickness: f32,
    /// Steps of the search: the more there are, the fewer missed reflections and the higher the cost.
    pub steps: u32,
    /// Refinement steps after finding the surface.
    pub refine_steps: u32,
    /// Roughness below which the reflection is complete.
    pub max_roughness: f32,
    /// Roughness beyond which there is none any more.
    pub fade_roughness: f32,
}

impl Default for ScreenSpaceReflectionsSettings {
    fn default() -> Self {
        Self { enabled: false, thickness: 0.25, steps: 16, refine_steps: 5, max_roughness: 0.4, fade_roughness: 0.6 }
    }
}

/// Fine shadows where objects touch surfaces, searched on the screen.
/// They apply to lights with `contact_shadows_enabled` (Lights panel): on by
/// default here, so that switch on a light is enough. A level without such a
/// light pays nothing.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct ContactShadowsSettings {
    pub enabled: bool,
    /// Length of the shadow searched, in metres.
    pub length: f32,
    /// Assumed thickness of the surfaces, in metres.
    pub thickness: f32,
    pub steps: u32,
}

impl Default for ContactShadowsSettings {
    fn default() -> Self {
        let bevy = ContactShadows::default();
        Self { enabled: true, length: bevy.length, thickness: bevy.thickness, steps: bevy.linear_steps }
    }
}

/// Removes all the effects of this module (the added prepasses stay).
pub(super) fn clear(camera: &mut EntityCommands) {
    camera.remove::<(DepthOfField, MotionBlur, ChromaticAberration, Vignette, LensDistortion)>();
    camera.remove::<(ScreenSpaceReflections, ContactShadows, ContrastAdaptiveSharpening)>();
}

/// Puts the enabled effects on the camera and, with `rebuild`, takes off the others.
/// `deferred`: the camera has the deferred prepass (screen-space reflections want it).
pub(super) fn apply(camera: &mut EntityCommands, s: &super::RenderSettings, deferred: bool, patina: bool, rebuild: bool) {
    let sharpening = s.sharpening.enabled.then(|| ContrastAdaptiveSharpening {
        enabled: true,
        sharpening_strength: s.sharpening.strength.clamp(0.0, 1.0),
        denoise: false,
    });
    put(camera, sharpening, rebuild);
    let d = &s.depth_of_field;
    let depth_of_field = d.enabled.then(|| DepthOfField {
        mode: match d.style {
            DepthOfFieldStyle::Gaussian => DepthOfFieldMode::Gaussian,
            DepthOfFieldStyle::Bokeh => DepthOfFieldMode::Bokeh,
        },
        focal_distance: d.focal_distance.max(0.01),
        aperture_f_stops: d.aperture_f_stops.max(0.1),
        sensor_height: d.sensor_height_mm.max(0.1) / 1000.0,
        max_circle_of_confusion_diameter: d.max_blur.clamp(1.0, 256.0),
        max_depth: d.max_depth.max(d.focal_distance.max(0.01)),
    });
    put(camera, depth_of_field, rebuild);
    let m = &s.motion_blur;
    let motion_blur = (m.enabled && m.samples > 0).then(|| MotionBlur { shutter_angle: m.shutter_angle.max(0.0), samples: m.samples.min(32) });
    put(camera, motion_blur, rebuild);
    let c = &s.chromatic_aberration;
    let chromatic_aberration = c.enabled.then(|| ChromaticAberration {
        color_lut: None,
        intensity: c.intensity.max(0.0),
        max_samples: c.max_samples.clamp(1, 64),
    });
    put(camera, chromatic_aberration, rebuild);
    let v = &s.vignette;
    let vignette = v.enabled.then(|| Vignette {
        intensity: v.intensity.clamp(0.0, 1.0),
        radius: v.radius.max(0.0),
        smoothness: v.smoothness.max(0.01),
        roundness: v.roundness.max(0.01),
        center: v.center,
        edge_compensation: v.edge_compensation.clamp(0.0, 1.0),
        color: v.color,
    });
    put(camera, vignette, rebuild);
    let l = &s.lens_distortion;
    let lens_distortion = l.enabled.then(|| LensDistortion {
        intensity: l.intensity,
        scale: l.scale.max(0.01),
        multiplier: l.multiplier,
        center: l.center,
        edge_curvature: l.edge_curvature,
    });
    put(camera, lens_distortion, rebuild);
    let r = &s.screen_space_reflections;
    // A camera that draws with Patina (`patina`: whoever gave it, the level or these settings)
    // already gets what its surfaces mirror from it, at every quality: reflection rays that look
    // on the screen first, or the rough approximation. With both it would be added twice.
    let reflections = (r.enabled && deferred && !patina).then(|| {
        let full = r.max_roughness.clamp(0.0, 1.0);
        let gone = r.fade_roughness.clamp(full, 1.0).max(full + 1e-3);
        ScreenSpaceReflections {
            // The reflection enters right away: perfect mirrors want it too.
            min_perceptual_roughness: 0.0..0.0,
            max_perceptual_roughness: full..gone,
            thickness: r.thickness.max(1e-3),
            linear_steps: r.steps.clamp(1, 256),
            bisection_steps: r.refine_steps.min(32),
            ..default()
        }
    });
    put(camera, reflections, rebuild);
    let k = &s.contact_shadows;
    let contact_shadows = k.enabled.then(|| ContactShadows {
        linear_steps: k.steps.clamp(1, 128),
        thickness: k.thickness.max(1e-3),
        length: k.length.max(0.0),
    });
    put(camera, contact_shadows, rebuild);
}

#[cfg(test)]
mod tests {
    #[test]
    fn defaults_are_off() {
        let s = super::super::RenderSettings::default();
        assert!(!s.depth_of_field.enabled);
        assert!(!s.motion_blur.enabled);
        assert!(!s.chromatic_aberration.enabled);
        assert!(!s.vignette.enabled);
        assert!(!s.lens_distortion.enabled);
        assert!(!s.sharpening.enabled);
        assert!(!s.film_grain.enabled);
        assert!(!s.screen_space_reflections.enabled);
        // On, but only the lights with `contact_shadows_enabled` cast them.
        assert!(s.contact_shadows.enabled);
    }

    /// A camera that draws with Patina has no screen-space reflections of Bevy's, in
    /// whatever way it got its Patina: the level's `Game` mode says nothing about it.
    #[test]
    fn patina_takes_the_place_of_screen_space_reflections() {
        use bevy::pbr::ScreenSpaceReflections;
        use bevy::prelude::*;
        let mut settings = super::super::RenderSettings::default();
        settings.screen_space_reflections.enabled = true;
        assert_eq!(settings.global_illumination.mode, super::super::GlobalIlluminationMode::Game);
        let mut world = World::new();
        let camera = world.spawn_empty().id();
        for (deferred, patina, reflects) in [(true, false, true), (true, true, false), (false, false, false)] {
            super::apply(&mut world.commands().entity(camera), &settings, deferred, patina, true);
            world.flush();
            assert_eq!(world.entity(camera).contains::<ScreenSpaceReflections>(), reflects, "deferred {deferred}, Patina {patina}");
        }
    }
}

/// Lens flare and sun glare (pass of Oxide, `lens_flare.rs`):
/// every part of the picture brighter than `threshold` (a
/// lamp, an emissive panel, the sun, a glint) casts ghosts along the line
/// through the screen centre and a halo; the sun also gets a starburst glare,
/// as strong as the scene is bright where the sun is, so a sun hidden by a
/// wall or by clouds has none.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct LensFlareSettings {
    pub enabled: bool,
    /// Overall strength (0 none).
    pub intensity: f32,
    /// Strength of the starburst glare around the sun.
    pub glare: f32,
    /// Size of the glare, as a fraction of the screen height.
    pub glare_size: f32,
    /// Strength of the ghosts (the reflections of the lens elements).
    pub ghosts: f32,
    /// How many ghosts, up to 8.
    pub ghost_count: u32,
    /// Strength of the halo ring.
    pub halo: f32,
    /// How bright (after exposure) a part of the picture must be to cast
    /// ghosts and halo: lower makes more of the scene flare.
    pub threshold: f32,
    /// Tint of the ghosts and the halo.
    pub tint: Color,
}

impl Default for LensFlareSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 1.0,
            glare: 1.0,
            glare_size: 0.35,
            ghosts: 0.6,
            ghost_count: 6,
            halo: 0.3,
            threshold: 8.0,
            tint: Color::srgb(1.0, 0.85, 0.7),
        }
    }
}
