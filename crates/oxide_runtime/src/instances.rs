//! Instances of project assets in the scene.
//!
//! A glTF dragged from the Content Browser becomes an entity with
//! [`AssetInstance`]: a data-only component (the logical path), like
//! [`crate::primitives::Shape`]. A system derives from it the `WorldAssetRoot` that
//! makes the glTF scene appear. This way the instance is saved in scenes,
//! copied, duplicated and comes back with undo like any other entity.
//!
//! The entities created by the glTF scene are marked [`AssetPart`]: they do not
//! enter saved scenes (the instance recreates them), the Outliner does not
//! show them and a click on one of them selects the instance.
//!
//! After a reimport the editor calls `oxide.asset.reload`: the manifest of the
//! processed files is read again and the changed assets are reloaded; Bevy regenerates
//! by itself the instances of the modified scenes.

use crate::assets::ProjectAssets;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::gltf::GltfAssetLabel;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility};
use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::window::PrimaryWindow;
use bevy::world_serialization::{WorldAssetRoot, WorldInstance, WorldInstanceReady, WorldInstanceSpawner};
use oxide_protocol::editing::{EntityId, ReloadAssets, ReloadedAssets, SpawnAsset, methods};
use oxide_remote::editor::{EditorCamera, EditorState, SurfaceRaycasts};
use oxide_remote::{AssetPart, EditorOnly, OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;

/// A project asset put in the scene. For now glTFs (their first scene).
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct AssetInstance {
    /// Logical path in `Content`, for example `props/chair.gltf`.
    pub path: String,
}

/// Distance from the editor camera when the drop point touches nothing.
const FALLBACK_DISTANCE: f32 = 5.0;

/// A glTF scene instantiated by the game with Bevy's `WorldAssetRoot`. It is used
/// to recognize it (the editor gives it the scene icon) also after
/// Play-In-Editor, which does not put `WorldAssetRoot` back so as not to instantiate it twice,
/// and in saved scenes.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct ImportedScene {
    /// Only in saved scenes: the file to instantiate again on
    /// load (see [`reloadable_scenes`]). Empty: the pieces are saved
    /// one by one.
    pub path: String,
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<ImportedScene>()
        .add_systems(PostUpdate, (instantiate, mark_imported_scenes, reload_scenes))
        .add_observer(mark_parts);
}

/// An [`AssetInstance`] says by itself what it is: in a level of a hundred thousand of them the
/// mark would be written for each, and change them as soon as they are there.
#[allow(clippy::type_complexity)]
fn mark_imported_scenes(
    mut commands: Commands,
    roots: Query<Entity, (Added<bevy::world_serialization::WorldAssetRoot>, Without<ImportedScene>, Without<AssetInstance>)>,
) {
    for root in &roots {
        commands.entity(root).insert(ImportedScene::default());
    }
}

/// A saved scene asks to instantiate its file again.
fn reload_scenes(
    mut commands: Commands,
    server: Res<AssetServer>,
    mut scenes: Query<(Entity, &mut ImportedScene, Has<WorldAssetRoot>), Changed<ImportedScene>>,
) {
    for (entity, mut scene, instantiated) in &mut scenes {
        if scene.path.is_empty() {
            continue;
        }
        let path = std::mem::take(&mut scene.path);
        if !instantiated {
            commands.entity(entity).insert(WorldAssetRoot(server.load(path)));
        }
    }
}

