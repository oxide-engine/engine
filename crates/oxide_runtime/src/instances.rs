//! Istanze di asset del progetto nella scena.
//!
//! Un glTF trascinato dal Content Browser diventa un'entità con
//! [`AssetInstance`]: un componente di soli dati (il percorso logico), come
//! [`crate::primitives::Shape`]. Un sistema ne ricava il `WorldAssetRoot` che
//! fa comparire la scena del glTF. Così l'istanza si salva nelle scene, si
//! copia, si duplica e torna indietro con l'annulla come ogni altra entità.
//!
//! Le entità create dalla scena del glTF sono marcate [`AssetPart`]: non
//! entrano nelle scene salvate (le ricrea l'istanza), l'Outliner non le
//! mostra e un click su una di loro seleziona l'istanza.
//!
//! Dopo un reimport l'editor chiama `oxide.asset.reload`: il manifest dei
//! processati si rilegge e gli asset cambiati si ricaricano; Bevy rigenera da
//! solo le istanze delle scene modificate.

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

/// Un asset del progetto messo nella scena. Per ora i glTF (la loro prima scena).
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct AssetInstance {
    /// Percorso logico in `Content`, per esempio `props/sedia.gltf`.
    pub path: String,
}

/// Distanza dalla camera dell'editor quando il punto di rilascio non tocca nulla.
const FALLBACK_DISTANCE: f32 = 5.0;

/// Una scena glTF istanziata dal gioco con `WorldAssetRoot` di Bevy. Serve
/// a riconoscerla (l'editor le dà l'icona di scena) anche dopo il
/// Play-In-Editor, che non rimette `WorldAssetRoot` per non istanziarla due
/// volte, e nelle scene salvate.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct ImportedScene {
    /// Solo nelle scene salvate: il file da istanziare di nuovo al
    /// caricamento (vedi [`reloadable_scenes`]). Vuoto: i pezzi sono salvati
    /// uno per uno.
    pub path: String,
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<ImportedScene>()
        .add_systems(PostUpdate, (instantiate, mark_imported_scenes, reload_scenes))
        .add_observer(mark_parts);
}

fn mark_imported_scenes(
    mut commands: Commands,
    roots: Query<Entity, (Added<bevy::world_serialization::WorldAssetRoot>, Without<ImportedScene>)>,
) {
    for root in &roots {
        commands.entity(root).insert(ImportedScene::default());
    }
}

/// Una scena salvata chiede di istanziare di nuovo il suo file.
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

/// I glTF istanziati dal gioco che una scena salva come riferimento al file, e
/// i loro pezzi, che allora restano fuori. Sono quelli animati, perché
/// scheletro e animazioni non si possono scrivere pezzo per pezzo, e quelli
/// ancora in caricamento, che pezzi non ne hanno. Se qualcosa è attaccato a un
/// pezzo (una spada alla mano) si salvano i pezzi, per non perderlo.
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

/// `true` per i file che si possono istanziare.
pub fn is_instantiable(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".gltf") || lower.ends_with(".glb")
}

/// I documenti della UI (`.oxui`) si mettono nella scena come radici UI.
pub fn is_ui_document(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".oxui")
}

/// Gaussian splat sources (`AssetKind::Splat`) go in the level as Gaussian Splats.
pub fn is_splat(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".ply") || lower.ends_with(".spz")
}

/// I suoni (`AssetKind::Audio`) si mettono nella scena come Audio Emitter.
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

/// La scena del glTF è comparsa (anche di nuovo, dopo una ricarica): i suoi
/// nodi diventano pezzi dell'istanza.
fn mark_parts(
    ready: On<WorldInstanceReady>,
    instances: Query<(), With<AssetInstance>>,
    children: Query<&Children>,
    mut commands: Commands,
) {
    let instance = ready.entity;
    if instances.get(instance).is_err() {
        return;
    }
    for part in children.iter_descendants(instance) {
        commands.entity(part).insert(AssetPart { instance });
    }
}

fn spawn_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SpawnAsset = parse_params(params)?;
    let entity = spawn(world, &request).map_err(invalid_params)?;
    serde_json::to_value(EntityId { entity: entity.to_bits() }).map_err(|err| internal_error(err.to_string()))
}

