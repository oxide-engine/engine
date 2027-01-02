//! What the modules of an effect read from the Content, kept in the main
//! world: the textures of the renderers, the vector field (`.fga`) and the
//! triangles of the mesh the particles are born on.

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext, RenderAssetUsages};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::render::storage::ShaderBuffer;

use super::{EffectPictures, ParticleEffect};
use crate::effect_model::codegen;

/// Triangles at most for Mesh Surface: a bigger mesh is thinned out evenly.
pub const MAX_SURFACE_TRIANGLES: usize = 1 << 16;
/// Cells at most per side of a vector field.
pub const MAX_FIELD_SIZE: u32 = 256;

pub(super) fn build(app: &mut App) {
    app.init_asset::<VectorField>()
        .init_asset_loader::<VectorFieldLoader>()
        .init_resource::<EffectTextures>()
        .init_resource::<EffectFields>()
        .init_resource::<MeshSurfaces>()
        .add_systems(PostUpdate, (load_textures, load_fields, mesh_surfaces));
}

// ---------------------------------------------------------------------------
// Textures.

/// The texture of every renderer of every effect, in the order of the
/// renderers (`None`: drawn without texture).
#[derive(Resource, Default)]
pub struct EffectTextures(pub(crate) HashMap<Entity, Vec<Option<(String, Handle<Image>)>>>);

fn load_textures(
    effects: Query<(Entity, &ParticleEffect, Option<&EffectPictures>)>,
    assets: Res<AssetServer>,
    mut textures: ResMut<EffectTextures>,
) {
    let mut seen = Vec::new();
    for (entity, effect, pictures) in &effects {
        seen.push(entity);
        let renderers = codegen::renderers(&effect.definition);
        let current = textures.0.get(&entity);
        let unchanged = current.is_some_and(|current| {
            current.len() == renderers.len()
                && current.iter().zip(&renderers).all(|(slot, renderer)| match slot {
                    None => renderer.texture.is_empty(),
                    Some((path, handle)) => {
                        *path == renderer.texture && pictures.and_then(|p| p.0.get(path)).is_none_or(|picture| picture == handle)
                    }
                })
        });
        if unchanged {
            continue;
        }
        let slots = renderers
            .iter()
            .map(|renderer| {
                let path = renderer.texture.clone();
                (!path.is_empty()).then(|| {
                    let handle = match pictures.and_then(|p| p.0.get(&path)) {
                        Some(picture) => picture.clone(),
                        None => assets.load(crate::decals::content_texture_path(&path)),
                    };
                    (path, handle)
                })
            })
            .collect();
        textures.0.insert(entity, slots);
    }
    textures.0.retain(|entity, _| seen.contains(entity));
}

// ---------------------------------------------------------------------------
// Vector fields.

/// A grid of velocities (`.fga`, the text format of Houdini and other
/// tools): a 3D texture and the box it covers in the space of the effect. The
/// numbers are taken as they are: X forward, Y right, Z up,
/// in metres (`scale: 0.01` in the module for a file in centimetres).
#[derive(Asset, TypePath, Clone, Debug)]
pub struct VectorField {
    pub texture: Handle<Image>,
    pub min: Vec3,
    pub max: Vec3,
    pub resolution: UVec3,
}

/// The numbers of a `.fga`: size of the grid, box, one vector per cell (x first).
#[derive(Clone, Debug, PartialEq)]
pub struct FieldData {
    pub resolution: UVec3,
    pub min: Vec3,
    pub max: Vec3,
    pub vectors: Vec<Vec3>,
}

