//! The `oxide.terrain.*` methods, the saving of terrains in the Content and their
//! recovery copy.

use crate::core::TerrainData;
use crate::core::heightmap::Heightmap;
use crate::foliage::Foliage;
use crate::query::TerrainQuery;
use crate::render::TerrainGpus;
use crate::store::{Saved, Terrain, TerrainState, Terrains, encode, normalize};
use crate::tool::{self, TerrainTool};
use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::tasks::ComputeTaskPool;
use oxide_protocol::editing::EntityId;
use oxide_protocol::terrain::*;
use oxide_remote::editor::EditorState;
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The project's `Content` folder. Without it (shipped game) nothing is saved.
#[derive(Resource, Clone)]
pub struct TerrainContent(pub PathBuf);

pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::STATE, state)
        .with_method(methods::CREATE, create_method)
        .with_method(methods::SET, set)
        .with_method(methods::SEEK, seek)
        .with_method(methods::TOOL, set_tool)
        .with_method(methods::STROKE, stroke)
        .with_method(methods::IMPORT, import)
        .with_method(methods::SAMPLE, sample)
        .with_method(methods::AREA, area)
        .with_method(methods::SCATTER, scatter)
}

fn reply<T: serde::Serialize>(value: T) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

/// During Play the edits would vanish at Stop.
fn editing(world: &World) -> Result<(), bevy::remote::BrpError> {
    match world.get_resource::<EditorState>() {
        Some(state) if state.playing => Err(invalid_params("stop playing to edit the terrain")),
        _ => Ok(()),
    }
}

fn loaded<'w>(world: &'w mut World, asset: &str) -> Result<Mut<'w, Terrains>, bevy::remote::BrpError> {
    if world.resource::<Terrains>().get(asset).is_none() {
        return Err(invalid_params(format!("there is no terrain {asset} in the level")));
    }
    Ok(world.resource_mut::<Terrains>())
}

fn state(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut scene = world.query::<(Entity, &Terrain, Option<&Name>)>();
    let terrains = world.resource::<Terrains>();
    let foliage = world.resource::<Foliage>();
    let mut list: Vec<TerrainInfo> = scene
        .iter(world)
        .map(|(entity, terrain, name)| {
            let state = terrains.get(&terrain.asset);
            TerrainInfo {
                entity: entity.to_bits(),
                name: name.map_or_else(|| "Terrain".to_owned(), |name| name.as_str().to_owned()),
                asset: normalize(&terrain.asset),
                def: state.map(|state| state.def().clone()),
                failed: terrains.failed(&terrain.asset),
                unsaved: state.is_some_and(TerrainState::unsaved),
                painted: state.iter().flat_map(|state| &state.data().plants).map(|(kind, plants)| (kind.clone(), plants.len())).collect(),
                visible_plants: foliage.plants(entity),
                virtual_texture_problem: virtual_texture_problem(world, state, &terrain.asset),
            }
        })
        .collect();
    list.sort_by_key(|info| info.entity);
    reply(TerrainList { terrains: list, tool: ToolState { brush: world.resource::<TerrainTool>().brush.clone(), preview_at_center: false } })
}

/// The layers that change by themselves, for who wonders why the pages are not read.
fn virtual_texture_problem(world: &World, state: Option<&TerrainState>, asset: &str) -> String {
    let changing = world.get_resource::<TerrainGpus>().map(|gpus| gpus.changing_layers(asset)).unwrap_or_default();
    match state {
        Some(state) if state.def().virtual_texture.enabled && !changing.is_empty() => format!(
            "The material of {} changes by itself or gives off light: it cannot be drawn once and kept, so the terrain works out its layers at every pixel",
            changing.join(", ")
        ),
        _ => String::new(),
    }
}

fn create_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: CreateTerrain = parse_params(params)?;
    editing(world)?;
    let asset = new_asset(world, &request).map_err(invalid_params)?;
    let entity = world.spawn((Name::new("Terrain"), Terrain::new(asset))).id();
    reply(EntityId { entity: entity.to_bits() })
}

