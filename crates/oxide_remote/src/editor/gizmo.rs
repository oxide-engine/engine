//! Translation, rotation and scale gizmo on the selected entities, with
//! snapping, and the world grid.
//!
//! It looks and works: arrows with solid cones to move, rings
//! to rotate, solid cubes to scale, squares between two axes to move (or
//! scale) along both at once, a centre handle (free move in the plane of the
//! view, or uniform scale), the handle under the cursor in yellow. X is red,
//! Y green, Z blue (`docs/axes.md`: X forward, Y right, Z up).
//!
//! It is drawn with Bevy's line gizmos over the scene geometry, with the same
//! size on screen at any distance. Solid shapes are filled with close lines;
//! a wider, faint line under every stroke softens its edges. An axis that
//! points at the camera fades out, a square seen edge-on too, and neither can
//! be grabbed then. While rotating, the swept angle is shaded on the ring and
//! written in degrees.
//!
//! The handles are hit in screen space; dragging them modifies the
//! `Transform`s of the whole selection: same translation, rotation around the
//! pivot (the main entity), same relative scale. At the end of the drag the
//! changes end up in [`EditorState::pending_edits`], from where the editor
//! reads them and records them for undo.
//!
//! Alt at the grab duplicates the selection and the copies are
//! dragged (the originals stay): at the end the copies go to
//! [`EditorState::pending_duplicates`] and become one undo step in the
//! editor. Shift while moving takes the camera along with the dragged actor.

use super::{Away, EditorCamera, EditorState, transform_data};
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use oxide_protocol::editing::Snap;
use oxide_protocol::{GizmoMode, GizmoSpace, TransformEdit};

/// The gizmo strokes (and the helpers other crates draw in the editor).
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct EditorGizmos;

/// A wide faint line under each stroke of the gizmo: softer edges.
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct GizmoHalo;

/// Thin lines: the fills of cones, cubes and squares, and the text.
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct GizmoFill;

/// The grid sits behind the geometry, unlike the gizmo.
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct GridGizmos;

/// Helpers that live in the scene, such as the radii of a sound: thin lines
/// hidden by the geometry in front of them. Draw each line also in
/// [`HiddenHelperGizmos`], fainter, to see where it passes behind.
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct HelperGizmos;

/// The helpers seen through the geometry: very thin, over everything.
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct HiddenHelperGizmos;

/// How far from the cursor (logical pixels) a handle is hit.
const HANDLE_TOLERANCE: f32 = 9.0;
/// Gizmo size relative to the distance from the camera: it stays constant on screen.
const SCREEN_SIZE: f32 = 0.16;
/// How many of the selected entities beside the main one have a box around them.
const MOST_BOXES: usize = 500;
/// Pixels of mouse travel (right or up) that double the uniform scale.
const UNIFORM_DRAG_PIXELS: f32 = 120.0;
/// Half the number of grid cells per side.
const GRID_HALF_CELLS: u32 = 20;

const STROKE_WIDTH: f32 = 3.0;
const HALO_WIDTH: f32 = 6.0;
const FILL_WIDTH: f32 = 1.5;
/// Pixels between the lines of a fill. They may overlap: where a line is
/// already drawn the next one at the same depth is dropped, so a translucent
/// fill does not get darker where its lines meet.
const FILL_STEP: f32 = 1.0;

// Proportions of the handles, as fractions of the gizmo size.
/// Where the shafts start: the centre handle sits before them.
const SHAFT_START: f32 = 0.13;
const ARROW_CONE_LENGTH: f32 = 0.24;
const ARROW_CONE_RADIUS: f32 = 0.08;
const SCALE_CUBE_HALF: f32 = 0.07;
const SCALE_CENTRE_HALF: f32 = 0.085;
const MOVE_CENTRE_RADIUS: f32 = 0.075;
/// The squares between two axes: from `PLANE_NEAR` to `PLANE_FAR` along both.
const PLANE_NEAR: f32 = 0.24;
const PLANE_FAR: f32 = 0.46;
const RING_RADIUS: f32 = 0.85;

/// The handles: the three axes (0, 1, 2), the centre, then the squares
/// between two axes: `PLANE + n` lies across the axes other than `n`.
pub(super) const CENTRE: usize = 3;
pub(super) const PLANE: usize = 4;

#[derive(Resource, Default)]
pub struct GizmoDrag {
    hovered: Option<usize>,
    active: Option<ActiveDrag>,
    /// The vertex a move holding V snapped to (`vertex_snap`), drawn as a mark.
    pub(super) snapped: Option<Vec3>,
}

/// A move in progress, for vertex snap: the handle and, for each dragged
/// entity (the main one first), where it was in the world at the grab.
pub(super) struct TranslationDrag {
    pub handle: usize,
    pub held: Vec<(Entity, Vec3)>,
    /// The directions of the handles, the world's or the object's.
    pub axes: [Vec3; 3],
}

impl GizmoDrag {
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// A move of `entity` from `start` by `handle`, under way.
    #[cfg(test)]
    pub(super) fn moving(entity: Entity, start: Transform, handle: usize) -> Self {
        let held = Held { entity, start, start_global: GlobalTransform::from(start) };
        let active = ActiveDrag {
            handle,
            mode: GizmoMode::Translate,
            space: GizmoSpace::World,
            held: vec![held],
            start_param: 0.0,
            start_hit: start.translation,
            start_direction: Vec3::ZERO,
            last_screen_angle: 0.0,
            turned: 0.0,
            duplicate: None,
            camera_start: Vec3::ZERO,
        };
        Self { hovered: None, active: Some(active), snapped: None }
    }

    pub(super) fn translation_drag(&self) -> Option<TranslationDrag> {
        let active = self.active.as_ref().filter(|active| active.mode == GizmoMode::Translate)?;
        let axes = match active.space {
            GizmoSpace::Local => {
                let turn = active.held.first()?.start_global.to_scale_rotation_translation().1;
                [turn * Vec3::X, turn * Vec3::Y, turn * Vec3::Z]
            }
            GizmoSpace::World => [Vec3::X, Vec3::Y, Vec3::Z],
        };
        Some(TranslationDrag {
            axes,
            handle: active.handle,
            held: active.held.iter().map(|held| (held.entity, held.start_global.translation())).collect(),
        })
    }

    /// The handle under the cursor (as of the last frame).
    pub fn hovered(&self) -> Option<usize> {
        self.hovered
    }
}

/// Copies the entities (with their descendants) next to the originals, with
/// the same parent: the pairs (original, copy) of every entity copied. The
/// runtime sets it, as it knows the scene format.
#[derive(Resource, Clone, Copy)]
pub struct DuplicateHook(pub fn(&mut World, &[Entity]) -> Vec<(Entity, Entity)>);

/// A dragged entity: as it was at the grab.
struct Held {
    entity: Entity,
    start: Transform,
    start_global: GlobalTransform,
}

struct ActiveDrag {
    handle: usize,
    mode: GizmoMode,
    space: GizmoSpace,
    /// The main one first: it gives the pivot and the axes.
    held: Vec<Held>,
    /// Parameter along the axis (translation, scale), screen angle (rotation)
    /// or screen travel (uniform scale) at the moment of the grab.
    start_param: f32,
    /// The point of the plane under the cursor at the grab (squares, free move).
    start_hit: Vec3,
    /// Rotation: the direction of the ring point grabbed, the screen angle of
    /// the cursor at the last frame and the angle turned so far (not snapped).
    start_direction: Vec3,
    last_screen_angle: f32,
    turned: f32,
    /// Alt at the grab: the entities dragged are copies of the selection,
    /// and `held` is switched to them once they exist.
    duplicate: Option<Duplicate>,
    /// Where the editor camera was at the grab: with Shift it follows the
    /// dragged actor, and the cursor is read as if it had not moved.
    camera_start: Vec3,
}

