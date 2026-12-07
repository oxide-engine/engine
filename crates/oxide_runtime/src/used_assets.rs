//! Gli asset che un'entità usa attraverso i suoi handle: modello, mesh,
//! materiali, texture messi dal codice del gioco. Con la reflection, quindi
//! anche nei componenti del gioco. L'editor li mostra in Details e li trova nel
//! Content Browser. `oxide.level.assets` fa lo stesso per tutto il livello,
//! con in più i testi che sembrano percorsi (lo script di un `TarsiaScript`),
//! per il Reference Viewer.

use bevy::asset::ReflectHandle;
use bevy::prelude::*;
use bevy::reflect::{PartialReflect, ReflectRef, TypeRegistry};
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

/// I testi dei componenti che hanno la forma di un percorso di file
/// (`ai/hunter.ox`, `Mannequin.glb#Scene0`), senza etichetta.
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

/// I percorsi nel Content, senza l'etichetta interna (`#Mesh0`) né la versione
/// di una ricarica (`@2/`).
pub fn used_by(world: &World, entity: Entity) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let Ok(entity) = world.get_entity(entity) else { return found };
    // Il modello di una scena glTF: il suo handle non passa dalla reflection.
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

/// Profondità oltre la quale un valore non si guarda più.
const DEPTH: usize = 6;
/// Elementi di una lista da guardare: basta a capire che cosa usa.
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

#[cfg(test)]
mod tests {
    use super::*;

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