/// A new terrain; returns the name of its file, which is written when the
/// level is saved.
pub fn new_asset(world: &mut World, request: &CreateTerrain) -> Result<String, String> {
    let mut def = request.def.clone().unwrap_or_default();
    let mut data = None;
    if let Some(file) = &request.heightmap {
        let map = read_heightmap(file)?;
        def.chunks = map.chunks();
        def.sanitize();
        data = Some(with_heights(&def, &TerrainData::flat(&def), &map));
    }
    let asset = match normalize(&request.asset) {
        empty if empty.is_empty() => free_name(world),
        path if path.ends_with(&format!(".{EXTENSION}")) => path,
        path => format!("{path}.{EXTENSION}"),
    };
    if exists(world, &asset) {
        return Err(format!("{asset} already exists"));
    }
    world.resource_mut::<Terrains>().insert(&asset, def, data);
    Ok(asset)
}

fn exists(world: &World, asset: &str) -> bool {
    world.resource::<Terrains>().get(asset).is_some()
        || world.get_resource::<TerrainContent>().is_some_and(|content| content.0.join(asset).exists())
}

fn free_name(world: &World) -> String {
    let mut name = format!("terrains/terrain.{EXTENSION}");
    let mut number = 2;
    while exists(world, &name) {
        name = format!("terrains/terrain_{number}.{EXTENSION}");
        number += 1;
    }
    name
}

fn read_heightmap(file: &str) -> Result<Heightmap, String> {
    let bytes = std::fs::read(file).map_err(|err| format!("{file}: {err}"))?;
    Heightmap::read(file, &bytes)
}

fn with_heights(def: &TerrainDef, data: &TerrainData, map: &Heightmap) -> TerrainData {
    let mut data = data.resized(def);
    data.heights = map.resampled(data.size);
    data
}

fn set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SetTerrain = parse_params(params)?;
    editing(world)?;
    let mut terrains = loaded(world, &request.asset)?;
    let state = terrains.get_mut(&request.asset).unwrap();
    let mut def = request.def;
    def.sanitize();
    let data = follow(state, &def);
    reply(replace(state, def, data, "Terrain Settings"))
}

/// What is painted follows the removed layers and the removed or renamed plants.
fn follow(state: &TerrainState, def: &TerrainDef) -> Option<TerrainData> {
    let (old, new) = (&state.def().layers, &def.layers);
    // Which one is missing: the first that no longer matches.
    let layer = (0..old.len()).find(|&i| new.get(i) != old.get(i)).filter(|_| new.len() + 1 == old.len());
    let (old, new) = (&state.def().foliage, &def.foliage);
    // Same place, other name: it is the same plant.
    let renamed = |name: &String| {
        let i = old.iter().position(|kind| kind.name == *name).filter(|_| new.len() == old.len())?;
        Some(new[i].name.clone())
    };
    let gone: Vec<String> = state.data().plants.keys().filter(|name| !new.iter().any(|kind| kind.name == **name)).cloned().collect();
    if layer.is_none() && gone.is_empty() {
        return None;
    }
    let mut data = state.data().resized(def);
    if let Some(layer) = layer {
        data.remove_layer(layer);
    }
    for name in gone {
        if let (Some(plants), Some(to)) = (data.plants.remove(&name), renamed(&name)) {
            data.plants.insert(to, plants);
        }
    }
    Some(data)
}

fn replace(state: &mut TerrainState, def: TerrainDef, data: Option<TerrainData>, label: &str) -> Option<TerrainEdit> {
    let before = state.position();
    let after = state.replace(def, data)?;
    Some(TerrainEdit { asset: state.path.clone(), epoch: state.epoch(), before, after, label: label.to_owned() })
}

fn seek(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SeekTerrain = parse_params(params)?;
    editing(world)?;
    let mut terrains = loaded(world, &request.asset)?;
    let state = terrains.get_mut(&request.asset).unwrap();
    if state.epoch() != request.epoch {
        return Err(invalid_params("the terrain was reloaded after this change"));
    }
    state.seek(request.position);
    Ok(Value::Null)
}

fn set_tool(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ToolState = parse_params(params)?;
    let mut tool = world.resource_mut::<TerrainTool>();
    tool.brush = request.brush;
    tool.preview_at_center = request.preview_at_center;
    Ok(Value::Null)
}

