//! Custom materials: a WESL/WGSL shader from the Content that extends
//! `StandardMaterial`, with hot reload.
//!
//! [`ShaderMaterial`] is a data component (saved in the scene) on
//! an entity with `Mesh3d`: it indicates the shader (`shaders/wave.wesl`), the
//! parameters of the base material and four free `Vec4` plus one texture for the
//! shader. The component becomes an `ExtendedMaterial<StandardMaterial,
//! OxideShader>` in place of the `MeshMaterial3d<StandardMaterial>`.
//!
//! The shader replaces the fragment shader of `StandardMaterial` in the main
//! pass and in the deferred prepass (not in the depth-only or normal
//! prepasses): it is written like Bevy's `pbr.wesl`, with the branch
//! `@if(PREPASS_PIPELINE)` for the G-buffer. Its data arrives from
//! `oxide_render::shaders::material` (bindings 100–102). Until the shader is
//! loaded the base material is seen. If it does not load, does not compile or
//! imports a module that does not exist, the mesh takes the error material
//! (magenta) and the error goes to the log: without this check Bevy does not draw the
//! mesh and, for missing imports, retries forever without saying anything.
//!
//! **Hot reload**: the Content's `.wesl`/`.wgsl` files are copied at import; when
//! the file changes the editor reimports and the game reloads the asset, and Bevy
//! recompiles the pipelines that use it.
//!
//! Facet meshes use only `StandardMaterial`: with a `ShaderMaterial`
//! they stay with the base material.

use bevy::pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline, MaterialPlugin};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError};
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::render::render_resource::{CachedPipelineState, PipelineCache, PipelineDescriptor};
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::shader::{ShaderCacheError, ShaderDefVal, load_shader_library};
use oxide_platform::time::{Duration, Instant};

/// The complete material: `StandardMaterial` plus the shader data.
pub type CustomMaterial = ExtendedMaterial<StandardMaterial, OxideShader>;

#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType, Reflect)]
pub struct OxideShaderParams {
    pub params0: Vec4,
    pub params1: Vec4,
    pub params2: Vec4,
    pub params3: Vec4,
}

/// The extension of `StandardMaterial` with the shader chosen at runtime.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
#[bind_group_data(OxideShaderKey)]
pub struct OxideShader {
    #[uniform(100)]
    pub params: OxideShaderParams,
    #[texture(101)]
    #[sampler(102)]
    pub texture: Option<Handle<Image>>,
    /// The Content shader, when it is loaded (otherwise the base one).
    #[reflect(ignore)]
    pub shader: Option<Handle<Shader>>,
}

/// The pipeline key: a different shader is a different pipeline. Bevy
/// wants it `Copy` (it combines it in a `packed` struct): the index of the
/// shader in [`SHADERS`] is kept (0 = the base one).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct OxideShaderKey {
    shader: u32,
}

/// The custom material shaders, by index (index 0 is not used).
static SHADERS: std::sync::RwLock<Vec<Handle<Shader>>> = std::sync::RwLock::new(Vec::new());

/// The number of a shader for a pipeline key (0 is free).
pub fn shader_index(shader: &Handle<Shader>) -> u32 {
    let mut shaders = SHADERS.write().unwrap_or_else(|e| e.into_inner());
    match shaders.iter().position(|s| s == shader) {
        Some(index) => index as u32 + 1,
        None => {
            shaders.push(shader.clone());
            shaders.len() as u32
        }
    }
}

/// The shaders that do not compile, by index: the message and when the render
/// world last saw it (it rewrites it on every frame as long as it lasts).
static FAILURES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<u32, (String, Instant)>>> =
    std::sync::LazyLock::new(Default::default);

/// The compilation error of the shader, if the render world saw one
/// (for graph materials, which register their generated shaders here).
pub(crate) fn shader_failure(shader: &Handle<Shader>) -> Option<String> {
    let index = shader_index(shader);
    FAILURES.lock().unwrap_or_else(|e| e.into_inner()).get(&index).map(|(error, _)| error.clone())
}

