//! Translation, rotation and scale gizmo on the selected entities, with
//! snapping, and the world grid.
//!
//! It is drawn with Bevy's gizmos, over the scene, around the main
//! entity of the selection. The handles are hit in screen space;
//! dragging them modifies the `Transform`s of the whole selection: same
//! translation, rotation around the pivot (the main entity), same
//! relative scale. In scale mode the cube at the centre scales all three
//! axes together (uniform scale), as in Unreal. At the end of the drag the changes end up in
//! [`EditorState::pending_edits`], from where the editor reads them and records them for
//! undo.

use super::{EditorCamera, EditorState, transform_data};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use oxide_protocol::editing::Snap;
use oxide_protocol::{GizmoMode, TransformEdit};

#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct EditorGizmos;

/// The grid sits behind the geometry, unlike the gizmo.
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct GridGizmos;

/// How far from the cursor (logical pixels) a handle is hit.
const HANDLE_TOLERANCE: f32 = 9.0;
/// Gizmo size relative to the distance from the camera: it stays constant on screen.
const SCREEN_SIZE: f32 = 0.16;
/// The handle at the centre of the scale gizmo: all three axes at once.
const UNIFORM: usize = 3;
/// Pixels of mouse travel (right or up) that double the uniform scale.
const UNIFORM_DRAG_PIXELS: f32 = 120.0;
/// Half the number of grid cells per side.
const GRID_HALF_CELLS: u32 = 20;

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

/// A dragged entity: as it was at the grab.
struct Held {
    entity: Entity,
    start: Transform,
    start_global: GlobalTransform,
}

struct ActiveDrag {
    axis: usize,
    mode: GizmoMode,
    /// The main one first: it gives the pivot and the axes.
    held: Vec<Held>,
    /// Parameter along the axis (translation, scale), screen angle (rotation)
    /// or screen travel (uniform scale) at the moment of the grab.
    start_param: f32,
}

pub fn plugin(app: &mut App) {
    app.init_gizmo_group::<EditorGizmos>()
        .init_gizmo_group::<GridGizmos>()
        .init_resource::<GizmoDrag>()
        .add_systems(Startup, configure);
}

fn configure(mut store: ResMut<GizmoConfigStore>) {
    let (config, _) = store.config_mut::<EditorGizmos>();
    // Always over the geometry, as in Unreal's gizmos.
    config.depth_bias = -1.0;
    config.line.width = 3.0;
    config.render_layers = bevy::camera::visibility::RenderLayers::layer(super::EDITOR_RENDER_LAYER);
    let (grid, _) = store.config_mut::<GridGizmos>();
    grid.line.width = 1.0;
    grid.render_layers = bevy::camera::visibility::RenderLayers::layer(super::EDITOR_RENDER_LAYER);
}

const AXIS_COLORS: [Color; 3] = [
    Color::srgb(0.95, 0.25, 0.25),
    Color::srgb(0.35, 0.85, 0.3),
    Color::srgb(0.3, 0.5, 1.0),
];
const ACTIVE_COLOR: Color = Color::srgb(1.0, 0.9, 0.2);

/// The gizmo geometry for an entity, seen from a camera.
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
            // Scale works in local axes; translation and rotation in world ones.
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
    match (highlighted, AXIS_COLORS.get(axis)) {
        (true, _) => ACTIVE_COLOR,
        (false, Some(color)) => *color,
        // The uniform handle.
        (false, None) => Color::srgb(0.85, 0.85, 0.85),
    }
}

/// Where the cursor is along the screen diagonal of the uniform scale:
/// right and up grow, left and down shrink.
fn uniform_param(cursor: Vec2) -> f32 {
    cursor.x - cursor.y
}

/// The factor of a uniform scale drag, from the screen travel.
fn uniform_ratio(start_param: f32, param: f32) -> f32 {
    let travel = (param - start_param) / UNIFORM_DRAG_PIXELS;
    // Doubling to the right, halving to the left, never through zero.
    2f32.powf(travel).max(0.01)
}

/// Rounds `value` to the nearest multiple of `step`, if there is a step.
pub fn snap_to(value: f32, step: Option<f32>) -> f32 {
    match step {
        Some(step) if step > 0.0 => (value / step).round() * step,
        _ => value,
    }
}

pub fn draw(
    state: Res<EditorState>,
    drag: Res<GizmoDrag>,
    targets: Query<&GlobalTransform>,
    camera: Query<&GlobalTransform, With<EditorCamera>>,
    mut gizmos: Gizmos<EditorGizmos>,
) {
    if state.viewing_game() || state.brush_active || !state.show.gizmos {
        return;
    }
    let (Some(entity), Ok(camera)) = (state.primary(), camera.single()) else {
        return;
    };
    // A box around the other selected entities, to see them.
    for other in state.selection.iter().filter(|other| **other != entity) {
        if let Ok(global) = targets.get(*other) {
            let size = (camera.translation() - global.translation()).length().max(0.01) * 0.03;
            gizmos.cube(Transform::from_translation(global.translation()).with_scale(Vec3::splat(size)), ACTIVE_COLOR);
        }
    }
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
    if state.gizmo_mode == GizmoMode::Scale {
        let (_, rotation, _) = global.to_scale_rotation_translation();
        gizmos.cube(
            Transform::from_translation(frame.origin).with_rotation(rotation).with_scale(Vec3::splat(frame.size * 0.16)),
            color(UNIFORM, highlighted == Some(UNIFORM)),
        );
    }
}

