//! Import: dalle sorgenti in `Content` ai processati in `.oxide/imported`.
//!
//! - Texture PNG/JPEG → KTX2 BCn con mip e supercompressione zstd, via `ctt`
//!   (lo stesso compressore del `CompressedImageSaver` di Bevy 0.20). Il ruolo
//!   (colore, alpha, normal, lineare) arriva dai materiali glTF che la usano.
//! - glTF → stesso JSON con gli URI delle immagini riscritti in `.ktx2` e le
//!   luci a intensità zero rimosse. I `.bin` restano identici.
//! - HDR → copiati così come sono.
//! - Gaussian splats (`.ply`, `.spz`) → `.oxsplat` (see `splat`).
//!
//! Ogni processato è un blob il cui nome è l'hash di (sorgente, impostazioni,
//! versione della pipeline): rinominare una sorgente non costa nulla, cambiare
//! un'impostazione rifà solo ciò che serve.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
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

pub use ctt::Quality;

/// Cambia quando cambia la compressione delle texture: invalida i loro blob.
/// I glTF non ne hanno bisogno, il loro blob è indirizzato dal JSON prodotto.
pub const TEXTURE_PIPELINE_VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct ImportOptions {
    pub quality: ctt::Quality,
    /// Ignora la cache e rifà tutto.
    pub force: bool,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self { quality: ctt::Quality::Basic, force: false }
    }
}

impl ImportOptions {
    /// Le opzioni scritte nel file di progetto (`[import] quality`).
    pub fn for_project(project: &Project) -> anyhow::Result<Self> {
        let quality = match project.config.import.quality.as_deref() {
            Some(name) => parse_quality(name)?,
            None => ctt::Quality::Basic,
        };
        Ok(Self { quality, force: false })
    }
}

/// Nomi delle qualità di compressione, dalla più veloce alla migliore.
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

/// I percorsi logici il cui processato è cambiato fra due manifest (nuovi o
/// con un blob diverso): quelli da ricaricare nel gioco.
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
    /// Texture non usate da nessun glTF: non vengono processate.
    pub textures_unreferenced: usize,
    pub gltf_processed: usize,
    pub lights_removed: usize,
    /// glTF le cui luci puntiformi sono state accorpate: (percorso, risultato).
    pub lights_merged: Vec<(String, crate::lights::LightMerge)>,
    pub source_bytes: u64,
    pub output_bytes: u64,
    pub texture_time: Duration,
    pub total_time: Duration,
    pub warnings: Vec<String>,
    /// glTF convertiti in geometria virtualizzata (Facet) e presi dalla cache.
    pub facet_processed: usize,
    pub facet_cached: usize,
    /// Triangoli sorgente delle primitive convertite in questo import.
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

