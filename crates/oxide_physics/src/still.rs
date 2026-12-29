//! Where the still world changed.
//!
//! Some things are measured on the colliders once and kept: the bed under the water, the
//! ground under a wave. They have to be measured again only where something that stands still
//! came, went or was put elsewhere, and not because a character walks or a bullet flies.
//! [`StillChanged`] says where, once the physics knows about it: a ray sees the change.

use bevy::ecs::entity::EntityHashMap;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;

use crate::character::CharacterController;
use crate::components::{RigidBody, Sensor};

/// The colliders over this part of the ground (world X and Y) are not those of before.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub struct StillChanged(pub Rect);

/// Which things are part of the world that stands still.
#[derive(SystemParam)]
pub struct StillBodies<'w, 's> {
    parents: Query<'w, 's, &'static ChildOf>,
    bodies: Query<'w, 's, (Option<&'static RigidBody>, Has<CharacterController>)>,
}

impl StillBodies<'_, '_> {
    /// Neither it nor what it hangs from is a body that moves or a character (a hat, a sword,
    /// the pieces of a mannequin).
    pub fn stands_still(&self, entity: Entity) -> bool {
        for entity in std::iter::once(entity).chain(self.parents.iter_ancestors(entity)) {
            match self.bodies.get(entity) {
                Ok((_, true)) => return false,
                Ok((Some(body), _)) => return *body == RigidBody::Static,
                _ => {}
            }
        }
        true
    }
}

/// A collider that stands still: its pose and the ground it covers.
pub(crate) struct Place {
    pose: GlobalTransform,
    area: Rect,
}

#[derive(Resource, Default)]
pub(crate) struct Places(EntityHashMap<Place>);

/// After the physics has taken the changes of the colliders.
pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<Places>().add_message::<StillChanged>();
}

type Moved = Or<(Changed<rp::Collider>, Changed<rp::RapierColliderHandle>, Changed<GlobalTransform>, Added<Sensor>)>;

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn find_changes(
    mut places: ResMut<Places>,
    moved: Query<Entity, (With<rp::RapierColliderHandle>, Moved)>,
    // A body that is let go takes its colliders away from the still world.
    other_bodies: Query<Entity, Or<(Changed<RigidBody>, Added<CharacterController>, Changed<ChildOf>)>>,
    children: Query<&Children>,
    colliders: Query<(Ref<rp::Collider>, &rp::RapierColliderHandle, &GlobalTransform, Has<Sensor>)>,
    mut removed: RemovedComponents<rp::RapierColliderHandle>,
    contexts: Query<&rp::RapierContextColliders, With<rp::DefaultRapierContext>>,
    bodies: StillBodies,
    mut changes: MessageWriter<StillChanged>,
) {
    let Ok(context) = contexts.single() else { return };
    for entity in removed.read() {
        if !colliders.contains(entity)
            && let Some(place) = places.0.remove(&entity)
        {
            changes.write(StillChanged(place.area));
        }
    }
    let with_bodies = other_bodies.iter().flat_map(|body| std::iter::once(body).chain(children.iter_descendants(body)));
    for entity in moved.iter().chain(with_bodies) {
        let Ok((shape, handle, pose, sensor)) = colliders.get(entity) else { continue };
        let still = !sensor && bodies.stands_still(entity);
        let before = places.0.get(&entity);
        if !still && before.is_none() {
            continue;
        }
        if still && !shape.is_changed() && before.is_some_and(|before| before.pose == *pose) {
            // Written again where it was.
            continue;
        }
        let area = context.colliders.get(handle.0).filter(|_| still).map(|collider| {
            let bounds = collider.compute_aabb();
            Rect::new(bounds.mins.x, bounds.mins.y, bounds.maxs.x, bounds.maxs.y)
        });
        if let Some(before) = before {
            changes.write(StillChanged(before.area));
        }
        match area {
            Some(area) => {
                changes.write(StillChanged(area));
                places.0.insert(entity, Place { pose: *pose, area });
            }
            None => {
                places.0.remove(&entity);
            }
        }
    }
}
