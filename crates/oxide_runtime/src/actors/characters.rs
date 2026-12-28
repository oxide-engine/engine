//! The character of a level, for the players after the first: the level has one, and each of
//! the others gets another like it, as it was when the level (or Play) began.

use super::{ACTOR, Actor, ActorChange, ActorState, methods, value};
use crate::scene;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;
use bevy::reflect::{PartialReflect, ReflectRef};
use bevy::world_serialization::{DynamicEntity, DynamicWorld};
use oxide_gameplay::flow::MatchScoped;
use oxide_gameplay::prelude::{PlayerActorSpawner, PlayerPawn, game_running};

const LEFT_OUT: &[&str] = &[ACTOR, scene::CHILD_OF, scene::CHILDREN, "bevy_transform::components::transform::Transform"];

/// The components that a level gives to an instance besides those of its actor, as a level
/// writes them.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct AddedInLevel {
    pub components: String,
    /// The objects of the level that they name.
    #[entities]
    pub named: Vec<NamedInText>,
}

/// An entity in a text, where nothing would follow it from one machine to the other.
#[derive(Reflect, Clone, Debug, PartialEq)]
pub struct NamedInText {
    pub bits: u64,
    pub entity: Entity,
}

impl bevy::ecs::entity::MapEntities for AddedInLevel {
    fn map_entities<M: EntityMapper>(&mut self, mapper: &mut M) {
        self.named.map_entities(mapper);
    }
}

impl bevy::ecs::entity::MapEntities for NamedInText {
    fn map_entities<M: EntityMapper>(&mut self, mapper: &mut M) {
        self.entity = mapper.get_mapped(self.entity);
    }
}

/// On a character of the level: how the level has it. What it is like now is of who plays it.
#[derive(Component, Clone)]
struct AsPlaced {
    name: Option<Name>,
    actor: String,
    changes: Vec<ActorChange>,
    added: AddedInLevel,
}

type NewCharacters = (With<PlayerPawn>, With<Actor>, With<ActorState>, Without<MatchScoped>, Without<AsPlaced>);

pub(super) fn plugin(app: &mut App) {
    app.register_type::<AddedInLevel>()
        .add_systems(PreUpdate, (remember.run_if(game_running.and_then(any_with_component::<PlayerPawn>)), forget.run_if(not(game_running))))
        .insert_resource(
            PlayerActorSpawner::new(|commands, actor, at| commands.spawn((Name::new(methods::label(actor).to_owned()), Actor::new(actor), at)).id()).like(|commands, like, at| {
                let made = commands.spawn(at).id();
                commands.queue(move |world: &mut World| make_like(world, made, like));
                made
            }),
        );
}

/// The characters of the level as they are now. Called when a level is read, before a saved
/// world changes it, and when Play begins in the editor.
pub(crate) fn remember(world: &mut World) {
    let new: Vec<Entity> = world.query_filtered::<Entity, NewCharacters>().iter(world).collect();
    for entity in new {
        match as_placed(world, entity) {
            Ok(placed) => {
                world.entity_mut(entity).insert(placed);
            }
            Err(err) => warn!("the character of the level cannot be copied for the other players: {err}"),
        }
    }
}

fn forget(placed: Query<Entity, With<AsPlaced>>, mut commands: Commands) {
    for entity in &placed {
        commands.entity(entity).try_remove::<AsPlaced>();
    }
}

fn as_placed(world: &mut World, entity: Entity) -> Result<AsPlaced, String> {
    let (text, _) = scene::serialize_entities(world, vec![entity], &EntityHashSet::from_iter([entity]))?;
    let mut scene = scene::deserialize(world, &text)?;
    let components = std::mem::take(&mut scene.entities.first_mut().ok_or("it is not written in a level")?.components);
    let actor = components.iter().find(|component| component.reflect_type_path() == ACTOR).and_then(|component| Actor::from_reflect(&**component)).ok_or("it is not an actor")?;
    let name = world.get::<Name>(entity).cloned();
    let components: Vec<_> = components.into_iter().filter(|component| !LEFT_OUT.contains(&component.reflect_type_path())).collect();
    let mut named = Vec::new();
    components.iter().for_each(|component| entities_in(&**component, &mut named));
    named.sort();
    named.dedup();
    let named = named.into_iter().map(|entity| NamedInText { bits: entity.to_bits(), entity }).collect();
    let registry = world.resource::<AppTypeRegistry>().read();
    let scene = DynamicWorld { entities: vec![DynamicEntity { entity, components }], ..default() };
    let components = scene.serialize(&registry).map_err(|err| err.to_string())?;
    Ok(AsPlaced { name, actor: actor.actor, changes: actor.changes, added: AddedInLevel { components, named } })
}

fn entities_in(value: &dyn PartialReflect, out: &mut Vec<Entity>) {
    if let Some(entity) = value.try_downcast_ref::<Entity>() {
        out.push(*entity);
        return;
    }
    match value.reflect_ref() {
        ReflectRef::Struct(value) => (0..value.field_len()).filter_map(|i| value.field_at(i)).for_each(|field| entities_in(field, out)),
        ReflectRef::TupleStruct(value) => (0..value.field_len()).filter_map(|i| value.field(i)).for_each(|field| entities_in(field, out)),
        ReflectRef::Tuple(value) => (0..value.field_len()).filter_map(|i| value.field(i)).for_each(|field| entities_in(field, out)),
        ReflectRef::Enum(value) => (0..value.field_len()).filter_map(|i| value.field_at(i)).for_each(|field| entities_in(field, out)),
        ReflectRef::List(value) => value.iter().for_each(|item| entities_in(item, out)),
        ReflectRef::Array(value) => value.iter().for_each(|item| entities_in(item, out)),
        _ => {}
    }
}

/// Puts on `entity` what the level added. Before its [`Actor`]: what is there already wins over
/// what the actor says.
pub(crate) fn add(world: &mut World, entity: Entity, added: &AddedInLevel) -> Result<(), String> {
    let mut scene = scene::deserialize(world, &added.components)?;
    let named: EntityHashMap<Entity> = added.named.iter().filter_map(|named| Some((Entity::try_from_bits(named.bits)?, named.entity))).collect();
    let Some(written) = scene.entities.first_mut() else { return Ok(()) };
    written.components.iter_mut().for_each(|component| value::map_entities(&mut **component, &named));
    // The entities are the right ones already.
    let mut map: EntityHashMap<Entity> = added.named.iter().map(|named| (named.entity, named.entity)).collect();
    map.insert(written.entity, entity);
    scene.write_to_world(world, &mut map).map_err(|err| err.to_string())
}

fn make_like(world: &mut World, made: Entity, like: Entity) {
    let placed = match world.get::<AsPlaced>(like).cloned() {
        Some(placed) => Ok(placed),
        None if world.get::<Actor>(like).is_some() => as_placed(world, like),
        None => {
            warn!("the character of the level is not an actor: only one player can have it. A Player Start with an actor gives one to everybody");
            world.despawn(made);
            return;
        }
    };
    let placed = match placed {
        Ok(placed) => placed,
        Err(err) => {
            error!("the character of the level cannot be copied for another player: {err}");
            world.despawn(made);
            return;
        }
    };
    if world.get_entity(made).is_err() {
        return;
    }
    if let Err(err) = add(world, made, &placed.added) {
        warn!("another player does not get what the level adds to the character: {err}");
    }
    world.entity_mut(made).insert((placed.name.unwrap_or_else(|| Name::new("Player")), placed.added, Actor { actor: placed.actor, changes: placed.changes }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(remember).initialize(&mut world);
        IntoSystem::into_system(forget).initialize(&mut world);
    }
}
