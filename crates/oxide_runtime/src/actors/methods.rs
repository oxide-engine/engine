//! What the editor asks about actors (`oxide_protocol::actors`).

use super::definition::{self, ROOT, find, put};
use super::{Actor, ActorChange, ActorClass, ActorLibrary, ActorObject, ActorPart, ActorState, instance};
use crate::{editing, scene};
use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::world_serialization::{DynamicEntity, DynamicWorld};
use oxide_protocol::actors::{
    ActorEntry, ActorList, ActorText, ActorTree, ActorTreeObject, AppliedActor, ChangedValue, CreateActor, CreatedActor, Replaced, ResetActor, is_actor_file, methods,
};
use oxide_protocol::editing::EntityId;
use oxide_remote::{AssetPart, OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    #[cfg(feature = "render")]
    let plugin = {
        use super::window;
        plugin
            .with_method(methods::OPEN, window::open_method)
            .with_method(methods::SAVE, window::save_method)
            .with_method(methods::CLOSE, window::close_method)
            .with_method(methods::VIEW, window::view_method)
            .with_method(methods::MOVE, window::move_method)
    };
    plugin
        .with_method(methods::LIST, list_method)
        .with_method(methods::CREATE, create_method)
        .with_method(methods::TREE, tree_method)
        .with_method(methods::RESET, reset_method)
        .with_method(methods::APPLY, apply_method)
        .with_method(methods::TEXT, text_method)
        .with_method(methods::UNPACK, unpack_method)
}

fn json(value: impl serde::Serialize) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

fn entity(bits: u64, world: &World) -> Result<Entity, bevy::remote::BrpError> {
    Entity::try_from_bits(bits)
        .filter(|entity| world.get_entity(*entity).is_ok())
        .ok_or_else(|| invalid_params(format!("entity {bits} does not exist")))
}

fn list_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    json(ActorList { actors: list(world) })
}

/// All the actors that can be placed: those declared in code and the files.
pub fn list(world: &mut World) -> Vec<ActorEntry> {
    let library = world.get_resource_or_init::<ActorLibrary>();
    let mut names: BTreeSet<String> = library.code.keys().cloned().collect();
    names.extend(library.texts.keys().cloned());
    if let Some(assets) = world.get_resource::<crate::assets::ProjectAssets>() {
        names.extend(assets.list("").into_iter().filter(|path| is_actor_file(path)));
    }
    let mut entries: Vec<ActorEntry> = names.into_iter().map(|name| entry(world, name)).collect();
    // Those of the project first, then by category.
    entries.sort_by(|a, b| (a.engine, &a.category, &a.label).cmp(&(b.engine, &b.category, &b.label)));
    entries
}

fn entry(world: &mut World, actor: String) -> ActorEntry {
    let definition = definition::get(world, &actor);
    let code = world.resource::<ActorLibrary>().code.get(&actor).cloned();
    let mut entry = ActorEntry { label: label(&actor).to_owned(), actor, ..default() };
    if let Some(code) = code {
        entry.icon = code.info.icon;
        entry.category = code.info.category;
        entry.description = code.info.description;
        entry.engine = code.info.engine;
        entry.source = Some(code.source);
    }
    match definition {
        Ok(definition) => {
            entry.base = definition.base.clone();
            let class = &definition.class;
            for (mine, theirs) in [(&mut entry.icon, &class.icon), (&mut entry.category, &class.category), (&mut entry.description, &class.description)] {
                if mine.is_empty() {
                    mine.clone_from(theirs);
                }
            }
            if entry.icon.is_empty() {
                entry.icon = icon_of(&definition).to_owned();
            }
        }
        Err(err) => entry.error = Some(err),
    }
    entry
}

/// `doors/wooden.oxactor` → `wooden`, `Enemies/Turret` → `Turret`.
pub(crate) fn label(actor: &str) -> &str {
    let file = actor.rsplit('/').next().unwrap_or(actor);
    if is_actor_file(file) { file.rsplit_once('.').map_or(file, |(stem, _)| stem) } else { file }
}

