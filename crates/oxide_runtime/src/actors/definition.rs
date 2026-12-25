//! What an actor is made of: its objects as data, with the actors inside it
//! already opened, ready to be put in the world or compared with an instance.

use super::{Actor, ActorChange, ActorClass, ActorLibrary, ActorObject, ActorState, CodeActor, value};
use crate::scene;
use bevy::asset::LoadFromPath;
use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;
use bevy::reflect::{PartialReflect, TypeRegistry};
use bevy::world_serialization::{DynamicEntity, DynamicWorld, DynamicWorldBuilder};
use oxide_protocol::actors::is_actor_file;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// The key of the root among the objects of an actor.
pub const ROOT: &str = "";

/// An object of an actor.
#[derive(Clone, Debug, PartialEq)]
pub struct DefinedObject {
    /// As [`ActorChange::object`].
    pub key: String,
    /// Its id in [`Definition::scene`].
    pub entity: Entity,
    pub parent: Option<Entity>,
    /// It belongs to an actor inside this one, or to the one this is a variant of.
    pub inside: bool,
    /// The actor it is an instance of.
    pub actor: Option<String>,
}

/// An actor, opened.
pub struct Definition {
    pub actor: String,
    /// Another number for every reading: instances made from an older one are out of date.
    pub version: u64,
    pub class: ActorClass,
    /// The actor it is a variant of.
    pub base: Option<String>,
    /// Parents before children, the root first.
    pub objects: Vec<DefinedObject>,
    /// The components of the objects, in the same order; the hierarchy is in `objects`.
    pub scene: DynamicWorld,
    /// The actors it is made with, however deep.
    pub uses: BTreeSet<String>,
}

impl Definition {
    pub fn object(&self, key: &str) -> Option<&DefinedObject> {
        self.objects.iter().find(|object| object.key == key)
    }

    pub(crate) fn components(&self, index: usize) -> &[Box<dyn PartialReflect>] {
        &self.scene.entities[index].components
    }
}

/// The actor called `actor`, read (or built) the first time it is asked for.
pub fn get(world: &mut World, actor: &str) -> Result<Arc<Definition>, String> {
    open(world, actor, &mut Vec::new())
}

fn open(world: &mut World, actor: &str, inside: &mut Vec<String>) -> Result<Arc<Definition>, String> {
    if inside.iter().any(|other| other == actor) {
        return Err(format!("{} contains itself", inside.join(" > ")));
    }
    if let Some(definition) = world.get_resource_or_init::<ActorLibrary>().definitions.get(actor) {
        return Ok(definition.clone());
    }
    inside.push(actor.to_owned());
    let definition = read(world, actor).and_then(|scene| build(world, actor, scene, inside));
    inside.pop();
    let definition = Arc::new(definition?);
    world.resource_mut::<ActorLibrary>().definitions.insert(actor.to_owned(), definition.clone());
    Ok(definition)
}

/// Assets have a new path: the actors read so far name them by it, as the levels do. Without
/// this their instances would seem to have changed those values, or to come from nowhere.
pub(crate) fn follow_moves(world: &mut World, moved: &[(String, String)]) {
    let to = |path: &String| moved.iter().find(|(from, _)| from == path).map_or_else(|| path.clone(), |(_, to)| to.clone());
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let server = world.get_resource::<AssetServer>().cloned();
    let imported = world.contains_resource::<crate::assets::ProjectAssets>();
    let mut library = world.get_resource_or_init::<ActorLibrary>();
    if imported {
        library.texts.retain(|path, _| !moved.iter().any(|(from, _)| from == path));
    }
    library.texts = std::mem::take(&mut library.texts).into_iter().map(|(path, text)| (to(&path), text)).collect();
    library.waiting.iter_mut().for_each(|(path, _)| *path = to(path));
    for (path, mut definition) in std::mem::take(&mut library.definitions) {
        // Nobody holds one for longer than a comparison.
        if let Some(definition) = Arc::get_mut(&mut definition) {
            definition.actor = to(&definition.actor);
            definition.base = definition.base.as_ref().map(to);
            definition.uses = definition.uses.iter().map(to).collect();
            definition.objects.iter_mut().for_each(|object| object.actor = object.actor.as_ref().map(to));
            for component in definition.scene.entities.iter_mut().flat_map(|entity| &mut entity.components) {
                crate::used_assets::rename(&mut **component, &registry, server.as_ref(), 0, moved);
            }
        }
        library.definitions.insert(to(&path), definition);
    }
}