/// Whether the pipelines of each shader are all created, by index, as the
/// render world saw them on its last frame. A shader without pipelines (no
/// mesh in view uses it yet) is not in the map.
static PIPELINES_READY: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<u32, bool>>> =
    std::sync::LazyLock::new(Default::default);

/// Whether the pipelines of the shader are ready: `None` when no mesh in view
/// uses it yet, `Some(false)` while one of them is still compiling. A failed
/// pipeline counts as done (the error is in [`shader_failure`]).
pub(crate) fn pipelines_ready(shader: &Handle<Shader>) -> Option<bool> {
    let index = shader_index(shader);
    PIPELINES_READY.lock().unwrap_or_else(|e| e.into_inner()).get(&index).copied()
}

/// After a change to the shader, the errors seen before this margin
/// are those of the old version (Bevy puts the pipelines back in the queue on the
/// next frame).
const RELOAD_MARGIN: Duration = Duration::from_secs(1);

/// An import that never arrives leaves the pipeline in the queue forever: after
/// this time it is an error.
const IMPORT_TIMEOUT: Duration = Duration::from_secs(15);

pub fn shader_by_index(index: u32) -> Option<Handle<Shader>> {
    let shaders = SHADERS.read().unwrap_or_else(|e| e.into_inner());
    index.checked_sub(1).and_then(|i| shaders.get(i as usize).cloned())
}

impl From<&OxideShader> for OxideShaderKey {
    fn from(material: &OxideShader) -> Self {
        Self { shader: material.shader.as_ref().map_or(0, shader_index) }
    }
}

impl MaterialExtension for OxideShader {
    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let Some(shader) = shader_by_index(key.bind_group_data.shader) else { return Ok(()) };
        let Some(fragment) = descriptor.fragment.as_mut() else { return Ok(()) };
        let has = |name: &str| fragment.shader_defs.iter().any(|d| matches!(d, ShaderDefVal::Bool(n, true) if n == name));
        // Main pass (forward) and G-buffer; the depth-only, normal or
        // shadow prepasses stay those of `StandardMaterial`.
        if !has("PREPASS_PIPELINE") || has("DEFERRED_PREPASS") {
            fragment.shader = shader;
        }
        Ok(())
    }
}

/// How a custom material appears in the scene and in the editor.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct ShaderMaterial {
    /// Content `.wesl`/`.wgsl` shader (e.g. `shaders/wave.wesl`).
    pub shader: String,
    pub base_color: Color,
    /// Color texture of the base material, Content path.
    pub base_color_texture: String,
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: Color,
    /// Free data for the shader (`oxide_material.params0..3`).
    pub params0: Vec4,
    pub params1: Vec4,
    pub params2: Vec4,
    pub params3: Vec4,
    /// Free texture for the shader (`oxide_texture`), Content path.
    pub texture: String,
}

impl Default for ShaderMaterial {
    fn default() -> Self {
        Self {
            shader: String::new(),
            base_color: Color::WHITE,
            base_color_texture: String::new(),
            metallic: 0.0,
            roughness: 0.5,
            emissive: Color::BLACK,
            params0: Vec4::ZERO,
            params1: Vec4::ZERO,
            params2: Vec4::ZERO,
            params3: Vec4::ZERO,
            texture: String::new(),
        }
    }
}

pub struct CustomMaterialPlugin;

impl Plugin for CustomMaterialPlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "shaders/material.wesl");
        use crate::shader_complexity::{ShaderComplexityAppExt, standard_material_cost};
        app.add_plugins(MaterialPlugin::<CustomMaterial>::default())
            .register_type::<ShaderMaterial>()
            .add_systems(PostUpdate, build_materials)
            // The Content shader is not measured: the cost of its base material.
            .shader_complexity_cost::<CustomMaterial>("custom", |m| {
                let (cost, coverage) = standard_material_cost(&m.base);
                (cost, coverage, if m.base.double_sided { None } else { m.base.cull_mode })
            });
        watch(app);
    }
}

/// Learns which shaders of the Content do not compile ([`shader_failure`]).
pub(crate) fn watch(app: &mut App) {
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        render_app.add_systems(Render, watch_pipelines.in_set(RenderSystems::Cleanup));
    }
}

