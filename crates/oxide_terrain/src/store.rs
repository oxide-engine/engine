//! The loaded terrains.
//!
//! The data lives in a resource, by asset path, and not on the entities:
//! two entities with the same `.oxterrain` show the same terrain and
//! edit it together. The `AssetServer` is only used to read the files (also from the
//! `.oxpak`): as soon as they arrive they pass here.

use crate::core::data::Scale;
use crate::core::journal::{Content, Dirty, Edit, Journal};
use crate::core::lod::{ChunkInfo, chunk_info};
use crate::core::{Rect, TerrainData, raycast};
use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext, LoadState};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use oxide_protocol::terrain::{self as format, TerrainDef};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// A terrain in the scene. The data (heights, layers, vegetation) is in the given
/// `.oxterrain` file; two entities can share it.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[type_path = "oxide_terrain"]
#[require(Transform, Visibility)]
pub struct Terrain {
    /// `.oxterrain` file of the Content.
    pub asset: String,
    /// Collider (and so navmesh) of the terrain.
    pub collision: bool,
    pub cast_shadows: bool,
    /// Allowed error, in pixels, when the distant terrain is simplified.
    pub lod_error: f32,
}

impl Default for Terrain {
    fn default() -> Self {
        Self { asset: String::new(), collision: true, cast_shadows: true, lod_error: 1.0 }
    }
}

impl Terrain {
    pub fn new(asset: impl Into<String>) -> Self {
        Self { asset: asset.into(), ..default() }
    }
}

/// The path as the `AssetServer` uses it.
pub fn normalize(path: &str) -> String {
    path.trim().replace('\\', "/").trim_start_matches('/').to_owned()
}

/// A freshly read `.oxterrain`, with its data.
#[derive(Asset, TypePath, Clone)]
pub struct TerrainAsset {
    content: Content,
    infos: Arc<Vec<ChunkInfo>>,
    hash: u64,
}

#[derive(Default, TypePath)]
pub struct TerrainLoader;

impl AssetLoader for TerrainLoader {
    type Asset = TerrainAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), context: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = String::from_utf8(bytes).map_err(std::io::Error::other)?;
        let def = TerrainDef::from_ron(&text).map_err(std::io::Error::other)?;
        let path = format::data_path(&context.path().path().to_string_lossy().replace('\\', "/"));
        // Without data (hand-written file) the terrain is flat.
        let (data, hash) = match context.read_asset_bytes(path.clone()).await {
            Ok(bytes) => {
                let data = TerrainData::decode(&bytes).map_err(|e| std::io::Error::other(format!("{path}: {e}")))?;
                (if data.size == UVec2::from(def.size()) { data } else { data.resized(&def) }, content_hash(&text, &bytes))
            }
            Err(_) => (TerrainData::flat(&def), content_hash(&text, &[])),
        };
        let infos = Arc::new(all_infos(&data, &Scale::new(&def)));
        Ok(TerrainAsset { content: Content { def, data: Arc::new(data) }, infos, hash })
    }

    fn extensions(&self) -> &[&str] {
        &[format::EXTENSION]
    }
}

fn content_hash(text: &str, data: &[u8]) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    text.hash(&mut hasher);
    data.hash(&mut hasher);
    hasher.finish()
}

fn all_infos(data: &TerrainData, scale: &Scale) -> Vec<ChunkInfo> {
    let chunks = data.chunks();
    (0..chunks.x * chunks.y).map(|i| chunk_info(data, scale, UVec2::new(i % chunks.x, i / chunks.x))).collect()
}

/// The files of a terrain, ready to write.
pub struct TerrainFiles {
    pub path: String,
    pub definition: String,
    pub data: Vec<u8>,
}

/// A loaded terrain.
pub struct TerrainState {
    pub path: String,
    content: Content,
    scale: Scale,
    infos: Arc<Vec<ChunkInfo>>,
    journal: Journal,
    /// Changed compared to the file.
    unsaved: bool,
    /// What changed since the systems last looked at it.
    pending: Dirty,
    /// What this frame's systems must update.
    pub(crate) current: Dirty,
    /// Grows when the grid changes: textures and chunks are redone.
    pub(crate) generation: u64,
    /// Files written by us: when the reimport reloads them there is nothing new.
    own_saves: HashSet<u64>,
    /// Changed since the last recovery copy.
    uncopied: bool,
    /// How many times it was changed.
    edits: u64,
}

/// A terrain as it was at a given moment, to put back with [`TerrainState::restore`].
pub struct Saved {
    path: String,
    epoch: u64,
    content: Content,
    position: usize,
    unsaved: bool,
}