/// The text of an actor's file: the one just saved, or the imported one.
pub(crate) fn text(world: &World, path: &str) -> Result<String, String> {
    if let Some(text) = world.get_resource::<ActorLibrary>().and_then(|library| library.texts.get(path)) {
        return Ok(text.clone());
    }
    let assets = world.get_resource::<crate::assets::ProjectAssets>().ok_or_else(|| format!("there is no actor {path}"))?;
    if !assets.contains(path) {
        return Err(format!("there is no actor {path} in the project"));
    }
    String::from_utf8(assets.read(path).map_err(|err| format!("{err:#}"))?).map_err(|err| format!("{path}: {err}"))
}

/// Whether the text of `actor` can be opened, without keeping what comes out.
pub(crate) fn reads(world: &mut World, actor: &str) -> Result<(), String> {
    let raw = read(world, actor)?;
    build(world, actor, raw, &mut vec![actor.to_owned()]).map(|_| ())
}

fn read(world: &mut World, actor: &str) -> Result<DynamicWorld, String> {
    if let Some(code) = world.resource::<ActorLibrary>().code.get(actor).cloned() {
        return Ok(build_code(world, &code));
    }
    if !is_actor_file(actor) {
        return Err(format!("no actor is called {actor}"));
    }
    let text = text(world, actor)?;
    scene::deserialize(world, &text).map_err(|err| format!("{actor}: {err}"))
}

/// Runs the declaration in a world of its own: what comes out is data, like a file.
fn build_code(world: &World, code: &CodeActor) -> DynamicWorld {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let mut scratch = World::new();
    scratch.insert_resource(registry.clone());
    if let Some(server) = world.get_resource::<AssetServer>() {
        scratch.insert_resource(server.clone());
    }
    let name = code.info.name.rsplit('/').next().unwrap_or(&code.info.name).to_owned();
    let root = scratch.spawn((Name::new(name), Transform::default(), Visibility::default())).id();
    (code.build)(&mut scratch.entity_mut(root));
    scratch.flush();
    let registry = registry.read();
    let mut entities = Vec::new();
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        entities.push(entity);
        stack.extend(scratch.get::<Children>(entity).into_iter().flat_map(|children| children.iter().rev()));
    }
    let mut lost = BTreeSet::new();
    for &entity in &entities {
        let ids: Vec<_> = scratch.entity(entity).archetype().iter_components().collect();
        // What another component brings with it comes with that one in the instances too.
        let brought: BTreeSet<_> = ids.iter().filter_map(|id| scratch.components().get_info(*id)).flat_map(|info| info.required_components().iter_ids()).collect();
        for id in ids {
            let Some(info) = scratch.components().get_info(id).filter(|_| !brought.contains(&id)) else { continue };
            let reflected = info.type_id().is_some_and(|id| registry.get_type_data::<ReflectComponent>(id).is_some());
            let name = info.name().to_string();
            if !reflected && !name.starts_with("bevy_") {
                lost.insert(name);
            }
        }
    }
    if !lost.is_empty() {
        let lost: Vec<String> = lost.into_iter().collect();
        warn!("actor {}: its instances do not get {}, which cannot be reflected (use ActorInfo::on_spawn)", code.info.name, lost.join(", "));
    }
    DynamicWorldBuilder::from_world(&scratch, &registry).deny_all_resources().extract_entities(entities.into_iter()).build()
}

/// The component of a type, in a list of them.
pub(crate) fn find<T: Component + TypePath + FromReflect>(components: &[Box<dyn PartialReflect>]) -> Option<T> {
    components.iter().find_map(|component| value_of(&**component))
}

