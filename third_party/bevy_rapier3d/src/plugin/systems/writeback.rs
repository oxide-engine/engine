use crate::dynamics::MassProperties;
use crate::dynamics::ReadMassProperties;
use crate::dynamics::{RapierRigidBodyHandle, RigidBody};
use crate::geometry::{
    Collider, ColliderMassProperties, RapierColliderHandle, ReadColliderMassProperties,
};
use crate::plugin::context::{RapierContextColliders, RapierContextEntityLink, RapierRigidBodySet};
use crate::plugin::RapierConfiguration;
use crate::prelude::MassModifiedEvent;
use bevy::prelude::*;

/// System responsible for writing updated mass properties back into the [`ReadMassProperties`] component.
pub fn writeback_mass_properties(
    link: Query<&RapierContextEntityLink>,
    rigidbody_set: Query<&RapierRigidBodySet>,
    config: Query<&RapierConfiguration>,

    mut mass_props: Query<&mut ReadMassProperties>,
    mut mass_modified: MessageReader<MassModifiedEvent>,
) {
    for entity in mass_modified.read() {
        // Oxide: the entity may have gone since (a level that changes): it was a panic.
        let Ok(link) = link.get(entity.0) else {
            continue;
        };
        let config = config
            .get(link.0)
            .expect("Could not find `RapierConfiguration`");
        if config.physics_pipeline_active {
            let Ok(rigidbody_set) = rigidbody_set.get(link.0) else {
                continue;
            };

            if let Some(handle) = rigidbody_set.entity2body.get(entity).copied() {
                if let Some(rb) = rigidbody_set.bodies.get(handle) {
                    if let Ok(mut mass_props) = mass_props.get_mut(**entity) {
                        let new_mass_props =
                            MassProperties::from_rapier(rb.mass_properties().local_mprops);

                        // NOTE: we write the new value only if there was an
                        //       actual change, in order to not trigger bevy’s
                        //       change tracking when the values didn’t change.
                        if mass_props.get() != &new_mass_props {
                            mass_props.set(new_mass_props);
                        }
                    }
                }
            }
        }
    }
}

/// System responsible for writing the mass properties of colliders back into the
/// [`ReadColliderMassProperties`] component.
///
/// This runs for colliders that were just created, or with a modified shape or
/// [`ColliderMassProperties`].
///
/// Oxide: only for those of a dynamic body, also when it becomes one. What nobody moves has no
/// use for its mass, and weighing a shape of many pieces takes long: the houses of a large world
/// come by the hundred, and it was a fifth of the frame in which they did.
pub fn writeback_collider_mass_properties(
    contexts: Query<(&RapierContextColliders, &RapierRigidBodySet)>,
    bodies: Query<(&RapierRigidBodyHandle, &RapierContextEntityLink), Changed<RigidBody>>,
    mut colliders: ParamSet<(
        Query<
            (
                &RapierColliderHandle,
                &RapierContextEntityLink,
                &mut ReadColliderMassProperties,
            ),
            Or<(
                Added<RapierColliderHandle>,
                Added<ReadColliderMassProperties>,
                Changed<Collider>,
                Changed<ColliderMassProperties>,
            )>,
        >,
        Query<&mut ReadColliderMassProperties>,
    )>,
) {
    for (handle, link, mut mass_props) in colliders.p0().iter_mut() {
        let Ok((context, bodies)) = contexts.get(link.0) else {
            continue;
        };
        let Some(co) = context.colliders.get(handle.0) else {
            continue;
        };
        if !co
            .parent()
            .and_then(|body| bodies.bodies.get(body))
            .is_some_and(|body| body.is_dynamic())
        {
            continue;
        }

        // NOTE: only write actual changes to avoid triggering bevy's change detection.
        mass_props.set_if_neq(ReadColliderMassProperties::from_rapier(co));
    }
    let mut all = colliders.p1();
    for (handle, link) in &bodies {
        let Ok((context, bodies)) = contexts.get(link.0) else {
            continue;
        };
        let Some(body) = bodies.bodies.get(handle.0).filter(|body| body.is_dynamic()) else {
            continue;
        };
        for collider in body.colliders() {
            let Some(co) = context.colliders.get(*collider) else {
                continue;
            };
            let entity = context.collider_entity(*collider);
            if let Some(mut mass_props) = entity.and_then(|entity| all.get_mut(entity).ok()) {
                mass_props.set_if_neq(ReadColliderMassProperties::from_rapier(co));
            }
        }
    }
}
