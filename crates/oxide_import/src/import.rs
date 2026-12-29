//! Import: from the sources in `Content` to the processed files in `.oxide/imported`.
//!
//! - PNG/JPEG textures → KTX2 BCn with mips and zstd supercompression, via `ctt`
//!   (the same compressor as Bevy 0.20's `CompressedImageSaver`). The role
//!   (color, alpha, normal, linear) comes from the glTF materials that use it.
//! - glTF → the same JSON with the image URIs rewritten to `.ktx2` and the
//!   zero-intensity lights removed. The `.bin` files stay identical.
//! - HDR → copied as they are.
//! - Gaussian splats (`.ply`, `.spz`) → `.oxsplat` (see `splat`).
//!
//! Each processed file is a blob whose name is the hash of (source, settings,
//! pipeline version): renaming a source costs nothing, changing
//! a setting redoes only what is needed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use oxide_project::gltf;
use oxide_project::manifest::MANIFEST_FILE;
use oxide_project::{
    AssetDatabase, AssetGuid, AssetKind, AssetRecord, Manifest, ManifestEntry, Project,
    TextureRole,
};
use rayon::prelude::*;
use serde_json::Value;

use crate::virtual_textures::{self, DEFAULT_VIRTUAL_TEXTURE_SIZE, TILES_VERSION, UdimSet};
use oxide_render::texture_files::tiles;

pub use ctt::Quality;

/// Changes whenever the texture compression changes: it invalidates their blobs.
/// glTF files do not need it, their blob is addressed by the JSON produced.
pub const TEXTURE_PIPELINE_VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct ImportOptions {
    pub quality: ctt::Quality,
    /// Ignores the cache and redoes everything.
    pub force: bool,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self { quality: ctt::Quality::Basic, force: false }
    }
}

impl ImportOptions {
    /// The options written in the project file (`[import] quality`).
    pub fn for_project(project: &Project) -> anyhow::Result<Self> {
        let quality = match project.config.import.quality.as_deref() {
            Some(name) => parse_quality(name)?,
            None => ctt::Quality::Basic,
        };
        Ok(Self { quality, force: false })
    }
}

/// Names of the compression qualities, from the fastest to the best.
pub const QUALITY_NAMES: [&str; 6] = ["ultrafast", "veryfast", "fast", "basic", "slow", "veryslow"];

pub fn parse_quality(name: &str) -> anyhow::Result<ctt::Quality> {
    Ok(match name {
        "ultrafast" => ctt::Quality::UltraFast,
        "veryfast" => ctt::Quality::VeryFast,
        "fast" => ctt::Quality::Fast,
        "basic" => ctt::Quality::Basic,
        "slow" => ctt::Quality::Slow,
        "veryslow" => ctt::Quality::VerySlow,
        other => bail!("unknown quality {other:?}: one of {}", QUALITY_NAMES.join(", ")),
    })
}

/// The logical paths whose processed file changed between two manifests (new or
/// with a different blob): the ones to reload in the game.
pub fn changed_paths(before: &Manifest, after: &Manifest) -> Vec<String> {
    after
        .entries
        .iter()
        .filter(|(path, entry)| before.entries.get(*path).is_none_or(|old| old.blob != entry.blob))
        .map(|(path, _)| path.clone())
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct ImportReport {
    pub textures_processed: usize,
    pub textures_cached: usize,
    /// Textures nothing uses yet: processed with the role their name
    /// suggests, so they are ready when a material picks them.
    pub textures_unreferenced: usize,
    /// Textures cut into tiles, new and from the cache.
    pub textures_virtual: usize,
    pub gltf_processed: usize,
    pub lights_removed: usize,
    /// glTF files whose point lights were merged: (path, result).
    pub lights_merged: Vec<(String, crate::lights::LightMerge)>,
    pub source_bytes: u64,
    pub output_bytes: u64,
    pub texture_time: Duration,
    pub total_time: Duration,
    pub warnings: Vec<String>,
    /// Errors of the Tarsia scripts (`path:line: [code] message`), also among the
    /// warnings. The import goes on without them; packaging stops on them.
    pub script_errors: Vec<String>,
    /// Files that could not be read or converted (`path: why`), also among the
    /// warnings. The import goes on without them; packaging stops on them.
    pub file_errors: Vec<String>,
    /// Models whose collision was made in this import.
    pub collisions_processed: usize,
    /// glTF files converted to virtualized geometry (Facet) and taken from the cache.
    pub facet_processed: usize,
    pub facet_cached: usize,
    /// Source triangles of the primitives converted in this import.
    pub facet_triangles: u64,
    pub facet_time: Duration,
    /// Gaussian splats converted in this import and taken from the cache.
    pub splats_processed: usize,
    pub splats_cached: usize,
    /// Splats written by this import.
    pub splat_count: u64,
    pub splat_time: Duration,
    /// Music tracks analysed in this import (`.oxbeat`).
    pub tracks_analysed: usize,
    pub track_time: Duration,
}

impl ImportReport {
    /// One file that did not come in: the others go on. What the last import made of
    /// it stays, so that a file saved halfway does not vanish from the level.
    fn file_failed(&mut self, record: &AssetRecord, logical: &str, error: &anyhow::Error, before: &Manifest, manifest: &mut Manifest) {
        let line = format!("{}: {error:#}", record.path);
        self.warnings.push(line.clone());
        self.file_errors.push(line);
        if let Some(entry) = before.entries.get(logical) {
            manifest.entries.insert(logical.to_owned(), entry.clone());
        }
    }
}

/// Texels of the pictures that are compressed at the same time: each takes some twenty bytes
/// of memory. One that is larger is compressed alone.
const TEXELS_AT_ONCE: u64 = 4 * 8192 * 8192;

/// Effective settings of a texture: they go into the cache key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TextureJob {
    role: TextureRole,
    max_size: Option<u32>,
}

/// A texture to import: an ordinary one, or a virtual one with the sides of its pictures.
struct TextureTask<'a> {
    record: &'a AssetRecord,
    job: TextureJob,
    virtual_size: Option<(u32, u32)>,
    set: Option<&'a UdimSet<'a>>,
    /// Of one of its pictures.
    texels: u64,
}

/// Does `work` on all the items, the heaviest first, on as many threads as there are
/// processors and with `limit` of weight at the same time at most. The threads are not the
/// ones of rayon: one that waits for a part of its work would begin another item.
fn run_by_weight<T: Sync, R: Send>(items: &[T], weight: impl Fn(&T) -> u64, limit: u64, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let mut queue: Vec<(usize, u64)> = items.iter().map(&weight).enumerate().map(|(k, weight)| (k, weight.min(limit))).collect();
    queue.sort_by_key(|&(k, weight)| (weight, std::cmp::Reverse(k)));
    // What is still to do, the heaviest last, and the weight at work.
    let state = Mutex::new((queue, 0u64));
    let done = Condvar::new();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(items.len());
    let mut results: Vec<(usize, R)> = std::thread::scope(|scope| {
        let worker = || {
            let mut results = Vec::new();
            let mut state_now = state.lock().unwrap();
            loop {
                let (queue, busy) = &mut *state_now;
                if queue.is_empty() {
                    return results;
                }
                // The heaviest that there is room for.
                let Some(at) = queue.iter().rposition(|&(_, weight)| *busy + weight <= limit) else {
                    state_now = done.wait(state_now).unwrap();
                    continue;
                };
                let (k, weight) = queue.remove(at);
                *busy += weight;
                drop(state_now);
                results.push((k, work(&items[k])));
                state_now = state.lock().unwrap();
                state_now.1 -= weight;
                done.notify_all();
            }
        };
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(worker)).collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    });
    results.sort_by_key(|(k, _)| *k);
    results.into_iter().map(|(_, result)| result).collect()
}

