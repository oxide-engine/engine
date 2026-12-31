//! The asset database: scan of `Content`, GUIDs, dependency graph and the
//! local search index.
//!
//! The truth is in files that go in git: the sources in `Content` and the
//! registry `Content/.oxassets` (GUIDs and import settings, see
//! [`crate::registry`]). Everything else is derived and lives in
//! `.oxide/index.db`, a SQLite database that is never versioned and can be
//! deleted at any time: hashes and dates (so the next scan only reads what
//! changed), resolved dependencies, and a full-text index (FTS5) over names,
//! paths and the text of the engine's formats, for project-wide search.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::UNIX_EPOCH;

use anyhow::Context;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::gltf;
use crate::registry::{AssetMeta, AssetRegistry};
use crate::{AssetGuid, AssetKind, ContentPath, GltfSettings, Project, SplatSettings, TextureSettings};

/// Layout of `index.db`. A file with another layout is thrown away and
/// rebuilt: it is a cache.
const INDEX_SCHEMA: i32 = 1;
/// Text assets larger than this are indexed by name only.
const MAX_INDEXED_TEXT: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssetRecord {
    pub guid: AssetGuid,
    pub path: ContentPath,
    pub kind: AssetKind,
    pub size: u64,
    /// Modification time in nanoseconds since the Unix epoch.
    pub modified: u64,
    /// BLAKE3 of the content, in hexadecimal.
    pub hash: String,
    /// Assets this one depends on (for a glTF: buffers and images).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<AssetGuid>,
    /// References that match no file in `Content`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<TextureSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gltf: Option<GltfSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splat: Option<SplatSettings>,
    /// glTF: the animations (clips) it contains.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub animations: Vec<gltf::AnimationInfo>,
    /// glTF: bones of the first skin (0 = no skeleton).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub joints: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AssetDatabase {
    pub assets: BTreeMap<AssetGuid, AssetRecord>,
    #[serde(skip)]
    by_path: HashMap<ContentPath, AssetGuid>,
}

/// What changed since the previous scan.
#[derive(Clone, Debug, Default)]
pub struct ScanReport {
    pub added: Vec<ContentPath>,
    /// (from, to): the same content found at another path, moved outside the
    /// editor. It keeps its GUID and settings.
    pub moved: Vec<(ContentPath, ContentPath)>,
    pub changed: Vec<ContentPath>,
    pub removed: Vec<ContentPath>,
    /// Copies of an asset that carried its GUID along: they get a new one.
    pub regenerated_guid: Vec<ContentPath>,
    pub unchanged: usize,
    /// Bytes actually read to compute hashes.
    pub hashed_bytes: u64,
}

/// One result of [`AssetDatabase::search`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SearchHit {
    pub path: ContentPath,
    pub kind: AssetKind,
    /// The matching text around the words; empty when only the name or the
    /// path matched.
    pub snippet: String,
    /// Byte ranges of the matching words in `snippet`.
    pub highlights: Vec<std::ops::Range<usize>>,
}

/// Marks the start and the end of a matching word in SQLite's snippets:
/// control characters, which never appear in the indexed text, unlike brackets.
const MATCH_START: char = '\u{2}';
const MATCH_END: char = '\u{3}';

impl SearchHit {
    /// The snippet with every matching word between `open` and `close`.
    pub fn marked(&self, open: &str, close: &str) -> String {
        let mut text = String::new();
        let mut at = 0;
        for range in &self.highlights {
            text.push_str(&self.snippet[at..range.start]);
            text.push_str(open);
            text.push_str(&self.snippet[range.clone()]);
            text.push_str(close);
            at = range.end;
        }
        text.push_str(&self.snippet[at..]);
        text
    }
}

