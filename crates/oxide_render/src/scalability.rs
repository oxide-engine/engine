//! Scalabilità del rendering: i limiti di qualità del gioco, come console
//! variables `r.*` (vedi `docs/console-variables.md`).
//!
//! Le [`RenderSettings`] decidono l'aspetto della scena; [`RenderScalability`]
//! mette un tetto al costo e vale per tutte le camere. I default non cambiano
//! niente. La vista dell'editor ha in più i suoi limiti (`editor_quality` in
//! `oxide_runtime`): vale sempre il più basso.
//!
//! - nuvole e nebbia d'altezza: nell'estrazione ([`RenderScalability::clouds`],
//!   [`RenderScalability::height_fog`]);
//! - SSR, contact shadows, motion blur, SSAO, qualità di Patina: sulle camere, prima di mettere i
//!   componenti di Bevy ([`RenderScalability::limit_camera`]);
//! - shadow map: le risorse `DirectionalLightShadowMap` e
//!   `PointLightShadowMap` ([`apply_shadow_maps`]).

use crate::patina::PatinaQuality;
use crate::settings::{AmbientOcclusionQuality, CloudsSettings, HeightFogSettings, RenderSettings};
use bevy::light::{DirectionalLightShadowMap, PointLightShadowMap};
use bevy::prelude::*;
use oxide_cvar::{CvarAppExt, CvarHelp, CvarRange};