/// The copies made by an Alt drag.
struct Duplicate {
    /// The selection before the copy, to put back if the drag is cancelled.
    originals: Vec<Entity>,
    /// The roots of the copies (empty until they exist).
    copies: Vec<Entity>,
}

impl ActiveDrag {
    /// The angle of a rotation drag, snapped.
    fn rotation(&self, snap: Snap) -> f32 {
        snap_to(self.turned.to_degrees(), snap.rotate).to_radians()
    }
}

pub fn plugin(app: &mut App) {
    app.init_gizmo_group::<EditorGizmos>()
        .init_gizmo_group::<GizmoHalo>()
        .init_gizmo_group::<GizmoFill>()
        .init_gizmo_group::<GridGizmos>()
        .init_gizmo_group::<HelperGizmos>()
        .init_gizmo_group::<HiddenHelperGizmos>()
        .init_resource::<GizmoDrag>()
        .add_systems(Startup, configure);
}

fn configure(mut store: ResMut<GizmoConfigStore>) {
    let layer = || bevy::camera::visibility::RenderLayers::layer(super::EDITOR_RENDER_LAYER);
    // Always over the geometry. Lines write the depth
    // and a line at the same depth as one already drawn is dropped: the bias
    // puts the halo under the fills and the fills under the strokes.
    let over_the_scene = |config: &mut GizmoConfig, width: f32, depth_bias: f32| {
        config.depth_bias = depth_bias;
        config.line.width = width;
        config.line.joints = GizmoLineJoint::Round(4);
        config.render_layers = layer();
    };
    over_the_scene(store.config_mut::<EditorGizmos>().0, STROKE_WIDTH, -1.0);
    over_the_scene(store.config_mut::<GizmoFill>().0, FILL_WIDTH, -0.998);
    over_the_scene(store.config_mut::<GizmoHalo>().0, HALO_WIDTH, -0.996);
    let (grid, _) = store.config_mut::<GridGizmos>();
    grid.line.width = 1.0;
    grid.render_layers = layer();
    let (helpers, _) = store.config_mut::<HelperGizmos>();
    helpers.line.width = 2.0;
    helpers.line.joints = GizmoLineJoint::Round(4);
    helpers.render_layers = layer();
    let (hidden, _) = store.config_mut::<HiddenHelperGizmos>();
    hidden.line.width = 1.0;
    hidden.depth_bias = -1.0;
    hidden.render_layers = layer();
}

/// X red, Y green, Z blue.
const AXIS_COLORS: [Color; 3] = [
    Color::srgb(0.93, 0.21, 0.18),
    Color::srgb(0.45, 0.80, 0.12),
    Color::srgb(0.17, 0.48, 1.0),
];
/// The handle under the cursor or being dragged.
const ACTIVE_COLOR: Color = Color::srgb(1.0, 0.85, 0.05);
const CENTRE_COLOR: Color = Color::srgb(0.88, 0.88, 0.88);

/// The gizmo geometry for an entity, seen from a camera.
struct Frame {
    origin: Vec3,
    size: f32,
    axes: [Vec3; 3],
    /// From the camera towards the origin.
    view: Vec3,
}

impl Frame {
    fn new(mode: GizmoMode, space: GizmoSpace, global: &GlobalTransform, camera: &GlobalTransform) -> Self {
        let origin = global.translation();
        let size = (camera.translation() - origin).length().max(0.01) * SCREEN_SIZE;
        // A scale only makes sense along the axes of the object.
        let axes = if mode == GizmoMode::Scale || space == GizmoSpace::Local {
            let (_, rotation, _) = global.to_scale_rotation_translation();
            [rotation * Vec3::X, rotation * Vec3::Y, rotation * Vec3::Z]
        } else {
            [Vec3::X, Vec3::Y, Vec3::Z]
        };
        let view = (origin - camera.translation()).try_normalize().unwrap_or(camera.forward().as_vec3());
        Self { origin, size, axes, view }
    }

    fn ring_radius(&self) -> f32 {
        self.size * RING_RADIUS
    }

    /// How visible an axis is: it fades out as it turns towards the camera.
    fn axis_visibility(&self, axis: usize) -> f32 {
        fade(self.axes[axis].dot(self.view).abs(), 0.985, 0.94)
    }

    /// How visible a square between two axes is: it fades out edge-on.
    fn plane_visibility(&self, normal: usize) -> f32 {
        fade(self.axes[normal].dot(self.view).abs(), 0.1, 0.25)
    }

    /// The corners of the square across the axes other than `normal`.
    fn plane_corners(&self, normal: usize) -> [Vec3; 4] {
        let (a, b) = plane_axes(normal);
        let (a, b) = (self.axes[a] * self.size, self.axes[b] * self.size);
        [
            self.origin + a * PLANE_NEAR + b * PLANE_NEAR,
            self.origin + a * PLANE_FAR + b * PLANE_NEAR,
            self.origin + a * PLANE_FAR + b * PLANE_FAR,
            self.origin + a * PLANE_NEAR + b * PLANE_FAR,
        ]
    }

    /// World units per logical pixel at the origin.
    fn pixel(&self, camera: &Camera, camera_transform: &GlobalTransform) -> f32 {
        let up = camera_transform.up().as_vec3() * self.size;
        let on_screen = camera
            .world_to_viewport(camera_transform, self.origin)
            .ok()
            .zip(camera.world_to_viewport(camera_transform, self.origin + up).ok())
            .map(|(a, b)| a.distance(b))
            .filter(|pixels| *pixels > 1.0);
        on_screen.map_or(self.size / 100.0, |pixels| self.size / pixels)
    }
}

/// 1 up to `full`, 0 from `gone`, linear in between (either order).
fn fade(value: f32, gone: f32, full: f32) -> f32 {
    ((value - gone) / (full - gone)).clamp(0.0, 1.0)
}

/// The two axes of the square across from `normal`, in order (X→Y, Y→Z, Z→X).
fn plane_axes(normal: usize) -> (usize, usize) {
    ((normal + 1) % 3, (normal + 2) % 3)
}

