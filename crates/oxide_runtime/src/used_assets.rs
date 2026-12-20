//! The assets that an entity uses through its handles: model, meshes,
//! materials, textures set by the game code. Through reflection, so
//! also in the game's components. The editor shows them in Details and finds them in the
//! Content Browser. `oxide.level.assets` does the same for the whole level,
//! with in addition the texts that look like paths (the script of a `TarsiaScript`),
//! for the Reference Viewer.

use bevy::asset::ReflectHandle;
use bevy::prelude::*;
use bevy::reflect::{PartialReflect, ReflectMut, ReflectRef, TypeRegistry};
use bevy::remote::BrpResult;
use bevy::world_serialization::WorldAssetRoot;
use oxide_protocol::editing::{EntityAssets, EntityId, LevelAssets, LevelEntityAssets, methods};
use oxide_remote::{AssetPart, EditorOnly, OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;
use std::collections::BTreeSet;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin.with_method(methods::ENTITY_ASSETS, assets_method).with_method(methods::LEVEL_ASSETS, level_method)
}

fn level_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut entities = Vec::new();
    let mut query = world.query_filtered::<(Entity, &Name), (With<Transform>, Without<EditorOnly>, Without<AssetPart>)>();
    let named: Vec<(Entity, String)> = query.iter(world).map(|(entity, name)| (entity, name.as_str().to_owned())).collect();
    for (entity, name) in named {
        let mut assets = used_by(world, entity);
        assets.extend(paths_in(world, entity));
        if !assets.is_empty() {
            entities.push(LevelEntityAssets { entity: entity.to_bits(), name, assets: assets.into_iter().collect() });
        }
    }
    entities.sort_by_key(|entry| entry.entity);
    serde_json::to_value(LevelAssets { entities }).map_err(|err| internal_error(err.to_string()))
}

/// The texts of components that have the shape of a file path
/// (`ai/hunter.ox`, `Mannequin.glb#Scene0`), without a label.
pub fn paths_in(world: &World, entity: Entity) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let Ok(entity) = world.get_entity(entity) else { return found };
    let registry = world.resource::<AppTypeRegistry>().read();
    for id in entity.archetype().iter_components() {
        let Some(type_id) = world.components().get_info(id).and_then(|info| info.type_id()) else { continue };
        let Some(reflect) = registry.get_type_data::<ReflectComponent>(type_id) else { continue };
        if let Some(value) = reflect.reflect(entity) {
            strings(value.as_partial_reflect(), 0, &mut found);
        }
    }
    found
}

fn looks_like_path(text: &str) -> bool {
    let text = text.split('#').next().unwrap_or(text);
    text.len() < 260
        && !text.contains(char::is_whitespace)
        && text.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && (1..=10).contains(&ext.len()) && ext.starts_with(|c: char| c.is_ascii_alphabetic()) && ext.chars().all(|c| c.is_ascii_alphanumeric()))
}

fn strings(value: &dyn PartialReflect, depth: usize, found: &mut BTreeSet<String>) {
    if let Some(text) = value.try_downcast_ref::<String>() {
        if looks_like_path(text) {
            add(Some(text.split('#').next().unwrap_or(text).to_owned()), found);
        }
        return;
    }
    if depth >= DEPTH {
        return;
    }
    let mut next = |value: &dyn PartialReflect| strings(value, depth + 1, found);
    match value.reflect_ref() {
        ReflectRef::Struct(value) => (0..value.field_len()).filter_map(|index| value.field_at(index)).for_each(&mut next),
        ReflectRef::TupleStruct(value) => (0..value.field_len()).filter_map(|index| value.field(index)).for_each(&mut next),
        ReflectRef::Tuple(value) => (0..value.field_len()).filter_map(|index| value.field(index)).for_each(&mut next),
        ReflectRef::Enum(value) => (0..value.field_len()).filter_map(|index| value.field_at(index)).for_each(&mut next),
        ReflectRef::List(value) => value.iter().take(ITEMS).for_each(&mut next),
        ReflectRef::Array(value) => value.iter().take(ITEMS).for_each(&mut next),
        ReflectRef::Map(value) => value.iter().take(ITEMS).for_each(|(_, value)| next(value)),
        _ => {}
    }
}

