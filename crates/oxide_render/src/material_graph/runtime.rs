//! I materiali a grafo nel gioco.
//!
//! - [`MaterialGraphAsset`] (`.oxmat`, `.oxmatfn`) e [`MaterialInstanceAsset`]
//!   (`.oxmatinst`): i file del Content, ricaricati a caldo.
//! - [`GraphMaterial`]: il componente di dati salvato nella scena, su
//!   un'entità con `Mesh3d`. Indica un materiale o un'istanza e, se serve, i
//!   parametri cambiati per quell'entità (dal gameplay).
//! - Il materiale di Bevy è un `ExtendedMaterial<StandardMaterial,
//!   GraphShader>`: lo shader generato sostituisce quello di `StandardMaterial`
//!   in tutte le passate (forward, G-buffer deferred, prepass, ombre), quindi
//!   valgono Patina, le impostazioni di rendering e i motion vector. Blend,
//!   shading e due facce diventano i campi del materiale di base.
//!
//! Il grafo si compila qui, al caricamento (`core::compile`): chi ha lo stesso
//! WESL usa lo stesso `Shader` e quindi la stessa pipeline, e cambiare un
//! parametro riscrive solo l'uniform. Le istanze usano lo shader del genitore;
//! con uno switch statico diverso hanno una variante loro.
//!
//! **Facet**: un grafo opaco o Masked senza World Position Offset ha anche uno
//! shader per Facet (`crate::facet::graph`: raster della maschera e passata
//! dei materiali), e le sue primitive restano in Facet. Gli altri
//! (trasparenti, con lo spostamento) Facet non li disegna: una primitiva glTF con uno di questi
//! resta la mesh del glTF; se il materiale arriva dopo, la primitiva esce da
//! Facet e si disegna con la sua mesh di ripiego. Il log lo dice.
//!
//! Finché i file non sono caricati la mesh tiene il materiale che aveva. Se
//! il grafo ha errori, lo shader non compila o un file manca, la mesh prende
//! il materiale d'errore (magenta) e l'errore va nel log, con il nodo che lo
//! causa; [`GraphMaterials::status`] lo riporta all'editor.

use super::core::codegen::{CompileOptions, INTERNAL_PREFIX, Compiled, Diagnostic, MAX_PARAMS, MAX_TEXTURES, Severity};
use super::core::graph::{BlendMode, MaterialGraph, PinRef, ShadingModel};
use super::core::instance::{self, InstanceError, MaterialInstance};
use super::core::types::Value;
use crate::materials::{error_material, shader_by_index, shader_failure, shader_index};
use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext, LoadState, RenderAssetUsages};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline, MaterialPlugin};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, Extent3d, Face, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError, TextureDimension, TextureFormat,
};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Il materiale completo: `StandardMaterial` più lo shader del grafo.
pub type GraphMaterialAsset = ExtendedMaterial<StandardMaterial, GraphShader>;

/// Un grafo del Content: un materiale (`.oxmat`) o una funzione (`.oxmatfn`).
#[derive(Asset, TypePath, Debug, Clone)]
pub struct MaterialGraphAsset(pub MaterialGraph);

/// Un'istanza di materiale del Content (`.oxmatinst`).
#[derive(Asset, TypePath, Debug, Clone)]
pub struct MaterialInstanceAsset(pub MaterialInstance);

#[derive(Default, TypePath)]
pub struct MaterialGraphLoader;

impl AssetLoader for MaterialGraphLoader {
    type Asset = MaterialGraphAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = String::from_utf8(bytes).map_err(std::io::Error::other)?;
        MaterialGraph::from_ron(&text).map(MaterialGraphAsset).map_err(std::io::Error::other)
    }

    fn extensions(&self) -> &[&str] {
        &["oxmat", "oxmatfn"]
    }
}

#[derive(Default, TypePath)]
pub struct MaterialInstanceLoader;

impl AssetLoader for MaterialInstanceLoader {
    type Asset = MaterialInstanceAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = String::from_utf8(bytes).map_err(std::io::Error::other)?;
        MaterialInstance::from_ron(&text).map(MaterialInstanceAsset).map_err(std::io::Error::other)
    }

    fn extensions(&self) -> &[&str] {
        &["oxmatinst"]
    }
}

/// Un parametro numerico cambiato per una sola entità.
#[derive(Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct MaterialParameter {
    pub name: String,
    /// Le componenti che il parametro usa (uno scalare legge `x`).
    pub value: Vec4,
}

/// Una texture cambiata per una sola entità.
#[derive(Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct MaterialTexture {
    pub name: String,
    /// Percorso della texture nel Content.
    pub texture: String,
}