/// The glTFs instantiated by the game that a scene saves as a reference to the file, and
/// their pieces, which then stay out. They are the animated ones, because
/// skeleton and animations cannot be written piece by piece, and those
/// still loading, which have no pieces. If something is attached to a
/// piece (a sword to the hand) the pieces are saved, so as not to lose it.
pub(crate) fn reloadable_scenes(world: &World, entities: &[Entity]) -> (EntityHashMap<String>, EntityHashSet) {
    let mut roots = EntityHashMap::default();
    let mut parts = EntityHashSet::default();
    let Some(spawner) = world.get_resource::<WorldInstanceSpawner>() else { return (roots, parts) };
    for &entity in entities {
        let Ok(root) = world.get_entity(entity) else { continue };
        let Some(path) = root.get::<WorldAssetRoot>().and_then(|root| root.0.path()) else { continue };
        if root.contains::<AssetInstance>() {
            continue;
        }
        let inside: EntityHashSet =
            root.get::<WorldInstance>().map(|instance| spawner.iter_instance_entities(**instance).collect()).unwrap_or_default();
        let animated = |part: &Entity| world.get::<SkinnedMesh>(*part).is_some() || world.get::<AnimationPlayer>(*part).is_some();
        if !inside.is_empty() && !inside.iter().any(animated) {
            continue;
        }
        let attached = |entity: &Entity| {
            !inside.contains(entity) && world.get::<ChildOf>(*entity).is_some_and(|child_of| inside.contains(&child_of.parent()))
        };
        if entities.iter().any(attached) {
            continue;
        }
        roots.insert(entity, path.to_string());
        parts.extend(inside);
    }
    (roots, parts)
}

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::ASSET_SPAWN, spawn_method)
        .with_method(methods::ASSET_RELOAD, reload_method)
}

/// `true` for the files that can be instantiated.
pub fn is_instantiable(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".gltf") || lower.ends_with(".glb")
}

/// UI documents (`.oxui`) are put in the scene as UI roots.
pub fn is_ui_document(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".oxui")
}

/// Gaussian splat sources (`AssetKind::Splat`) go in the level as Gaussian Splats.
pub fn is_splat(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".ply") || lower.ends_with(".spz")
}

/// Sounds (`AssetKind::Audio`) are put in the scene as Audio Emitters.
pub fn is_sound(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".ogg", ".wav", ".flac", ".mp3"].iter().any(|ext| lower.ends_with(ext))
}

fn instantiate(
    mut commands: Commands,
    server: Res<AssetServer>,
    assets: Option<Res<ProjectAssets>>,
    instances: Query<(Entity, &AssetInstance), Changed<AssetInstance>>,
) {
    for (entity, instance) in &instances {
        if !is_instantiable(&instance.path) {
            warn!("asset instance {}: only glTF scenes can be placed", instance.path);
            continue;
        }
        let path = assets.as_ref().map_or_else(|| instance.path.clone(), |assets| assets.versioned(&instance.path));
        let handle = server.load(GltfAssetLabel::Scene(0).from_asset(path));
        commands.entity(entity).insert(WorldAssetRoot(handle));
    }
}

/// The glTF scene has appeared (also again, after a reload): its
/// nodes become pieces of the instance. The objects of the level that hang
/// from it do not: they are listed and saved on their own.
fn mark_parts(
    ready: On<WorldInstanceReady>,
    instances: Query<(), With<AssetInstance>>,
    roots: Query<(), With<WorldAssetRoot>>,
    children: Query<&Children>,
    mut spawner: ResMut<WorldInstanceSpawner>,
    mut commands: Commands,
) {
    let instance = ready.entity;
    if instances.get(instance).is_err() {
        // The model was taken away (Change Mesh) while it was still loading.
        if roots.get(instance).is_err() && children.contains(instance) {
            spawner.despawn_instance(ready.instance_id);
        }
        return;
    }
    let nodes: EntityHashSet = spawner.iter_instance_entities(ready.instance_id).collect();
    for part in children.iter_descendants(instance).filter(|part| nodes.contains(part)) {
        commands.entity(part).insert(AssetPart { instance });
    }
}

fn spawn_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SpawnAsset = parse_params(params)?;
    let entity = spawn(world, &request).map_err(invalid_params)?;
    serde_json::to_value(EntityId { entity: entity.to_bits() }).map_err(|err| internal_error(err.to_string()))
}

