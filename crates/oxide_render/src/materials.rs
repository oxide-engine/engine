//! Materiali custom: uno shader WESL/WGSL del Content che estende
//! `StandardMaterial`, con hot reload.
//!
//! [`ShaderMaterial`] è un componente di dati (salvato nella scena) su
//! un'entità con `Mesh3d`: indica lo shader (`shaders/onda.wesl`), i parametri
//! del materiale di base e quattro `Vec4` liberi più una texture per lo
//! shader. Il componente diventa un `ExtendedMaterial<StandardMaterial,
//! OxideShader>` al posto del `MeshMaterial3d<StandardMaterial>`.
//!
//! Lo shader sostituisce il fragment shader di `StandardMaterial` nella passata
//! principale e nel prepass deferred (non nei prepass di sola profondità o
//! normali): va scritto come il `pbr.wesl` di Bevy, con il ramo
//! `@if(PREPASS_PIPELINE)` per il G-buffer. I suoi dati arrivano da
//! `oxide_render::shaders::material` (binding 100–102). Finché lo shader non è
//! caricato (o se non compila) si vede il materiale di base.
//!
//! **Hot reload**: i `.wesl`/`.wgsl` del Content si copiano all'import; quando
//! il file cambia l'editor reimporta e il gioco ricarica l'asset, e Bevy
//! ricompila le pipeline che lo usano.
//!
//! Le mesh di Facet usano solo `StandardMaterial`: con un `ShaderMaterial`
//! restano col materiale di base.

use bevy::pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline, MaterialPlugin};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError};
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::shader::{ShaderDefVal, load_shader_library};

/// Il materiale completo: `StandardMaterial` più i dati dello shader.
pub type CustomMaterial = ExtendedMaterial<StandardMaterial, OxideShader>;

#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType, Reflect)]
pub struct OxideShaderParams {
    pub params0: Vec4,
    pub params1: Vec4,
    pub params2: Vec4,
    pub params3: Vec4,
}

/// L'estensione di `StandardMaterial` con lo shader scelto a runtime.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
#[bind_group_data(OxideShaderKey)]
pub struct OxideShader {
    #[uniform(100)]
    pub params: OxideShaderParams,
    #[texture(101)]
    #[sampler(102)]
    pub texture: Option<Handle<Image>>,
    /// Lo shader del Content, quando è caricato (altrimenti quello di base).
    #[reflect(ignore)]
    pub shader: Option<Handle<Shader>>,
}

/// La chiave della pipeline: uno shader diverso è una pipeline diversa. Bevy
/// la vuole `Copy` (la combina in una struct `packed`): si tiene l'indice
/// dello shader in [`SHADERS`] (0 = quello di base).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct OxideShaderKey {
    shader: u32,
}

/// Gli shader dei materiali custom, per indice (l'indice 0 non si usa).
static SHADERS: std::sync::RwLock<Vec<Handle<Shader>>> = std::sync::RwLock::new(Vec::new());

fn shader_index(shader: &Handle<Shader>) -> u32 {
    let mut shaders = SHADERS.write().unwrap_or_else(|e| e.into_inner());
    match shaders.iter().position(|s| s == shader) {
        Some(index) => index as u32 + 1,
        None => {
            shaders.push(shader.clone());
            shaders.len() as u32
        }
    }
}

fn shader_by_index(index: u32) -> Option<Handle<Shader>> {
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
        // Passata principale (forward) e G-buffer; i prepass di sola
        // profondità, normali o ombre restano quelli di `StandardMaterial`.
        if !has("PREPASS_PIPELINE") || has("DEFERRED_PREPASS") {
            fragment.shader = shader;
        }
        Ok(())
    }
}

/// Come si presenta un materiale custom nella scena e nell'editor.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct ShaderMaterial {
    /// Shader `.wesl`/`.wgsl` del Content (es. `shaders/onda.wesl`).
    pub shader: String,
    pub base_color: Color,
    /// Texture di colore del materiale di base, percorso del Content.
    pub base_color_texture: String,
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: Color,
    /// Dati liberi per lo shader (`oxide_material.params0..3`).
    pub params0: Vec4,
    pub params1: Vec4,
    pub params2: Vec4,
    pub params3: Vec4,
    /// Texture libera per lo shader (`oxide_texture`), percorso del Content.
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
        app.add_plugins(MaterialPlugin::<CustomMaterial>::default())
            .register_type::<ShaderMaterial>()
            .add_systems(PostUpdate, build_materials);
    }
}

/// Stato di un materiale costruito: il componente e se lo shader era pronto.
struct Built {
    source: ShaderMaterial,
    shader_ready: bool,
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
) {
    let mut seen = Vec::new();
    for (entity, source, facet) in &entities {
        seen.push(entity);
        if facet {
            warn_once!("ShaderMaterial su una mesh di Facet: Facet usa solo StandardMaterial, resta il materiale di base");
        }
        // Lo shader si carica una volta per percorso; pronto quando l'asset c'è.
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
        let ready = shader.as_ref().is_some_and(|s| shaders.contains(s));
        if previous.is_some_and(|b| &b.source == source && b.shader_ready == ready) {
            continue;
        }
        let texture = |path: &str| {
            (!path.trim().is_empty()).then(|| assets.load(crate::decals::content_texture_path(path)))
        };
        let material = materials.add(ExtendedMaterial {
            base: base_material(source, texture(&source.base_color_texture)),
            extension: OxideShader {
                params: OxideShaderParams {
                    params0: source.params0,
                    params1: source.params1,
                    params2: source.params2,
                    params3: source.params3,
                },
                texture: texture(&source.texture),
                shader: shader.clone().filter(|_| ready),
            },
        });
        commands.entity(entity).remove::<MeshMaterial3d<StandardMaterial>>().insert(MeshMaterial3d(material));
        built.insert(entity, Built { source: source.clone(), shader_ready: ready, shader });
    }
    // Tolto il componente, la mesh torna a uno `StandardMaterial` con gli
    // stessi parametri di base.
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