pub fn import(
    project: &Project,
    db: &AssetDatabase,
    options: &ImportOptions,
) -> anyhow::Result<ImportReport> {
    let start = Instant::now();
    let content = project.content_dir();
    let imported = project.imported_dir();
    std::fs::create_dir_all(&imported)?;
    let mut report = ImportReport::default();
    let mut manifest = Manifest::new();
    // What the last import made, for the files that cannot be read now.
    let mut before = Manifest::read(&imported.join(MANIFEST_FILE)).unwrap_or_else(|_| Manifest::new());
    before.entries.retain(|_, entry| imported.join(&entry.blob).is_file());

    // 1. Role of each texture, collected from all the glTF files that use it.
    let mut documents = Vec::new();
    let mut glbs = Vec::new();
    let mut roles: HashMap<AssetGuid, TextureRole> = HashMap::new();
    for record in db.assets.values().filter(|r| r.kind == AssetKind::Gltf) {
        let bytes = match std::fs::read(content.join(&record.path)) {
            Ok(bytes) => bytes,
            Err(error) => {
                report.file_failed(record, &record.path, &error.into(), &before, &mut manifest);
                continue;
            }
        };
        if bytes.starts_with(b"glTF") {
            // GLB: buffers and images are inside the file (animated characters,
            // plants, downloaded models): `convert_glb` compresses them there.
            glbs.push(record);
            continue;
        }
        let mut doc = match gltf::parse_document(&bytes) {
            Ok(doc) => doc,
            Err(error) => {
                report.file_failed(record, &record.path, &error, &before, &mut manifest);
                continue;
            }
        };
        if record.gltf.as_ref().is_some_and(|settings| settings.materials == Some(false)) {
            drop_materials(&mut doc);
        }
        for (image, role) in gltf::image_roles(&doc) {
            let Some(uri) = doc["images"][image]["uri"].as_str() else { continue };
            let target = gltf::resolve_uri(&record.path, uri);
            if let Some(texture) = db.by_path(&target) {
                roles
                    .entry(texture.guid)
                    .and_modify(|r| *r = gltf::stronger(*r, role))
                    .or_insert(role);
            }
        }
        for missing in &record.missing {
            report.warnings.push(format!("{}: missing reference {missing}", record.path));
        }
        documents.push((record, doc));
    }

    // 1b. Textures used by graph materials and effects: without a glTF that uses them
    //     they would have no role and would not be imported.
    for (path, role) in material_texture_roles(db, &content, &mut report) {
        if let Some(texture) = db.by_path(&path) {
            roles.entry(texture.guid).or_insert(role);
        }
    }

    // The ones that read a virtual texture by its tiles.
    let read_by_tiles: HashSet<AssetGuid> = roles.keys().copied().collect();

    // 1c. And those of the terrain layers.
    for record in db.assets.values().filter(|r| r.kind == AssetKind::Terrain) {
        let text = std::fs::read_to_string(content.join(&record.path)).unwrap_or_default();
        match oxide_protocol::terrain::TerrainDef::from_ron(&text) {
            Ok(def) => {
                for layer in &def.layers {
                    for (path, role) in [
                        (&layer.albedo, TextureRole::Color),
                        (&layer.normal, TextureRole::Normal),
                        (&layer.surface, TextureRole::Linear),
                        (&layer.height, TextureRole::Linear),
                    ] {
                        if let Some(texture) = db.by_path(path) {
                            roles.entry(texture.guid).or_insert(role);
                        }
                    }
                }
            }
            Err(error) => report.warnings.push(format!("{}: {error}", record.path)),
        }
    }

    // 2. Textures, in parallel.
    let texture_start = Instant::now();
    let (sets, parts) = virtual_textures::udim_sets(db);
    let virtual_from = project.config.import.virtual_texture_size.unwrap_or(DEFAULT_VIRTUAL_TEXTURE_SIZE);
    let jobs: Vec<TextureTask> = db
        .assets
        .values()
        // The other pictures of a UDIM set are inside the first one, unless somebody uses them.
        .filter(|r| r.kind == AssetKind::Texture && !(parts.contains(&r.guid) && !roles.contains_key(&r.guid)))
        .collect::<Vec<_>>()
        .into_par_iter()
        .map(|record| {
            let settings = record.texture.clone().unwrap_or_default();
            let role = settings.role.or_else(|| roles.get(&record.guid).copied()).unwrap_or_else(|| role_from_name(&record.path));
            let max_size = settings.max_size.or(project.config.import.max_texture_size);
            let set = sets.get(&record.guid);
            let read_by_tiles = read_by_tiles.contains(&record.guid);
            let maybe = settings.virtual_texture.unwrap_or(set.is_some() || read_by_tiles && virtual_from > 0);
            // The pictures of a set get the sides of the largest one.
            let sides = match set {
                Some(set) => set.pictures.iter().flatten().filter_map(|picture| virtual_textures::sides(&content.join(&picture.path))).reduce(|a, b| (a.0.max(b.0), a.1.max(b.1))),
                None => virtual_textures::sides(&content.join(&record.path)),
            };
            let virtual_size = sides
                .filter(|_| maybe)
                .and_then(|sides| virtual_textures::virtual_size(sides, max_size, settings.virtual_texture, virtual_from, read_by_tiles, set.is_some()));
            let texels = sides.map_or(1, |(width, height)| u64::from(width) * u64::from(height));
            TextureTask { record, job: TextureJob { role, max_size }, virtual_size, set: set.filter(|_| virtual_size.is_some()), texels }
        })
        .collect();
    for task in &jobs {
        let wanted = task.record.texture.as_ref().is_some_and(|settings| settings.virtual_texture == Some(true));
        if wanted && task.virtual_size.is_none() {
            report.warnings.push(format!("{}: too small to be a virtual texture ({} pixels or less), imported as an ordinary one", task.record.path, tiles::COARSE_SIDE));
        }
    }
    report.textures_virtual = jobs.iter().filter(|task| task.virtual_size.is_some()).count();
    report.textures_unreferenced = db
        .assets
        .values()
        .filter(|r| r.kind == AssetKind::Texture && r.texture.as_ref().is_none_or(|t| t.role.is_none()) && !roles.contains_key(&r.guid))
        .count();

    let processed = AtomicUsize::new(0);
    let source_bytes = AtomicU64::new(0);
    // The texture, and its tiles if it is virtual.
    let make = |task: &TextureTask| -> anyhow::Result<(ManifestEntry, Option<ManifestEntry>)> {
        let (record, job) = (task.record, &task.job);
        let (settings, quality) = (format!("{job:?}"), format!("{:?}", options.quality));
        let read = |record: &AssetRecord| -> anyhow::Result<Vec<u8>> {
            let source = std::fs::read(content.join(&record.path)).with_context(|| record.path.clone())?;
            source_bytes.fetch_add(source.len() as u64, Ordering::Relaxed);
            Ok(source)
        };
        let entry = |blob: String| -> anyhow::Result<ManifestEntry> {
            let size = std::fs::metadata(imported.join(&blob))?.len();
            Ok(ManifestEntry { source: record.guid, blob, size })
        };
        let Some(sides) = task.virtual_size else {
            let blob = format!("{}.ktx2", cache_key(&[&record.hash, &settings, &quality]));
            let out = imported.join(&blob);
            if options.force || !out.is_file() {
                write_atomic(&out, &compress_texture(&read(record)?, job, None, options.quality)?)?;
                processed.fetch_add(1, Ordering::Relaxed);
            }
            return Ok((entry(blob)?, None));
        };
        let pictures: Vec<Option<&AssetRecord>> = task.set.map_or_else(|| vec![Some(record)], |set| set.pictures.clone());
        let shape = format!("tiles {TILES_VERSION} {sides:?} {:?}", task.set.map(|set| (set.columns, set.rows)));
        let mut parts = vec![settings.as_str(), &quality, &shape];
        parts.extend(pictures.iter().map(|picture| picture.map_or("", |picture| picture.hash.as_str())));
        let key = cache_key(&parts);
        let (blob, tiles_blob) = (format!("{key}.ktx2"), format!("{key}{}", oxide_project::VIRTUAL_TEXTURE));
        let (out, tiles_out) = (imported.join(&blob), imported.join(&tiles_blob));
        if options.force || !out.is_file() || !tiles_out.is_file() {
            let pictures = pictures
                .into_iter()
                .map(|picture| picture.map(|picture| compress_texture(&read(picture)?, job, Some(sides), options.quality).with_context(|| picture.path.clone())).transpose())
                .collect::<anyhow::Result<Vec<_>>>()?;
            let (columns, rows) = task.set.map_or((1, 1), |set| (set.columns, set.rows));
            let cut = tiles::Set { columns, rows, pictures }.cut()?.context("it has no level to cut into tiles")?;
            write_atomic(&tiles_out, &cut.tiles)?;
            write_atomic(&out, &cut.coarse)?;
            processed.fetch_add(1, Ordering::Relaxed);
        }
        Ok((entry(blob)?, Some(entry(tiles_blob)?)))
    };
    let results = run_by_weight(&jobs, |task| task.texels, TEXELS_AT_ONCE, make);
    let mut failed = 0;
    for (TextureTask { record, .. }, result) in jobs.iter().zip(results) {
        let logical = with_extension(&record.path, "ktx2");
        let tiles = oxide_project::texture_tiles(&logical);
        match result {
            Ok((entry, cut)) => {
                manifest.entries.extend(tiles.zip(cut));
                manifest.entries.insert(logical, entry);
            }
            Err(error) => {
                failed += 1;
                report.file_failed(record, &logical, &error, &before, &mut manifest);
                let kept = tiles.and_then(|tiles| before.entries.get(&tiles).map(|entry| (tiles, entry.clone())));
                manifest.entries.extend(kept);
            }
        }
    }
    report.textures_processed = processed.into_inner();
    report.textures_cached = jobs.len() - report.textures_processed - failed;
    report.source_bytes += source_bytes.into_inner();
    report.texture_time = texture_start.elapsed();

    // 3. Rewritten glTF files and their buffers.
    let mut virtualized: Vec<(&AssetRecord, Value, FacetBuffer)> = Vec::new();
    let mut models: Vec<(&AssetRecord, ConvertedModel)> = Vec::new();
    for (record, mut doc) in documents {
        // Displacement from Blender: a material graph per material that has it,
        // before the images point to their KTX2.
        let (graphs, warnings) = crate::displacement::apply(&mut doc, &record.path);
        report.warnings.extend(warnings);
        for (path, ron) in graphs {
            let entry = write_blob(&imported, record.guid, &path, ron.as_bytes(), options.force)?;
            manifest.entries.insert(path, entry);
        }
        report.lights_removed += rewrite_gltf(&mut doc);
        let settings = record.gltf.clone().unwrap_or_default();
        let budget = settings
            .max_point_lights
            .or(project.config.import.max_point_lights)
            .unwrap_or(DEFAULT_POINT_LIGHT_BUDGET);
        if settings.merge_point_lights != Some(false)
            && let Some(merge) = crate::lights::merge_point_lights(&mut doc, budget as usize, MIN_LUX)
        {
            report.lights_merged.push((record.path.clone(), merge));
        }
        let bin_path = buffer_path(&record.path);
        let (doc, bin_blob) = match convert_gltf(&content, &imported, db, record, doc, &bin_path, options.force, &mut manifest, &mut report) {
            Ok(converted) => converted,
            Err(error) => {
                report.warnings.push(format!("{}: {error:#}", record.path));
                continue;
            }
        };
        report.gltf_processed += 1;
        if let Some(entry) = manifest.entries.get(&record.path) {
            models.push((record, ConvertedModel { file: imported.join(&entry.blob), buffer: Some(bin_blob.clone()) }));
        }

        if settings.virtual_geometry == Some(true) {
            // The converted glTF has one buffer, the one written next to it.
            virtualized.push((record, doc, FacetBuffer::File(bin_blob)));
        }
    }

    // GLB: the same conversion, in one file.
    let converted: Vec<(&AssetRecord, anyhow::Result<(ManifestEntry, Vec<String>)>)> =
        glbs.par_iter().map(|record| (*record, convert_glb(&content, &imported, record, project.config.import.max_texture_size, options))).collect();
    for (record, result) in converted {
        match result {
            Ok((entry, warnings)) => {
                report.warnings.extend(warnings.into_iter().map(|warning| format!("{}: {warning}", record.path)));
                if let Ok(bytes) = std::fs::read(content.join(&record.path))
                    && let Ok(doc) = gltf::parse_document(&bytes)
                    && doc["materials"].as_array().is_some_and(|m| m.iter().any(|m| m["extensions"].get(crate::displacement::EXTENSION).is_some()))
                {
                    report.warnings.push(format!("{}: {} needs a .gltf with its images next to it, not a GLB: ignored", record.path, crate::displacement::EXTENSION));
                }
                let settings = record.gltf.clone().unwrap_or_default();
                if settings.virtual_geometry == Some(true) {
                    // Facet reads the converted GLB: the same axes and nodes the game loads.
                    let file = imported.join(&entry.blob);
                    match std::fs::read(&file).map_err(anyhow::Error::from).and_then(|bytes| gltf::parse_document(&bytes)) {
                        Ok(doc) => virtualized.push((record, doc, FacetBuffer::Glb(file))),
                        Err(error) => report.warnings.push(format!("{}: Facet: {error:#}; the model stays a normal mesh", record.path)),
                    }
                }
                models.push((record, ConvertedModel { file: imported.join(&entry.blob), buffer: None }));
                manifest.entries.insert(record.path.clone(), entry);
                report.gltf_processed += 1;
            }
            Err(error) => report.warnings.push(format!("{}: {error:#}", record.path)),
        }
    }

    // 3a. Collision: a small file next to each model that has some.
    let collisions: Vec<(&AssetRecord, anyhow::Result<Option<(ManifestEntry, bool)>>)> =
        models.par_iter().map(|(record, model)| (*record, import_collision(&imported, record, model, options.force))).collect();
    for (record, result) in collisions {
        match result {
            Ok(Some((entry, made))) => {
                manifest.entries.insert(oxide_project::collision::collision_path(&record.path), entry);
                report.collisions_processed += made as usize;
            }
            Ok(None) => {}
            Err(error) => report.warnings.push(format!("{}: collision: {error:#}; the model collides with nothing", record.path)),
        }
    }

    // 3b. Virtual geometry, a few models at a time: some steps of the build of a tree
    // run on one thread, and all of the trees together would not fit in memory.
    for models in virtualized.chunks(FACET_AT_ONCE) {
        let built: Vec<(Manifest, ImportReport)> = models
            .par_iter()
            .map(|(record, doc, source)| {
                let (mut manifest, mut report) = (Manifest::new(), ImportReport::default());
                let settings = record.gltf.clone().unwrap_or_default();
                let buffer = |uri: Option<&str>| source.read(uri);
                if let Err(error) =
                    import_facet(project, db, record, doc, &buffer, facet_options(project, &settings), options, &mut manifest, &mut report)
                {
                    report.warnings.push(format!("{}: Facet: {error:#}; the model stays a normal mesh", record.path));
                }
                (manifest, report)
            })
            .collect();
        for (one, facet) in built {
            manifest.entries.extend(one.entries);
            report.warnings.extend(facet.warnings);
            report.facet_processed += facet.facet_processed;
            report.facet_cached += facet.facet_cached;
            report.facet_triangles += facet.facet_triangles;
            report.facet_time += facet.facet_time;
        }
    }

    // 4. HDR: copied. So are shaders, particle effects, sounds, audio mixers,
    // scenes, the UI files (documents, themes, strings, fonts) and the animation
    // state machines.
    for record in db.assets.values().filter(|r| {
        matches!(
            r.kind,
            AssetKind::HdrTexture
                | AssetKind::Shader
                | AssetKind::Effect
                | AssetKind::VectorField
                | AssetKind::Audio
                | AssetKind::AudioMixer
                | AssetKind::Scene
                | AssetKind::Material
                | AssetKind::MaterialFunction
                | AssetKind::MaterialInstance
                | AssetKind::Ui
                | AssetKind::UiTheme
                | AssetKind::Locale
                | AssetKind::Font
                | AssetKind::AnimGraph
                | AssetKind::Terrain
                | AssetKind::WeatherPreset
                | AssetKind::Climate
                | AssetKind::AiQuery
                | AssetKind::Actor
                | AssetKind::ProceduralGraph
        )
    }) {
        if record.kind == AssetKind::Audio {
            if let Err(error) = crate::sound::import_clip(&content, &imported, record, options.force, &mut manifest, &mut report) {
                report.file_failed(record, &record.path, &error, &before, &mut manifest);
            }
            continue;
        }
        match copy_blob(&content, &imported, record, options.force, &mut report) {
            Ok(entry) => {
                manifest.entries.insert(record.path.clone(), entry);
            }
            Err(error) => {
                report.file_failed(record, &record.path, &error, &before, &mut manifest);
                continue;
            }
        }
        // The data of a terrain, the tiles of a level: same asset, other files.
        for path in oxide_project::companion_files(&content, &record.path) {
            if let Ok(bytes) = std::fs::read(content.join(&path)) {
                let entry = write_blob(&imported, record.guid, &path, &bytes, options.force)?;
                manifest.entries.insert(path, entry);
            }
        }
    }

    // 4b. Gaussian splats → `.oxsplat`.
    crate::splat::import_splats(project, db, options, &mut manifest, &mut report)?;

    // 5. Tarsia scripts (`.ox`) -> `.oxbc` bytecode without including sources in the package.
    compile_tarsia_scripts(&content, &imported, db, options.force, &mut manifest, &mut report)?;

    report.output_bytes = manifest.entries.values().map(|e| e.size).sum();
    manifest.write(&imported.join(MANIFEST_FILE))?;
    report.total_time = start.elapsed();
    Ok(report)
}

