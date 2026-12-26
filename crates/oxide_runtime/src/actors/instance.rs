//! The instances of the actors in the world.

use super::definition::{self, Definition, ROOT};
use super::{Actor, ActorChange, ActorDocument, ActorLibrary, ActorPart, ActorReady, ActorState, value};
use crate::scene;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::ecs::entity_disabling::Disabled;
use bevy::ecs::query::Allow;
use bevy::prelude::*;
use bevy::reflect::PartialReflect;
use bevy::world_serialization::{DynamicEntity, DynamicWorld};
use oxide_remote::AssetPart;
use oxide_remote::editor::EditorState;
use std::collections::HashMap;
use std::sync::Arc;

const TRANSFORM: &str = "bevy_transform::components::transform::Transform";
const VISIBILITY: &str = "bevy_camera::visibility::Visibility";
const NAME: &str = "bevy_ecs::name::Name";

/// Puts an instance of `actor` in the world, with all its objects.
pub fn spawn_actor(world: &mut World, actor: &str, transform: Transform) -> Result<Entity, String> {
    spawn_as(world, actor, transform, false)
}

/// `asleep`: as an object of an actor open in its window.
pub(crate) fn spawn_as(world: &mut World, actor: &str, transform: Transform, asleep: bool) -> Result<Entity, String> {
    let definition = definition::get(world, actor)?;
    let mut root = world.spawn_empty();
    if asleep {
        root.insert(Disabled);
    }
    let root = root.insert((Actor::new(actor), transform)).id();
    bring(world, root, &definition, None, &[])?;
    Ok(root)
}

fn is_waiting(actor: &Actor, state: Option<&ActorState>) -> bool {
    !actor.actor.is_empty() && (!actor.changes.is_empty() || state.is_none_or(|state| state.actor != actor.actor))
}

pub(crate) fn any_waiting(actors: Query<(&Actor, Option<&ActorState>), Changed<Actor>>) -> bool {
    actors.iter().any(|(actor, state)| is_waiting(actor, state))
}

/// The instances whose objects are not in the world yet get them.
pub(crate) fn spawn_waiting(world: &mut World) {
    let waiting: Vec<Entity> = world
        .query_filtered::<(Entity, &Actor, Option<&ActorState>), Allow<Disabled>>()
        .iter(world)
        .filter(|(_, actor, state)| is_waiting(actor, *state))
        .map(|(entity, ..)| entity)
        .collect();
    for root in waiting {
        if let Err(err) = make(world, root) {
            let name = world.get::<Name>(root).map(|name| name.as_str().to_owned()).unwrap_or_default();
            error!("{name}: {err}");
        }
    }
}

pub(crate) fn make(world: &mut World, root: Entity) -> Result<(), String> {
    let Some(actor) = world.get::<Actor>(root).cloned() else { return Ok(()) };
    let new = definition::get(world, &actor.actor)?;
    let old = match world.get::<ActorState>(root).cloned() {
        Some(state) => world.resource::<ActorLibrary>().definitions.get(&state.actor).cloned(),
        None => None,
    };
    bring(world, root, &new, old.as_deref(), &actor.changes)
}

/// The entity of each object of an instance.
pub(crate) fn objects(world: &World, root: Entity) -> HashMap<String, Entity> {
    let mut out = HashMap::from([(ROOT.to_owned(), root)]);
    let mut stack: Vec<Entity> = vec![root];
    while let Some(entity) = stack.pop() {
        for child in world.get::<Children>(entity).into_iter().flat_map(|children| children.iter()) {
            if let Some(part) = world.get::<ActorPart>(child).filter(|part| part.instance == root) {
                out.insert(part.object.clone(), child);
            }
            stack.push(child);
        }
    }
    out
}

