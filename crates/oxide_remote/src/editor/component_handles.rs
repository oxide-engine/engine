//! Component handles: places of a component the user grabs in the viewport
//! (the points of a spline, the radius of a zone), when the owner changes the
//! component itself. A plain radius field changed through reflection, such as
//! a sound's, is a [`super::handles::RadiusHandles`] instead.
//!
//! Who owns a component offers its handles every frame
//! ([`HandleSystems::Offer`], [`Handles::offer`]); this module finds the one
//! under the cursor, follows the drag and draws them; the owner reads what
//! happened ([`HandleSystems::Apply`]) and changes its component. A finished
//! change goes to the editor as a [`oxide_protocol::ComponentEdit`]
//! ([`EditorState::component_edits`]), so it can be undone.
//!
//! A click on a handle that can be selected selects it: the owner may then
//! put the transform gizmo on it ([`EditorState::gizmo_target`]). Delete
//! removes the selected handle instead of the entity, Esc lets go of it.

pub use super::gizmo::facing_camera;
use super::gizmo::{EditorGizmos, GizmoFill, GizmoHalo};
use super::{EditorCamera, EditorState};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

/// The order of a frame: handles are offered, the cursor is read, the owners
/// apply. The gizmo and the selection by click come after.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandleSystems {
    Offer,
    Interact,
    Apply,
}

/// A handle: the entity that owns it and a number the owner gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HandleId {
    pub entity: Entity,
    pub index: u32,
}

/// How a handle moves under the cursor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Motion {
    /// Over the ground, at its own height; with Shift, up and down.
    Free,
    /// Along a line through `origin`.
    Line { origin: Vec3, direction: Vec3 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Handle {
    pub id: HandleId,
    /// In the world.
    pub position: Vec3,
    pub motion: Motion,
    pub color: Color,
    /// A click selects it (a point); otherwise it is only dragged (a radius).
    pub selectable: bool,
    /// Text drawn next to it: the value it holds.
    pub label: Option<String>,
}

/// A handle being dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandleDrag {
    pub id: HandleId,
    /// Where the handle was at the grab, in the world.
    pub start: Vec3,
    /// Where the cursor takes it now.
    pub position: Vec3,
    /// Alt was down at the grab: the owner drags a copy.
    pub copy: bool,
    /// The first frame of the drag.
    pub started: bool,
}

/// How a drag ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Finished {
    pub drag: HandleDrag,
    /// Esc: the owner puts back what it had at the grab.
    pub cancelled: bool,
}

/// A left press on a handle that has not moved yet.
#[derive(Clone, Copy)]
struct Press {
    id: HandleId,
    at: Vec2,
    start: Vec3,
    motion: Motion,
    copy: bool,
    /// Free motion: up and down (Shift at the grab).
    vertical: bool,
}

#[derive(Resource, Default)]
pub struct Handles {
    offered: Vec<Handle>,
    hovered: Option<HandleId>,
    selected: Option<HandleId>,
    press: Option<Press>,
    drag: Option<HandleDrag>,
    finished: Option<Finished>,
    deleted: Option<HandleId>,
    /// Delete or Esc went to a handle in this frame.
    key_taken: bool,
}

/// Pixels around a handle where the cursor still takes it.
const TOLERANCE: f32 = 10.0;
/// Pixels the mouse moves before a press becomes a drag.
const SLOP: f32 = 4.0;
/// Half the side of a handle, in pixels.
const HALF_SIZE: f32 = 5.0;
const SELECTED_COLOR: Color = Color::srgb(1.0, 0.85, 0.05);

impl Handles {
    /// Offers a handle for this frame.
    pub fn offer(&mut self, handle: Handle) {
        self.offered.push(handle);
    }

    /// The handles offered in this frame.
    pub fn offered(&self) -> &[Handle] {
        &self.offered
    }

    pub fn hovered(&self) -> Option<HandleId> {
        self.hovered
    }