/// Writes the bytes of a logical path under the name of their hash.
pub(crate) fn write_blob(imported: &Path, source: AssetGuid, path: &str, bytes: &[u8], force: bool) -> anyhow::Result<ManifestEntry> {
    let extension = path.rsplit_once('.').map_or("bin", |(_, extension)| extension);
    let blob = format!("{}.{}", &blake3::hash(bytes).to_hex()[..32], extension);
    let out = imported.join(&blob);
    if force || !out.is_file() {
        write_atomic(&out, bytes)?;
    }
    Ok(ManifestEntry { source, blob, size: bytes.len() as u64 })
}

/// The role of a texture nothing uses yet, from the words in its name
/// (`Rock_Normal.png`, `Rock_ORM.png`, `Rock_BaseColor.png`).
pub fn role_from_name(path: &str) -> TextureRole {
    let stem = path.rsplit('/').next().unwrap_or(path);
    let stem = stem.rsplit_once('.').map_or(stem, |(stem, _)| stem).to_lowercase();
    let words: Vec<&str> = stem.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let has = |names: &[&str]| words.iter().any(|word| names.contains(word)) || names.iter().any(|name| name.len() > 3 && stem.contains(name));
    if has(&["basecolor", "albedo", "diffuse", "color", "colour", "col", "diff"]) {
        TextureRole::ColorAlpha
    } else if has(&["normal", "nrm", "nor", "normalgl", "normaldx", "n"]) {
        TextureRole::Normal
    } else if has(&[
        "orm", "arm", "rma", "mra", "roughness", "rough", "metallic", "metalness", "metal", "occlusion", "ao", "ambientocclusion",
        "height", "displacement", "disp", "bump", "mask", "specular", "spec", "gloss", "glossiness",
    ]) {
        TextureRole::Linear
    } else {
        TextureRole::ColorAlpha
    }
}

/// The role of the textures used by effects, materials, functions and graph instances:
/// normal map for those read with Normal Map or Triplanar Normal, color with
/// alpha for the others. A file that cannot be read is a warning, not an error
/// of the import (the editor reports it on the material).
fn material_texture_roles(db: &AssetDatabase, content: &Path, report: &mut ImportReport) -> Vec<(String, TextureRole)> {
    use oxide_render::effect_model::{AssetHint, EffectDef};
    use oxide_render::material_graph::core::usage::{TextureUse, texture_usage};
    use oxide_render::material_graph::core::{MaterialGraph, MaterialInstance, Value, instance};
    let role = |usage: TextureUse| match usage {
        TextureUse::Data => TextureRole::Linear,
        TextureUse::Color => TextureRole::ColorAlpha,
        TextureUse::Normal => TextureRole::Normal,
    };
    let read_graph = |path: &str| std::fs::read_to_string(content.join(path)).ok().and_then(|text| MaterialGraph::from_ron(&text).ok());
    let read_instance = |path: &str| std::fs::read_to_string(content.join(path)).ok().and_then(|text| MaterialInstance::from_ron(&text).ok());
    let mut roles = Vec::new();
    for record in db.assets.values() {
        match record.kind {
            AssetKind::Material | AssetKind::MaterialFunction => match read_graph(&record.path) {
                Some(graph) => roles.extend(texture_usage(&graph).paths.into_iter().map(|(path, usage)| (path, role(usage)))),
                None => report.warnings.push(format!("{}: invalid material graph", record.path)),
            },
            AssetKind::MaterialInstance => {
                let Some(own) = read_instance(&record.path) else {
                    report.warnings.push(format!("{}: invalid material instance", record.path));
                    continue;
                };
                // The use of a texture parameter is decided by the graph at the top of the chain.
                let parameters = instance::resolve(&record.path, &read_instance)
                    .ok()
                    .and_then(|resolved| read_graph(&resolved.graph))
                    .map(|graph| texture_usage(&graph).parameters)
                    .unwrap_or_default();
                for (name, value) in &own.overrides {
                    if let Value::Texture(path) = value
                        && !path.trim().is_empty()
                    {
                        let usage = parameters.get(name).copied().unwrap_or(TextureUse::Color);
                        roles.push((path.trim().replace('\\', "/"), role(usage)));
                    }
                }
            }
            AssetKind::Effect => {
                // Invalid text: the effect editor reports it.
                let text = std::fs::read_to_string(content.join(&record.path)).unwrap_or_default();
                if let Ok(effect) = EffectDef::from_ron(&text) {
                    roles.extend(
                        effect.files().into_iter().filter(|(hint, _)| *hint == AssetHint::Texture).map(|(_, path)| (path, TextureRole::ColorAlpha)),
                    );
                }
            }
            _ => {}
        }
    }
    roles
}