impl Saved {
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl TerrainState {
    fn new(path: String, asset: TerrainAsset, generation: u64) -> Self {
        Self {
            path,
            scale: Scale::new(&asset.content.def),
            pending: Dirty::all(asset.content.data.size),
            content: asset.content,
            infos: asset.infos,
            journal: Journal::default(),
            unsaved: false,
            current: Dirty::default(),
            generation,
            own_saves: HashSet::default(),
            uncopied: true,
            edits: 0,
        }
    }

    pub fn def(&self) -> &TerrainDef {
        &self.content.def
    }

    pub fn data(&self) -> &Arc<TerrainData> {
        &self.content.data
    }

    pub fn scale(&self) -> &Scale {
        &self.scale
    }

    pub fn infos(&self) -> &[ChunkInfo] {
        &self.infos
    }

    pub fn unsaved(&self) -> bool {
        self.unsaved
    }

    /// The life of this data: an edit from before a reload can no
    /// longer be undone.
    pub fn epoch(&self) -> u64 {
        self.generation >> 32
    }

    /// Another pair of numbers when something of it changed: its life and the edits of it.
    pub fn version(&self) -> (u64, u64) {
        (self.epoch(), self.edits)
    }

    /// `true` if it changed since the last time it was asked.
    pub fn take_changed_since_copy(&mut self) -> bool {
        std::mem::take(&mut self.uncopied)
    }

    pub fn remember(&self) -> Saved {
        Saved {
            path: self.path.clone(),
            epoch: self.epoch(),
            content: self.content.clone(),
            position: self.journal.position(),
            unsaved: self.unsaved,
        }
    }

    /// Puts the terrain back as it was, whatever happened in the meantime.
    pub fn restore(&mut self, saved: Saved) {
        if saved.epoch != self.epoch() {
            return;
        }
        self.seek(saved.position);
        self.unsaved = saved.unsaved;
        if Arc::ptr_eq(&self.content.data, &saved.content.data) && self.content.def == saved.content.def {
            return;
        }
        let (def, size) = (self.content.def.clone(), self.content.data.size);
        self.content = saved.content;
        self.after_change(&def, size, Dirty::all(size));
    }

    /// Edits the data live (a stroke in progress). The edit enters
    /// the undo only when it is closed with [`Self::commit`].
    pub fn edit(&mut self, edit: impl FnOnce(&mut TerrainData, &Scale) -> Dirty) {
        let dirty = edit(Arc::make_mut(&mut self.content.data), &self.scale);
        self.touch(dirty);
    }

    /// Records an edit already applied. Returns the position in the log.
    pub fn commit(&mut self, edit: Edit) -> Option<usize> {
        if edit.is_empty() {
            return None;
        }
        self.unsaved = true;
        Some(self.journal.push(edit))
    }

    /// Changes definition (and data) in one go, with undo.
    pub fn replace(&mut self, mut def: TerrainDef, data: Option<TerrainData>) -> Option<usize> {
        def.sanitize();
        let data = match data {
            Some(data) => Some(Arc::new(data)),
            None if UVec2::from(def.size()) != self.content.data.size => Some(Arc::new(self.content.data.resized(&def))),
            None => None,
        };
        let edit = Edit {
            def: (def != self.content.def).then(|| Box::new((self.content.def.clone(), def))),
            replaced: data.map(|data| (self.content.data.clone(), data)),
            ..default()
        };
        if edit.is_empty() {
            return None;
        }
        let (old, size) = (self.content.def.clone(), self.content.data.size);
        let dirty = edit.redo(&mut self.content);
        self.after_change(&old, size, dirty);
        self.commit(edit)
    }

    /// Position in the edit log.
    pub fn position(&self) -> usize {
        self.journal.position()
    }

    /// Undoes or redoes up to that position.
    pub fn seek(&mut self, position: usize) {
        if position == self.journal.position() {
            return;
        }
        let (def, size) = (self.content.def.clone(), self.content.data.size);
        let dirty = self.journal.seek(&mut self.content, position);
        self.after_change(&def, size, dirty);
        self.unsaved = true;
    }

    fn after_change(&mut self, old_def: &TerrainDef, old_size: UVec2, mut dirty: Dirty) {
        let scale = Scale::new(&self.content.def);
        if self.content.data.size != old_size {
            self.generation += 1;
            self.infos = Arc::new(Vec::new());
            dirty = Dirty::all(self.content.data.size);
        } else if scale != self.scale {
            dirty.merge(Dirty { heights: Some(Rect::full(old_size)), ..default() });
        } else if dirty.def && old_def.foliage != self.content.def.foliage {
            dirty.plants = true;
        }
        self.scale = scale;
        self.touch(dirty);
    }

    fn touch(&mut self, dirty: Dirty) {
        if dirty.is_empty() {
            return;
        }
        self.uncopied = true;
        self.edits += 1;
        self.pending.merge(dirty);
        let Some(rect) = dirty.heights else { return };
        let (data, scale, chunks) = (&*self.content.data, &self.scale, self.content.data.chunks());
        let infos = Arc::make_mut(&mut self.infos);
        infos.resize((chunks.x * chunks.y) as usize, ChunkInfo::default());
        let dirty: Vec<UVec2> = rect.chunks(chunks).collect();
        let pool = ComputeTaskPool::get_or_init(Default::default);
        let per_task = dirty.len().div_ceil(pool.thread_num().max(1)).max(8);
        let results = pool.scope(|scope| {
            for part in dirty.chunks(per_task) {
                scope.spawn(async move { part.iter().map(|&c| (c, chunk_info(data, scale, c))).collect::<Vec<_>>() });
            }
        });
        for (chunk, info) in results.into_iter().flatten() {
            infos[(chunk.y * chunks.x + chunk.x) as usize] = info;
        }
    }

    /// Height at a local point, if it lies on the terrain.
    pub fn height_at(&self, local: Vec2) -> Option<f32> {
        self.content.data.height_at(&self.scale, self.scale.to_grid(local))
    }

    pub fn normal_at(&self, local: Vec2) -> Option<Vec3> {
        self.content.data.normal_at(&self.scale, self.scale.to_grid(local))
    }

    /// Distance (in multiples of `direction`) of the first point hit by a
    /// ray in terrain space.
    pub fn raycast(&self, origin: Vec3, direction: Vec3, max: f32) -> Option<f32> {
        raycast::raycast(&self.content.data, &self.scale, origin, direction, max)
    }

    /// What must be written to disk. It costs a compression: it can be done in
    /// another thread with [`encode`].
    pub fn snapshot(&self) -> (String, Content) {
        (self.path.clone(), self.content.clone())
    }

    /// The files `files` have been written: the terrain is saved.
    pub fn saved(&mut self, files: &TerrainFiles) {
        self.own_saves.insert(content_hash(&files.definition, &files.data));
        self.unsaved = false;
    }
}

pub fn encode((path, content): (String, Content)) -> TerrainFiles {
    TerrainFiles { path, definition: content.def.to_ron(), data: content.data.encode() }
}

/// All the loaded terrains, by path.
#[derive(Resource, Default)]
pub struct Terrains {
    loaded: HashMap<String, TerrainState>,
    handles: HashMap<String, Handle<TerrainAsset>>,
    failed: HashSet<String>,
    generation: u64,
}

impl Terrains {
    pub fn get(&self, path: &str) -> Option<&TerrainState> {
        self.loaded.get(&normalize(path))
    }