/// What an actor that does not say it looks like: the first of these that is in it, on the
/// root before the other objects.
const ICONS: &[(&str, &str)] = &[
    ("ThirdPersonController", "character"),
    ("FirstPersonController", "character"),
    ("CharacterController", "character"),
    ("Animator", "character"),
    ("CameraRail", "camera"),
    ("Cameraman", "camera"),
    ("Camera3d", "camera"),
    ("ParticleEffect", "effect"),
    ("AudioEmitter", "sound"),
];
/// These say what an actor is only when it has nothing else to see.
const LIGHTS: &[&str] = &["PointLight", "SpotLight", "DirectionalLight"];
const SHAPES: &[&str] = &["Shape", "Mesh3d", "AssetInstance", "GaussianSplat"];

fn icon_of(definition: &definition::Definition) -> &'static str {
    let has = |index: usize, name: &str| definition.components(index).iter().any(|c| c.reflect_type_path().rsplit("::").next() == Some(name));
    if let Some((_, icon)) = ICONS.iter().find(|(name, _)| has(0, name)) {
        return icon;
    }
    let anywhere = |names: &[&str]| (0..definition.objects.len()).any(|index| names.iter().any(|name| has(index, name)));
    let visible = anywhere(SHAPES);
    match () {
        _ if anywhere(LIGHTS) && !visible => "light",
        _ if !visible => ICONS[6..].iter().find(|(name, _)| anywhere(&[name])).map_or("", |(_, icon)| icon),
        _ => "",
    }
}

pub(crate) fn tree_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityId = parse_params(params)?;
    let object = entity(request.entity, world)?;
    #[cfg(feature = "render")]
    let open = super::window::document_of(world, object).map(|root| super::window::tree(world, root));
    #[cfg(not(feature = "render"))]
    let open = None;
    let mut tree = open.unwrap_or_else(|| tree(world, instance::owner(world, object)));
    tree.values = values(world, object);
    json(tree)
}

/// The components of an object as its actor has them.
fn values(world: &World, object: Entity) -> std::collections::BTreeMap<String, Value> {
    let root = instance::owner(world, object);
    let Some(definition) = instance::definition_of(world, root) else { return default() };
    let key = world.get::<ActorPart>(object).map_or(ROOT, |part| part.object.as_str());
    let Some(index) = definition.objects.iter().position(|other| other.key == key) else { return default() };
    let here = instance::objects(world, root);
    let map: EntityHashMap<Entity> = definition.objects.iter().filter_map(|object| Some((object.entity, *here.get(&object.key)?))).collect();
    let registry = world.resource::<AppTypeRegistry>().read();
    let mut out = std::collections::BTreeMap::new();
    for component in definition.components(index) {
        // The name and the place of an instance are its own.
        if index == 0 && component.represents::<Name>() {
            continue;
        }
        let Some(mut value) = super::value::clone_value(&**component, &registry) else { continue };
        if let (0, Some(base), Some(live)) = (index, definition::value_of::<Transform>(&*value), world.get::<Transform>(object)) {
            value = Box::new(live.with_scale(base.scale));
        }
        super::value::map_entities(&mut *value, &map);
        if let Ok(json) = serde_json::to_value(bevy::reflect::serde::TypedReflectSerializer::new(&*value, &registry)) {
            out.insert(component.reflect_type_path().to_owned(), json);
        }
    }
    out
}