/// Un materiale a grafo su una mesh.
#[derive(Component, Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct GraphMaterial {
    /// Materiale (`.oxmat`) o istanza (`.oxmatinst`) del Content.
    pub material: String,
    /// Parametri cambiati solo per questa entità (sopra quelli dell'istanza).
    pub parameters: Vec<MaterialParameter>,
    /// Texture cambiate solo per questa entità.
    pub textures: Vec<MaterialTexture>,
}

impl GraphMaterial {
    pub fn new(material: impl Into<String>) -> Self {
        Self { material: material.into(), parameters: Vec::new(), textures: Vec::new() }
    }

    /// Imposta un parametro numerico per questa entità.
    pub fn set(&mut self, name: &str, value: Vec4) {
        match self.parameters.iter_mut().find(|p| p.name == name) {
            Some(parameter) => parameter.value = value,
            None => self.parameters.push(MaterialParameter { name: name.to_owned(), value }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, ShaderType, Reflect)]
pub struct GraphParams {
    pub v: [Vec4; MAX_PARAMS],
}

impl Default for GraphParams {
    fn default() -> Self {
        Self { v: [Vec4::ZERO; MAX_PARAMS] }
    }
}

/// L'estensione di `StandardMaterial` con lo shader e i dati del grafo. I
/// binding sono quelli dichiarati da `core::codegen` (110–122).
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
#[bind_group_data(GraphShaderKey)]
pub struct GraphShader {
    #[uniform(110)]
    #[reflect(ignore)]
    pub params: GraphParams,
    #[texture(111)]
    pub texture0: Option<Handle<Image>>,
    #[texture(112)]
    pub texture1: Option<Handle<Image>>,
    #[texture(113)]
    pub texture2: Option<Handle<Image>>,
    #[texture(114)]
    pub texture3: Option<Handle<Image>>,
    #[texture(115)]
    pub texture4: Option<Handle<Image>>,
    #[texture(116)]
    pub texture5: Option<Handle<Image>>,
    #[texture(117)]
    pub texture6: Option<Handle<Image>>,
    #[texture(118)]
    pub texture7: Option<Handle<Image>>,
    /// Immagini 1×1 che portano i due sampler condivisi (ripetuto, bloccato al bordo).
    #[texture(119)]
    #[sampler(120)]
    pub sampler_repeat: Option<Handle<Image>>,
    #[texture(121)]
    #[sampler(122)]
    pub sampler_clamp: Option<Handle<Image>>,
    #[reflect(ignore)]
    pub shader: Option<Handle<Shader>>,
    /// Lo shader della passata dei materiali di Facet, se Facet può disegnare
    /// il grafo (opaco o Masked, anche con World Position Offset).
    #[reflect(ignore)]
    pub facet_shader: Option<Handle<Shader>>,
    /// Il grafo usa World Position Offset: anche il vertex è quello generato.
    pub uses_wpo: bool,
    /// Di quanto Facet allarga i limiti dei cluster per lo spostamento (Max
    /// WPO Displacement), in metri; 0 senza World Position Offset.
    pub facet_wpo_margin: f32,
}

/// La chiave della pipeline: lo shader (indice nel registro di
/// `crate::materials`, 0 = nessuno) e se sostituisce anche il vertex.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct GraphShaderKey {
    shader: u32,
    uses_wpo: bool,
}

impl From<&GraphShader> for GraphShaderKey {
    fn from(material: &GraphShader) -> Self {
        Self { shader: material.shader.as_ref().map_or(0, shader_index), uses_wpo: material.uses_wpo }
    }
}

impl MaterialExtension for GraphShader {
    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let Some(shader) = shader_by_index(key.bind_group_data.shader) else { return Ok(()) };
        // Il modulo generato ha un fragment per ogni passata che ne ha uno:
        // forward, G-buffer, prepass di normali e motion vector, e la sola
        // profondità (anche delle ombre) quando la maschera scarta pixel.
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader = shader.clone();
        }
        if key.bind_group_data.uses_wpo {
            descriptor.vertex.shader = shader;
        }
        Ok(())
    }
}

/// Lo stato di un materiale, per l'editor.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum MaterialState {
    /// I file si stanno caricando.
    #[default]
    Pending,
    Ready,
    /// Non si può usare: la mesh ha il materiale d'errore.
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct MaterialStatus {
    pub state: MaterialState,
    /// Che cosa non va (file mancante, errore dello shader).
    pub error: Option<String>,
    /// Errori e avvisi del grafo, con il nodo.
    pub diagnostics: Vec<Diagnostic>,
    /// Lo shader in uso (hash del WESL), se compilato.
    pub shader_hash: Option<u64>,
    pub parameters: usize,
    pub textures: usize,
    pub uses_wpo: bool,
    /// Cambia da solo nel tempo.
    pub animated: bool,
}

