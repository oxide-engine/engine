//! Riferimento per la luce di Patina: il path tracer di Solari.
//!
//! Strumento di verifica, non per i giochi:
//! - `--oxide-pathtrace-reference`: le camere 3D lasciano Patina e usano il
//!   path tracer di `bevy_solari` (accumula finché la camera sta ferma); ogni
//!   mesh con `StandardMaterial` riceve una copia nel formato di Solari, con
//!   normali, UV, tangenti e il suo materiale;
//! - `--oxide-no-ambient`: niente luce ambiente costante di Bevy (il path
//!   tracer non la conosce), così i due percorsi hanno le stesse luci.
//!
//! Il path tracer vede le luci direzionali e le mesh emissive; le luci
//! puntiformi no. Per un confronto onesto: scene col sole (Sponza variante 1).

use bevy::asset::RenderAssetUsages;
use bevy::camera::CameraMainTextureUsages;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::TextureUsages;
use bevy::solari::pathtracer::{Pathtracer, PathtracingPlugin};
use bevy::solari::scene::RaytracingMesh3d;

use super::sdf::SceneMaterials;
use super::settings::Patina;
use super::surface_cache::PatinaInternal;

pub(super) fn build(app: &mut App) {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--oxide-no-ambient") {
        app.add_systems(PostUpdate, |mut ambient: ResMut<GlobalAmbientLight>| {
            if ambient.brightness != 0.0 {
                ambient.brightness = 0.0;
            }
        });
    }
    if args.iter().any(|a| a == "--oxide-pathtrace-reference") {
        app.add_plugins(PathtracingPlugin)
            .init_resource::<ReferenceCopies>()
            .add_systems(PostUpdate, (reference_meshes, reference_cameras));
    }
}

#[derive(Resource, Default)]
struct ReferenceCopies(HashMap<AssetId<Mesh>, Option<Handle<Mesh>>>);

/// La copia di una mesh con gli attributi che il path tracer legge.
fn reference_copy(mesh: &Mesh) -> Option<Mesh> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return None;
    }
    let Some(VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
        return None;
    };
    let count = positions.len();
    let indices: Vec<u32> = match mesh.indices() {
        Some(Indices::U32(indices)) => indices.clone(),
        Some(Indices::U16(indices)) => indices.iter().map(|&i| i as u32).collect(),
        None => (0..count as u32).collect(),
    };
    let mut copy = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    copy.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions.clone());
    copy.insert_indices(Indices::U32(indices));
    match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
        Some(VertexAttributeValues::Float32x3(normals)) if normals.len() == count => {
            copy.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals.clone());
        }
        _ => {
            copy.duplicate_vertices();
            copy.compute_flat_normals();
        }
    }
    let count = copy.count_vertices();
    let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
        Some(VertexAttributeValues::Float32x2(uvs)) if uvs.len() == count => uvs.clone(),
        _ => vec![[0.0, 0.0]; count],
    };
    copy.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    match mesh.attribute(Mesh::ATTRIBUTE_TANGENT) {
        Some(VertexAttributeValues::Float32x4(tangents)) if tangents.len() == count => {
            copy.insert_attribute(Mesh::ATTRIBUTE_TANGENT, tangents.clone());
        }
        _ => {
            if copy.generate_tangents().is_err() {
                copy.insert_attribute(Mesh::ATTRIBUTE_TANGENT, vec![[1.0f32, 0.0, 0.0, 1.0]; count]);
            }
        }
    }
    Some(copy)
}

#[allow(clippy::type_complexity)]
fn reference_meshes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut copies: ResMut<ReferenceCopies>,
    materials: SceneMaterials,
    entities: Query<
        (Entity, &Mesh3d),
        (With<MeshMaterial3d<StandardMaterial>>, Without<RaytracingMesh3d>, Without<PatinaInternal>),
    >,
) {
    for (entity, mesh3d) in &entities {
        // Per il path tracer tutto è opaco: i decal coprirebbero le pareti.
        if materials.is_translucent(entity) {
            continue;
        }
        let id = mesh3d.id();
        let copy = match copies.0.get(&id) {
            Some(copy) => copy.clone(),
            None => {
                let Some(mesh) = meshes.get(id) else { continue };
                let copy = reference_copy(mesh).map(|copy| meshes.add(copy));
                copies.0.insert(id, copy.clone());
                copy
            }
        };
        if let Some(copy) = copy {
            commands.entity(entity).insert(RaytracingMesh3d(copy));
        }
    }
}

fn reference_cameras(
    mut commands: Commands,
    cameras: Query<Entity, (With<Camera3d>, Without<Pathtracer>, Without<PatinaInternal>)>,
) {
    for camera in &cameras {
        commands.entity(camera).remove::<Patina>().insert((
            Pathtracer::default(),
            CameraMainTextureUsages::default().with(TextureUsages::STORAGE_BINDING),
            Msaa::Off,
        ));
    }
}