/// Impostazioni effettive di una texture: entrano nella chiave della cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TextureJob {
    role: TextureRole,
    max_size: Option<u32>,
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

    // 1. Ruolo di ogni texture, raccolto da tutti i glTF che la usano.
    let mut documents = Vec::new();
    let mut glbs = Vec::new();
    let mut roles: HashMap<AssetGuid, TextureRole> = HashMap::new();
    for record in db.assets.values().filter(|r| r.kind == AssetKind::Gltf) {
        let bytes = std::fs::read(content.join(&record.path))?;
        if bytes.starts_with(b"glTF") {
            // GLB: buffers and images are inside the file (animated characters,
            // downloaded models). The embedded textures stay PNG/JPEG: no BCn
            // and no mips until they are needed.
            if record.gltf.as_ref().is_some_and(|g| g.virtual_geometry == Some(true)) {
                report.warnings.push(format!("{}: virtual geometry is not available for GLB files yet (use .gltf + .bin)", record.path));
            }
            glbs.push(record);
            continue;
        }
        let doc = gltf::parse_document(&bytes).with_context(|| record.path.clone())?;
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
            report.warnings.push(format!("{}: riferimento mancante {missing}", record.path));
        }
        documents.push((record, doc));
    }

    // 1b. Le texture usate da materiali a grafo ed effetti: senza un glTF che le usi
    //     non avrebbero un ruolo e non verrebbero importate.
    for (path, role) in material_texture_roles(db, &content, &mut report) {
        if let Some(texture) = db.by_path(&path) {
            roles.entry(texture.guid).or_insert(role);
        }
    }

    // 1c. E quelle dei layer dei terreni.
    for record in db.assets.values().filter(|r| r.kind == AssetKind::Terrain) {
        let text = std::fs::read_to_string(content.join(&record.path)).unwrap_or_default();
        match oxide_protocol::terrain::TerrainDef::from_ron(&text) {
            Ok(def) => {
                for layer in &def.layers {
                    for (path, role) in [(&layer.albedo, TextureRole::Color), (&layer.normal, TextureRole::Normal), (&layer.surface, TextureRole::Linear)] {
                        if let Some(texture) = db.by_path(path) {
                            roles.entry(texture.guid).or_insert(role);
                        }
                    }
                }
            }
            Err(error) => report.warnings.push(format!("{}: {error}", record.path)),
        }
    }

    // 2. Texture, in parallelo.
    let texture_start = Instant::now();
    let jobs: Vec<(&AssetRecord, TextureJob)> = db
        .assets
        .values()
        .filter(|r| r.kind == AssetKind::Texture)
        .filter_map(|record| {
            let settings = record.texture.clone().unwrap_or_default();
            let role = settings.role.or_else(|| roles.get(&record.guid).copied())?;
            let max_size = settings.max_size.or(project.config.import.max_texture_size);
            Some((record, TextureJob { role, max_size }))
        })
        .collect();
    report.textures_unreferenced =
        db.assets.values().filter(|r| r.kind == AssetKind::Texture).count() - jobs.len();

    let processed = AtomicUsize::new(0);
    let source_bytes = AtomicU64::new(0);
    let results: Vec<anyhow::Result<(String, ManifestEntry)>> = jobs
        .par_iter()
        .map(|(record, job)| {
            let key = cache_key(&[
                &record.hash,
                &format!("{job:?}"),
                &format!("{:?}", options.quality),
            ]);
            let blob = format!("{key}.ktx2");
            let out = imported.join(&blob);
            if options.force || !out.is_file() {
                let source = std::fs::read(content.join(&record.path))?;
                source_bytes.fetch_add(source.len() as u64, Ordering::Relaxed);
                let ktx2 = compress_texture(&source, job, options.quality)
                    .with_context(|| format!("compressing {}", record.path))?;
                write_atomic(&out, &ktx2)?;
                processed.fetch_add(1, Ordering::Relaxed);
            }
            let size = std::fs::metadata(&out)?.len();
            let logical = with_extension(&record.path, "ktx2");
            Ok((logical, ManifestEntry { source: record.guid, blob, size }))
        })
        .collect();
    for result in results {
        let (logical, entry) = result?;
        manifest.entries.insert(logical, entry);
    }
    report.textures_processed = processed.into_inner();
    report.textures_cached = jobs.len() - report.textures_processed;
    report.source_bytes += source_bytes.into_inner();
    report.texture_time = texture_start.elapsed();

    // 3. glTF riscritti e i loro buffer.
    for (record, mut doc) in documents {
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

        if settings.virtual_geometry == Some(true) {
            let facet = crate::facet::ConvertOptions {
                precision: project
                    .config
                    .import
                    .facet_position_precision
                    .unwrap_or(oxide_render::facet::core::encode::DEFAULT_POSITION_PRECISION),
                blend_as_mask: settings.alpha_blend_as_mask == Some(true),
                ignore_vertex_colors: settings.ignore_vertex_colors == Some(true),
            };
            import_facet(project, db, record, &doc, &bin_blob, facet, options, &mut manifest, &mut report)
                .with_context(|| format!("Facet: {}", record.path))?;
        }
    }

    // GLB: the same conversion, in one file.
    let converted: Vec<(&AssetRecord, anyhow::Result<ManifestEntry>)> =
        glbs.par_iter().map(|record| (*record, convert_glb(&content, &imported, record, options.force))).collect();
    for (record, result) in converted {
        match result {
            Ok(entry) => {
                manifest.entries.insert(record.path.clone(), entry);
                report.gltf_processed += 1;
            }
            Err(error) => report.warnings.push(format!("{}: {error:#}", record.path)),
        }
    }

    // 4. HDR: copiati. E così shader, effetti di particelle, suoni, mixer audio,
    // scene, i file della UI (documenti, temi, stringhe, font) e le macchine a
    // stati di animazione.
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
        )
    }) {
        let entry = copy_blob(&content, &imported, record, options.force, &mut report)?;
        manifest.entries.insert(record.path.clone(), entry);
        // A track gets its analysis (`<track>.oxbeat`, next to it in the
        // Content): new, changed or forced tracks are analysed again, the
        // corrections by hand stay.
        if record.kind == AssetKind::Audio {
            let started = Instant::now();
            match oxide_beat::refresh(&content.join(&record.path), options.force) {
                Ok(refresh) if refresh.analysed => {
                    report.tracks_analysed += 1;
                    report.track_time += started.elapsed();
                }
                Ok(_) => {}
                Err(error) => report.warnings.push(format!("{}: track analysis: {error:#}", record.path)),
            }
        }
        // The data of a terrain, the analysis of a track: same asset, another file.
        if let Some(path) = oxide_project::companion(&record.path).filter(|path| content.join(path).is_file()) {
            let bytes = std::fs::read(content.join(&path))?;
            let extension = path.rsplit_once('.').map_or("bin", |(_, extension)| extension);
            let blob = format!("{}.{}", &blake3::hash(&bytes).to_hex()[..32], extension);
            let out = imported.join(&blob);
            if options.force || !out.is_file() {
                write_atomic(&out, &bytes)?;
            }
            manifest.entries.insert(path, ManifestEntry { source: record.guid, blob, size: bytes.len() as u64 });
        }
    }

    // 4b. Gaussian splats → `.oxsplat`.
    crate::splat::import_splats(project, db, options, &mut manifest, &mut report)?;

    // 5. Script Tarsia (`.ox`) -> bytecode `.oxbc` senza includere sorgenti nel pacchetto.
    compile_tarsia_scripts(&content, &imported, db, options.force, &mut manifest)?;

    report.output_bytes = manifest.entries.values().map(|e| e.size).sum();
    manifest.write(&imported.join(MANIFEST_FILE))?;
    report.total_time = start.elapsed();
    Ok(report)
}