/// Un grafo in modifica nell'editor, non (ancora) salvato: vince sul file.
#[derive(Clone, Debug)]
pub struct LiveGraph {
    pub graph: MaterialGraph,
    /// Miniature: le uscite dei nodi da mostrare come colore senza luce.
    pub previews: Vec<PinRef>,
}

enum Variant {
    Ready(Arc<Compiled>, Handle<Shader>),
    Failed(Vec<Diagnostic>),
}

/// Tutto ciò che il gioco sa dei materiali a grafo: file caricati, shader
/// compilati, materiali condivisi.
#[derive(Resource, Default)]
pub struct GraphMaterials {
    graphs: HashMap<String, Handle<MaterialGraphAsset>>,
    instances: HashMap<String, Handle<MaterialInstanceAsset>>,
    live: HashMap<String, LiveGraph>,
    /// Istanze in modifica nell'editor: come `live`, per gli `.oxmatinst`.
    live_instances: HashMap<String, MaterialInstance>,
    /// Shader compilati, per grafo e valori degli switch statici.
    variants: HashMap<(String, Vec<(String, bool)>), Variant>,
    /// Shader per hash del WESL: lo stesso codice è la stessa pipeline.
    shaders: HashMap<u64, Handle<Shader>>,
    /// Gli shader per Facet, per hash del WESL del grafo.
    facet_shaders: HashMap<(u64, u32), Handle<Shader>>,
    /// Materiali di Bevy condivisi fra le entità con lo stesso risultato.
    /// La generazione è l'ultima in cui qualcuno lo ha usato.
    materials: HashMap<String, (Handle<GraphMaterialAsset>, u64)>,
    /// Il gioco gira dentro l'editor: i valori del grafo vanno nell'uniform, e
    /// modificarli non ricompila lo shader.
    pub live_values: bool,
    /// Le anteprime mostrano i materiali senza luce.
    preview_unlit: bool,
    status: BTreeMap<String, MaterialStatus>,
    failed_textures: HashSet<String>,
    samplers: Option<(Handle<Image>, Handle<Image>)>,
    /// Cresce a ogni cambiamento che obbliga a ricostruire i materiali.
    generation: u64,
}

impl GraphMaterials {
    /// Usa `graph` al posto del file `path` (modifiche dell'editor dal vivo);
    /// `None` torna al file. Il percorso può anche non esistere nel Content
    /// (anteprime).
    pub fn set_live(&mut self, path: &str, live: Option<LiveGraph>) {
        let path = normalize(path);
        // Una funzione può essere dentro qualunque materiale; un materiale no.
        let function = path.ends_with(".oxmatfn");
        match live {
            Some(live) => {
                self.live.insert(path.clone(), live);
            }
            None if self.live.remove(&path).is_none() => return,
            None => {}
        }
        // Si rifà solo ciò che è cambiato: i materiali di Bevy restano e
        // ricevono i valori nuovi sul posto.
        self.variants.retain(|key, _| !function && key.0 != path);
        self.generation += 1;
    }

    /// Usa `instance` al posto del file `path` (un `.oxmatinst`); `None` torna al file.
    pub fn set_live_instance(&mut self, path: &str, instance: Option<MaterialInstance>) {
        let path = normalize(path);
        let changed = match instance {
            Some(instance) => self.live_instances.insert(path, instance.clone()) != Some(instance),
            None => self.live_instances.remove(&path).is_some(),
        };
        if changed {
            self.generation += 1;
        }
    }

    /// Anteprime senza luce: vale solo per loro, non per la scena.
    pub fn set_preview_unlit(&mut self, unlit: bool) {
        if self.preview_unlit != unlit {
            self.preview_unlit = unlit;
            self.generation += 1;
        }
    }

    /// Toglie i grafi delle anteprime (l'editor ha smesso di chiederle). I
    /// materiali della scena non si toccano.
    pub fn clear_previews(&mut self) {
        let scene = |path: &str| !path.starts_with(super::preview::PREVIEW_PREFIX);
        self.live.retain(|path, _| scene(path));
        self.status.retain(|path, _| scene(path));
        self.live_instances.retain(|path, _| scene(path));
        self.variants.retain(|key, _| scene(&key.0));
    }

    pub fn is_live(&self, path: &str) -> bool {
        let path = normalize(path);
        self.live.contains_key(&path) || self.live_instances.contains_key(&path)
    }

