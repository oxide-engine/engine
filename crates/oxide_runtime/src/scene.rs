//! Saving and loading of scenes.
//!
//! It is the only place in the engine that knows the format: a Bevy
//! `DynamicWorld` (the old `DynamicScene`, renamed in Bevy 0.20) written in RON,
//! with extension `.scn.ron`. The editor only asks "save here" and "load from
//! here" through `oxide.scene.save` and `oxide.scene.load`.
//!
//! In the file every object is under its number ([`crate::numbers`]), and that is how the
//! others refer to it: the same level is the same text, from whatever process it is saved.
//! The objects are in the order of their numbers, so what two people add ends up in
//! different places of the file.
//!
//! What goes into a scene: the entities with a `Transform` that do not belong
//! to the editor ([`EditorOnly`]), with their reflected components. Of Bevy only
//! the components that describe the scene are saved (see
//! [`BEVY_AUTHORING_COMPONENTS`]): the rest rebuilds itself. Components
//! that cannot be serialized (for example asset handles
//! created at runtime) stay out and are listed.

use crate::instances::ImportedScene;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;
use bevy::reflect::serde::TypedReflectSerializer;
use bevy::reflect::{PartialReflect, TypeRegistry};
use bevy::remote::BrpResult;
use bevy::world_serialization::serde::WorldDeserializer;
use bevy::world_serialization::{DynamicWorld, DynamicWorldBuilder};
use oxide_protocol::editing::EntityKind;
use oxide_protocol::{LevelOnDisk, SceneLoaded, SceneSaved, ScenePath, methods};
use oxide_remote::editor::{EditorCamera, EditorState};
use oxide_remote::{AssetPart, EditorOnly, OxideRemotePlugin, internal_error, parse_params};
use serde::de::DeserializeSeed;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Extension of scene files.
pub const SCENE_EXTENSION: &str = "scn.ron";

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::SCENE_SAVE, save_method)
        .with_method(methods::SCENE_LOAD, load_method)
        .with_method(methods::SCENE_NEW, new_method)
        .with_method(methods::SCENE_ON_DISK, on_disk_method)
}

pub(crate) fn save_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ScenePath = parse_params(params)?;
    // What is there now is of the match, and may even be another level.
    if world.get_resource::<EditorState>().is_some_and(|state| state.playing) {
        return Err(internal_error("the level cannot be saved while it is played: stop Play first"));
    }
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::save(world).map_err(internal_error)?;
    let saved = save(world, Path::new(&request.path)).map_err(|err| internal_error(format!("{err:#}")))?;
    serde_json::to_value(saved).map_err(|err| internal_error(err.to_string()))
}

fn load_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ScenePath = parse_params(params)?;
    forget_terrains(world);
    let loaded = load(world, Path::new(&request.path)).map_err(|err| internal_error(format!("{err:#}")))?;
    let path = Some(content_path(world, &request.path));
    let mut level = world.get_resource_or_init::<oxide_remote::CurrentLevel>();
    // The view of the first one is of whoever started the game: the editor puts back its own.
    let another = level.generation > 0 && level.path != path;
    level.changed_to(path);
    if another {
        oxide_remote::editor::look_from_the_level(world);
    }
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

/// Where the file of a level is: the contrary of [`content_path`].
pub(crate) fn level_file(world: &World, level: &str) -> std::path::PathBuf {
    match world.get_resource::<crate::assets::ProjectAssets>().and_then(|assets| assets.content_dir().map(|dir| dir.join(level))) {
        Some(file) => file,
        None => level.into(),
    }
}

fn new_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: oxide_protocol::NewScene = match params {
        Some(params) => serde_json::from_value(params).map_err(|err| oxide_remote::invalid_params(err.to_string()))?,
        None => Default::default(),
    };
    forget_terrains(world);
    let entities = new_scene(world, request.large_world);
    world.get_resource_or_init::<oxide_remote::CurrentLevel>().changed_to(None);
    serde_json::to_value(SceneLoaded { entities }).map_err(|err| internal_error(err.to_string()))
}

/// Tells whether somebody wrote a file since it was last looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    len: u64,
    written: Option<std::time::SystemTime>,
}

impl Stamp {
    /// `None`: there is no such file.
    pub(crate) fn of(file: &Path) -> Option<Self> {
        std::fs::metadata(file).ok().filter(std::fs::Metadata::is_file).map(|file| Self::from(&file))
    }