/// Creates the instance: at the given point, where the ray from the viewport point
/// meets the scene (or the plane at height 0), or in front of the camera.
pub fn spawn(world: &mut World, request: &SpawnAsset) -> Result<Entity, String> {
    let parent = request.parent.map(|bits| {
        let parent = Entity::try_from_bits(bits).filter(|entity| world.get_entity(*entity).is_ok()).ok_or_else(|| format!("entity {bits} does not exist"))?;
        Ok::<_, String>(crate::actors::methods::parent_for(world, parent))
    });
    let parent = parent.transpose()?;
    let asleep = parent.is_some_and(|parent| world.get::<bevy::ecs::entity_disabling::Disabled>(parent).is_some());
    let entity = spawn_object(world, request, asleep.then_some(parent).flatten())?;
    match parent {
        Some(parent) if asleep => crate::actors::instance::adopt(world, entity, parent),
        Some(parent) => {
            world.entity_mut(entity).insert(ChildOf(parent));
        }
        None => {}
    }
    Ok(entity)
}

/// `inside`: the object of an open actor the new one will hang from.
fn spawn_object(world: &mut World, request: &SpawnAsset, inside: Option<Entity>) -> Result<Entity, String> {
    // An actor: a file, or one declared in code (which has no file to look for).
    if oxide_protocol::actors::is_actor_file(&request.path) || !request.path.contains('.') {
        let definition = crate::actors::definition::get(world, &request.path)?;
        #[cfg(feature = "render")]
        if let Some(open) = inside.and_then(|parent| crate::actors::window::path_of(world, parent))
            && (definition.actor == open || definition.uses.contains(&open))
        {
            return Err(format!("{} cannot go inside {open}: it contains it", request.path));
        }
        let mut position = place(world, request, inside.is_some())?;
        if request.position.is_none() && inside.is_none() {
            position.z += feet_below(&definition);
        }
        let entity = crate::actors::instance::spawn_as(world, &definition.actor, Transform::from_translation(position), inside.is_some())?;
        let name = request.name.clone().unwrap_or_else(|| crate::actors::methods::label(&request.path).to_owned());
        world.entity_mut(entity).insert(Name::new(name));
        info!("placed {} at {position}", request.path);
        return Ok(entity);
    }
    let sound = is_sound(&request.path);
    let ui = is_ui_document(&request.path);
    let splat = is_splat(&request.path);
    let query = request.path.ends_with(".oxquery");
    let graph = request.path.ends_with(".oxproc");
    if !is_instantiable(&request.path) && !sound && !ui && !splat && !query && !graph {
        return Err(format!("{}: only actors, glTF scenes, sounds, UI documents, Gaussian splats, AI queries and procedural graphs can be placed in the level", request.path));
    }
    // A splat is imported to `<source>.oxsplat`.
    let imported = if splat { format!("{}.oxsplat", request.path) } else { request.path.clone() };
    if let Some(assets) = world.get_resource::<ProjectAssets>()
        && !assets.contains(&imported)
    {
        return Err(format!("{} is not among the imported assets of the project", request.path));
    }
    let position = place(world, request, inside.is_some())?;
    let name = request.name.clone().unwrap_or_else(|| file_stem(&request.path));
    // A sound becomes an Audio Emitter with that clip.
    #[cfg(feature = "audio")]
    if sound {
        let emitter = oxide_audio::AudioEmitter::new(request.path.clone());
        let entity = world.spawn((Name::new(name), Transform::from_translation(position), Visibility::default(), emitter)).id();
        info!("placed audio emitter {} at {position}", request.path);
        return Ok(entity);
    }
    #[cfg(not(feature = "audio"))]
    if sound {
        return Err("audio is not enabled in this game".to_owned());
    }
    // A query becomes an object that asks it from where it stands.
    #[cfg(feature = "gameplay")]
    if query {
        let tester = oxide_gameplay::ai::debug::AiQueryTester { query: request.path.clone(), ..Default::default() };
        let name = Name::new(format!("{name} Tester"));
        return Ok(world.spawn((name, Transform::from_translation(position), Visibility::default(), tester)).id());
    }
    #[cfg(not(feature = "gameplay"))]
    if query {
        return Err("gameplay is not enabled in this game".to_owned());
    }
    // A graph becomes the object that fills an area with what it makes.
    #[cfg(feature = "terrain")]
    if graph {
        let content = crate::procedural::ProceduralContent { graph: request.path.clone(), ..Default::default() };
        return Ok(world.spawn((Name::new(name), Transform::from_translation(position), Visibility::default(), content)).id());
    }
    #[cfg(not(feature = "terrain"))]
    if graph {
        return Err("procedural content is not enabled in this game".to_owned());
    }
    // A splat source becomes a Gaussian Splat with that file.
    #[cfg(feature = "render")]
    if splat {
        let component = oxide_render::splat::GaussianSplat { splat: request.path.clone(), ..Default::default() };
        let entity = world.spawn((Name::new(name), Transform::from_translation(position), Visibility::default(), component)).id();
        info!("placed Gaussian splat {} at {position}", request.path);
        return Ok(entity);
    }
    #[cfg(not(feature = "render"))]
    if splat {
        return Err("rendering is not enabled in this game".to_owned());
    }
    // A UI document becomes a UI root.
    #[cfg(feature = "ui")]
    if ui {
        let root = oxide_ui::UiRoot::new(request.path.clone());
        let entity = world.spawn((Name::new(name), Transform::from_translation(position), Visibility::default(), root)).id();
        info!("placed UI root {}", request.path);
        return Ok(entity);
    }
    #[cfg(not(feature = "ui"))]
    if ui {
        return Err("the game UI is not enabled in this game".to_owned());
    }
    let entity = world
        .spawn((
            Name::new(name),
            Transform::from_translation(position),
            Visibility::default(),
            AssetInstance { path: request.path.clone() },
        ))
        .id();
    info!("placed {} at {position}", request.path);
    Ok(entity)
}