    /// Lo stato del materiale al percorso `path` (com'è scritto nel componente).
    pub fn status(&self, path: &str) -> Option<&MaterialStatus> {
        self.status.get(&normalize(path))
    }

    /// Butta shader compilati e materiali: i file sono cambiati.
    pub fn invalidate(&mut self) {
        self.variants.clear();
        self.materials.clear();
        self.failed_textures.clear();
        self.generation += 1;
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

fn normalize(path: &str) -> String {
    path.trim().replace('\\', "/").trim_start_matches('/').to_owned()
}

/// Il sistema che costruisce i materiali di Bevy dai [`GraphMaterial`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct MaterialGraphSystems;

pub struct MaterialGraphPlugin;

impl Plugin for MaterialGraphPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<MaterialGraphAsset>()
            .init_asset::<MaterialInstanceAsset>()
            .init_asset_loader::<MaterialGraphLoader>()
            .init_asset_loader::<MaterialInstanceLoader>()
            .init_resource::<GraphMaterials>()
            .add_plugins(MaterialPlugin::<GraphMaterialAsset>::default())
            .register_type::<GraphMaterial>()
            .register_type::<MaterialParameter>()
            .register_type::<MaterialTexture>()
            .add_systems(PostUpdate, (watch_files, build_graph_materials).chain().in_set(MaterialGraphSystems));
        super::preview::build(app);
    }
}

/// Un file dei materiali cambiato (hot reload): tutto si ricompila.
fn watch_files(
    mut state: ResMut<GraphMaterials>,
    mut graph_events: MessageReader<AssetEvent<MaterialGraphAsset>>,
    mut instance_events: MessageReader<AssetEvent<MaterialInstanceAsset>>,
) {
    let graphs = graph_events.read().filter(|e| matches!(e, AssetEvent::Modified { .. })).count();
    let instances = instance_events.read().filter(|e| matches!(e, AssetEvent::Modified { .. })).count();
    if graphs + instances > 0 {
        state.invalidate();
    }
}

/// L'esito della risoluzione di un materiale.
enum Resolved {
    Pending,
    Ready(Handle<GraphMaterialAsset>),
    Failed,
}