    pub(crate) fn is_of(&self, text: &str) -> bool {
        self.len == text.len() as u64
    }
}

impl From<&std::fs::Metadata> for Stamp {
    fn from(file: &std::fs::Metadata) -> Self {
        Self { len: file.len(), written: file.modified().ok() }
    }
}

/// The file of the level that is edited, when all of the level is in it.
#[derive(Resource)]
struct LevelFile {
    path: PathBuf,
    /// As it was last read or written.
    stamp: Option<Stamp>,
    text: u64,
}

impl LevelFile {
    fn new(path: &Path, stamp: Option<Stamp>, text: &str) -> Self {
        Self { path: path.to_owned(), stamp: stamp.filter(|stamp| stamp.is_of(text)), text: Self::hash(text) }
    }

    fn hash(text: &str) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::hash::DefaultHasher::new();
        text.hash(&mut hasher);
        hasher.finish()
    }

    /// Whether somebody else has changed or deleted it.
    fn is_of_somebody_else(&mut self) -> bool {
        let now = Stamp::of(&self.path);
        if now.is_some() && now == self.stamp {
            return false;
        }
        // It may have been written again as it was.
        let same = std::fs::read_to_string(&self.path).is_ok_and(|text| Self::hash(&text) == self.text);
        if same {
            self.stamp = now;
        }
        !same
    }
}

pub(crate) fn on_disk_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let on_disk = match world.remove_resource::<crate::mosaic::Mosaic>() {
        Some(mut mosaic) => {
            let changed = crate::mosaic::level::changed_on_disk(world, &mut mosaic);
            world.insert_resource(mosaic);
            LevelOnDisk { changed, large_world: true }
        }
        None => {
            let changed = world.get_resource_mut::<LevelFile>().is_some_and(|mut file| file.is_of_somebody_else());
            LevelOnDisk { changed: if changed { vec![String::new()] } else { Vec::new() }, large_world: false }
        }
    };
    serde_json::to_value(on_disk).map_err(|err| internal_error(err.to_string()))
}

/// Assets that have another path now, and who moved them has written it in the file of the
/// level: it may be the level itself that moved.
pub(crate) fn follow_moves(world: &mut World, moved: &[(String, String)]) {
    if let Some(mut level) = world.get_resource_mut::<oxide_remote::CurrentLevel>()
        && let Some((_, to)) = moved.iter().find(|(from, _)| Some(from) == level.path.as_ref())
    {
        level.path = Some(to.clone());
    }
    let Some(file) = world.remove_resource::<LevelFile>() else { return };
    let level = content_path(world, &file.path.to_string_lossy());
    let path = moved.iter().find(|(from, _)| *from == level).map_or(file.path, |(_, to)| level_file(world, to));
    if let Ok(text) = std::fs::read_to_string(&path) {
        world.insert_resource(LevelFile::new(&path, Stamp::of(&path), &text));
    }
}

/// Unsaved changes to the terrains go with the level that closes.
fn forget_terrains(_world: &mut World) {
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::forget(_world);
}

/// In place of the current scene, what the Blank template starts with (the sky with its sun
/// at 100 000 lux, and a camera lit by global illumination), and what makes it a large
/// world. A level made here looks like one of a new project. Returns the number of entities
/// created.
pub fn new_scene(world: &mut World, large_world: bool) -> usize {
    crate::mosaic::level::close(world);
    world.remove_resource::<LevelFile>();
    clear(world);
    let made = light_of_a_new_scene(world);
    let camera = crate::editing::create(world, EntityKind::Camera, None);
    world.entity_mut(camera).insert(Transform::from_xyz(-9.0, -5.0, 3.0).looking_at(Vec3::ZERO, oxide_axes::UP));
    #[cfg(feature = "render")]
    world.entity_mut(camera).insert((bevy::render::view::Msaa::Off, oxide_render::patina::Patina::default()));
    // Work happens around the origin, even if the view was far away.
    for (mut transform, mut camera) in world.query::<(&mut Transform, &mut EditorCamera)>().iter_mut(world) {
        camera.look_from(&mut transform, Transform::from_xyz(-9.0, -5.0, 4.0).looking_at(Vec3::ZERO, oxide_axes::UP));
    }
    if large_world {
        crate::editing::create(world, EntityKind::LargeWorld, None);
    }
    made + 1 + usize::from(large_world)
}