fn stroke(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: StrokeTerrain = parse_params(params)?;
    editing(world)?;
    let wanted = normalize(&request.asset);
    let mut scene = world.query::<(&Terrain, &GlobalTransform)>();
    let found = scene.iter(world).find(|(terrain, _)| wanted.is_empty() || normalize(&terrain.asset) == wanted);
    let Some((asset, at)) = found.map(|(terrain, at)| (terrain.asset.clone(), *at)) else {
        return Err(invalid_params("there is no such terrain in the level"));
    };
    let mut terrains = loaded(world, &asset)?;
    reply(tool::stroke(terrains.get_mut(&asset).unwrap(), &at, &request.brush, &request.points, request.seconds.clamp(0.0, 60.0)))
}

fn import(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ImportHeightmap = parse_params(params)?;
    editing(world)?;
    let map = read_heightmap(&request.file).map_err(invalid_params)?;
    let mut terrains = loaded(world, &request.asset)?;
    let state = terrains.get_mut(&request.asset).unwrap();
    let mut def = state.def().clone();
    def.chunks = map.chunks();
    let data = with_heights(&def, state.data(), &map);
    reply(replace(state, def, Some(data), "Import Heightmap"))
}

fn sample(In(params): In<Option<Value>>, ground: TerrainQuery, entities: Query<&GlobalTransform>) -> BrpResult {
    let request: SampleTerrain = parse_params(params)?;
    let (at, distant) = match request.entity {
        Some(bits) => {
            let entity = Entity::try_from_bits(bits).and_then(|entity| entities.get(entity).ok());
            (entity.ok_or_else(|| invalid_params("there is no such entity"))?.translation(), true)
        }
        None => (Vec3::new(request.x, request.y, request.z.unwrap_or(0.0)), request.z.is_some()),
    };
    let Some(point) = ground.point(at) else { return reply(TerrainSample::default()) };
    reply(TerrainSample {
        height: Some(point.position.z),
        normal: Some(point.normal.to_array()),
        slope: Some(point.slope()),
        distance: distant.then_some(at.z - point.position.z),
        layers: point.layers.to_vec(),
    })
}

fn area(In(params): In<Option<Value>>, ground: TerrainQuery) -> BrpResult {
    let request: AreaTerrain = parse_params(params)?;
    reply(ground.area(Vec2::new(request.x, request.y), request.radius))
}

fn scatter(In(params): In<Option<Value>>, ground: TerrainQuery) -> BrpResult {
    let request: TerrainScatter = parse_params(params)?;
    let points = ground.scatter(&request).into_iter();
    reply(
        points
            .map(|p| ScatterPoint { position: p.position.to_array(), normal: p.normal.to_array(), slope: p.slope() })
            .collect::<Vec<_>>(),
    )
}

// ---------------------------------------------------------------------------
// Saving

/// The modified terrains that the level uses.
fn modified(world: &mut World) -> Vec<String> {
    let mut scene = world.query::<&Terrain>();
    let mut paths: Vec<String> = scene.iter(world).map(|terrain| normalize(&terrain.asset)).collect();
    paths.sort();
    paths.dedup();
    let terrains = world.resource::<Terrains>();
    paths.retain(|path| terrains.get(path).is_some_and(TerrainState::unsaved));
    paths
}

fn write(directory: &Path, files: &crate::store::TerrainFiles) -> Result<(), String> {
    let path = directory.join(&files.path);
    let data = directory.join(data_path(&files.path));
    let put = |path: &Path, bytes: &[u8]| {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // First next to it, then in its place: an interruption does not leave half a file.
        let partial = path.with_extension("partial");
        std::fs::write(&partial, bytes)?;
        std::fs::rename(&partial, path)
    };
    // First the data: whoever sees the definition finds it too.
    put(&data, &files.data).map_err(|err| format!("{}: {err}", data.display()))?;
    put(&path, files.definition.as_bytes()).map_err(|err| format!("{}: {err}", path.display()))
}