fn assets_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityId = parse_params(params)?;
    let entity = Entity::try_from_bits(request.entity).ok_or_else(|| invalid_params("not an entity"))?;
    let assets = used_by(world, entity).into_iter().collect();
    serde_json::to_value(EntityAssets { assets }).map_err(|err| internal_error(err.to_string()))
}

/// The paths in the Content, without the internal label (`#Mesh0`) nor the version
/// of a reload (`@2/`).
pub fn used_by(world: &World, entity: Entity) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let Ok(entity) = world.get_entity(entity) else { return found };
    // The model of a glTF scene: its handle does not go through reflection.
    if let Some(root) = entity.get::<WorldAssetRoot>() {
        add(root.0.path().map(|path| path.path().to_string_lossy().into_owned()), &mut found);
    }
    let registry = world.resource::<AppTypeRegistry>().read();
    for id in entity.archetype().iter_components() {
        let Some(type_id) = world.components().get_info(id).and_then(|info| info.type_id()) else { continue };
        let Some(reflect) = registry.get_type_data::<ReflectComponent>(type_id) else { continue };
        if let Some(value) = reflect.reflect(entity) {
            walk(value.as_partial_reflect(), &registry, 0, &mut found);
        }
    }
    found
}

fn add(path: Option<String>, found: &mut BTreeSet<String>) {
    let Some(path) = path else { return };
    let path = path.replace('\\', "/");
    let path = match path.strip_prefix('@').and_then(|rest| rest.split_once('/')) {
        Some((version, logical)) if version.parse::<u64>().is_ok() => logical.to_owned(),
        _ => path,
    };
    found.insert(path);
}

/// Depth beyond which a value is no longer looked at.
const DEPTH: usize = 6;
/// Elements of a list to look at: enough to understand what it uses.
const ITEMS: usize = 64;

fn walk(value: &dyn PartialReflect, registry: &TypeRegistry, depth: usize, found: &mut BTreeSet<String>) {
    if let Some(value) = value.try_as_reflect()
        && let Some(handle) = registry.get_type_data::<ReflectHandle>(value.as_any().type_id())
    {
        let path = handle.downcast_handle_untyped(value.as_any()).and_then(|handle| handle.path().map(|path| path.path().to_string_lossy().into_owned()));
        return add(path, found);
    }
    if depth >= DEPTH {
        return;
    }
    let mut next = |value: &dyn PartialReflect| walk(value, registry, depth + 1, found);
    match value.reflect_ref() {
        ReflectRef::Struct(value) => (0..value.field_len()).filter_map(|index| value.field_at(index)).for_each(&mut next),
        ReflectRef::TupleStruct(value) => (0..value.field_len()).filter_map(|index| value.field(index)).for_each(&mut next),
        ReflectRef::Tuple(value) => (0..value.field_len()).filter_map(|index| value.field(index)).for_each(&mut next),
        ReflectRef::Enum(value) => (0..value.field_len()).filter_map(|index| value.field_at(index)).for_each(&mut next),
        ReflectRef::List(value) => value.iter().take(ITEMS).for_each(&mut next),
        ReflectRef::Array(value) => value.iter().take(ITEMS).for_each(&mut next),
        ReflectRef::Map(value) => value.iter().take(ITEMS).for_each(|(_, value)| next(value)),
        _ => {}
    }
}

/// `path` after the moves, if one concerns it: the label (`#Scene0`) stays.
fn moved_path(path: &str, moved: &[(String, String)]) -> Option<String> {
    let (file, label) = path.split_once('#').map_or((path, None), |(file, label)| (file, Some(label)));
    let (_, to) = moved.iter().find(|(from, _)| from == file)?;
    Some(label.map_or_else(|| to.clone(), |label| format!("{to}#{label}")))
}

