//! What play has hung on the objects of a large world: a lamp on a wall, an arrow in a door.
//!
//! It was made during play, so it is in the world wherever one is. When the object it hangs from
//! goes away it stays where it is, and hangs from it again when that one is back; also when a
//! world is saved in one of the two states and opened in the other.

use bevy::ecs::entity::EntityHashSet;
use bevy::prelude::*;
use oxide_gameplay::mechanisms;
use oxide_gameplay::save::HangsFrom;
use oxide_net::id::ObjectIds;
use oxide_net::{Made, ObjectId};

use super::level::Mosaic;
use super::stream::with_all_below;
use crate::actors::{Actor, ActorPart};
use crate::net::MadeActor;
use crate::numbers::LevelObject;

fn above(world: &World, entity: Entity) -> Option<Entity> {
    world.get::<ChildOf>(entity).map(|parent| parent.parent())
}

/// The first above it that has a name, where it is on that one, and where it is in the world.
fn hook_of(world: &World, entity: Entity) -> Option<HangsFrom> {
    let parent = above(world, entity)?;
    // What moves by itself is where it comes back to.
    let at = match mechanisms::rest(world, entity) {
        Some(rest) => *world.get::<GlobalTransform>(parent)? * rest,
        None => *world.get::<GlobalTransform>(entity)?,
    };
    let (object, place) = std::iter::successors(Some(parent), |entity| above(world, *entity))
        .find_map(|from| Some((world.get::<ObjectId>(from)?, world.get::<GlobalTransform>(from)?)))?;
    Some(HangsFrom { object: object.0, own: at.reparented_to(place), at: at.compute_transform() })
}

/// It is there from here on, in the space of what it hangs from now.
fn put_at(world: &mut World, entity: Entity, place: Transform) {
    world.entity_mut(entity).insert(place);
    mechanisms::rest_at(world, entity, place);
    if let Some(mut made) = world.get_mut::<MadeActor>(entity) {
        made.at = place;
    }
}

/// `all` are about to go away: what was made during play and hangs from them does not.
pub(super) fn let_go(world: &mut World, mosaic: &mut Mosaic, all: &mut Vec<Entity>) {
    // One that nobody was told of yet is an actor that is not of the level.
    let is_made = |entity: &Entity| {
        let entity = world.entity(*entity);
        entity.contains::<Made>() || (entity.contains::<Actor>() && !entity.contains::<LevelObject>() && !entity.contains::<ActorPart>())
    };
    let made: Vec<Entity> = all.iter().copied().filter(is_made).collect();
    if made.is_empty() {
        return;
    }
    let below: EntityHashSet = with_all_below(world, made.clone()).into_iter().collect();
    all.retain(|entity| !below.contains(entity));
    for entity in made {
        // One under another stays there.
        if above(world, entity).is_none_or(|parent| below.contains(&parent)) {
            continue;
        }
        let Some(hook) = hook_of(world, entity) else { continue };
        world.entity_mut(entity).remove::<ChildOf>().insert(hook);
        put_at(world, entity, hook.at);
        mosaic.stream.hung.push(entity);
    }
}

/// What hung from objects that are there again hangs from them again.
pub(super) fn hang_back(world: &mut World, hung: &mut Vec<Entity>) {
    hung.retain(|entity| {
        let Some(hook) = world.get::<HangsFrom>(*entity).copied() else { return false };
        if world.get::<ChildOf>(*entity).is_some() {
            // Somebody took it in the meantime.
            world.entity_mut(*entity).remove::<HangsFrom>();
            return false;
        }
        let Some(from) = world.get_resource::<ObjectIds>().and_then(|ids| ids.entity(ObjectId(hook.object))) else { return true };
        world.entity_mut(*entity).remove::<HangsFrom>().insert(ChildOf(from));
        put_at(world, *entity, hook.own);
        false
    });
}

/// The world is about to be saved: who opens it finds these before what they hang from.
pub(crate) fn write_down(world: &mut World) {
    let Some(waiting) = world.get_resource::<Mosaic>().map(|mosaic| mosaic.stream.hung.clone()) else { return };
    let hangs = world.query_filtered::<Entity, (With<Made>, Without<ActorPart>, Or<(With<ChildOf>, With<HangsFrom>)>)>().iter(world).collect::<Vec<_>>();
    for entity in hangs.into_iter().filter(|entity| !waiting.contains(entity)) {
        // What was made during play is in the save as well, with all that hangs from it.
        let hook = hook_of(world, entity).filter(|hook| !ObjectId(hook.object).is_made());
        let mut entity = world.entity_mut(entity);
        match hook {
            Some(hook) => {
                entity.insert(hook);
            }
            None => {
                entity.remove::<HangsFrom>();
            }
        }
    }
}

/// A saved world was opened. Returns what hung from objects of the level that are not there yet.
pub(super) fn wait(world: &mut World) -> Vec<Entity> {
    let hung: Vec<(Entity, HangsFrom)> = world.query::<(Entity, &HangsFrom)>().iter(world).map(|(entity, hook)| (entity, *hook)).collect();
    for (entity, hook) in &hung {
        world.entity_mut(*entity).remove::<ChildOf>();
        put_at(world, *entity, hook.at);
    }
    let mut waiting = hung.into_iter().map(|(entity, _)| entity).collect();
    hang_back(world, &mut waiting);
    waiting
}
