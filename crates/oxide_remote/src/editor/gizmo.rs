//! Gizmo di traslazione, rotazione e scala sulle entità selezionate, con
//! snapping, e la griglia del mondo.
//!
//! Si disegna con i gizmo di Bevy, sopra la scena, attorno all'entità
//! principale della selezione. Le maniglie si colpiscono in spazio schermo;
//! trascinandole si modificano i `Transform` di tutta la selezione: stessa
//! traslazione, rotazione attorno al pivot (l'entità principale), stessa
//! scala relativa. A fine trascinamento le modifiche finiscono in
//! [`EditorState::pending_edits`], da dove l'editor le legge e le registra per
//! l'annulla.

use super::{EditorCamera, EditorState, transform_data};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use oxide_protocol::editing::Snap;
use oxide_protocol::{GizmoMode, TransformEdit};

#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct EditorGizmos;

/// La griglia sta dietro alla geometria, a differenza del gizmo.
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct GridGizmos;

/// Quanto lontano dal cursore (pixel logici) si colpisce una maniglia.
const HANDLE_TOLERANCE: f32 = 9.0;
/// Dimensione del gizmo rispetto alla distanza dalla camera: resta costante a schermo.
const SCREEN_SIZE: f32 = 0.16;
/// Metà del numero di celle della griglia per lato.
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

/// Un'entità trascinata: come era alla presa.
struct Held {
    entity: Entity,
    start: Transform,
    start_global: GlobalTransform,
}

struct ActiveDrag {
    axis: usize,
    mode: GizmoMode,
    /// La principale per prima: dà il pivot e gli assi.
    held: Vec<Held>,
    /// Parametro lungo l'asse (traslazione, scala) o angolo a schermo (rotazione)
    /// al momento della presa.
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
    // Sempre sopra la geometria, come nei gizmo di Unreal.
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

/// Arrotonda `value` al multiplo più vicino di `step`, se c'è uno step.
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
    if state.playing {
        return;
    }
    let (Some(entity), Ok(camera)) = (state.primary(), camera.single()) else {
        return;
    };
    // Un riquadro attorno alle altre entità selezionate, per vederle.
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
}

/// La griglia sul piano XZ, solo nell'editor (non durante il Play). Con lo
/// snap della traslazione attivo le celle hanno quel passo.
pub fn draw_grid(state: Res<EditorState>, mut gizmos: Gizmos<GridGizmos>) {
    if state.playing {
        return;
    }
    let spacing = state.snap.translate.filter(|step| *step >= 0.05).unwrap_or(1.0);
    let cells = UVec2::splat(GRID_HALF_CELLS * 2);
    let flat = Isometry3d::from_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2));
    gizmos
        .grid(flat, cells, Vec2::splat(spacing), Color::srgba(0.6, 0.6, 0.65, 0.25))
        .outer_edges();
    // Gli assi X e Z del mondo, colorati come nel gizmo.
    let extent = GRID_HALF_CELLS as f32 * spacing;
    gizmos.line(Vec3::new(-extent, 0.001, 0.0), Vec3::new(extent, 0.001, 0.0), AXIS_COLORS[0].with_alpha(0.6));
    gizmos.line(Vec3::new(0.0, 0.001, -extent), Vec3::new(0.0, 0.001, extent), AXIS_COLORS[2].with_alpha(0.6));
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
    if state.playing {
        drag.active = None;
        drag.hovered = None;
        return;
    }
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
            let active = drag.active.take().expect("controllato sopra");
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

    // Nessun trascinamento: cosa c'è sotto il cursore?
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
            _ => axis_param(&frame, axis, cursor, camera, camera_transform),
        };
        // La principale per prima, poi le altre selezionate.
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

/// Il nuovo `Transform` (locale) di un'entità trascinata.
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
            // A schermo la y cresce verso il basso, quindi il verso dipende da
            // come l'asse è orientato rispetto alla camera.
            let facing = direction.dot(camera_transform.forward().as_vec3()).signum();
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

    #[test]
    fn snapping() {
        assert_eq!(snap_to(1.26, Some(0.25)), 1.25);
        assert_eq!(snap_to(-0.13, Some(0.25)), -0.25);
        assert_eq!(snap_to(1.26, None), 1.26);
        assert_eq!(snap_to(1.26, Some(0.0)), 1.26);
    }
}