/// The level names the moved assets by their new path: in the text of the
/// components and in their handles. Only the components that name one are
/// touched, so the others do not look changed. Returns how many entities did.
pub(crate) fn follow_moves(world: &mut World, moved: &[(String, String)]) -> usize {
    if moved.is_empty() {
        return 0;
    }
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let server = world.get_resource::<AssetServer>().cloned();
    let entities: Vec<Entity> = world.query_filtered::<Entity, Without<EditorOnly>>().iter(world).collect();
    let mut count = 0;
    for entity in entities {
        // What is inside a glTF is made again by its instance.
        let server = server.as_ref().filter(|_| world.get::<AssetPart>(entity).is_none());
        let found: Vec<&ReflectComponent> = {
            let entity = world.entity(entity);
            entity
                .archetype()
                .iter_components()
                .filter_map(|id| world.components().get_info(id).filter(|info| info.mutable())?.type_id())
                .filter_map(|id| registry.get_type_data::<ReflectComponent>(id))
                .filter(|reflect| reflect.reflect(entity).is_some_and(|value| names_moved(value.as_partial_reflect(), &registry, server, 0, moved)))
                .collect()
        };
        count += usize::from(!found.is_empty());
        for reflect in found {
            if let Some(mut value) = reflect.reflect_mut(world.entity_mut(entity)) {
                rename(value.as_partial_reflect_mut(), &registry, server, 0, moved);
            }
        }
    }
    count
}

/// The new handle for a handle to a moved asset.
fn moved_handle(value: &dyn PartialReflect, registry: &TypeRegistry, server: &AssetServer, moved: &[(String, String)]) -> Option<Box<dyn Reflect>> {
    let value = value.try_as_reflect()?;
    let data = registry.get_type_data::<ReflectHandle>(value.as_any().type_id())?;
    let path = data.downcast_handle_untyped(value.as_any())?.path()?.to_string();
    let mut logical = BTreeSet::new();
    add(Some(path), &mut logical);
    let to = moved_path(&logical.pop_first()?, moved)?;
    Some(data.typed(server.load_builder().load_erased(data.asset_type_id(), to)))
}

fn names_moved(value: &dyn PartialReflect, registry: &TypeRegistry, server: Option<&AssetServer>, depth: usize, moved: &[(String, String)]) -> bool {
    if let Some(text) = value.try_downcast_ref::<String>() {
        return moved_path(text, moved).is_some();
    }
    if server.is_some_and(|server| moved_handle(value, registry, server, moved).is_some()) {
        return true;
    }
    if depth >= DEPTH {
        return false;
    }
    let next = |value: &dyn PartialReflect| names_moved(value, registry, server, depth + 1, moved);
    match value.reflect_ref() {
        ReflectRef::Struct(value) => (0..value.field_len()).filter_map(|index| value.field_at(index)).any(next),
        ReflectRef::TupleStruct(value) => (0..value.field_len()).filter_map(|index| value.field(index)).any(next),
        ReflectRef::Tuple(value) => (0..value.field_len()).filter_map(|index| value.field(index)).any(next),
        ReflectRef::Enum(value) => (0..value.field_len()).filter_map(|index| value.field_at(index)).any(next),
        ReflectRef::List(value) => value.iter().any(next),
        ReflectRef::Array(value) => value.iter().any(next),
        ReflectRef::Map(value) => value.iter().any(|(_, value)| next(value)),
        _ => false,
    }
}

