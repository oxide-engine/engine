//! What the objects of a large world are called in a match and in a saved world.
//!
//! The entity of an object that is not loaded has neither its [`ObjectId`] nor its name, and
//! still a script can point at it, and a saved world can say that it is gone. Here every
//! object of the level is found, loaded or not.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use oxide_gameplay::save;
use oxide_net::ObjectId;
use oxide_net::id::ObjectIds;

use super::{Away, Mosaic};
use crate::numbers::{LevelObject, LevelObjects};

/// The objects of the large world that is being played.
#[derive(Resource)]
pub(crate) struct Names {
    level: String,
    numbers: HashMap<ObjectId, u64>,
}

/// The level is played from here on.
pub(super) fn learn(world: &mut World, mosaic: &Mosaic) {
    let numbers = mosaic.index().objects().map(|object| (ObjectId::placed(&mosaic.level, object.number), object.number)).collect();
    world.insert_resource(Names { level: mosaic.level.clone(), numbers });
}

pub(super) fn forget(world: &mut World) {
    world.remove_resource::<Names>();
}

fn away(world: &World, number: u64) -> Option<Entity> {
    let entity = world.get_resource::<LevelObjects>()?.entity(number)?;
    world.get::<Away>(entity).map(|_| entity)
}

/// The object of the level that this entity is while it is not loaded.
fn number(world: &World, entity: Entity) -> Option<u64> {
    let entity = world.get_entity(entity).ok()?;
    entity.get::<Away>().and(entity.get::<LevelObject>()).map(|object| object.0)
}

/// The id of an entity, which may not be loaded.
pub(crate) fn id_of(world: &World, entity: Entity) -> Option<ObjectId> {
    if let Some(id) = world.get::<ObjectId>(entity) {
        return Some(*id);
    }
    Some(ObjectId::placed(&world.get_resource::<Names>()?.level, number(world, entity)?))
}

/// The entity with this id, which may not be loaded.
pub(crate) fn with_id(world: &World, id: ObjectId) -> Option<Entity> {
    let loaded = world.get_resource::<ObjectIds>().and_then(|ids| ids.entity(id));
    loaded.or_else(|| away(world, *world.get_resource::<Names>()?.numbers.get(&id)?))
}

/// The object of the level with this id.
pub(crate) fn number_of(world: &World, id: ObjectId) -> Option<u64> {
    world.get_resource::<Names>()?.numbers.get(&id).copied()
}

/// What an object that is not loaded is called in a saved world.
pub(crate) fn in_a_save(world: &World, entity: Entity) -> Option<String> {
    Some(save::name_by_id(ObjectId::placed(&world.get_resource::<Names>()?.level, number(world, entity)?)))
}

/// The object that is not loaded and has this name in a saved world.
pub(crate) fn from_a_save(world: &World, name: &str) -> Option<Entity> {
    away(world, number_of(world, save::id_by_name(name)?)?)
}
