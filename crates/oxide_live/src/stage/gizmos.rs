//! Stage helpers in the editor viewport (outside Play): the frustum of the
//! projectors, the scan field of the lasers with the frame they would draw,
//! the laser zones and the beam of a selected fixture.

use bevy::prelude::*;
use oxide_remote::editor::{EditorGizmos, EditorState};

use super::laser::{LaserProjector, LaserRuntime, LaserZone, ZoneKind, field_direction};
use super::projector::Projector;

const PROJECTOR: Color = Color::srgb(0.95, 0.8, 0.35);
const LASER: Color = Color::srgb(0.3, 1.0, 0.45);
const FORBIDDEN: Color = Color::srgb(1.0, 0.2, 0.2);
const LIMIT: Color = Color::srgb(1.0, 0.6, 0.1);

/// The far corners of a frustum looking along -Z, in the device's space.
fn frustum_corners(tan_x: f32, tan_y: f32, distance: f32) -> [Vec3; 4] {
    [
        Vec3::new(-tan_x, -tan_y, -1.0) * distance,
        Vec3::new(tan_x, -tan_y, -1.0) * distance,
        Vec3::new(tan_x, tan_y, -1.0) * distance,
        Vec3::new(-tan_x, tan_y, -1.0) * distance,
    ]
}

fn draw_pyramid(gizmos: &mut Gizmos<EditorGizmos>, global: &GlobalTransform, corners: [Vec3; 4], color: Color) {
    let origin = global.translation();
    let world = corners.map(|c| global.transform_point(c));
    for i in 0..4 {
        gizmos.line(origin, world[i], color);
        gizmos.line(world[i], world[(i + 1) % 4], color);
    }
}

/// `Update`: draws the helpers. Every device is drawn faintly; the selected
/// ones in full.
pub fn draw_stage_gizmos(
    editor: Option<Res<EditorState>>,
    gizmos: Option<Gizmos<EditorGizmos>>,
    projectors: Query<(Entity, &Projector, &GlobalTransform)>,
    lasers: Query<(Entity, &LaserProjector, &LaserRuntime, &GlobalTransform)>,
    zones: Query<(Entity, &LaserZone, &GlobalTransform)>,
) {
    let (Some(editor), Some(mut gizmos)) = (editor, gizmos) else { return };
    if editor.playing {
        return;
    }
    let alpha = |entity: Entity| if editor.selection.contains(&entity) { 1.0 } else { 0.35 };
    for (entity, projector, global) in &projectors {
        let a = alpha(entity);
        let tan_x = (projector.fov.clamp(1.0, 170.0).to_radians() * 0.5).tan();
        let tan_y = tan_x / projector.aspect.max(0.05);
        // The image at the reference distance, and the edge of the range.
        let distance = projector.reference_distance.clamp(0.1, projector.range.max(0.1));
        draw_pyramid(&mut gizmos, global, frustum_corners(tan_x, tan_y, distance), PROJECTOR.with_alpha(a));
        if a >= 1.0 {
            let far = frustum_corners(tan_x, tan_y, projector.range.max(0.1)).map(|c| global.transform_point(c));
            for i in 0..4 {
                gizmos.line(far[i], far[(i + 1) % 4], PROJECTOR.with_alpha(0.3));
            }
        }
    }
    for (entity, laser, runtime, global) in &lasers {
        let a = alpha(entity);
        let half = (laser.scan_angle.clamp(1.0, 120.0) * 0.5).to_radians().tan();
        let reach = laser.range.clamp(0.5, 6.0);
        draw_pyramid(&mut gizmos, global, frustum_corners(half, half, reach), LASER.with_alpha(a * 0.6));
        if a < 1.0 {
            continue;
        }
        // The frame the laser would draw, on the field at `reach` metres.
        let mut previous: Option<Vec3> = None;
        for point in &runtime.target {
            let at = global.transform_point(field_direction(point.x, point.y, laser.scan_angle) * reach);
            if let Some(from) = previous
                && point.is_lit()
            {
                let c = point.color;
                gizmos.line(from, at, Color::linear_rgb(c[0].max(0.15), c[1].max(0.15), c[2].max(0.15)));
            }
            previous = Some(at);
        }
    }
    for (entity, zone, global) in &zones {
        let color = match zone.kind {
            ZoneKind::Forbidden => FORBIDDEN,
            ZoneKind::Limit => LIMIT,
        };
        let transform = global.compute_transform();
        gizmos.cube(transform, color.with_alpha(alpha(entity).max(0.6)));
    }
}