/// How far below its origin an actor touches the ground: a character has it in the middle of
/// its body.
fn feet_below(definition: &crate::actors::Definition) -> f32 {
    #[cfg(feature = "physics")]
    {
        use crate::actors::definition::find;
        use oxide_physics::{CharacterController, Collider};
        let components = definition.components(0);
        if find::<CharacterController>(components).is_some()
            && let Some(Collider::Capsule { height, .. } | Collider::Cylinder { height, .. }) = find::<Collider>(components)
        {
            return height / 2.0;
        }
    }
    let _ = definition;
    0.0
}

/// The point a request asks for, on the grid. `inside` an actor, its origin if it does not say.
fn place(world: &mut World, request: &SpawnAsset, inside: bool) -> Result<Vec3, String> {
    let position = match (request.position, request.viewport) {
        (Some(position), _) => Vec3::from_array(position),
        (None, _) if inside => Vec3::ZERO,
        (None, None) if let Some(at) = request.ground => return Ok(crate::editing::ground_at(world, at.into())),
        (None, viewport) => point_at(world, viewport.map(Vec2::from_array))?,
    };
    let snap = world.get_resource::<EditorState>().and_then(|state| state.snap.translate);
    Ok(match snap {
        Some(step) if step > 0.0 => (position / step).round() * step,
        _ => position,
    })
}

/// Where something dropped at `viewport` (0..1 in the game window) goes.
pub(crate) fn point_at(world: &mut World, viewport: Option<Vec2>) -> Result<Vec3, String> {
    let (point, ray) = world.run_system_cached_with(drop_point, viewport).map_err(|err| err.to_string())?;
    // The terrain is not a mesh to hit: ask it.
    Ok(match ray.and_then(|(ray, limit)| Some((ray, SurfaceRaycasts::cast(world, ray)?.1, limit))) {
        Some((ray, distance, limit)) if distance < limit => ray.get_point(distance),
        _ => point,
    })
}