/// Writes the modified terrains of the level into the Content. Called when saving the scene.
pub fn save(world: &mut World) -> Result<(), String> {
    let Some(content) = world.get_resource::<TerrainContent>().cloned() else { return Ok(()) };
    let paths = modified(world);
    let mut terrains = world.resource_mut::<Terrains>();
    let snapshots: Vec<_> = paths.iter().filter_map(|path| Some(terrains.get(path)?.snapshot())).collect();
    let files = ComputeTaskPool::get_or_init(Default::default).scope(|scope| {
        for snapshot in snapshots {
            scope.spawn(async move { encode(snapshot) });
        }
    });
    for files in files {
        write(&content.0, &files)?;
        if let Some(state) = terrains.get_mut(&files.path) {
            state.saved(&files);
        }
        info!("terrain saved: {}", files.path);
    }
    Ok(())
}

/// Where the copy of the unsaved terrains is kept, for when the game restarts.
fn recovery(world: &World) -> Option<PathBuf> {
    Some(world.get_resource::<TerrainContent>()?.0.parent()?.join(".oxide/recovery/terrain"))
}

/// Copies the modified terrains out of the Content: the game that restarts (after
/// a build or an error) picks them up with [`recover`]. With `wait` it returns
/// only when the files are there.
pub fn keep_copy(world: &mut World, wait: bool) {
    let Some(directory) = recovery(world) else { return };
    let paths = modified(world);
    let mut terrains = world.resource_mut::<Terrains>();
    // The copies of terrains saved or removed in the meantime are no longer needed.
    let kept: Vec<PathBuf> = paths.iter().map(|path| directory.join(path)).collect();
    for old in copies(&directory) {
        if !kept.contains(&old) {
            let _ = std::fs::remove_file(old.with_extension(DATA_EXTENSION));
            let _ = std::fs::remove_file(old);
        }
    }
    for path in paths {
        let Some(state) = terrains.get_mut(&path) else { continue };
        if !state.take_changed_since_copy() {
            continue;
        }
        let snapshot = state.snapshot();
        let directory = directory.clone();
        let copy = move || {
            if let Err(err) = write(&directory, &encode(snapshot)) {
                warn!("terrain: {err}");
            }
        };
        if wait {
            copy();
        } else {
            bevy::tasks::IoTaskPool::get_or_init(Default::default).spawn(async move { copy() }).detach();
        }
    }
}

fn copies(directory: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(copies(&path));
        } else if path.extension().is_some_and(|e| e == EXTENSION) {
            out.push(path);
        }
    }
    out
}

/// Picks up the terrains of the recovery copy.
pub fn recover(world: &mut World) {
    let Some(directory) = recovery(world) else { return };
    for file in copies(&directory) {
        let Ok(relative) = file.strip_prefix(&directory) else { continue };
        let asset = normalize(&relative.to_string_lossy());
        let read = || -> Result<(TerrainDef, TerrainData), String> {
            let def = TerrainDef::from_ron(&std::fs::read_to_string(&file).map_err(|e| e.to_string())?)?;
            let data = std::fs::read(file.with_extension(DATA_EXTENSION)).map_err(|e| e.to_string())?;
            Ok((def, TerrainData::decode(&data)?))
        };
        match read() {
            Ok((def, data)) => {
                info!("terrain recovered: {asset}");
                world.resource_mut::<Terrains>().insert(&asset, def, Some(data));
            }
            Err(err) => warn!("terrain: {asset}: {err}"),
        }
    }
}

/// Another level is opened: the unsaved edits are lost, as for entities.
pub fn forget(world: &mut World) {
    if let Some(directory) = recovery(world) {
        let _ = std::fs::remove_dir_all(directory);
    }
    world.resource_mut::<Terrains>().clear();
}

/// The terrains as they were at Play.
#[derive(Resource)]
struct BeforePlay(Vec<Saved>);

pub fn play_started(world: &mut World) {
    // A game without the terrain plugin has nothing to remember.
    let Some(terrains) = world.get_resource::<Terrains>() else { return };
    let saved = terrains.iter().map(TerrainState::remember).collect();
    world.insert_resource(BeforePlay(saved));
}

pub fn play_stopped(world: &mut World) {
    let Some(BeforePlay(saved)) = world.remove_resource() else { return };
    let mut terrains = world.resource_mut::<Terrains>();
    for saved in saved {
        if let Some(state) = terrains.get_mut(saved.path()) {
            state.restore(saved);
        }
    }
}