/// Makes the instance `root` what `new` says, with `changes` on top. `old` is what it was
/// made from, if it already has its objects: those that are in both keep their entity.
pub(crate) fn bring(world: &mut World, root: Entity, new: &Definition, old: Option<&Definition>, changes: &[ActorChange]) -> Result<(), String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut wanted = definition::copy(&new.scene, &registry);
    definition::with_assets(world, |assets| definition::apply(new, &mut wanted, changes, None, &registry, assets));

    let here = objects(world, root);
    let disabled = world.get::<Disabled>(root).is_some();
    let mut born = EntityHashSet::default();
    let mut map: EntityHashMap<Entity> = EntityHashMap::default();
    for object in &new.objects {
        let entity = here.get(&object.key).copied().unwrap_or_else(|| {
            let mut entity = world.spawn((AssetPart { instance: root }, ActorPart { instance: root, object: object.key.clone() }));
            if disabled {
                entity.insert(Disabled);
            }
            born.insert(entity.id());
            entity.id()
        });
        map.insert(object.entity, entity);
    }

    // The hierarchy first: components that look for their parent find it.
    for object in new.objects.iter().skip(1) {
        let (entity, parent) = (map[&object.entity], object.parent.map_or(root, |parent| map[&parent]));
        if world.get::<ChildOf>(entity).map(ChildOf::parent) != Some(parent) {
            world.entity_mut(entity).insert(ChildOf(parent));
        }
    }

    // What was there because of the old actor and the new one does not have.
    if let Some(old) = old {
        for (index, object) in old.objects.iter().enumerate() {
            let Some(&entity) = here.get(&object.key) else { continue };
            let Some(place) = new.objects.iter().position(|other| other.key == object.key) else { continue };
            for component in old.components(index) {
                let path = component.reflect_type_path();
                if !wanted.entities[place].components.iter().any(|other| other.reflect_type_path() == path) {
                    remove(world, entity, path, &registry);
                }
            }
        }
        for (key, entity) in &here {
            if key != ROOT && new.object(key).is_none() && world.get_entity(*entity).is_ok() {
                world.entity_mut(*entity).despawn();
            }
        }
    }

    let mut scene = DynamicWorld::default();
    for (index, entity) in wanted.entities.into_iter().enumerate() {
        let target = map[&entity.entity];
        let mut components = Vec::new();
        for component in entity.components {
            // A piece that was there before its actor came from the server of a match, with
            // what it is like there: as for the root, what it has wins.
            let arrived = index != 0 && old.is_none() && !born.contains(&target);
            if arrived && has(world, target, component.reflect_type_path(), &registry) {
                continue;
            }
            let Some(component) = to_write(world, target, component, index == 0, old.map(|old| (old, new.objects[index].key.as_str())), &map, &registry) else { continue };
            components.push(component);
        }
        if !components.is_empty() {
            scene.entities.push(DynamicEntity { entity: entity.entity, components });
        }
    }
    scene.write_to_world_with(world, &mut map, &registry).map_err(|err| format!("{}: {err}", new.actor))?;

    // References to objects of the level.
    for change in changes {
        let (Some(entity), Some(object)) = (change.entity, new.object(&change.object)) else { continue };
        let Some(reflect) = registry.get_with_type_path(&change.component).and_then(|r| r.data::<ReflectComponent>()) else { continue };
        if let Some(mut component) = reflect.reflect_mut(world.entity_mut(map[&object.entity]))
            && let Err(err) = value::write_entity(component.as_partial_reflect_mut(), &change.field, entity)
        {
            warn!("{}: {err}", new.actor);
        }
    }
    drop(registry);

    let mut entity = world.entity_mut(root);
    entity.insert(ActorState { actor: new.actor.clone(), version: new.version });
    if let Some(mut actor) = entity.get_mut::<Actor>()
        && !actor.changes.is_empty()
    {
        actor.changes.clear();
    }

    // The objects that were not there, the innermost first: an actor finds the ones inside it ready.
    let hooks: Vec<_> = {
        let library = world.resource::<ActorLibrary>();
        let hook = |actor: &str| library.code.get(actor).and_then(|code| code.info.on_spawn.clone());
        let inside = new.objects.iter().skip(1).filter(|object| born.contains(&map[&object.entity]));
        let mut hooks: Vec<_> = inside.filter_map(|object| Some((map[&object.entity], hook(object.actor.as_ref()?)))).rev().collect();
        if old.is_none() {
            let mut next = Some(new.actor.clone());
            let mut own = Vec::new();
            while let Some(actor) = next {
                own.extend(hook(&actor));
                next = library.definitions.get(&actor).and_then(|definition| definition.base.clone());
            }
            hooks.extend(own.into_iter().rev().map(|hook| (root, Some(hook))));
        }
        hooks
    };
    for (entity, hook) in hooks {
        if let (Some(hook), Ok(mut entity)) = (hook, world.get_entity_mut(entity)) {
            hook(&mut entity);
        }
    }
    if old.is_none() && !disabled {
        for object in new.objects.iter().skip(1).rev().filter(|object| object.actor.is_some()) {
            world.trigger(ActorReady { entity: map[&object.entity] });
        }
        world.trigger(ActorReady { entity: root });
    }
    world.flush();
    Ok(())
}

