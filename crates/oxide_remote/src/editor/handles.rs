//! Radii that can be dragged in the viewport, as Unreal's sphere handles:
//! the attenuation of a sound, and any other radius a crate offers.
//!
//! A crate that draws a sphere for a field of one of its components offers
//! it every frame with [`RadiusHandles::offer`] (in `Update`, before
//! [`EditorHandles`]). The handle is the outline of the sphere as the camera
//! sees it: under the cursor it lights up, and dragging it changes the field
//! through reflection, so this crate does not need to know the component.
//! At the release the change goes to [`EditorState::pending_field_edits`],
//! from where the editor records it for undo; Escape puts the value back.
//!
//! The crate that offers the handles also draws them, asking
//! [`RadiusHandles::highlighted`] which one is under the cursor or dragged.

use super::{EditorCamera, EditorState};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use oxide_protocol::FieldEdit;

/// The editor's handles read the cursor here: offer them before.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct EditorHandles;

/// How far from the cursor (logical pixels) the outline of a sphere is grabbed.
const TOLERANCE: f32 = 7.0;
/// Points of the outline used to find it on screen.
const OUTLINE_POINTS: usize = 64;

/// A radius in a field of a component, around a point.
#[derive(Clone, Debug, PartialEq)]
pub struct RadiusHandle {
    pub entity: Entity,
    /// Full name of the component type (`oxide_audio::emitter::AudioEmitter`).
    pub component: &'static str,
    /// Reflection path of the `f32` field (`.min_distance`).
    pub field: &'static str,
    /// What the field is, in English, for the undo history: `Inner Radius`.
    pub label: &'static str,
    pub centre: Vec3,
    pub radius: f32,
    /// The range of the value while dragging (another radius may bound it).
    pub min: f32,
    pub max: f32,
}

/// The handles offered in this frame and the one under the cursor or dragged.
#[derive(Resource, Default)]
pub struct RadiusHandles {
    offered: Vec<RadiusHandle>,
    hovered: Option<(Entity, &'static str)>,
    active: Option<RadiusDrag>,
}

struct RadiusDrag {
    handle: RadiusHandle,
    /// The value at the grab, to undo and to cancel.
    start: f32,
    /// The distance of the cursor from the outline at the grab: the outline
    /// does not jump under the cursor.
    offset: f32,
    value: f32,
}

impl RadiusHandles {
    /// A radius that can be dragged in this frame.
    pub fn offer(&mut self, handle: RadiusHandle) {
        self.offered.push(handle);
    }

    /// The handle of `field` on `entity` is under the cursor or being dragged.
    pub fn highlighted(&self, entity: Entity, field: &str) -> bool {
        let same = |(e, f): (Entity, &str)| e == entity && f == field;
        self.active.as_ref().map(|active| (active.handle.entity, active.handle.field)).or(self.hovered).is_some_and(same)
    }

    /// The value of `field` on `entity` while it is dragged.
    pub fn dragging(&self, entity: Entity, field: &str) -> Option<f32> {
        self.active.as_ref().filter(|active| active.handle.entity == entity && active.handle.field == field).map(|active| active.value)
    }

    /// A handle is under the cursor or being dragged: the left button is not
    /// the camera's, nor a click that selects.
    pub fn is_busy(&self) -> bool {
        self.hovered.is_some() || self.active.is_some()
    }