/// Crea l'istanza: nel punto indicato, dove il raggio dal punto del viewport
/// incontra la scena (o il piano a quota 0), o davanti alla camera.
pub fn spawn(world: &mut World, request: &SpawnAsset) -> Result<Entity, String> {
    let sound = is_sound(&request.path);
    let ui = is_ui_document(&request.path);
    let splat = is_splat(&request.path);
    if !is_instantiable(&request.path) && !sound && !ui && !splat {
        return Err(format!("{}: only glTF scenes, sounds, UI documents and Gaussian splats can be placed in the level", request.path));
    }
    // A splat is imported to `<source>.oxsplat`.
    let imported = if splat { format!("{}.oxsplat", request.path) } else { request.path.clone() };
    if let Some(assets) = world.get_resource::<ProjectAssets>()
        && !assets.contains(&imported)
    {
        return Err(format!("{} is not among the imported assets of the project", request.path));
    }
    let position = match (request.position, request.viewport) {
        (Some(position), _) => Vec3::from_array(position),
        (None, viewport) => {
            let (point, ray) = world
                .run_system_cached_with(drop_point, viewport.map(Vec2::from_array))
                .map_err(|err| err.to_string())?;
            // Il terreno non è una mesh da colpire: si chiede a lui.
            match ray.and_then(|(ray, limit)| Some((ray, SurfaceRaycasts::cast(world, ray)?.1, limit))) {
                Some((ray, distance, limit)) if distance < limit => ray.get_point(distance),
                _ => point,
            }
        }
    };
    let snap = world.get_resource::<EditorState>().and_then(|state| state.snap.translate);
    let position = match snap {
        Some(step) if step > 0.0 => (position / step).round() * step,
        _ => position,
    };
    let name = request.name.clone().unwrap_or_else(|| file_stem(&request.path));
    // Un suono diventa un Audio Emitter con quella clip.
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
    // Un documento della UI diventa una radice UI.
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

/// Il punto del mondo sotto `viewport` (0..1 nella finestra del gioco), con il
/// raggio e la distanza a cui ha toccato una mesh.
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
    // I gizmo e gli aiuti dell'editor non contano.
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

fn file_stem(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.rsplit_once('.').map_or(file, |(stem, _)| stem).to_owned()
}

fn reload_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ReloadAssets = parse_params(params)?;
    let manifest = match world.get_resource::<ProjectAssets>() {
        Some(assets) => assets.reload_manifest().map_err(|err| internal_error(format!("{err:#}")))?,
        None => false,
    };
    let server = world.resource::<AssetServer>().clone();
    let mut reloaded = Vec::new();
    #[cfg(feature = "tarsia")]
    if crate::tarsia::reload_changed_scripts(world, &request.paths) {
        reloaded.push("tarsia.oxbc".to_owned());
    }
    // Le istanze dei glTF cambiati si rigenerano da una versione nuova.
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
    for path in request.paths {
        if reloaded.contains(&path) || path.ends_with(".oxbc") {
            continue;
        }
        // `reload` agisce solo su ciò che è caricato, anche se è rimasto vivo
        // solo un sotto-asset (la scena `#Scene0` di un glTF istanziato).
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
    fn stems_and_kinds() {
        assert_eq!(file_stem("props/sedia.gltf"), "sedia");
        assert_eq!(file_stem("scena.glb"), "scena");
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
            .spawn((Name::new("Sedia"), Transform::default(), AssetInstance { path: "props/sedia.gltf".into() }))
            .id();
        world.spawn((Name::new("Mesh"), Transform::default(), ChildOf(root), AssetPart { instance: root }));
        let (text, saved) = crate::scene::serialize(world).unwrap();
        assert_eq!(saved.entities, 1, "{text}");
        assert!(text.contains("props/sedia.gltf"));
        assert!(!text.contains("Children"), "{text}");
    }

    /// Un glTF istanziato dal codice del gioco: dopo salva e ricarica si vede ancora.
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
        crate::scene::replace_scene(world, &text).unwrap();
        let meshes: Vec<String> = world
            .query::<&Mesh3d>()
            .iter(world)
            .filter_map(|mesh| mesh.0.path().map(ToString::to_string))
            .collect();
        assert_eq!(meshes, ["house.gltf#Mesh0/Primitive0"], "{text}");
    }

    /// Un oggetto messo sotto un modello resta suo figlio dopo salva e ricarica.
    #[test]
    fn children_of_an_instance_survive_save_and_load() {
        let mut app = App::new();
        app.add_plugins(TransformPlugin);
        app.register_type::<AssetInstance>().register_type::<Name>();
        let world = app.world_mut();
        let table = world.spawn((Name::new("Table"), Transform::default(), AssetInstance { path: "props/table.gltf".into() })).id();
        world.spawn((Name::new("Lamp"), Transform::default(), ChildOf(table)));
        let (text, _) = crate::scene::serialize(world).unwrap();
        crate::scene::replace_scene(world, &text).unwrap();
        let children: Vec<usize> = world.query_filtered::<&Children, With<AssetInstance>>().iter(world).map(|c| c.len()).collect();
        assert_eq!(children, [1], "{text}");
    }

    /// Un glTF del gioco salvato mentre carica si istanzia di nuovo; una scena
    /// salvata prima, senza percorso, si legge ancora.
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
        crate::scene::replace_scene(app.world_mut(), &text).unwrap();
        app.update();
        let paths = |world: &mut World| -> Vec<String> {
            world.query::<&WorldAssetRoot>().iter(world).filter_map(|root| root.0.path().map(ToString::to_string)).collect()
        };
        assert_eq!(paths(app.world_mut()), ["hero.glb#Scene0"], "{text}");

        let old = text.lines().filter(|line| !line.contains("hero.glb")).collect::<Vec<_>>().join("\n");
        assert!(!old.contains("hero.glb"), "{old}");
        crate::scene::replace_scene(app.world_mut(), &old).unwrap();
        app.update();
        assert!(paths(app.world_mut()).is_empty());
    }
}