/// Splits a snippet with [`MATCH_START`]/[`MATCH_END`] marks into plain text
/// and the ranges of the marked words. Whitespace runs become one space.
fn parse_snippet(marked: &str) -> (String, Vec<std::ops::Range<usize>>) {
    let marked = marked.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = String::with_capacity(marked.len());
    let mut highlights = Vec::new();
    let mut start = None;
    for ch in marked.chars() {
        match ch {
            MATCH_START => start = Some(text.len()),
            MATCH_END => {
                if let Some(start) = start.take() {
                    highlights.push(start..text.len());
                }
            }
            ch if ch.is_control() => {}
            ch => text.push(ch),
        }
    }
    (text, highlights)
}

impl AssetDatabase {
    pub fn empty() -> Self {
        Self::default()
    }

    /// Reads the index; empty if it is missing or unreadable.
    pub fn load(project: &Project) -> Self {
        let read = || -> anyhow::Result<Self> {
            let path = project.database_path();
            anyhow::ensure!(path.is_file());
            let connection = open_index(&path)?;
            let mut statement = connection.prepare("SELECT record FROM assets")?;
            let mut db = Self::empty();
            for record in statement.query_map([], |row| row.get::<_, String>(0))? {
                let record: AssetRecord = serde_json::from_str(&record?)?;
                db.assets.insert(record.guid, record);
            }
            db.reindex();
            Ok(db)
        };
        read().unwrap_or_else(|_| Self::empty())
    }

