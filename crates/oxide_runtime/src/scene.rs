//! Salvataggio e caricamento delle scene.
//!
//! È l'unico punto dell'engine che conosce il formato: un `DynamicWorld` di
//! Bevy (il vecchio `DynamicScene`, rinominato in Bevy 0.20) scritto in RON,
//! con estensione `.scn.ron`. L'editor chiede solo "salva qui" e "carica da
//! qui" attraverso `oxide.scene.save` e `oxide.scene.load`.
//!
//! Cosa entra in una scena: le entità con un `Transform` che non sono
//! dell'editor ([`EditorOnly`]), con i loro componenti riflessi. Di Bevy si
//! salvano solo i componenti che descrivono la scena (vedi
//! [`BEVY_AUTHORING_COMPONENTS`]): il resto si ricostruisce da solo. I
//! componenti che non si possono serializzare (per esempio gli handle di asset
//! creati a runtime) restano fuori e vengono elencati.

use crate::instances::ImportedScene;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;
use bevy::reflect::serde::TypedReflectSerializer;
use bevy::reflect::{PartialReflect, TypeRegistry};
use bevy::remote::BrpResult;
use bevy::world_serialization::serde::WorldDeserializer;
use bevy::world_serialization::{DynamicWorld, DynamicWorldBuilder};
use oxide_protocol::editing::EntityKind;
use oxide_protocol::{SceneLoaded, SceneSaved, ScenePath, methods};
use oxide_remote::editor::EditorCamera;
use oxide_remote::{AssetPart, EditorOnly, OxideRemotePlugin, internal_error, parse_params};
use serde::de::DeserializeSeed;
use serde_json::Value;
use std::path::Path;

/// Estensione dei file di scena.
pub const SCENE_EXTENSION: &str = "scn.ron";

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::SCENE_SAVE, save_method)
        .with_method(methods::SCENE_LOAD, load_method)
        .with_method(methods::SCENE_NEW, new_method)
}

fn save_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ScenePath = parse_params(params)?;
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::save(world).map_err(internal_error)?;
    let saved = save(world, Path::new(&request.path)).map_err(|err| internal_error(format!("{err:#}")))?;
    serde_json::to_value(saved).map_err(|err| internal_error(err.to_string()))
}

fn load_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ScenePath = parse_params(params)?;
    forget_terrains(world);
    let loaded = load(world, Path::new(&request.path)).map_err(|err| internal_error(format!("{err:#}")))?;
    let path = content_path(world, &request.path);
    world.get_resource_or_init::<oxide_remote::CurrentLevel>().changed_to(Some(path));
    serde_json::to_value(loaded).map_err(|err| internal_error(err.to_string()))
}

/// A level file as a Content path (`levels/club.scn.ron`) when it is in the
/// project's Content, otherwise the path as given, with `/`.
pub(crate) fn content_path(world: &World, path: &str) -> String {
    let path = path.replace('\\', "/");
    let content = world
        .get_resource::<crate::assets::ProjectAssets>()
        .and_then(|assets| assets.content_dir().map(|dir| dir.to_string_lossy().replace('\\', "/")));
    match content {
        Some(dir) if path.to_lowercase().starts_with(&format!("{}/", dir.trim_end_matches('/').to_lowercase())) => {
            path[dir.trim_end_matches('/').len() + 1..].to_owned()
        }
        _ => path,
    }
}

fn new_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    forget_terrains(world);
    let entities = new_scene(world);
    world.get_resource_or_init::<oxide_remote::CurrentLevel>().changed_to(None);
    serde_json::to_value(SceneLoaded { entities }).map_err(|err| internal_error(err.to_string()))
}

/// Le modifiche non salvate ai terreni vanno con il livello che si chiude.
fn forget_terrains(_world: &mut World) {
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::forget(_world);
}

