//! What the objects of a large world are called in a match and in a saved world.
//!
//! The entity of an object that is not loaded has neither its [`ObjectId`] nor its name, and
//! still a script can point at it, and a saved world can say that it is gone. Here every
//! object of the level is found, loaded or not.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use oxide_gameplay::save;
use oxide_mosaic::index;
use oxide_net::ObjectId;
use oxide_net::id::ObjectIds;

use super::{Away, Mosaic};
use crate::numbers::{LevelObject, LevelObjects};

/// The objects of the large world that is being played.
#[derive(Resource, Default)]
pub(crate) struct Names {
    level: String,
    numbers: HashMap<ObjectId, u64>,
    /// Those that have a name of their own in a saved world
    /// ([`Saveable`](oxide_gameplay::save::Saveable)), both ways.
    called: HashMap<String, u64>,
    own: HashMap<u64, String>,
}

/// The level is played from here on.
pub(super) fn learn(world: &mut World, mosaic: &Mosaic) {
    let index = mosaic.index();
    let mut names = Names { level: mosaic.level.clone(), ..default() };
    names.numbers = index.objects().map(|object| (ObjectId::placed(&mosaic.level, object.number), object.number)).collect();
    let mut saveable: Vec<_> = index.objects().filter(|object| index.has(object, index::SAVEABLE)).collect();
    // Of two with the same name it is always the same one.
    saveable.sort_unstable_by_key(|object| object.number);
    for object in saveable {
        let name = object.called.map(|word| index.word(word)).or(object.name.as_deref()).unwrap_or_default();
        if !name.is_empty() && !names.called.contains_key(name) {
            names.own.insert(object.number, name.to_owned());
            names.called.insert(name.to_owned(), object.number);
        }
    }
    world.insert_resource(names);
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
    let names = world.get_resource::<Names>()?;
    let number = number(world, entity)?;
    Some(names.own.get(&number).cloned().unwrap_or_else(|| save::name_by_id(ObjectId::placed(&names.level, number))))
}

/// The object that is not loaded and has this name in a saved world.
pub(crate) fn from_a_save(world: &World, name: &str) -> Option<Entity> {
    let names = world.get_resource::<Names>()?;
    let number = names.called.get(name).or_else(|| names.numbers.get(&save::id_by_name(name)?))?;
    away(world, *number)
}
