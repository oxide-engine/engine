//! The graphs in use, compiled once and shared by entities: loads the
//! `.oxanim` and the glTFs it depends on, compiles when everything is ready and
//! recompiles when one of them changes (hot reload). Until the new version
//! is ready, or if it has errors, entities keep the previous one.

use crate::asset::AnimGraphAsset;
use crate::compile::{CompiledGraph, Sources, compile, gltf_preview_def};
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
    /// The `.oxanim`; `None` for the preview of a glTF's clips.
    pub asset: Option<Handle<AnimGraphAsset>>,
    pub gltfs: Vec<(String, Handle<Gltf>)>,
    /// Given as it is, with no file: a clip tried on a character ([`AnimGraphLibrary::give`]).
    pub given: Option<AnimGraphDef>,
    pub status: GraphStatus,
    /// The last version compiled without errors.
    pub compiled: Option<Arc<CompiledGraph>>,
    pub dirty: bool,
    /// Last request (frame): entries not used for a while can be removed.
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

/// Whoever uses a path asks for it here: the first time loading starts.
#[derive(Resource, Default)]
pub struct GraphRequests(pub Vec<String>);

impl AnimGraphLibrary {
    pub fn get(&self, key: &str) -> Option<&GraphEntry> {
        self.entries.get(key)
    }

    pub fn ready(&self, key: &str) -> Option<Arc<CompiledGraph>> {
        self.entries.get(key)?.compiled.clone()
    }

    /// A definition that is in no file, under a name of its own. The one of before is
    /// forgotten: only the preview uses it.
    pub fn give(&mut self, key: &str, def: AnimGraphDef) {
        self.entries.retain(|_, entry| entry.given.is_none());
        let entry = GraphEntry { asset: None, gltfs: Vec::new(), given: Some(def), status: GraphStatus::Loading, compiled: None, dirty: true, last_used: self.frame };
        self.entries.insert(key.to_owned(), entry);
    }

    /// Forces a recompilation (for example after saving from the editor).
    pub fn invalidate(&mut self, key: &str) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.dirty = true;
        }
    }
}

pub fn is_graph_path(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(&format!(".{GRAPH_EXTENSION}"))
}

/// Loads, compiles and recompiles the requested graphs.
#[allow(clippy::too_many_arguments)]
pub fn drive_library(
    mut library: ResMut<AnimGraphLibrary>,
    mut requests: ResMut<GraphRequests>,
    server: Res<AssetServer>,
    graph_assets: Res<Assets<AnimGraphAsset>>,
    gltfs: Res<Assets<Gltf>>,
    nodes: Res<Assets<GltfNode>>,
    clips: Res<Assets<AnimationClip>>,
    content: Res<crate::AnimationContent>,
    mut graph_events: MessageReader<AssetEvent<AnimGraphAsset>>,
    mut gltf_events: MessageReader<AssetEvent<Gltf>>,
) {
    library.frame += 1;
    let frame = library.frame;
    for key in requests.0.drain(..) {
        let entry = library.entries.entry(key.clone()).or_insert_with(|| {
            let asset = is_graph_path(&key).then(|| server.load::<AnimGraphAsset>(key.clone()));
            let gltfs = if asset.is_none() { vec![(key.clone(), server.load::<Gltf>(key.clone()))] } else { Vec::new() };
            GraphEntry { asset, gltfs, given: None, status: GraphStatus::Loading, compiled: None, dirty: true, last_used: frame }
        });
        entry.last_used = frame;
    }
    // Hot reload: the file or one of the glTFs changed.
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
        // 1. The definition.
        let def: AnimGraphDef = match &entry.asset {
            None if entry.given.is_some() => entry.given.clone().unwrap_or_default(),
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
        // 2. The glTFs it depends on.
        let deps = def.dependencies();
        for dep in &deps {
            if !entry.gltfs.iter().any(|(p, _)| p == dep) {
                entry.gltfs.push((dep.clone(), server.load::<Gltf>(dep.clone())));
            }
        }
        entry.gltfs.retain(|(p, _)| deps.contains(p) || (entry.asset.is_none() && entry.given.is_none()));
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
        // 3. Compilation.
        let mut def = def;
        if entry.given.is_some()
            && let Some(model) = entry.gltfs.iter().find(|(path, _)| *path == def.model).and_then(|(_, handle)| gltfs.get(handle))
            && !model.named_nodes.contains_key(def.root_bone.as_str())
        {
            // Asked for without knowing the model: it has no root bone.
            def.root_bone.clear();
        }
        let sources = Sources { gltfs: entry.gltfs.iter().filter_map(|(p, h)| Some((p.clone(), gltfs.get(h)?))).collect(), nodes: &nodes };
        generation += 1;
        match compile(key, &def, &sources, &clips, generation) {
            Ok(compiled) => {
                let kilobytes = |f: fn(&crate::compile::CompiledClip) -> usize| compiled.clips.iter().map(f).sum::<usize>() / 1024;
                info!(
                    "animation graph ready: {key} ({} clips in {} KB instead of {}, {} nodes)",
                    compiled.clips.len(),
                    kilobytes(|c| c.bytes),
                    kilobytes(|c| c.raw_bytes),
                    compiled.program.graph.nodes.len()
                );
                // Nobody will change the files of a packaged game: the clips as they
                // were in the glTF can go, unless something else uses them.
                if content.content_dir.is_none() && entry.asset.is_some() {
                    entry.gltfs.clear();
                }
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
