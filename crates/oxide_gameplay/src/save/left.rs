//! What play changed of the objects that are not there now.
//!
//! Of a large world only what is around the players is loaded. An object that goes away leaves
//! here what a save would write of it, and finds it again when it comes back: a door left open
//! is still open, although nobody was near it for an hour. So what a save remembers and what
//! the world remembers of the places one has been to are the same, and all of it is in every
//! save.

use std::collections::HashMap;

use bevy::prelude::*;

use super::{LoadReport, Saveable};
use super::file::SavedEntity;
use super::world::{Applying, Memory, WorldHooks, id_by_name, names_of, own_name};
use oxide_net::id::ObjectIds;

/// The objects of the level that are not loaded and that play changed, by their name in a save.
#[derive(Resource, Default)]
pub struct LeftBehind {
    objects: HashMap<String, SavedEntity>,
}

impl LeftBehind {
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &SavedEntity> {
        self.objects.values()
    }

    pub(super) fn keep(&mut self, saved: SavedEntity) {
        self.objects.insert(saved.id.clone(), saved);
    }

    pub(super) fn clear(&mut self) {
        self.objects.clear();
    }
}

/// Something made during play that hangs from an object of a large world, or from a piece of
/// one. It is there while that object is not, and in a save in the place of the [`ChildOf`]: who
/// opens the world has it before the object.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct HangsFrom {
    /// The [`ObjectId`](oxide_net::ObjectId) of that object.
    pub object: u64,
    /// Where it is on it.
    pub own: Transform,
    /// Where it is in the world.
    pub at: Transform,
}

/// Whether this game keeps what happened to what goes away: one without saves does not.
pub fn remembers(world: &World) -> bool {
    world.contains_resource::<Memory>() && world.contains_resource::<LeftBehind>()
}

/// These objects of the level, with their pieces, are about to go away: what play changed of
/// them stays here.
pub fn leave(world: &mut World, entities: &[Entity]) {
    if !remembers(world) {
        return;
    }
    let saved = world.resource_scope(|world, mut memory: Mut<Memory>| memory.leave(world, entities));
    let mut left = world.resource_mut::<LeftBehind>();
    saved.into_iter().for_each(|saved| left.keep(saved));
}

/// These objects have arrived, with their pieces and as the level says: they get back what
/// play had changed. Returns of how many there was something.
pub fn arrive(world: &mut World, entities: &[Entity]) -> usize {
    if !remembers(world) {
        return 0;
    }
    world.resource_scope(|world, mut memory: Mut<Memory>| memory.arrive(world, entities));
    if world.resource::<LeftBehind>().is_empty() {
        return 0;
    }
    let mut changed = Vec::new();
    for entity in entities {
        let names: Vec<String> = names_of(world, *entity).collect();
        let mut left = world.resource_mut::<LeftBehind>();
        changed.extend(names.into_iter().find_map(|name| left.objects.remove(&name)).map(|saved| (*entity, saved)));
    }
    if changed.is_empty() {
        return 0;
    }
    let count = changed.len();
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let applying = Applying { registry: &registry, here: HashMap::new(), later: 0 };
    let mut report = LoadReport::default();
    for (entity, saved) in changed {
        applying.put(world, entity, &saved, &mut report);
    }
    for skipped in report.skipped {
        warn!("save: {skipped}");
    }
    count
}

/// The entity with this name in a save, also when it is not loaded.
pub(super) fn find(world: &World, name: &str) -> Option<Entity> {
    let by_id = || world.get_resource::<ObjectIds>()?.entity(id_by_name(name)?);
    // One that has a name of its own.
    let by_name = || {
        let mut called = world.try_query::<(Entity, &Saveable)>()?;
        called.iter(world).map(|(entity, _)| entity).find(|entity| own_name(world, *entity).as_deref() == Some(name))
    };
    by_id().or_else(by_name).or_else(|| (world.get_resource::<WorldHooks>()?.from_away)(world, name))
}