struct Built {
    source: GraphMaterial,
    generation: u64,
    /// `false` finché i file si caricano: si riprova a ogni frame.
    settled: bool,
    /// Le texture del materiale, per accorgersi di quelle che non si caricano.
    textures: Vec<(String, Handle<Image>)>,
    failed: bool,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn build_graph_materials(
    mut commands: Commands,
    entities: Query<(Entity, &GraphMaterial, Option<&crate::facet::FacetMesh3d>)>,
    facet_assets: Res<Assets<crate::facet::FacetAsset>>,
    mut meshes: ResMut<Assets<Mesh>>,
    assets: Res<AssetServer>,
    graphs: Res<Assets<MaterialGraphAsset>>,
    instances: Res<Assets<MaterialInstanceAsset>>,
    mut shaders: ResMut<Assets<Shader>>,
    mut materials: ResMut<Assets<GraphMaterialAsset>>,
    mut standard: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut state: ResMut<GraphMaterials>,
    mut built: Local<HashMap<Entity, Built>>,
) {
    if state.samplers.is_none() {
        state.samplers = Some((images.add(sampler_image(ImageAddressMode::Repeat)), images.add(sampler_image(ImageAddressMode::ClampToEdge))));
    }
    // Una texture che non si carica lascerebbe il materiale senza bind group
    // (mesh invisibile): si sostituisce con la bianca e si ricostruisce.
    let mut newly_failed = Vec::new();
    for entry in built.values() {
        for (path, handle) in &entry.textures {
            if !state.failed_textures.contains(path) && matches!(assets.get_load_state(handle.id()), Some(LoadState::Failed(_))) {
                newly_failed.push(path.clone());
            }
        }
    }
    if !newly_failed.is_empty() {
        for path in newly_failed {
            error!("Material graph: texture '{path}' not found or not imported, using white");
            state.failed_textures.insert(path);
        }
        state.materials.clear();
        state.generation += 1;
    }

    let mut seen = Vec::new();
    for (entity, source, facet) in &entities {
        seen.push(entity);
        if built.get(&entity).is_some_and(|b| b.settled && b.generation == state.generation && &b.source == source) {
            continue;
        }
        let mut ctx = Resolver { state: &mut state, assets: &assets, graphs: &graphs, instances: &instances, shaders: &mut shaders, materials: &mut materials };
        let (resolved, textures) = ctx.resolve(entity, source);
        let was_failed = built.get(&entity).is_some_and(|b| b.failed);
        match resolved {
            Resolved::Pending => {
                built.insert(entity, Built { source: source.clone(), generation: state.generation, settled: false, textures, failed: was_failed });
            }
            Resolved::Ready(material) => {
                // Un grafo che Facet non disegna (trasparente o con World
                // Position Offset): la primitiva torna una mesh normale.
                // L'originale non c'è più (Facet l'ha tolta dalla memoria): si
                // usa la mesh di ripiego, meno dettagliata, finché la scena non
                // si ricarica.
                if let Some(facet) = facet
                    && !materials.get(&material).is_some_and(|m| m.extension.facet_shader.is_some())
                    && let Some(asset) = facet_assets.get(&facet.asset)
                {
                    warn!(
                        "GraphMaterial '{}' on a Facet mesh: Facet draws opaque and masked graph materials without World Position Offset only, \
                         so this mesh is now drawn as a regular mesh (the low-detail fallback until the scene is reloaded; \
                         see docs/material-graph.md)",
                        source.material
                    );
                    commands
                        .entity(entity)
                        .remove::<crate::facet::FacetMesh3d>()
                        .insert(Mesh3d(meshes.add(asset.fallback_mesh(facet.mesh))));
                }
                commands.entity(entity).remove::<MeshMaterial3d<StandardMaterial>>().insert(MeshMaterial3d(material));
                built.insert(entity, Built { source: source.clone(), generation: state.generation, settled: true, textures, failed: false });
            }
            Resolved::Failed => {
                commands
                    .entity(entity)
                    .remove::<MeshMaterial3d<GraphMaterialAsset>>()
                    .insert(MeshMaterial3d(standard.add(error_material())));
                built.insert(entity, Built { source: source.clone(), generation: state.generation, settled: true, textures, failed: true });
            }
        }
    }
    // I materiali che nessuno usa più da qualche modifica si lasciano andare.
    let generation = state.generation;
    state.materials.retain(|_, (_, used)| *used + 8 >= generation);
    // Uno shader che Bevy non riesce a compilare si scopre qualche frame dopo:
    // i materiali pronti si ricontrollano finché restano in vista.
    let broken: Vec<String> = state
        .variants
        .iter()
        .filter_map(|(key, variant)| match variant {
            Variant::Ready(_, shader) if shader_failure(shader).is_some() => Some(key.0.clone()),
            _ => None,
        })
        .collect();
    if !broken.is_empty() {
        for path in broken {
            let keys: Vec<_> = state.variants.keys().filter(|k| k.0 == path).cloned().collect();
            for key in keys {
                if let Some(Variant::Ready(_, shader)) = state.variants.get(&key) {
                    let message = shader_failure(shader).unwrap_or_default();
                    error!("Material graph '{path}': the generated shader does not compile:\n{message}");
                    let diagnostic = Diagnostic { node: None, pin: None, severity: Severity::Error, message: format!("The generated shader does not compile: {message}") };
                    state.variants.insert(key, Variant::Failed(vec![diagnostic]));
                }
            }
        }
        state.materials.clear();
        state.generation += 1;
    }
    // Tolto il componente, la mesh torna a uno `StandardMaterial` di default.
    let gone: Vec<Entity> = built.keys().copied().filter(|e| !seen.contains(e)).collect();
    for entity in gone {
        built.remove(&entity);
        if let Ok(mut e) = commands.get_entity(entity) {
            e.remove::<MeshMaterial3d<GraphMaterialAsset>>().insert(MeshMaterial3d(standard.add(StandardMaterial::default())));
        }
    }
}

struct Resolver<'a> {
    state: &'a mut GraphMaterials,
    assets: &'a AssetServer,
    graphs: &'a Assets<MaterialGraphAsset>,
    instances: &'a Assets<MaterialInstanceAsset>,
    shaders: &'a mut Assets<Shader>,
    materials: &'a mut Assets<GraphMaterialAsset>,
}

struct Evaluated {
    path: String,
    compiled: Arc<Compiled>,
    shader: Handle<Shader>,
    overrides: BTreeMap<String, Value>,
    /// Gli switch statici della variante.
    statics: Vec<(String, bool)>,
}

/// Un materiale a grafo da usare come layer di un altro (il terreno).
#[derive(Clone)]
pub struct LayerMaterial {
    pub compiled: Arc<Compiled>,
    pub params: GraphParams,
    /// Percorsi delle texture nel Content, per slot (vuoto: bianca).
    pub textures: Vec<String>,
}

pub enum LayerState {
    Pending,
    Ready(LayerMaterial),
    Failed,
}