/// The component, if it is of this type. `from_reflect` alone does not tell: a type with
/// defaults is made from any struct.
pub(crate) fn value_of<T: Component + TypePath + FromReflect>(component: &dyn PartialReflect) -> Option<T> {
    component.represents::<T>().then(|| T::from_reflect(component)).flatten()
}

pub(crate) fn put<T: Component + Reflect + TypePath>(components: &mut Vec<Box<dyn PartialReflect>>, value: T) {
    components.retain(|component| !component.represents::<T>());
    components.push(Box::new(value));
}

/// The parents before the children, and the children in their order.
pub(crate) fn in_order(scene: &DynamicWorld) -> Result<Vec<(Entity, Option<Entity>)>, String> {
    let parents: EntityHashMap<Option<Entity>> = scene.entities.iter().map(|e| (e.entity, crate::play::parent_of(e))).collect();
    let mut children: EntityHashMap<Vec<Entity>> = EntityHashMap::default();
    for entity in &scene.entities {
        if let Some(listed) = entity.components.iter().find_map(|c| c.try_downcast_ref::<Children>()) {
            let mine = listed.iter().filter(|child| parents.get(child).copied().flatten() == Some(entity.entity));
            children.insert(entity.entity, mine.collect());
        }
    }
    let mut roots = Vec::new();
    // Without a list of children they are in the order of the file.
    for entity in scene.entities.iter().map(|e| e.entity) {
        match parents[&entity].filter(|parent| parents.contains_key(parent)) {
            Some(parent) => {
                let siblings = children.entry(parent).or_default();
                if !siblings.contains(&entity) {
                    siblings.push(entity);
                }
            }
            None => roots.push(entity),
        }
    }
    let [root] = roots[..] else {
        return Err(format!("an actor has one object at the top, this has {}", roots.len()));
    };
    let mut out = Vec::with_capacity(parents.len());
    let mut stack = vec![(root, None)];
    while let Some((entity, parent)) = stack.pop() {
        out.push((entity, parent));
        stack.extend(children.get(&entity).into_iter().flatten().rev().map(|child| (*child, Some(entity))));
    }
    if out.len() != parents.len() {
        return Err("some objects are the parents of each other".to_owned());
    }
    Ok(out)
}

/// A number for the objects that do not have one (written by hand, declared
/// in code): from the names on the way to it, so it is the same at every reading.
fn number(path: &str, taken: &mut BTreeSet<u32>) -> u32 {
    let mut id = path.bytes().fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)).max(1);
    while !taken.insert(id) {
        id = id.wrapping_add(1).max(1);
    }
    id
}

/// Gives a number to the objects below the root that do not have one of their own.
pub(crate) fn number_objects(scene: &mut DynamicWorld) -> Result<Vec<(Entity, Option<Entity>)>, String> {
    let order = in_order(scene)?;
    let place: EntityHashMap<usize> = scene.entities.iter().enumerate().map(|(index, entity)| (entity.entity, index)).collect();
    let mut taken: BTreeSet<u32> = scene.entities.iter().filter_map(|e| find::<ActorObject>(&e.components)).map(|object| object.id).collect();
    let mut used = BTreeSet::from([0]);
    let mut names: EntityHashMap<String> = EntityHashMap::default();
    let mut same_names: HashMap<String, usize> = HashMap::new();
    for (entity, parent) in &order {
        let components = &mut scene.entities[place[entity]].components;
        let name = find::<Name>(components).map(|name| name.as_str().to_owned()).unwrap_or_default();
        let path = parent.map_or_else(String::new, |parent| format!("{}/{name}", names[&parent]));
        let count = same_names.entry(path.clone()).or_default();
        *count += 1;
        let path = if *count == 1 { path } else { format!("{path}#{}", *count - 1) };
        names.insert(*entity, path.clone());
        // Two objects with the same number (a file merged by hand): the second gets another.
        if parent.is_some() && !find::<ActorObject>(components).is_some_and(|object| used.insert(object.id)) {
            put(components, ActorObject { id: number(&path, &mut taken) });
        }
    }
    Ok(order)
}