/// The sky, which brings its sun and turns it by the hour of the day. Returns the number of
/// entities created.
#[cfg(feature = "render")]
fn light_of_a_new_scene(world: &mut World) -> usize {
    crate::editing::create_all(world, EntityKind::Sky, None, None).len()
}

/// Without the renderer there is no sky: a light alone.
#[cfg(not(feature = "render"))]
fn light_of_a_new_scene(world: &mut World) -> usize {
    let light = crate::editing::create(world, EntityKind::DirectionalLight, None);
    world.entity_mut(light).insert(Transform::from_xyz(-4.0, 3.0, 6.0).looking_at(Vec3::ZERO, oxide_axes::UP));
    1
}

fn clear(world: &mut World) {
    for entity in scene_entities(world) {
        // The children may already be gone along with the parent.
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
}

/// The entities that belong to the scene. The renderer's internal entities
/// (Patina's card capture cameras, the atmosphere planet) are left out even
/// before `hide_internal_entities` marks them `EditorOnly`: the start level
/// is loaded in `PostStartup`, and clearing the scene there would otherwise despawn
/// the capture cameras and leave Patina's surface cache empty in the game.
pub(crate) fn scene_entities(world: &mut World) -> Vec<Entity> {
    #[allow(unused_mut)]
    let mut entities: Vec<Entity> = world
        .query_filtered::<Entity, (With<Transform>, Without<EditorOnly>, Without<AssetPart>)>()
        .iter(world)
        .collect();
    #[cfg(feature = "render")]
    entities.retain(|&entity| {
        let entity = world.entity(entity);
        !entity.contains::<oxide_render::patina::surface_cache::PatinaInternal>()
            && !entity.contains::<oxide_render::settings::RenderInternal>()
    });
    entities
}

/// Whether an entity is one of [`scene_entities`].
pub(crate) fn is_scene_entity(world: &World, entity: Entity) -> bool {
    let Ok(entity) = world.get_entity(entity) else { return false };
    #[cfg(feature = "render")]
    if entity.contains::<oxide_render::patina::surface_cache::PatinaInternal>() || entity.contains::<oxide_render::settings::RenderInternal>() {
        return false;
    }
    entity.contains::<Transform>() && !entity.contains::<EditorOnly>() && !entity.contains::<AssetPart>()
}

/// What the entities are called in the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keys {
    /// By the number of the object: the file of a level.
    Numbers,
    /// By the entity they are in this process, for a text that comes back to it.
    Entities,
    /// The same, and each keeps its number: what comes back is the same object, unless the
    /// one it was copied from is still there.
    Objects,
}

/// Serializes the current scene to RON, as the file of a level is.
pub fn serialize(world: &mut World) -> Result<(String, SceneSaved), String> {
    let entities = scene_entities(world);
    write_entities(world, entities, &EntityHashSet::default(), Keys::Numbers)
}

/// Serializes some entities for this process. `ChildOf` is removed from the
/// entities in `detach`: they are the roots of the group, and their
/// parent does not travel with them.
pub fn serialize_entities(world: &mut World, entities: Vec<Entity>, detach: &EntityHashSet) -> Result<(String, SceneSaved), String> {
    write_entities(world, entities, detach, Keys::Entities)
}