fn has(world: &World, entity: Entity, path: &str, registry: &bevy::reflect::TypeRegistry) -> bool {
    registry.get_with_type_path(path).and_then(|r| r.data::<ReflectComponent>()).is_some_and(|reflect| reflect.contains(world.entity(entity)))
}

/// The component to write on an object, if there is something to write.
fn to_write(
    world: &World,
    entity: Entity,
    component: Box<dyn PartialReflect>,
    root: bool,
    old: Option<(&Definition, &str)>,
    map: &EntityHashMap<Entity>,
    registry: &bevy::reflect::TypeRegistry,
) -> Option<Box<dyn PartialReflect>> {
    let reflect = registry.get_with_type_path(component.reflect_type_path()).and_then(|r| r.data::<ReflectComponent>());
    let live = reflect.and_then(|reflect| reflect.reflect(world.entity(entity)));
    let Some(live) = live else { return Some(component) };
    let live = live.as_partial_reflect();
    if root {
        let before = |path: &str| old.and_then(|(old, _)| old.components(0).iter().find(|c| c.reflect_type_path() == path));
        if let (Some(place), Some(mut base)) = (live.try_downcast_ref::<Transform>(), Transform::from_reflect(&*component)) {
            // It has the scale of the old actor: it takes that of the new one.
            let had = before(TRANSFORM).and_then(|before| Transform::from_reflect(&**before)).map(|before| before.scale);
            let follows = had.is_some_and(|had| had == place.scale);
            base = if follows { place.with_scale(base.scale) } else if had.is_some() { *place } else { definition::placed(*place, base) };
            return (base != *place).then(|| Box::new(base) as Box<dyn PartialReflect>);
        }
        if let (Some(shown), Some(base)) = (live.try_downcast_ref::<Visibility>(), Visibility::from_reflect(&*component)) {
            let had = before(VISIBILITY).and_then(|before| Visibility::from_reflect(&**before));
            let follows = had.map_or(*shown == Visibility::Inherited, |had| had == *shown);
            return (follows && base != *shown).then(|| Box::new(base) as Box<dyn PartialReflect>);
        }
        // Its name is its own, and so is what was put on the entity with `Actor`.
        if component.represents::<Name>() || old.is_none() {
            return None;
        }
    }
    (!value::same(&*component, live, map, registry)).then_some(component)
}

fn remove(world: &mut World, entity: Entity, path: &str, registry: &bevy::reflect::TypeRegistry) {
    if let Some(reflect) = registry.get_with_type_path(path).and_then(|r| r.data::<ReflectComponent>())
        && let Ok(mut entity) = world.get_entity_mut(entity)
    {
        reflect.remove(&mut entity);
    }
}

