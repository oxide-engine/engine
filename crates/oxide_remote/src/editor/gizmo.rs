//! Gizmo di traslazione, rotazione e scala sull'entità selezionata.
//!
//! Si disegna con i gizmo di Bevy, sopra la scena. Le maniglie si colpiscono
//! in spazio schermo; trascinandole si modifica il `Transform`. A fine
//! trascinamento la modifica finisce in [`EditorState::pending_edits`], da
//! dove l'editor la legge e la registra per l'annulla.

use super::{EditorCamera, EditorState, transform_data};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use oxide_protocol::{GizmoMode, TransformEdit};

#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct EditorGizmos;

/// Quanto lontano dal cursore (pixel logici) si colpisce una maniglia.
const HANDLE_TOLERANCE: f32 = 9.0;
/// Dimensione del gizmo rispetto alla distanza dalla camera: resta costante a schermo.
const SCREEN_SIZE: f32 = 0.16;

#[derive(Resource, Default)]
pub struct GizmoDrag {
    hovered: Option<usize>,
    active: Option<ActiveDrag>,
}

impl GizmoDrag {
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }
}

struct ActiveDrag {
    entity: Entity,
    axis: usize,
    mode: GizmoMode,
    start: Transform,
    start_global: GlobalTransform,
    /// Parametro lungo l'asse (traslazione, scala) o angolo a schermo (rotazione)
    /// al momento della presa.
    start_param: f32,
}

pub fn plugin(app: &mut App) {
    app.init_gizmo_group::<EditorGizmos>()
        .init_resource::<GizmoDrag>()
        .add_systems(Startup, configure);
}

fn configure(mut store: ResMut<GizmoConfigStore>) {
    let (config, _) = store.config_mut::<EditorGizmos>();
    // Sempre sopra la geometria, come nei gizmo di Unreal.
    config.depth_bias = -1.0;
    config.line.width = 3.0;
}

const AXIS_COLORS: [Color; 3] = [
    Color::srgb(0.95, 0.25, 0.25),
    Color::srgb(0.35, 0.85, 0.3),
    Color::srgb(0.3, 0.5, 1.0),
];
const ACTIVE_COLOR: Color = Color::srgb(1.0, 0.9, 0.2);

/// La geometria del gizmo per un'entità, vista da una camera.
struct Frame {
    origin: Vec3,
    size: f32,
    axes: [Vec3; 3],
}

impl Frame {
    fn new(mode: GizmoMode, global: &GlobalTransform, camera: &GlobalTransform) -> Self {
        let origin = global.translation();
        let size = (camera.translation() - origin).length().max(0.01) * SCREEN_SIZE;
        let axes = match mode {
            // La scala lavora negli assi locali; traslazione e rotazione in quelli del mondo.
            GizmoMode::Scale => {
                let (_, rotation, _) = global.to_scale_rotation_translation();
                [rotation * Vec3::X, rotation * Vec3::Y, rotation * Vec3::Z]
            }
            _ => [Vec3::X, Vec3::Y, Vec3::Z],
        };
        Self { origin, size, axes }
    }

    fn ring_radius(&self) -> f32 {
        self.size * 0.85
    }
}

fn color(axis: usize, highlighted: bool) -> Color {
    if highlighted { ACTIVE_COLOR } else { AXIS_COLORS[axis] }
}

