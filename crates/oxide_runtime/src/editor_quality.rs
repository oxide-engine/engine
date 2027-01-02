//! The quality of the editor view (`oxide.view.quality`): antialiasing,
//! textures, shadows, effects and internal resolution, only for the viewport
//! camera. The scene and the game in Play stay as they are.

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
use oxide_render::view_resolution::{SuperResolution, ViewResolution, drawn_part};

pub fn plugin(app: &mut App) {
    app.add_systems(PostUpdate, (apply_to_camera, apply_to_shadows.after(ScalabilitySystems)));
}

fn apply_to_camera(
    mut commands: Commands,
    state: Option<Res<EditorState>>,
    scalability: Option<Res<RenderScalability>>,
    cameras: Query<
        (Entity, Option<&ViewAntiAliasing>, Option<&ViewResolution>, Option<&MipBias>, Has<TemporalAntiAliasing>, Has<SuperResolution>),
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
        Wanted::Tsr => Some(AntiAliasing::Tsr),
        Wanted::Fsr => Some(AntiAliasing::Fsr),
    }
    .map(ViewAntiAliasing);
    let percentage = scalability.map_or(0.0, |limits| limits.screen_percentage);
    let blur = match quality.textures {
        QualityLevel::High => 0.0,
        QualityLevel::Medium => 1.0,
        QualityLevel::Low => 2.5,
    };
    for (camera, current_aa, current_resolution, current_bias, taa, super_resolution) in &cameras {
        let mut camera = commands.entity(camera);
        let resolution = resolution(quality.resolution, percentage, taa, super_resolution);
        if current_aa.copied() != anti_aliasing {
            match anti_aliasing {
                Some(wanted) => camera.insert(wanted),
                None => camera.remove::<ViewAntiAliasing>(),
            };
        }
        if current_resolution != Some(&resolution) {
            camera.insert(resolution);
        }
        // TAA wants sharper textures: its correction is Bevy's.
        let bias = blur + if taa { MipBias::default().0 } else { 0.0 };
        if current_bias.map_or(0.0, |current| current.0) != bias {
            camera.insert(MipBias(bias));
        }
    }
}

/// The resolution of the view: the `asked` one or, by itself, that of the game
/// (`r.screen_percentage`), which only the temporal antialiasings can rebuild: with the
/// others the view shows every pixel. Also when it is 1: without a [`ViewResolution`] the
/// camera would follow `r.screen_percentage`.
fn resolution(asked: u32, percentage: f32, temporal: bool, super_resolution: bool) -> ViewResolution {
    let percentage = match asked {
        ViewQuality::AUTOMATIC if temporal => percentage,
        ViewQuality::AUTOMATIC => 0.0,
        asked => asked as f32,
    };
    ViewResolution(drawn_part(percentage, super_resolution))
}

/// Shadows belong to the whole scene: they are shrunk only while looking
/// from the editor camera, and go back to the game's at Play. The starting
/// point is the game's sizes, `r.shadows.*`.
fn apply_to_shadows(
    state: Option<Res<EditorState>>,
    scalability: Option<Res<RenderScalability>>,
    support: Option<Res<oxide_render::facet::FacetSupport>>,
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
    let virtual_sun = oxide_render::virtual_shadows::wanted(&scalability.shadows, support.as_deref());
    let (sun, lamps) = scalability.shadows.sizes(virtual_sun);
    // A virtual shadow map draws what the view shows and no more, whatever this size is: a
    // smaller one only cuts its pool into more pieces.
    let of_the_sun = if virtual_sun { 1 } else { divisor };
    // The minimum of the editor view never raises the game's shadows.
    let wanted = ((sun / of_the_sun).max(256.min(sun)), (lamps / divisor).max(128.min(lamps)));
    if (directional.size, point.size) != wanted {
        directional.size = wanted.0;
        point.size = wanted.1;
    }
}

/// The scene's rendering settings as the editor view uses them.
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
    // Colours and wires without light: the effects that follow would spoil them.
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
    // Unlit shows the material colours as they were chosen.
    if mode == ViewMode::Unlit {
        settings.tonemapping = Tonemapping::None;
        settings.color_grading = default();
    }
}

/// The editor view uses the scene settings as they are.
pub fn untouched(quality: &ViewQuality, mode: ViewMode) -> bool {
    quality.effects == QualityLevel::High && !matches!(mode, ViewMode::Unlit | ViewMode::Wireframe)
}

/// The highest Patina level for the editor view.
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
    fn the_view_is_drawn_as_the_game_unless_a_resolution_is_chosen() {
        let automatic = ViewQuality::AUTOMATIC;
        assert_eq!(resolution(automatic, 0.0, true, true).0, 0.67, "TSR by itself");
        assert_eq!(resolution(automatic, 80.0, true, true).0, 0.8, "as in the game");
        assert_eq!(resolution(automatic, 0.0, true, false).0, 1.0, "TAA");
        assert_eq!(resolution(automatic, 80.0, false, false).0, 1.0, "nothing would rebuild it");
        assert_eq!(resolution(100, 80.0, true, true).0, 1.0, "chosen in the menu");
        assert_eq!(resolution(50, 0.0, false, false).0, 0.5);
    }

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