/// In the render world: the pipelines that use a Content shader and are not
/// created. Compilation errors stay such; Bevy retries the missing imports on every
/// frame, so they become errors only after [`IMPORT_TIMEOUT`].
fn watch_pipelines(cache: Res<PipelineCache>, mut waiting: Local<HashMap<usize, Instant>>) {
    let shaders = SHADERS.read().unwrap_or_else(|e| e.into_inner()).clone();
    if shaders.is_empty() {
        return;
    }
    let mut failures = FAILURES.lock().unwrap_or_else(|e| e.into_inner());
    let mut ready: std::collections::HashMap<u32, bool> = std::collections::HashMap::new();
    for (id, pipeline) in cache.pipelines().enumerate() {
        let PipelineDescriptor::RenderPipelineDescriptor(descriptor) = &pipeline.descriptor else { continue };
        // The Content shader can be in the fragment or (graph materials with
        // World Position Offset, in the prepasses without a fragment) only in the vertex.
        let fragment = descriptor.fragment.as_ref().and_then(|f| shaders.iter().position(|s| s.id() == f.shader.id()));
        let Some(position) = fragment.or_else(|| shaders.iter().position(|s| s.id() == descriptor.vertex.shader.id())) else { continue };
        let index = position as u32 + 1;
        let compiling = matches!(pipeline.state, CachedPipelineState::Queued | CachedPipelineState::Creating(_));
        *ready.entry(index).or_insert(true) &= !compiling;
        match &pipeline.state {
            CachedPipelineState::Ok(_) => {
                waiting.remove(&id);
            }
            CachedPipelineState::Err(ShaderCacheError::ProcessShaderError(error) | ShaderCacheError::CreateShaderModule(error)) => {
                failures.insert(index, (error.clone(), Instant::now()));
            }
            CachedPipelineState::Err(error) => {
                let since = *waiting.entry(id).or_insert_with(Instant::now);
                if since.elapsed() > IMPORT_TIMEOUT {
                    failures.insert(index, (format!("{error} (check the `import` lines of the shader)"), Instant::now()));
                }
            }
            CachedPipelineState::Queued | CachedPipelineState::Creating(_) => {}
        }
    }
    *PIPELINES_READY.lock().unwrap_or_else(|e| e.into_inner()) = ready;
}

/// The state of a material's shader.
#[derive(Clone, PartialEq, Debug)]
enum ShaderState {
    /// No shader, or not loaded yet: base material.
    Pending,
    Ready,
    /// Does not load or does not compile: error material.
    Failed(String),
}

/// State of a built material: the component and whether the shader was ready.
struct Built {
    source: ShaderMaterial,
    state: ShaderState,
    shader: Option<Handle<Shader>>,
}