/// The key of an object of an actor that is itself the object `holder`.
pub(super) fn join(holder: &str, key: &str) -> String {
    match (holder.is_empty(), key.is_empty()) {
        (true, _) => key.to_owned(),
        (_, true) => holder.to_owned(),
        _ => format!("{holder}/{key}"),
    }
}

fn build(world: &mut World, actor: &str, mut raw: DynamicWorld, inside: &mut Vec<String>) -> Result<Definition, String> {
    let order = number_objects(&mut raw).map_err(|err| format!("{actor}: {err}"))?;
    let mut raw: EntityHashMap<DynamicEntity> = raw.entities.into_iter().map(|entity| (entity.entity, entity)).collect();
    // Entity ids of the definition: only their being different matters.
    let mut next = 0;
    let mut new_id = || {
        next += 1;
        Entity::from_raw_u32(next).expect("a small number")
    };
    let ids: EntityHashMap<Entity> = order.iter().map(|(entity, _)| (*entity, new_id())).collect();

    let mut keys: EntityHashMap<String> = EntityHashMap::default();
    let mut definition = Definition {
        actor: actor.to_owned(),
        version: 0,
        class: ActorClass::default(),
        base: None,
        objects: Vec::new(),
        scene: DynamicWorld::default(),
        uses: BTreeSet::new(),
    };
    for (entity, parent) in &order {
        let components = std::mem::take(&mut raw.get_mut(entity).expect("in the order").components);
        let root = parent.is_none();
        let key = if root { ROOT.to_owned() } else { find::<ActorObject>(&components).map(|object| object.id.to_string()).unwrap_or_default() };
        keys.insert(*entity, key.clone());
        if root && let Some(class) = find::<ActorClass>(&components) {
            definition.class = class;
        }
        let holder = find::<Actor>(&components);
        let mut components: Vec<Box<dyn PartialReflect>> = components.into_iter().filter(|component| belongs(&**component)).collect();
        for component in &mut components {
            value::map_entities(&mut **component, &ids);
        }
        let id = ids[entity];
        let object = DefinedObject {
            key: key.clone(),
            entity: id,
            parent: parent.map(|parent| ids[&parent]),
            inside: false,
            actor: holder.as_ref().map(|holder| holder.actor.clone()),
        };
        let Some(holder) = holder else {
            definition.objects.push(object);
            definition.scene.entities.push(DynamicEntity { entity: id, components });
            continue;
        };

        // An actor inside this one (or, on the root, the one it is a variant of).
        let inner = open(world, &holder.actor, inside)?;
        definition.uses.insert(holder.actor.clone());
        definition.uses.extend(inner.uses.iter().cloned());
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let mut copy = copy(&inner.scene, &registry);
        with_assets(world, |assets| apply(&inner, &mut copy, &holder.changes, Some(&ids), &registry, assets));
        let inner_ids: EntityHashMap<Entity> =
            inner.objects.iter().map(|object| (object.entity, if object.key == ROOT { id } else { new_id() })).collect();
        for entity in &mut copy.entities {
            for component in &mut entity.components {
                value::map_entities(&mut **component, &inner_ids);
            }
        }
        let mut parts = copy.entities.into_iter();
        let base = parts.next().map(|root| root.components).unwrap_or_default();
        merge_root(&mut components, base);
        if root {
            definition.base = Some(holder.actor.clone());
            let base = &inner.class;
            let class = &mut definition.class;
            for (mine, theirs) in [(&mut class.icon, &base.icon), (&mut class.category, &base.category), (&mut class.description, &base.description)] {
                if mine.is_empty() {
                    mine.clone_from(theirs);
                }
            }
        } else {
            put(&mut components, Actor::new(holder.actor.clone()));
            put(&mut components, ActorState { actor: holder.actor.clone(), version: inner.version });
        }
        definition.objects.push(DefinedObject { actor: object.actor.filter(|_| !root), ..object });
        definition.scene.entities.push(DynamicEntity { entity: id, components });
        for (object, part) in inner.objects.iter().skip(1).zip(parts) {
            let entity = inner_ids[&object.entity];
            definition.objects.push(DefinedObject {
                key: join(&key, &object.key),
                entity,
                parent: object.parent.map(|parent| inner_ids[&parent]),
                inside: true,
                actor: object.actor.clone(),
            });
            definition.scene.entities.push(DynamicEntity { entity, components: part.components });
        }
    }
    let mut library = world.resource_mut::<ActorLibrary>();
    library.versions += 1;
    definition.version = library.versions;
    Ok(definition)
}