/// The definition an instance was made from.
pub(crate) fn definition_of(world: &World, root: Entity) -> Option<Arc<Definition>> {
    let state = world.get::<ActorState>(root)?;
    world.get_resource::<ActorLibrary>()?.definitions.get(&state.actor).filter(|definition| definition.version == state.version).cloned()
}

/// What the instance `root` changes of its actor.
pub fn changes(world: &World, root: Entity) -> Vec<ActorChange> {
    definition_of(world, root).map(|definition| compare(world, root, &definition)).unwrap_or_default()
}

/// Handles that the renderer replaces with its own (Facet, displacement):
/// a difference there was not made by the user.
fn is_taken_over(component: &dyn PartialReflect) -> bool {
    component.represents::<Mesh3d>() || component.represents::<MeshMaterial3d<StandardMaterial>>()
}

/// An effect that names a `.oxfx` copies its definition from the file: what
/// differs there is what the file says.
fn is_copied(live: &dyn PartialReflect, field: &str) -> bool {
    live.reflect_type_path() == "oxide_render::vfx::ParticleEffect"
        && field.starts_with(".definition")
        && live.reflect_ref().as_struct().is_ok_and(|effect| effect.field("effect").and_then(|file| file.try_downcast_ref::<String>()).is_some_and(|file| !file.trim().is_empty()))
}

pub(crate) fn compare(world: &World, root: Entity, definition: &Definition) -> Vec<ActorChange> {
    let registry = world.resource::<AppTypeRegistry>().read();
    let here = objects(world, root);
    let map: EntityHashMap<Entity> = definition.objects.iter().filter_map(|object| Some((object.entity, *here.get(&object.key)?))).collect();
    let mut out = Vec::new();
    for (index, object) in definition.objects.iter().enumerate() {
        // Not in the world any more (the game took it away): the level cannot do that.
        let Some(&entity) = here.get(&object.key) else { continue };
        for base in definition.components(index) {
            let path = base.reflect_type_path();
            if is_taken_over(&**base) || base.represents::<Actor>() || base.represents::<ActorState>() {
                continue;
            }
            let change = ActorChange { object: object.key.clone(), component: path.to_owned(), ..default() };
            let Some(reflect) = registry.get_with_type_path(path).and_then(|r| r.data::<ReflectComponent>()) else { continue };
            let Some(live) = reflect.reflect(world.entity(entity)) else {
                out.push(ActorChange { removed: true, ..change });
                continue;
            };
            let live = live.as_partial_reflect();
            if index == 0 && [NAME, TRANSFORM, VISIBILITY].contains(&path) {
                out.extend(changed_root(&**base, live, change, &registry));
                continue;
            }
            for difference in value::differences(&**base, live, &map, &registry).into_iter().filter(|difference| !is_copied(live, &difference.field)) {
                out.push(ActorChange {
                    field: difference.field,
                    removed: difference.value.is_none() && difference.entity.is_none(),
                    value: difference.value.unwrap_or_default(),
                    entity: difference.entity,
                    ..change.clone()
                });
            }
        }
    }
    out
}

/// The scale and the visibility of an instance are written as they are, and what
/// they are without changing anything (1, inherited) means "as in the actor". An
/// instance that wants exactly that, and its actor does not, needs a change.
fn changed_root(base: &dyn PartialReflect, live: &dyn PartialReflect, change: ActorChange, registry: &bevy::reflect::TypeRegistry) -> Option<ActorChange> {
    if let (Some(base), Some(live)) = (Transform::from_reflect(base), live.try_downcast_ref::<Transform>()) {
        return (live.scale == Vec3::ONE && base.scale != Vec3::ONE)
            .then(|| ActorChange { field: ".scale".to_owned(), value: value::to_text(&live.scale, registry).unwrap_or_default(), ..change });
    }
    if let (Some(base), Some(live)) = (Visibility::from_reflect(base), live.try_downcast_ref::<Visibility>()) {
        return (*live == Visibility::Inherited && base != Visibility::Inherited)
            .then(|| ActorChange { value: value::to_text(live, registry).unwrap_or_default(), ..change });
    }
    None
}