    pub fn get_mut(&mut self, path: &str) -> Option<&mut TerrainState> {
        self.loaded.get_mut(&normalize(path))
    }

    /// Forgets everything: the terrains of the scene are re-read from the files.
    pub fn clear(&mut self) {
        self.loaded.clear();
        self.handles.clear();
        self.failed.clear();
    }

    /// The first changes at every start: the edits of a game already closed are not
    /// mistaken for the current ones.
    fn next_generation(&mut self) -> u64 {
        if self.generation == 0 {
            let now = oxide_platform::time::SystemTime::now().duration_since(oxide_platform::time::UNIX_EPOCH).map_or(1, |t| t.as_secs());
            self.generation = (now & 0xf_ffff) << 32;
        }
        self.generation += 1 << 32;
        self.generation
    }

    pub fn iter(&self) -> impl Iterator<Item = &TerrainState> {
        self.loaded.values()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut TerrainState> {
        self.loaded.values_mut()
    }

    /// The terrain could not be loaded.
    pub fn failed(&self, path: &str) -> bool {
        self.failed.contains(&normalize(path))
    }

    /// Adds a terrain made by code or by the editor, still to be saved.
    pub fn insert(&mut self, path: &str, mut def: TerrainDef, data: Option<TerrainData>) -> &mut TerrainState {
        def.sanitize();
        let path = normalize(path);
        let data = data.filter(|d| d.size == UVec2::from(def.size())).unwrap_or_else(|| TerrainData::flat(&def));
        let infos = Arc::new(all_infos(&data, &Scale::new(&def)));
        let generation = self.next_generation();
        let mut state = TerrainState::new(path.clone(), TerrainAsset { content: Content { def, data: Arc::new(data) }, infos, hash: 0 }, generation);
        state.unsaved = true;
        self.failed.remove(&path);
        self.loaded.insert(path.clone(), state);
        self.loaded.get_mut(&path).unwrap()
    }

    fn receive(&mut self, path: &str, asset: &TerrainAsset) {
        if let Some(state) = self.loaded.get_mut(path)
            && (state.own_saves.remove(&asset.hash) || state.content == asset.content)
        {
            return;
        }
        if self.loaded.get(path).is_some_and(|state| state.unsaved) {
            warn!("terrain: {path} changed on disk, unsaved changes in the editor are kept");
            return;
        }
        let generation = self.next_generation();
        self.failed.remove(path);
        self.loaded.insert(path.to_owned(), TerrainState::new(path.to_owned(), asset.clone(), generation));
    }
}

/// Loads the files of the terrains in the scene and passes the data that arrived to [`Terrains`].
pub(crate) fn load_terrains(
    mut terrains: ResMut<Terrains>,
    scene: Query<&Terrain>,
    server: Res<AssetServer>,
    assets: Res<Assets<TerrainAsset>>,
    mut events: MessageReader<AssetEvent<TerrainAsset>>,
) {
    for terrain in &scene {
        let path = normalize(&terrain.asset);
        if !path.is_empty() && !terrains.loaded.contains_key(&path) && !terrains.handles.contains_key(&path) {
            let handle = server.load(path.clone());
            terrains.handles.insert(path, handle);
        }
    }
    let arrived: HashSet<AssetId<TerrainAsset>> = events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => Some(*id),
            _ => None,
        })
        .collect();
    let paths: Vec<(String, AssetId<TerrainAsset>)> = terrains.handles.iter().map(|(p, h)| (p.clone(), h.id())).collect();
    for (path, id) in paths {
        if (arrived.contains(&id) || !terrains.loaded.contains_key(&path))
            && let Some(asset) = assets.get(id)
        {
            terrains.receive(&path, asset);
        } else if !terrains.loaded.contains_key(&path)
            && !terrains.failed.contains(&path)
            && matches!(server.load_state(id), LoadState::Failed(_))
        {
            error!("terrain: cannot load {path}");
            terrains.failed.insert(path);
        }
    }
}