    pub fn is_dragging(&self) -> bool {
        self.active.is_some()
    }
}

/// The outline of a sphere seen from `eye`: centre, radius and the normal
/// of its plane (towards the viewer). None with the eye inside the sphere.
pub fn sphere_outline(centre: Vec3, radius: f32, eye: Vec3) -> Option<(Vec3, f32, Vec3)> {
    let to_centre = centre - eye;
    let distance = to_centre.length();
    if distance <= radius * 1.0001 || radius <= 0.0 {
        return None;
    }
    let normal = -to_centre / distance;
    let ratio = radius / distance;
    let outline_centre = centre + normal * (radius * ratio);
    Some((outline_centre, radius * (1.0 - ratio * ratio).sqrt(), normal))
}

/// The points of a circle in the plane across `normal`.
pub fn circle_points(centre: Vec3, radius: f32, normal: Vec3, count: usize) -> impl Iterator<Item = Vec3> {
    let side = normal.any_orthonormal_vector();
    let other = normal.cross(side);
    (0..count).map(move |step| {
        let angle = step as f32 / count as f32 * std::f32::consts::TAU;
        centre + (side * angle.cos() + other * angle.sin()) * radius
    })
}

/// Distance on screen (logical pixels) from `cursor` to the outline of a sphere.
fn outline_distance(handle: &RadiusHandle, cursor: Vec2, camera: &Camera, camera_transform: &GlobalTransform) -> Option<f32> {
    let (centre, radius, normal) = sphere_outline(handle.centre, handle.radius, camera_transform.translation())?;
    let points: Vec<Vec2> = circle_points(centre, radius, normal, OUTLINE_POINTS)
        .map(|point| camera.world_to_viewport(camera_transform, point).ok())
        .collect::<Option<_>>()?;
    (0..points.len())
        .map(|index| segment_distance(cursor, points[index], points[(index + 1) % points.len()]))
        .min_by(f32::total_cmp)
}

fn segment_distance(point: Vec2, a: Vec2, b: Vec2) -> f32 {
    let along = b - a;
    let t = if along.length_squared() > 0.0 { ((point - a).dot(along) / along.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
    point.distance(a + along * t)
}

/// The distance from the centre of the point under the cursor, on the plane
/// through the centre that faces the camera.
fn cursor_radius(centre: Vec3, cursor: Vec2, camera: &Camera, camera_transform: &GlobalTransform) -> Option<f32> {
    let ray = camera.viewport_to_world(camera_transform, cursor).ok()?;
    let normal = camera_transform.forward().as_vec3();
    let facing = normal.dot(*ray.direction);
    if facing.abs() < 1e-4 {
        return None;
    }
    let distance = normal.dot(centre - ray.origin) / facing;
    (distance > 0.0).then(|| (ray.origin + *ray.direction * distance).distance(centre))
}

/// Hover, grab, drag and release of the radius handles.
#[allow(clippy::too_many_arguments)]
pub fn interact(
    input: Res<super::play_view::EditorInput>,
    navigation: Res<super::camera::Navigation>,
    gizmo: Res<super::gizmo::GizmoDrag>,
    window: Query<&Window, With<PrimaryWindow>>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    mut state: ResMut<EditorState>,
    mut handles: ResMut<RadiusHandles>,
    mut commands: Commands,
) {
    let offered = std::mem::take(&mut handles.offered);
    if state.viewing_game() || state.brush.is_active() || !state.show.gizmos || state.show.game_view {
        if let Some(active) = handles.active.take() {
            commands.queue(move |world: &mut World| write_field(world, &active.handle, active.start));
        }
        handles.hovered = None;
        return;
    }
    let (Ok(window), Ok((camera, camera_transform))) = (window.single(), camera.single()) else { return };
    let cursor = window.cursor_position();
    let (buttons, keys) = (&input.buttons, &input.keys);

    if let Some(active) = &mut handles.active {
        // Escape: the value goes back to where it was.
        if keys.just_pressed(KeyCode::Escape) {
            let active = handles.active.take().expect("checked above");
            commands.queue(move |world: &mut World| write_field(world, &active.handle, active.start));
            return;
        }
        if !buttons.pressed(MouseButton::Left) {
            let active = handles.active.take().expect("checked above");
            if active.value != active.start {
                state.pending_field_edits.push(FieldEdit {
                    entity: active.handle.entity.to_bits(),
                    component: active.handle.component.to_owned(),
                    path: active.handle.field.to_owned(),
                    label: active.handle.label.to_owned(),
                    before: serde_json::json!(active.start),
                    after: serde_json::json!(active.value),
                });
            }
            return;
        }
        // The bounds can move (the other radius), the centre too.
        if let Some(current) = offered.iter().find(|handle| handle.entity == active.handle.entity && handle.field == active.handle.field) {
            active.handle.min = current.min;
            active.handle.max = current.max;
            active.handle.centre = current.centre;
        }
        let Some(cursor) = cursor else { return };
        let Some(distance) = cursor_radius(active.handle.centre, cursor, camera, camera_transform) else { return };
        let snapped = super::gizmo::snap_to(distance - active.offset, state.snap.translate);
        let value = snapped.clamp(active.handle.min, active.handle.max.max(active.handle.min));
        if value != active.value {
            active.value = value;
            let (handle, value) = (active.handle.clone(), value);
            commands.queue(move |world: &mut World| write_field(world, &handle, value));
        }
        return;
    }

    handles.hovered = None;
    let Some(cursor) = cursor else { return };
    // The camera is moving, or the button already belongs to someone else.
    let busy = buttons.pressed(MouseButton::Right)
        || buttons.pressed(MouseButton::Middle)
        || navigation.gesture.is_some()
        || (buttons.pressed(MouseButton::Left) && !buttons.just_pressed(MouseButton::Left))
        || gizmo.hovered().is_some()
        || gizmo.is_active();
    if busy {
        return;
    }
    // The nearest outline on screen within reach.
    let nearest = offered
        .iter()
        .filter_map(|handle| outline_distance(handle, cursor, camera, camera_transform).map(|distance| (handle, distance)))
        .filter(|(_, distance)| *distance <= TOLERANCE)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(handle, _)| handle.clone());
    let Some(handle) = nearest else { return };
    handles.hovered = Some((handle.entity, handle.field));
    if buttons.just_pressed(MouseButton::Left)
        && let Some(distance) = cursor_radius(handle.centre, cursor, camera, camera_transform)
    {
        handles.active = Some(RadiusDrag { start: handle.radius, offset: distance - handle.radius, value: handle.radius, handle });
    }
}

/// Writes an `f32` field of a component through reflection.
fn write_field(world: &mut World, handle: &RadiusHandle, value: f32) {
    if let Err(err) = try_write_field(world, handle.entity, handle.component, handle.field, value) {
        warn!("{} not changed: {err}", handle.label);
    }
}

pub(crate) fn try_write_field(world: &mut World, entity: Entity, component: &str, field: &str, value: f32) -> Result<(), String> {
    use bevy::reflect::GetPath;
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registry.get_with_type_path(component).ok_or("unknown component")?;
    let reflect = registration.data::<ReflectComponent>().ok_or("not a reflected component")?;
    let mut entity = world.get_entity_mut(entity).map_err(|err| err.to_string())?;
    let mut component = reflect.reflect_mut(&mut entity).ok_or("the entity does not have it")?;
    let target = component.reflect_path_mut(field).map_err(|err| err.to_string())?;
    let slot = target.try_downcast_mut::<f32>().ok_or("not a number")?;
    *slot = value;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_of_a_sphere() {
        // From 10 m a sphere of 6 m: the outline is 3.6 m from the centre, radius 4.8.
        let (centre, radius, normal) = sphere_outline(Vec3::ZERO, 6.0, Vec3::new(-10.0, 0.0, 0.0)).unwrap();
        assert!((centre - Vec3::new(-3.6, 0.0, 0.0)).length() < 1e-4);
        assert!((radius - 4.8).abs() < 1e-4);
        assert!((normal - Vec3::NEG_X).length() < 1e-5);
        assert!(sphere_outline(Vec3::ZERO, 6.0, Vec3::new(-5.0, 0.0, 0.0)).is_none(), "inside the sphere");
    }

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    struct Sound {
        inner: f32,
    }

    #[test]
    fn writes_a_field_through_reflection() {
        let mut world = World::new();
        world.init_resource::<AppTypeRegistry>();
        world.resource::<AppTypeRegistry>().write().register::<Sound>();
        let entity = world.spawn(Sound { inner: 1.0 }).id();
        let path = <Sound as bevy::reflect::TypePath>::type_path();
        try_write_field(&mut world, entity, path, ".inner", 4.5).unwrap();
        assert_eq!(world.get::<Sound>(entity).unwrap().inner, 4.5);
        assert!(try_write_field(&mut world, entity, path, ".outer", 1.0).is_err());
    }

    #[test]
    fn interact_has_valid_access() {
        IntoSystem::into_system(interact).initialize(&mut World::new());
    }
}