/// What of an object in a file reaches the instances.
fn belongs(component: &dyn PartialReflect) -> bool {
    let path = component.reflect_type_path();
    let own = [scene::CHILD_OF, scene::CHILDREN, crate::folders::FOLDER_TYPE, super::ACTOR].contains(&path)
        || component.represents::<ActorObject>()
        || component.represents::<ActorClass>();
    !own && (scene::is_authoring(path) || scene::comes_from_file(component))
}

/// The components of an actor's root below those of who uses it, which win.
/// The scale and the visibility are the actor's unless they were changed.
pub(crate) fn merge_root(components: &mut Vec<Box<dyn PartialReflect>>, base: Vec<Box<dyn PartialReflect>>) {
    for theirs in base {
        let Some(mine) = components.iter().position(|component| component.reflect_type_path() == theirs.reflect_type_path()) else {
            components.push(theirs);
            continue;
        };
        let mine = &mut components[mine];
        if let (Some(place), Some(base)) = (value_of(&**mine), value_of(&*theirs)) {
            *mine = Box::new(placed(place, base));
        } else if let (Some(Visibility::Inherited), Some(base)) = (value_of(&**mine), value_of::<Visibility>(&*theirs)) {
            *mine = Box::new(base);
        }
    }
}

/// Where an instance is, with the scale of its actor if it does not have its own.
pub(crate) fn placed(place: Transform, base: Transform) -> Transform {
    if place.scale == Vec3::ONE { place.with_scale(base.scale) } else { place }
}

pub(crate) fn copy(scene: &DynamicWorld, registry: &TypeRegistry) -> DynamicWorld {
    let entities = scene.entities.iter().map(|entity| DynamicEntity {
        entity: entity.entity,
        components: entity.components.iter().filter_map(|component| value::clone_value(&**component, registry)).collect(),
    });
    DynamicWorld { resources: Vec::new(), entities: entities.collect() }
}

/// Puts the changes in `scene`, a copy of the one of `definition`. `entities` maps
/// the entities the changes name; without it those changes are left out.
pub(crate) fn apply(
    definition: &Definition,
    scene: &mut DynamicWorld,
    changes: &[ActorChange],
    entities: Option<&EntityHashMap<Entity>>,
    registry: &TypeRegistry,
    assets: &mut dyn LoadFromPath,
) {
    for change in changes {
        // The object is not in the actor any more, or the component is not: nothing to change.
        let Some(index) = definition.objects.iter().position(|object| object.key == change.object) else { continue };
        let components = &mut scene.entities[index].components;
        let Some(place) = components.iter().position(|component| component.reflect_type_path() == change.component) else { continue };
        if change.removed && change.field.is_empty() {
            components.remove(place);
            continue;
        }
        let target = &mut *components[place];
        let done = match (change.entity, entities) {
            (Some(entity), Some(map)) => value::write_entity(target, &change.field, map.get(&entity).copied().unwrap_or(entity)),
            (Some(_), None) => Ok(()),
            (None, _) => value::write(target, &change.field, (!change.removed).then_some(change.value.as_str()), registry, assets),
        };
        if let Err(err) = done {
            warn!("{}: the change of {}{} is lost: {err}", definition.actor, change.component, change.field);
        }
    }
}

/// Without an `AssetServer` (tests) a value with an asset cannot be read back.
pub(crate) fn with_assets<R>(world: &World, run: impl FnOnce(&mut dyn LoadFromPath) -> R) -> R {
    match world.get_resource::<AssetServer>().cloned() {
        Some(mut server) => run(&mut server),
        None => run(&mut scene::NoAssets),
    }
}
