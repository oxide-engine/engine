//! Which mip the ordinary meshes need (those Facet does not draw), measured by the CPU.
//!
//! A mesh has so much of its texture in a metre: the square root of the area of its
//! triangles in the UVs over their area in space. With the distance of the mesh that says
//! how much of the texture is in a pixel of the picture.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::camera::primitives::Aabb;
use bevy::mesh::{Indices, MeshVertexAttributeId, VertexAttributeValues};
use bevy::prelude::*;

use super::{StreamingInput, textures_of};

/// Frames between two measures: a camera does not get close to anything in a tenth of a second.
const PERIOD: u32 = 6;
/// Triangles looked at in a mesh: enough for a mean.
const TRIANGLES: usize = 2048;
/// The density of a mesh is a mean, and some of its parts are above it.
const MARGIN: f32 = 0.5;

/// How much of the UVs there is in a metre of each mesh. `None`: it cannot be known, and
/// its textures keep all their mips.
#[derive(Resource, Default)]
pub(crate) struct MeshDensities {
    known: HashMap<AssetId<Mesh>, Option<f32>>,
    frame: u32,
}

type Drawn = (
    &'static Mesh3d,
    &'static MeshMaterial3d<StandardMaterial>,
    &'static GlobalTransform,
    Option<&'static Aabb>,
    &'static ViewVisibility,
);

/// The base two logarithm of the part of a texture that is in a pixel, per texture: the
/// least among the meshes in view. The level is this plus the one of the texture's size.
pub(crate) fn measure_meshes(
    mut densities: ResMut<MeshDensities>,
    mut events: MessageReader<AssetEvent<Mesh>>,
    meshes: Option<Res<Assets<Mesh>>>,
    materials: Option<Res<Assets<StandardMaterial>>>,
    drawn: Query<Drawn, Without<crate::facet::FacetMesh3d>>,
    cameras: Query<(&Camera, &GlobalTransform)>,
    mut input: ResMut<StreamingInput>,
) {
    let densities = &mut *densities;
    for event in events.read() {
        if let AssetEvent::Modified { id } | AssetEvent::Removed { id } = event {
            densities.known.remove(id);
        }
    }
    densities.frame = densities.frame.wrapping_add(1);
    let (Some(meshes), Some(materials)) = (meshes, materials) else { return };
    if densities.frame % PERIOD != 0 {
        return;
    }
    // Pixels in a metre at a metre from the eye.
    let eyes: Vec<(Vec3, f32)> = cameras
        .iter()
        .filter(|(camera, _)| camera.is_active)
        .filter_map(|(camera, transform)| {
            let height = camera.physical_viewport_size()?.y as f32;
            Some((transform.translation(), camera.clip_from_view().y_axis.y.abs() * height * 0.5))
        })
        .collect();
    let mut needs: HashMap<AssetId<Image>, f32> = HashMap::new();
    for (mesh, material, transform, bounds, visible) in &drawn {
        if !visible.get() {
            continue;
        }
        let Some(material) = materials.get(material.id()) else { continue };
        if textures_of(material).next().is_none() {
            continue;
        }
        let density = match densities.known.get(&mesh.id()) {
            Some(&density) => density,
            None => {
                let Some(asset) = meshes.get(mesh.id()) else { continue };
                *densities.known.entry(mesh.id()).insert_entry(uv_density(asset)).get()
            }
        };
        let scale = transform.scale().abs().min_element();
        let need = match (density, bounds) {
            (Some(density), Some(bounds)) if scale > 0.0 => {
                let centre = transform.transform_point(bounds.center.into());
                let radius = bounds.half_extents.length() * transform.scale().abs().max_element();
                let density = density / scale * material.uv_transform.matrix2.determinant().abs().sqrt();
                eyes.iter()
                    .map(|(eye, pixels)| (density * (eye.distance(centre) - radius).max(0.05) / pixels).log2() - MARGIN)
                    .fold(f32::INFINITY, f32::min)
            }
            _ => f32::NEG_INFINITY,
        };
        for texture in textures_of(material) {
            needs.entry(texture).and_modify(|least| *least = least.min(need)).or_insert(need);
        }
    }
    input.meshes = Arc::new(needs);
    input.measured = input.measured.wrapping_add(1);
}

/// UV units in a metre, from a sample of the triangles.
fn uv_density(mesh: &Mesh) -> Option<f32> {
    let attribute = |id: MeshVertexAttributeId| mesh.try_attribute(id).ok();
    let VertexAttributeValues::Float32x3(positions) = attribute(Mesh::ATTRIBUTE_POSITION.id)? else { return None };
    let VertexAttributeValues::Float32x2(uvs) = attribute(Mesh::ATTRIBUTE_UV_0.id)? else { return None };
    let index: Box<dyn Fn(usize) -> usize> = match mesh.try_indices().ok() {
        Some(Indices::U16(indices)) => Box::new(|k| indices[k] as usize),
        Some(Indices::U32(indices)) => Box::new(|k| indices[k] as usize),
        None => Box::new(|k| k),
    };
    let count = mesh.try_indices().map_or(positions.len(), |indices| indices.len()) / 3;
    let step = count.div_ceil(TRIANGLES).max(1);
    let (mut space, mut texture) = (0.0f64, 0.0f64);
    for triangle in (0..count).step_by(step) {
        let corners = [0, 1, 2].map(|corner| index(triangle * 3 + corner));
        if corners.iter().any(|&corner| corner >= positions.len() || corner >= uvs.len()) {
            return None;
        }
        let [a, b, c] = corners.map(|corner| Vec3::from(positions[corner]));
        let [u, v, w] = corners.map(|corner| Vec2::from(uvs[corner]));
        space += f64::from((b - a).cross(c - a).length());
        texture += f64::from((v - u).perp_dot(w - u).abs());
    }
    (space > 0.0 && texture > 0.0).then(|| (texture / space).sqrt() as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::PrimitiveTopology;

    /// A square of two metres with the texture three times on each side.
    fn square() -> Mesh {
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [0.0, 2.0, 0.0]])
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0, 0.0], [3.0, 0.0], [3.0, 3.0], [0.0, 3.0]])
            .with_inserted_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]))
    }

    #[test]
    fn the_density_is_how_often_the_texture_repeats_in_a_metre() {
        assert!((uv_density(&square()).unwrap() - 1.5).abs() < 1e-5);
        let bare = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, 0.0, 0.0]; 3]);
        assert_eq!(uv_density(&bare), None, "without UVs nothing can be said");
    }
}