    /// Writes the index: records and dependencies, and the search text of the
    /// assets whose content changed since the last save.
    pub fn save(&self, project: &Project) -> anyhow::Result<()> {
        std::fs::create_dir_all(project.cache_dir())?;
        let mut connection = open_index(&project.database_path())?;
        let content = project.content_dir();
        let tx = connection.transaction()?;
        tx.execute("DELETE FROM assets", [])?;
        tx.execute("DELETE FROM dependencies", [])?;
        {
            let mut insert = tx.prepare("INSERT INTO assets (guid, path, kind, hash, record) VALUES (?1, ?2, ?3, ?4, ?5)")?;
            let mut dependency = tx.prepare("INSERT OR IGNORE INTO dependencies (asset, target) VALUES (?1, ?2)")?;
            for record in self.assets.values() {
                let guid = record.guid.to_string();
                insert.execute(params![guid, record.path, record.kind.key(), record.hash, serde_json::to_string(record)?])?;
                for target in &record.dependencies {
                    dependency.execute(params![guid, target.to_string()])?;
                }
            }
        }
        // Search text: only what changed is read again.
        let indexed: HashMap<String, (i64, String)> = {
            let mut statement = tx.prepare("SELECT id, path, hash FROM search_state")?;
            let rows = statement.query_map([], |row| Ok((row.get::<_, String>(1)?, (row.get::<_, i64>(0)?, row.get::<_, String>(2)?))))?;
            rows.collect::<Result<_, _>>()?
        };
        let current: HashSet<&str> = self.assets.values().map(|record| record.path.as_str()).collect();
        for (path, (id, _)) in &indexed {
            if !current.contains(path.as_str()) {
                tx.execute("DELETE FROM search WHERE rowid = ?1", [id])?;
                tx.execute("DELETE FROM search_state WHERE id = ?1", [id])?;
            }
        }
        for record in self.assets.values() {
            let previous = indexed.get(&record.path);
            if previous.is_some_and(|(_, hash)| *hash == record.hash) {
                continue;
            }
            if let Some((id, _)) = previous {
                tx.execute("DELETE FROM search WHERE rowid = ?1", [id])?;
                tx.execute("DELETE FROM search_state WHERE id = ?1", [id])?;
            }
            tx.execute("INSERT INTO search_state (path, hash) VALUES (?1, ?2)", params![record.path, record.hash])?;
            let id = tx.last_insert_rowid();
            let name = record.path.rsplit('/').next().unwrap_or(&record.path);
            tx.execute(
                "INSERT INTO search (rowid, name, path, kind, body) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, name, record.path, record.kind.key(), search_body(&content, record)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Project-wide search: names, paths and the text of the engine's
    /// formats (levels, materials, scripts, UI, string tables…). Every word
    /// must match, as a word prefix (`cam` finds `CameraShake` and
    /// `camera_rig`). Best matches first; names weigh more than content.
    pub fn search(project: &Project, query: &str, kinds: &[AssetKind], limit: usize) -> anyhow::Result<Vec<SearchHit>> {
        let Some(expression) = fts_query(query) else { return Ok(Vec::new()) };
        let path = project.database_path();
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let connection = open_index(&path)?;
        let mut sql = String::from(
            "SELECT path, kind, snippet(search, 3, char(2), char(3), '…', 12) FROM search WHERE search MATCH ?1",
        );
        if !kinds.is_empty() {
            let list: Vec<String> = kinds.iter().map(|kind| format!("'{}'", kind.key())).collect();
            sql.push_str(&format!(" AND kind IN ({})", list.join(",")));
        }
        sql.push_str(" ORDER BY bm25(search, 10.0, 4.0, 0.0, 1.0) LIMIT ?2");
        let mut statement = connection.prepare(&sql)?;
        let rows = statement.query_map(params![expression, limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })?;
        let mut hits = Vec::new();
        for row in rows {
            let (path, kind, snippet) = row?;
            let Some(kind) = AssetKind::from_key(&kind) else { continue };
            let (snippet, highlights) = parse_snippet(&snippet);
            // No marked word: the name or the path matched, the text is noise.
            let snippet = if highlights.is_empty() { String::new() } else { snippet };
            hits.push(SearchHit { path, kind, snippet, highlights });
        }
        Ok(hits)
    }

    fn reindex(&mut self) {
        self.by_path = self.assets.values().map(|record| (record.path.clone(), record.guid)).collect();
    }

    pub fn get(&self, guid: AssetGuid) -> Option<&AssetRecord> {
        self.assets.get(&guid)
    }

    pub fn by_path(&self, path: &str) -> Option<&AssetRecord> {
        self.by_path.get(path).and_then(|guid| self.assets.get(guid))
    }

    /// Who depends on `guid`: hot reload uses it to know what to redo.
    pub fn dependents(&self, guid: AssetGuid) -> Vec<AssetGuid> {
        self.assets.values().filter(|record| record.dependencies.contains(&guid)).map(|record| record.guid).collect()
    }

    /// The roots plus everything they depend on, transitively: the set that
    /// goes in the package.
    pub fn closure(&self, roots: impl IntoIterator<Item = AssetGuid>) -> BTreeSet<AssetGuid> {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<_> = roots.into_iter().collect();
        while let Some(guid) = stack.pop() {
            if seen.insert(guid)
                && let Some(record) = self.assets.get(&guid)
            {
                stack.extend(record.dependencies.iter().copied());
            }
        }
        seen
    }

    /// Scans `Content`: gives GUIDs to new files, recognises files moved
    /// outside the editor (same content, new path), hashes what changed and
    /// resolves dependencies. Writes the registry if it changed; the index
    /// is written by the caller with [`save`](Self::save).
    pub fn scan(project: &Project) -> anyhow::Result<(Self, ScanReport)> {
        let previous = Self::load(project);
        let content = project.content_dir();
        let mut registry = AssetRegistry::load(&content)?;
        let mut report = ScanReport::default();

        let mut sources = Vec::new();
        walk(&content, "", &mut sources).with_context(|| format!("scanning {}", content.display()))?;
        sources.sort();
        let on_disk: HashSet<&str> = sources.iter().map(|(path, _)| path.as_str()).collect();

        // Registry entries whose file is gone: a file with the same content
        // elsewhere is the same asset, moved.
        let mut gone: HashMap<String, (ContentPath, AssetMeta)> = HashMap::new();
        let mut gone_paths: Vec<ContentPath> = Vec::new();
        for (path, meta) in &registry.assets {
            if on_disk.contains(path.as_str()) {
                continue;
            }
            gone_paths.push(path.clone());
            if let Some(old) = previous.get(meta.guid).filter(|old| old.path == *path) {
                gone.insert(old.hash.clone(), (path.clone(), meta.clone()));
            }
        }

        let mut db = Self::empty();
        let mut seen_guids = HashSet::new();
        let mut entries: BTreeMap<ContentPath, AssetMeta> = BTreeMap::new();
        for (path, kind) in &sources {
            let file = content.join(path);
            let fs_meta = std::fs::metadata(&file)?;
            let size = fs_meta.len();
            let modified = fs_meta.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64);

            let cached = previous.by_path(path).filter(|old| old.size == size && old.modified == modified);
            let hash = match cached {
                Some(old) => old.hash.clone(),
                None => {
                    report.hashed_bytes += size;
                    hash_file(&file)?
                }
            };

            let meta = match registry.assets.get(path) {
                Some(meta) => {
                    let mut meta = meta.clone();
                    if !seen_guids.insert(meta.guid) {
                        report.regenerated_guid.push(path.clone());
                        meta.guid = AssetGuid::new();
                        seen_guids.insert(meta.guid);
                    }
                    match previous.get(meta.guid) {
                        None => report.added.push(path.clone()),
                        Some(old) if old.hash != hash => report.changed.push(path.clone()),
                        Some(_) => report.unchanged += 1,
                    }
                    meta
                }
                None => {
                    let meta = match gone.remove(&hash) {
                        Some((old_path, meta)) => {
                            report.moved.push((old_path, path.clone()));
                            meta
                        }
                        None => {
                            report.added.push(path.clone());
                            AssetMeta::new_file(AssetGuid::new(), Some(*kind))
                        }
                    };
                    seen_guids.insert(meta.guid);
                    meta
                }
            };

            db.assets.insert(
                meta.guid,
                AssetRecord {
                    guid: meta.guid,
                    path: path.clone(),
                    kind: *kind,
                    size,
                    modified,
                    hash,
                    dependencies: Vec::new(),
                    missing: Vec::new(),
                    texture: meta.texture.clone(),
                    gltf: meta.gltf.clone(),
                    splat: meta.splat.clone(),
                    animations: Vec::new(),
                    joints: 0,
                },
            );
            entries.insert(path.clone(), meta);
        }

        for path in gone_paths {
            if !report.moved.iter().any(|(from, _)| *from == path) {
                report.removed.push(path);
            }
        }
        // Assets known to the index but never registered (an index older
        // than the registry): also removed.
        for old in previous.assets.values() {
            if !db.assets.contains_key(&old.guid)
                && !on_disk.contains(old.path.as_str())
                && !report.removed.contains(&old.path)
                && !report.moved.iter().any(|(from, _)| *from == old.path)
            {
                report.removed.push(old.path.clone());
            }
        }

        registry.assets = entries;
        registry.save(&content)?;
        db.reindex();
        db.resolve_dependencies(&content)?;
        Ok((db, report))
    }

    fn resolve_dependencies(&mut self, content: &Path) -> anyhow::Result<()> {
        let gltfs: Vec<_> = self
            .assets
            .values()
            .filter(|record| record.kind == AssetKind::Gltf)
            .map(|record| (record.guid, record.path.clone()))
            .collect();
        for (guid, path) in gltfs {
            let bytes = std::fs::read(content.join(&path))?;
            let doc = gltf::parse_document(&bytes).with_context(|| format!("glTF {path}"))?;
            let mut dependencies = Vec::new();
            let mut missing = Vec::new();
            for reference in gltf::external_refs(&doc) {
                let target = gltf::resolve_uri(&path, reference.uri());
                match self.by_path.get(&target) {
                    Some(dep) if !dependencies.contains(dep) => dependencies.push(*dep),
                    Some(_) => {}
                    None => missing.push(target),
                }
            }
            let record = self.assets.get_mut(&guid).unwrap();
            record.dependencies = dependencies;
            record.missing = missing;
            record.animations = gltf::animations(&doc);
            record.joints = gltf::joint_count(&doc);
        }
        // State machines depend on the glTFs they name (model and clips);
        // terrains, levels, actors, materials, effects and UI documents on the assets
        // they name: the package carries them along.
        let graphs: Vec<_> = self
            .assets
            .values()
            .filter(|record| {
                matches!(
                    record.kind,
                    AssetKind::AnimGraph
                        | AssetKind::Terrain
                        | AssetKind::Scene
                        | AssetKind::Actor
                        | AssetKind::Material
                        | AssetKind::MaterialInstance
                        | AssetKind::MaterialFunction
                        | AssetKind::Effect
                        | AssetKind::Ui
                        | AssetKind::UiTheme
                )
            })
            .map(|record| (record.guid, record.path.clone(), record.kind))
            .collect();
        for (guid, path, kind) in graphs {
            let text = std::fs::read_to_string(content.join(&path)).unwrap_or_default();
            let mut dependencies = Vec::new();
            let mut missing = Vec::new();
            let mut targets = match kind {
                AssetKind::AnimGraph => anim_graph_dependencies(&text),
                _ => named_assets(&text),
            };
            // What stands in the tiles of a large world is of the level too.
            if kind == AssetKind::Scene {
                let mut known: HashSet<String> = targets.iter().cloned().collect();
                for tile in crate::companion_files(content, &path) {
                    let text = std::fs::read_to_string(content.join(&tile)).unwrap_or_default();
                    targets.extend(named_assets(&text).into_iter().filter(|name| known.insert(name.clone())));
                }
            }
            for target in targets {
                match self.by_path.get(&target) {
                    Some(dep) if *dep != guid && !dependencies.contains(dep) => dependencies.push(*dep),
                    Some(_) => {}
                    // A text that looks like a file but is not (a name, a
                    // key): only the formats with certain references report it.
                    None if matches!(kind, AssetKind::Terrain | AssetKind::Scene | AssetKind::Actor) => missing.push(target),
                    None => {}
                }
            }
            let record = self.assets.get_mut(&guid).unwrap();
            record.dependencies = dependencies;
            record.missing = missing;
        }
        Ok(())
    }
}


/// Opens (and creates, or rebuilds when its layout is old) the index.
fn open_index(path: &Path) -> anyhow::Result<Connection> {
    let connection = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    connection.busy_timeout(std::time::Duration::from_secs(5))?;
    let version: i32 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version != INDEX_SCHEMA {
        connection.execute_batch(
            "DROP TABLE IF EXISTS assets;
             DROP TABLE IF EXISTS dependencies;
             DROP TABLE IF EXISTS search;
             DROP TABLE IF EXISTS search_state;",
        )?;
        connection.execute_batch(&format!(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE assets (guid TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE, kind TEXT NOT NULL, hash TEXT NOT NULL, record TEXT NOT NULL);
             CREATE TABLE dependencies (asset TEXT NOT NULL, target TEXT NOT NULL, PRIMARY KEY (asset, target)) WITHOUT ROWID;
             CREATE INDEX dependencies_target ON dependencies (target);
             CREATE TABLE search_state (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, hash TEXT NOT NULL);
             CREATE VIRTUAL TABLE search USING fts5 (name, path, kind UNINDEXED, body, tokenize = 'unicode61 remove_diacritics 2');
             PRAGMA user_version = {INDEX_SCHEMA};"
        ))?;
    }
    Ok(connection)
}

/// The searchable text of an asset: the whole text of the engine's formats,
/// the clip names of a glTF, nothing for binary files.
fn search_body(content: &Path, record: &AssetRecord) -> String {
    if record.kind.is_text() && record.size <= MAX_INDEXED_TEXT {
        return std::fs::read_to_string(content.join(&record.path)).unwrap_or_default();
    }
    record.animations.iter().map(|clip| clip.name.clone()).collect::<Vec<_>>().join(" ")
}

/// The FTS5 expression for what the user typed: every word, as a prefix,
/// all required. Words are quoted, so no character of the query is syntax.
fn fts_query(query: &str) -> Option<String> {
    let words: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| format!("\"{}\"*", word.replace('"', "")))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// The glTFs named by an `.oxanim`: the quoted strings that end in
/// `.glb`/`.gltf` (before a `#`). Same rule as
/// `oxide_protocol::animation::scan_dependencies`, without depending on that crate.
pub fn anim_graph_dependencies(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (index, part) in text.split('"').enumerate() {
        if index % 2 == 0 {
            continue;
        }
        let file = part.split('#').next().unwrap_or(part);
        let lower = file.to_ascii_lowercase();
        if (lower.ends_with(".glb") || lower.ends_with(".gltf")) && !out.iter().any(|f| f == file) {
            out.push(file.to_owned());
        }
    }
    out
}

/// The assets named in a text (terrains, levels, materials, UI): the quoted
/// strings with an asset's extension (before a `#`).
pub fn named_assets(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split('"').skip(1).step_by(2) {
        let file = part.split('#').next().unwrap_or(part);
        if AssetKind::from_path(file).is_some() && !out.iter().any(|f| f == file) {
            out.push(file.to_owned());
        }
    }
    out
}

fn walk(root: &Path, prefix: &str, sources: &mut Vec<(ContentPath, AssetKind)>) -> anyhow::Result<()> {
    let dir = if prefix.is_empty() { root.to_owned() } else { root.join(prefix) };
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || crate::kind::is_data_folder(&name) {
            continue;
        }
        let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        if entry.file_type()?.is_dir() {
            walk(root, &path, sources)?;
        } else if let Some(kind) = AssetKind::from_path(&name) {
            sources.push((path, kind));
        }
    }
    Ok(())
}

pub fn hash_file(path: &Path) -> anyhow::Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_mmap_rayon(path).with_context(|| format!("hashing {}", path.display()))?;
    Ok(hasher.finalize().to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_project(name: &str) -> Project {
        let dir = std::env::temp_dir().join(format!("oxide_db_{name}_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Project::create(&dir, name).unwrap()
    }

    const GLTF: &str = r#"{
      "asset": {"version": "2.0"},
      "buffers": [{"uri": "scene.bin", "byteLength": 4}],
      "images": [{"uri": "tex/color.png"}, {"uri": "tex/missing.png"}],
      "textures": [{"source": 0}],
      "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}]
    }"#;

    fn populate(project: &Project) {
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("tex")).unwrap();
        std::fs::write(content.join("scene.gltf"), GLTF).unwrap();
        std::fs::write(content.join("scene.bin"), [0u8; 4]).unwrap();
        std::fs::write(content.join("tex/color.png"), b"fake png").unwrap();
        std::fs::write(content.join("readme.txt"), b"ignored").unwrap();
    }

    #[test]
    fn scan_guids_and_dependencies() {
        let project = temp_project("deps");
        populate(&project);
        let (db, report) = AssetDatabase::scan(&project).unwrap();
        assert_eq!(report.added.len(), 3);
        let scene = db.by_path("scene.gltf").unwrap();
        let color = db.by_path("tex/color.png").unwrap().guid;
        let bin = db.by_path("scene.bin").unwrap().guid;
        assert_eq!(scene.dependencies, vec![bin, color]);
        assert_eq!(scene.missing, vec!["tex/missing.png".to_string()]);
        assert_eq!(db.dependents(color), vec![scene.guid]);
        assert_eq!(db.closure([scene.guid]).len(), 3);
        let registry = AssetRegistry::load(&project.content_dir()).unwrap();
        assert_eq!(registry.get("tex/color.png").unwrap().guid, color);
        assert_eq!(registry.assets.len(), 3);

        // Second scan: nothing to redo, same GUIDs.
        db.save(&project).unwrap();
        let (again, report) = AssetDatabase::scan(&project).unwrap();
        assert_eq!(report.unchanged, 3);
        assert_eq!(report.hashed_bytes, 0);
        assert_eq!(again.by_path("tex/color.png").unwrap().guid, color);
    }

    /// A level names an actor, and the actor what it is made of.
    #[test]
    fn an_actor_carries_what_it_uses() {
        let project = temp_project("actor");
        populate(&project);
        let content = project.content_dir();
        std::fs::write(content.join("lamp.oxactor"), r#"(entities: { 1: (components: { "AssetInstance": (path: "scene.gltf"), "Sound": "gone.wav" }) })"#).unwrap();
        std::fs::write(content.join("main.scn.ron"), r#"(entities: { 1: (components: { "Actor": (actor: "lamp.oxactor") }) })"#).unwrap();
        let (db, _) = AssetDatabase::scan(&project).unwrap();
        let guid = |path: &str| db.by_path(path).unwrap().guid;
        assert_eq!(db.by_path("lamp.oxactor").unwrap().dependencies, [guid("scene.gltf")]);
        assert_eq!(db.by_path("lamp.oxactor").unwrap().missing, ["gone.wav"]);
        let carried = db.closure([guid("main.scn.ron")]);
        assert!(["lamp.oxactor", "scene.gltf", "scene.bin", "tex/color.png"].iter().all(|path| carried.contains(&guid(path))));
    }

    #[test]
    fn a_level_carries_what_it_uses() {
        let project = temp_project("level");
        populate(&project);
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("levels")).unwrap();
        std::fs::write(
            content.join("levels/main.scn.ron"),
            r#"(entities: { 1: (components: { "Name": "scene.gltf view", "AssetInstance": (path: "scene.gltf"), "Sound": "tex/gone.wav" }) })"#,
        )
        .unwrap();
        let (db, _) = AssetDatabase::scan(&project).unwrap();
        let level = db.by_path("levels/main.scn.ron").unwrap();
        let scene = db.by_path("scene.gltf").unwrap().guid;
        assert_eq!(level.dependencies, vec![scene]);
        assert_eq!(level.missing, vec!["tex/gone.wav".to_string()]);
        // The package with only the level as its root also has the glTF, buffer and texture.
        assert_eq!(db.closure([level.guid]).len(), 4);
    }

    #[test]
    fn a_level_in_tiles_carries_what_stands_in_them() {
        let project = temp_project("tiles");
        populate(&project);
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("levels/main.tiles")).unwrap();
        std::fs::write(content.join("levels/main.scn.ron"), "(entities: {})").unwrap();
        std::fs::write(content.join("levels/main.tiles/x0_y0.oxtile"), r#"(entities: { 1: (components: { "AssetInstance": (path: "scene.gltf") }) })"#).unwrap();
        std::fs::write(content.join("levels/main.tiles/x0_y0.new"), "half").unwrap();
        let (db, _) = AssetDatabase::scan(&project).unwrap();
        let level = db.by_path("levels/main.scn.ron").unwrap();
        assert_eq!(level.dependencies, vec![db.by_path("scene.gltf").unwrap().guid]);
        assert_eq!(crate::companion_files(&content, "levels/main.scn.ron"), ["levels/main.tiles/x0_y0.oxtile"]);
        assert!(db.by_path("levels/main.tiles/x0_y0.oxtile").is_none(), "a tile is a piece of its level, not an asset");
    }

    #[test]
    fn a_file_moved_outside_the_editor_keeps_its_guid() {
        let project = temp_project("move");
        populate(&project);
        let (db, _) = AssetDatabase::scan(&project).unwrap();
        db.save(&project).unwrap();
        let color = db.by_path("tex/color.png").unwrap().guid;

        // Moved in Explorer: the registry still has the old path.
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("other")).unwrap();
        std::fs::rename(content.join("tex/color.png"), content.join("other/color.png")).unwrap();

        let (db, report) = AssetDatabase::scan(&project).unwrap();
        assert_eq!(report.moved, vec![("tex/color.png".into(), "other/color.png".into())]);
        assert_eq!(db.by_path("other/color.png").unwrap().guid, color);
        let registry = AssetRegistry::load(&content).unwrap();
        assert!(registry.get("tex/color.png").is_none());
        assert_eq!(registry.get("other/color.png").unwrap().guid, color);
        // The glTF still points to the old path: it is a reference of the source format.
        assert_eq!(db.by_path("scene.gltf").unwrap().missing.len(), 2);
    }

    #[test]
    fn a_deleted_file_leaves_the_registry() {
        let project = temp_project("delete");
        populate(&project);
        AssetDatabase::scan(&project).unwrap().0.save(&project).unwrap();
        std::fs::remove_file(project.content_dir().join("scene.bin")).unwrap();
        let (_, report) = AssetDatabase::scan(&project).unwrap();
        assert_eq!(report.removed, vec!["scene.bin".to_string()]);
        assert!(AssetRegistry::load(&project.content_dir()).unwrap().get("scene.bin").is_none());
    }

    #[test]
    fn search_finds_names_paths_and_text() {
        let project = temp_project("search");
        populate(&project);
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("levels")).unwrap();
        std::fs::write(content.join("levels/club.scn.ron"), r#"(entities: { 1: (components: { "Name": "DiscoBallRig" }) })"#).unwrap();
        std::fs::write(content.join("club.ox"), "patch Club {\n  signal kick = audio.bus(\"Music\").low\n}\n").unwrap();
        let (db, _) = AssetDatabase::scan(&project).unwrap();
        db.save(&project).unwrap();

        let paths = |query: &str, kinds: &[AssetKind]| -> Vec<String> {
            AssetDatabase::search(&project, query, kinds, 20).unwrap().into_iter().map(|hit| hit.path).collect()
        };
        // Names first: both club files, the level and the script.
        let club = paths("club", &[]);
        assert_eq!(club.len(), 2, "{club:?}");
        assert_eq!(paths("club", &[AssetKind::Scene]), ["levels/club.scn.ron"]);
        // Content, by word prefix.
        assert_eq!(paths("discoball", &[]), ["levels/club.scn.ron"]);
        assert_eq!(paths("kick music", &[]), ["club.ox"]);
        let hit = &AssetDatabase::search(&project, "kick", &[], 5).unwrap()[0];
        assert!(hit.marked("[", "]").contains("[kick]"), "{}", hit.snippet);
        // Brackets in the text are text, never highlights.
        let (text, highlights) = parse_snippet("x: [\"a\"] \u{2}kick\u{3}  [b]");
        assert_eq!(text, "x: [\"a\"] kick [b]");
        assert_eq!(highlights, [9..13]);
        // Folders are words of the path.
        assert_eq!(paths("tex color", &[]), ["tex/color.png"]);
        // Query syntax is never syntax.
        assert!(paths("\"(*NEAR", &[]).is_empty());
        assert!(paths("", &[]).is_empty());

        // A changed file is indexed again, a deleted one leaves the index.
        std::fs::write(content.join("club.ox"), "patch Club {\n  signal snare = 1.0\n}\n").unwrap();
        std::fs::remove_file(content.join("levels/club.scn.ron")).unwrap();
        let (db, _) = AssetDatabase::scan(&project).unwrap();
        db.save(&project).unwrap();
        assert!(paths("kick", &[]).is_empty());
        assert_eq!(paths("snare", &[]), ["club.ox"]);
        assert!(paths("discoball", &[]).is_empty());
        // The index is a cache: without it the database is empty, and a scan rebuilds it.
        std::fs::remove_file(project.database_path()).ok();
        assert!(AssetDatabase::load(&project).assets.is_empty());
    }
}
