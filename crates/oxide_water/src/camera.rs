//! The camera and the water (`docs/water.md`, *Under water*): how deep each
//! camera is, for the underwater pass, the wet lens, the zones and the audio.

use bevy::prelude::*;
use oxide_render::lens_wetness::LensWetness;
use oxide_render::water::CameraUnderwater;

use crate::body::WaterBody;
use crate::flow::FlowDomain;
use crate::query::WaterQuery;

/// Seconds the sheet of water takes to run off the lens.
pub const SHEET_SECONDS: f32 = 3.5;

/// Live surf and water acoustic energy around the active camera (inspired by
/// `Zicore/swash` `surfsense`), published every frame for procedural or
/// layered audio in `oxide_audio` and Tarsia scripts.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Reflect)]
#[reflect(Resource, Default)]
pub struct SurfAudio {
    /// 0–1 intensity of nearshore breaking surf / swash near the listener.
    pub surf: f32,
    /// 0–1 intensity of flowing rapids / river current near the listener.
    pub flow: f32,
    /// 0–1 listener submersion (muffles above-water audio, raises underwater bed).
    pub submersion: f32,
    /// Horizontal distance to the nearest shoreline/shallow water (m), 0 if on shore.
    pub shore_distance: f32,
}

/// The water around a camera, written every frame. Gameplay and zones read
/// it (muffle the audio, change the grading).
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component, Default)]
pub struct CameraWater {
    /// 0 above the water, 1 under it; in between while the lens crosses the
    /// surface.
    pub submersion: f32,
    /// Metres under the surface (negative above it); 0 with no water.
    pub depth: f32,
    /// Seconds since the camera came out of the water (an hour: never in).
    pub since_out: f32,
}

impl Default for CameraWater {
    fn default() -> Self {
        Self { submersion: 0.0, depth: 0.0, since_out: 3600.0 }
    }
}

/// How far from the surface the lens counts as half in.
const LENS: f32 = 0.15;

pub(crate) fn update_cameras(
    mut commands: Commands,
    mut cameras: Query<
        (
            Entity,
            &GlobalTransform,
            Option<&mut CameraWater>,
            Option<&mut CameraUnderwater>,
            Option<&mut LensWetness>,
            Has<oxide_remote::editor::EditorCamera>,
        ),
        crate::Viewers,
    >,
    water: WaterQuery,
    bodies: Query<&WaterBody>,
    domains: Query<&FlowDomain>,
    mut surf_audio: Option<ResMut<SurfAudio>>,
    time: Res<Time<Real>>,
) {
    let dt = time.delta_secs();
    let mut best_surf = SurfAudio::default();
    let mut have_audio = false;
    for (entity, transform, state, underwater, lens, editor) in &mut cameras {
        let at = transform.translation();
        let hit = if water.is_empty() { None } else { water.at(at) };
        let depth = hit.map_or(f32::NEG_INFINITY, |hit| hit.sample.height - at.z);
        let submersion = ((depth + LENS) / (2.0 * LENS)).clamp(0.0, 1.0);
        if !have_audio && let Some(hit) = hit {
            let speed = hit.sample.velocity.length();
            let water_depth = hit.sample.depth.unwrap_or(24.0);
            let near_shore = (1.0 - (water_depth / 4.0).clamp(0.0, 1.0)).max(0.0);
            let steep = (1.0 - hit.sample.normal.z.clamp(0.0, 1.0)).sqrt();
            let height_atten = (1.0 - (at.z - hit.sample.height).abs() / 35.0).clamp(0.0, 1.0);
            best_surf = SurfAudio {
                surf: ((near_shore * 0.65 + steep * 0.85) * height_atten).clamp(0.0, 1.0),
                flow: ((speed / 4.0) * height_atten).clamp(0.0, 1.0),
                submersion: if depth.is_finite() { submersion } else { 0.0 },
                shore_distance: water_depth.max(0.0),
            };
            have_audio = true;
        }
        let mut next = state.as_deref().copied().unwrap_or_default();
        next.submersion = if depth.is_finite() { submersion } else { 0.0 };
        next.depth = if depth.is_finite() { depth } else { 0.0 };
        next.since_out = if next.submersion >= 0.5 { 0.0 } else { (next.since_out + dt).min(3600.0) };
        // The water's look for the underwater pass.
        let look = hit.and_then(|hit| {
            bodies.get(hit.entity).map(|b| b.look.clone()).ok().or_else(|| domains.get(hit.entity).map(|d| d.look.clone()).ok())
        });
        let pass = match (hit, look) {
            (Some(hit), Some(look)) => {
                let nz = hit.sample.normal.z.max(0.15);
                let surface_slope = Vec2::new(-hit.sample.normal.x / nz, -hit.sample.normal.y / nz);
                CameraUnderwater {
                    surface: hit.sample.height,
                    depth,
                    absorption: look.absorption(),
                    scattering: look.scattering(),
                    caustics: look.caustics.max(0.0),
                    surface_slope,
                }
            }
            _ => CameraUnderwater::default(),
        };
        // The sheet: full when the camera comes out, running off after. The
        // editor's camera is not a lens: it flies through the water without
        // getting wet (it still sees under water as the game would).
        let sheet = if !editor && next.submersion < 0.5 && next.since_out < SHEET_SECONDS { 1.0 - next.since_out / SHEET_SECONDS } else { 0.0 };
        match state {
            Some(mut state) => {
                state.set_if_neq(next);
            }
            None => {
                commands.entity(entity).try_insert(next);
            }
        }
        match underwater {
            Some(mut current) => {
                current.set_if_neq(pass);
            }
            None => {
                commands.entity(entity).try_insert(pass);
            }
        }
        match lens {
            Some(mut lens) => {
                if lens.sheet != sheet {
                    lens.sheet = sheet;
                }
            }
            None if sheet > 0.0 => {
                commands.entity(entity).try_insert(LensWetness { sheet, drops: 0.0 });
            }
            None => {}
        }
    }
    if let Some(audio) = surf_audio.as_deref_mut() {
        let alpha = (dt * 6.0).clamp(0.0, 1.0);
        audio.surf += (best_surf.surf - audio.surf) * alpha;
        audio.flow += (best_surf.flow - audio.flow) * alpha;
        audio.submersion = best_surf.submersion;
        audio.shore_distance = best_surf.shore_distance;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(update_cameras).initialize(&mut World::new());
    }
}