/// Before the systems that update GPU, collider and vegetation: from here on
/// the frame sees the edits made so far.
pub(crate) fn begin_frame(mut terrains: ResMut<Terrains>) {
    for state in terrains.bypass_change_detection().loaded.values_mut() {
        state.current = std::mem::take(&mut state.pending);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::brush::{Brush, Dab, Stroke};

    #[test]
    fn definition_changes_are_undoable() {
        let mut terrains = Terrains::default();
        let state = terrains.insert("\\a/b.oxterrain", TerrainDef { chunks: [2, 2], ..default() }, None);
        state.seek(0);
        let generation = state.generation;
        let mut def = state.def().clone();
        def.chunks = [3, 1];
        assert_eq!(state.replace(def.clone(), None), Some(1));
        assert_eq!(state.replace(def, None), None);
        assert_eq!(state.infos().len(), 3);
        assert!(state.generation > generation);

        let mut stroke = Stroke::default();
        let brush = Brush { radius: 5.0, strength: 1.0, falloff: 0.5 };
        state.edit(|data, scale| stroke.dab(data, scale, Vec2::ZERO, &brush, Dab::Sculpt { sign: 1.0 }, 1.0));
        let edit = stroke.finish(state.data());
        assert_eq!(state.commit(edit), Some(2));
        assert!(state.height_at(Vec2::ZERO).unwrap() > 1.0);
        assert!(state.infos()[1].max > 1.0);
        state.seek(0);
        assert_eq!((state.infos().len(), state.def().chunks), (4, [2, 2]));
        assert!(state.height_at(Vec2::ZERO).unwrap() < 0.01);
        assert!(terrains.get("a/b.oxterrain").is_some());
    }

    #[test]
    fn our_own_save_is_not_a_reload() {
        let mut terrains = Terrains::default();
        let state = terrains.insert("t.oxterrain", TerrainDef { chunks: [1, 1], ..default() }, None);
        let files = encode(state.snapshot());
        state.saved(&files);
        let mut def = state.def().clone();
        def.layers.pop();
        state.replace(def, None);
        let asset = TerrainAsset {
            content: Content { def: TerrainDef::from_ron(&files.definition).unwrap(), data: Arc::new(TerrainData::decode(&files.data).unwrap()) },
            infos: Default::default(),
            hash: content_hash(&files.definition, &files.data),
        };
        terrains.receive("t.oxterrain", &asset);
        let state = terrains.get("t.oxterrain").unwrap();
        assert_eq!(state.def().layers.len(), 3);
        assert!(state.unsaved());
    }
}