fn color(handle: usize, highlighted: bool) -> Color {
    if highlighted {
        return ACTIVE_COLOR;
    }
    match handle {
        axis @ 0..3 => AXIS_COLORS[axis],
        // A square takes the color of the axis it is across from (XY is blue).
        plane if plane >= PLANE => AXIS_COLORS[plane - PLANE],
        _ => CENTRE_COLOR,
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

/// The move of a drag with grid snap: the dragged entity (the
/// first of the selection, at `start`) lands on the world grid along the
/// `axes` it moves on, and the rest of the selection moves by the same amount.
/// Along the axes of the object (`local`) there is no grid to land on: the move
/// itself goes by steps.
fn grid_move(start: Vec3, delta: Vec3, axes: [bool; 3], step: Option<f32>, local: Option<[Vec3; 3]>) -> Vec3 {
    let Some(step) = step.filter(|step| *step > 0.0) else { return delta };
    if let Some(directions) = local {
        return (0..3).filter(|axis| axes[*axis]).map(|axis| directions[axis] * snap_to(delta.dot(directions[axis]), Some(step))).sum();
    }
    Vec3::from_array(std::array::from_fn(|axis| {
        if axes[axis] { snap_to(start[axis] + delta[axis], Some(step)) - start[axis] } else { delta[axis] }
    }))
}

/// Where a ray meets the plane through `origin` across `normal` (in front of the ray).
fn ray_plane(origin: Vec3, normal: Vec3, ray_origin: Vec3, ray_direction: Vec3) -> Option<Vec3> {
    let facing = normal.dot(ray_direction);
    // Seen edge-on the plane gives no point.
    if facing.abs() < 1e-4 {
        return None;
    }
    let distance = normal.dot(origin - ray_origin) / facing;
    (distance >= 0.0).then(|| ray_origin + ray_direction * distance)
}

/// The move of a square drag: from the grabbed point to the one under the
/// cursor, along the two axes `a` and `b` only, each snapped.
fn plane_move(start_hit: Vec3, hit: Vec3, a: Vec3, b: Vec3, snap: Option<f32>) -> Vec3 {
    let delta = hit - start_hit;
    a * snap_to(delta.dot(a), snap) + b * snap_to(delta.dot(b), snap)
}

/// The factor of a square drag in scale mode: how far the point under the
/// cursor went along the diagonal of the two axes, compared with the grab.
fn plane_ratio(origin: Vec3, start_hit: Vec3, hit: Vec3, a: Vec3, b: Vec3) -> Option<f32> {
    let diagonal = a + b;
    let start = (start_hit - origin).dot(diagonal);
    (start.abs() > 1e-5).then(|| ((hit - origin).dot(diagonal) / start).max(0.01))
}

/// A rotation that lays text and flat shapes facing the camera, the right of
/// the picture along their x (the picture is mirrored: `oxide_render::axes`).
pub fn facing_camera(camera_transform: &GlobalTransform) -> Quat {
    let (_, rotation, _) = camera_transform.to_scale_rotation_translation();
    let right = oxide_axes::look_right(rotation);
    let up = rotation * Vec3::Y;
    Quat::from_mat3(&Mat3::from_cols(right, up, right.cross(up)))
}

/// Everything the drawing needs (each gizmo group comes with its own lifetimes).
struct Painter<'a, 'w0, 's0, 'w1, 's1, 'w2, 's2> {
    strokes: &'a mut Gizmos<'w0, 's0, EditorGizmos>,
    halo: &'a mut Gizmos<'w1, 's1, GizmoHalo>,
    fill: &'a mut Gizmos<'w2, 's2, GizmoFill>,
    /// World units per pixel.
    pixel: f32,
    /// From the camera towards the gizmo.
    view: Vec3,
}

impl Painter<'_, '_, '_, '_, '_, '_, '_> {
    /// A stroke with its soft halo.
    fn line(&mut self, a: Vec3, b: Vec3, color: Color) {
        self.halo.line(a, b, color.with_alpha(color.alpha() * 0.22));
        self.strokes.line(a, b, color);
    }

    /// A solid cone from the centre of its base to its tip.
    fn cone(&mut self, base: Vec3, tip: Vec3, radius: f32, color: Color) {
        let axis = (tip - base).normalize();
        let side = axis.any_orthonormal_vector();
        let other = axis.cross(side);
        let rim = |angle: f32| base + (side * angle.cos() + other * angle.sin()) * radius;
        let steps = ((std::f32::consts::TAU * radius / self.pixel / FILL_STEP).ceil() as usize).clamp(12, 96);
        for step in 0..steps {
            let angle = step as f32 / steps as f32 * std::f32::consts::TAU;
            self.fill.line(tip, rim(angle), color);
        }
        // The base, filled from the centre, then the outline.
        for step in 0..steps {
            let angle = step as f32 / steps as f32 * std::f32::consts::TAU;
            self.fill.line(base, rim(angle), color.darker(0.08));
        }
        self.halo.circle(Isometry3d::new(base, Quat::from_rotation_arc(Vec3::Z, axis)), radius, color.with_alpha(0.22)).resolution(24);
        for step in 0..12 {
            let angle = step as f32 / 12.0 * std::f32::consts::TAU;
            self.halo.line(tip, rim(angle), color.with_alpha(0.12));
        }
    }

    /// A solid box: its faces towards the camera, each a little shaded.
    fn cube(&mut self, centre: Vec3, axes: [Vec3; 3], half: f32, color: Color) {
        for (normal_axis, normal) in axes.iter().enumerate() {
            let towards = -normal.dot(self.view);
            let normal = *normal * towards.signum();
            if towards.abs() < 0.05 {
                continue;
            }
            let (u, v) = plane_axes(normal_axis);
            let (u, v) = (axes[u] * half, axes[v] * half);
            let face = centre + normal * half;
            let shade = color.mix(&Color::BLACK, (1.0 - towards.abs()) * 0.35);
            self.fill_quad([face - u - v, face + u - v, face + u + v, face - u + v], shade);
        }
        // The outline of the box, soft.
        for corner in 0..8 {
            let sign = |bit: usize| if corner & (1 << bit) == 0 { -1.0 } else { 1.0 };
            let at = centre + (axes[0] * sign(0) + axes[1] * sign(1) + axes[2] * sign(2)) * half;
            for bit in 0..3 {
                if corner & (1 << bit) == 0 {
                    self.halo.line(at, at + axes[bit] * 2.0 * half, color.with_alpha(0.2));
                }
            }
        }
    }

    /// Fills a flat quad (corners in order) with parallel lines.
    fn fill_quad(&mut self, corners: [Vec3; 4], color: Color) {
        let side = (corners[3] - corners[0]).length().max((corners[2] - corners[1]).length());
        let steps = ((side / self.pixel / FILL_STEP).ceil() as usize).clamp(2, 200);
        // From the nearest line to the farthest: where two overlap the farther
        // one fails the depth test, so a translucent fill shows no stripes.
        let near_first = (corners[0] + corners[1]).dot(self.view) <= (corners[3] + corners[2]).dot(self.view);
        for step in 0..=steps {
            let t = step as f32 / steps as f32;
            let t = if near_first { t } else { 1.0 - t };
            self.fill.line(corners[0].lerp(corners[3], t), corners[1].lerp(corners[2], t), color);
        }
    }

    /// An arc around `axis` from `from` (a unit direction across it), turning by
    /// `angle`, with strokes in front of the gizmo centre and fainter ones behind it.
    fn ring(&mut self, centre: Vec3, axis: Vec3, radius: f32, color: Color, behind: f32) {
        let start = axis.any_orthonormal_vector();
        let steps = 96;
        let point = |step: usize| centre + Quat::from_axis_angle(axis, step as f32 / steps as f32 * std::f32::consts::TAU) * start * radius;
        for step in 0..steps {
            let (a, b) = (point(step), point(step + 1));
            let far = ((a + b) * 0.5 - centre).dot(self.view) > 0.0;
            let color = if far { color.with_alpha(color.alpha() * behind) } else { color };
            self.line(a, b, color);
        }
    }

    /// The swept angle of a rotation: a shaded sector of the ring with its edges.
    fn sector(&mut self, centre: Vec3, axis: Vec3, from: Vec3, angle: f32, radius: f32, color: Color) {
        if angle.abs() < 1e-4 {
            return;
        }
        let arc_steps = ((angle.abs() / 0.05).ceil() as usize).clamp(2, 128);
        let at = |t: f32, r: f32| centre + Quat::from_axis_angle(axis, angle * t) * from * r;
        // Concentric arcs, so the shading does not pile up at the centre.
        let rings = ((radius / self.pixel / FILL_STEP).ceil() as usize).clamp(4, 200);
        let shade = color.with_alpha(0.3);
        for ring in 1..=rings {
            let r = radius * ring as f32 / rings as f32;
            self.fill.linestrip((0..=arc_steps).map(|step| at(step as f32 / arc_steps as f32, r)), shade);
        }
        self.line(centre, at(0.0, radius), color);
        self.line(centre, at(1.0, radius), color);
    }

    /// Text facing the camera, `pixels` high, its right end at `at`, and a degree sign.
    fn degrees(&mut self, at: Vec3, rotation: Quat, pixels: f32, value: f32) {
        let height = pixels * self.pixel;
        let text = format!("{value:.1}");
        let (right, up) = (rotation * Vec3::X, rotation * Vec3::Y);
        // The text first, then its shadow: the first line drawn at a depth wins.
        let sign = at + right * height * 0.45 + up * height * 0.38;
        let shadow = (right - up) * self.pixel * 1.5;
        for (offset, color) in [(Vec3::ZERO, Color::WHITE), (shadow, Color::srgba(0.0, 0.0, 0.0, 0.85))] {
            self.fill.text(Isometry3d::new(at + offset, rotation), &text, height, Vec2::new(0.5, 0.0), color);
            self.fill.circle(Isometry3d::new(sign + offset, rotation), height * 0.17, color).resolution(12);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    state: Res<EditorState>,
    drag: Res<GizmoDrag>,
    targets: Query<&GlobalTransform>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    mut strokes: Gizmos<EditorGizmos>,
    mut halo: Gizmos<GizmoHalo>,
    mut fill: Gizmos<GizmoFill>,
) {
    if state.viewing_game() || state.brush.is_active() || !state.show.gizmos {
        return;
    }
    let target = state.gizmo_target.filter(|target| targets.get(*target).is_ok());
    let (Some(entity), Ok((camera, camera_transform))) = (target.or(state.primary()), camera.single()) else {
        return;
    };
    // Looking through it: its gizmo would be on the lens.
    if state.looks_through(entity) {
        return;
    }
    // A box around the other selected entities, to see them: the last ones, when there are so many
    // that the boxes would be all there is to see.
    let others = state.selection.iter().rev().filter(|other| **other != entity && Some(**other) != state.primary().filter(|_| target.is_some()));
    for global in others.filter_map(|other| targets.get(*other).ok()).take(MOST_BOXES) {
        let size = (camera_transform.translation() - global.translation()).length().max(0.01) * 0.03;
        strokes.cube(Transform::from_translation(global.translation()).with_scale(Vec3::splat(size)), ACTIVE_COLOR);
    }
    let Ok(global) = targets.get(entity) else {
        return;
    };
    let frame = Frame::new(state.gizmo_mode, state.gizmo_space, global, camera_transform);
    let mut painter = Painter {
        pixel: frame.pixel(camera, camera_transform),
        view: frame.view,
        strokes: &mut strokes,
        halo: &mut halo,
        fill: &mut fill,
    };
    let active = drag.active.as_ref();
    let highlighted = active.map(|active| active.handle).or(drag.hovered);
    // While dragging, the other handles step back.
    let dim = |handle: usize| if active.is_some_and(|active| active.handle != handle) { 0.3 } else { 1.0 };
    let paint = |handle: usize, visibility: f32| {
        let color = color(handle, highlighted == Some(handle));
        color.with_alpha(visibility * dim(handle))
    };
    let size = frame.size;

    // Vertex snap (V): a square on the vertex the move went to.
    if let Some(vertex) = drag.snapped {
        let half = (camera_transform.translation() - vertex).length().max(0.01) * 0.006;
        let rotation = facing_camera(camera_transform);
        painter.strokes.rect(Isometry3d::new(vertex, rotation), Vec2::splat(half * 2.0), ACTIVE_COLOR);
        painter.halo.rect(Isometry3d::new(vertex, rotation), Vec2::splat(half * 2.0), ACTIVE_COLOR.with_alpha(0.3));
    }

    match state.gizmo_mode {
        GizmoMode::Translate | GizmoMode::Scale => {
            let translate = state.gizmo_mode == GizmoMode::Translate;
            // The squares first, under the axes.
            for normal in 0..3 {
                let visibility = frame.plane_visibility(normal);
                if visibility <= 0.0 {
                    continue;
                }
                let handle = PLANE + normal;
                let color = paint(handle, visibility);
                let corners = frame.plane_corners(normal);
                // The edges first: the first line drawn at a depth wins.
                for side in 0..4 {
                    painter.fill.line(corners[side], corners[(side + 1) % 4], color);
                }
                painter.fill_quad(corners, color.with_alpha(color.alpha() * 0.5));
            }
            for (axis, direction) in frame.axes.iter().enumerate() {
                let visibility = frame.axis_visibility(axis);
                if visibility <= 0.0 {
                    continue;
                }
                let color = paint(axis, visibility);
                let start = frame.origin + *direction * size * SHAFT_START;
                let tip = frame.origin + *direction * size;
                if translate {
                    let base = tip - *direction * size * ARROW_CONE_LENGTH;
                    painter.line(start, base, color);
                    painter.cone(base, tip, size * ARROW_CONE_RADIUS, color);
                } else {
                    let centre = tip - *direction * size * SCALE_CUBE_HALF;
                    painter.line(start, centre - *direction * size * SCALE_CUBE_HALF, color);
                    painter.cube(centre, frame.axes, size * SCALE_CUBE_HALF, color);
                }
            }
            let color = paint(CENTRE, 1.0);
            if translate {
                // Free move in the plane of the view.
                let rotation = facing_camera(camera_transform);
                let radius = size * MOVE_CENTRE_RADIUS;
                painter.halo.circle(Isometry3d::new(frame.origin, rotation), radius, color.with_alpha(0.22)).resolution(32);
                painter.strokes.circle(Isometry3d::new(frame.origin, rotation), radius, color).resolution(32);
            } else {
                painter.cube(frame.origin, frame.axes, size * SCALE_CENTRE_HALF, color);
            }
        }
        GizmoMode::Rotate => {
            for (axis, direction) in frame.axes.iter().enumerate() {
                let behind = if highlighted == Some(axis) { 0.55 } else { 0.25 };
                painter.ring(frame.origin, *direction, frame.ring_radius(), paint(axis, 1.0), behind);
            }
            if let Some(active) = active
                && active.handle < 3
            {
                let axis = frame.axes[active.handle];
                let radius = frame.ring_radius();
                let angle = active.rotation(state.snap);
                painter.sector(frame.origin, axis, active.start_direction, angle, radius, ACTIVE_COLOR);
                let end = Quat::from_axis_angle(axis, angle) * active.start_direction;
                let rotation = facing_camera(camera_transform);
                let label = frame.origin + end * (radius + size * 0.22);
                painter.degrees(label, rotation, 15.0, angle.to_degrees());
            }
        }
    }
}

/// The grid on the ground (XY), only in the editor and not during Play. With
/// the translation snap on, the cells have that step.
pub fn draw_grid(state: Res<EditorState>, mut gizmos: Gizmos<GridGizmos>) {
    if state.viewing_game() || !state.show.grid || state.show.game_view {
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
    navigation: Res<super::camera::Navigation>,
    window: Query<(&Window, &bevy::window::RawHandleWrapper), With<PrimaryWindow>>,
    camera: Query<(Entity, &Camera, &GlobalTransform), With<EditorCamera>>,
    mut state: ResMut<EditorState>,
    mut drag: ResMut<GizmoDrag>,
    mut transforms: Query<(&mut Transform, &GlobalTransform)>,
    away: Query<(), With<Away>>,
    parents: Query<&ChildOf>,
    hook: Option<Res<DuplicateHook>>,
    handles: Res<super::component_handles::Handles>,
    mut commands: Commands,
) {
    // A stand-in the gizmo was put on, when it is still there.
    let target = state.gizmo_target.filter(|target| transforms.get(*target).is_ok());
    if state.viewing_game() || state.brush.is_active() || !state.show.gizmos || state.primary().is_some_and(|entity| state.looks_through(entity)) {
        drag.active = None;
        drag.hovered = None;
        return;
    }
    let (buttons, keys) = (&input.buttons, &input.keys);

    let (Ok((window, handle)), Ok((camera_entity, camera, real_camera))) = (window.single(), camera.single()) else {
        return;
    };
    let in_front = crate::host_window::hwnd_of(handle).is_some_and(crate::host_window::in_foreground);
    let cursor = window.cursor_position();
    // The camera as it was at the grab: a camera that follows the actor
    // (Shift) must not move the cursor's ray, or the actor would run away.
    let grab_camera = drag
        .active
        .as_ref()
        .map(|active| GlobalTransform::from(real_camera.compute_transform().with_translation(active.camera_start)))
        .unwrap_or(*real_camera);
    let camera_transform = &grab_camera;

    // A rotation follows the cursor around the centre, turn after turn.
    if let (Some(active), Some(cursor)) = (drag.active.as_mut(), cursor)
        && active.mode == GizmoMode::Rotate
    {
        advance_rotation(active, cursor, camera, camera_transform);
    }

    // Drag in progress.
    if let Some(active) = &drag.active {
        if keys.just_pressed(KeyCode::Escape) {
            let active = drag.active.take().expect("checked above");
            match active.duplicate {
                // The copies go away, the originals were never moved.
                Some(duplicate) => {
                    for copy in duplicate.copies {
                        commands.entity(copy).try_despawn();
                    }
                    state.select(duplicate.originals);
                }
                None => {
                    for held in &active.held {
                        if let Ok((mut transform, _)) = transforms.get_mut(held.entity) {
                            *transform = held.start;
                        }
                    }
                }
            }
            return;
        }
        if !buttons.pressed(MouseButton::Left) {
            let active = drag.active.take().expect("checked above");
            match active.duplicate {
                // One undo step in the editor: the copies, where they were dropped.
                Some(duplicate) if !duplicate.copies.is_empty() => {
                    state.pending_duplicates.push(duplicate.copies.iter().map(|copy| copy.to_bits()).collect());
                }
                Some(_) => {}
                None => {
                    // A stand-in is not an entity of the level: who put the gizmo on it records the change.
                    for held in active.held.iter().filter(|held| Some(held.entity) != target) {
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
                }
            }
            return;
        }
        // The copies do not exist yet: the drag starts at the next frame.
        if active.duplicate.as_ref().is_some_and(|duplicate| duplicate.copies.is_empty()) {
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
        let primary_moved = updates.first().map(|(_, updated)| {
            let start = &active.held[0];
            let parent = parents.get(start.entity).ok().and_then(|child_of| transforms.get(child_of.parent()).ok().map(|(_, global)| *global));
            let world = |local: &Transform| parent.map_or(local.translation, |parent| parent.transform_point(local.translation));
            world(updated) - world(&start.start)
        });
        let follow = active.mode == GizmoMode::Translate && super::camera::shift_down(keys, in_front);
        let camera_start = active.camera_start;
        for (entity, updated) in updates {
            if let Ok((mut transform, _)) = transforms.get_mut(entity) {
                *transform = updated;
            }
        }
        // Shift: the camera keeps its place relative to the actor.
        if follow
            && let Some(moved) = primary_moved
            && let Ok((mut camera, _)) = transforms.get_mut(camera_entity)
        {
            camera.translation = camera_start + moved;
        }
        return;
    }

    // No drag: what is under the cursor?
    drag.hovered = None;
    let (Some(primary), Some(cursor)) = (target.or(state.primary()), cursor) else {
        return;
    };
    // The camera is being moved, the left button is the camera's, or it is on a handle.
    if handles.busy() || buttons.pressed(MouseButton::Right) || navigation.gesture.is_some() || (navigation.left_is_camera && buttons.pressed(MouseButton::Left)) {
        return;
    }
    let Ok((_, global)) = transforms.get(primary) else {
        return;
    };
    let frame = Frame::new(state.gizmo_mode, state.gizmo_space, global, camera_transform);
    let hovered = hit_test(state.gizmo_mode, &frame, cursor, camera, camera_transform);
    drag.hovered = hovered;

    if let Some(handle) = hovered
        && buttons.just_pressed(MouseButton::Left)
    {
        let ray = camera.viewport_to_world(camera_transform, cursor).ok();
        let plane_hit = |normal: Vec3| ray.and_then(|ray| ray_plane(frame.origin, normal, ray.origin, *ray.direction));
        let mut start_hit = frame.origin;
        let mut start_direction = Vec3::ZERO;
        let start_param = match (state.gizmo_mode, handle) {
            (GizmoMode::Rotate, axis) => {
                start_direction = nearest_ring_direction(&frame, axis, cursor, camera, camera_transform);
                screen_angle(&frame, cursor, camera, camera_transform)
            }
            (GizmoMode::Scale, CENTRE) => Some(uniform_param(cursor)),
            (GizmoMode::Translate, CENTRE) => plane_hit(frame.view).map(|hit| {
                start_hit = hit;
                0.0
            }),
            (_, plane) if plane >= PLANE => plane_hit(frame.axes[plane - PLANE]).map(|hit| {
                start_hit = hit;
                0.0
            }),
            (_, axis) => axis_param(&frame, axis, cursor, camera, camera_transform),
        };
        // The main one first, then the other selected ones.
        // A stand-in moves alone.
        let others = state.selection.iter().copied().filter(|entity| *entity != primary && target.is_none());
        let order = std::iter::once(primary).chain(others);
        let held: Vec<Held> = order
            .filter_map(|entity| {
                transforms.get(entity).ok().map(|(transform, global)| Held {
                    entity,
                    start: *transform,
                    start_global: *global,
                })
            })
            .collect();
        let Some(start_param) = start_param else { return };
        if target.is_none() && state.selection.iter().any(|entity| away.contains(*entity)) {
            commands.queue(hold_the_rest);
        }
        // Alt: the copies are dragged, the originals stay where they are.
        let duplicate = (super::camera::alt_down(keys, in_front) && hook.is_some() && target.is_none()).then(|| Duplicate { originals: state.selection.to_vec(), copies: Vec::new() });
        if let (Some(_), Some(hook)) = (&duplicate, hook) {
            let hook = hook.0;
            commands.queue(move |world: &mut World| start_duplicate(world, hook));
        }
        drag.active = Some(ActiveDrag {
            handle,
            mode: state.gizmo_mode,
            space: state.gizmo_space,
            held,
            start_param,
            start_hit,
            start_direction,
            last_screen_angle: start_param,
            turned: 0.0,
            duplicate,
            camera_start: real_camera.translation(),
        });
    }
}

/// The selected objects that were not loaded come, and are dragged with the others: a drag on
/// part of the selection would be a surprise.
fn hold_the_rest(world: &mut World) {
    let selection = world.resource::<EditorState>().selection.to_vec();
    crate::bring(world, selection.iter().copied());
    let start = |entity: Entity| Some(Held { entity, start: *world.get::<Transform>(entity)?, start_global: *world.get::<GlobalTransform>(entity)? });
    let all: Vec<Held> = selection.into_iter().filter_map(start).collect();
    if let Some(active) = &mut world.resource_mut::<GizmoDrag>().active {
        let known: EntityHashSet = active.held.iter().map(|held| held.entity).collect();
        active.held.extend(all.into_iter().filter(|held| !known.contains(&held.entity)));
    }
}

/// Makes the copies of an Alt drag and switches the drag (and the selection) to them.
fn start_duplicate(world: &mut World, hook: fn(&mut World, &[Entity]) -> Vec<(Entity, Entity)>) {
    let Some(active) = &world.resource::<GizmoDrag>().active else { return };
    let originals: Vec<Entity> = active.held.iter().map(|held| held.entity).collect();
    let pairs: EntityHashMap<Entity> = hook(world, &originals).into_iter().collect();
    let copy_of = |entity: Entity| pairs.get(&entity).copied();
    let copies: EntityHashSet = pairs.values().copied().collect();
    // The roots of the copies: copies of dragged entities whose parent is not a copy.
    let roots: Vec<Entity> = originals
        .iter()
        .filter_map(|original| copy_of(*original))
        .filter(|copy| world.get::<ChildOf>(*copy).is_none_or(|child_of| !copies.contains(&child_of.parent())))
        .collect();
    let complete = originals.iter().all(|original| copy_of(*original).is_some());
    let switched = world.get_resource_mut::<GizmoDrag>().is_some_and(|mut drag| {
        let Some(active) = drag.active.as_mut().filter(|active| active.duplicate.is_some()) else { return false };
        // Everything copied, or nothing: a drag on half the selection would be a surprise.
        if !complete {
            active.duplicate = None;
            return false;
        }
        for held in &mut active.held {
            held.entity = copy_of(held.entity).expect("checked above");
        }
        if let Some(duplicate) = active.duplicate.as_mut() {
            duplicate.copies = roots.clone();
        }
        true
    });
    if !switched {
        // The drag is over (or cannot go on with copies): no copies are left behind.
        for copy in roots {
            if let Ok(entity) = world.get_entity_mut(copy) {
                entity.despawn();
            }
        }
        return;
    }
    let mut state = world.resource_mut::<EditorState>();
    let selection: Vec<Entity> = state.selection.iter().filter_map(|entity| copy_of(*entity)).collect();
    state.select(selection);
}

fn hit_test(
    mode: GizmoMode,
    frame: &Frame,
    cursor: Vec2,
    camera: &Camera,
    camera_transform: &GlobalTransform,
) -> Option<usize> {
    let project = |point: Vec3| camera.world_to_viewport(camera_transform, point).ok();
    // The centre handle wins over the axes that start there.
    if mode != GizmoMode::Rotate
        && let Some(centre) = project(frame.origin)
    {
        let reach = if mode == GizmoMode::Scale { SCALE_CENTRE_HALF * 1.2 } else { MOVE_CENTRE_RADIUS };
        let edge = project(frame.origin + camera_transform.up().as_vec3() * frame.size * reach).unwrap_or(centre);
        if cursor.distance(centre) < edge.distance(centre).max(HANDLE_TOLERANCE * 0.8) {
            return Some(CENTRE);
        }
    }
    let mut best: Option<(usize, f32)> = None;
    for (axis, direction) in frame.axes.iter().enumerate() {
        let distance = match mode {
            GizmoMode::Rotate => {
                let start = direction.any_orthonormal_vector();
                let points: Vec<(Vec2, bool)> = (0..=64)
                    .filter_map(|step| {
                        let turn = Quat::from_axis_angle(*direction, step as f32 / 64.0 * std::f32::consts::TAU);
                        let offset = turn * start * frame.ring_radius();
                        project(frame.origin + offset).map(|point| (point, offset.dot(frame.view) > 0.0))
                    })
                    .collect();
                points
                    .windows(2)
                    // The half behind the centre gives way to the one in front.
                    .map(|pair| distance_to_segment(cursor, pair[0].0, pair[1].0) + if pair[0].1 && pair[1].1 { 3.0 } else { 0.0 })
                    .fold(f32::INFINITY, f32::min)
            }
            _ if frame.axis_visibility(axis) < 0.3 => f32::INFINITY,
            _ => match (project(frame.origin + *direction * frame.size * SHAFT_START), project(frame.origin + *direction * frame.size)) {
                (Some(a), Some(b)) => distance_to_segment(cursor, a, b),
                _ => f32::INFINITY,
            },
        };
        if distance < HANDLE_TOLERANCE && best.is_none_or(|(_, best)| distance < best) {
            best = Some((axis, distance));
        }
    }
    if let Some((axis, _)) = best {
        return Some(axis);
    }
    if mode == GizmoMode::Rotate {
        return None;
    }
    (0..3).find_map(|normal| {
        if frame.plane_visibility(normal) < 0.3 {
            return None;
        }
        let corners: Option<Vec<Vec2>> = frame.plane_corners(normal).into_iter().map(project).collect();
        corners.filter(|corners| inside_quad(cursor, corners)).map(|_| PLANE + normal)
    })
}

/// Whether `point` is inside the convex quad `corners` (either winding).
fn inside_quad(point: Vec2, corners: &[Vec2]) -> bool {
    let sides: Vec<f32> = (0..corners.len())
        .map(|index| {
            let (a, b) = (corners[index], corners[(index + 1) % corners.len()]);
            (b - a).perp_dot(point - a)
        })
        .collect();
    sides.iter().all(|side| *side >= 0.0) || sides.iter().all(|side| *side <= 0.0)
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

/// The direction (from the centre, across the axis) of the ring point nearest to the cursor on screen.
fn nearest_ring_direction(frame: &Frame, axis: usize, cursor: Vec2, camera: &Camera, camera_transform: &GlobalTransform) -> Vec3 {
    let direction = frame.axes[axis];
    let start = direction.any_orthonormal_vector();
    (0..128)
        .map(|step| Quat::from_axis_angle(direction, step as f32 / 128.0 * std::f32::consts::TAU) * start)
        .filter_map(|across| {
            let point = camera.world_to_viewport(camera_transform, frame.origin + across * frame.ring_radius()).ok()?;
            Some((across, point.distance(cursor)))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(start, |(across, _)| across)
}

/// Adds the cursor's turn around the centre since the last frame to a rotation drag.
fn advance_rotation(active: &mut ActiveDrag, cursor: Vec2, camera: &Camera, camera_transform: &GlobalTransform) {
    let frame = Frame::new(active.mode, active.space, &active.held[0].start_global, camera_transform);
    let direction = frame.axes[active.handle];
    let Some(angle) = screen_angle(&frame, cursor, camera, camera_transform) else { return };
    // On screen y grows downwards and the picture is mirrored
    // (`oxide_render::axes`): the turn depends on both and on which side
    // of the axis the camera sees.
    let facing = direction.dot(camera_transform.forward().as_vec3()).signum() * camera.clip_from_view().x_axis.x.signum();
    active.turned += unwrap_angle(angle - active.last_screen_angle) * facing;
    active.last_screen_angle = angle;
}

/// An angle step brought into -π..π: crossing ±180° on screen is a small step.
fn unwrap_angle(step: f32) -> f32 {
    (step + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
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
    let frame = Frame::new(active.mode, active.space, &primary.start_global, camera_transform);
    let local = (active.space == GizmoSpace::Local).then_some(frame.axes);
    let parent_affine = parent_global.map(|parent| parent.affine().inverse());
    let (_, parent_rotation, _) = parent_global
        .map(|parent| parent.to_scale_rotation_translation())
        .unwrap_or_default();
    let to_local = |world: Vec3| match parent_affine {
        Some(inverse) => inverse.transform_point3(world),
        None => world,
    };
    let ray = camera.viewport_to_world(camera_transform, cursor).ok();
    let plane_hit = |normal: Vec3| ray.and_then(|ray| ray_plane(frame.origin, normal, ray.origin, *ray.direction));

    match (active.mode, active.handle) {
        (GizmoMode::Scale, CENTRE) => {
            let ratio = uniform_ratio(active.start_param, uniform_param(cursor));
            transform.scale = (held.start.scale * ratio).map(|axis| snap_to(axis, snap.scale).max(0.001));
        }
        (GizmoMode::Translate, CENTRE) => {
            // Free in the plane of the view, each world axis on the grid.
            let Some(hit) = plane_hit(frame.view) else { return transform };
            let delta = grid_move(primary.start_global.translation(), hit - active.start_hit, [true; 3], snap.translate, None);
            transform.translation = to_local(held.start_global.translation() + delta);
        }
        (GizmoMode::Translate, plane) if plane >= PLANE => {
            let (a, b) = plane_axes(plane - PLANE);
            let Some(hit) = plane_hit(frame.axes[plane - PLANE]) else { return transform };
            let delta = plane_move(active.start_hit, hit, frame.axes[a], frame.axes[b], None);
            let mut axes = [false; 3];
            axes[a] = true;
            axes[b] = true;
            let delta = grid_move(primary.start_global.translation(), delta, axes, snap.translate, local);
            transform.translation = to_local(held.start_global.translation() + delta);
        }
        (GizmoMode::Scale, plane) if plane >= PLANE => {
            let (a, b) = plane_axes(plane - PLANE);
            let Some(hit) = plane_hit(frame.axes[plane - PLANE]) else { return transform };
            let Some(ratio) = plane_ratio(frame.origin, active.start_hit, hit, frame.axes[a], frame.axes[b]) else {
                return transform;
            };
            for axis in [a, b] {
                transform.scale[axis] = snap_to(held.start.scale[axis] * ratio, snap.scale).max(0.001);
            }
        }
        (GizmoMode::Translate, axis) => {
            let Some(param) = axis_param(&frame, axis, cursor, camera, camera_transform) else {
                return transform;
            };
            let mut axes = [false; 3];
            axes[axis] = true;
            let delta = grid_move(primary.start_global.translation(), frame.axes[axis] * (param - active.start_param), axes, snap.translate, local);
            transform.translation = to_local(held.start_global.translation() + delta);
        }
        (GizmoMode::Rotate, axis) => {
            let delta = active.rotation(snap);
            let turn = Quat::from_axis_angle(frame.axes[axis], delta);
            let pivot = primary.start_global.translation();
            let (_, start_rotation, start_position) = held.start_global.to_scale_rotation_translation();
            transform.translation = to_local(pivot + turn * (start_position - pivot));
            transform.rotation = (parent_rotation.inverse() * turn * start_rotation).normalize();
        }
        (GizmoMode::Scale, axis) => {
            let Some(param) = axis_param(&frame, axis, cursor, camera, camera_transform) else {
                return transform;
            };
            if active.start_param.abs() < 1e-4 {
                return transform;
            }
            let ratio = (param / active.start_param).max(0.01);
            transform.scale[axis] = snap_to(held.start.scale[axis] * ratio, snap.scale).max(0.001);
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

    /// A camera at the origin looking along -Z, 800 × 600.
    fn test_camera() -> (Camera, GlobalTransform) {
        use bevy::camera::CameraProjection as _;
        let mut camera = Camera::default();
        camera.computed.clip_from_view = PerspectiveProjection::default().get_clip_from_view();
        camera.computed.target_info = Some(bevy::camera::RenderTargetInfo { physical_size: UVec2::new(800, 600), scale_factor: 1.0 });
        (camera, GlobalTransform::IDENTITY)
    }

    /// A drag of `start` by `handle` in `mode`, grabbed with the cursor at `grab`.
    fn test_drag(mode: GizmoMode, handle: usize, start: Transform, grab: Vec2, camera: &(Camera, GlobalTransform)) -> (ActiveDrag, Held) {
        test_drag_in(GizmoSpace::World, mode, handle, start, grab, camera)
    }

    fn test_drag_in(space: GizmoSpace, mode: GizmoMode, handle: usize, start: Transform, grab: Vec2, camera: &(Camera, GlobalTransform)) -> (ActiveDrag, Held) {
        let held = Held { entity: Entity::PLACEHOLDER, start, start_global: GlobalTransform::from(start) };
        let frame = Frame::new(mode, space, &held.start_global, &camera.1);
        let start_param = if handle < CENTRE { axis_param(&frame, handle, grab, &camera.0, &camera.1).unwrap() } else { 0.0 };
        let start_hit = if handle >= PLANE {
            let ray = camera.0.viewport_to_world(&camera.1, grab).unwrap();
            ray_plane(frame.origin, frame.axes[handle - PLANE], ray.origin, *ray.direction).unwrap()
        } else {
            start.translation
        };
        let active = ActiveDrag {
            handle,
            mode,
            space,
            held: vec![Held { entity: Entity::PLACEHOLDER, start, start_global: GlobalTransform::from(start) }],
            start_param,
            start_hit,
            start_direction: Vec3::ZERO,
            last_screen_angle: 0.0,
            turned: 0.0,
            duplicate: None,
            camera_start: Vec3::ZERO,
        };
        (active, held)
    }

    fn on_grid(value: f32, step: f32) -> bool {
        ((value / step).round() * step - value).abs() < 1e-4
    }

    /// Of a selection of which a part is not loaded everything moves.
    #[test]
    fn what_is_not_loaded_is_dragged_too() {
        fn load(world: &mut World, away: &[Entity]) {
            for entity in away {
                let place = Transform::from_xyz(4000.0, 0.0, 0.0);
                world.entity_mut(*entity).remove::<Away>().insert((place, GlobalTransform::from(place)));
            }
        }
        let mut world = World::new();
        world.insert_resource(crate::Bring(load));
        let near = world.spawn((Transform::default(), GlobalTransform::default())).id();
        let far = world.spawn(Away).id();
        world.init_resource::<EditorState>();
        world.resource_mut::<EditorState>().selection = vec![far, near].into();
        world.insert_resource(GizmoDrag::moving(near, Transform::default(), 0));
        hold_the_rest(&mut world);
        let held: Vec<(Entity, f32)> = world.resource::<GizmoDrag>().active.as_ref().unwrap().held.iter().map(|held| (held.entity, held.start.translation.x)).collect();
        assert_eq!(held, [(near, 0.0), (far, 4000.0)]);
    }

    #[test]
    fn in_local_space_the_handles_follow_the_object() {
        let camera = test_camera();
        // Turned a quarter around the camera's axis: its X is up on screen.
        let start = Transform::from_xyz(0.0, 0.0, -5.0).with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2));
        let grab = Vec2::new(400.0, 250.0);
        let (active, held) = test_drag_in(GizmoSpace::Local, GizmoMode::Translate, 0, start, grab, &camera);
        let to = apply_drag(&active, &held, Vec2::new(430.0, 200.0), &camera.0, &camera.1, None, Snap { translate: Some(0.25), ..default() });
        let moved = to.translation - start.translation;
        assert!(moved.x.abs() < 1e-4 && moved.z.abs() < 1e-4 && moved.y > 0.2, "{moved}");
        assert!(on_grid(moved.y, 0.25), "{moved}");
        // The scale is always the object's, whatever the space.
        let of = |space| Frame::new(GizmoMode::Scale, space, &held.start_global, &camera.1).axes;
        assert_eq!(of(GizmoSpace::World), of(GizmoSpace::Local));
    }

    #[test]
    fn dragging_with_snap_lands_on_the_steps() {
        let camera = test_camera();
        let snap = Snap { translate: Some(0.5), rotate: Some(15.0), scale: Some(0.25) };
        // Off the grid, in front of the camera (5 m along -Z).
        let start = Transform::from_xyz(0.13, 0.37, -5.0);
        let grab = camera.0.world_to_viewport(&camera.1, start.translation).unwrap();

        // The X arrow, dragged 87 pixels to the right: X on the grid, Y and Z untouched.
        let (active, held) = test_drag(GizmoMode::Translate, 0, start, grab, &camera);
        let moved = apply_drag(&active, &held, grab + Vec2::new(87.0, 0.0), &camera.0, &camera.1, None, snap).translation;
        assert!(on_grid(moved.x, 0.5) && moved.x > 0.13, "x {moved}");
        assert_eq!((moved.y, moved.z), (0.37, -5.0));

        // The square across Z (X and Y), dragged diagonally: both on the grid.
        let (active, held) = test_drag(GizmoMode::Translate, PLANE + 2, start, grab, &camera);
        let moved = apply_drag(&active, &held, grab + Vec2::new(61.0, -43.0), &camera.0, &camera.1, None, snap).translation;
        assert!(on_grid(moved.x, 0.5) && on_grid(moved.y, 0.5), "plane {moved}");
        assert_eq!(moved.z, -5.0);

        // Without the snap the same drag is free.
        let free = apply_drag(&active, &held, grab + Vec2::new(61.0, -43.0), &camera.0, &camera.1, None, Snap::default()).translation;
        assert!(!on_grid(free.x, 0.5), "free {free}");

        // Rotation: 20 degrees turned become 15.
        let (mut active, held) = test_drag(GizmoMode::Rotate, 2, start, grab, &camera);
        active.turned = 20f32.to_radians();
        let turned = apply_drag(&active, &held, grab, &camera.0, &camera.1, None, snap).rotation;
        assert!((turned.to_euler(EulerRot::XYZ).2.to_degrees() - 15.0).abs() < 1e-3, "{turned}");

        // Scale along X: the scale lands on a quarter.
        let (active, held) = test_drag(GizmoMode::Scale, 0, start, grab + Vec2::new(40.0, 0.0), &camera);
        let scale = apply_drag(&active, &held, grab + Vec2::new(55.0, 0.0), &camera.0, &camera.1, None, snap).scale;
        assert!(on_grid(scale.x, 0.25) && scale.x > 1.0, "scale {scale}");
        assert_eq!((scale.y, scale.z), (1.0, 1.0));
    }

    #[test]
    fn grid_snap_puts_the_entity_on_the_grid() {
        // Off the grid at the start, it lands on it along the dragged axis only.
        // 0.13 + 0.6 = 0.73 lands on 0.5: a move of 0.37; Y is not snapped.
        let moved = grid_move(Vec3::new(0.13, 0.37, 1.0), Vec3::new(0.6, 0.2, 0.0), [true, false, false], Some(0.5), None);
        assert!(moved.distance(Vec3::new(0.37, 0.2, 0.0)) < 1e-5, "{moved}");
        // Every axis of a free move.
        let moved = grid_move(Vec3::new(0.13, -0.37, 1.0), Vec3::new(0.6, 0.2, 0.3), [true; 3], Some(0.25), None);
        assert!((Vec3::new(0.13, -0.37, 1.0) + moved).distance(Vec3::new(0.75, -0.25, 1.25)) < 1e-5, "{moved}");
        // Without a step the move is free.
        assert_eq!(grid_move(Vec3::ZERO, Vec3::new(0.33, 0.0, 0.0), [true; 3], None, None), Vec3::new(0.33, 0.0, 0.0));
    }

    #[test]
    fn snapping() {
        assert_eq!(snap_to(1.26, Some(0.25)), 1.25);
        assert_eq!(snap_to(-0.13, Some(0.25)), -0.25);
        assert_eq!(snap_to(1.26, None), 1.26);
        assert_eq!(snap_to(1.26, Some(0.0)), 1.26);
    }

    #[test]
    fn a_ray_meets_the_plane() {
        // A camera above the ground (Z up) looking down hits the XY plane under it.
        let hit = ray_plane(Vec3::ZERO, oxide_axes::UP, Vec3::new(2.0, 3.0, 10.0), Vec3::NEG_Z).unwrap();
        assert!(hit.distance(Vec3::new(2.0, 3.0, 0.0)) < 1e-5);
        // Behind the ray, or along the plane: no point.
        assert_eq!(ray_plane(Vec3::ZERO, oxide_axes::UP, Vec3::new(0.0, 0.0, 10.0), Vec3::Z), None);
        assert_eq!(ray_plane(Vec3::ZERO, oxide_axes::UP, Vec3::new(0.0, 0.0, 10.0), Vec3::X), None);
    }

    #[test]
    fn the_squares_lie_across_the_other_two_axes() {
        // The blue square (across Z, the up axis) moves on the ground: X and Y.
        assert_eq!(plane_axes(2), (0, 1));
        assert_eq!(plane_axes(0), (1, 2));
        assert_eq!(plane_axes(1), (2, 0));
        assert_eq!(color(PLANE + 2, false), AXIS_COLORS[2]);
        for normal in 0..3 {
            let (a, b) = plane_axes(normal);
            let axes = [oxide_axes::FORWARD, oxide_axes::RIGHT, oxide_axes::UP];
            assert_eq!(axes[a].cross(axes[b]), axes[normal]);
        }
    }

    #[test]
    fn a_square_moves_along_its_two_axes_only() {
        let (forward, right, up) = (oxide_axes::FORWARD, oxide_axes::RIGHT, oxide_axes::UP);
        // Dragged on the ground (XY) from (1, 1) to (3.1, -0.4): no height change.
        let start = Vec3::new(1.0, 1.0, 0.0);
        let moved = plane_move(start, Vec3::new(3.1, -0.4, 0.7), forward, right, None);
        assert!(moved.distance(Vec3::new(2.1, -1.4, 0.0)) < 1e-5);
        assert_eq!(moved.dot(up), 0.0);
        // With snapping, each axis rounds on its own.
        let snapped = plane_move(start, Vec3::new(3.1, -0.4, 0.0), forward, right, Some(0.5));
        assert!(snapped.distance(Vec3::new(2.0, -1.5, 0.0)) < 1e-5);
        // The red square (across X) moves in Y and Z.
        let side = plane_move(Vec3::ZERO, Vec3::new(5.0, 1.0, 2.0), right, up, None);
        assert!(side.distance(Vec3::new(0.0, 1.0, 2.0)) < 1e-5);
    }

    #[test]
    fn a_square_drag_from_the_camera_stays_on_its_plane() {
        // Camera up and behind, looking at the gizmo at (0, 0, 1): the ray under
        // the cursor meets the XY plane through the gizmo, never off it.
        let origin = Vec3::new(0.0, 0.0, 1.0);
        let camera = Vec3::new(-6.0, -3.0, 5.0);
        let start = ray_plane(origin, oxide_axes::UP, camera, (Vec3::new(0.5, 0.5, 1.0) - camera).normalize()).unwrap();
        let hit = ray_plane(origin, oxide_axes::UP, camera, (Vec3::new(2.0, -1.0, 1.0) - camera).normalize()).unwrap();
        assert!((start.z - 1.0).abs() < 1e-4 && (hit.z - 1.0).abs() < 1e-4);
        let moved = plane_move(start, hit, oxide_axes::FORWARD, oxide_axes::RIGHT, None);
        assert!(moved.distance(Vec3::new(1.5, -1.5, 0.0)) < 1e-3);
    }

    #[test]
    fn a_square_scales_both_axes_by_the_diagonal() {
        let (a, b) = (Vec3::X, Vec3::Y);
        let ratio = plane_ratio(Vec3::ZERO, Vec3::new(0.3, 0.3, 0.0), Vec3::new(0.6, 0.6, 0.0), a, b).unwrap();
        assert!((ratio - 2.0).abs() < 1e-5);
        // Across the centre it does not flip.
        assert!(plane_ratio(Vec3::ZERO, Vec3::new(0.3, 0.3, 0.0), Vec3::new(-1.0, -1.0, 0.0), a, b).unwrap() > 0.0);
        assert_eq!(plane_ratio(Vec3::ZERO, Vec3::ZERO, Vec3::ONE, a, b), None);
    }

    #[test]
    fn points_inside_a_quad() {
        let square = [Vec2::ZERO, Vec2::new(10.0, 0.0), Vec2::new(10.0, 10.0), Vec2::new(0.0, 10.0)];
        assert!(inside_quad(Vec2::new(5.0, 5.0), &square));
        assert!(!inside_quad(Vec2::new(15.0, 5.0), &square));
        let mut reversed = square;
        reversed.reverse();
        assert!(inside_quad(Vec2::new(5.0, 5.0), &reversed));
    }

    #[test]
    fn handles_fade_towards_the_camera() {
        assert_eq!(fade(0.99, 0.985, 0.94), 0.0);
        assert_eq!(fade(0.5, 0.985, 0.94), 1.0);
        assert_eq!(fade(0.05, 0.1, 0.25), 0.0);
        assert_eq!(fade(0.9, 0.1, 0.25), 1.0);
    }

    #[test]
    fn a_rotation_goes_on_past_half_a_turn() {
        // From 170° to -170° on screen is 20° more, not 340° back.
        let step = unwrap_angle((-170f32).to_radians() - 170f32.to_radians());
        assert!((step.to_degrees() - 20.0).abs() < 1e-3);
        assert!((unwrap_angle(0.3) - 0.3).abs() < 1e-6);
    }

    #[test]
    fn systems_have_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(draw).initialize(&mut world);
        IntoSystem::into_system(interact).initialize(&mut world);
        IntoSystem::into_system(crate::editor::camera::navigate).initialize(&mut world);
        IntoSystem::into_system(draw_grid).initialize(&mut world);
        IntoSystem::into_system(configure).initialize(&mut world);
    }
}