/// I materiali a grafo per chi ne mescola diversi nello stesso shader.
#[derive(bevy::ecs::system::SystemParam)]
pub struct LayerMaterials<'w> {
    state: ResMut<'w, GraphMaterials>,
    assets: Res<'w, AssetServer>,
    graphs: Res<'w, Assets<MaterialGraphAsset>>,
    instances: Res<'w, Assets<MaterialInstanceAsset>>,
    pub shaders: ResMut<'w, Assets<Shader>>,
    materials: ResMut<'w, Assets<GraphMaterialAsset>>,
}

impl LayerMaterials<'_> {
    /// Cresce quando un materiale può essere cambiato.
    pub fn generation(&self) -> u64 {
        self.state.generation
    }

    /// Il materiale (`.oxmat`) o l'istanza (`.oxmatinst`) al percorso `path`.
    pub fn get(&mut self, path: &str) -> LayerState {
        let mut resolver = Resolver {
            state: self.state.bypass_change_detection(),
            assets: &self.assets,
            graphs: &self.graphs,
            instances: &self.instances,
            shaders: &mut self.shaders,
            materials: &mut self.materials,
        };
        match resolver.evaluate(&GraphMaterial::new(path)) {
            Ok(e) => LayerState::Ready(LayerMaterial {
                params: GraphParams { v: instance::uniform_values(&e.compiled, &e.overrides).map(Vec4::from_array) },
                textures: instance::texture_paths(&e.compiled, &e.overrides).into_iter().collect(),
                compiled: e.compiled,
            }),
            Err(Resolved::Failed) => LayerState::Failed,
            Err(_) => LayerState::Pending,
        }
    }
}

/// Un file chiesto all'asset server: caricato, in arrivo o mancante.
enum Loaded<T> {
    Ready(T),
    Pending,
    Missing(String),
}