/// The objects of an instance, with what it changes of each. For an entity
/// that is not an instance the tree is empty.
pub fn tree(world: &World, root: Entity) -> ActorTree {
    let Some(definition) = instance::definition_of(world, root) else {
        return ActorTree { root: root.to_bits(), ..default() };
    };
    let here = instance::objects(world, root);
    let changes = instance::compare(world, root, &definition);
    let entity_of: EntityHashMap<Entity> = definition.objects.iter().filter_map(|object| Some((object.entity, *here.get(&object.key)?))).collect();
    let mut depths: EntityHashMap<u32> = EntityHashMap::default();
    let mut objects = Vec::new();
    for object in &definition.objects {
        let Some(&entity) = here.get(&object.key) else { continue };
        let depth = object.parent.and_then(|parent| depths.get(&parent)).map_or(0, |depth| depth + 1);
        depths.insert(object.entity, depth);
        objects.push(ActorTreeObject {
            entity: entity.to_bits(),
            key: object.key.clone(),
            name: name_of(world, entity),
            depth,
            parent: object.parent.and_then(|parent| entity_of.get(&parent)).map(|parent| parent.to_bits()),
            components: component_names(world, entity),
            changed: changes
                .iter()
                .filter(|change| change.object == object.key)
                .map(|change| ChangedValue { component: change.component.clone(), field: change.field.clone() })
                .collect(),
            inside: object.inside,
            actor: object.actor.clone(),
        });
    }
    ActorTree { actor: definition.actor.clone(), root: root.to_bits(), objects, ..default() }
}

pub(crate) fn name_of(world: &World, entity: Entity) -> String {
    world.get::<Name>(entity).map_or_else(|| entity.to_string(), |name| name.as_str().to_owned())
}

pub(crate) fn component_names(world: &World, entity: Entity) -> Vec<String> {
    let registry = world.resource::<AppTypeRegistry>().read();
    let entity = world.entity(entity);
    let types = entity.archetype().iter_components().filter_map(|id| world.components().get_info(id)?.type_id());
    types.filter_map(|id| registry.get(id)).map(|r| r.type_info().type_path().to_owned()).filter(|path| scene::is_authoring(path)).collect()
}

fn reset_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ResetActor = parse_params(params)?;
    let object = entity(request.entity, world)?;
    let root = instance::owner(world, object);
    let Some(definition) = instance::definition_of(world, root) else { return Err(invalid_params("not an instance of an actor")) };
    let before = editing::serialize(world, &[root]).map_err(internal_error)?;
    let key = world.get::<ActorPart>(object).map_or(ROOT.to_owned(), |part| part.object.clone());
    let stays = |change: &ActorChange| match &request.component {
        Some(component) => change.object != key || change.component != *component,
        // Of an object, the object; of the instance, everything.
        None => object != root && change.object != key,
    };
    let changes: Vec<ActorChange> = instance::compare(world, root, &definition).into_iter().filter(stays).collect();
    // The components added to the instance go too, with everything else.
    if request.component.is_none() && object == root {
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let mut had: Vec<String> = definition.components(0).iter().map(|c| c.reflect_type_path().to_owned()).collect();
        had.extend([super::ACTOR, "bevy_ecs::name::Name", "bevy_transform::components::transform::Transform", crate::folders::FOLDER_TYPE].map(str::to_owned));
        had.push("bevy_camera::visibility::Visibility".to_owned());
        crate::play::remove_added_components(world, root, &had, &registry);
        let scale = find::<Transform>(definition.components(0)).map_or(Vec3::ONE, |base| base.scale);
        if let Some(mut transform) = world.get_mut::<Transform>(root) {
            transform.scale = scale;
        }
        if let Some(base) = find::<Visibility>(definition.components(0)) {
            world.entity_mut(root).insert(base);
        }
    }
    instance::bring(world, root, &definition, Some(&definition), &changes).map_err(internal_error)?;
    let after = editing::serialize(world, &[root]).map_err(internal_error)?;
    json(Replaced { before, after })
}

fn text_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let ActorText { path, text } = parse_params(params)?;
    json(instance::changed(world, &path, Some(text)))
}

fn apply_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityId = parse_params(params)?;
    let object = entity(request.entity, world)?;
    json(apply(world, object).map_err(invalid_params)?)
}