/// The ground in the middle of the view, when it is near enough to be seen well.
#[cfg(feature = "gameplay")]
pub(crate) fn surface_in_view(world: &mut World) -> Option<Vec3> {
    const FAR: f32 = 60.0;
    let eye = world.query_filtered::<&GlobalTransform, With<EditorCamera>>().iter(world).next()?.translation();
    let point = point_at(world, Some(Vec2::splat(0.5))).ok()?;
    (point.distance(eye) < FAR).then_some(point)
}

/// The world point under `viewport` (0..1 in the game window), with the
/// ray and the distance at which it touched a mesh.
fn drop_point(
    In(viewport): In<Option<Vec2>>,
    mut ray_cast: MeshRayCast,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    window: Query<&Window, With<PrimaryWindow>>,
    editor_only: Query<(), With<EditorOnly>>,
) -> (Vec3, Option<(Ray3d, f32)>) {
    let Ok((camera, camera_transform)) = camera.single() else {
        return (Vec3::ZERO, None);
    };
    let in_front = camera_transform.translation() + camera_transform.forward().as_vec3() * FALLBACK_DISTANCE;
    let (Some(viewport), Ok(window)) = (viewport, window.single()) else {
        return (in_front, None);
    };
    let logical = Vec2::new(viewport.x * window.width(), viewport.y * window.height());
    let Ok(ray) = camera.viewport_to_world(camera_transform, logical) else {
        return (in_front, None);
    };
    // Editor gizmos and helpers do not count.
    let filter = |entity: Entity| editor_only.get(entity).is_err();
    let settings = MeshRayCastSettings::default()
        .with_visibility(RayCastVisibility::VisibleInView)
        .with_filter(&filter);
    if let Some((_, hit)) = ray_cast.cast_ray(ray, &settings).first() {
        return (hit.point, Some((ray, hit.distance)));
    }
    // Nothing under the cursor: the ground at height 0, if the ray goes down.
    if ray.direction.z < -1e-4 {
        let distance = -ray.origin.z / ray.direction.z;
        if distance > 0.0 && distance < 500.0 {
            return (ray.get_point(distance), Some((ray, f32::INFINITY)));
        }
    }
    (ray.get_point(FALLBACK_DISTANCE), Some((ray, f32::INFINITY)))
}

/// The paths to reload with the models behind them: `rock.glb.facet` and
/// `rock.glb.facet_pages` stand for `rock.glb`, and every model in `toggled`
/// (Facet turned on or off) is reloaded too.
fn with_facet_models(mut paths: Vec<String>, toggled: &[String]) -> Vec<String> {
    let models: Vec<String> = paths
        .iter()
        .filter_map(|path| path.strip_suffix(".facet").or_else(|| path.strip_suffix(".facet_pages")))
        .map(str::to_owned)
        .chain(toggled.iter().cloned())
        .collect();
    for model in models {
        if !paths.contains(&model) {
            paths.push(model);
        }
    }
    paths
}

pub(crate) fn file_stem(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.rsplit_once('.').map_or(file, |(stem, _)| stem).to_owned()
}