impl Resolver<'_> {
    fn fail(&mut self, path: &str, error: String, diagnostics: Vec<Diagnostic>) -> Resolved {
        let previous = self.state.status.get(path);
        if previous.is_none_or(|s| s.error.as_deref() != Some(error.as_str()) || s.diagnostics != diagnostics) {
            let details: String = diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| format!("\n  {d}")).collect();
            error!("Material graph '{path}' failed, showing the error material (magenta): {error}{details}");
        }
        self.state.status.insert(
            path.to_owned(),
            MaterialStatus { state: MaterialState::Failed, error: Some(error), diagnostics, ..default() },
        );
        Resolved::Failed
    }

    fn pending(&mut self, path: &str) -> Resolved {
        self.state.status.entry(path.to_owned()).or_default();
        Resolved::Pending
    }

    fn graph(&mut self, path: &str) -> Loaded<MaterialGraph> {
        if let Some(live) = self.state.live.get(path) {
            return Loaded::Ready(live.graph.clone());
        }
        // Le chiavi delle anteprime non sono file: senza il grafo dal vivo
        // (l'editor ha cambiato documento) si aspetta, non si cerca sul disco.
        if path.starts_with(super::preview::PREVIEW_PREFIX) {
            return Loaded::Pending;
        }
        let handle = self.state.graphs.entry(path.to_owned()).or_insert_with(|| self.assets.load(path.to_owned())).clone();
        match self.graphs.get(&handle) {
            Some(asset) => Loaded::Ready(asset.0.clone()),
            None => match self.assets.get_load_state(handle.id()) {
                Some(LoadState::Failed(error)) => Loaded::Missing(error.to_string()),
                _ => Loaded::Pending,
            },
        }
    }

    /// Il grafo compilato di un materiale o di un'istanza, con i valori da usare.
    /// Come errore torna l'esito da riportare: in arrivo o fallito.
    fn evaluate(&mut self, source: &GraphMaterial) -> Result<Evaluated, Resolved> {
        let path = normalize(&source.material);
        if path.is_empty() {
            return Err(self.fail(&path, "no material assigned".to_owned(), Vec::new()));
        }
        // 1. La catena delle istanze, fino al grafo.
        let pending = Cell::new(false);
        let missing: RefCell<Option<String>> = RefCell::new(None);
        let chain = {
            let live = &self.state.live_instances;
            let handles = RefCell::new(&mut self.state.instances);
            let load = |instance_path: &str| -> Option<MaterialInstance> {
                if let Some(instance) = live.get(instance_path) {
                    return Some(instance.clone());
                }
                if instance_path.starts_with(super::preview::PREVIEW_PREFIX) {
                    pending.set(true);
                    return None;
                }
                let handle = handles.borrow_mut().entry(instance_path.to_owned()).or_insert_with(|| self.assets.load(instance_path.to_owned())).clone();
                match self.instances.get(&handle) {
                    Some(asset) => Some(asset.0.clone()),
                    None => {
                        match self.assets.get_load_state(handle.id()) {
                            Some(LoadState::Failed(error)) => *missing.borrow_mut() = Some(error.to_string()),
                            _ => pending.set(true),
                        }
                        None
                    }
                }
            };
            instance::resolve(&path, &load)
        };
        let chain = match chain {
            Ok(chain) => chain,
            Err(InstanceError::MissingParent(_)) if pending.get() => return Err(self.pending(&path)),
            Err(error) => {
                let detail = missing.into_inner().map(|e| format!(" ({e})")).unwrap_or_default();
                return Err(self.fail(&path, format!("{error}{detail}"), Vec::new()));
            }
        };
        // 2. Il grafo.
        let graph = match self.graph(&chain.graph) {
            Loaded::Ready(graph) => graph,
            Loaded::Pending => return Err(self.pending(&path)),
            Loaded::Missing(error) => return Err(self.fail(&path, format!("cannot load '{}': {error}", chain.graph), Vec::new())),
        };
        // 3. Gli override: quelli delle istanze, poi quelli dell'entità.
        let mut overrides = chain.overrides.clone();
        for parameter in &source.parameters {
            overrides.insert(parameter.name.clone(), Value::Vec4(parameter.value.to_array()));
        }
        for texture in &source.textures {
            overrides.insert(texture.name.clone(), Value::Texture(texture.texture.clone()));
        }
        // 4. Lo shader: la variante per i valori degli switch statici.
        let statics = instance::static_overrides(&graph, &overrides);
        let key = (chain.graph.clone(), statics.iter().map(|(name, value)| (name.clone(), *value)).collect::<Vec<_>>());
        if !self.state.variants.contains_key(&key) {
            let functions_pending = Cell::new(false);
            let previews = self.state.live.get(&chain.graph).map(|live| live.previews.clone()).unwrap_or_default();
            let live_values = self.state.live_values;
            let result = {
                let live = &self.state.live;
                let handles = RefCell::new(&mut self.state.graphs);
                let library = |function_path: &str| -> Option<MaterialGraph> {
                    let function_path = normalize(function_path);
                    if let Some(live) = live.get(&function_path) {
                        return Some(live.graph.clone());
                    }
                    let handle = handles.borrow_mut().entry(function_path.clone()).or_insert_with(|| self.assets.load(function_path.clone())).clone();
                    match self.graphs.get(&handle) {
                        Some(asset) => Some(asset.0.clone()),
                        None => {
                            if !matches!(self.assets.get_load_state(handle.id()), Some(LoadState::Failed(_))) {
                                functions_pending.set(true);
                            }
                            None
                        }
                    }
                };
                super::core::compile(&graph, &library, &CompileOptions { static_overrides: statics.clone(), previews, live_values })
            };
            if functions_pending.get() {
                // Una funzione sta ancora arrivando: si riprova al prossimo frame.
                return Err(self.pending(&path));
            }
            let variant = match result {
                Ok(compiled) => {
                    let hash = compiled.hash;
                    let shader = match self.state.shaders.get(&hash) {
                        Some(shader) => shader.clone(),
                        None => {
                            let shader = self.shaders.add(Shader::from_wesl(compiled.wesl.clone(), format!("oxide_material_graph/m{hash:016x}.wesl")));
                            self.state.shaders.insert(hash, shader.clone());
                            shader
                        }
                    };
                    Variant::Ready(Arc::new(compiled), shader)
                }
                Err(diagnostics) => Variant::Failed(diagnostics),
            };
            self.state.variants.insert(key.clone(), variant);
        }
        let (compiled, shader) = match self.state.variants.get(&key) {
            Some(Variant::Ready(compiled, shader)) => (compiled.clone(), shader.clone()),
            Some(Variant::Failed(diagnostics)) => {
                let diagnostics = diagnostics.clone();
                let count = diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
                return Err(self.fail(&path, format!("the graph has {count} error(s)"), diagnostics));
            }
            None => return Err(Resolved::Pending),
        };
        Ok(Evaluated { path, compiled, shader, overrides, statics: key.1 })
    }

    fn resolve(&mut self, entity: Entity, source: &GraphMaterial) -> (Resolved, Vec<(String, Handle<Image>)>) {
        let Evaluated { path, compiled, shader, overrides, statics } = match self.evaluate(source) {
            Ok(evaluated) => evaluated,
            Err(resolved) => return (resolved, Vec::new()),
        };
        // 5. Il materiale di Bevy, condiviso da chi ha lo stesso risultato.
        let texture_paths = instance::texture_paths(&compiled, &overrides);
        let mut textures: [Option<Handle<Image>>; MAX_TEXTURES] = Default::default();
        let mut watched = Vec::new();
        for (slot, texture_path) in texture_paths.iter().enumerate() {
            if texture_path.trim().is_empty() || self.state.failed_textures.contains(texture_path) {
                continue;
            }
            let handle: Handle<Image> = self.assets.load(crate::decals::content_texture_path(texture_path));
            watched.push((texture_path.clone(), handle.clone()));
            textures[slot] = Some(handle);
        }
        let values = instance::uniform_values(&compiled, &overrides);
        // La chiave non comprende i valori: quando cambiano si riscrive l'uniform
        // del materiale che c'è, senza toccare le mesh. Le entità con parametri
        // loro hanno un materiale loro.
        let owner = (!source.parameters.is_empty() || !source.textures.is_empty()).then_some(entity);
        let unlit = compiled.settings.shading == ShadingModel::Unlit || (self.state.preview_unlit && path.starts_with(super::preview::PREVIEW_PREFIX));
        let material_key = format!("{path}|{owner:?}|{unlit}|{:?}|{:x}|{:?}|{texture_paths:?}", statics, compiled.hash, compiled.settings);
        let generation = self.state.generation;
        let params = GraphParams { v: values.map(Vec4::from_array) };
        let existing = self.state.materials.get_mut(&material_key).map(|(material, used)| {
            *used = generation;
            material.clone()
        });
        let material = match existing.filter(|material| self.materials.contains(material)) {
            Some(material) => {
                if self.materials.get(&material).is_some_and(|current| current.extension.params != params)
                    && let Some(mut current) = self.materials.get_mut(&material)
                {
                    current.extension.params = params;
                }
                material
            }
            None => {
                let settings = &compiled.settings;
                let (repeat, clamp) = self.state.samplers.clone().unzip();
                let facet_shader = crate::facet::graph::compatible(&compiled).then(|| {
                    let hash = compiled.hash;
                    let cutoff = crate::facet::graph::cutoff(&compiled).to_bits();
                    self.state
                        .facet_shaders
                        .entry((hash, cutoff))
                        .or_insert_with(|| {
                            self.shaders.add(Shader::from_wesl(
                                crate::facet::graph::module(&compiled),
                                format!("oxide_material_graph/f{hash:016x}_{cutoff:08x}.wesl"),
                            ))
                        })
                        .clone()
                });
                let [texture0, texture1, texture2, texture3, texture4, texture5, texture6, texture7] = textures;
                let material = self.materials.add(ExtendedMaterial {
                    base: StandardMaterial {
                        base_color: Color::WHITE,
                        alpha_mode: match settings.blend {
                            BlendMode::Opaque => AlphaMode::Opaque,
                            BlendMode::Masked => AlphaMode::Mask(settings.opacity_mask_threshold),
                            BlendMode::Translucent => AlphaMode::Blend,
                            BlendMode::Additive => AlphaMode::Add,
                        },
                        unlit,
                        double_sided: settings.two_sided,
                        cull_mode: if settings.two_sided { None } else { Some(Face::Back) },
                        ..default()
                    },
                    extension: GraphShader {
                        params,
                        texture0,
                        texture1,
                        texture2,
                        texture3,
                        texture4,
                        texture5,
                        texture6,
                        texture7,
                        sampler_repeat: repeat,
                        sampler_clamp: clamp,
                        shader: Some(shader),
                        facet_shader,
                        uses_wpo: compiled.uses_wpo,
                        facet_wpo_margin: crate::facet::graph::wpo_margin(&compiled),
                    },
                });
                self.state.materials.insert(material_key, (material.clone(), generation));
                material
            }
        };
        let previous = self.state.status.get(&path);
        if previous.is_some_and(|s| s.state == MaterialState::Failed) {
            info!("Material graph '{path}' compiled again");
        }
        self.state.status.insert(
            path,
            MaterialStatus {
                state: MaterialState::Ready,
                error: None,
                diagnostics: compiled.warnings.clone(),
                shader_hash: Some(compiled.hash),
                parameters: compiled.params.iter().filter(|slot| !slot.name.starts_with(INTERNAL_PREFIX)).count(),
                textures: compiled.textures.len(),
                uses_wpo: compiled.uses_wpo,
                animated: compiled.body.contains("in.time"),
            },
        );
        (Resolved::Ready(material), watched)
    }
}

/// Un'immagine bianca 1×1 che porta un sampler: lineare con mip, anisotropo.
fn sampler_image(address_mode: ImageAddressMode) -> Image {
    let mut image = Image::new_fill(
        Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        TextureDimension::D2,
        &[255; 4],
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: address_mode,
        address_mode_v: address_mode,
        address_mode_w: address_mode,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 8,
        ..default()
    });
    image
}