/// How an instance is written in a level (and in a copy, and in another actor).
pub(crate) struct Saved {
    pub actor: Actor,
    /// The components that come from the actor: they are not written.
    pub from_actor: Vec<String>,
    /// It has the scale of its actor.
    pub scale: bool,
    pub visibility: bool,
}

/// The instances among `entities` that have their objects. One that is still waiting for
/// them, or whose actor cannot be read, is written as it is.
pub(crate) fn saved(world: &World, entities: &[Entity]) -> EntityHashMap<Saved> {
    let mut out = EntityHashMap::default();
    for &entity in entities {
        let (Some(actor), Some(definition)) = (world.get::<Actor>(entity), definition_of(world, entity)) else { continue };
        let base = definition.components(0);
        let from_actor = base.iter().map(|c| c.reflect_type_path()).filter(|path| ![NAME, TRANSFORM, VISIBILITY].contains(path)).map(str::to_owned).collect();
        let scale = definition::find::<Transform>(base).is_some_and(|base| world.get::<Transform>(entity).is_some_and(|live| live.scale == base.scale));
        let visibility = definition::find::<Visibility>(base).is_some_and(|base| world.get::<Visibility>(entity) == Some(&base));
        let actor = Actor { actor: actor.actor.clone(), changes: compare(world, entity, &definition) };
        out.insert(entity, Saved { actor, from_actor, scale, visibility });
    }
    out
}

/// The files that changed while playing reach their instances.
pub(crate) fn changed_while_playing(world: &mut World) {
    for (path, text) in std::mem::take(&mut world.get_resource_or_init::<ActorLibrary>().waiting) {
        changed(world, &path, text);
    }
}

/// The file `path` has a new text (`None`: read it again). Returns how many instances changed.
pub fn changed(world: &mut World, path: &str, text: Option<String>) -> usize {
    if world.get_resource::<EditorState>().is_some_and(|state| state.playing) {
        let mut library = world.get_resource_or_init::<ActorLibrary>();
        library.waiting.retain(|(other, _)| other != path);
        library.waiting.push((path.to_owned(), text));
        return 0;
    }
    let before = world.get_resource_or_init::<ActorLibrary>().texts.remove(path);
    if let Some(text) = text.clone().or_else(|| before.clone().filter(|_| world.get_resource::<crate::assets::ProjectAssets>().is_none())) {
        world.resource_mut::<ActorLibrary>().texts.insert(path.to_owned(), text);
    }
    let library = world.resource::<ActorLibrary>();
    let concerns = |definition: &Definition| definition.actor == path || definition.uses.contains(path);
    let old: HashMap<String, Arc<Definition>> =
        library.definitions.iter().filter(|(_, definition)| concerns(definition)).map(|(name, definition)| (name.clone(), definition.clone())).collect();
    let mut roots = Vec::new();
    // An object of an instance that is itself one follows the outer one.
    let mut instances = world.query_filtered::<(Entity, &Actor, Option<&ActorState>), (Without<ActorPart>, Allow<Disabled>)>();
    for (entity, actor, state) in instances.iter(world) {
        match state {
            Some(state) if old.contains_key(&state.actor) => roots.push((entity, Some(state.actor.clone()))),
            // It was waiting for this file.
            None if actor.actor == path => roots.push((entity, None)),
            _ => {}
        }
    }
    let changes: Vec<Vec<ActorChange>> =
        roots.iter().map(|(root, actor)| actor.as_ref().map(|actor| compare(world, *root, &old[actor])).unwrap_or_default()).collect();
    world.resource_mut::<ActorLibrary>().definitions.retain(|name, _| !old.contains_key(name));
    let mut count = 0;
    for ((root, actor), changes) in roots.into_iter().zip(changes) {
        // One made again may have taken away another that was inside it.
        if world.get_entity(root).is_err() {
            continue;
        }
        let done = match &actor {
            Some(actor) => definition::get(world, actor).and_then(|new| bring(world, root, &new, Some(&old[actor]), &changes)),
            None => make(world, root),
        };
        match done {
            Ok(()) => count += 1,
            Err(err) => {
                error!("{path}: {err}");
                // The instances stay as they were, and go on being compared with what they were made from.
                world.resource_mut::<ActorLibrary>().definitions.extend(old.iter().map(|(name, definition)| (name.clone(), definition.clone())));
                break;
            }
        }
    }
    count
}