/// [`serialize_entities`], with the names that `keys` says.
pub fn write_entities(world: &mut World, mut entities: Vec<Entity>, detach: &EntityHashSet, keys: Keys) -> Result<(String, SceneSaved), String> {
    if keys != Keys::Entities {
        crate::numbers::give(world, &entities);
    }
    let (reloadable, parts) = crate::instances::reloadable_scenes(world, &entities);
    entities.retain(|entity| !parts.contains(entity));
    // Meshes created by code (`meshes.add(...)`) have a handle with no
    // path: the scene cannot save them and on loading the entity stays
    // without a mesh. They are reported together with the skipped components.
    let code_meshes: Vec<String> = entities
        .iter()
        .filter_map(|&entity| {
            let entity = world.get_entity(entity).ok()?;
            let mesh = saved_mesh(&entity)?;
            (mesh.0.path().is_none() && !entity.contains::<crate::primitives::Shape>()).then(|| {
                entity.get::<Name>().map_or_else(|| entity.id().to_string(), |name| name.as_str().to_owned())
            })
        })
        .collect();
    let actors = crate::actors::instance::saved(world, &entities);
    let numbers = if keys == Keys::Numbers { crate::numbers::keys(world, &entities) } else { EntityHashMap::default() };
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut scene = DynamicWorldBuilder::from_world(world, &registry)
        .deny_all_resources()
        .extract_entities(entities.into_iter())
        .build();

    let mut skipped = Vec::new();
    for entity in &mut scene.entities {
        // Of an instance of an actor only what is its own.
        if let Some(saved) = actors.get(&entity.entity) {
            crate::actors::instance::write_saved(entity, saved);
        }
        // A mesh subdivided for Displacement, or painted, saves its original.
        #[cfg(feature = "render")]
        if let Some(original) = world.get_entity(entity.entity).ok().and_then(|entity| saved_mesh(&entity)) {
            for component in &mut entity.components {
                if component.try_downcast_ref::<Mesh3d>().is_some_and(|mesh| *mesh != original) {
                    *component = Box::new(original.clone());
                }
            }
        }
        // What depends on the machine and on the window of who saves is not of the level: two
        // people would write the same line, each their own, without having touched it.
        if keys == Keys::Numbers {
            #[cfg(feature = "render")]
            if !world.get_entity(entity.entity).is_ok_and(oxide_render::view_resolution::is_its_own) {
                entity.components.retain(|component| !component.represents::<oxide_render::view_resolution::ViewResolution>());
            }
            for component in &mut entity.components {
                if let Some(projection) = component.try_downcast_ref::<Projection>() {
                    *component = Box::new(of_any_window(projection.clone()));
                }
            }
        }
        let root = detach.contains(&entity.entity);
        // The children of an asset instance are the pieces of the glTF, which are not
        // saved: their list would point to entities that do not exist.
        let mut instance = entity.components.iter().any(|component| component.reflect_type_path() == ASSET_INSTANCE);
        let reloaded = reloadable.get(&entity.entity);
        if instance || reloaded.is_some() {
            entity.components.retain(|component| !component.represents::<ImportedScene>());
        }
        if let Some(path) = reloaded {
            entity.components.push(Box::new(ImportedScene { path: path.clone() }));
            instance = true;
        }
        entity.components.retain(|component| {
            // The pieces of a glTF created by the game keep mesh and material.
            if comes_from_file(component.as_ref()) {
                return true;
            }
            if keys == Keys::Objects && component.reflect_type_path() == crate::numbers::LEVEL_OBJECT {
                return true;
            }
            if !is_authoring(component.reflect_type_path()) {
                return false;
            }
            // In a file the parent is enough: with the list of the children, two people who
            // each hang something from the same object would write the same line.
            if (instance || keys == Keys::Numbers) && component.reflect_type_path() == CHILDREN {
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
        if let Some(number) = numbers.get(&entity.entity) {
            entity.components.iter_mut().for_each(|component| crate::numbers::write_keys(world, &mut **component));
            entity.entity = *number;
        }
    }
    if keys == Keys::Numbers {
        scene.entities.sort_unstable_by_key(|entity| entity.entity.to_bits());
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

/// A projection as it is before a window gives it its shape: a camera takes it as soon as it
/// draws.
fn of_any_window(mut projection: Projection) -> Projection {
    match &mut projection {
        Projection::Perspective(view) => view.aspect_ratio = 16.0 / 9.0,
        Projection::Orthographic(view) => view.area = OrthographicProjection::default_3d().area,
        Projection::Custom(_) => {}
    }
    projection
}

/// The mesh a level saves for an entity: the original of a mesh subdivided
/// for Displacement or painted, otherwise its `Mesh3d`.
fn saved_mesh(entity: &EntityRef<'_>) -> Option<Mesh3d> {
    let mesh = entity.get::<Mesh3d>()?;
    #[cfg(feature = "render")]
    let mesh = &Mesh3d(oxide_render::vertex_paint::unpainted_mesh(mesh, entity.get(), entity.get()).clone());
    Some(mesh.clone())
}

/// Of Bevy's components only those that describe the scene are saved.
/// The others are computed state (frustum, cascades, visible entities,
/// camera rendering parameters) or arrive by themselves as required
/// components: saving them would write old state that confuses rendering
/// on load. Game and engine components are all saved.
const BEVY_AUTHORING_COMPONENTS: &[&str] = &[
    "bevy_ecs::name::Name",
    // Both sides of the hierarchy: when writing a scene Bevy skips the
    // relationship hooks, so `Children` is not rebuilt from `ChildOf`.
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
    // Volumetric fog: the fog boxes. The sun's `VolumetricLight` is
    // set by the rendering settings (`RenderSettings`), it is not saved.
    "bevy_light::volumetric::FogVolume",
];

pub(crate) const CHILD_OF: &str = "bevy_ecs::hierarchy::ChildOf";
pub(crate) const CHILDREN: &str = "bevy_ecs::hierarchy::Children";
const ASSET_INSTANCE: &str = "oxide_runtime::instances::AssetInstance";

pub(crate) fn is_authoring(type_path: &str) -> bool {
    if crate::actors::RUNTIME_TYPES.contains(&type_path) || type_path == crate::numbers::LEVEL_OBJECT {
        return false;
    }
    // Who plays, what they move, how far a door is: state of the match.
    #[cfg(feature = "gameplay")]
    if oxide_gameplay::RUNTIME_TYPES.contains(&type_path) {
        return false;
    }
    #[cfg(feature = "net")]
    if crate::net::RUNTIME_TYPES.contains(&type_path) {
        return false;
    }
    // The internal components of the physics engine are rebuilt from ours.
    #[cfg(feature = "physics")]
    if oxide_physics::ENGINE_TYPE_PREFIXES.iter().any(|p| type_path.starts_with(p)) {
        return false;
    }
    // What the water writes on cameras each frame is state, not authoring.
    #[cfg(feature = "water")]
    if oxide_water::RUNTIME_TYPES.contains(&type_path) {
        return false;
    }
    !type_path.starts_with("bevy_") || BEVY_AUTHORING_COMPONENTS.contains(&type_path)
}

/// A mesh or a material with a path (`house.gltf#Mesh0/Primitive0`): the
/// scene saves the path and on loading the handle comes back.
pub(crate) fn comes_from_file(component: &dyn PartialReflect) -> bool {
    component.try_downcast_ref::<Mesh3d>().is_some_and(|mesh| mesh.0.path().is_some())
        || component.try_downcast_ref::<MeshMaterial3d<StandardMaterial>>().is_some_and(|material| material.0.path().is_some())
}

fn is_serializable(component: &dyn PartialReflect, registry: &TypeRegistry) -> bool {
    ron::to_string(&TypedReflectSerializer::new(component, registry)).is_ok()
}

pub fn save(world: &mut World, path: &Path) -> Result<SceneSaved, String> {
    if world.contains_resource::<crate::mosaic::Mosaic>() {
        world.remove_resource::<LevelFile>();
        return crate::mosaic::level::save(world, path);
    }
    let (text, saved) = serialize(world)?;
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    std::fs::write(path, &text).map_err(|err| format!("{}: {err}", path.display()))?;
    world.insert_resource(LevelFile::new(path, Stamp::of(path), &text));
    // It may have been a large world until now.
    crate::mosaic::level::no_tiles(path)?;
    info!("scene saved to {} ({} entities)", path.display(), saved.entities);
    Ok(saved)
}

/// Reads a scene from RON text.
pub fn deserialize(world: &World, text: &str) -> Result<DynamicWorld, String> {
    deserialize_with(world.resource::<AppTypeRegistry>(), world.get_resource::<AssetServer>().cloned(), text)
}

/// [`deserialize`], on any thread.
pub(crate) fn deserialize_with(registry: &AppTypeRegistry, mut asset_server: Option<AssetServer>, text: &str) -> Result<DynamicWorld, String> {
    let registry = registry.read();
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

/// Replaces the current scene with the one in the file.
pub fn load(world: &mut World, path: &Path) -> Result<SceneLoaded, String> {
    let stamp = Stamp::of(path);
    let text = std::fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let level = content_path(world, &path.to_string_lossy());
    let entities = replace_scene(world, &text, &level)?;
    if world.contains_resource::<crate::mosaic::Mosaic>() {
        world.remove_resource::<LevelFile>();
    } else {
        world.insert_resource(LevelFile::new(path, stamp, &text));
    }
    info!("scene loaded from {} ({entities} entities)", path.display());
    Ok(SceneLoaded { entities })
}

/// The initial level of the project (`[game] start_level`), loaded when the
/// game runs on its own: shipped, or launched outside the editor. Inside
/// the editor the editor opens the levels. It takes the place of what the game
/// code created in `Startup`, as happens when opening the level
/// in the editor; the hot-restart state, if any, comes after.
pub struct StartLevelPlugin {
    pub hosted: bool,
}

/// In `PostStartup`: the first level of a game that runs on its own.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct StartLevelSystems;

impl Plugin for StartLevelPlugin {
    fn build(&self, app: &mut App) {
        if !self.hosted {
            // Who joins a match opens the level of the match.
            let joins = matches!(crate::launch_args().into_match, Some(oxide_protocol::net::MatchLaunch::Join { .. }));
            app.add_systems(PostStartup, load_start_level.run_if(move || !joins).run_if(not(resource_exists::<crate::shader_screen::ShaderScreen>)).in_set(StartLevelSystems).before(crate::hot_restart::restore_at_startup));
        }
    }
}

pub(crate) fn load_start_level(world: &mut World) {
    let Some(assets) = world.get_resource::<crate::assets::ProjectAssets>().cloned() else { return };
    let Some(level) = assets.start_level().map(str::to_owned) else { return };
    let text = match assets.read_level(&level) {
        Ok(text) => text,
        Err(error) => {
            error!("cannot read the start level {level}: {error:#}");
            return;
        }
    };
    match replace_scene(world, &text, &level) {
        Ok(count) => {
            world.get_resource_or_init::<oxide_remote::CurrentLevel>().changed_to(Some(level.clone()));
            info!("start level {level} ({count} entities)")
        }
        Err(error) => error!("cannot load the start level {level}: {error}"),
    }
}

/// Replaces the current scene with the one described by `text`. Returns
/// the number of entities created.
///
/// `level` is what the level is called: it is part of the names by which its objects are
/// known in a match and in a saved world.
pub fn replace_scene(world: &mut World, text: &str, level: &str) -> Result<usize, String> {
    let mosaic = crate::mosaic::level::read(world, text, level)?;
    replace_with(world, Some(text), mosaic, level)
}

/// `text`: the whole level, when it is not a large world.
pub(crate) fn replace_with(world: &mut World, text: Option<&str>, mosaic: Option<crate::mosaic::Mosaic>, level: &str) -> Result<usize, String> {
    let mut scene = match &mosaic {
        Some(mosaic) => deserialize(world, &crate::mosaic::level::whole_text(mosaic)?)?,
        None => deserialize(world, text.unwrap_or_default())?,
    };
    #[cfg(feature = "net")]
    crate::net::replacing(world, true);
    crate::mosaic::level::close(world);
    clear(world);
    #[cfg(feature = "net")]
    crate::net::replacing(world, false);
    world.init_resource::<crate::numbers::LevelObjects>();
    let mut entity_map = match &mosaic {
        Some(mosaic) => crate::mosaic::level::name_away(world, mosaic, &mut scene),
        None => EntityHashMap::default(),
    };
    scene
        .write_to_world(world, &mut entity_map)
        .map_err(|err| err.to_string())?;
    link_children(world, &scene, &entity_map);
    let objects: Vec<(u64, Entity)> = scene.entities.iter().map(|object| (object.entity.to_bits(), entity_map[&object.entity])).collect();
    for (number, entity) in &objects {
        world.entity_mut(*entity).insert(crate::numbers::LevelObject(*number));
    }
    #[cfg(feature = "net")]
    crate::net::name_level(world, level, objects);
    let _ = level;
    let count = mosaic.as_ref().map_or(scene.entities.len(), |mosaic| mosaic.index().len());
    if let Some(mosaic) = mosaic {
        crate::mosaic::level::open(world, mosaic);
    }
    crate::actors::instance::spawn_waiting(world);
    #[cfg(feature = "gameplay")]
    {
        crate::actors::characters::remember(world);
        oxide_gameplay::level_opened(world);
    }
    Ok(count)
}

/// The children of an asset instance: its `Children` list is not saved, and
/// when writing a Bevy scene it is not derived from `ChildOf`. They are in the order of
/// the file.
pub(crate) fn link_children(world: &mut World, scene: &DynamicWorld, entities: &EntityHashMap<Entity>) {
    let written: Vec<Entity> = scene.entities.iter().filter_map(|entity| entities.get(&entity.entity).copied()).collect();
    let linked: EntityHashSet =
        written.iter().filter_map(|entity| world.get::<Children>(*entity)).flat_map(|children| children.iter()).collect();
    for entity in written {
        let Some(parent) = world.get::<ChildOf>(entity).map(ChildOf::parent) else { continue };
        if !linked.contains(&entity) && world.get_entity(parent).is_ok() {
            world.entity_mut(entity).insert(ChildOf(parent));
        }
    }
}

/// Adds to the world the entities described by `text` (without removing anything).
/// Returns the mapping between the ids in the data and the new ones.
pub fn spawn_from_text(world: &mut World, text: &str) -> Result<EntityHashMap<Entity>, String> {
    spawn_scene(world, &deserialize(world, text)?, false)
}

/// Adds the entities of `scene` to the world. `asleep`: nothing of the game sees them
/// (the objects of an actor open in its window). Those that come with the number of an
/// object that is still in the level are copies of it, and get one of their own.
pub(crate) fn spawn_scene(world: &mut World, scene: &DynamicWorld, asleep: bool) -> Result<EntityHashMap<Entity>, String> {
    let mut entity_map = EntityHashMap::default();
    if asleep {
        for entity in &scene.entities {
            entity_map.insert(entity.entity, world.spawn(bevy::ecs::entity_disabling::Disabled).id());
        }
    }
    scene
        .write_to_world(world, &mut entity_map)
        .map_err(|err| err.to_string())?;
    link_children(world, scene, &entity_map);
    let written: Vec<Entity> = scene.entities.iter().filter_map(|entity| entity_map.get(&entity.entity).copied()).collect();
    crate::numbers::give_back_taken(world, written);
    crate::actors::instance::spawn_waiting(world);
    Ok(entity_map)
}

/// Without an `AssetServer` (in tests) handles by path cannot be created.
pub(crate) struct NoAssets;

impl bevy::asset::LoadFromPath for NoAssets {
    fn load_from_path_erased(
        &mut self,
        _type_id: std::any::TypeId,
        path: bevy::asset::AssetPath<'static>,
    ) -> bevy::asset::UntypedHandle {
        panic!("the scene asks for the asset {path}, but there is no AssetServer")
    }
}

#[cfg(all(test, feature = "render"))]
mod tests {
    use super::*;
    use oxide_render::patina::Patina;
    use oxide_render::sky::Sky;

    #[test]
    fn a_new_scene_starts_as_the_blank_template() {
        let mut world = World::new();
        world.spawn((Name::new("Left over"), Transform::default()));
        assert_eq!(new_scene(&mut world, false), 3);
        let names: Vec<String> = world.query::<&Name>().iter(&world).map(|name| name.to_string()).collect();
        assert!(!names.contains(&"Left over".to_owned()), "{names:?}");

        let sky = world.query::<&Sky>().single(&world).unwrap().clone();
        assert_eq!(sky, Sky::default());
        let sun = world.query::<&DirectionalLight>().single(&world).unwrap();
        assert!(sun.shadow_maps_enabled);
        let (camera, msaa) = world.query_filtered::<(&Transform, &bevy::render::view::Msaa), (With<Camera3d>, With<Patina>)>().single(&world).unwrap();
        assert_eq!(*msaa, bevy::render::view::Msaa::Off);
        assert_eq!(camera.translation, Vec3::new(-9.0, -5.0, 3.0));

        // The level of the Blank template says the same: who changes one changes the other.
        let template = include_str!("../../../templates/blank/Content/levels/main.scn.ron");
        for field in [
            format!("time_of_day: {:?},", sky.time_of_day),
            format!("latitude: {:?},", sky.latitude),
            format!("sun_illuminance: {:?},", sky.sun_illuminance),
            format!("weather: {:?},", sky.weather),
            "translation: (-9.0, -5.0, 3.0),".to_owned(),
            "\"oxide_render::patina::settings::Patina\"".to_owned(),
            "\"bevy_render::view::Msaa\": Off,".to_owned(),
        ] {
            assert!(template.contains(&field), "the Blank template has no `{field}`");
        }
    }
}