/// Il ruolo delle texture usate da effetti, materiali, funzioni e istanze a grafo:
/// normal map per chi le legge con Normal Map o Triplanar Normal, colore con
/// alpha per le altre. Un file che non si legge è un avviso, non un errore
/// dell'import (lo segnala l'editor sul materiale).
fn material_texture_roles(db: &AssetDatabase, content: &Path, report: &mut ImportReport) -> Vec<(String, TextureRole)> {
    use oxide_render::effect_model::{AssetHint, EffectDef};
    use oxide_render::material_graph::core::usage::{TextureUse, texture_usage};
    use oxide_render::material_graph::core::{MaterialGraph, MaterialInstance, Value, instance};
    let role = |usage: TextureUse| match usage {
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
                // L'uso di un parametro texture lo decide il grafo in cima alla catena.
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
                // Testo non valido: lo dice l'editor dell'effetto.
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

/// Geometria virtualizzata di un glTF: `<percorso>.facet` (gerarchia, tabelle,
/// pagine radice) e `<percorso>.facet_pages` (pagine di streaming). La chiave
/// dipende dal glTF sorgente, dai suoi buffer, dalla precisione e dalla
/// versione della pipeline di Facet.
fn import_facet(
    project: &Project,
    db: &AssetDatabase,
    record: &AssetRecord,
    doc: &Value,
    bin_blob: &Path,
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
        record.hash.clone(),
    ];
    for dep in record.dependencies.iter().filter_map(|guid| db.get(*guid)) {
        if dep.kind == AssetKind::Buffer {
            parts.push(dep.hash.clone());
        }
    }
    let key = cache_key(&parts.iter().map(String::as_str).collect::<Vec<_>>());
    let imported = project.imported_dir();
    let (meta_blob, pages_blob) = (format!("{key}.facet"), format!("{key}.facet_pages"));
    let (meta_out, pages_out) = (imported.join(&meta_blob), imported.join(&pages_blob));
    if options.force || !meta_out.is_file() || !pages_out.is_file() {
        let start = Instant::now();
        // The converted glTF has one buffer, the one written next to it.
        let (file, stats) = crate::facet::convert(
            doc,
            &|_| std::fs::read(bin_blob).with_context(|| format!("buffer {}", bin_blob.display())),
            facet,
        )?;
        for skipped in &stats.skipped {
            report.warnings.push(format!("{}: Facet salta {skipped}", record.path));
        }
        // Prima le pagine, poi il `.facet`: chi trova il `.facet` trova anche le pagine.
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
    let mut parts = vec!["gltf".to_owned(), crate::axes::GLTF_PIPELINE_VERSION.to_string(), record.path.clone(), blake3::hash(&source).to_hex().to_string()];
    let buffers = record.dependencies.iter().filter_map(|guid| db.get(*guid)).filter(|dep| dep.kind == AssetKind::Buffer);
    parts.extend(buffers.map(|buffer| buffer.hash.clone()));
    let key = cache_key(&parts.iter().map(String::as_str).collect::<Vec<_>>());
    let (blob, bin_blob) = (format!("{key}.gltf"), format!("{key}.bin"));
    let (out, bin_out) = (imported.join(&blob), imported.join(&bin_blob));
    if force || !out.is_file() || !bin_out.is_file() {
        let bin = crate::axes::convert(&mut doc, None, &|uri| {
            let path = gltf::resolve_uri(&record.path, uri);
            let bytes = std::fs::read(content.join(&path)).with_context(|| format!("buffer {path}"))?;
            Ok(bytes)
        })?;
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

/// Writes a GLB in the engine's axes.
fn convert_glb(content: &Path, imported: &Path, record: &AssetRecord, force: bool) -> anyhow::Result<ManifestEntry> {
    let key = cache_key(&["glb", &crate::axes::GLTF_PIPELINE_VERSION.to_string(), &record.hash]);
    let blob = format!("{key}.glb");
    let out = imported.join(&blob);
    if force || !out.is_file() {
        let bytes = std::fs::read(content.join(&record.path))?;
        let mut doc = gltf::parse_document(&bytes)?;
        let bin = crate::axes::convert(&mut doc, crate::axes::glb_bin(&bytes), &|uri| bail!("a GLB with the external buffer {uri}"))?;
        write_atomic(&out, &crate::axes::write_glb(&doc, &bin)?)?;
    }
    let size = std::fs::metadata(&out)?.len();
    Ok(ManifestEntry { source: record.guid, blob, size })
}

pub(crate) fn cache_key(parts: &[&str]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&TEXTURE_PIPELINE_VERSION.to_le_bytes());
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update(&[0]);
    }
    // 128 bit bastano e tengono corti i nomi dei file.
    hasher.finalize().to_hex()[..32].to_owned()
}

fn with_extension(path: &str, ext: &str) -> String {
    match path.rsplit_once('.') {
        Some((stem, _)) if !stem.ends_with('/') => format!("{stem}.{ext}"),
        _ => format!("{path}.{ext}"),
    }
}

fn copy_blob(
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

/// Illuminamento sotto cui una luce senza `range` smette di contare.
const MIN_LUX: f64 = 0.1;

/// Luci puntiformi per glTF oltre le quali si accorpano (`[import] max_point_lights`).
pub const DEFAULT_POINT_LIGHT_BUDGET: u32 = 256;

/// Riscrive il glTF processato. Restituisce il numero di luci tolte.
fn rewrite_gltf(doc: &mut Value) -> usize {
    // Only the images a material uses are converted to KTX2: the others go, with
    // their textures, so the loader never looks for a file the import did not write.
    gltf::prune_unused_textures(doc);
    // Attenzione: `doc["chiave"]` in contesto mutabile inserisce `null` se manca.
    if let Some(images) = doc.get_mut("images").and_then(Value::as_array_mut) {
        for image in images {
            let Some(uri) = image["uri"].as_str() else { continue };
            if uri.starts_with("data:") {
                continue;
            }
            image["uri"] = Value::String(with_extension(uri, "ktx2"));
            if let Some(object) = image.as_object_mut() {
                object.remove("mimeType");
            }
        }
    }

    // Luci puntiformi e spot senza `range`: Bevy userebbe 20 m per tutte e il
    // clustering non scarterebbe nulla. Il raggio diventa la distanza a cui
    // l'illuminamento scende sotto MIN_LUX (intensità glTF in candele: E = I / d²).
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
    // Gli esportatori a volte perdono le unità fotometriche e scrivono
    // intensità 0: luci spente che costano comunque nel clustering.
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

/// Decodifica, eventualmente riduce, e comprime in KTX2.
fn compress_texture(
    source: &[u8],
    job: &TextureJob,
    quality: ctt::Quality,
) -> anyhow::Result<Vec<u8>> {
    let decoded = image::load_from_memory(source)?;
    let mut rgba = decoded.to_rgba8();
    if let Some(max) = job.max_size {
        let (w, h) = rgba.dimensions();
        if w.max(h) > max {
            let scale = max as f32 / w.max(h) as f32;
            let (nw, nh) = (((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1));
            rgba = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
        }
    }
    let (width, height) = rgba.dimensions();

    // ctt vuole il formato UNORM: la variante sRGB la ricava dallo spazio colore.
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

/// Statistiche per la CLI: quanti asset per tipo e quanto pesano.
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

fn compile_tarsia_scripts(
    content: &Path,
    imported: &Path,
    db: &AssetDatabase,
    force: bool,
    manifest: &mut Manifest,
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

    let mut proj = oxide_tarsia::project::TarsiaProject::new();
    let mut hasher = blake3::Hasher::new();
    for record in &scripts {
        let abs = content.join(&record.path);
        let src = std::fs::read_to_string(&abs)
            .with_context(|| format!("reading Tarsia script {}", abs.display()))?;
        hasher.update(record.path.as_bytes());
        hasher.update(src.as_bytes());
        proj.add_or_update(&record.path, src);
    }

    let hash = hasher.finalize().to_hex()[..32].to_string();
    let blob = format!("{hash}.oxbc");
    let out = imported.join(&blob);
    let size = if force || !out.is_file() {
        let schema = oxide_tarsia::types::WorldSchema::with_oxide_builtins();
        let build = proj.check_and_compile(&schema);
        let errors: Vec<String> = build
            .diagnostics
            .iter()
            .filter(|d| d.severity == oxide_tarsia::diagnostic::Severity::Error)
            .map(|d| format!("[{}] {}", d.code, d.message))
            .collect();
        if !errors.is_empty() {
            bail!("Tarsia script compilation failed:\n  {}", errors.join("\n  "));
        }
        let bytes = build
            .bytecode
            .to_oxbc_bytes()
            .map_err(|e| anyhow::anyhow!("Tarsia bytecode encoding failed: {e}"))?;
        write_atomic(&out, &bytes)?;
        bytes.len() as u64
    } else {
        std::fs::metadata(&out)?.len()
    };

    manifest.entries.insert(
        TARSIA_BYTECODE_ASSET.to_string(),
        ManifestEntry {
            source: scripts[0].guid,
            blob,
            size,
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_analysis_is_the_companion_of_a_track() {
        assert_eq!(oxide_project::companion("audio/a.ogg"), Some(oxide_protocol::track::analysis_path("audio/a.ogg")));
    }

    #[test]
    fn riscrittura_gltf() {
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
        assert_eq!(doc["images"][0]["uri"], "textures/a.ktx2");
        assert!(doc["images"][0].get("mimeType").is_none());
        assert_eq!(doc["images"][1]["uri"], "data:x");
        assert!(doc["nodes"][0]["extensions"].get("KHR_lights_punctual").is_none());
        assert!(doc["nodes"][1]["extensions"].get("KHR_lights_punctual").is_some());
        let lights = &doc["extensions"]["KHR_lights_punctual"]["lights"];
        assert!((lights[1]["range"].as_f64().unwrap() - 50f64.sqrt()).abs() < 1e-9);
        assert_eq!(lights[2]["range"], 7.0);
    }

    #[test]
    fn riscrittura_senza_immagini_non_aggiunge_chiavi() {
        let mut doc: Value = serde_json::from_str(r#"{"asset": {"version": "2.0"}}"#).unwrap();
        assert_eq!(rewrite_gltf(&mut doc), 0);
        assert_eq!(doc, serde_json::json!({"asset": {"version": "2.0"}}));
    }

    #[test]
    fn compressione_normal_map() {
        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(64, 64, image::Rgba([128, 128, 255, 255]));
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let job = TextureJob { role: TextureRole::Normal, max_size: Some(32) };
        let ktx2 = compress_texture(&png, &job, ctt::Quality::UltraFast).unwrap();
        assert_eq!(&ktx2[..12], b"\xABKTX 20\xBB\r\n\x1A\n");
        // vkFormat subito dopo l'identificatore: BC5 UNORM.
        assert_eq!(u32::from_le_bytes(ktx2[12..16].try_into().unwrap()), 141);
    }
}