/// Virtualized geometry of a glTF: `<path>.facet` (hierarchy, tables,
/// root pages) and `<path>.facet_pages` (streaming pages). The key
/// depends on the source glTF, its buffers, the precision and the
/// version of the Facet pipeline.
/// The Facet options of a model: the project's precision and its own settings.
fn facet_options(project: &Project, settings: &oxide_project::GltfSettings) -> crate::facet::ConvertOptions {
    crate::facet::ConvertOptions {
        precision: project
            .config
            .import
            .facet_position_precision
            .unwrap_or(oxide_render::facet::core::encode::DEFAULT_POSITION_PRECISION),
        blend_as_mask: settings.alpha_blend_as_mask == Some(true),
        ignore_vertex_colors: settings.ignore_vertex_colors == Some(true),
        tessellation: settings.facet_tessellation.filter(|edge| *edge > 0.0),
        fallback_triangles: settings.facet_fallback_triangles.filter(|&n| n > 0).map(|n| n as usize),
    }
}

/// Converts a glTF or a GLB, already in the engine's axes, to Facet's clusters.
/// `buffer` returns its buffers as [`crate::facet::convert`] asks.
fn import_facet(
    project: &Project,
    db: &AssetDatabase,
    record: &AssetRecord,
    doc: &Value,
    buffer: &dyn Fn(Option<&str>) -> anyhow::Result<Vec<u8>>,
    facet: crate::facet::ConvertOptions,
    options: &ImportOptions,
    manifest: &mut Manifest,
    report: &mut ImportReport,
) -> anyhow::Result<()> {
    let mut parts = vec![
        "facet".to_owned(),
        crate::facet::FACET_PIPELINE_VERSION.to_string(),
        facet.precision.to_string(),
        format!("blend_as_mask={}", facet.blend_as_mask),
        format!("ignore_vertex_colors={}", facet.ignore_vertex_colors),
        format!("tessellation={:?}", facet.tessellation),
        format!("fallback_triangles={:?}", facet.fallback_triangles),
        record.hash.clone(),
    ];
    for dep in record.dependencies.iter().filter_map(|guid| db.get(*guid)) {
        if dep.kind == AssetKind::Buffer {
            parts.push(dep.hash.clone());
        }
    }
    // Only for the models it concerns, so the others keep their place in the cache.
    let geometry = record.gltf.as_ref().map(|settings| settings.geometry_key()).unwrap_or_default();
    if !geometry.is_empty() {
        parts.push(geometry);
    }
    if crate::collision::has_shapes(doc) {
        parts.push("collision nodes taken out".into());
    }
    if doc.pointer("/asset/extras/oxide_lower_levels").is_some() {
        parts.push("first level only".into());
    }
    if doc["meshes"].as_array().into_iter().flatten().flat_map(|mesh| mesh["primitives"].as_array().into_iter().flatten()).any(|p| p.get("targets").is_some()) {
        parts.push("without morph targets".into());
    }
    let key = cache_key(&parts.iter().map(String::as_str).collect::<Vec<_>>());
    let imported = project.imported_dir();
    let (meta_blob, pages_blob) = (format!("{key}.facet"), format!("{key}.facet_pages"));
    let (meta_out, pages_out) = (imported.join(&meta_blob), imported.join(&pages_blob));
    if options.force || !meta_out.is_file() || !pages_out.is_file() {
        let start = Instant::now();
        let (file, stats) = crate::facet::convert(doc, buffer, facet)?;
        for skipped in &stats.skipped {
            report.warnings.push(format!("{}: Facet skips {skipped}", record.path));
        }
        // Pages first, then the `.facet`: whoever finds the `.facet` also finds the pages.
        write_atomic(&pages_out, &file.streaming)?;
        write_atomic(&meta_out, &file.write_meta())?;
        report.facet_processed += 1;
        report.facet_triangles += stats.triangles;
        report.facet_time += start.elapsed();
    } else {
        report.facet_cached += 1;
    }
    for (blob, out, suffix) in [(meta_blob, meta_out, "facet"), (pages_blob, pages_out, "facet_pages")] {
        let size = std::fs::metadata(&out)?.len();
        manifest
            .entries
            .insert(format!("{}.{suffix}", record.path), ManifestEntry { source: record.guid, blob, size });
    }
    Ok(())
}

/// Where the game finds the buffer of a converted glTF.
fn buffer_path(gltf: &str) -> String {
    format!("{gltf}.buffer.bin")
}

/// The name of the buffer as the glTF, in the same folder, writes it.
fn buffer_uri(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.bytes().map(|byte| if byte.is_ascii_alphanumeric() || b"-_.".contains(&byte) { (byte as char).to_string() } else { format!("%{byte:02X}") }).collect()
}

/// Writes a rewritten glTF in the engine's axes ([`crate::axes`]): the document
/// and one buffer. Returns the document and the file of the buffer.
fn convert_gltf(
    content: &Path,
    imported: &Path,
    db: &AssetDatabase,
    record: &AssetRecord,
    mut doc: Value,
    bin_path: &str,
    force: bool,
    manifest: &mut Manifest,
    report: &mut ImportReport,
) -> anyhow::Result<(Value, std::path::PathBuf)> {
    let source = serde_json::to_vec(&doc)?;
    let settings = record.gltf.clone().unwrap_or_default();
    let mut parts = vec!["gltf".to_owned(), crate::axes::GLTF_PIPELINE_VERSION.to_string(), record.path.clone(), blake3::hash(&source).to_hex().to_string(), settings.convert_key()];
    let buffers = record.dependencies.iter().filter_map(|guid| db.get(*guid)).filter(|dep| dep.kind == AssetKind::Buffer);
    parts.extend(buffers.map(|buffer| buffer.hash.clone()));
    let key = cache_key(&parts.iter().map(String::as_str).collect::<Vec<_>>());
    let (blob, bin_blob) = (format!("{key}.gltf"), format!("{key}.bin"));
    let (out, bin_out) = (imported.join(&blob), imported.join(&bin_blob));
    if force || !out.is_file() || !bin_out.is_file() {
        let frame = crate::axes::Frame::of(&doc, &settings);
        let bin = crate::axes::convert(&mut doc, None, frame, &|uri| {
            let path = gltf::resolve_uri(&record.path, uri);
            let bytes = std::fs::read(content.join(&path)).with_context(|| format!("buffer {path}"))?;
            Ok(bytes)
        })?;
        let bin = apply_settings(&mut doc, bin, &settings)?;
        if !bin.is_empty() {
            doc["buffers"][0]["uri"] = Value::String(buffer_uri(bin_path));
        }
        report.source_bytes += bin.len() as u64;
        // The buffer first: who finds the document finds the buffer too.
        write_atomic(&bin_out, &bin)?;
        write_atomic(&out, &serde_json::to_vec(&doc)?)?;
    } else {
        doc = serde_json::from_slice(&std::fs::read(&out)?)?;
    }
    for (path, blob) in [(record.path.clone(), blob), (bin_path.to_owned(), bin_blob)] {
        let size = std::fs::metadata(imported.join(&blob))?.len();
        if size == 0 {
            continue;
        }
        manifest.entries.insert(path, ManifestEntry { source: record.guid, blob, size });
    }
    Ok((doc, bin_out))
}

/// Keeps the names of the materials and nothing else: every slot is there, for
/// the materials of the project to fill.
fn drop_materials(doc: &mut Value) {
    for material in doc.get_mut("materials").and_then(Value::as_array_mut).into_iter().flatten() {
        *material = match material.get("name") {
            Some(name) => serde_json::json!({ "name": name }),
            None => serde_json::json!({}),
        };
    }
    if let Some(doc) = doc.as_object_mut() {
        for list in ["textures", "images", "samplers"] {
            doc.remove(list);
        }
    }
}

