//! The rail of a [`CameraRail`] in the viewport while the level is edited: the
//! path, a tick for every second of the run (close together where it is slow),
//! and what the camera sees from where it is.
//!
//! Drawn when the camera, its rail or its aim spline is selected.

use bevy::prelude::*;
use oxide_protocol::icon_colors;
use oxide_remote::editor::component_handles::pixel_at;
use oxide_remote::editor::{EditorCamera, EditorGizmos, EditorState};
use oxide_spline::MeasuredSpline;

use crate::camera_rail::{CameraRail, CameraRailSystems, RailPlayer, RailRun};

/// More seconds than this and the ticks stand for more than one each.
const MOST_TICKS: usize = 240;
/// How far in front of the camera its frame is drawn, in pixels of the view.
const FRUSTUM_PIXELS: f32 = 70.0;

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(PostUpdate, draw.after(CameraRailSystems).after(TransformSystems::Propagate));
}

fn color(rgb: u32, alpha: f32) -> Color {
    Color::srgba_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, (alpha * 255.0) as u8)
}

/// The distances of the ticks of a run, one per second (or per more seconds,
/// on a very long one), with whether it is a round number of five.
fn ticks(run: &RailRun) -> Vec<(f32, bool)> {
    if run.seconds <= 0.0 || run.length <= 0.0 {
        return Vec::new();
    }
    let every = (run.seconds / MOST_TICKS as f32).ceil().max(1.0);
    let count = (run.seconds / every).floor() as usize;
    (0..=count).map(|tick| (run.one_way(tick as f32 * every), tick % 5 == 0)).collect()
}

/// A path as a line. Corners stay sharp enough with a point every half metre.
fn line(track: &MeasuredSpline) -> Vec<Vec3> {
    let pieces = ((track.length() * 2.0) as usize).clamp(32, 1024);
    (0..=pieces).map(|piece| track.position(track.length() * piece as f32 / pieces as f32)).collect()
}

fn draw(
    editor: Option<Res<EditorState>>,
    rails: Query<(Entity, &CameraRail, &RailPlayer, &GlobalTransform, Option<&Projection>)>,
    view: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    // Optional: the gizmo group exists only with the editor plugins.
    gizmos: Option<Gizmos<EditorGizmos>>,
) {
    let (Some(editor), Some(mut gizmos)) = (editor, gizmos) else { return };
    if editor.viewing_game() || editor.show.game_view {
        return;
    }
    let Ok((camera, view)) = view.single() else { return };
    let selected = |entity: Option<Entity>| entity.is_some_and(|entity| editor.selection.contains(&entity));
    for (entity, rail, player, place, projection) in &rails {
        if !(selected(Some(entity)) || selected(player.track_entity()) || selected(player.aim_entity())) {
            continue;
        }
        // Through the camera itself the picture is clean: it is there to judge the shot.
        if editor.looks_through(entity) {
            continue;
        }
        let ink = color(icon_colors::CAMERA, 0.95);
        if let Some(track) = player.track() {
            // The selected spline draws its own line, with its points.
            if !selected(player.track_entity()) {
                gizmos.linestrip(line(track), ink.with_alpha(0.7));
            }
            for (distance, round) in ticks(&player.run(rail)) {
                let at = track.position(distance);
                let size = pixel_at(camera, view, at) * if round { 8.0 } else { 4.5 };
                let across = track.direction(distance).cross(view.forward().as_vec3()).normalize_or_zero();
                gizmos.line(at - across * size, at + across * size, ink);
            }
        }
        if let Some(aim) = player.aim() {
            if !selected(player.aim_entity()) {
                gizmos.linestrip(line(aim), color(icon_colors::CAMERA, 0.35));
            }
            if let Some(length) = player.length().filter(|length| *length > 0.0) {
                let at = aim.position(aim.length() * (player.distance(rail) / length).clamp(0.0, 1.0));
                gizmos.line(place.translation(), at, color(icon_colors::CAMERA, 0.5));
            }
        }
        if let Some(Projection::Perspective(projection)) = projection {
            frustum(&mut gizmos, place, projection, pixel_at(camera, view, place.translation()) * FRUSTUM_PIXELS, ink);
        }
    }
}

/// The frame of the picture, with a triangle on its top side.
fn frustum(gizmos: &mut Gizmos<EditorGizmos>, place: &GlobalTransform, projection: &PerspectiveProjection, ahead: f32, ink: Color) {
    let at = |x: f32, y: f32| place.translation() + place.rotation() * Vec3::new(x, y, -ahead);
    let top = (projection.fov * 0.5).clamp(0.01, 1.5).tan() * ahead;
    let side = top * projection.aspect_ratio;
    let corners = [at(-side, top), at(side, top), at(side, -top), at(-side, -top)];
    for index in 0..4 {
        gizmos.line(place.translation(), corners[index], ink);
        gizmos.line(corners[index], corners[(index + 1) % 4], ink);
    }
    gizmos.linestrip([at(-side * 0.3, top * 1.1), at(0.0, top * 1.6), at(side * 0.3, top * 1.1), at(-side * 0.3, top * 1.1)], ink);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(draw).initialize(&mut world);
    }

    #[test]
    fn a_tick_every_second_closer_where_it_is_slow() {
        let rail = CameraRail { seconds: 10.0, ease_in_seconds: 3.0, ease_out_seconds: 0.0, ..default() };
        let ticks = ticks(&RailRun::new(&rail, 100.0));
        assert_eq!(ticks.len(), 11);
        assert!(ticks[1].0 - ticks[0].0 < (ticks[6].0 - ticks[5].0) * 0.5);
        assert!(ticks[5].1 && !ticks[4].1);
        assert!(super::ticks(&RailRun::new(&CameraRail { seconds: 1e6, ..rail }, 100.0)).len() <= MOST_TICKS + 1);
        assert!(super::ticks(&RailRun::new(&CameraRail::default(), 0.0)).is_empty());
    }
}