impl FieldData {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut numbers = Vec::new();
        for word in text.split(|c: char| c == ',' || c.is_whitespace()).filter(|w| !w.is_empty()) {
            numbers.push(word.parse::<f32>().map_err(|_| format!("'{word}' is not a number"))?);
        }
        if numbers.len() < 9 {
            return Err("a vector field starts with its size and its box: 9 numbers".into());
        }
        let size = |v: f32| {
            let n = v as u32;
            if v.fract() != 0.0 || !(1..=MAX_FIELD_SIZE).contains(&n) {
                Err(format!("the grid can be 1 to {MAX_FIELD_SIZE} cells per side, not {v}"))
            } else {
                Ok(n)
            }
        };
        let resolution = UVec3::new(size(numbers[0])?, size(numbers[1])?, size(numbers[2])?);
        let min = Vec3::new(numbers[3], numbers[4], numbers[5]);
        let max = Vec3::new(numbers[6], numbers[7], numbers[8]);
        let cells = (resolution.x * resolution.y * resolution.z) as usize;
        let values = &numbers[9..];
        if values.len() < cells * 3 {
            return Err(format!("the grid has {cells} cells but the file has {} vectors", values.len() / 3));
        }
        let vectors = values.chunks_exact(3).take(cells).map(|v| Vec3::new(v[0], v[1], v[2])).collect();
        Ok(Self { resolution, min: min.min(max), max: min.max(max), vectors })
    }

    /// A 3D texture of half floats, filtered linearly.
    pub fn image(&self) -> Image {
        let mut data = Vec::with_capacity(self.vectors.len() * 8);
        for v in &self.vectors {
            for c in [v.x, v.y, v.z, 0.0] {
                data.extend_from_slice(&f16_bits(c).to_le_bytes());
            }
        }
        let mut image = Image::new(
            Extent3d { width: self.resolution.x, height: self.resolution.y, depth_or_array_layers: self.resolution.z },
            TextureDimension::D3,
            data,
            TextureFormat::Rgba16Float,
            RenderAssetUsages::RENDER_WORLD,
        );
        image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            label: Some("vector_field".into()),
            address_mode_u: ImageAddressMode::ClampToEdge,
            address_mode_v: ImageAddressMode::ClampToEdge,
            address_mode_w: ImageAddressMode::ClampToEdge,
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            ..default()
        });
        image
    }
}

/// IEEE half float, rounded to nearest even.
fn f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let mantissa = bits & 0x7f_ffff;
    if exponent == 0xff {
        return sign | 0x7c00 | if mantissa != 0 { 0x200 } else { 0 };
    }
    let e = exponent - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    let round = |value: u32, dropped: u32| {
        let half = 1 << (dropped - 1);
        let rest = value & ((1 << dropped) - 1);
        let mut kept = value >> dropped;
        if rest > half || (rest == half && kept & 1 == 1) {
            kept += 1;
        }
        kept as u16
    };
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        return sign | round(mantissa | 0x80_0000, (14 - e) as u32);
    }
    sign | round(((e as u32) << 23) | mantissa, 13)
}

#[derive(Default, TypePath)]
pub struct VectorFieldLoader;

impl AssetLoader for VectorFieldLoader {
    type Asset = VectorField;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), context: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = String::from_utf8(bytes).map_err(std::io::Error::other)?;
        let data = FieldData::parse(&text).map_err(std::io::Error::other)?;
        let texture = context.add_labeled_asset("texture", data.image());
        Ok(VectorField { texture, min: data.min, max: data.max, resolution: data.resolution })
    }

    fn extensions(&self) -> &[&str] {
        &["fga"]
    }
}

/// The vector field of every effect that has one.
#[derive(Resource, Default)]
pub struct EffectFields(pub(crate) HashMap<Entity, (String, Handle<VectorField>)>);

fn load_fields(effects: Query<(Entity, &ParticleEffect)>, assets: Res<AssetServer>, mut fields: ResMut<EffectFields>) {
    let mut seen = Vec::new();
    for (entity, effect) in &effects {
        let Some(field) = effect.definition.vector_field() else { continue };
        let path = field.replace('\\', "/");
        let path = path.trim_start_matches('/');
        if path.is_empty() {
            continue;
        }
        seen.push(entity);
        if fields.0.get(&entity).is_some_and(|(p, _)| p == path) {
            continue;
        }
        fields.0.insert(entity, (path.to_owned(), assets.load(path.to_owned())));
    }
    fields.0.retain(|entity, _| seen.contains(entity));
}

// ---------------------------------------------------------------------------
// Mesh surfaces.

