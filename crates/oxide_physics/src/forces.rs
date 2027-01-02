//! Forces and impulses on dynamic bodies.
//!
//! A body with [`Forces`] takes the forces the game adds during a fixed step
//! (`FixedUpdate`, `.before(PhysicsSystems)`): they act for that step only
//! and are cleared after it, so a system that pushes every step (buoyancy,
//! wind, a thruster) adds them again each time. Impulses change the velocity
//! at once, in the next step.
//!
//! After every step `Forces` also reports what a system needs to push
//! correctly: the mass, the centre of mass and the velocity of the body, so
//! the velocity of any point of it is known ([`Forces::velocity_at`]). Before every step they
//! follow what the game wrote since in the `Transform` and in the `Velocity` of the body
//! ([`follow_moved_bodies`]), and a force acts about the centre of mass of where the body is when
//! the step begins.
//!
//! ```ignore
//! fn thrust(mut boats: Query<(&mut Forces, &GlobalTransform), With<Boat>>) {
//!     for (mut forces, at) in &mut boats {
//!         forces.add_force_at(at.forward() * 2000.0, at.translation());
//!     }
//! }
//! app.add_systems(FixedUpdate, thrust.before(PhysicsSystems));
//! ```

use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;

/// Forces and impulses for the next step of a dynamic body, and its state
/// after the last one.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct Forces {
    /// World forces with the point they act on (`None`: the centre of mass).
    forces: Vec<(Vec3, Option<Vec3>)>,
    torque: Vec3,
    impulses: Vec<(Vec3, Option<Vec3>)>,
    torque_impulse: Vec3,
    mass: f32,
    center_of_mass: Vec3,
    linear_velocity: Vec3,
    angular_velocity: Vec3,
}

impl Forces {
    /// A force through the centre of mass, newtons.
    pub fn add_force(&mut self, force: Vec3) {
        self.forces.push((force, None));
    }

    /// A force at a world point: it turns the body too.
    pub fn add_force_at(&mut self, force: Vec3, point: Vec3) {
        self.forces.push((force, Some(point)));
    }

    /// A torque, newton metres.
    pub fn add_torque(&mut self, torque: Vec3) {
        self.torque += torque;
    }

    /// An impulse through the centre of mass, newton seconds.
    pub fn add_impulse(&mut self, impulse: Vec3) {
        self.impulses.push((impulse, None));
    }

    /// An impulse at a world point.
    pub fn add_impulse_at(&mut self, impulse: Vec3, point: Vec3) {
        self.impulses.push((impulse, Some(point)));
    }

    pub fn add_torque_impulse(&mut self, torque: Vec3) {
        self.torque_impulse += torque;
    }

    /// Mass of the body, kg (0 before its first step).
    pub fn mass(&self) -> f32 {
        self.mass
    }

    /// World centre of mass: after the last step, or where the game has put the body since.
    /// (After a system that writes the `Transform` in `FixedUpdate` it takes
    /// [`follow_moved_bodies`], or the next step.)
    pub fn center_of_mass(&self) -> Vec3 {
        self.center_of_mass
    }

    pub fn linear_velocity(&self) -> Vec3 {
        self.linear_velocity
    }

    pub fn angular_velocity(&self) -> Vec3 {
        self.angular_velocity
    }

    /// Velocity of a world point of the body.
    pub fn velocity_at(&self, point: Vec3) -> Vec3 {
        self.linear_velocity + self.angular_velocity.cross(point - self.center_of_mass)
    }

    /// The body was put somewhere else, at rest (`place.rs`).
    pub(crate) fn rest_at(&mut self, center: Vec3) {
        *self = Self { mass: self.mass, center_of_mass: center, ..Self::default() };
    }