/// I limiti di qualità del rendering, registrati come `r.*`.
#[derive(Resource, Reflect, Clone, Debug, PartialEq, Default)]
#[reflect(Resource, Default, Clone)]
pub struct RenderScalability {
    pub clouds: CloudsScalability,
    pub height_fog: HeightFogScalability,
    pub ssr: ScreenSpaceReflectionsScalability,
    pub contact_shadows: ContactShadowsScalability,
    pub motion_blur: MotionBlurScalability,
    pub shadows: ShadowsScalability,
    pub ssao: AmbientOcclusionScalability,
    pub patina: PatinaScalability,
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct CloudsScalability {
    #[reflect(@CvarRange::new(8.0, 256.0), @CvarHelp("Maximum ray-marching steps of the volumetric clouds."))]
    pub max_steps: u32,
    #[reflect(@CvarHelp("Cloud shadows on the ground (0 skips the shadow pass)."))]
    pub shadows: bool,
    /// Con meno passi il raggio va accorciato: 24 passi su 40 km sono passi di
    /// 1,6 km, più grandi delle nuvole, e all'orizzonte si vedono bande.
    #[reflect(@CvarRange::new(0.0, 1000000.0), @CvarHelp("Farthest cloud distance in meters (0 means no limit)."))]
    pub max_distance: f32,
}

impl Default for CloudsScalability {
    fn default() -> Self {
        // Il massimo che le nuvole usano comunque (`GpuClouds`).
        Self { max_steps: 256, shadows: true, max_distance: 0.0 }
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
        // Il massimo che la nebbia usa comunque (`GpuHeightFog`).
        Self { max_steps: 128 }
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
        // Il massimo che il motion blur usa comunque (`settings::post`).
        Self { max_samples: 32 }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct ShadowsScalability {
    #[reflect(@CvarRange::new(128.0, 16384.0), @CvarHelp("Shadow map size of directional lights, rounded to a power of two."))]
    pub directional_map_size: u32,
    #[reflect(@CvarRange::new(64.0, 8192.0), @CvarHelp("Shadow map size of point and spot lights, rounded to a power of two."))]
    pub point_map_size: u32,
}

impl Default for ShadowsScalability {
    fn default() -> Self {
        Self {
            directional_map_size: DirectionalLightShadowMap::default().size as u32,
            point_map_size: PointLightShadowMap::default().size as u32,
        }
    }
}

impl ShadowsScalability {
    /// Le dimensioni da dare alle shadow map: potenze di due.
    pub fn sizes(&self) -> (usize, usize) {
        (power_of_two(self.directional_map_size), power_of_two(self.point_map_size))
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
        Self { max_quality: AmbientOcclusionQuality::Ultra }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone)]
pub struct PatinaScalability {
    #[reflect(@CvarHelp("Highest global illumination quality: Low, Medium, High or Epic."))]
    pub max_quality: PatinaQuality,
}

impl Default for PatinaScalability {
    fn default() -> Self {
        Self { max_quality: PatinaQuality::Epic }
    }
}

impl RenderScalability {
    /// Le impostazioni di una camera dentro i limiti (SSR, contact shadows,
    /// motion blur, SSAO, Patina). Le nuvole e la nebbia si limitano in estrazione.
    pub fn limit_camera(&self, s: &mut RenderSettings) {
        s.global_illumination.quality = s.global_illumination.quality.min(self.patina.max_quality);
        s.screen_space_reflections.enabled &= self.ssr.enabled;
        s.contact_shadows.enabled &= self.contact_shadows.enabled;
        s.motion_blur.samples = s.motion_blur.samples.min(self.motion_blur.max_samples);
        if quality_rank(s.ambient_occlusion.quality) > quality_rank(self.ssao.max_quality) {
            s.ambient_occlusion.quality = self.ssao.max_quality;
        }
    }

    /// Le nuvole dentro i limiti.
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

    /// La nebbia d'altezza dentro i limiti.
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

/// La potenza di due più vicina (a pari distanza, la più grande).
fn power_of_two(size: u32) -> usize {
    let size = size.max(1);
    let up = size.next_power_of_two();
    let down = up >> 1;
    let nearest = if down > 0 && size - down < up - size { down } else { up };
    nearest as usize
}

/// Dove si applicano le shadow map: chi le cambia dopo (la vista
/// dell'editor) va messo `.after` questo set.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScalabilitySystems;

/// Registra la risorsa come `r.*` e il sistema delle shadow map.
pub(crate) fn build(app: &mut App) {
    app.register_type::<RenderScalability>()
        .register_cvars::<RenderScalability>("r")
        .add_systems(PostUpdate, apply_shadow_maps.in_set(ScalabilitySystems));
    crate::scalability_groups::build(app);
}

/// Le shadow map prendono le dimensioni di `r.shadows.*` quando cambiano
/// (anche al primo frame: i default sono quelli di Bevy).
pub fn apply_shadow_maps(
    scalability: Res<RenderScalability>,
    directional: Option<ResMut<DirectionalLightShadowMap>>,
    point: Option<ResMut<PointLightShadowMap>>,
) {
    if !scalability.is_changed() {
        return;
    }
    let (sun, lamps) = scalability.shadows.sizes();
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
    fn defaults_change_nothing() {
        let scalability = RenderScalability::default();
        let mut settings = RenderSettings::default();
        settings.ambient_occlusion.quality = AmbientOcclusionQuality::Ultra;
        settings.screen_space_reflections.enabled = true;
        settings.contact_shadows.enabled = true;
        settings.motion_blur.samples = 32;
        settings.clouds.steps = 256;
        settings.height_fog.steps = 128;
        let before = settings.clone();
        scalability.limit_camera(&mut settings);
        assert_eq!(settings, before);
        assert_eq!(scalability.clouds(&settings.clouds), settings.clouds);
        assert_eq!(scalability.height_fog(&settings.height_fog), settings.height_fog);
        assert_eq!(scalability.shadows.sizes(), (DirectionalLightShadowMap::default().size, PointLightShadowMap::default().size));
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

        // Una qualità già più bassa resta.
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
        let shadows = ShadowsScalability { directional_map_size: 1000, point_map_size: 500 };
        assert_eq!(shadows.sizes(), (1024, 512));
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
            "r.clouds.max_steps",
            "r.clouds.shadows",
            "r.clouds.max_distance",
            "r.height_fog.max_steps",
            "r.ssr.enabled",
            "r.contact_shadows.enabled",
            "r.motion_blur.max_samples",
            "r.shadows.directional_map_size",
            "r.shadows.point_map_size",
            "r.ssao.max_quality",
            "r.patina.max_quality",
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