/// The triangles particles are born on, per effect, in the space of the effect.
#[derive(Resource, Default)]
pub struct MeshSurfaces(pub(crate) HashMap<Entity, MeshSurface>);

pub(crate) struct MeshSurface {
    path: String,
    loaded: Option<Handle<Mesh>>,
    /// The mesh and where it is relative to the effect, when the buffer was made.
    made_from: Option<(AssetId<Mesh>, [f32; 16])>,
    pub(crate) buffer: Option<Handle<ShaderBuffer>>,
    pub(crate) triangles: u32,
}

/// The asset path of a mesh named in Mesh Surface: a model alone means its first mesh.
pub fn surface_mesh_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let path = path.trim_start_matches('/');
    if path.contains('#') { path.to_owned() } else { format!("{path}#Mesh0/Primitive0") }
}

#[allow(clippy::type_complexity)]
fn mesh_surfaces(
    effects: Query<(Entity, &ParticleEffect, &GlobalTransform, Option<&Mesh3d>, Option<&ChildOf>)>,
    shapes: Query<(&Mesh3d, &GlobalTransform)>,
    assets: Res<AssetServer>,
    meshes: Res<Assets<Mesh>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
    mut surfaces: ResMut<MeshSurfaces>,
) {
    let mut seen = Vec::new();
    for (entity, effect, transform, own, parent) in &effects {
        let Some(path) = effect.definition.mesh_surface() else { continue };
        seen.push(entity);
        let path = path.to_owned();
        let surface = surfaces.0.entry(entity).or_insert_with(|| MeshSurface {
            path: String::new(),
            loaded: None,
            made_from: None,
            buffer: None,
            triangles: 0,
        });
        if surface.path != path || (surface.loaded.is_none() && !path.is_empty()) {
            surface.path = path.clone();
            surface.loaded = (!path.is_empty()).then(|| assets.load(surface_mesh_path(&path)));
        }
        // A named mesh is in the space of the effect; otherwise the effect's
        // own mesh, or its parent's, where it is.
        let source = match &surface.loaded {
            Some(handle) => Some((handle.id(), Mat4::IDENTITY)),
            None => own.map(|mesh| (mesh.id(), Mat4::IDENTITY)).or_else(|| {
                let (mesh, at) = shapes.get(parent?.parent()).ok()?;
                Some((mesh.id(), transform.to_matrix().inverse() * at.to_matrix()))
            }),
        };
        let Some((id, relative)) = source else {
            surface.made_from = None;
            surface.buffer = None;
            surface.triangles = 0;
            continue;
        };
        let key = (id, relative.to_cols_array());
        if surface.made_from == Some(key) {
            continue;
        }
        let Some(mesh) = meshes.get(id) else { continue };
        surface.made_from = Some(key);
        let data = surface_triangles(mesh, relative);
        surface.triangles = (data.len() / 3) as u32;
        surface.buffer = (!data.is_empty()).then(|| buffers.add(ShaderBuffer::new(data, RenderAssetUsages::RENDER_WORLD)));
    }
    surfaces.0.retain(|entity, _| seen.contains(entity));
}