/// What the instance changes becomes its actor's. With an object of it, only what
/// is changed there. Its place, its size and its name stay its own.
pub fn apply(world: &mut World, object: Entity) -> Result<AppliedActor, String> {
    let root = instance::owner(world, object);
    let definition = instance::definition_of(world, root).ok_or("not an instance of an actor")?;
    let path = definition.actor.clone();
    if !is_actor_file(&path) {
        return Err(format!("{path} is declared in code: make a variant of it to change it"));
    }
    let only = (object != root).then(|| world.get::<ActorPart>(object).map(|part| part.object.clone())).flatten();
    let changes: Vec<ActorChange> = instance::compare(world, root, &definition)
        .into_iter()
        .filter(|change| only.as_ref().is_none_or(|only| *only == change.object))
        .filter(|change| change.object != ROOT || !["Transform", "Visibility", "Name"].contains(&change.component.rsplit("::").next().unwrap_or_default()))
        .collect();
    if changes.is_empty() {
        return Err("nothing is changed here".to_owned());
    }
    let before = definition::text(world, &path)?;
    let mut raw = scene::deserialize(world, &before)?;
    definition::number_objects(&mut raw)?;
    // The objects of the file, by number: the root has none.
    let place: BTreeMap<String, usize> = {
        let key = |entity: &DynamicEntity| crate::play::parent_of(entity).and_then(|_| find::<ActorObject>(&entity.components)).map_or(ROOT.to_owned(), |object| object.id.to_string());
        raw.entities.iter().enumerate().map(|(index, entity)| (key(entity), index)).collect()
    };
    let here: EntityHashMap<String> = instance::objects(world, root).into_iter().map(|(key, entity)| (entity, key)).collect();
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut left = Vec::new();
    for change in changes {
        // An object the change names: one of the file, or it stays with the instance.
        let named = change.entity.map(|entity| here.get(&entity).and_then(|key| place.get(key)).map(|index| raw.entities[*index].entity));
        if named == Some(None) {
            left.push(ChangedValue { component: change.component, field: change.field });
            continue;
        }
        let named = named.flatten();
        let own = place.get(&change.object).copied();
        let component = own.and_then(|index| Some((index, raw.entities[index].components.iter().position(|c| c.reflect_type_path() == change.component)?)));
        if let Some((index, component)) = component {
            let components = &mut raw.entities[index].components;
            if change.removed && change.field.is_empty() {
                components.remove(component);
                // What the actor inside has of it goes too.
                if find::<Actor>(components).is_none() {
                    continue;
                }
            } else {
                let target = &mut *components[component];
                match named {
                    Some(entity) => super::value::write_entity(target, &change.field, entity),
                    None => definition::with_assets(world, |assets| super::value::write(target, &change.field, (!change.removed).then_some(change.value.as_str()), &registry, assets)),
                }
                .map_err(|err| format!("{}{}: {err}", change.component, change.field))?;
                continue;
            }
        }
        // It is of an actor inside this one, or of the one this is a variant of: a change of theirs.
        let (index, inner) = match own {
            Some(index) => (index, ROOT.to_owned()),
            None => match change.object.split_once('/').and_then(|(holder, inner)| Some((*place.get(holder)?, inner.to_owned()))) {
                Some(found) => found,
                None => (place[ROOT], change.object.clone()),
            },
        };
        let components = &mut raw.entities[index].components;
        let mut actor = find::<Actor>(components).ok_or_else(|| format!("{path}: the object {} is not there any more", change.object))?;
        actor.changes.retain(|other| (&other.object, &other.component) != (&inner, &change.component) || !other.field.starts_with(&change.field));
        actor.changes.push(ActorChange { object: inner, entity: named, ..change });
        put(components, actor);
    }
    drop(registry);
    let text = file_text(world, raw)?;
    let replaced = editing::serialize(world, &[root])?;
    // Read before the instances are touched.
    let mut library = world.resource_mut::<ActorLibrary>();
    let old = library.texts.insert(path.clone(), text.clone());
    let opened = definition::reads(world, &path);
    let mut library = world.resource_mut::<ActorLibrary>();
    library.texts.remove(&path);
    library.texts.extend(old.map(|old| (path.clone(), old)));
    opened?;
    instance::changed(world, &path, Some(text.clone()));
    let after = editing::serialize(world, &[root])?;
    Ok(AppliedActor { path, before, text, replaced: Replaced { before: replaced, after }, left })
}