#[allow(clippy::type_complexity)]
fn build_materials(
    mut commands: Commands,
    entities: Query<(Entity, &ShaderMaterial, Has<crate::facet::FacetMesh3d>)>,
    assets: Res<AssetServer>,
    shaders: Res<Assets<Shader>>,
    mut materials: ResMut<Assets<CustomMaterial>>,
    mut standard: ResMut<Assets<StandardMaterial>>,
    mut built: Local<HashMap<Entity, Built>>,
    mut shader_events: MessageReader<AssetEvent<Shader>>,
    mut reloaded: Local<HashMap<AssetId<Shader>, Instant>>,
) {
    // A modified shader (hot reload) is retried from scratch.
    for event in shader_events.read() {
        if let AssetEvent::Modified { id } = event {
            reloaded.insert(*id, Instant::now());
            let index = SHADERS.read().unwrap_or_else(|e| e.into_inner()).iter().position(|s| s.id() == *id);
            if let Some(index) = index {
                FAILURES.lock().unwrap_or_else(|e| e.into_inner()).remove(&(index as u32 + 1));
            }
        }
    }
    let mut seen = Vec::new();
    for (entity, source, facet) in &entities {
        seen.push(entity);
        if facet {
            warn_once!("ShaderMaterial on a Facet mesh: Facet only uses StandardMaterial, keeping the base material");
        }
        // The shader is loaded once per path; ready when the asset is there.
        let path = source.shader.trim();
        let previous = built.get(&entity);
        let shader = if path.is_empty() {
            None
        } else {
            previous
                .filter(|b| b.source.shader == source.shader)
                .and_then(|b| b.shader.clone())
                .or_else(|| Some(assets.load(path.replace('\\', "/").trim_start_matches('/').to_owned())))
        };
        let state = shader_state(shader.as_ref(), &assets, &shaders, &reloaded);
        if previous.is_some_and(|b| &b.source == source && b.state == state) {
            continue;
        }
        if let ShaderState::Failed(error) = &state {
            error!("Shader material '{path}' failed, showing the error material (magenta):\n{error}");
        } else if previous.is_some_and(|b| matches!(b.state, ShaderState::Failed(_))) && state == ShaderState::Ready {
            info!("Shader material '{path}' compiled again");
        }
        let texture = |path: &str| {
            (!path.trim().is_empty()).then(|| assets.load(crate::decals::content_texture_path(path)))
        };
        let base = if matches!(state, ShaderState::Failed(_)) {
            error_material()
        } else {
            base_material(source, texture(&source.base_color_texture))
        };
        let material = materials.add(ExtendedMaterial {
            base,
            extension: OxideShader {
                params: OxideShaderParams {
                    params0: source.params0,
                    params1: source.params1,
                    params2: source.params2,
                    params3: source.params3,
                },
                texture: texture(&source.texture),
                shader: shader.clone().filter(|_| state == ShaderState::Ready),
            },
        });
        commands.entity(entity).remove::<MeshMaterial3d<StandardMaterial>>().insert(MeshMaterial3d(material));
        built.insert(entity, Built { source: source.clone(), state, shader });
    }
    // With the component removed, the mesh goes back to a `StandardMaterial` with the
    // same base parameters.
    let gone: Vec<Entity> = built.keys().copied().filter(|e| !seen.contains(e)).collect();
    for entity in gone {
        let Some(old) = built.remove(&entity) else { continue };
        if let Ok(mut e) = commands.get_entity(entity) {
            let texture = (!old.source.base_color_texture.trim().is_empty())
                .then(|| assets.load(crate::decals::content_texture_path(&old.source.base_color_texture)));
            e.remove::<MeshMaterial3d<CustomMaterial>>()
                .insert(MeshMaterial3d(standard.add(base_material(&old.source, texture))));
        }
    }
}

fn shader_state(
    shader: Option<&Handle<Shader>>,
    assets: &AssetServer,
    shaders: &Assets<Shader>,
    reloaded: &HashMap<AssetId<Shader>, Instant>,
) -> ShaderState {
    let Some(shader) = shader else { return ShaderState::Pending };
    if let Some(bevy::asset::LoadState::Failed(error)) = assets.get_load_state(shader.id()) {
        return ShaderState::Failed(error.to_string());
    }
    if !shaders.contains(shader) {
        return ShaderState::Pending;
    }
    let index = shader_index(shader);
    let failure = FAILURES.lock().unwrap_or_else(|e| e.into_inner()).get(&index).cloned();
    match failure {
        // An error seen right after a change is from the old version.
        Some((_, seen)) if reloaded.get(&shader.id()).is_some_and(|at| seen < *at + RELOAD_MARGIN) => ShaderState::Ready,
        Some((error, _)) => ShaderState::Failed(error),
        None => ShaderState::Ready,
    }
}

/// The material of the shaders that do not work: magenta, clearly visible.
pub(crate) fn error_material() -> StandardMaterial {
    StandardMaterial {
        base_color: Color::srgb(1.0, 0.0, 1.0),
        emissive: LinearRgba::rgb(0.6, 0.0, 0.6),
        perceptual_roughness: 1.0,
        ..default()
    }
}

fn base_material(source: &ShaderMaterial, base_color_texture: Option<Handle<Image>>) -> StandardMaterial {
    StandardMaterial {
        base_color: source.base_color,
        base_color_texture,
        metallic: source.metallic,
        perceptual_roughness: source.roughness,
        emissive: source.emissive.to_linear(),
        ..default()
    }
}