    pub fn selected(&self) -> Option<HandleId> {
        self.selected
    }

    /// The selected handle of `entity`.
    pub fn selected_of(&self, entity: Entity) -> Option<u32> {
        self.selected.filter(|id| id.entity == entity).map(|id| id.index)
    }

    pub fn select(&mut self, id: Option<HandleId>) {
        self.selected = id;
    }

    /// The drag in progress.
    pub fn drag(&self) -> Option<HandleDrag> {
        self.drag
    }

    /// The drag that ended in this frame.
    pub fn finished(&self) -> Option<Finished> {
        self.finished
    }

    /// Delete was pressed on the selected handle in this frame.
    pub fn deleted(&self) -> Option<HandleId> {
        self.deleted
    }

    /// The left button is on a handle: not the gizmo's, not the camera's.
    pub fn busy(&self) -> bool {
        self.hovered.is_some() || self.press.is_some() || self.drag.is_some()
    }

    /// Delete or Esc was used by a handle in this frame: the editor must not
    /// see it (it would delete or deselect the whole entity).
    pub fn took_key(&self) -> bool {
        self.key_taken
    }

    /// A drag of handle `id` to `position`, in its first frame (tests of the owners).
    pub fn dragging(id: HandleId, start: Vec3, position: Vec3, copy: bool) -> Self {
        Self { drag: Some(HandleDrag { id, start, position, copy, started: true }), ..default() }
    }

    /// The drag in progress ends in this frame (tests of the owners).
    pub fn finish(&mut self, cancelled: bool) {
        self.finished = self.drag.take().map(|drag| Finished { drag, cancelled });
    }
}

pub fn plugin(app: &mut App) {
    app.init_resource::<Handles>()
        .configure_sets(
            Update,
            (HandleSystems::Offer, HandleSystems::Interact, HandleSystems::Apply)
                .chain()
                .after(super::camera::navigate)
                .before(super::gizmo::interact),
        )
        .add_systems(Update, (clear.before(HandleSystems::Offer), interact.in_set(HandleSystems::Interact)))
        .add_systems(PostUpdate, draw.after(TransformSystems::Propagate));
}

fn clear(mut handles: ResMut<Handles>) {
    handles.offered.clear();
}

/// The point of the line through `origin` along `direction` nearest to a ray.
fn on_line(origin: Vec3, direction: Vec3, ray: Ray3d) -> Option<Vec3> {
    let (d1, d2) = (direction.try_normalize()?, *ray.direction);
    let between = origin - ray.origin;
    let (b, d, e) = (d1.dot(d2), d1.dot(between), d2.dot(between));
    let denominator = 1.0 - b * b;
    // The ray runs along the line: no place on it is nearer than another.
    (denominator.abs() > 1e-5).then(|| origin + d1 * ((b * e - d) / denominator))
}