/// What the import settings do to a model already in the axes of the engine:
/// `bin` is its only buffer, and so is the answer.
fn apply_settings(doc: &mut Value, bin: Vec<u8>, settings: &oxide_project::GltfSettings) -> anyhow::Result<Vec<u8>> {
    use oxide_project::VectorSource;
    if settings.animations == Some(false)
        && let Some(doc) = doc.as_object_mut()
    {
        doc.remove("animations");
    }
    crate::collision::extract(doc, &bin).context("the collision shapes of the file")?;
    let first_only = settings.virtual_geometry == Some(true);
    let levels = crate::lods::apply(doc, settings.scale.filter(|scale| *scale > 0.0).unwrap_or(1.0), first_only);
    if first_only && levels > 0 {
        if !doc["asset"]["extras"].is_object() {
            doc["asset"]["extras"] = serde_json::json!({});
        }
        doc["asset"]["extras"]["oxide_lower_levels"] = Value::from("dropped");
    }
    if settings.tangents == Some(VectorSource::Compute) {
        crate::normals::drop_tangents(doc);
    }
    let bin = if settings.normals == Some(VectorSource::Compute) {
        let mut document = crate::axes::Document::open(doc, &bin);
        crate::normals::compute(&mut document, settings.smoothing_angle.unwrap_or(oxide_project::registry::DEFAULT_SMOOTHING_ANGLE)).context("computing the normals")?;
        document.pack()?
    } else {
        crate::axes::prune(doc, &bin)?
    };
    let moved = crate::objects::apply_pivot(doc, settings.pivot.unwrap_or_default(), settings.pivot_offset.unwrap_or_default())?;
    crate::collision::shift(doc, moved);
    Ok(bin)
}

/// A model already converted, on disk.
struct ConvertedModel {
    file: std::path::PathBuf,
    /// The buffer next to a `.gltf`; a GLB has it inside.
    buffer: Option<std::path::PathBuf>,
}

impl ConvertedModel {
    fn read(&self) -> anyhow::Result<(Value, Vec<u8>)> {
        let bytes = std::fs::read(&self.file)?;
        let doc = gltf::parse_document(&bytes)?;
        let bin = match &self.buffer {
            Some(buffer) => std::fs::read(buffer)?,
            None => crate::axes::glb_bin(&bytes).unwrap_or_default().to_vec(),
        };
        Ok((doc, bin))
    }
}

/// The collision file of a model, and whether it was made now; nothing for a
/// model that has no collision.
fn import_collision(imported: &Path, record: &AssetRecord, model: &ConvertedModel, force: bool) -> anyhow::Result<Option<(ManifestEntry, bool)>> {
    use oxide_project::collision::{COLLISION_EXTENSION, CollisionAsset};
    let settings = record.gltf.as_ref().and_then(|settings| settings.collision.clone()).unwrap_or_default();
    let key = cache_key(&[
        "collision",
        &crate::collision::COLLISION_PIPELINE_VERSION.to_string(),
        &model.file.file_name().unwrap_or_default().to_string_lossy(),
        &serde_json::to_string(&settings)?,
    ]);
    let blob = format!("{key}.{COLLISION_EXTENSION}");
    let out = imported.join(&blob);
    let cached = std::fs::read(&out).ok().filter(|_| !force).and_then(|bytes| CollisionAsset::from_bytes(&bytes).ok());
    let made = cached.is_none();
    let asset = match cached {
        Some(asset) => asset,
        None => {
            let (mut doc, bin) = model.read()?;
            let asset = crate::collision::build(&mut doc, &bin, &settings)?;
            write_atomic(&out, &asset.to_bytes())?;
            asset
        }
    };
    if asset.shapes.is_empty() {
        return Ok(None);
    }
    let size = std::fs::metadata(&out)?.len();
    Ok(Some((ManifestEntry { source: record.guid, blob, size }, made)))
}

/// Changes with what [`compress_embedded`] writes: invalidates the processed GLBs.
const EMBEDDED_TEXTURES_VERSION: u32 = 1;

/// Writes a GLB in the engine's axes, with its images compressed. Also returns
/// what went wrong with single images.
fn convert_glb(
    content: &Path,
    imported: &Path,
    record: &AssetRecord,
    max_size: Option<u32>,
    options: &ImportOptions,
) -> anyhow::Result<(ManifestEntry, Vec<String>)> {
    let settings = record.gltf.clone().unwrap_or_default();
    let key = cache_key(&[
        "glb",
        &crate::axes::GLTF_PIPELINE_VERSION.to_string(),
        &EMBEDDED_TEXTURES_VERSION.to_string(),
        &format!("{max_size:?} {:?}", options.quality),
        &record.hash,
        &settings.convert_key(),
    ]);
    let blob = format!("{key}.glb");
    let out = imported.join(&blob);
    let mut warnings = Vec::new();
    if options.force || !out.is_file() {
        let bytes = std::fs::read(content.join(&record.path))?;
        let mut doc = gltf::parse_document(&bytes)?;
        if settings.materials == Some(false) {
            drop_materials(&mut doc);
        }
        let bin = match crate::axes::glb_bin(&bytes) {
            Some(bin) => {
                let (bin, failed) = compress_embedded(&mut doc, bin, max_size, options.quality);
                warnings = failed;
                Some(bin)
            }
            None => None,
        };
        let frame = crate::axes::Frame::of(&doc, &settings);
        let bin = crate::axes::convert(&mut doc, bin.as_deref(), frame, &|uri| bail!("a GLB with the external buffer {uri}"))?;
        let bin = apply_settings(&mut doc, bin, &settings)?;
        write_atomic(&out, &crate::axes::write_glb(&doc, &bin)?)?;
    }
    let size = std::fs::metadata(&out)?.len();
    Ok((ManifestEntry { source: record.guid, blob, size }, warnings))
}

/// The images inside a GLB become KTX2 with BCn and mips, like those in their own
/// files. Left as PNG they had no mips at all: the bark and the leaves of a tree
/// sparkled from ten metres on, and every texture took four times the memory.
///
/// Returns the binary chunk with the new images after the old data (the conversion
/// of the axes packs it and drops the old ones) and the images that stay as they
/// were because they could not be converted.
fn compress_embedded(doc: &mut Value, bin: &[u8], max_size: Option<u32>, quality: ctt::Quality) -> (Vec<u8>, Vec<String>) {
    let mut bin = bin.to_vec();
    let embedded: Vec<(usize, TextureRole, std::ops::Range<usize>)> = gltf::image_roles(doc)
        .into_iter()
        .filter_map(|(image, role)| {
            let entry = &doc["images"][image];
            if entry["mimeType"].as_str() == Some("image/ktx2") {
                return None;
            }
            let view = &doc["bufferViews"][entry["bufferView"].as_u64()? as usize];
            let start = view["byteOffset"].as_u64().unwrap_or(0) as usize;
            Some((image, role, start..start + view["byteLength"].as_u64()? as usize))
        })
        .collect();
    let compressed: Vec<(usize, anyhow::Result<Vec<u8>>)> = embedded
        .par_iter()
        .map(|(image, role, range)| {
            let source = bin.get(range.clone()).context("the image is past the end of the file");
            (*image, source.and_then(|source| compress_texture(source, &TextureJob { role: *role, max_size }, None, quality)))
        })
        .collect();
    let mut failed = Vec::new();
    for (image, ktx2) in compressed {
        match ktx2 {
            Ok(ktx2) => {
                bin.resize(bin.len().next_multiple_of(4), 0);
                let view = serde_json::json!({ "buffer": 0, "byteOffset": bin.len(), "byteLength": ktx2.len() });
                bin.extend_from_slice(&ktx2);
                let Some(views) = doc.get_mut("bufferViews").and_then(Value::as_array_mut) else { continue };
                views.push(view);
                let view = views.len() - 1;
                doc["images"][image]["bufferView"] = Value::from(view);
                doc["images"][image]["mimeType"] = Value::from("image/ktx2");
            }
            Err(error) => failed.push(format!("image {image} stays without mipmaps: {error:#}")),
        }
    }
    (bin, failed)
}

/// Models turned into virtual geometry at the same time.
const FACET_AT_ONCE: usize = 4;

/// Where the vertices of a converted model are.
enum FacetBuffer {
    /// The buffer next to a glTF.
    File(std::path::PathBuf),
    /// The binary chunk of this GLB.
    Glb(std::path::PathBuf),
}

impl FacetBuffer {
    fn read(&self, uri: Option<&str>) -> anyhow::Result<Vec<u8>> {
        match (self, uri) {
            (Self::File(path), _) => std::fs::read(path).with_context(|| format!("buffer {}", path.display())),
            (Self::Glb(path), None) => {
                let bytes = std::fs::read(path)?;
                crate::axes::glb_bin(&bytes).map(<[u8]>::to_vec).context("the GLB has no binary chunk")
            }
            (Self::Glb(_), Some(uri)) => bail!("a GLB with the external buffer {uri}"),
        }
    }
}

pub(crate) fn cache_key(parts: &[&str]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&TEXTURE_PIPELINE_VERSION.to_le_bytes());
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update(&[0]);
    }
    // 128 bits are enough and keep the file names short.
    hasher.finalize().to_hex()[..32].to_owned()
}

fn with_extension(path: &str, ext: &str) -> String {
    match path.rsplit_once('.') {
        Some((stem, _)) if !stem.ends_with('/') => format!("{stem}.{ext}"),
        _ => format!("{path}.{ext}"),
    }
}

