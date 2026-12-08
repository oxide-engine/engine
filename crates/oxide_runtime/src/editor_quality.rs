//! La qualità della vista dell'editor (`oxide.view.quality`): antialiasing,
//! texture, ombre, effetti e risoluzione interna, solo per la camera del
//! viewport. La scena e il gioco in Play restano come sono.

use bevy::anti_alias::taa::TemporalAntiAliasing;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::light::{DirectionalLightShadowMap, PointLightShadowMap};
use bevy::prelude::*;
use bevy::render::camera::MipBias;
use oxide_protocol::editing::{QualityLevel, ViewAntiAliasing as Wanted, ViewMode, ViewQuality};
use oxide_remote::editor::{EditorCamera, EditorState};
use oxide_render::patina::PatinaQuality;
use oxide_render::scalability::{RenderScalability, ScalabilitySystems};
use oxide_render::settings::{AmbientOcclusionQuality, AntiAliasing, ExposureMode, RenderSettings, ViewAntiAliasing};
use oxide_render::view_resolution::ViewResolution;

pub fn plugin(app: &mut App) {
    app.add_systems(PostUpdate, (apply_to_camera, apply_to_shadows.after(ScalabilitySystems)));
}

fn apply_to_camera(
    mut commands: Commands,
    state: Option<Res<EditorState>>,
    cameras: Query<
        (Entity, Option<&ViewAntiAliasing>, Option<&ViewResolution>, Option<&MipBias>, Has<TemporalAntiAliasing>),
        With<EditorCamera>,
    >,
) {
    let Some(state) = state else { return };
    let quality = state.quality;
    let anti_aliasing = match quality.anti_aliasing {
        Wanted::Scene => None,
        Wanted::Off => Some(AntiAliasing::None),
        Wanted::Fxaa => Some(AntiAliasing::Fxaa),
        Wanted::Smaa => Some(AntiAliasing::Smaa),
        Wanted::Taa => Some(AntiAliasing::Taa),
    }
    .map(ViewAntiAliasing);
    let resolution = (quality.resolution < 100).then_some(ViewResolution(quality.resolution as f32 / 100.0));
    let blur = match quality.textures {
        QualityLevel::High => 0.0,
        QualityLevel::Medium => 1.0,
        QualityLevel::Low => 2.5,
    };
    for (camera, current_aa, current_resolution, current_bias, taa) in &cameras {
        let mut camera = commands.entity(camera);
        if current_aa.copied() != anti_aliasing {
            match anti_aliasing {
                Some(wanted) => camera.insert(wanted),
                None => camera.remove::<ViewAntiAliasing>(),
            };
        }
        if current_resolution.copied() != resolution {
            match resolution {
                Some(wanted) => camera.insert(wanted),
                None => camera.remove::<ViewResolution>(),
            };
        }
        // Il TAA vuole texture più nitide: la sua correzione è quella di Bevy.
        let bias = blur + if taa { MipBias::default().0 } else { 0.0 };
        if current_bias.map_or(0.0, |current| current.0) != bias {
            camera.insert(MipBias(bias));
        }
    }
}

/// Le ombre sono di tutta la scena: si rimpiccioliscono solo mentre si guarda
/// dalla camera dell'editor, e tornano quelle del gioco a Play. Il punto di
/// partenza sono le dimensioni del gioco, `r.shadows.*`.
fn apply_to_shadows(
    state: Option<Res<EditorState>>,
    scalability: Option<Res<RenderScalability>>,
    directional: Option<ResMut<DirectionalLightShadowMap>>,
    point: Option<ResMut<PointLightShadowMap>>,
) {
    let (Some(state), Some(scalability), Some(mut directional), Some(mut point)) = (state, scalability, directional, point) else {
        return;
    };
    let level = if state.viewing_game() { QualityLevel::High } else { state.quality.shadows };
    let divisor = match level {
        QualityLevel::High => 1,
        QualityLevel::Medium => 2,
        QualityLevel::Low => 4,
    };
    let (sun, lamps) = scalability.shadows.sizes();
    // Il minimo della vista dell'editor non alza mai le ombre del gioco.
    let wanted = ((sun / divisor).max(256.min(sun)), (lamps / divisor).max(128.min(lamps)));
    if (directional.size, point.size) != wanted {
        directional.size = wanted.0;
        point.size = wanted.1;
    }
}