/// Where the cursor's ray takes a handle grabbed at `start`.
fn moved(press: &Press, grab: Ray3d, now: Ray3d, snap: Option<f32>) -> Option<Vec3> {
    let snapped = |value: f32| super::gizmo::snap_to(value, snap);
    match press.motion {
        Motion::Line { origin, direction } => {
            let direction = direction.try_normalize()?;
            let (from, to) = (on_line(origin, direction, grab)?, on_line(origin, direction, now)?);
            let along = (press.start - origin).dot(direction) + (to - from).dot(direction);
            Some(origin + direction * snapped(along))
        }
        Motion::Free if press.vertical => {
            let (from, to) = (on_line(press.start, Vec3::Z, grab)?, on_line(press.start, Vec3::Z, now)?);
            Some(press.start.with_z(snapped(press.start.z + to.z - from.z)))
        }
        Motion::Free => {
            let hit = |ray: Ray3d| {
                let distance = (press.start.z - ray.origin.z) / ray.direction.z;
                (ray.direction.z.abs() > 1e-4 && distance > 0.0).then(|| ray.origin + *ray.direction * distance)
            };
            let delta = hit(now)? - hit(grab)?;
            Some(Vec3::new(snapped(press.start.x + delta.x), snapped(press.start.y + delta.y), press.start.z))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn interact(
    input: Res<super::play_view::EditorInput>,
    navigation: Res<super::camera::Navigation>,
    gizmo: Res<super::gizmo::GizmoDrag>,
    window: Query<(&Window, &bevy::window::RawHandleWrapper), With<PrimaryWindow>>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    state: Res<EditorState>,
    mut handles: ResMut<Handles>,
) {
    let handles = &mut *handles;
    handles.finished = None;
    handles.deleted = None;
    handles.key_taken = false;
    // A handle lives as long as its entity is the one selected.
    if handles.selected.is_some_and(|id| state.primary() != Some(id.entity)) {
        handles.selected = None;
    }
    if state.viewing_game() || state.brush.is_active() || !state.show.gizmos {
        *handles = Handles { offered: std::mem::take(&mut handles.offered), ..default() };
        return;
    }
    let (buttons, keys) = (&input.buttons, &input.keys);
    let (Ok((window, handle)), Ok((camera, camera_transform))) = (window.single(), camera.single()) else {
        return;
    };
    let in_front = crate::host_window::hwnd_of(handle).is_some_and(crate::host_window::in_foreground);
    let cursor = window.cursor_position();
    let ray = |at: Vec2| camera.viewport_to_world(camera_transform, at).ok();

    // A drag in progress.
    if let Some(drag) = &mut handles.drag {
        drag.started = false;
        let press = handles.press.expect("a drag has its press");
        if keys.just_pressed(KeyCode::Escape) || !buttons.pressed(MouseButton::Left) {
            let cancelled = keys.just_pressed(KeyCode::Escape);
            handles.key_taken = cancelled;
            handles.finished = handles.drag.take().map(|drag| Finished { drag, cancelled });
            handles.press = None;
            return;
        }
        if let Some(position) = cursor.and_then(|cursor| moved(&press, ray(press.at)?, ray(cursor)?, state.snap.translate)) {
            drag.position = position;
        }
        return;
    }
    // A press that may become a drag.
    if let Some(press) = handles.press {
        if !buttons.pressed(MouseButton::Left) {
            // Released where it went down: a click.
            handles.press = None;
            if handles.offered.iter().any(|handle| handle.id == press.id && handle.selectable) {
                handles.selected = Some(press.id);
            }
        } else if cursor.is_some_and(|cursor| cursor.distance(press.at) >= SLOP) {
            handles.drag = Some(HandleDrag { id: press.id, start: press.start, position: press.start, copy: press.copy, started: true });
        }
        return;
    }

    // No press: the keys of the selected handle, then what is under the cursor.
    if handles.selected.is_some() && !buttons.pressed(MouseButton::Right) {
        if keys.just_pressed(KeyCode::Delete) {
            handles.deleted = handles.selected.take();
            handles.key_taken = true;
        } else if keys.just_pressed(KeyCode::Escape) {
            handles.selected = None;
            handles.key_taken = true;
        }
    }
    handles.hovered = None;
    let Some(cursor) = cursor else { return };
    if gizmo.is_active() || buttons.pressed(MouseButton::Right) || navigation.gesture.is_some() || (navigation.left_is_camera && buttons.pressed(MouseButton::Left)) {
        return;
    }
    let forward = camera_transform.forward().as_vec3();
    let eye = camera_transform.translation();
    // The gizmo sits on the selected handle: there the left button is the gizmo's.
    let under_gizmo = |id: HandleId| state.gizmo_target.is_some() && handles.selected == Some(id);
    let nearest = handles
        .offered
        .iter()
        .filter(|handle| !under_gizmo(handle.id) && (handle.position - eye).dot(forward) > 0.0)
        .filter_map(|handle| Some((handle, camera.world_to_viewport(camera_transform, handle.position).ok()?.distance(cursor))))
        .filter(|(_, distance)| *distance <= TOLERANCE)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(handle, _)| handle);
    handles.hovered = nearest.map(|handle| handle.id);
    if let Some(handle) = nearest
        && buttons.just_pressed(MouseButton::Left)
    {
        handles.press = Some(Press {
            id: handle.id,
            at: cursor,
            start: handle.position,
            motion: handle.motion,
            copy: super::camera::alt_down(keys, in_front),
            vertical: super::camera::shift_down(keys, in_front),
        });
    }
}

/// The handles, each a square that faces the camera and keeps its size on
/// screen: yellow when selected, larger under the cursor.
pub fn draw(
    state: Res<EditorState>,
    handles: Res<Handles>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    mut strokes: Gizmos<EditorGizmos>,
    mut halo: Gizmos<GizmoHalo>,
    mut fill: Gizmos<GizmoFill>,
    mut labels: ResMut<super::labels::ViewportLabels>,
) {
    if state.viewing_game() || state.brush.is_active() || !state.show.gizmos {
        return;
    }
    let Ok((camera, camera_transform)) = camera.single() else { return };
    let rotation = super::gizmo::facing_camera(camera_transform);
    let (right, up) = (rotation * Vec3::X, rotation * Vec3::Y);
    let eye = camera_transform.translation();
    let forward = camera_transform.forward().as_vec3();
    for handle in &handles.offered {
        if (handle.position - eye).dot(forward) <= 0.0 {
            continue;
        }
        let pixel = pixel_at(camera, camera_transform, handle.position);
        let active = handles.drag.is_some_and(|drag| drag.id == handle.id) || handles.selected == Some(handle.id);
        let hovered = handles.hovered == Some(handle.id);
        let color = if active { SELECTED_COLOR } else { handle.color.with_alpha(1.0) };
        let half = pixel * if hovered || active { HALF_SIZE + 2.0 } else { HALF_SIZE };
        // Filled with lines, as the gizmo's own handles.
        let rows = 8;
        for row in 0..=rows {
            let offset = up * half * (row as f32 / rows as f32 * 2.0 - 1.0);
            fill.line(handle.position - right * half + offset, handle.position + right * half + offset, color);
        }
        let outline = Color::srgba(0.0, 0.0, 0.0, 0.85);
        strokes.rect(Isometry3d::new(handle.position, rotation), Vec2::splat(half * 2.0), if hovered { Color::WHITE } else { outline });
        halo.rect(Isometry3d::new(handle.position, rotation), Vec2::splat(half * 2.0), color.with_alpha(0.3));
        if let Some(label) = &handle.label {
            // The value it holds, as interface text next to it: it reads at any distance.
            labels.add_with(super::labels::Label {
                position: handle.position,
                text: label.clone(),
                color: handle.color,
                offset: Vec2::new(HALF_SIZE + 8.0, 0.0),
                priority: if active || hovered { 10 } else { 5 },
            });
        }
    }
}

/// World units per logical pixel at `position`, for what keeps its size on screen.
pub fn pixel_at(camera: &Camera, camera_transform: &GlobalTransform, position: Vec3) -> f32 {
    let up = camera_transform.up().as_vec3();
    camera
        .world_to_viewport(camera_transform, position)
        .ok()
        .zip(camera.world_to_viewport(camera_transform, position + up).ok())
        .map(|(a, b)| a.distance(b))
        .filter(|pixels| *pixels > 1e-3)
        .map_or(0.01, |pixels| 1.0 / pixels)
}

/// A component as the reflection writes it (what `world.insert_components` reads).
pub fn component_json<T: Reflect>(registry: &AppTypeRegistry, value: &T) -> Option<serde_json::Value> {
    let registry = registry.read();
    serde_json::to_value(bevy::reflect::serde::TypedReflectSerializer::new(value.as_partial_reflect(), &registry)).ok()
}

/// The change of a component from `before` to `after`, for the editor's
/// command log; nothing when they are the same.
pub fn component_edit<T: Component + Reflect + TypePath + PartialEq>(
    registry: &AppTypeRegistry,
    entity: Entity,
    label: &str,
    before: &T,
    after: &T,
) -> Option<oxide_protocol::ComponentEdit> {
    if before == after {
        return None;
    }
    Some(oxide_protocol::ComponentEdit {
        entity: entity.to_bits(),
        component: T::type_path().to_owned(),
        label: label.to_owned(),
        before: component_json(registry, before)?,
        after: component_json(registry, after)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ray(origin: Vec3, towards: Vec3) -> Ray3d {
        Ray3d::new(origin, Dir3::new(towards - origin).unwrap())
    }

    fn press(start: Vec3, motion: Motion, vertical: bool) -> Press {
        Press { id: HandleId { entity: Entity::PLACEHOLDER, index: 0 }, at: Vec2::ZERO, start, motion, copy: false, vertical }
    }

    #[test]
    fn systems_initialize() {
        IntoSystem::into_system(clear).initialize(&mut World::new());
        IntoSystem::into_system(interact).initialize(&mut World::new());
        IntoSystem::into_system(draw).initialize(&mut World::new());
    }

    #[test]
    fn a_free_handle_slides_over_the_ground_at_its_height() {
        let eye = Vec3::new(0.0, 0.0, 10.0);
        let start = Vec3::new(2.0, 3.0, 1.0);
        let press = press(start, Motion::Free, false);
        let to = moved(&press, ray(eye, start), ray(eye, Vec3::new(5.0, -1.0, 1.0)), None).unwrap();
        assert!(to.distance(Vec3::new(5.0, -1.0, 1.0)) < 1e-4, "{to}");
        // With the grid on, it lands on the grid.
        let to = moved(&press, ray(eye, start), ray(eye, Vec3::new(5.2, -1.4, 1.0)), Some(1.0)).unwrap();
        assert_eq!(to, Vec3::new(5.0, -1.0, 1.0));
    }

    #[test]
    fn with_shift_a_free_handle_goes_up_and_down() {
        let eye = Vec3::new(-10.0, 0.0, 2.0);
        let start = Vec3::new(0.0, 0.0, 1.0);
        let press = press(start, Motion::Free, true);
        let to = moved(&press, ray(eye, start), ray(eye, Vec3::new(0.0, 0.0, 4.0)), None).unwrap();
        assert!(to.distance(Vec3::new(0.0, 0.0, 4.0)) < 1e-3, "{to}");
    }

    #[test]
    fn a_handle_on_a_line_stays_on_it() {
        let eye = Vec3::new(0.0, -10.0, 5.0);
        let press = press(Vec3::new(3.0, 0.0, 0.0), Motion::Line { origin: Vec3::ZERO, direction: Vec3::X }, false);
        let to = moved(&press, ray(eye, Vec3::new(3.0, 0.0, 0.0)), ray(eye, Vec3::new(7.0, 0.0, 0.0)), None).unwrap();
        assert!(to.distance(Vec3::new(7.0, 0.0, 0.0)) < 1e-3, "{to}");
        // The cursor off the line: the nearest place on it.
        let to = moved(&press, ray(eye, Vec3::new(3.0, 0.0, 0.0)), ray(eye, Vec3::new(6.0, 0.0, 2.0)), None).unwrap();
        assert!(to.y.abs() < 1e-4 && to.z.abs() < 1e-4, "{to}");
    }

    #[test]
    fn a_handle_is_selected_for_its_entity() {
        let mut handles = Handles::default();
        assert!(!handles.busy());
        handles.select(Some(HandleId { entity: Entity::PLACEHOLDER, index: 2 }));
        assert_eq!(handles.selected_of(Entity::PLACEHOLDER), Some(2));
        assert_eq!(handles.selected_of(World::new().spawn_empty().id()), None);
    }
}
