//! The name an object has on every machine of a match, and in a saved world.

use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

/// Which object this is, for whoever has the same level. Entities are numbered differently
/// on every machine; this is the same everywhere.
///
/// The engine gives it: to the objects of a level from the level's file, to those made
/// during play from the server.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[component(immutable, on_insert = know, on_discard = forget)]
#[reflect(Component, Default)]
pub struct ObjectId(pub u64);

/// Which entity every object is, here.
#[derive(Resource, Default, Debug)]
pub struct ObjectIds {
    entities: HashMap<ObjectId, Entity>,
}

impl ObjectIds {
    pub fn entity(&self, id: ObjectId) -> Option<Entity> {
        self.entities.get(&id).copied()
    }
}

fn know(mut world: DeferredWorld, context: HookContext) {
    let Some(id) = world.get::<ObjectId>(context.entity).copied() else { return };
    if let Some(mut ids) = world.get_resource_mut::<ObjectIds>() {
        ids.entities.insert(id, context.entity);
    }
}

fn forget(mut world: DeferredWorld, context: HookContext) {
    let Some(id) = world.get::<ObjectId>(context.entity).copied() else { return };
    if let Some(mut ids) = world.get_resource_mut::<ObjectIds>()
        && ids.entities.get(&id) == Some(&context.entity)
    {
        ids.entities.remove(&id);
    }
}

impl ObjectId {
    /// An object placed in a level: `object` is the number it has in the file.
    pub fn placed(level: &str, object: u64) -> Self {
        Self(mix(mix(START, level.replace('\\', "/").as_bytes()), &object.to_le_bytes()) & !MADE)
    }

    /// The `count`-th object made during play, in a match (or in a saved world) known by `match_id`.
    pub fn made(match_id: u64, count: u64) -> Self {
        Self(mix(mix(START, &match_id.to_le_bytes()), &count.to_le_bytes()) | MADE)
    }

    /// An object of an actor: `part` is its number inside the actor (`4177/82`).
    pub fn part(self, part: &str) -> Self {
        Self(mix(mix(START, &self.0.to_le_bytes()), part.as_bytes()) & !MADE | self.0 & MADE)
    }

    /// Made during play: the others learn of it from the server.
    pub fn is_made(self) -> bool {
        self.0 & MADE != 0
    }
}

const MADE: u64 = 1 << 63;
const START: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a and a last stir: the same on every machine and in every version of the compiler,
/// unlike the hashes of the standard library. It ends up in saved worlds.
fn mix(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash = (hash ^ *byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^= hash >> 32;
    hash.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (hash >> 29)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_object_is_found_by_its_id() {
        let mut world = World::new();
        world.init_resource::<ObjectIds>();
        let (a, b) = (ObjectId(1), ObjectId(2));
        let entity = world.spawn(a).id();
        assert_eq!(world.resource::<ObjectIds>().entity(a), Some(entity));
        world.entity_mut(entity).insert(b);
        let ids = world.resource::<ObjectIds>();
        assert_eq!((ids.entity(a), ids.entity(b)), (None, Some(entity)));
        // The other machine's entity took its place: the old one goes away later.
        let new = world.spawn(b).id();
        world.despawn(entity);
        assert_eq!(world.resource::<ObjectIds>().entity(b), Some(new));
    }

    #[test]
    fn ids_are_apart_and_always_the_same() {
        let mut seen = std::collections::HashSet::new();
        for level in ["levels/main.scn.ron", "levels/other.scn.ron"] {
            for object in 0..20_000 {
                let id = ObjectId::placed(level, object);
                assert!(seen.insert(id) && !id.is_made());
                assert!(seen.insert(id.part("4177")) && seen.insert(id.part("4177/82")));
            }
        }
        for count in 0..20_000 {
            let id = ObjectId::made(7, count);
            assert!(seen.insert(id) && id.is_made() && id.part("1").is_made());
        }
        assert_eq!(ObjectId::placed("levels\\main.scn.ron", 3), ObjectId::placed("levels/main.scn.ron", 3));
        // It is written in saved worlds: it cannot change.
        assert_eq!(ObjectId::placed("levels/main.scn.ron", 3).0, 2_619_827_535_452_302_964);
    }
}