fn unpack_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityId = parse_params(params)?;
    let root = instance::owner(world, entity(request.entity, world)?);
    if world.get::<ActorState>(root).is_none() {
        return Err(invalid_params("not an instance of an actor"));
    }
    let before = editing::serialize(world, &[root]).map_err(internal_error)?;
    instance::unpack(world, root);
    let after = editing::serialize(world, &[root]).map_err(internal_error)?;
    json(Replaced { before, after })
}

fn create_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: CreateActor = parse_params(params)?;
    let entities = request.entities.iter().map(|bits| entity(*bits, world)).collect::<Result<Vec<_>, _>>()?;
    json(create(world, &entities, &request.path).map_err(invalid_params)?)
}

/// The entities become an actor called `path`, and an instance of it takes
/// their place. An instance alone becomes a variant of its actor.
pub fn create(world: &mut World, entities: &[Entity], path: &str) -> Result<CreatedActor, String> {
    if !is_actor_file(path) {
        return Err(format!("{path}: the file of an actor ends with .{}", oxide_protocol::actors::EXTENSION));
    }
    let mut entities: Vec<Entity> = entities.iter().map(|entity| instance::owner(world, *entity)).collect();
    entities.dedup();
    let roots = editing::roots_of(world, &entities);
    if roots.is_empty() {
        return Err("nothing is selected".to_owned());
    }
    // Of an actor open in its window: the new one stays inside it.
    let asleep = world.get::<bevy::ecs::entity_disabling::Disabled>(roots[0]).is_some();
    if asleep && world.get::<ChildOf>(roots[0]).is_none() {
        return Err("an actor cannot be made of all of another one".to_owned());
    }
    let before = editing::serialize(world, &roots)?;
    let single = roots.len() == 1;
    let global = |entity: Entity| if asleep { instance::place_of(world, entity) } else { world.get::<GlobalTransform>(entity).copied().unwrap_or_default() };
    // Several objects hang from a new root, on the ground in the middle of them.
    let parent = world.get::<ChildOf>(roots[0]).map(ChildOf::parent).filter(|_| roots.iter().all(|r| world.get::<ChildOf>(*r).map(ChildOf::parent) == world.get::<ChildOf>(roots[0]).map(ChildOf::parent)));
    let local: Vec<Transform> = roots
        .iter()
        .map(|root| if parent.is_some() || world.get::<ChildOf>(*root).is_none() { world.get::<Transform>(*root).copied().unwrap_or_default() } else { global(*root).compute_transform() })
        .collect();
    let place = if single {
        local[0]
    } else {
        let sum: Vec3 = local.iter().map(|transform| transform.translation).sum();
        let low = local.iter().map(|transform| transform.translation.z).fold(f32::INFINITY, f32::min);
        Transform::from_translation((sum / local.len() as f32).with_z(low))
    };
    let mut scene = scene::deserialize(world, &before.data)?;
    if single {
        if let Some(root) = scene.entities.iter_mut().find(|entity| entity.entity == roots[0]) {
            put(&mut root.components, Transform::from_scale(place.scale));
        }
    } else {
        let top = Entity::from_raw_u32(u32::MAX - 1).expect("not the reserved one");
        for (root, local) in roots.iter().zip(&local) {
            if let Some(root) = scene.entities.iter_mut().find(|entity| entity.entity == *root) {
                put(&mut root.components, Transform { translation: local.translation - place.translation, ..*local });
                put(&mut root.components, ChildOf(top));
            }
        }
        scene.entities.push(DynamicEntity {
            entity: top,
            components: vec![Box::new(Name::new(label(path).to_owned())), Box::new(Transform::default()), Box::new(Visibility::default())],
        });
    }
    let text = file_text(world, scene)?;
    // It is read before anything is taken away from the level.
    let mut library = world.get_resource_or_init::<ActorLibrary>();
    let old = library.texts.insert(path.to_owned(), text.clone());
    if let Err(err) = definition::get(world, path) {
        let mut library = world.resource_mut::<ActorLibrary>();
        library.texts.remove(path);
        library.texts.extend(old.map(|old| (path.to_owned(), old)));
        return Err(err);
    }
    let name = if single { name_of(world, roots[0]) } else { label(path).to_owned() };
    let folder = world.get::<crate::folders::EditorFolder>(roots[0]).cloned();
    for root in &roots {
        if let Ok(entity) = world.get_entity_mut(*root) {
            entity.despawn();
        }
    }
    let new = instance::spawn_as(world, path, place.with_scale(Vec3::ONE), asleep)?;
    let mut entity = world.entity_mut(new);
    entity.insert(Name::new(name));
    if let Some(folder) = folder {
        entity.insert(folder);
    }
    if let Some(parent) = parent {
        entity.insert(ChildOf(parent));
    }
    let after = editing::serialize(world, &[new])?;
    Ok(CreatedActor { text, entity: new.to_bits(), replaced: Replaced { before, after } })
}