pub fn draw(
    state: Res<EditorState>,
    drag: Res<GizmoDrag>,
    targets: Query<&GlobalTransform>,
    camera: Query<&GlobalTransform, With<EditorCamera>>,
    mut gizmos: Gizmos<EditorGizmos>,
) {
    let (Some(entity), Ok(camera)) = (state.selected, camera.single()) else {
        return;
    };
    let Ok(global) = targets.get(entity) else {
        return;
    };
    let frame = Frame::new(state.gizmo_mode, global, camera);
    let highlighted = drag.active.as_ref().map(|active| active.axis).or(drag.hovered);
    for (axis, direction) in frame.axes.iter().enumerate() {
        let color = color(axis, highlighted == Some(axis));
        let end = frame.origin + *direction * frame.size;
        match state.gizmo_mode {
            GizmoMode::Translate => {
                gizmos.arrow(frame.origin, end, color).with_tip_length(frame.size * 0.2);
            }
            GizmoMode::Rotate => {
                let rotation = Quat::from_rotation_arc(Vec3::Z, *direction);
                gizmos
                    .circle(Isometry3d::new(frame.origin, rotation), frame.ring_radius(), color)
                    .resolution(64);
            }
            GizmoMode::Scale => {
                gizmos.line(frame.origin, end, color);
                gizmos.cube(
                    Transform::from_translation(end).with_scale(Vec3::splat(frame.size * 0.1)),
                    color,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn interact(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    window: Query<&Window, With<PrimaryWindow>>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    mut state: ResMut<EditorState>,
    mut drag: ResMut<GizmoDrag>,
    mut transforms: Query<(&mut Transform, &GlobalTransform)>,
    parents: Query<&ChildOf>,
) {
    // W/E/R come in Unreal, ma solo quando la camera non è in volo (lì WASD muovono).
    if !buttons.pressed(MouseButton::Right) && drag.active.is_none() {
        for (key, mode) in [
            (KeyCode::KeyW, GizmoMode::Translate),
            (KeyCode::KeyE, GizmoMode::Rotate),
            (KeyCode::KeyR, GizmoMode::Scale),
        ] {
            if keys.just_pressed(key) {
                state.gizmo_mode = mode;
            }
        }
    }

    let (Ok(window), Ok((camera, camera_transform))) = (window.single(), camera.single()) else {
        return;
    };
    let cursor = window.cursor_position();

    // Trascinamento in corso.
    if let Some(active) = &drag.active {
        let entity = active.entity;
        if keys.just_pressed(KeyCode::Escape) {
            if let Ok((mut transform, _)) = transforms.get_mut(entity) {
                *transform = active.start;
            }
            drag.active = None;
            return;
        }
        if !buttons.pressed(MouseButton::Left) {
            let active = drag.active.take().expect("controllato sopra");
            if let Ok((transform, _)) = transforms.get(entity)
                && *transform != active.start
            {
                state.pending_edits.push(TransformEdit {
                    entity: entity.to_bits(),
                    before: transform_data(&active.start),
                    after: transform_data(transform),
                });
            }
            return;
        }
        let Some(cursor) = cursor else { return };
        let parent_global = parents
            .get(entity)
            .ok()
            .and_then(|child_of| transforms.get(child_of.parent()).ok().map(|(_, global)| *global));
        if let Ok((mut transform, _)) = transforms.get_mut(entity) {
            apply_drag(active, cursor, camera, camera_transform, parent_global, &mut transform);
        }
        return;
    }

    // Nessun trascinamento: cosa c'è sotto il cursore?
    drag.hovered = None;
    let (Some(entity), Some(cursor)) = (state.selected, cursor) else {
        return;
    };
    if buttons.pressed(MouseButton::Right) {
        return;
    }
    let Ok((transform, global)) = transforms.get(entity) else {
        return;
    };
    let frame = Frame::new(state.gizmo_mode, global, camera_transform);
    let hovered = hit_test(state.gizmo_mode, &frame, cursor, camera, camera_transform);
    drag.hovered = hovered;

    if let Some(axis) = hovered
        && buttons.just_pressed(MouseButton::Left)
    {
        let start_param = match state.gizmo_mode {
            GizmoMode::Rotate => screen_angle(&frame, cursor, camera, camera_transform),
            _ => axis_param(&frame, axis, cursor, camera, camera_transform),
        };
        if let Some(start_param) = start_param {
            drag.active = Some(ActiveDrag {
                entity,
                axis,
                mode: state.gizmo_mode,
                start: *transform,
                start_global: *global,
                start_param,
            });
        }
    }
}

fn hit_test(
    mode: GizmoMode,
    frame: &Frame,
    cursor: Vec2,
    camera: &Camera,
    camera_transform: &GlobalTransform,
) -> Option<usize> {
    let project = |point: Vec3| camera.world_to_viewport(camera_transform, point).ok();
    let mut best: Option<(usize, f32)> = None;
    for (axis, direction) in frame.axes.iter().enumerate() {
        let distance = match mode {
            GizmoMode::Rotate => {
                let rotation = Quat::from_rotation_arc(Vec3::Z, *direction);
                let points: Vec<Vec2> = (0..=48)
                    .filter_map(|step| {
                        let angle = step as f32 / 48.0 * std::f32::consts::TAU;
                        let local = Vec3::new(angle.cos(), angle.sin(), 0.0) * frame.ring_radius();
                        project(frame.origin + rotation * local)
                    })
                    .collect();
                points
                    .windows(2)
                    .map(|pair| distance_to_segment(cursor, pair[0], pair[1]))
                    .fold(f32::INFINITY, f32::min)
            }
            _ => match (project(frame.origin), project(frame.origin + *direction * frame.size)) {
                (Some(a), Some(b)) => distance_to_segment(cursor, a, b),
                _ => f32::INFINITY,
            },
        };
        if distance < HANDLE_TOLERANCE && best.is_none_or(|(_, best)| distance < best) {
            best = Some((axis, distance));
        }
    }
    best.map(|(axis, _)| axis)
}

fn distance_to_segment(point: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = if ab.length_squared() > f32::EPSILON {
        ((point - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    point.distance(a + ab * t)
}

/// Il punto dell'asse più vicino al raggio sotto il cursore, come parametro lungo l'asse.
fn axis_param(frame: &Frame, axis: usize, cursor: Vec2, camera: &Camera, camera_transform: &GlobalTransform) -> Option<f32> {
    let ray = camera.viewport_to_world(camera_transform, cursor).ok()?;
    closest_param_on_line(frame.origin, frame.axes[axis], ray.origin, *ray.direction)
}

/// Parametro `s` del punto di `origin + direction * s` più vicino alla retta `ray_origin + ray_direction * t`.
fn closest_param_on_line(origin: Vec3, direction: Vec3, ray_origin: Vec3, ray_direction: Vec3) -> Option<f32> {
    let w0 = origin - ray_origin;
    let a = direction.dot(direction);
    let b = direction.dot(ray_direction);
    let c = ray_direction.dot(ray_direction);
    let d = direction.dot(w0);
    let e = ray_direction.dot(w0);
    let denominator = a * c - b * b;
    // Asse quasi parallelo al raggio: il trascinamento non è definito.
    if denominator.abs() < 1e-6 {
        return None;
    }
    Some((b * e - c * d) / denominator)
}

fn screen_angle(frame: &Frame, cursor: Vec2, camera: &Camera, camera_transform: &GlobalTransform) -> Option<f32> {
    let center = camera.world_to_viewport(camera_transform, frame.origin).ok()?;
    let offset = cursor - center;
    Some(offset.y.atan2(offset.x))
}

fn apply_drag(
    active: &ActiveDrag,
    cursor: Vec2,
    camera: &Camera,
    camera_transform: &GlobalTransform,
    parent_global: Option<GlobalTransform>,
    transform: &mut Transform,
) {
    let frame = Frame::new(active.mode, &active.start_global, camera_transform);
    let direction = frame.axes[active.axis];
    let parent_affine = parent_global.map(|parent| parent.affine().inverse());
    let (_, parent_rotation, _) = parent_global
        .map(|parent| parent.to_scale_rotation_translation())
        .unwrap_or_default();

    match active.mode {
        GizmoMode::Translate => {
            let Some(param) = axis_param(&frame, active.axis, cursor, camera, camera_transform) else {
                return;
            };
            let world = active.start_global.translation() + direction * (param - active.start_param);
            transform.translation = match parent_affine {
                Some(inverse) => inverse.transform_point3(world),
                None => world,
            };
        }
        GizmoMode::Rotate => {
            let Some(angle) = screen_angle(&frame, cursor, camera, camera_transform) else {
                return;
            };
            // A schermo la y cresce verso il basso, quindi il verso dipende da
            // come l'asse è orientato rispetto alla camera.
            let facing = direction.dot(camera_transform.forward().as_vec3()).signum();
            let delta = (angle - active.start_param) * facing;
            let (_, start_rotation, _) = active.start_global.to_scale_rotation_translation();
            let world_rotation = Quat::from_axis_angle(direction, delta) * start_rotation;
            transform.rotation = (parent_rotation.inverse() * world_rotation).normalize();
        }
        GizmoMode::Scale => {
            let Some(param) = axis_param(&frame, active.axis, cursor, camera, camera_transform) else {
                return;
            };
            if active.start_param.abs() < 1e-4 {
                return;
            }
            let ratio = (param / active.start_param).max(0.01);
            let mut scale = active.start.scale;
            scale[active.axis] = active.start.scale[active.axis] * ratio;
            transform.scale = scale;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closest_point_on_axis() {
        // Asse X dall'origine, raggio che scende lungo -Y passando per x = 2.
        let param = closest_param_on_line(Vec3::ZERO, Vec3::X, Vec3::new(2.0, 5.0, 0.0), Vec3::NEG_Y);
        assert!((param.unwrap() - 2.0).abs() < 1e-5);
    }

    #[test]
    fn parallel_ray_has_no_param() {
        assert_eq!(closest_param_on_line(Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X), None);
    }

    #[test]
    fn segment_distance() {
        assert!((distance_to_segment(Vec2::new(1.0, 1.0), Vec2::ZERO, Vec2::new(2.0, 0.0)) - 1.0).abs() < 1e-6);
        assert!((distance_to_segment(Vec2::new(3.0, 0.0), Vec2::ZERO, Vec2::new(2.0, 0.0)) - 1.0).abs() < 1e-6);
    }
}