/// Al posto della scena corrente, una luce e una camera. Restituisce il numero
/// di entità create.
pub fn new_scene(world: &mut World) -> usize {
    clear(world);
    let light = crate::editing::create(world, EntityKind::DirectionalLight, None);
    world.entity_mut(light).insert((
        DirectionalLight { shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(-4.0, 3.0, 6.0).looking_at(Vec3::ZERO, oxide_axes::UP),
    ));
    let camera = crate::editing::create(world, EntityKind::Camera, None);
    world.entity_mut(camera).insert(Transform::from_xyz(-8.0, 0.0, 2.0).looking_at(Vec3::ZERO, oxide_axes::UP));
    // Work happens around the origin, even if the view was far away.
    for (mut transform, mut camera) in world.query::<(&mut Transform, &mut EditorCamera)>().iter_mut(world) {
        camera.look_from(&mut transform, Transform::from_xyz(-9.0, -5.0, 4.0).looking_at(Vec3::ZERO, oxide_axes::UP));
    }
    2
}

fn clear(world: &mut World) {
    for entity in scene_entities(world) {
        // Le figlie possono essere già sparite con il genitore.
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
}

/// Le entità che appartengono alla scena.
pub(crate) fn scene_entities(world: &mut World) -> Vec<Entity> {
    world
        .query_filtered::<Entity, (With<Transform>, Without<EditorOnly>, Without<AssetPart>)>()
        .iter(world)
        .collect()
}

/// Serializza la scena corrente in RON.
pub fn serialize(world: &mut World) -> Result<(String, SceneSaved), String> {
    let entities = scene_entities(world);
    serialize_entities(world, entities, &EntityHashSet::default())
}

/// Serializza alcune entità (copia, eliminazione con annulla). Alle entità in
/// `detach` si toglie `ChildOf`: sono le radici del gruppo, e il loro
/// genitore non viaggia con loro.
pub fn serialize_entities(
    world: &mut World,
    mut entities: Vec<Entity>,
    detach: &EntityHashSet,
) -> Result<(String, SceneSaved), String> {
    let (reloadable, parts) = crate::instances::reloadable_scenes(world, &entities);
    entities.retain(|entity| !parts.contains(entity));
    // Le mesh create dal codice (`meshes.add(...)`) hanno un handle senza
    // percorso: la scena non le può salvare e al caricamento l'entità resta
    // senza mesh. Si segnalano insieme ai componenti saltati.
    let code_meshes: Vec<String> = entities
        .iter()
        .filter_map(|&entity| {
            let entity = world.get_entity(entity).ok()?;
            let mesh = entity.get::<Mesh3d>()?;
            (mesh.0.path().is_none() && !entity.contains::<crate::primitives::Shape>()).then(|| {
                entity.get::<Name>().map_or_else(|| entity.id().to_string(), |name| name.as_str().to_owned())
            })
        })
        .collect();
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut scene = DynamicWorldBuilder::from_world(world, &registry)
        .deny_all_resources()
        .extract_entities(entities.into_iter())
        .build();

    let mut skipped = Vec::new();
    for entity in &mut scene.entities {
        let root = detach.contains(&entity.entity);
        // I figli di un'istanza di asset sono i pezzi del glTF, che non si
        // salvano: la loro lista punterebbe a entità che non esistono.
        let mut instance = entity.components.iter().any(|component| component.reflect_type_path() == ASSET_INSTANCE);
        if let Some(path) = reloadable.get(&entity.entity) {
            entity.components.retain(|component| !component.represents::<ImportedScene>());
            entity.components.push(Box::new(ImportedScene { path: path.clone() }));
            instance = true;
        }
        entity.components.retain(|component| {
            // I pezzi di un glTF creato dal gioco tengono mesh e materiale.
            if comes_from_file(component.as_ref()) {
                return true;
            }
            if !is_authoring(component.reflect_type_path()) {
                return false;
            }
            if instance && component.reflect_type_path() == CHILDREN {
                return false;
            }
            if root && component.reflect_type_path() == CHILD_OF {
                return false;
            }
            let keep = is_serializable(component.as_ref(), &registry);
            if !keep {
                let name = component.reflect_type_path().to_owned();
                if !skipped.contains(&name) {
                    skipped.push(name);
                }
            }
            keep
        });
    }
    skipped.sort();
    if !code_meshes.is_empty() {
        skipped.push(format!("Mesh3d created by code, use Shape or a Content asset ({})", code_meshes.join(", ")));
    }
    let text = scene.serialize(&registry).map_err(|err| err.to_string())?;
    Ok((
        text,
        SceneSaved {
            entities: scene.entities.len(),
            skipped_components: skipped,
        },
    ))
}

/// Dei componenti di Bevy si salvano solo quelli che descrivono la scena.
/// Gli altri sono stato calcolato (frustum, cascate, entità visibili,
/// parametri di rendering della camera) o arrivano da soli come componenti
/// richiesti: salvarli scriverebbe uno stato vecchio che al caricamento
/// confonde il rendering. I componenti del gioco e dell'engine si salvano tutti.
const BEVY_AUTHORING_COMPONENTS: &[&str] = &[
    "bevy_ecs::name::Name",
    // Entrambi i lati della gerarchia: scrivendo una scena Bevy salta gli
    // hook delle relazioni, quindi `Children` non si ricostruisce da `ChildOf`.
    "bevy_ecs::hierarchy::ChildOf",
    "bevy_ecs::hierarchy::Children",
    "bevy_transform::components::transform::Transform",
    "bevy_camera::visibility::Visibility",
    "bevy_camera::components::Camera3d",
    "bevy_camera::components::Camera2d",
    "bevy_camera::projection::Projection",
    "bevy_render::view::Msaa",
    "bevy_light::directional_light::DirectionalLight",
    "bevy_light::point_light::PointLight",
    "bevy_light::spot_light::SpotLight",
    "bevy_light::cascade::CascadeShadowConfig",
    // Nebbia volumetrica: le scatole di nebbia. La `VolumetricLight` del sole
    // la mettono le impostazioni di rendering (`RenderSettings`), non si salva.
    "bevy_light::volumetric::FogVolume",
];

pub(crate) const CHILD_OF: &str = "bevy_ecs::hierarchy::ChildOf";
pub(crate) const CHILDREN: &str = "bevy_ecs::hierarchy::Children";
const ASSET_INSTANCE: &str = "oxide_runtime::instances::AssetInstance";

pub(crate) fn is_authoring(type_path: &str) -> bool {
    // I componenti interni del motore di fisica si ricostruiscono dai nostri.
    #[cfg(feature = "physics")]
    if oxide_physics::ENGINE_TYPE_PREFIXES.iter().any(|p| type_path.starts_with(p)) {
        return false;
    }
    !type_path.starts_with("bevy_") || BEVY_AUTHORING_COMPONENTS.contains(&type_path)
}

/// Una mesh o un materiale con un percorso (`casa.gltf#Mesh0/Primitive0`): la
/// scena salva il percorso e al caricamento l'handle torna.
fn comes_from_file(component: &dyn PartialReflect) -> bool {
    component.try_downcast_ref::<Mesh3d>().is_some_and(|mesh| mesh.0.path().is_some())
        || component.try_downcast_ref::<MeshMaterial3d<StandardMaterial>>().is_some_and(|material| material.0.path().is_some())
}

fn is_serializable(component: &dyn PartialReflect, registry: &TypeRegistry) -> bool {
    ron::to_string(&TypedReflectSerializer::new(component, registry)).is_ok()
}

pub fn save(world: &mut World, path: &Path) -> Result<SceneSaved, String> {
    let (text, saved) = serialize(world)?;
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    std::fs::write(path, text).map_err(|err| format!("{}: {err}", path.display()))?;
    info!("scene saved to {} ({} entities)", path.display(), saved.entities);
    Ok(saved)
}

/// Legge una scena da testo RON.
pub fn deserialize(world: &World, text: &str) -> Result<DynamicWorld, String> {
    let registry = world.resource::<AppTypeRegistry>().read();
    let mut asset_server = world.get_resource::<AssetServer>().cloned();
    let mut no_assets = NoAssets;
    let load_from_path: &mut dyn bevy::asset::LoadFromPath = match asset_server.as_mut() {
        Some(server) => server,
        None => &mut no_assets,
    };
    let mut deserializer = ron::de::Deserializer::from_str(text).map_err(|err| err.to_string())?;
    WorldDeserializer {
        type_registry: &registry,
        load_from_path,
    }
    .deserialize(&mut deserializer)
    .map_err(|err| err.to_string())
}

/// Sostituisce la scena corrente con quella nel file.
pub fn load(world: &mut World, path: &Path) -> Result<SceneLoaded, String> {
    let text = std::fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let entities = replace_scene(world, &text)?;
    info!("scene loaded from {} ({entities} entities)", path.display());
    Ok(SceneLoaded { entities })
}

/// Il livello iniziale del progetto (`[game] start_level`), caricato quando il
/// gioco gira da solo: distribuito, o lanciato fuori dall'editor. Dentro
/// l'editor i livelli li apre l'editor. Prende il posto di ciò che il codice
/// del gioco ha creato in `Startup`, come succede aprendo il livello
/// nell'editor; lo stato dell'hot-restart, se c'è, viene dopo.
pub struct StartLevelPlugin {
    pub hosted: bool,
}

impl Plugin for StartLevelPlugin {
    fn build(&self, app: &mut App) {
        if !self.hosted {
            app.add_systems(PostStartup, load_start_level.before(crate::hot_restart::restore_at_startup));
        }
    }
}

fn load_start_level(world: &mut World) {
    let Some(assets) = world.get_resource::<crate::assets::ProjectAssets>().cloned() else { return };
    let Some(level) = assets.start_level().map(str::to_owned) else { return };
    let text = match assets.read(&level).and_then(|bytes| Ok(String::from_utf8(bytes)?)) {
        Ok(text) => text,
        Err(error) => {
            error!("cannot read the start level {level}: {error:#}");
            return;
        }
    };
    match replace_scene(world, &text) {
        Ok(count) => {
            world.get_resource_or_init::<oxide_remote::CurrentLevel>().changed_to(Some(level.clone()));
            info!("start level {level} ({count} entities)")
        }
        Err(error) => error!("cannot load the start level {level}: {error}"),
    }
}

/// Sostituisce la scena corrente con quella descritta da `text`. Restituisce
/// il numero di entità create.
pub fn replace_scene(world: &mut World, text: &str) -> Result<usize, String> {
    let scene = deserialize(world, text)?;
    clear(world);
    let mut entity_map = EntityHashMap::default();
    scene
        .write_to_world(world, &mut entity_map)
        .map_err(|err| err.to_string())?;
    link_children(world, &entity_map);
    Ok(scene.entities.len())
}

/// I figli di un'istanza di asset: la sua lista `Children` non si salva, e
/// scrivendo una scena Bevy non la ricava da `ChildOf`.
fn link_children(world: &mut World, entities: &EntityHashMap<Entity>) {
    let mut written: Vec<Entity> = entities.values().copied().collect();
    written.sort();
    let linked: EntityHashSet =
        written.iter().filter_map(|entity| world.get::<Children>(*entity)).flat_map(|children| children.iter()).collect();
    for entity in written {
        let Some(parent) = world.get::<ChildOf>(entity).map(ChildOf::parent) else { continue };
        if !linked.contains(&entity) && world.get_entity(parent).is_ok() {
            world.entity_mut(entity).insert(ChildOf(parent));
        }
    }
}

/// Aggiunge al mondo le entità descritte da `text` (senza togliere nulla).
/// Restituisce la corrispondenza fra gli id nei dati e quelli nuovi.
pub fn spawn_from_text(world: &mut World, text: &str) -> Result<EntityHashMap<Entity>, String> {
    let scene = deserialize(world, text)?;
    let mut entity_map = EntityHashMap::default();
    scene
        .write_to_world(world, &mut entity_map)
        .map_err(|err| err.to_string())?;
    link_children(world, &entity_map);
    Ok(entity_map)
}

/// Senza `AssetServer` (nei test) gli handle per percorso non si possono creare.
struct NoAssets;

impl bevy::asset::LoadFromPath for NoAssets {
    fn load_from_path_erased(
        &mut self,
        _type_id: std::any::TypeId,
        path: bevy::asset::AssetPath<'static>,
    ) -> bevy::asset::UntypedHandle {
        panic!("the scene asks for the asset {path}, but there is no AssetServer")
    }
}