/// The instance becomes ordinary objects. The ones inside it stay instances.
pub(crate) fn unpack(world: &mut World, root: Entity) {
    let parts = objects(world, root);
    world.entity_mut(root).remove::<(Actor, ActorState)>();
    let mut inside: Vec<(String, Entity)> = parts.iter().filter(|(_, entity)| world.get::<Actor>(**entity).is_some()).map(|(key, entity)| (key.clone(), *entity)).collect();
    // The outermost: what is deeper belongs to it.
    inside.sort_by_key(|(key, _)| key.len());
    for (key, entity) in &parts {
        if key == ROOT {
            continue;
        }
        let holder = inside.iter().find_map(|(holder, instance)| Some((*instance, key.strip_prefix(holder.as_str())?.strip_prefix('/')?.to_owned())));
        let mut entity = world.entity_mut(*entity);
        match holder {
            Some((instance, object)) => {
                entity.insert((AssetPart { instance }, ActorPart { instance, object }));
            }
            None => {
                entity.remove::<(AssetPart, ActorPart)>();
            }
        }
    }
}

/// The instance a piece belongs to, however deep, or the entity itself.
pub fn owner(world: &World, entity: Entity) -> Entity {
    let mut entity = entity;
    while let Some(part) = world.get::<AssetPart>(entity) {
        entity = part.instance;
    }
    entity
}

/// `entity` and what hangs from it become objects of the actor `parent` is in, open in its window.
pub(crate) fn adopt(world: &mut World, entity: Entity, parent: Entity) {
    world.entity_mut(entity).insert(ChildOf(parent));
    let mut stack = vec![entity];
    while let Some(entity) = stack.pop() {
        stack.extend(world.get::<Children>(entity).into_iter().flat_map(|children| children.iter()));
        world.entity_mut(entity).insert(Disabled);
    }
}

/// Where an object is in the actor whose window it is in. Transforms are not propagated to
/// disabled entities.
pub(crate) fn place_of(world: &World, entity: Entity) -> GlobalTransform {
    let mut place = GlobalTransform::IDENTITY;
    let mut current = Some(entity);
    while let Some(entity) = current {
        let root = world.get::<ActorDocument>(entity).is_some();
        let local = world.get::<Transform>(entity).copied().unwrap_or_default();
        place = GlobalTransform::from(if root { Transform::from_scale(local.scale) } else { local }) * place;
        current = if root { None } else { world.get::<ChildOf>(entity).map(ChildOf::parent) };
    }
    place
}

/// Which components of a level's entity are left out, and how the others are written.
pub(crate) fn write_saved(entity: &mut DynamicEntity, saved: &Saved) {
    entity.components.retain(|component| {
        let path = component.reflect_type_path();
        path != scene::CHILDREN && path != super::ACTOR && !saved.from_actor.iter().any(|from| from == path)
    });
    for component in &mut entity.components {
        if saved.scale && let Some(transform) = definition::value_of::<Transform>(&**component) {
            *component = Box::new(transform.with_scale(Vec3::ONE));
        } else if saved.visibility && component.represents::<Visibility>() {
            *component = Box::new(Visibility::Inherited);
        }
    }
    entity.components.push(Box::new(saved.actor.clone()));
}
