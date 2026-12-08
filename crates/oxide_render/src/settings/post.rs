//! Effetti di lente e di schermo delle [`RenderSettings`](super::RenderSettings):
//! profondità di campo, motion blur, aberrazione cromatica, vignettatura,
//! distorsione della lente, grana della pellicola, riflessi in screen space e
//! contact shadows.
//!
//! Ognuno è un gruppo di dati semplici, salvabile nella scena (niente `Range` né
//! `Handle`), che diventa il componente di Bevy sulla camera solo se è acceso.
//! Le scene salvate prima di questi gruppi li prendono spenti
//! (`#[reflect(default)]` in `RenderSettings`).

use bevy::pbr::{ContactShadows, ScreenSpaceReflections};
use bevy::post_process::dof::{DepthOfField, DepthOfFieldMode};
use bevy::post_process::effect_stack::{ChromaticAberration, LensDistortion, Vignette};
use bevy::post_process::motion_blur::MotionBlur;
use bevy::prelude::*;

/// Come si sfoca ciò che non è a fuoco.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum DepthOfFieldStyle {
    /// Sfocatura gaussiana: veloce, morbida.
    #[default]
    Gaussian,
    /// Bokeh: i punti luminosi fuori fuoco diventano dischi, come in un obiettivo vero.
    Bokeh,
}

/// Profondità di campo di una camera fisica: a fuoco a `focal_distance`,
/// sfocato davanti e dietro tanto più quanto l'apertura è grande (f basso).
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct DepthOfFieldSettings {
    pub enabled: bool,
    pub style: DepthOfFieldStyle,
    /// Distanza a fuoco, in metri.
    pub focal_distance: f32,
    /// Apertura del diaframma in stop (f/1.4 sfoca molto, f/16 quasi niente).
    pub aperture_f_stops: f32,
    /// Altezza del sensore in millimetri: con il campo visivo dà la focale
    /// (18,66 mm è il Super 35 del cinema).
    pub sensor_height_mm: f32,
    /// Sfocatura massima, in pixel di diametro.
    pub max_blur: f32,
    /// Oltre questa distanza (cielo compreso) la sfocatura non cresce più, in metri.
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

/// Scia degli oggetti in movimento (e della camera), dai motion vector.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct MotionBlurSettings {
    pub enabled: bool,
    /// Quanto dell'intervallo fra due frame l'otturatore resta aperto: 0,5 è
    /// il 180° del cinema; sopra 1 la scia è più lunga del movimento.
    pub shutter_angle: f32,
    /// Campioni per lato: più sono, più la scia è liscia e costa.
    pub samples: u32,
}

impl Default for MotionBlurSettings {
    fn default() -> Self {
        Self { enabled: false, shutter_angle: 0.5, samples: 2 }
    }
}

/// Frange colorate sui bordi, più forti verso i lati dello schermo.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct ChromaticAberrationSettings {
    pub enabled: bool,
    /// Larghezza delle frange, in frazione dello schermo.
    pub intensity: f32,
    /// Campioni al massimo: più sono, più le frange sono lisce.
    pub max_samples: u32,
}

impl Default for ChromaticAberrationSettings {
    fn default() -> Self {
        Self { enabled: false, intensity: 0.01, max_samples: 8 }
    }
}

/// Bordi dello schermo scuriti (o colorati) verso gli angoli.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct VignetteSettings {
    pub enabled: bool,
    /// 0 niente, 1 angoli del tutto del colore.
    pub intensity: f32,
    /// Grandezza della parte centrale libera (0 piccola, 2 grande).
    pub radius: f32,
    /// Morbidezza del passaggio.
    pub smoothness: f32,
    /// 1 è un cerchio.
    pub roundness: f32,
    /// Centro in coordinate dello schermo (0,5; 0,5 è il centro).
    pub center: Vec2,
    /// Quanto la forma segue le proporzioni dello schermo (0..1).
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

/// Grana della pellicola: rumore fine che cambia a ogni frame (pass di Oxide,
/// `film_grain.rs`).
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct FilmGrainSettings {
    pub enabled: bool,
    /// 0 niente, 1 molto forte.
    pub intensity: f32,
    /// Lato di un grano, in pixel.
    pub size: f32,
    /// Quanta grana resta nelle luci (0 niente, 1 come nelle ombre).
    pub highlights: f32,
}

impl Default for FilmGrainSettings {
    fn default() -> Self {
        Self { enabled: false, intensity: 0.3, size: 1.5, highlights: 0.3 }
    }
}

/// Linee dritte curvate dall'obiettivo: a barile (positiva) o a cuscinetto (negativa).
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct LensDistortionSettings {
    pub enabled: bool,
    pub intensity: f32,
    /// Ingrandisce l'immagine per tagliare i bordi stirati.
    pub scale: f32,
    /// Quanto vale su X e su Y (diversi = anamorfico).
    pub multiplier: Vec2,
    pub center: Vec2,
    /// Curvatura in più verso i bordi.
    pub edge_curvature: f32,
}

impl Default for LensDistortionSettings {
    fn default() -> Self {
        Self { enabled: false, intensity: 0.2, scale: 1.1, multiplier: Vec2::ONE, center: Vec2::splat(0.5), edge_curvature: 0.0 }
    }
}

