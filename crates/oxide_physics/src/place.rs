//! Putting a body somewhere else.
//!
//! A game that writes the `Transform` of a body moves it there, and the body keeps the speed
//! it had: right for a portal, wrong for a car put back on the road. [`PlaceBody`] is for the
//! second: a new game, a respawn, a reset.
//!
//! ```ignore
//! fn reset(mut commands: Commands, cars: Query<(Entity, &StartsAt), With<Car>>) {
//!     for (car, start) in &cars {
//!         commands.entity(car).place_body(start.position, start.rotation);
//!     }
//! }
//! ```
//!
//! A script does the same with `Physics.place(car, position, rotation)`.

use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;
use bevy_rapier3d::rapier::math::Pose;
use bevy_transform_interpolation::{RotationEasingState, ScaleEasingState, TranslationEasingState};

use crate::character::{CharacterState, CharacterSync, StandingOn};
use crate::{Forces, Velocity};

/// `commands.entity(body).place_body(position, rotation)`: the body is there, at rest.
pub trait PlaceBody {
    /// Puts a body at a place of the world, whatever it hangs from, as if it had always been
    /// there: still, with none of the forces that were added to it, and not drawn on its way
    /// from where it was. It goes for bodies of every kind and for characters.
    fn place_body(&mut self, position: Vec3, rotation: Quat) -> &mut Self;
}

impl PlaceBody for EntityCommands<'_> {
    fn place_body(&mut self, position: Vec3, rotation: Quat) -> &mut Self {
        self.queue_handled(
            move |mut body: EntityWorldMut| {
                let body_id = body.id();
                body.world_scope(|world| place_body(world, body_id, position, rotation));
            },
            bevy::ecs::error::ignore,
        )
    }
}

/// See [`PlaceBody::place_body`]. False when there is no such object in the world.
pub fn place_body(world: &mut World, body: Entity, position: Vec3, rotation: Quat) -> bool {
    if !position.is_finite() || !rotation.is_finite() || rotation.length_squared() < 1e-6 {
        warn!("place_body: {position} and {rotation} are not a place");
        return false;
    }
    let rotation = rotation.normalize();
    // From what it hangs from as it is now: its `GlobalTransform` is of the last frame.
    let mut above = Vec::new();
    let mut at = body;
    while let Some(parent) = world.get::<ChildOf>(at).map(ChildOf::parent) {
        above.push(parent);
        at = parent;
    }
    let parent = above
        .iter()
        .rev()
        .filter_map(|entity| world.get::<Transform>(*entity))
        .fold(GlobalTransform::IDENTITY, |place, transform| place.mul_transform(*transform));
    let Ok(mut entity) = world.get_entity_mut(body) else { return false };
    let Some(mut transform) = entity.get_mut::<Transform>() else { return false };
    transform.translation = parent.affine().inverse().transform_point3(position);
    transform.rotation = parent.to_scale_rotation_translation().1.inverse() * rotation;
    let place = parent.mul_transform(*transform);
    if let Some(mut velocity) = entity.get_mut::<Velocity>() {
        *velocity = default();
    }
    if let Some(mut velocity) = entity.get_mut::<rp::Velocity>() {
        *velocity = default();
    }
    let center = entity.get::<rp::ReadMassProperties>().map_or(Vec3::ZERO, |mass| mass.get().local_center_of_mass);
    if let Some(mut forces) = entity.get_mut::<Forces>() {
        forces.rest_at(place.transform_point(center));
    }
    if let Some(mut easing) = entity.get_mut::<TranslationEasingState>() {
        *easing = default();
    }
    if let Some(mut easing) = entity.get_mut::<RotationEasingState>() {
        *easing = default();
    }
    if let Some(mut easing) = entity.get_mut::<ScaleEasingState>() {
        *easing = default();
    }
    let written = *entity.get::<Transform>().expect("it was there");
    if let Some(mut sync) = entity.get_mut::<CharacterSync>() {
        sync.placed(&written);
    }
    if let Some(mut state) = entity.get_mut::<CharacterState>() {
        *state = default();
    }
    if let Some(mut standing) = entity.get_mut::<StandingOn>() {
        *standing = default();
    }
    // With all that hangs from it: a wheel that a system of this same step looks at is there too.
    let mut moved = vec![(body, place)];
    while let Some((at, place)) = moved.pop() {
        if let Some(mut global) = world.get_mut::<GlobalTransform>(at) {
            *global = place;
        }
        let below = world.get::<Children>(at).into_iter().flatten();
        moved.extend(below.filter_map(|child| Some((*child, place.mul_transform(*world.get::<Transform>(*child)?)))));
    }
    // Inside the engine: not every body has a `Velocity`, and a kinematic one would sweep what
    // is on its way to the new place.
    let handle = world.get::<rp::RapierRigidBodyHandle>(body).map(|handle| handle.0);
    let collider = world.get::<rp::RapierColliderHandle>(body).map(|handle| handle.0);
    let Some(context) = world.get::<rp::RapierContextEntityLink>(body).map(|link| link.0) else { return true };
    let pose = Pose::from_parts(position, rotation);
    if let Some(handle) = handle
        && let Some(mut set) = world.get_mut::<rp::RapierRigidBodySet>(context)
        && let Some(body) = set.bodies.get_mut(handle)
    {
        body.set_position(pose, true);
        body.set_next_kinematic_position(pose);
        body.set_linvel(Vec3::ZERO, true);
        body.set_angvel(Vec3::ZERO, true);
        body.reset_forces(true);
        body.reset_torques(true);
    }
    // A character starts its step from where its collider is.
    if world.get::<crate::CharacterController>(body).is_some()
        && let Some(collider) = collider
        && let Some(mut colliders) = world.get_mut::<rp::RapierContextColliders>(context)
        && let Some(collider) = colliders.colliders.get_mut(collider)
    {
        collider.set_position(pose);
    }
    true
}
