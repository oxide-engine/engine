//! The numbers of the objects of a level.
//!
//! An object has its number for as long as it exists. It is the key it is written under in the
//! file of the level, how the other objects of the file refer to it, and what its
//! [`ObjectId`](oxide_net::ObjectId) in a match and in a saved world comes from. The entity is
//! another thing: it changes at every start of the game, and a file that had entities in it
//! was a different file, for the same level, whenever it was saved from another process.
//!
//! Numbers are drawn at random, so that two people who add objects to the same level do not
//! give the same one to two of them.

use bevy::ecs::entity::EntityHashMap;
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::reflect::PartialReflect;

/// The type path, for whoever reads components by name.
pub(crate) const LEVEL_OBJECT: &str = "oxide_runtime::numbers::LevelObject";

/// The number of an object of the level.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[component(immutable, on_insert = know, on_discard = forget)]
#[reflect(Component, PartialEq)]
pub struct LevelObject(pub u64);

/// Which entity every object of the level is.
#[derive(Resource, Default, Debug)]
pub struct LevelObjects {
    entities: HashMap<u64, Entity>,
}

impl LevelObjects {
    pub fn entity(&self, number: u64) -> Option<Entity> {
        self.entities.get(&number).copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, Entity)> {
        self.entities.iter().map(|(number, entity)| (*number, *entity))
    }

    pub fn len(&self) -> usize {
        self.entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<LevelObjects>().register_type::<LevelObject>();
}

/// Of two entities with the same number, the one that had it first is the object.
fn know(mut world: DeferredWorld, context: HookContext) {
    let Some(LevelObject(number)) = world.get::<LevelObject>(context.entity).copied() else { return };
    if let Some(mut objects) = world.get_resource_mut::<LevelObjects>() {
        objects.entities.entry(number).or_insert(context.entity);
    }
}

fn forget(mut world: DeferredWorld, context: HookContext) {
    let Some(LevelObject(number)) = world.get::<LevelObject>(context.entity).copied() else { return };
    if let Some(mut objects) = world.get_resource_mut::<LevelObjects>()
        && objects.entities.get(&number) == Some(&context.entity)
    {
        objects.entities.remove(&number);
    }
}

/// A number nobody has: 53 bits, as many as every program that reads the control API can
/// write, and one that Bevy takes for an entity.
fn draw(mut taken: impl FnMut(u64) -> bool) -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let random = || std::hash::RandomState::new().build_hasher().finish() >> 11;
    std::iter::repeat_with(random).find(|number| as_key(*number).is_some() && !taken(*number)).expect("there are many numbers")
}

/// How a number is written where the format wants an entity.
pub(crate) fn as_key(number: u64) -> Option<Entity> {
    Entity::try_from_bits(number)
}

/// The entities that have no number yet get one.
pub(crate) fn give(world: &mut World, entities: &[Entity]) {
    world.init_resource::<LevelObjects>();
    for &entity in entities {
        if world.get_entity(entity).is_ok_and(|entity| !entity.contains::<LevelObject>()) {
            let objects = world.resource::<LevelObjects>();
            let number = draw(|number| objects.entities.contains_key(&number));
            world.entity_mut(entity).insert(LevelObject(number));
        }
    }
}

/// `entities` came from a copy, with the numbers of the objects they are copies of: those
/// whose object is still there will get another one.
pub(crate) fn give_back_taken(world: &mut World, entities: impl IntoIterator<Item = Entity>) {
    for entity in entities {
        let Some(LevelObject(number)) = world.get::<LevelObject>(entity).copied() else { continue };
        if world.get_resource::<LevelObjects>().and_then(|objects| objects.entity(number)) != Some(entity) {
            world.entity_mut(entity).remove::<LevelObject>();
        }
    }
}

/// The keys of these entities in a file.
pub(crate) fn keys(world: &World, entities: &[Entity]) -> EntityHashMap<Entity> {
    entities.iter().filter_map(|&entity| Some((entity, as_key(world.get::<LevelObject>(entity)?.0)?))).collect()
}

/// The entities named inside `value` become their keys. One that is not an object of the level
/// (a piece of a model, something made during play) is nobody: its id means nothing in a file,
/// and could be the number of another object.
pub(crate) fn write_keys(world: &World, value: &mut dyn PartialReflect) {
    crate::actors::value::each_entity(value, &mut |entity| {
        *entity = world.get_entity(*entity).ok().and_then(|entity| as_key(entity.get::<LevelObject>()?.0)).unwrap_or(Entity::PLACEHOLDER);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        let mut world = World::new();
        world.init_resource::<LevelObjects>();
        world
    }

    #[test]
    fn a_number_is_of_one_object_for_as_long_as_it_exists() {
        let mut world = world();
        let (a, b) = (world.spawn_empty().id(), world.spawn_empty().id());
        give(&mut world, &[a, b]);
        let number = world.get::<LevelObject>(a).unwrap().0;
        assert_ne!(number, world.get::<LevelObject>(b).unwrap().0);
        assert!(number < 1 << 53);
        give(&mut world, &[a]);
        assert_eq!(world.get::<LevelObject>(a).unwrap().0, number, "it does not change");
        assert_eq!(world.resource::<LevelObjects>().entity(number), Some(a));

        // A copy while the object is there, and one when it is gone.
        let copy = world.spawn(LevelObject(number)).id();
        assert_eq!(world.resource::<LevelObjects>().entity(number), Some(a), "the first one is the object");
        give_back_taken(&mut world, [copy]);
        assert!(world.get::<LevelObject>(copy).is_none());
        assert_eq!(world.resource::<LevelObjects>().entity(number), Some(a));
        world.despawn(a);
        assert_eq!(world.resource::<LevelObjects>().entity(number), None);
        let again = world.spawn(LevelObject(number)).id();
        give_back_taken(&mut world, [again]);
        assert_eq!(world.resource::<LevelObjects>().entity(number), Some(again));
    }

    #[test]
    fn every_number_can_be_a_key() {
        for _ in 0..1000 {
            let number = draw(|_| false);
            assert_eq!(as_key(number).unwrap().to_bits(), number);
        }
        let mut left = [5, 6].into_iter();
        assert_eq!(draw(|_| left.next().is_some()) >> 53, 0, "taken ones are drawn again");
    }

    #[test]
    fn references_are_written_as_numbers() {
        #[derive(Reflect)]
        struct Links {
            one: Option<Entity>,
            many: Vec<Entity>,
            none: Option<Entity>,
            points: std::collections::HashMap<Entity, u32>,
        }
        let mut world = world();
        let (a, b, other) = (world.spawn_empty().id(), world.spawn_empty().id(), world.spawn_empty().id());
        give(&mut world, &[a, b]);
        let key = |entity: Entity| as_key(world.get::<LevelObject>(entity).unwrap().0).unwrap();
        let mut links = Links { one: Some(a), many: vec![b, other], none: None, points: [(a, 7)].into() };
        write_keys(&world, &mut links);
        assert_eq!((links.one, links.many, links.none), (Some(key(a)), vec![key(b), Entity::PLACEHOLDER], None));
        assert_eq!(links.points, [(key(a), 7)].into());
    }
}