/// The text of an actor's file from its objects as a level writes them: each gets
/// its number, and what belongs to a level (the folder of the Outliner) goes.
pub(crate) fn file_text(world: &World, scene: DynamicWorld) -> Result<String, String> {
    let order = definition::in_order(&scene)?;
    let mut entities: EntityHashMap<DynamicEntity> = scene.entities.into_iter().map(|entity| (entity.entity, entity)).collect();
    // In the file an object is called by its number, and is in the place it has in the
    // tree: saving again what did not change gives the same text.
    let own: BTreeSet<u32> = entities.values().filter_map(|entity| find::<ActorObject>(&entity.components)).map(|object| object.id).collect();
    // The root has no number that anyone uses: the first that is free.
    let top = (1..).find(|id| !own.contains(id)).expect("there are many numbers");
    let mut taken = BTreeSet::from([0, top]);
    let mut ids: EntityHashMap<Entity> = EntityHashMap::default();
    let mut numbers = Vec::new();
    for (entity, parent) in &order {
        let id = find::<ActorObject>(&entities[entity].components).map(|object| object.id);
        let id = match parent {
            None => top,
            Some(_) => id.filter(|id| taken.insert(*id)).unwrap_or_else(|| {
                loop {
                    let id = random();
                    if taken.insert(id) {
                        break id;
                    }
                }
            }),
        };
        ids.insert(*entity, Entity::from_bits(u64::from(id)));
        numbers.push(id);
    }
    let mut scene = DynamicWorld::default();
    for ((entity, parent), id) in order.iter().zip(numbers) {
        let mut entity = entities.remove(entity).expect("in the order");
        entity.entity = ids[&entity.entity];
        entity.components.retain(|component| {
            let path = component.reflect_type_path();
            let class = component.represents::<ActorClass>();
            path != crate::folders::FOLDER_TYPE && path != scene::CHILDREN && !component.represents::<ActorObject>() && !(class && parent.is_some())
        });
        for component in &mut entity.components {
            super::value::forget_others(&mut **component, &ids);
            super::value::map_entities(&mut **component, &ids);
        }
        if parent.is_some() {
            put(&mut entity.components, ActorObject { id });
        }
        scene.entities.push(entity);
    }
    let registry = world.resource::<AppTypeRegistry>().read();
    scene.serialize(&registry).map_err(|err| err.to_string())
}

/// Two people that add an object to the same actor do not pick the same number.
pub(super) fn random() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish() as u32
}

/// The instance something new must hang from, and nothing that is only a piece of one.
pub(crate) fn parent_for(world: &World, parent: Entity) -> Entity {
    if world.get::<AssetPart>(parent).is_some() { instance::owner(world, parent) } else { parent }
}

/// `true` if the entity is an instance whose actor could not be read.
#[allow(dead_code)]
pub(crate) fn is_broken(world: &World, entity: Entity) -> bool {
    world.get::<Actor>(entity).is_some() && world.get::<ActorState>(entity).is_none()
}