/// Riflessi di ciò che è sullo schermo sulle superfici lucide. Solo nelle
/// camere deferred (quelle di Facet e Patina lo sono); sulle altre non fa niente.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct ScreenSpaceReflectionsSettings {
    pub enabled: bool,
    /// Spessore presunto delle superfici, in metri.
    pub thickness: f32,
    /// Passi della ricerca: più sono, meno riflessi mancati e più costo.
    pub steps: u32,
    /// Passi di affinamento dopo aver trovato la superficie.
    pub refine_steps: u32,
    /// Rugosità sotto la quale il riflesso c'è tutto.
    pub max_roughness: f32,
    /// Rugosità oltre la quale non c'è più.
    pub fade_roughness: f32,
}

impl Default for ScreenSpaceReflectionsSettings {
    fn default() -> Self {
        Self { enabled: false, thickness: 0.25, steps: 16, refine_steps: 5, max_roughness: 0.4, fade_roughness: 0.6 }
    }
}

/// Ombre fini dove gli oggetti toccano le superfici, cercate sullo schermo.
/// Valgono per le luci con `contact_shadows_enabled` (pannello Lights).
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct ContactShadowsSettings {
    pub enabled: bool,
    /// Lunghezza dell'ombra cercata, in metri.
    pub length: f32,
    /// Spessore presunto delle superfici, in metri.
    pub thickness: f32,
    pub steps: u32,
}

impl Default for ContactShadowsSettings {
    fn default() -> Self {
        let bevy = ContactShadows::default();
        Self { enabled: false, length: bevy.length, thickness: bevy.thickness, steps: bevy.linear_steps }
    }
}

/// Toglie tutti gli effetti di questo modulo (i prepass aggiunti restano).
pub(super) fn clear(camera: &mut EntityCommands) {
    camera.remove::<(DepthOfField, MotionBlur, ChromaticAberration, Vignette, LensDistortion)>();
    camera.remove::<(ScreenSpaceReflections, ContactShadows)>();
}

/// Mette sulla camera gli effetti accesi. `deferred`: la camera ha il prepass
/// deferred (i riflessi in screen space lo vogliono).
pub(super) fn apply(camera: &mut EntityCommands, s: &super::RenderSettings, deferred: bool) {
    let d = &s.depth_of_field;
    if d.enabled {
        camera.insert(DepthOfField {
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
    }
    let m = &s.motion_blur;
    if m.enabled && m.samples > 0 {
        camera.insert(MotionBlur { shutter_angle: m.shutter_angle.max(0.0), samples: m.samples.min(32) });
    }
    let c = &s.chromatic_aberration;
    if c.enabled {
        camera.insert(ChromaticAberration {
            color_lut: None,
            intensity: c.intensity.max(0.0),
            max_samples: c.max_samples.clamp(1, 64),
        });
    }
    let v = &s.vignette;
    if v.enabled {
        camera.insert(Vignette {
            intensity: v.intensity.clamp(0.0, 1.0),
            radius: v.radius.max(0.0),
            smoothness: v.smoothness.max(0.01),
            roundness: v.roundness.max(0.01),
            center: v.center,
            edge_compensation: v.edge_compensation.clamp(0.0, 1.0),
            color: v.color,
        });
    }
    let l = &s.lens_distortion;
    if l.enabled {
        camera.insert(LensDistortion {
            intensity: l.intensity,
            scale: l.scale.max(0.01),
            multiplier: l.multiplier,
            center: l.center,
            edge_curvature: l.edge_curvature,
        });
    }
    let r = &s.screen_space_reflections;
    if r.enabled && deferred {
        let full = r.max_roughness.clamp(0.0, 1.0);
        let gone = r.fade_roughness.clamp(full, 1.0).max(full + 1e-3);
        camera.insert(ScreenSpaceReflections {
            // Il riflesso entra subito: anche gli specchi perfetti lo vogliono.
            min_perceptual_roughness: 0.0..0.0,
            max_perceptual_roughness: full..gone,
            thickness: r.thickness.max(1e-3),
            linear_steps: r.steps.clamp(1, 256),
            bisection_steps: r.refine_steps.min(32),
            ..default()
        });
    }
    let k = &s.contact_shadows;
    if k.enabled {
        camera.insert(ContactShadows {
            linear_steps: k.steps.clamp(1, 128),
            thickness: k.thickness.max(1e-3),
            length: k.length.max(0.0),
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn i_default_sono_spenti() {
        let s = super::super::RenderSettings::default();
        assert!(!s.depth_of_field.enabled);
        assert!(!s.motion_blur.enabled);
        assert!(!s.chromatic_aberration.enabled);
        assert!(!s.vignette.enabled);
        assert!(!s.lens_distortion.enabled);
        assert!(!s.film_grain.enabled);
        assert!(!s.screen_space_reflections.enabled);
        assert!(!s.contact_shadows.enabled);
    }
}

/// Lens flare and sun glare (pass of Oxide, `lens_flare.rs`), as the Lens
/// Flares of another engine: a starburst glare around the sun, a soft halo and ghosts
/// along the line through the screen centre. Everything follows how bright
/// the scene is where the sun is, so a sun hidden by a wall or by clouds
/// gives no flare.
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
            tint: Color::srgb(1.0, 0.85, 0.7),
        }
    }
}