    /// The force and torque about `center` of everything added.
    fn total(list: &[(Vec3, Option<Vec3>)], extra_torque: Vec3, center: Vec3) -> (Vec3, Vec3) {
        let mut force = Vec3::ZERO;
        let mut torque = extra_torque;
        for (f, point) in list {
            force += *f;
            if let Some(point) = point {
                torque += (*point - center).cross(*f);
            }
        }
        (force, torque)
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(PreUpdate, add_engine_components)
        // By now the interpolation has put back the place of the last step, or left the one the
        // game wrote, and no system of `FixedUpdate` has asked yet.
        .add_systems(FixedPreUpdate, follow_moved_bodies)
        // Inside the physics step: after the game's systems (`.before(PhysicsSystems)`)
        // have added their forces, and before those that read the results.
        .add_systems(FixedUpdate, push_forces.in_set(crate::PhysicsSystems).before(rp::PhysicsSet::SyncBackend))
        .add_systems(FixedUpdate, read_state.in_set(crate::PhysicsSystems).after(rp::PhysicsSet::Writeback));
}

/// A body with `Forces` gets the engine's force and impulse components.
fn add_engine_components(
    mut commands: Commands,
    context: rp::ReadRapierContext,
    bodies: Query<(Entity, Has<crate::Velocity>, Option<&rp::RapierRigidBodyHandle>), Added<Forces>>,
) {
    for (entity, has_velocity, handle) in &bodies {
        let mut entity = commands.entity(entity);
        // Not the mass: a body has it already (`RigidBody` requires it), and it is only written
        // when it changes. Put here again it was 0 for ever, and no impulse moved the body.
        entity.try_insert((rp::ExternalForce::default(), rp::ExternalImpulse::default()));
        // With a `Velocity` the engine's one comes from it.
        if !has_velocity {
            // The one it has already: a body that gets `Forces` while it moves goes on moving.
            let moving = handle.and_then(|handle| context.single().ok()?.rigidbody_set.bodies.get(handle.0).map(|body| (body.linvel(), body.angvel())));
            let velocity = moving.map_or_else(rp::Velocity::default, |(linear, angular)| rp::Velocity { linear, angular });
            entity.try_insert(velocity);
        }
    }
}

/// What says where a thing is.
type Placed = (&'static Transform, Option<&'static ChildOf>);

/// Where a body is by the `Transform`s, of which a game may have written one a moment ago: a
/// `GlobalTransform` is of the last time they were followed. From the top down as Bevy goes, or
/// the last digit is another one and the engine takes a body at rest for one that was moved.
fn place_of(entity: Entity, transforms: &Query<Placed>) -> Option<GlobalTransform> {
    let (transform, above) = transforms.get(entity).ok()?;
    match above {
        Some(above) => Some(place_of(above.parent(), transforms)?.mul_transform(*transform)),
        None => Some(GlobalTransform::from(*transform)),
    }
}

/// Brings what is known of the bodies with [`Forces`] to this moment: the game may have written
/// where they are, or how they move, since the last step. Their centre of mass, their velocity,
/// and the `GlobalTransform` of each and of what hangs from it, so that a point comes out the same
/// whichever of the two transforms it is reckoned from.
///
/// It runs before every fixed step. A game that writes the `Transform` of a body inside
/// `FixedUpdate`, and has systems that ask for velocities later in the same step, puts it in
/// between: `(teleport, follow_moved_bodies, suspension).chain().before(PhysicsSystems)`.
pub fn follow_moved_bodies(
    mut bodies: Query<(Entity, &mut Forces, &rp::ReadMassProperties, &rp::Velocity, Option<&crate::Velocity>)>,
    transforms: Query<Placed>,
    mut places: Query<&mut GlobalTransform>,
    children: Query<&Children>,
) {
    for (body, mut forces, mass, engine, own) in &mut bodies {
        let Some(at) = place_of(body, &transforms) else { continue };
        let forces = forces.bypass_change_detection();
        forces.center_of_mass = at.transform_point(mass.get().local_center_of_mass);
        (forces.linear_velocity, forces.angular_velocity) = own.map_or((engine.linear, engine.angular), |own| (own.linear, own.angular));
        let mut moved = vec![(body, at)];
        while let Some((entity, at)) = moved.pop() {
            // What is where it was has all of its own where it was.
            if !places.get_mut(entity).is_ok_and(|mut place| place.set_if_neq(at)) {
                continue;
            }
            let below = children.get(entity).into_iter().flatten();
            moved.extend(below.filter_map(|child| Some((*child, at.mul_transform(*transforms.get(*child).ok()?.0)))));
        }
    }
}

/// What the game added goes to the engine, about the centre of mass. Where that is now: the
/// engine has not followed yet what the systems of this step wrote, and about the centre of
/// before a body that was put far away would turn by an arm as long as the way.
fn push_forces(
    mut bodies: Query<(Entity, &Forces, &GlobalTransform, &rp::ReadMassProperties, &mut rp::ExternalForce, &mut rp::ExternalImpulse)>,
    transforms: Query<Placed>,
) {
    for (body, forces, at, mass, mut force, mut impulse) in &mut bodies {
        let at = place_of(body, &transforms).unwrap_or(*at);
        let center = at.transform_point(mass.get().local_center_of_mass);
        let (f, t) = Forces::total(&forces.forces, forces.torque, center);
        let next = rp::ExternalForce { force: f, torque: t };
        // Only when it changes: the engine wakes a body on every write.
        if *force != next {
            *force = next;
        }
        let (i, ti) = Forces::total(&forces.impulses, forces.torque_impulse, center);
        if i != Vec3::ZERO || ti != Vec3::ZERO {
            *impulse = rp::ExternalImpulse { impulse: i, torque_impulse: ti };
        }
    }
}

/// After the step: clear what was added, report the state.
fn read_state(
    mut bodies: Query<(Entity, &mut Forces, &GlobalTransform, &rp::ReadMassProperties, &rp::Velocity)>,
    transforms: Query<Placed>,
) {
    for (body, mut forces, at, mass, velocity) in &mut bodies {
        let forces = forces.bypass_change_detection();
        forces.forces.clear();
        forces.impulses.clear();
        forces.torque = Vec3::ZERO;
        forces.torque_impulse = Vec3::ZERO;
        forces.mass = mass.get().mass;
        // (Its `GlobalTransform` is still that of before the step.)
        let at = place_of(body, &transforms).unwrap_or(*at);
        forces.center_of_mass = at.transform_point(mass.get().local_center_of_mass);
        forces.linear_velocity = velocity.linear;
        forces.angular_velocity = velocity.angular;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn torque_is_taken_about_the_centre() {
        let list = [(Vec3::Z, Some(Vec3::new(1.0, 0.0, 0.0))), (Vec3::Z, Some(Vec3::new(-1.0, 0.0, 0.0)))];
        let (force, torque) = Forces::total(&list, Vec3::ZERO, Vec3::ZERO);
        assert_eq!(force, Vec3::Z * 2.0);
        assert!(torque.length() < 1e-6);
        let (_, torque) = Forces::total(&list[..1], Vec3::ZERO, Vec3::ZERO);
        assert_eq!(torque, Vec3::new(0.0, -1.0, 0.0));
    }

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(add_engine_components).initialize(&mut World::new());
        IntoSystem::into_system(push_forces).initialize(&mut World::new());
        IntoSystem::into_system(read_state).initialize(&mut World::new());
        IntoSystem::into_system(follow_moved_bodies).initialize(&mut World::new());
    }
}
