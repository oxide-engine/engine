//! I grafi in uso, compilati una volta e condivisi dalle entità: carica il
//! `.oxanim` e i glTF da cui dipende, compila quando tutto è pronto e
//! ricompila quando uno di loro cambia (ricarica a caldo). Finché la versione
//! nuova non è pronta, o se ha errori, le entità tengono quella di prima.

use crate::asset::AnimGraphAsset;
use crate::compile::{CompiledGraph, Sources, compile, gltf_preview_def};
use bevy::animation::graph::AnimationGraph;
use bevy::animation::AnimationClip;
use bevy::asset::{AssetEvent, LoadState};
use bevy::gltf::{Gltf, GltfNode};
use bevy::prelude::*;
use oxide_protocol::animation::{AnimGraphDef, GRAPH_EXTENSION};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug)]
pub enum GraphStatus {
    Loading,
    Ready,
    Failed(Vec<String>),
}

pub struct GraphEntry {
    /// Il `.oxanim`; `None` per l'anteprima delle clip di un glTF.
    pub asset: Option<Handle<AnimGraphAsset>>,
    pub gltfs: Vec<(String, Handle<Gltf>)>,
    pub status: GraphStatus,
    /// L'ultima versione compilata senza errori.
    pub compiled: Option<Arc<CompiledGraph>>,
    pub dirty: bool,
    /// Ultima richiesta (frame): le voci non usate da un po' si possono togliere.
    pub last_used: u64,
}

impl GraphEntry {
    pub fn errors(&self) -> Vec<String> {
        match &self.status {
            GraphStatus::Failed(errors) => errors.clone(),
            _ => Vec::new(),
        }
    }
}

#[derive(Resource, Default)]
pub struct AnimGraphLibrary {
    pub entries: HashMap<String, GraphEntry>,
    generation: u64,
    frame: u64,
}

/// Chi usa un percorso lo chiede qui: la prima volta parte il caricamento.
#[derive(Resource, Default)]
pub struct GraphRequests(pub Vec<String>);

impl AnimGraphLibrary {
    pub fn get(&self, key: &str) -> Option<&GraphEntry> {
        self.entries.get(key)
    }

    pub fn ready(&self, key: &str) -> Option<Arc<CompiledGraph>> {
        self.entries.get(key)?.compiled.clone()
    }

    /// Forza una ricompilazione (per esempio dopo il salvataggio dall'editor).
    pub fn invalidate(&mut self, key: &str) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.dirty = true;
        }
    }
}

pub fn is_graph_path(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(&format!(".{GRAPH_EXTENSION}"))
}

/// Carica, compila e ricompila i grafi richiesti.
#[allow(clippy::too_many_arguments)]
pub fn drive_library(
    mut library: ResMut<AnimGraphLibrary>,
    mut requests: ResMut<GraphRequests>,
    server: Res<AssetServer>,
    graph_assets: Res<Assets<AnimGraphAsset>>,
    gltfs: Res<Assets<Gltf>>,
    nodes: Res<Assets<GltfNode>>,
    mut clips: ResMut<Assets<AnimationClip>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    mut graph_events: MessageReader<AssetEvent<AnimGraphAsset>>,
    mut gltf_events: MessageReader<AssetEvent<Gltf>>,
) {
    library.frame += 1;
    let frame = library.frame;
    for key in requests.0.drain(..) {
        let entry = library.entries.entry(key.clone()).or_insert_with(|| {
            let asset = is_graph_path(&key).then(|| server.load::<AnimGraphAsset>(key.clone()));
            let gltfs = if asset.is_none() { vec![(key.clone(), server.load::<Gltf>(key.clone()))] } else { Vec::new() };
            GraphEntry { asset, gltfs, status: GraphStatus::Loading, compiled: None, dirty: true, last_used: frame }
        });
        entry.last_used = frame;
    }
    // Ricarica a caldo: il file o uno dei glTF è cambiato.
    for event in graph_events.read() {
        if let AssetEvent::Modified { id } | AssetEvent::LoadedWithDependencies { id } = event {
            for entry in library.entries.values_mut() {
                if entry.asset.as_ref().is_some_and(|h| h.id() == *id) {
                    entry.dirty = true;
                }
            }
        }
    }
    for event in gltf_events.read() {
        if let AssetEvent::Modified { id } | AssetEvent::LoadedWithDependencies { id } = event {
            for entry in library.entries.values_mut() {
                if entry.gltfs.iter().any(|(_, h)| h.id() == *id) {
                    entry.dirty = true;
                }
            }
        }
    }

    let mut generation = library.generation;
    for (key, entry) in library.entries.iter_mut().filter(|(_, e)| e.dirty) {
        // 1. La definizione.
        let def: AnimGraphDef = match &entry.asset {
            Some(handle) => match server.load_state(handle) {
                LoadState::Failed(err) => {
                    entry.status = GraphStatus::Failed(vec![format!("{key}: {err}")]);
                    entry.dirty = false;
                    continue;
                }
                _ => match graph_assets.get(handle) {
                    None => continue,
                    Some(asset) => match &asset.def {
                        Ok(def) => def.clone(),
                        Err(err) => {
                            entry.status = GraphStatus::Failed(vec![format!("{key}: {err}")]);
                            entry.dirty = false;
                            continue;
                        }
                    },
                },
            },
            None => {
                let handle = entry.gltfs[0].1.clone();
                if let LoadState::Failed(err) = server.load_state(&handle) {
                    entry.status = GraphStatus::Failed(vec![format!("{key}: {err}")]);
                    entry.dirty = false;
                    continue;
                }
                if !server.is_loaded_with_dependencies(&handle) {
                    continue;
                }
                match gltfs.get(&handle) {
                    Some(gltf) => gltf_preview_def(key, gltf),
                    None => continue,
                }
            }
        };
        let errors = def.validate();
        if !errors.is_empty() {
            entry.status = GraphStatus::Failed(errors);
            entry.dirty = false;
            continue;
        }
        // 2. I glTF da cui dipende.
        let deps = def.dependencies();
        for dep in &deps {
            if !entry.gltfs.iter().any(|(p, _)| p == dep) {
                entry.gltfs.push((dep.clone(), server.load::<Gltf>(dep.clone())));
            }
        }
        entry.gltfs.retain(|(p, _)| deps.contains(p) || entry.asset.is_none());
        let mut failed = Vec::new();
        let mut waiting = false;
        for (path, handle) in &entry.gltfs {
            match server.load_state(handle) {
                LoadState::Failed(err) => failed.push(format!("{path}: {err}")),
                _ if !server.is_loaded_with_dependencies(handle) => waiting = true,
                _ => {}
            }
        }
        if !failed.is_empty() {
            entry.status = GraphStatus::Failed(failed);
            entry.dirty = false;
            continue;
        }
        if waiting {
            continue;
        }
        // 3. Compilazione.
        let sources = Sources { gltfs: entry.gltfs.iter().filter_map(|(p, h)| Some((p.clone(), gltfs.get(h)?))).collect(), nodes: &nodes };
        generation += 1;
        match compile(key, &def, &sources, &mut clips, &mut graphs, generation) {
            Ok(compiled) => {
                info!("animation graph ready: {key} ({} clips, {} layers)", compiled.clips.len(), compiled.def.layers.len());
                entry.compiled = Some(Arc::new(compiled));
                entry.status = GraphStatus::Ready;
            }
            Err(errors) => {
                for e in &errors {
                    warn!("animation graph {key}: {e}");
                }
                entry.status = GraphStatus::Failed(errors);
            }
        }
        entry.dirty = false;
    }
    library.generation = generation;
}
