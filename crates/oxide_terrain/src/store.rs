//! I terreni caricati.
//!
//! I dati stanno in una risorsa, per percorso dell'asset, e non sulle entità:
//! due entità con lo stesso `.oxterrain` mostrano lo stesso terreno e lo
//! modificano insieme. L'`AssetServer` serve solo a leggere i file (anche dal
//! `.oxpak`): appena arrivati passano qui.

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

/// Un terreno nella scena. I dati (altezze, layer, vegetazione) sono nel file
/// `.oxterrain` indicato; due entità possono condividerlo.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[type_path = "oxide_terrain"]
#[require(Transform, Visibility)]
pub struct Terrain {
    /// File `.oxterrain` del Content.
    pub asset: String,
    /// Collider (e quindi navmesh) del terreno.
    pub collision: bool,
    pub cast_shadows: bool,
    /// Errore ammesso, in pixel, quando il terreno lontano si semplifica.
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

/// Il percorso come lo usa l'`AssetServer`.
pub fn normalize(path: &str) -> String {
    path.trim().replace('\\', "/").trim_start_matches('/').to_owned()
}

/// Un `.oxterrain` appena letto, con i suoi dati.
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
        // Senza dati (file scritto a mano) il terreno è piatto.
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

/// I file di un terreno, pronti da scrivere.
pub struct TerrainFiles {
    pub path: String,
    pub definition: String,
    pub data: Vec<u8>,
}

/// Un terreno caricato.
pub struct TerrainState {
    pub path: String,
    content: Content,
    scale: Scale,
    infos: Arc<Vec<ChunkInfo>>,
    journal: Journal,
    /// Cambiato rispetto al file.
    unsaved: bool,
    /// Ciò che è cambiato da quando i sistemi l'hanno guardato l'ultima volta.
    pending: Dirty,
    /// Ciò che i sistemi di questo frame devono aggiornare.
    pub(crate) current: Dirty,
    /// Cresce quando cambia la griglia: si rifanno texture e chunk.
    pub(crate) generation: u64,
    /// File scritti da noi: quando il reimport li ricarica non c'è niente di nuovo.
    own_saves: HashSet<u64>,
    /// Cambiato dall'ultima copia di recupero.
    uncopied: bool,
}

/// Un terreno com'era a un certo momento, da rimettere con [`TerrainState::restore`].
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

    /// La vita di questi dati: una modifica di prima di una ricarica non si
    /// può più annullare.
    pub fn epoch(&self) -> u64 {
        self.generation >> 32
    }

    /// `true` se è cambiato dall'ultima volta che lo si è chiesto.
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

    /// Rimette il terreno com'era, qualunque cosa sia successa nel frattempo.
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

    /// Modifica i dati dal vivo (una pennellata in corso). La modifica entra
    /// nell'annulla solo quando si chiude con [`Self::commit`].
    pub fn edit(&mut self, edit: impl FnOnce(&mut TerrainData, &Scale) -> Dirty) {
        let dirty = edit(Arc::make_mut(&mut self.content.data), &self.scale);
        self.touch(dirty);
    }

    /// Registra una modifica già applicata. Torna la posizione nel registro.
    pub fn commit(&mut self, edit: Edit) -> Option<usize> {
        if edit.is_empty() {
            return None;
        }
        self.unsaved = true;
        Some(self.journal.push(edit))
    }

    /// Cambia definizione (e dati) in un colpo solo, con annulla.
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

    /// Posizione nel registro delle modifiche.
    pub fn position(&self) -> usize {
        self.journal.position()
    }

    /// Annulla o ripete fino a quella posizione.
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

    /// Quota in un punto locale, se sta sul terreno.
    pub fn height_at(&self, local: Vec2) -> Option<f32> {
        self.content.data.height_at(&self.scale, self.scale.to_grid(local))
    }

    pub fn normal_at(&self, local: Vec2) -> Option<Vec3> {
        self.content.data.normal_at(&self.scale, self.scale.to_grid(local))
    }

    /// Distanza (in multipli di `direction`) del primo punto colpito da un
    /// raggio nello spazio del terreno.
    pub fn raycast(&self, origin: Vec3, direction: Vec3, max: f32) -> Option<f32> {
        raycast::raycast(&self.content.data, &self.scale, origin, direction, max)
    }

    /// Ciò che va scritto su disco. Costa una compressione: si può fare in un
    /// altro thread con [`encode`].
    pub fn snapshot(&self) -> (String, Content) {
        (self.path.clone(), self.content.clone())
    }

    /// I file `files` sono stati scritti: il terreno è salvato.
    pub fn saved(&mut self, files: &TerrainFiles) {
        self.own_saves.insert(content_hash(&files.definition, &files.data));
        self.unsaved = false;
    }
}

pub fn encode((path, content): (String, Content)) -> TerrainFiles {
    TerrainFiles { path, definition: content.def.to_ron(), data: content.data.encode() }
}

/// Tutti i terreni caricati, per percorso.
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

    /// Dimentica tutto: i terreni della scena si rileggono dai file.
    pub fn clear(&mut self) {
        self.loaded.clear();
        self.handles.clear();
        self.failed.clear();
    }

    /// La prima cambia a ogni avvio: le modifiche di un gioco già chiuso non si
    /// scambiano per quelle di adesso.
    fn next_generation(&mut self) -> u64 {
        if self.generation == 0 {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |t| t.as_secs());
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

    /// Il terreno non si è potuto caricare.
    pub fn failed(&self, path: &str) -> bool {
        self.failed.contains(&normalize(path))
    }

    /// Aggiunge un terreno fatto dal codice o dall'editor, ancora da salvare.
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

/// Carica i file dei terreni in scena e passa i dati arrivati a [`Terrains`].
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

/// Prima dei sistemi che aggiornano GPU, collider e vegetazione: da qui in poi
/// il frame vede le modifiche fatte finora.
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