/// Le impostazioni di rendering della scena come le usa la vista dell'editor.
pub fn adjust(settings: &mut RenderSettings, quality: &ViewQuality, mode: ViewMode) {
    if let Some(limit) = patina_limit(quality.effects) {
        let gi = &mut settings.global_illumination;
        gi.quality = gi.quality.min(limit);
        settings.volumetric_fog.step_count = settings.volumetric_fog.step_count.min(if quality.effects == QualityLevel::Low { 16 } else { 32 });
        settings.ambient_occlusion.quality = AmbientOcclusionQuality::Low;
        settings.height_fog.steps = settings.height_fog.steps.min(if quality.effects == QualityLevel::Low { 12 } else { 24 });
        settings.screen_space_reflections.steps = settings.screen_space_reflections.steps.min(8);
        settings.motion_blur.samples = settings.motion_blur.samples.min(1);
        settings.clouds.steps = settings.clouds.steps.min(if quality.effects == QualityLevel::Low { 24 } else { 48 });
        if quality.effects == QualityLevel::Low {
            settings.ambient_occlusion.enabled = false;
            settings.volumetric_fog.enabled = false;
            settings.screen_space_reflections.enabled = false;
            settings.contact_shadows.enabled = false;
        }
    }
    // Colori e fili senza luce: gli effetti che la seguono li rovinerebbero.
    if matches!(mode, ViewMode::Unlit | ViewMode::Wireframe) {
        settings.exposure.mode = ExposureMode::Manual;
        settings.bloom.enabled = false;
        settings.ambient_occlusion.enabled = false;
        settings.fog.enabled = false;
        settings.volumetric_fog.enabled = false;
        settings.height_fog.enabled = false;
        settings.clouds.enabled = false;
        settings.depth_of_field.enabled = false;
        settings.motion_blur.enabled = false;
        settings.chromatic_aberration.enabled = false;
        settings.vignette.enabled = false;
        settings.lens_distortion.enabled = false;
        settings.film_grain.enabled = false;
        settings.lens_flare.enabled = false;
        settings.screen_space_reflections.enabled = false;
        settings.contact_shadows.enabled = false;
    }
    // Unlit mostra i colori dei materiali come sono stati scelti.
    if mode == ViewMode::Unlit {
        settings.tonemapping = Tonemapping::None;
        settings.color_grading = default();
    }
}

/// La vista dell'editor usa le impostazioni della scena così come sono.
pub fn untouched(quality: &ViewQuality, mode: ViewMode) -> bool {
    quality.effects == QualityLevel::High && !matches!(mode, ViewMode::Unlit | ViewMode::Wireframe)
}

/// Il livello più alto di Patina per la vista dell'editor.
pub fn patina_limit(effects: QualityLevel) -> Option<PatinaQuality> {
    match effects {
        QualityLevel::High => None,
        QualityLevel::Medium => Some(PatinaQuality::Medium),
        QualityLevel::Low => Some(PatinaQuality::Low),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_effects_leave_the_scene_alone() {
        let mut settings = RenderSettings::default();
        adjust(&mut settings, &ViewQuality::default(), ViewMode::Lit);
        assert_eq!(settings, RenderSettings::default());
        assert!(untouched(&ViewQuality::default(), ViewMode::Lit));
    }

    #[test]
    fn lower_effects_never_raise_the_scene() {
        let mut settings = RenderSettings::default();
        settings.global_illumination.quality = PatinaQuality::Low;
        adjust(&mut settings, &ViewQuality { effects: QualityLevel::Medium, ..default() }, ViewMode::Lit);
        assert_eq!(settings.global_illumination.quality, PatinaQuality::Low);
    }
}