pub(crate) fn copy_blob(
    content: &Path,
    imported: &Path,
    record: &AssetRecord,
    force: bool,
    report: &mut ImportReport,
) -> anyhow::Result<ManifestEntry> {
    let ext = record.path.rsplit_once('.').map_or("bin", |(_, e)| e).to_ascii_lowercase();
    let blob = format!("{}.{ext}", &record.hash[..32]);
    let out = imported.join(&blob);
    if force || !out.is_file() {
        let tmp = out.with_extension("tmp");
        std::fs::copy(content.join(&record.path), &tmp)?;
        std::fs::rename(&tmp, &out)?;
        report.source_bytes += record.size;
    }
    Ok(ManifestEntry { source: record.guid, blob, size: record.size })
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Illuminance below which a light without `range` stops counting.
const MIN_LUX: f64 = 0.1;

/// Point lights per glTF beyond which they are merged (`[import] max_point_lights`).
pub const DEFAULT_POINT_LIGHT_BUDGET: u32 = 256;

/// Rewrites the processed glTF. Returns the number of lights removed.
fn rewrite_gltf(doc: &mut Value) -> usize {
    // Only the images a material uses are converted to KTX2: the others go, with
    // their textures, so the loader never looks for a file the import did not write.
    gltf::prune_unused_textures(doc);
    // Careful: `doc["key"]` in a mutable context inserts `null` if it is missing.
    if let Some(images) = doc.get_mut("images").and_then(Value::as_array_mut) {
        for image in images {
            let Some(uri) = image["uri"].as_str() else { continue };
            if uri.starts_with("data:") {
                continue;
            }
            image["uri"] = Value::String(with_extension(uri, oxide_project::STREAMED_TEXTURE.trim_start_matches('.')));
            if let Some(object) = image.as_object_mut() {
                object.remove("mimeType");
            }
        }
    }

    // Point and spot lights without `range`: Bevy would use 20 m for all of them and the
    // clustering would discard nothing. The radius becomes the distance at which
    // the illuminance falls below MIN_LUX (glTF intensity in candelas: E = I / d²).
    let lights = doc
        .get_mut("extensions")
        .and_then(|e| e.get_mut("KHR_lights_punctual"))
        .and_then(|e| e.get_mut("lights"))
        .and_then(Value::as_array_mut);
    let mut dead = Vec::new();
    for light in lights.into_iter().flatten() {
        let intensity = light["intensity"].as_f64().unwrap_or(1.0);
        dead.push(intensity == 0.0);
        let punctual = matches!(light["type"].as_str(), Some("point" | "spot"));
        if punctual && intensity > 0.0 && light.get("range").is_none() {
            let range = (intensity / MIN_LUX).sqrt().clamp(0.25, 100.0);
            light["range"] = serde_json::json!(range);
        }
    }
    // Exporters sometimes lose the photometric units and write
    // intensity 0: switched-off lights that still cost in the clustering.
    let mut removed = 0;
    if let Some(nodes) = doc.get_mut("nodes").and_then(Value::as_array_mut) {
        for node in nodes {
            let Some(light) = node["extensions"]["KHR_lights_punctual"]["light"].as_u64() else {
                continue;
            };
            if dead.get(light as usize) == Some(&true) {
                node["extensions"].as_object_mut().unwrap().remove("KHR_lights_punctual");
                removed += 1;
            }
        }
    }
    removed
}

/// Decodes, possibly downsizes, and compresses to KTX2.
/// `sides`: the ones the texture must have, instead of the largest one of the job.
fn compress_texture(
    source: &[u8],
    job: &TextureJob,
    sides: Option<(u32, u32)>,
    quality: ctt::Quality,
) -> anyhow::Result<Vec<u8>> {
    let decoded = crate::picture::decode(source)?;
    let mut rgba = decoded.into_rgba8();
    if let Some((width, height)) = sides.filter(|sides| *sides != rgba.dimensions()) {
        rgba = image::imageops::resize(&rgba, width, height, image::imageops::FilterType::Triangle);
    } else if let Some(max) = job.max_size.filter(|_| sides.is_none()) {
        let (w, h) = rgba.dimensions();
        if w.max(h) > max {
            let scale = max as f32 / w.max(h) as f32;
            let (nw, nh) = (((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1));
            rgba = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
        }
    }
    // Block compression works on squares of four texels: the GPU refuses a texture
    // whose sides are not multiples of four.
    let (width, height) = rgba.dimensions();
    let (whole_width, whole_height) = (width.next_multiple_of(4), height.next_multiple_of(4));
    if (whole_width, whole_height) != (width, height) {
        rgba = image::imageops::resize(&rgba, whole_width, whole_height, image::imageops::FilterType::Triangle);
    }
    let (width, height) = rgba.dimensions();

    // ctt wants the UNORM format: it derives the sRGB variant from the color space.
    use ctt::{AlphaMode, ColorSpace, Format};
    let (input_format, color_space, target, alpha) = match job.role {
        TextureRole::Color => {
            (Format::R8G8B8A8_SRGB, ColorSpace::Srgb, Format::BC7_UNORM_BLOCK, AlphaMode::Opaque)
        }
        TextureRole::ColorAlpha => {
            (Format::R8G8B8A8_SRGB, ColorSpace::Srgb, Format::BC7_UNORM_BLOCK, AlphaMode::Straight)
        }
        TextureRole::Linear => {
            (Format::R8G8B8A8_UNORM, ColorSpace::Linear, Format::BC7_UNORM_BLOCK, AlphaMode::Opaque)
        }
        TextureRole::Normal => {
            (Format::R8G8B8A8_UNORM, ColorSpace::Linear, Format::BC5_UNORM_BLOCK, AlphaMode::Opaque)
        }
    };
    let image = ctt::Image {
        surfaces: vec![vec![ctt::Surface {
            data: rgba.into_raw(),
            width,
            height,
            depth: 1,
            stride: width * 4,
            slice_stride: 0,
            format: input_format,
            color_space,
            alpha,
        }]],
        kind: ctt::TextureKind::Texture2D,
    };
    let settings = ctt::ConvertSettings {
        format: Some(ctt::TargetFormat::Compressed {
            format: target,
            encoder: ctt::encoders::Encoder::Auto,
        }),
        container: ctt::Container::ktx2_zstd(0),
        quality,
        output_color_space: None,
        output_alpha: Some(alpha),
        allow_discarding_alpha: job.role == TextureRole::Normal,
        swizzle: None,
        mipmap: true,
        mipmap_count: None,
        mipmap_filter: if job.role == TextureRole::Normal {
            ctt::MipmapFilter::Triangle
        } else {
            ctt::MipmapFilter::Lanczos3
        },
    };
    match ctt::convert(image, settings)? {
        ctt::PipelineOutput::Encoded(bytes) => Ok(bytes),
        ctt::PipelineOutput::Raw(_) => bail!("ctt returned an unencoded image"),
    }
}

/// Statistics for the CLI: how many assets per kind and how much they weigh.
pub fn summarize(db: &AssetDatabase) -> BTreeMap<AssetKind, (usize, u64)> {
    let mut out = BTreeMap::new();
    for record in db.assets.values() {
        let entry = out.entry(record.kind).or_insert((0, 0));
        entry.0 += 1;
        entry.1 += record.size;
    }
    out
}

pub const TARSIA_BYTECODE_ASSET: &str = "tarsia.oxbc";

/// Compiles every Tarsia script of the project into one bytecode module.
///
/// A script that does not compile never stops the import: its errors go into
/// `report.script_errors` (and the warnings), and the manifest keeps the bytecode
/// of the last import that compiled, so the game goes on with the scripts as they
/// were. Packaging refuses a project with script errors.
fn compile_tarsia_scripts(
    content: &Path,
    imported: &Path,
    db: &AssetDatabase,
    force: bool,
    manifest: &mut Manifest,
    report: &mut ImportReport,
) -> anyhow::Result<()> {
    let mut scripts: Vec<&AssetRecord> = db
        .assets
        .values()
        .filter(|r| r.kind == AssetKind::Script)
        .collect();
    if scripts.is_empty() {
        return Ok(());
    }
    scripts.sort_by(|a, b| a.path.cmp(&b.path));

    let mut errors = Vec::new();
    let mut proj = oxide_tarsia::project::TarsiaProject::new();
    let mut hasher = blake3::Hasher::new();
    // A new compiler looks again at the scripts that have not changed.
    hasher.update(&oxide_tarsia::bytecode::OXBC_VERSION.to_le_bytes());
    for record in &scripts {
        let src = match std::fs::read_to_string(content.join(&record.path)) {
            Ok(src) => src,
            Err(error) => {
                errors.push(format!("{}: cannot read the script: {error}", record.path));
                continue;
            }
        };
        hasher.update(record.path.as_bytes());
        hasher.update(src.as_bytes());
        proj.add_or_update(&record.path, src);
    }

    // What the scripts spawn is checked with them, and its name becomes a path.
    let mut schema = oxide_tarsia::types::WorldSchema::with_oxide_builtins();
    if proj.spawned().is_some() {
        schema.add_actors(content);
        hasher.update(&serde_json::to_vec(&schema.actors)?);
    }

    let hash = hasher.finalize().to_hex()[..32].to_string();
    let blob = format!("{hash}.oxbc");
    let out = imported.join(&blob);
    let compiled = if !errors.is_empty() {
        None
    } else if force || !out.is_file() {
        if let Some(root) = content.parent() {
            schema.add_rust_fns(root);
        }
        let build = proj.check_and_compile(&schema);
        for diagnostic in build.diagnostics.iter().filter(|d| d.severity == oxide_tarsia::diagnostic::Severity::Error) {
            let place = proj.file(diagnostic.span.file).map(|file| {
                let line = oxide_tarsia::span::LineIndex::new(&file.source).line_col(diagnostic.span.start).line + 1;
                format!("{}:{line}", file.path)
            });
            errors.push(format!("{}: [{}] {}", place.unwrap_or_else(|| "Tarsia".to_owned()), diagnostic.code, diagnostic.message));
        }
        if errors.is_empty() {
            let bytes = build
                .bytecode
                .to_oxbc_bytes()
                .map_err(|e| anyhow::anyhow!("Tarsia bytecode encoding failed: {e}"))?;
            write_atomic(&out, &bytes)?;
            Some(bytes.len() as u64)
        } else {
            None
        }
    } else {
        Some(std::fs::metadata(&out)?.len())
    };

    let entry = match compiled {
        Some(size) => Some(ManifestEntry { source: scripts[0].guid, blob, size }),
        // The manifest on disk is still the one of the previous import.
        None => Manifest::read(&imported.join(MANIFEST_FILE))
            .ok()
            .and_then(|previous| previous.entries.get(TARSIA_BYTECODE_ASSET).cloned())
            .filter(|previous| imported.join(&previous.blob).is_file()),
    };
    if let Some(entry) = entry {
        manifest.entries.insert(TARSIA_BYTECODE_ASSET.to_string(), entry);
    }
    report.warnings.extend(errors.iter().cloned());
    report.script_errors = errors;
    Ok(())
}

#[cfg(test)]
mod tests {

    /// The images inside a GLB get BCn and mips, whatever their size; one that cannot
    /// be read stays as it is and the model still opens.
    #[test]
    fn a_picture_that_cannot_be_read_does_not_stop_the_others() {
        let root = std::env::temp_dir().join(format!("oxide-bad-picture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let content = root.join("Content");
        std::fs::create_dir_all(&content).unwrap();
        std::fs::write(root.join("Game.oxideprj"), "[project]\nname = \"Game\"\nformat = 1\n[content]\ndir = \"Content\"\n").unwrap();
        let encode = |format, shade| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 8, image::Rgb([shade, 60, 60]))).write_to(&mut bytes, format).unwrap();
            bytes.into_inner()
        };
        // A WebP named .jpg, as browsers save it, a real JPEG, and a web page in the place of a picture.
        std::fs::write(content.join("goldfinch.jpg"), encode(image::ImageFormat::WebP, 200)).unwrap();
        std::fs::write(content.join("gull.jpg"), encode(image::ImageFormat::Jpeg, 90)).unwrap();
        std::fs::write(content.join("titmouse.jpg"), "<!DOCTYPE html><html>403</html>").unwrap();
        let project = Project::open(&root).unwrap();
        let run = || {
            let (db, _) = AssetDatabase::scan(&project).unwrap();
            let options = ImportOptions { quality: ctt::Quality::UltraFast, ..Default::default() };
            let report = import(&project, &db, &options).unwrap();
            (report, Manifest::read(&project.imported_dir().join(MANIFEST_FILE)).unwrap())
        };
        let (report, manifest) = run();
        assert!(manifest.entries.contains_key("goldfinch.ktx2") && manifest.entries.contains_key("gull.ktx2"));
        assert!(!manifest.entries.contains_key("titmouse.ktx2"));
        assert_eq!((report.textures_processed, report.textures_cached, report.file_errors.len()), (2, 0, 1));
        assert!(report.file_errors[0].starts_with("titmouse.jpg: ") && report.file_errors[0].contains("a web page"), "{:?}", report.file_errors);
        assert!(crate::pack_project(&project, &root.join("game.oxpak"), &ImportOptions { quality: ctt::Quality::UltraFast, ..Default::default() }).is_err());

        // A good picture saved halfway: the level keeps the one it had.
        let good = manifest.entries["gull.ktx2"].clone();
        std::fs::write(content.join("gull.jpg"), b"").unwrap();
        let (report, manifest) = run();
        assert_eq!(report.file_errors.len(), 2);
        assert_eq!(manifest.entries["gull.ktx2"], good);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn work_is_done_once_in_order_and_within_the_limit() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let items: Vec<u64> = (0..200).map(|k| k * 7 % 23 + 1).chain([500]).collect();
        let (now, most) = (AtomicU64::new(0), AtomicU64::new(0));
        let results = run_by_weight(&items, |&weight| weight, 40, |&weight| {
            let busy = now.fetch_add(weight.min(40), Ordering::SeqCst) + weight.min(40);
            most.fetch_max(busy, Ordering::SeqCst);
            std::thread::yield_now();
            now.fetch_sub(weight.min(40), Ordering::SeqCst);
            weight * 2
        });
        assert_eq!(results, items.iter().map(|weight| weight * 2).collect::<Vec<_>>());
        assert!(most.into_inner() <= 40);
        assert!(run_by_weight(&[0u64; 0], |_| 0, 1, |_| ()).is_empty());
    }

    /// A large texture of a model comes in as tiles, with its small levels next to them; a
    /// UDIM set is one texture; and the packaged game has both files.
    #[test]
    fn virtual_textures_have_tiles_next_to_them() {
        use oxide_render::texture_files::{ktx2::KtxFile, tiles::TileFile};
        let root = std::env::temp_dir().join(format!("oxide-virtual-textures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let content = root.join("Content");
        std::fs::create_dir_all(&content).unwrap();
        std::fs::write(
            root.join("Game.oxideprj"),
            "[project]\nname = \"Game\"\nformat = 1\n[content]\ndir = \"Content\"\n[import]\nvirtual_texture_size = 2048\n",
        )
        .unwrap();
        let picture = |side: u32| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            let image = image::RgbImage::from_fn(side, side, |x, y| image::Rgb([(x / 7) as u8, (y / 5) as u8, (x ^ y) as u8]));
            image::DynamicImage::ImageRgb8(image).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            bytes.into_inner()
        };
        std::fs::write(content.join("wall.png"), picture(2048)).unwrap();
        std::fs::write(content.join("poster.png"), picture(2048)).unwrap();
        for name in ["skin.1001.png", "skin.1002.png", "skin.1011.png"] {
            std::fs::write(content.join(name), picture(1024)).unwrap();
        }
        let gltf = r#"{"asset":{"version":"2.0"},"images":[{"uri":"wall.png"},{"uri":"skin.1001.png"}],"textures":[{"source":0},{"source":1}],
            "materials":[{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}},{"pbrMetallicRoughness":{"baseColorTexture":{"index":1}}}]}"#;
        std::fs::write(content.join("room.gltf"), gltf).unwrap();
        let project = Project::open(&root).unwrap();
        let options = ImportOptions { quality: ctt::Quality::UltraFast, ..Default::default() };
        let run = || {
            let (db, _) = AssetDatabase::scan(&project).unwrap();
            let report = import(&project, &db, &options).unwrap();
            (report, Manifest::read(&project.imported_dir().join(MANIFEST_FILE)).unwrap())
        };
        let (report, manifest) = run();
        assert_eq!((report.textures_virtual, report.textures_processed), (2, 3), "{:?}", report.warnings);
        assert!(!manifest.entries.contains_key("poster.vt"), "nobody reads its tiles");
        assert!(!manifest.entries.contains_key("skin.1002.ktx2"), "it is inside the first one");
        let blob = |name: &str| std::fs::read(project.imported_dir().join(&manifest.entries[name].blob)).unwrap();
        let open = |name: &str| {
            let bytes = blob(name);
            TileFile::open(|offset, len| Ok(bytes[offset as usize..(offset + len) as usize].to_vec())).unwrap()
        };
        let wall = open("wall.vt");
        assert_eq!((wall.width, wall.levels, wall.count()), (2048, 2, 256 + 64));
        assert_eq!(KtxFile::read_head(&blob("wall.ktx2")).unwrap().unwrap().width, 512);
        let skin = open("skin.1001.vt");
        assert_eq!((skin.width, skin.height, skin.columns, skin.rows), (2048, 2048, 2, 2));

        let (report, _) = run();
        assert_eq!((report.textures_processed, report.textures_cached), (0, 3), "all from the cache");

        // The switch of the texture wins over its size.
        let mut registry = oxide_project::AssetRegistry::load(&content).unwrap();
        let settings = |on| Some(oxide_project::TextureSettings { virtual_texture: Some(on), ..Default::default() });
        registry.assets.get_mut("wall.png").unwrap().texture = settings(false);
        registry.assets.get_mut("poster.png").unwrap().texture = settings(true);
        registry.save(&content).unwrap();
        let (_, manifest) = run();
        assert!(!manifest.entries.contains_key("wall.vt") && manifest.entries.contains_key("poster.vt"));

        let pack = root.join("game.oxpak");
        crate::pack_project(&project, &pack, &options).unwrap();
        let pack = oxide_project::pack::PackReader::open(&pack).unwrap();
        let entry = pack.get("poster.vt").unwrap();
        assert!(TileFile::open(|offset, len| pack.read_range(entry, offset, len)).is_ok());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn embedded_images_are_compressed() {
        use super::*;
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(30, 18, image::Rgba([120, 90, 40, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let mut bin = png.clone();
        bin.extend_from_slice(b"not an image");
        let mut doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteLength": png.len() }, { "buffer": 0, "byteOffset": png.len(), "byteLength": 12 }],
            "images": [{ "bufferView": 0, "mimeType": "image/png" }, { "bufferView": 1, "mimeType": "image/png" }],
            "textures": [{ "source": 0 }, { "source": 1 }],
            "materials": [{ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } }, "normalTexture": { "index": 1 } }]
        });
        let (bin, failed) = compress_embedded(&mut doc, &bin, None, ctt::Quality::Fast);
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_eq!(doc["images"][1]["mimeType"], "image/png");
        assert_eq!(doc["images"][0]["mimeType"], "image/ktx2");
        let bin = crate::axes::convert(&mut doc, Some(&bin), Default::default(), &|uri| bail!("{uri}")).unwrap();
        let view = &doc["bufferViews"][doc["images"][0]["bufferView"].as_u64().unwrap() as usize];
        let ktx2 = &bin[view["byteOffset"].as_u64().unwrap() as usize..][..view["byteLength"].as_u64().unwrap() as usize];
        assert_eq!(&ktx2[1..7], b"KTX 20");
        let word = |at: usize| u32::from_le_bytes(ktx2[at..at + 4].try_into().unwrap());
        // Width and height rounded up to whole blocks, all the way down to one texel.
        assert_eq!((word(20), word(24), word(40)), (32, 20, 6));
    }
    #[test]
    fn the_name_suggests_the_role_of_an_unused_texture() {
        use super::role_from_name;
        use oxide_project::TextureRole::*;
        assert_eq!(role_from_name("cocco/Cocco_LUI_BaseColor.png"), ColorAlpha);
        assert_eq!(role_from_name("cocco/Cocco_LUI_Normal.png"), Normal);
        assert_eq!(role_from_name("cocco/Cocco_LUI_OcclusionRoughnessMetallic.png"), Linear);
        assert_eq!(role_from_name("rock_ORM.png"), Linear);
        assert_eq!(role_from_name("rock-n.jpg"), Normal);
        assert_eq!(role_from_name("MetalPlate_BaseColor.png"), ColorAlpha);
        assert_eq!(role_from_name("sky.png"), ColorAlpha);
    }

    use super::*;

    #[test]
    fn track_analysis_is_the_companion_of_a_track() {
        let files = [oxide_protocol::track::analysis_path("audio/a.ogg"), oxide_protocol::wave::edit_path("audio/a.ogg")];
        assert_eq!(oxide_project::companions("audio/a.ogg"), files);
    }

    #[test]
    fn gltf_rewrite() {
        let mut doc: Value = serde_json::from_str(
            r#"{
              "images": [{"uri": "textures/a.png", "mimeType": "image/png"}, {"uri": "data:x"}],
              "textures": [{"source": 0}, {"source": 1}],
              "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}, "emissiveTexture": {"index": 1}}],
              "extensions": {"KHR_lights_punctual": {"lights": [{"type":"point","intensity":0.0},{"type":"spot","intensity":5.0},{"type":"point","intensity":1.0,"range":7.0}]}},
              "nodes": [
                {"extensions": {"KHR_lights_punctual": {"light": 0}}},
                {"extensions": {"KHR_lights_punctual": {"light": 1}}}
              ]
            }"#,
        )
        .unwrap();
        assert_eq!(rewrite_gltf(&mut doc), 1);
        assert_eq!(doc["images"][0]["uri"], "textures/a.stream.ktx2");
        assert!(doc["images"][0].get("mimeType").is_none());
        assert_eq!(doc["images"][1]["uri"], "data:x");
        assert!(doc["nodes"][0]["extensions"].get("KHR_lights_punctual").is_none());
        assert!(doc["nodes"][1]["extensions"].get("KHR_lights_punctual").is_some());
        let lights = &doc["extensions"]["KHR_lights_punctual"]["lights"];
        assert!((lights[1]["range"].as_f64().unwrap() - 50f64.sqrt()).abs() < 1e-9);
        assert_eq!(lights[2]["range"], 7.0);
    }

    #[test]
    fn rewrite_without_images_adds_no_keys() {
        let mut doc: Value = serde_json::from_str(r#"{"asset": {"version": "2.0"}}"#).unwrap();
        assert_eq!(rewrite_gltf(&mut doc), 0);
        assert_eq!(doc, serde_json::json!({"asset": {"version": "2.0"}}));
    }

    #[test]
    fn normal_map_compression() {
        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(64, 64, image::Rgba([128, 128, 255, 255]));
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let job = TextureJob { role: TextureRole::Normal, max_size: Some(32) };
        let ktx2 = compress_texture(&png, &job, None, ctt::Quality::UltraFast).unwrap();
        assert_eq!(&ktx2[..12], b"\xABKTX 20\xBB\r\n\x1A\n");
        // vkFormat right after the identifier: BC5 UNORM.
        assert_eq!(u32::from_le_bytes(ktx2[12..16].try_into().unwrap()), 141);
    }
    #[test]
    fn the_settings_of_a_model_reach_its_files_and_stay_after_a_reimport() {
        use super::*;
        use oxide_project::collision::{CollisionAsset, CollisionGeometry, collision_path};
        use oxide_project::{AssetRegistry, CollisionMode, GltfSettings};
        let root = std::env::temp_dir().join(format!("oxide-import-model-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).unwrap();
        let project = Project::create(&root, "Models").unwrap();
        let content = project.content_dir();
        std::fs::create_dir_all(&content).unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/face.fbx");
        std::fs::write(content.join("face.glb"), crate::fbx::to_glb(&source).unwrap().glb).unwrap();

        let options = ImportOptions { quality: Quality::UltraFast, force: false };
        let run = || {
            let (db, _) = AssetDatabase::scan(&project).unwrap();
            let report = import(&project, &db, &options).unwrap();
            let manifest = Manifest::read(&project.imported_dir().join(oxide_project::manifest::MANIFEST_FILE)).unwrap();
            (report, manifest)
        };
        let blob = |manifest: &Manifest, path: &str| std::fs::read(project.imported_dir().join(&manifest.entries[path].blob)).unwrap();
        let size = |glb: &[u8]| {
            let gltf = ::gltf::Gltf::from_slice(glb).unwrap();
            let head = gltf.nodes().find(|node| node.name() == Some("Head_LOD0")).unwrap();
            let bounds = head.mesh().unwrap().primitives().next().unwrap().bounding_box();
            (bounds.max[2] - bounds.min[2]) * head.transform().decomposed().2[2]
        };

        // New to the project: the hull drawn in the file is its collision, and
        // is not among the things to draw.
        let (first, manifest) = run();
        assert_eq!(first.collisions_processed, 1);
        let shapes = CollisionAsset::from_bytes(&blob(&manifest, &collision_path("face.glb"))).unwrap().shapes;
        assert_eq!(shapes.len(), 1);
        assert_eq!(shapes[0].name, "UCX_Head_01");
        assert!(matches!(&shapes[0].geometry, CollisionGeometry::Hull { points } if points.len() == 8), "{shapes:?}");
        let glb = blob(&manifest, "face.glb");
        let gltf = ::gltf::Gltf::from_slice(&glb).unwrap();
        assert!(gltf.nodes().all(|node| !node.name().unwrap_or_default().starts_with("UCX")), "the hull is not drawn");
        assert!(gltf.nodes().find(|node| node.name() == Some("Head_LOD1")).unwrap().extras().is_some(), "the far level says so");
        assert_eq!(gltf.animations().count(), 1);
        let before = size(&glb);

        // Another collision: the model itself does not change.
        AssetRegistry::update(&content, "face.glb", |meta| {
            meta.gltf.get_or_insert_with(GltfSettings::default).collision.get_or_insert_default().mode = Some(CollisionMode::Sphere);
        })
        .unwrap();
        let (_, after) = run();
        assert_eq!(after.entries["face.glb"].blob, manifest.entries["face.glb"].blob);
        let shapes = CollisionAsset::from_bytes(&blob(&after, &collision_path("face.glb"))).unwrap().shapes;
        assert!(matches!(shapes[0].geometry, CollisionGeometry::Sphere { .. }));

        // The exact triangles look outwards: the navigation mesh tells floors by that.
        AssetRegistry::update(&content, "face.glb", |meta| {
            meta.gltf.get_or_insert_with(GltfSettings::default).collision.get_or_insert_default().mode = Some(CollisionMode::Mesh);
        })
        .unwrap();
        let shapes = CollisionAsset::from_bytes(&blob(&run().1, &collision_path("face.glb"))).unwrap().shapes;
        let CollisionGeometry::Mesh { vertices, indices } = &shapes[0].geometry else { panic!("{shapes:?}") };
        let corner = |index: u32| oxide_axes::glam::Vec3::from(vertices[index as usize]);
        let volume: f32 = indices.iter().map(|[a, b, c]| corner(*a).dot(corner(*b).cross(corner(*c))) / 6.0).sum();
        assert!((volume - 1.0).abs() < 1e-3, "the first level, a cube of one metre: {volume}");

        AssetRegistry::update(&content, "face.glb", |meta| {
            meta.gltf.get_or_insert_with(GltfSettings::default).collision.get_or_insert_default().mode = Some(CollisionMode::Sphere);
        })
        .unwrap();

        // Twice the size, without animations; the file changes and the settings stay.
        AssetRegistry::update(&content, "face.glb", |meta| {
            let gltf = meta.gltf.get_or_insert_with(GltfSettings::default);
            (gltf.scale, gltf.animations) = (Some(2.0), Some(false));
        })
        .unwrap();
        let mut glb = crate::fbx::to_glb(&source).unwrap().glb;
        let at = glb.windows(18).position(|bytes| bytes == b"OxideEngine FBX im").unwrap();
        glb[at] = b'o';
        std::fs::write(content.join("face.glb"), glb).unwrap();
        let (_, after) = run();
        let glb = blob(&after, "face.glb");
        assert!((size(&glb) - 2.0 * before).abs() < 1e-3, "{} {before}", size(&glb));
        assert_eq!(::gltf::Gltf::from_slice(&glb).unwrap().animations().count(), 0);
        let shapes = CollisionAsset::from_bytes(&blob(&after, &collision_path("face.glb"))).unwrap().shapes;
        assert!(matches!(shapes[0].geometry, CollisionGeometry::Sphere { radius } if (0.9..=2.6).contains(&radius)), "{shapes:?}");

        // No collision: no file.
        AssetRegistry::update(&content, "face.glb", |meta| {
            meta.gltf.get_or_insert_with(GltfSettings::default).collision.get_or_insert_default().mode = Some(CollisionMode::None);
        })
        .unwrap();
        let (_, after) = run();
        assert!(!after.entries.contains_key(&collision_path("face.glb")));
        std::fs::remove_dir_all(&root).ok();
    }
}