/// Puts the new paths in a value (a component, or its copy in a snapshot).
pub(crate) fn rename(value: &mut dyn PartialReflect, registry: &TypeRegistry, server: Option<&AssetServer>, depth: usize, moved: &[(String, String)]) {
    if let Some(text) = value.try_downcast_mut::<String>() {
        if let Some(to) = moved_path(text, moved) {
            *text = to;
        }
        return;
    }
    if let Some(handle) = server.and_then(|server| moved_handle(value, registry, server, moved)) {
        value.apply(handle.as_partial_reflect());
        return;
    }
    if depth >= DEPTH {
        return;
    }
    let next = |value: &mut dyn PartialReflect| rename(value, registry, server, depth + 1, moved);
    match value.reflect_mut() {
        ReflectMut::Struct(value) => (0..value.field_len()).for_each(|index| value.field_at_mut(index).into_iter().for_each(next)),
        ReflectMut::TupleStruct(value) => (0..value.field_len()).for_each(|index| value.field_mut(index).into_iter().for_each(next)),
        ReflectMut::Tuple(value) => (0..value.field_len()).for_each(|index| value.field_mut(index).into_iter().for_each(next)),
        ReflectMut::Enum(value) => (0..value.field_len()).for_each(|index| value.field_at_mut(index).into_iter().for_each(next)),
        ReflectMut::List(value) => (0..value.len()).for_each(|index| value.get_mut(index).into_iter().for_each(next)),
        ReflectMut::Array(value) => (0..value.len()).for_each(|index| value.get_mut(index).into_iter().for_each(next)),
        ReflectMut::Map(value) => {
            let keys: Vec<_> = value.iter().filter_map(|(key, _)| key.reflect_clone().ok()).collect();
            for key in keys {
                value.get_mut(key.as_partial_reflect()).into_iter().for_each(next);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Component, Reflect, Default, PartialEq, Debug)]
    #[reflect(Component)]
    struct Paint {
        material: String,
        slots: Vec<(String, f32)>,
        other: Option<String>,
    }

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    struct Untouched {
        path: String,
    }

    #[derive(Resource, Default)]
    struct Changes(usize, usize);

    #[test]
    fn a_renamed_asset_keeps_its_users_in_the_level() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Image>().register_asset_reflect::<Image>();
        app.register_type::<Paint>().register_type::<Untouched>().register_type::<Skin>().init_resource::<Changes>();
        app.add_systems(Update, |paint: Query<(), Changed<Paint>>, other: Query<(), Changed<Untouched>>, mut changes: ResMut<Changes>| {
            *changes = Changes(paint.iter().count(), other.iter().count());
        });
        let server = app.world().resource::<AssetServer>().clone();
        let entity = app
            .world_mut()
            .spawn((
                Paint {
                    material: "materials/old.oxmat".into(),
                    slots: vec![("models/a.glb#Scene0".into(), 1.0), ("materials/older.oxmat".into(), 2.0)],
                    other: Some("materials/old.oxmat".into()),
                },
                Untouched { path: "materials/else.oxmat".into() },
                Skin { layers: vec![Some(server.load("@2/textures/face.png")), Some(server.load("textures/eyes.png"))] },
            ))
            .id();
        app.update();
        app.update();
        let moved = [("materials/old.oxmat", "materials/new.oxmat"), ("models/a.glb", "props/b.glb"), ("textures/face.png", "textures/head.png")]
            .map(|(from, to)| (from.to_owned(), to.to_owned()));
        assert_eq!(follow_moves(app.world_mut(), &moved), 1);
        assert_eq!(
            app.world().get::<Paint>(entity).unwrap(),
            &Paint {
                material: "materials/new.oxmat".into(),
                slots: vec![("props/b.glb#Scene0".into(), 1.0), ("materials/older.oxmat".into(), 2.0)],
                other: Some("materials/new.oxmat".into()),
            }
        );
        let found: Vec<_> = used_by(app.world(), entity).into_iter().collect();
        assert_eq!(found, ["textures/eyes.png", "textures/head.png"]);
        app.update();
        let changes = app.world().resource::<Changes>();
        assert_eq!((changes.0, changes.1), (1, 0), "only the components that named a moved asset change");
    }

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    struct Skin {
        layers: Vec<Option<Handle<Image>>>,
    }

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    struct Script {
        script: String,
        label: String,
        nested: Vec<(String, f32)>,
    }

    #[test]
    fn finds_paths_in_component_text() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).register_type::<Script>();
        let script = Script {
            script: "ai/hunter.ox".into(),
            label: "Hello world.".into(),
            nested: vec![("models/a.glb#Scene0".into(), 1.0), ("3.5".into(), 2.0)],
        };
        let entity = app.world_mut().spawn(script).id();
        let found: Vec<_> = paths_in(app.world(), entity).into_iter().collect();
        assert_eq!(found, ["ai/hunter.ox", "models/a.glb"]);
    }

    #[test]
    fn finds_handles_inside_game_components() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Image>().register_asset_reflect::<Image>().register_type::<Skin>();
        let server = app.world().resource::<AssetServer>().clone();
        let skin = Skin { layers: vec![None, Some(server.load("@3/textures/face.png")), Some(server.load("textures/eyes.png"))] };
        let entity = app.world_mut().spawn(skin).id();
        let found: Vec<_> = used_by(app.world(), entity).into_iter().collect();
        assert_eq!(found, ["textures/eyes.png", "textures/face.png"]);
    }
}
