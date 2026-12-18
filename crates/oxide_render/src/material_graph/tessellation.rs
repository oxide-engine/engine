//! Meshes dense enough for Displacement, for meshes drawn without Facet.
//!
//! A graph with Displacement moves the vertices of the mesh along their
//! normal, and a plane of two triangles has four of them: the height needs
//! vertices to move. When the material of an entity asks for it (Material
//! Output › Tessellation, the longest edge in metres of the mesh), the entity
//! gets a subdivided copy of its mesh (`facet::core::tessellate`: edges cut in
//! half until short, the mesh stays closed), shared by every entity with the
//! same mesh and edge. Its bounds grow by how far the vertices can move, so the
//! displaced parts are not culled at the edges of the view.
//!
//! The original stays in [`TessellatedMesh`] and comes back when the material
//! changes or goes away; a level saves the original (the copy has no path).
//! A mesh that someone else replaces (a Shape resized) is subdivided again.
//! Meshes that cannot be read (only on the GPU, compressed attributes, morph
//! targets, not triangles) stay as they are, with a warning in the log.

use super::runtime::GraphMaterialAsset;
use crate::facet::core::tessellate::{self, Blend, Channel, TriangleMesh};
use bevy::asset::AssetId;
use bevy::shape::Aabb3d;
use bevy::mesh::{Indices, MeshVertexAttribute, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

/// At most this many triangles per subdivided mesh.
pub const MAX_TESSELLATED_TRIANGLES: usize = 2_000_000;

/// The mesh an entity had before its material's Displacement subdivided it.
/// Not reflected: the level saves the original mesh, never the copy.
#[derive(Component, Clone, Debug)]
pub struct TessellatedMesh {
    pub source: Handle<Mesh>,
    /// The subdivided copy in `Mesh3d`.
    pub result: Handle<Mesh>,
    /// The longest edge asked for, in metres of the mesh.
    pub edge: f32,
}

/// The copies already made, by original mesh, edge and bounds margin (in
/// millimetres). `None`: the mesh cannot be subdivided.
#[derive(Default)]
pub(super) struct Cache {
    meshes: HashMap<(AssetId<Mesh>, u32, u32), Option<Handle<Mesh>>>,
    /// The copies: they are not subdivided again (the hidden twin of a mesh
    /// that compiles its new material starts from the copy).
    results: HashSet<AssetId<Mesh>>,
    warned: HashSet<AssetId<Mesh>>,
}

pub(super) fn build(app: &mut App) {
    app.add_systems(PostUpdate, tessellate_for_displacement.after(super::runtime::MaterialGraphSystems));
}

fn millimetres(metres: f32) -> u32 {
    (metres.max(0.0) * 1000.0).round() as u32
}

/// Gives the meshes with a Displacement material their subdivided copy, and
/// the others their original back.
#[allow(clippy::type_complexity)]
pub(super) fn tessellate_for_displacement(
    mut commands: Commands,
    graph_meshes: Query<(Entity, &Mesh3d, &MeshMaterial3d<GraphMaterialAsset>, Option<&TessellatedMesh>)>,
    others: Query<(Entity, &Mesh3d, &TessellatedMesh), Without<MeshMaterial3d<GraphMaterialAsset>>>,
    materials: Res<Assets<GraphMaterialAsset>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut cache: Local<Cache>,
) {
    let mut changed = false;
    // Copies given out this frame: `Mesh3d` changes only when the commands run.
    let mut assigned = Vec::new();
    for (entity, mesh, material, tessellated) in &graph_meshes {
        // Until the material is there, nothing changes.
        let Some(material) = materials.get(&material.0) else { continue };
        let edge = if material.extension.uses_displacement { material.extension.tessellation_edge } else { 0.0 };
        // The original: the one kept aside, unless someone replaced the copy.
        let tessellated = tessellated.filter(|t| t.result == mesh.0);
        let source = tessellated.map_or_else(|| mesh.0.clone(), |t| t.source.clone());
        if edge <= 0.0 || cache.results.contains(&source.id()) {
            if let Some(t) = tessellated {
                commands.entity(entity).insert(Mesh3d(t.source.clone())).remove::<TessellatedMesh>();
                changed = true;
            }
            continue;
        }
        let key = (source.id(), millimetres(edge), millimetres(material.extension.facet_wpo_margin));
        if tessellated.is_some_and(|t| millimetres(t.edge) == key.1) && cache.meshes.get(&key).is_some_and(|r| r.as_ref() == Some(&mesh.0)) {
            continue;
        }
        let result = match cache.meshes.get(&key) {
            Some(result) => result.clone(),
            None => {
                let Some(original) = meshes.get(&source) else {
                    // Still loading, or kept only on the GPU: nothing to read.
                    if meshes.contains(&source) || !cache.warned.insert(source.id()) {
                        continue;
                    }
                    warn!("Displacement: a mesh kept only on the GPU cannot be subdivided: it is displaced at its own vertices");
                    cache.meshes.insert(key, None);
                    continue;
                };
                let result = match subdivided(original, edge, material.extension.facet_wpo_margin) {
                    Ok(Some(copy)) => {
                        let handle = meshes.add(copy);
                        cache.results.insert(handle.id());
                        Some(handle)
                    }
                    Ok(None) => None,
                    Err(why) => {
                        if cache.warned.insert(source.id()) {
                            warn!("Displacement: the mesh cannot be subdivided ({why}): it is displaced at its own vertices");
                        }
                        None
                    }
                };
                cache.meshes.insert(key, result.clone());
                result
            }
        };
        match result {
            Some(result) if result != mesh.0 => {
                assigned.push(result.id());
                commands.entity(entity).insert((Mesh3d(result.clone()), TessellatedMesh { source, result, edge }));
                changed = true;
            }
            Some(_) => {}
            None => {
                if let Some(t) = tessellated {
                    commands.entity(entity).insert(Mesh3d(t.source.clone())).remove::<TessellatedMesh>();
                    changed = true;
                }
            }
        }
    }
    // No graph material any more: the original comes back.
    for (entity, mesh, tessellated) in &others {
        if tessellated.result == mesh.0 {
            commands.entity(entity).insert(Mesh3d(tessellated.source.clone()));
        }
        commands.entity(entity).remove::<TessellatedMesh>();
        changed = true;
    }
    // Copies nobody uses any more are let go (a Shape resized makes a new mesh every time).
    if changed {
        let used: HashSet<AssetId<Mesh>> = graph_meshes.iter().map(|(_, mesh, _, _)| mesh.0.id()).chain(assigned).collect();
        let Cache { meshes: entries, results, .. } = &mut *cache;
        entries.retain(|_, result| result.as_ref().is_none_or(|handle| used.contains(&handle.id()) || {
            results.remove(&handle.id());
            false
        }));
    }
}

/// How each attribute of a Bevy mesh is carried to the new vertices.
fn blend_of(attribute: &MeshVertexAttribute) -> Blend {
    if attribute.id == Mesh::ATTRIBUTE_NORMAL.id {
        Blend::Direction
    } else if attribute.id == Mesh::ATTRIBUTE_TANGENT.id {
        Blend::Tangent
    } else {
        Blend::Linear
    }
}

/// The subdivided copy of `mesh` (edges at most `edge` long), with bounds grown
/// by `margin`; `None` if no edge is long enough to be cut.
pub fn subdivided(mesh: &Mesh, edge: f32, margin: f32) -> Result<Option<Mesh>, String> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return Err("not a triangle list".to_owned());
    }
    if mesh.has_morph_targets() {
        return Err("it has morph targets".to_owned());
    }
    let attributes = mesh.try_attributes().map_err(|_| "kept only on the GPU".to_owned())?;
    let mut positions = Vec::new();
    let mut channels = Vec::new();
    let mut layout = Vec::new();
    for (attribute, values) in attributes {
        if attribute.id == Mesh::ATTRIBUTE_POSITION.id {
            let VertexAttributeValues::Float32x3(values) = values else { return Err("compressed positions".to_owned()) };
            positions = values.clone();
            continue;
        }
        let (components, flat): (usize, Vec<f32>) = match values {
            VertexAttributeValues::Float32(v) => (1, v.clone()),
            VertexAttributeValues::Float32x2(v) => (2, v.iter().flatten().copied().collect()),
            VertexAttributeValues::Float32x3(v) => (3, v.iter().flatten().copied().collect()),
            VertexAttributeValues::Float32x4(v) => (4, v.iter().flatten().copied().collect()),
            _ => return Err(format!("attribute {} cannot be blended (skinned or compressed)", attribute.name)),
        };
        channels.push(Channel::new(components, blend_of(attribute), flat));
        layout.push(attribute.clone());
    }
    if positions.is_empty() {
        return Err("no positions".to_owned());
    }
    let indices: Vec<u32> = match mesh.indices() {
        Some(Indices::U16(i)) => i.iter().map(|&i| i as u32).collect(),
        Some(Indices::U32(i)) => i.clone(),
        None => (0..positions.len() as u32).collect(),
    };
    let mut triangles = TriangleMesh { positions, channels, indices };
    let result = tessellate::tessellate(&mut triangles, edge, MAX_TESSELLATED_TRIANGLES);
    if result.triangles_after == result.triangles_before {
        return Ok(None);
    }
    let mut copy = Mesh::new(PrimitiveTopology::TriangleList, mesh.asset_usage);
    copy.enable_raytracing = mesh.enable_raytracing;
    let bounds = Aabb3d::from_point_cloud(bevy::math::Isometry3d::IDENTITY, triangles.positions.iter().map(|p| Vec3::from_array(*p)));
    copy.insert_attribute(Mesh::ATTRIBUTE_POSITION, triangles.positions);
    for (attribute, channel) in layout.into_iter().zip(triangles.channels) {
        let values = match channel.components {
            1 => VertexAttributeValues::Float32(channel.values),
            2 => VertexAttributeValues::Float32x2(channel.values.chunks_exact(2).map(|v| [v[0], v[1]]).collect()),
            3 => VertexAttributeValues::Float32x3(channel.values.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect()),
            _ => VertexAttributeValues::Float32x4(channel.values.chunks_exact(4).map(|v| [v[0], v[1], v[2], v[3]]).collect()),
        };
        copy.insert_attribute(attribute, values);
    }
    copy.insert_indices(Indices::U32(triangles.indices));
    // The displaced vertices stay inside the bounds (frustum culling).
    let grow = bevy::math::Vec3A::splat(margin.max(0.0));
    copy.final_aabb = Some(Aabb3d { min: bounds.min - grow, max: bounds.max + grow });
    Ok(Some(copy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::RenderAssetUsages;
    use bevy::camera::primitives::MeshAabb;

    fn plane() -> Mesh {
        Plane3d::default().mesh().size(2.0, 2.0).build()
    }

    #[test]
    fn a_plane_gets_dense_and_keeps_its_attributes() {
        let source = plane().with_generated_tangents().expect("tangents");
        let copy = subdivided(&source, 0.1, 0.25).expect("readable").expect("subdivided");
        let positions = copy.attribute(Mesh::ATTRIBUTE_POSITION).expect("positions").len();
        assert!(copy.indices().expect("indices").len() / 3 > 500);
        for attribute in [Mesh::ATTRIBUTE_NORMAL, Mesh::ATTRIBUTE_UV_0, Mesh::ATTRIBUTE_TANGENT] {
            assert_eq!(copy.attribute(attribute.clone()).map(VertexAttributeValues::len), Some(positions), "{}", attribute.name);
        }
        // The bounds grow by the margin: the displaced vertices are not culled.
        let aabb = copy.get_aabb().expect("bounds");
        assert!((aabb.half_extents.y - 0.25).abs() < 1e-4, "{aabb:?}");
        // Short edges already: nothing to do.
        assert!(subdivided(&source, 5.0, 0.0).expect("readable").is_none());
    }

    #[test]
    fn meshes_that_cannot_be_blended_are_refused() {
        let lines = Mesh::new(PrimitiveTopology::LineList, RenderAssetUsages::default());
        assert!(subdivided(&lines, 0.1, 0.0).is_err());
        let mut skinned = plane();
        skinned.insert_attribute(Mesh::ATTRIBUTE_JOINT_INDEX, VertexAttributeValues::Uint16x4(vec![[0; 4]; 4]));
        assert!(subdivided(&skinned, 0.1, 0.0).is_err());
    }

    #[test]
    fn the_copy_is_made_once_and_kept() {
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<GraphMaterialAsset>>();
        let source = world.resource_mut::<Assets<Mesh>>().add(plane());
        let material = GraphMaterialAsset {
            base: StandardMaterial::default(),
            extension: super::super::runtime::GraphShader { uses_displacement: true, tessellation_edge: 0.1, ..default() },
        };
        let material = world.resource_mut::<Assets<GraphMaterialAsset>>().add(material);
        let entity = world.spawn((Mesh3d(source.clone()), MeshMaterial3d(material))).id();
        let mut schedule = Schedule::default();
        schedule.add_systems(tessellate_for_displacement);
        schedule.run(&mut world);
        let copy = world.get::<Mesh3d>(entity).expect("mesh").0.clone();
        assert_ne!(copy, source);
        assert_eq!(world.get::<TessellatedMesh>(entity).map(|t| t.source.clone()), Some(source.clone()));
        // Frame after frame the same copy: no new mesh each frame.
        for _ in 0..5 {
            schedule.run(&mut world);
        }
        assert_eq!(world.get::<Mesh3d>(entity).expect("mesh").0, copy);
        assert_eq!(world.resource::<Assets<Mesh>>().len(), 2);
        // Without the material the original comes back.
        world.entity_mut(entity).remove::<MeshMaterial3d<GraphMaterialAsset>>();
        schedule.run(&mut world);
        assert_eq!(world.get::<Mesh3d>(entity).expect("mesh").0, source);
        assert!(world.get::<TessellatedMesh>(entity).is_none());
    }

    #[test]
    fn the_system_initializes() {
        IntoSystem::into_system(tessellate_for_displacement).initialize(&mut World::new());
    }
}