fn reload_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut request: ReloadAssets = parse_params(params)?;
    let manifest = match world.get_resource::<ProjectAssets>() {
        Some(assets) => assets.reload_manifest().map_err(|err| internal_error(format!("{err:#}")))?,
        None => false,
    };
    // Assets with a new name: the level follows them now that the manifest has
    // it. A moved model is then spawned again from the new path.
    let followed = crate::used_assets::follow_moves(world, &request.moved);
    if !request.moved.is_empty() {
        crate::actors::definition::follow_moves(world, &request.moved);
    }
    crate::play::follow_moves(world, &request.moved);
    if !request.moved.is_empty() {
        crate::mosaic::level::follow_moves(world, &request.moved);
        crate::scene::follow_moves(world, &request.moved);
    }
    if followed > 0 {
        info!("{} assets moved: {followed} entities of the level follow them", request.moved.len());
    }
    for (_, to) in &request.moved {
        if is_instantiable(to) && !request.paths.contains(to) {
            request.paths.push(to.clone());
        }
    }
    // A model whose Facet switch changed: its instances are spawned again, so
    // their meshes go to Facet or come back from it.
    #[cfg(feature = "render")]
    if manifest && let Some(assets) = world.get_resource::<ProjectAssets>() {
        let fresh = assets.facet_sources();
        let old = world.get_resource::<oxide_render::facet::FacetSources>().map(|s| s.0.clone()).unwrap_or_default();
        let toggled: Vec<String> = fresh.0.symmetric_difference(&old).cloned().collect();
        request.paths = with_facet_models(std::mem::take(&mut request.paths), &toggled);
        world.insert_resource(fresh);
    }
    // The textures that are virtual now, or are not any more. Who loaded one that changed is
    // told to load it again below.
    #[cfg(feature = "render")]
    if manifest
        && let Some(fresh) = world.get_resource::<ProjectAssets>().map(ProjectAssets::tiled_textures)
        && let Some(tiled) = world.get_resource::<oxide_render::virtual_texture::stream::VirtualTextures>().cloned()
    {
        let names = tiled.paths();
        if tiled.set_tiled(fresh) {
            // Under the names they had until now.
            request.paths.extend(ProjectAssets::streamed_names(&Default::default(), names, &request.paths));
            if let Some(mut graphs) = world.get_resource_mut::<oxide_render::material_graph::GraphMaterials>() {
                graphs.textures_changed();
            }
        }
    }
    // The collision has a file of its own: it changes without the model.
    #[cfg(feature = "physics")]
    if manifest {
        crate::collision::recheck(world);
    }
    #[cfg(feature = "render")]
    if manifest {
        crate::mosaic::far::models_changed(world);
        #[cfg(feature = "terrain")]
        crate::procedural::models_changed(world);
    }
    let server = world.resource::<AssetServer>().clone();
    let mut reloaded = Vec::new();
    // The actors that changed: their instances follow them.
    request.paths.retain(|path| {
        let actor = oxide_protocol::actors::is_actor_file(path);
        if actor {
            let count = crate::actors::instance::changed(world, path, None);
            info!("actor reloaded: {path} ({count} instances)");
            reloaded.push(path.clone());
        }
        !actor
    });
    request.paths.retain(|path| {
        let collision = path.ends_with(".collision");
        if collision {
            reloaded.push(path.clone());
        }
        !collision
    });
    #[cfg(feature = "tarsia")]
    if crate::tarsia::reload_changed_scripts(world, &request.paths) {
        reloaded.push("tarsia.oxbc".to_owned());
    } else if reloaded.iter().any(|path| oxide_protocol::actors::is_actor_file(path)) {
        crate::tarsia::follow_actors(world);
    }
    // The instances of changed glTFs are regenerated from a new version.
    let assets = world.get_resource::<ProjectAssets>().cloned();
    let mut stale = Vec::new();
    if let Some(assets) = &assets {
        let mut instances = world.query::<(Entity, &AssetInstance)>();
        for path in request.paths.iter().filter(|path| is_instantiable(path)) {
            let users: Vec<Entity> =
                instances.iter(world).filter(|(_, instance)| instance.path == *path).map(|(entity, _)| entity).collect();
            #[cfg(feature = "terrain")]
            let plants = world.get_resource_mut::<oxide_terrain::foliage::Foliage>().is_some_and(|mut foliage| foliage.reload(path));
            #[cfg(not(feature = "terrain"))]
            let plants = false;
            if users.is_empty() && !plants {
                continue;
            }
            assets.bump(path);
            info!("asset reloaded: {path} ({} instances)", users.len());
            stale.extend(users);
            reloaded.push(path.clone());
        }
    }
    if !stale.is_empty() {
        let mut parts = world.query::<(Entity, &AssetPart)>();
        let old: Vec<Entity> =
            parts.iter(world).filter(|(_, part)| stale.contains(&part.instance)).map(|(entity, _)| entity).collect();
        for part in old {
            if let Ok(part) = world.get_entity_mut(part) {
                part.despawn();
            }
        }
        for instance in stale {
            if let Ok(mut entity) = world.get_entity_mut(instance) {
                entity.remove::<(WorldAssetRoot, WorldInstance)>();
                if let Some(mut data) = entity.get_mut::<AssetInstance>() {
                    data.set_changed();
                }
            }
        }
    }
    #[cfg(feature = "render")]
    if let Some(streamed) = world.get_resource::<oxide_render::texture_streaming::StreamedTextures>()
        && let Some(tiled) = world.get_resource::<oxide_render::virtual_texture::stream::VirtualTextures>()
    {
        let mut names = ProjectAssets::streamed_names(streamed, tiled.paths(), &request.paths);
        names.retain(|name| !request.paths.contains(name));
        request.paths.extend(names);
    }
    for path in request.paths {
        if reloaded.contains(&path) || path.ends_with(".oxbc") {
            continue;
        }
        // `reload` acts only on what is loaded, even if only a sub-asset
        // stayed alive (the `#Scene0` scene of an instantiated glTF).
        let root = bevy::asset::AssetPath::from(path.clone());
        let loaded = !server.get_path_ids(root.clone()).is_empty()
            || !server.get_path_ids(GltfAssetLabel::Scene(0).from_asset(root.clone())).is_empty();
        server.reload(root);
        if !loaded {
            continue;
        }
        info!("asset reloaded: {path}");
        reloaded.push(path);
    }
    serde_json::to_value(ReloadedAssets { reloaded, manifest }).map_err(|err| internal_error(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facet_files_reload_their_model() {
        let paths = with_facet_models(
            vec!["rocks/boulder.glb.facet".into(), "rocks/boulder.glb.facet_pages".into(), "props/chair.gltf".into()],
            &["trees/oak.gltf".into(), "props/chair.gltf".into()],
        );
        assert_eq!(
            paths,
            ["rocks/boulder.glb.facet", "rocks/boulder.glb.facet_pages", "props/chair.gltf", "rocks/boulder.glb", "trees/oak.gltf"]
        );
    }

    #[test]
    fn stems_and_kinds() {
        assert_eq!(file_stem("props/chair.gltf"), "chair");
        assert_eq!(file_stem("scene.glb"), "scene");
        assert!(is_instantiable("a/B.GLTF"));
        assert!(!is_instantiable("a/b.png"));
    }

    #[test]
    fn instance_parts_stay_out_of_saved_scenes() {
        let mut app = App::new();
        app.add_plugins(TransformPlugin);
        app.register_type::<AssetInstance>().register_type::<Name>().register_type::<AssetPart>();
        let world = app.world_mut();
        let root = world
            .spawn((Name::new("Chair"), Transform::default(), AssetInstance { path: "props/chair.gltf".into() }))
            .id();
        world.spawn((Name::new("Mesh"), Transform::default(), ChildOf(root), AssetPart { instance: root }));
        let (text, saved) = crate::scene::serialize(world).unwrap();
        assert_eq!(saved.entities, 1, "{text}");
        assert!(text.contains("props/chair.gltf"));
        assert!(!text.contains("Children"), "{text}");
    }

    /// A glTF instantiated by the game code: after save and reload it is still seen.
    #[test]
    fn meshes_from_files_survive_save_and_load() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin));
        app.init_asset::<Mesh>().register_asset_reflect::<Mesh>().register_type::<Mesh3d>().register_type::<Name>();
        let world = app.world_mut();
        let mesh = world.resource::<AssetServer>().load::<Mesh>("house.gltf#Mesh0/Primitive0");
        world.spawn((Name::new("Wall"), Transform::default(), Mesh3d(mesh)));
        world.spawn((Name::new("Code"), Transform::default(), Mesh3d::default()));
        let (text, _) = crate::scene::serialize(world).unwrap();
        crate::scene::replace_scene(world, &text, "levels/test.scn.ron").unwrap();
        let meshes: Vec<String> = world
            .query::<&Mesh3d>()
            .iter(world)
            .filter_map(|mesh| mesh.0.path().map(ToString::to_string))
            .collect();
        assert_eq!(meshes, ["house.gltf#Mesh0/Primitive0"], "{text}");
    }

    /// An object put under a model stays its child after save and reload.
    #[test]
    fn children_of_an_instance_survive_save_and_load() {
        let mut app = App::new();
        app.add_plugins(TransformPlugin);
        app.register_type::<AssetInstance>().register_type::<Name>();
        let world = app.world_mut();
        let table = world.spawn((Name::new("Table"), Transform::default(), AssetInstance { path: "props/table.gltf".into() })).id();
        world.spawn((Name::new("Lamp"), Transform::default(), ChildOf(table)));
        let (text, _) = crate::scene::serialize(world).unwrap();
        crate::scene::replace_scene(world, &text, "levels/test.scn.ron").unwrap();
        let children: Vec<usize> = world.query_filtered::<&Children, With<AssetInstance>>().iter(world).map(|c| c.len()).collect();
        assert_eq!(children, [1], "{text}");
    }

    /// Only what the model brought is a piece of it, not the objects under it.
    #[test]
    fn objects_under_a_model_are_not_its_pieces() {
        use bevy::world_serialization::{WorldAsset, WorldSerializationPlugin};
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin, WorldSerializationPlugin));
        app.register_type::<Name>().add_observer(mark_parts);
        let mut model = World::new();
        let node = model.spawn((Name::new("Node"), Transform::default())).id();
        model.spawn((Name::new("Mesh"), Transform::default(), ChildOf(node)));
        let model = app.world_mut().resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(model));
        let world = app.world_mut();
        let table = world.spawn((Name::new("Table"), Transform::default(), AssetInstance { path: "props/table.glb".into() }, WorldAssetRoot(model))).id();
        let lamp = world.spawn((Name::new("Lamp"), Transform::default(), ChildOf(table))).id();
        world.spawn((Name::new("Bulb"), Transform::default(), ChildOf(lamp)));
        for _ in 0..3 {
            app.update();
        }
        let world = app.world_mut();
        let mut parts: Vec<String> = world.query_filtered::<&Name, With<AssetPart>>().iter(world).map(ToString::to_string).collect();
        parts.sort();
        assert_eq!(parts, ["Mesh", "Node"]);
    }

    /// A game glTF saved while loading is instantiated again; a scene
    /// saved earlier, without a path, is still read.
    #[test]
    fn scenes_created_by_the_game_are_instantiated_again() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin));
        app.init_asset::<bevy::world_serialization::WorldAsset>().init_resource::<WorldInstanceSpawner>();
        app.register_type::<ImportedScene>().register_type::<Name>().add_systems(PostUpdate, (mark_imported_scenes, reload_scenes).chain());
        let root = WorldAssetRoot(app.world().resource::<AssetServer>().load("hero.glb#Scene0"));
        app.world_mut().spawn((Name::new("Hero"), Transform::default(), root));
        app.update();
        let (text, _) = crate::scene::serialize(app.world_mut()).unwrap();
        crate::scene::replace_scene(app.world_mut(), &text, "levels/test.scn.ron").unwrap();
        app.update();
        let paths = |world: &mut World| -> Vec<String> {
            world.query::<&WorldAssetRoot>().iter(world).filter_map(|root| root.0.path().map(ToString::to_string)).collect()
        };
        assert_eq!(paths(app.world_mut()), ["hero.glb#Scene0"], "{text}");

        let old = text.lines().filter(|line| !line.contains("hero.glb")).collect::<Vec<_>>().join("\n");
        assert!(!old.contains("hero.glb"), "{old}");
        crate::scene::replace_scene(app.world_mut(), &old, "levels/test.scn.ron").unwrap();
        app.update();
        assert!(paths(app.world_mut()).is_empty());
    }
}