/// Three `vec4` per triangle; `w` of the first is the share of the total area
/// up to and including it (for a search by area on the GPU).
pub fn surface_triangles(mesh: &Mesh, transform: Mat4) -> Vec<[f32; 4]> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return Vec::new();
    }
    // `try_`: of a mesh that is only on the graphics card nothing is left here.
    let Ok(VertexAttributeValues::Float32x3(positions)) = mesh.try_attribute(Mesh::ATTRIBUTE_POSITION) else {
        return Vec::new();
    };
    let indices: Vec<usize> = match mesh.indices() {
        Some(Indices::U16(i)) => i.iter().map(|&i| i as usize).collect(),
        Some(Indices::U32(i)) => i.iter().map(|&i| i as usize).collect(),
        None => (0..positions.len()).collect(),
    };
    let count = indices.len() / 3;
    let step = count.div_ceil(MAX_SURFACE_TRIANGLES).max(1);
    let mut triangles = Vec::new();
    let mut total = 0.0;
    for t in (0..count).step_by(step) {
        let corner = |k: usize| positions.get(indices[t * 3 + k]).map(|p| transform.transform_point3(Vec3::from_array(*p)));
        let (Some(a), Some(b), Some(c)) = (corner(0), corner(1), corner(2)) else { continue };
        let area = (b - a).cross(c - a).length() * 0.5;
        if area <= 0.0 || !area.is_finite() {
            continue;
        }
        total += area;
        triangles.push((a, b, c, total));
    }
    let mut data = Vec::with_capacity(triangles.len() * 3);
    for (a, b, c, up_to) in triangles {
        data.push(a.extend(up_to / total));
        data.push(b.extend(0.0));
        data.push(c.extend(0.0));
    }
    // The last one exactly 1, whatever the rounding.
    if let Some(first_of_last) = data.len().checked_sub(3) {
        data[first_of_last].w = 1.0;
    }
    data.into_iter().map(|v| v.to_array()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(load_textures).initialize(&mut world);
        IntoSystem::into_system(load_fields).initialize(&mut world);
        IntoSystem::into_system(mesh_surfaces).initialize(&mut world);
    }

    #[test]
    fn fga_files_are_read() {
        let data = FieldData::parse("2,1,1,\n-1,0,0,\n1,1,1,\n0,1,0,\n1.5,0,-2,\n").unwrap();
        assert_eq!(data.resolution, UVec3::new(2, 1, 1));
        assert_eq!((data.min, data.max), (Vec3::new(-1.0, 0.0, 0.0), Vec3::ONE));
        assert_eq!(data.vectors, vec![Vec3::Y, Vec3::new(1.5, 0.0, -2.0)]);
        let image = data.image();
        assert_eq!(image.texture_descriptor.dimension, TextureDimension::D3);
        assert_eq!(image.data.as_ref().map(Vec::len), Some(2 * 8));
        assert!(FieldData::parse("2,2,2, 0,0,0, 1,1,1, 0,0,0").unwrap_err().contains("8 cells"));
        assert!(FieldData::parse("0,1,1, 0,0,0, 1,1,1").is_err());
        assert!(FieldData::parse("1,1,1, 0,0,zero").is_err());
    }

    #[test]
    fn half_floats() {
        assert_eq!(f16_bits(0.0), 0);
        assert_eq!(f16_bits(1.0), 0x3c00);
        assert_eq!(f16_bits(-2.0), 0xc000);
        assert_eq!(f16_bits(0.5), 0x3800);
        assert_eq!(f16_bits(65504.0), 0x7bff);
        assert_eq!(f16_bits(1e6), 0x7c00);
        assert_eq!(f16_bits(6.0e-8), 0x0001);
        assert_eq!(f16_bits(1.0 / 3.0), 0x3555);
    }

    /// An effect on the surface of a mesh made for the graphics card alone closed the game.
    #[test]
    fn a_mesh_that_is_only_on_the_graphics_card_has_no_triangles() {
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        assert_eq!(surface_triangles(&mesh, Mat4::IDENTITY).len(), 3);
        mesh.take_gpu_data().unwrap();
        assert!(surface_triangles(&mesh, Mat4::IDENTITY).is_empty());
        assert!(crate::facet::FacetAsset::from_mesh(&mesh, true).is_none());
    }

    #[test]
    fn triangles_are_shared_by_area() {
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
        // A small triangle and one three times bigger.
        mesh.insert_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [3.0, 0.0, 1.0], [0.0, 1.0, 1.0]],
        );
        let data = surface_triangles(&mesh, Mat4::from_translation(Vec3::X));
        assert_eq!(data.len(), 6);
        assert!((data[0][3] - 0.25).abs() < 1e-6);
        assert_eq!(data[3][3], 1.0);
        assert_eq!(data[1], [2.0, 0.0, 0.0, 0.0]);
        assert_eq!(surface_mesh_path("props\\rock.glb"), "props/rock.glb#Mesh0/Primitive0");
        assert_eq!(surface_mesh_path("rock.glb#Mesh2/Primitive0"), "rock.glb#Mesh2/Primitive0");
    }
}