/// The grid on the ground (XY), only in the editor and not during Play. With
/// the translation snap on, the cells have that step.
pub fn draw_grid(state: Res<EditorState>, mut gizmos: Gizmos<GridGizmos>) {
    if state.viewing_game() || !state.show.grid {
        return;
    }
    let spacing = state.snap.translate.filter(|step| *step >= 0.05).unwrap_or(1.0);
    let cells = UVec2::splat(GRID_HALF_CELLS * 2);
    gizmos
        .grid(Isometry3d::IDENTITY, cells, Vec2::splat(spacing), Color::srgba(0.6, 0.6, 0.65, 0.25))
        .outer_edges();
    // The X and Y axes of the world, in the colors of the gizmo.
    let extent = GRID_HALF_CELLS as f32 * spacing;
    for (axis, color) in [(oxide_axes::FORWARD, AXIS_COLORS[0]), (oxide_axes::RIGHT, AXIS_COLORS[1])] {
        let lift = oxide_axes::UP * 0.001;
        gizmos.line(lift - axis * extent, lift + axis * extent, color.with_alpha(0.6));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn interact(
    input: Res<super::play_view::EditorInput>,
    window: Query<&Window, With<PrimaryWindow>>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    mut state: ResMut<EditorState>,
    mut drag: ResMut<GizmoDrag>,
    mut transforms: Query<(&mut Transform, &GlobalTransform)>,
    parents: Query<&ChildOf>,
) {
    if state.viewing_game() || state.brush_active || !state.show.gizmos {
        drag.active = None;
        drag.hovered = None;
        return;
    }
    let (buttons, keys) = (&input.buttons, &input.keys);

    let (Ok(window), Ok((camera, camera_transform))) = (window.single(), camera.single()) else {
        return;
    };
    let cursor = window.cursor_position();

    // Drag in progress.
    if let Some(active) = &drag.active {
        if keys.just_pressed(KeyCode::Escape) {
            for held in &active.held {
                if let Ok((mut transform, _)) = transforms.get_mut(held.entity) {
                    *transform = held.start;
                }
            }
            drag.active = None;
            return;
        }
        if !buttons.pressed(MouseButton::Left) {
            let active = drag.active.take().expect("checked above");
            for held in &active.held {
                if let Ok((transform, _)) = transforms.get(held.entity)
                    && *transform != held.start
                {
                    state.pending_edits.push(TransformEdit {
                        entity: held.entity.to_bits(),
                        before: transform_data(&held.start),
                        after: transform_data(transform),
                    });
                }
            }
            return;
        }
        let Some(cursor) = cursor else { return };
        let snap = state.snap;
        let updates: Vec<(Entity, Transform)> = active
            .held
            .iter()
            .map(|held| {
                let parent_global = parents
                    .get(held.entity)
                    .ok()
                    .and_then(|child_of| transforms.get(child_of.parent()).ok().map(|(_, global)| *global));
                (held.entity, apply_drag(active, held, cursor, camera, camera_transform, parent_global, snap))
            })
            .collect();
        for (entity, updated) in updates {
            if let Ok((mut transform, _)) = transforms.get_mut(entity) {
                *transform = updated;
            }
        }
        return;
    }

    // No drag: what is under the cursor?
    drag.hovered = None;
    let (Some(primary), Some(cursor)) = (state.primary(), cursor) else {
        return;
    };
    if buttons.pressed(MouseButton::Right) {
        return;
    }
    let Ok((_, global)) = transforms.get(primary) else {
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
            GizmoMode::Scale if axis == UNIFORM => Some(uniform_param(cursor)),
            _ => axis_param(&frame, axis, cursor, camera, camera_transform),
        };
        // The main one first, then the other selected ones.
        let order = std::iter::once(primary).chain(state.selection.iter().copied().filter(|entity| *entity != primary));
        let held: Vec<Held> = order
            .filter_map(|entity| {
                transforms.get(entity).ok().map(|(transform, global)| Held {
                    entity,
                    start: *transform,
                    start_global: *global,
                })
            })
            .collect();
        if let Some(start_param) = start_param {
            drag.active = Some(ActiveDrag {
                axis,
                mode: state.gizmo_mode,
                held,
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
    // The centre cube of the scale gizmo wins over the axes that start there.
    if mode == GizmoMode::Scale
        && let Some(centre) = project(frame.origin)
        && let Some(edge) = project(frame.origin + frame.axes[0] * frame.size * 0.08).or(Some(centre))
        && cursor.distance(centre) < (edge.distance(centre)).max(HANDLE_TOLERANCE)
    {
        return Some(UNIFORM);
    }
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

/// The point of the axis nearest to the ray under the cursor, as a parameter along the axis.
fn axis_param(frame: &Frame, axis: usize, cursor: Vec2, camera: &Camera, camera_transform: &GlobalTransform) -> Option<f32> {
    let ray = camera.viewport_to_world(camera_transform, cursor).ok()?;
    closest_param_on_line(frame.origin, frame.axes[axis], ray.origin, *ray.direction)
}

/// Parameter `s` of the point `origin + direction * s` nearest to the line `ray_origin + ray_direction * t`.
fn closest_param_on_line(origin: Vec3, direction: Vec3, ray_origin: Vec3, ray_direction: Vec3) -> Option<f32> {
    let w0 = origin - ray_origin;
    let a = direction.dot(direction);
    let b = direction.dot(ray_direction);
    let c = ray_direction.dot(ray_direction);
    let d = direction.dot(w0);
    let e = ray_direction.dot(w0);
    let denominator = a * c - b * b;
    // Axis almost parallel to the ray: the drag is not defined.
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

/// The new (local) `Transform` of a dragged entity.
fn apply_drag(
    active: &ActiveDrag,
    held: &Held,
    cursor: Vec2,
    camera: &Camera,
    camera_transform: &GlobalTransform,
    parent_global: Option<GlobalTransform>,
    snap: Snap,
) -> Transform {
    let mut transform = held.start;
    let primary = &active.held[0];
    let frame = Frame::new(active.mode, &primary.start_global, camera_transform);
    if active.mode == GizmoMode::Scale && active.axis == UNIFORM {
        let ratio = uniform_ratio(active.start_param, uniform_param(cursor));
        transform.scale = (held.start.scale * ratio).map(|axis| snap_to(axis, snap.scale).max(0.001));
        return transform;
    }
    let direction = frame.axes[active.axis];
    let parent_affine = parent_global.map(|parent| parent.affine().inverse());
    let (_, parent_rotation, _) = parent_global
        .map(|parent| parent.to_scale_rotation_translation())
        .unwrap_or_default();
    let to_local = |world: Vec3| match parent_affine {
        Some(inverse) => inverse.transform_point3(world),
        None => world,
    };

    match active.mode {
        GizmoMode::Translate => {
            let Some(param) = axis_param(&frame, active.axis, cursor, camera, camera_transform) else {
                return transform;
            };
            let delta = snap_to(param - active.start_param, snap.translate);
            transform.translation = to_local(held.start_global.translation() + direction * delta);
        }
        GizmoMode::Rotate => {
            let Some(angle) = screen_angle(&frame, cursor, camera, camera_transform) else {
                return transform;
            };
            // On screen y grows downwards and the picture is mirrored
            // (`oxide_render::axes`): the turn depends on both and on which side
            // of the axis the camera sees.
            let facing = direction.dot(camera_transform.forward().as_vec3()).signum() * camera.clip_from_view().x_axis.x.signum();
            let delta = (angle - active.start_param) * facing;
            let delta = snap_to(delta.to_degrees(), snap.rotate).to_radians();
            let turn = Quat::from_axis_angle(direction, delta);
            let pivot = primary.start_global.translation();
            let (_, start_rotation, start_position) = held.start_global.to_scale_rotation_translation();
            transform.translation = to_local(pivot + turn * (start_position - pivot));
            transform.rotation = (parent_rotation.inverse() * turn * start_rotation).normalize();
        }
        GizmoMode::Scale => {
            let Some(param) = axis_param(&frame, active.axis, cursor, camera, camera_transform) else {
                return transform;
            };
            if active.start_param.abs() < 1e-4 {
                return transform;
            }
            let ratio = (param / active.start_param).max(0.01);
            let scaled = snap_to(held.start.scale[active.axis] * ratio, snap.scale).max(0.001);
            transform.scale[active.axis] = scaled;
        }
    }
    transform
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closest_point_on_axis() {
        // X axis from the origin, ray going down along -Y passing through x = 2.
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

    #[test]
    fn uniform_scale_follows_the_mouse() {
        let start = uniform_param(Vec2::new(100.0, 100.0));
        assert_eq!(uniform_ratio(start, start), 1.0);
        // Right (or up) by the doubling distance doubles, left halves.
        assert!((uniform_ratio(start, uniform_param(Vec2::new(100.0 + UNIFORM_DRAG_PIXELS, 100.0))) - 2.0).abs() < 1e-5);
        assert!((uniform_ratio(start, uniform_param(Vec2::new(100.0, 100.0 + UNIFORM_DRAG_PIXELS))) - 0.5).abs() < 1e-5);
        assert!(uniform_ratio(start, start - 10_000.0) > 0.0);
    }

    #[test]
    fn snapping() {
        assert_eq!(snap_to(1.26, Some(0.25)), 1.25);
        assert_eq!(snap_to(-0.13, Some(0.25)), -0.25);
        assert_eq!(snap_to(1.26, None), 1.26);
        assert_eq!(snap_to(1.26, Some(0.0)), 1.26);
    }
}
