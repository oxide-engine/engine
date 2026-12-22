//! FBX files become GLB when they come into a project: the game reads glTF
//! only. The GLB is written in glTF's own axes and metres, so the usual import
//! turns it to the engine's axes like any other glTF.
//!
//! The hierarchy of nodes, meshes with their materials (base color, opacity,
//! normal, roughness, metallic, ambient occlusion and emissive maps), skins (up
//! to four bones per vertex), blend shapes as morph targets, LOD groups and
//! every animation stack, sampled into linear keys.
//!
//! The size, the axes, the collision shapes and the other import settings are
//! not applied here but when the GLB is processed ([`crate::import`]): they can
//! be changed later, when the FBX is no longer there.

use anyhow::{Context as _, anyhow, bail};
use oxide_axes::glam::Vec3;
use oxide_project::ModelAxes;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

/// What [`to_glb`] made.
pub struct Converted {
    pub glb: Vec<u8>,
    /// The textures the FBX names that are not inside it nor next to it
    /// (or are not PNG or JPEG): their materials come without them.
    pub missing: Vec<String>,
}

/// The GLB of the FBX file at `path`.
pub fn to_glb(path: &Path) -> anyhow::Result<Converted> {
    let opts = ufbx::LoadOpts {
        target_axes: ufbx::CoordinateAxes::right_handed_y_up(),
        target_unit_meters: 1.0,
        space_conversion: ufbx::SpaceConversion::ModifyGeometry,
        geometry_transform_handling: ufbx::GeometryTransformHandling::ModifyGeometry,
        generate_missing_normals: true,
        // Blender writes roughness and metallic in properties of its own.
        use_blender_pbr_material: true,
        ..Default::default()
    };
    let name = path.to_str().context("the path of the FBX file is not valid text")?;
    let scene = ufbx::load_file(name, opts).map_err(|error| anyhow!("{} is not a readable FBX file: {}", path.display(), error.description))?;
    let folder = path.parent().unwrap_or(Path::new("."));
    let mut out = Glb::default();

    // Every node but the root, which the conversion leaves as the identity.
    let nodes: Vec<&ufbx::Node> = scene.nodes.iter().map(|node| &**node).filter(|node| !node.is_root).collect();
    for (index, node) in nodes.iter().enumerate() {
        out.node_of.insert(node.element.typed_id, index);
    }
    let mut roots = Vec::new();
    for node in &nodes {
        let t = &node.local_transform;
        let mut entry = json!({
            "name": node.element.name.as_ref() as &str,
            "translation": [t.translation.x, t.translation.y, t.translation.z],
            "rotation": unit([t.rotation.x, t.rotation.y, t.rotation.z, t.rotation.w]),
            "scale": [t.scale.x, t.scale.y, t.scale.z],
        });
        let children: Vec<usize> = node.children.iter().filter_map(|child| out.node_of.get(&child.element.typed_id).copied()).collect();
        if !children.is_empty() {
            entry["children"] = json!(children);
        }
        if let Some(levels) = lod_group(node, &scene) {
            entry["extras"] = json!({ crate::lods::GROUP: levels });
        }
        if node.parent.as_ref().is_none_or(|parent| parent.is_root) {
            roots.push(out.nodes.len());
        }
        out.nodes.push(entry);
    }
    for (index, node) in nodes.iter().enumerate() {
        if let Some(mesh) = node.mesh.as_ref() {
            out.mesh(index, node, mesh, folder);
        }
    }
    if out.meshes.is_empty() && scene.anim_stacks.is_empty() {
        bail!("{} has no meshes and no animations", path.display());
    }
    for stack in scene.anim_stacks.iter() {
        let baked = ufbx::bake_anim(&scene, &stack.anim, ufbx::BakeOpts::default())
            .map_err(|error| anyhow!("{}: the animation {} cannot be read: {}", path.display(), stack.element.name.as_ref() as &str, error.description))?;
        out.animation(stack.element.name.as_ref(), &baked);
    }
    let mut missing: Vec<String> = out.missing.iter().cloned().collect();
    missing.sort();
    use ufbx::CoordinateAxis as Axis;
    let axes = match scene.settings.original_axis_up {
        Axis::PositiveZ | Axis::NegativeZ => ModelAxes::ZUp,
        _ => ModelAxes::YUp,
    };
    Ok(Converted { glb: out.finish(roots, axes)?, missing })
}

/// The levels of an FBX LOD group, as [`crate::lods`] reads them: the distances
/// in metres, or the part of the height of the screen, that each one starts at.
fn lod_group(node: &ufbx::Node, scene: &ufbx::Scene) -> Option<Value> {
    let group = node.all_attribs.iter().find_map(|attribute| ufbx::as_lod_group(attribute))?;
    let values: Vec<f64> = group.lod_levels.iter().map(|level| level.distance).collect();
    if group.relative_distances {
        return Some(json!({ "screen": values.iter().map(|percent| percent / 100.0).collect::<Vec<_>>() }));
    }
    // The distances stay in the units of the file.
    let unit = scene.settings.original_unit_meters;
    Some(json!({ "distances": values.iter().map(|distance| distance * unit).collect::<Vec<_>>() }))
}

/// A quaternion of length one: glTF requires it.
fn unit(q: [f64; 4]) -> [f64; 4] {
    let length = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    if length > 0.0 { q.map(|v| v / length) } else { [0.0, 0.0, 0.0, 1.0] }
}

/// The column-major array glTF wants.
fn matrix(m: &ufbx::Matrix) -> [f32; 16] {
    [m.m00, m.m10, m.m20, 0.0, m.m01, m.m11, m.m21, 0.0, m.m02, m.m12, m.m22, 0.0, m.m03, m.m13, m.m23, 1.0].map(|v| v as f32)
}

/// A corner of a triangle: position, normal, uv, tangent, and its bones.
#[derive(Clone, Copy)]
struct Vertex {
    values: [f32; 12],
    /// The vertex of the FBX mesh it comes from.
    source: u32,
    joints: [u16; 4],
    weights: [f32; 4],
}

/// A blend shape of a mesh: a channel of the FBX with one shape or more, each
/// reached at its own weight.
struct Morph {
    channel: u32,
    name: String,
    weight: f64,
    /// (weight it is reached at, moved positions, moved normals) by vertex.
    shapes: Vec<(f64, Vec<[f32; 3]>, Vec<[f32; 3]>)>,
}

impl Morph {
    /// How much of each shape shows when the channel has this weight.
    fn split(&self, weight: f64) -> Vec<f32> {
        let mut out = vec![0.0; self.shapes.len()];
        let stops: Vec<f64> = std::iter::once(0.0).chain(self.shapes.iter().map(|shape| shape.0)).collect();
        // The two stops around the weight; past the last one it goes on.
        let next = (1..stops.len()).find(|at| stops[*at] > weight).unwrap_or(stops.len() - 1);
        let (low, high) = (stops[next - 1], stops[next]);
        let part = if high != low { (weight - low) / (high - low) } else { 0.0 };
        out[next - 1] = part as f32;
        if next > 1 {
            out[next - 2] = 1.0 - part as f32;
        }
        out
    }
}

/// The blend shapes of a mesh, in the space `to_node` takes them to.
fn morphs(mesh: &ufbx::Mesh, to_node: &ufbx::Matrix, for_normals: &ufbx::Matrix) -> Vec<Morph> {
    let count = mesh.num_vertices;
    let mut out = Vec::new();
    // What the shapes do to the normals, for files that do not say it.
    let base: Vec<Vec3> = (0..count).map(|v| vector(mesh.vertices[v])).collect();
    let mut corners = vec![0u32; mesh.max_face_triangles * 3];
    let mut triangles: Vec<[usize; 3]> = Vec::new();
    let channels = || mesh.blend_deformers.iter().flat_map(|deformer| deformer.channels.iter());
    if channels().next().is_some() {
        for face in mesh.faces.iter() {
            let found = mesh.triangulate_face(&mut corners, *face) as usize;
            triangles.extend(corners[..found * 3].chunks_exact(3).map(|t| [0, 1, 2].map(|i| mesh.vertex_indices[t[i] as usize] as usize)));
        }
    }
    let smooth = |positions: &[Vec3]| {
        let mut normals = vec![Vec3::ZERO; count];
        for t in &triangles {
            let [a, b, c] = t.map(|v| positions[v]);
            let face = (b - a).cross(c - a);
            t.iter().for_each(|v| normals[*v] += face);
        }
        normals.into_iter().map(Vec3::normalize_or_zero).collect::<Vec<_>>()
    };
    let base_normals = smooth(&base);
    for channel in channels() {
        let mut shapes = Vec::new();
        for key in channel.keyframes.iter() {
            let mut moved = vec![Vec3::ZERO; count];
            let mut turned = vec![Vec3::ZERO; count];
            for (at, vertex) in key.shape.offset_vertices.iter().enumerate() {
                let vertex = *vertex as usize;
                if vertex >= count {
                    continue;
                }
                if let Some(offset) = key.shape.position_offsets.get(at) {
                    moved[vertex] = vector(*offset);
                }
                if let Some(offset) = key.shape.normal_offsets.get(at) {
                    turned[vertex] = vector(*offset);
                }
            }
            if turned.iter().all(|offset| offset.length_squared() < 1e-12) {
                let positions: Vec<Vec3> = base.iter().zip(&moved).map(|(p, offset)| p + offset).collect();
                turned = smooth(&positions).into_iter().zip(&base_normals).map(|(new, old)| new - old).collect();
            }
            let there = |matrix: &ufbx::Matrix, v: Vec3| {
                let v = ufbx::transform_direction(matrix, ufbx::Vec3 { x: v.x as f64, y: v.y as f64, z: v.z as f64 });
                [v.x as f32, v.y as f32, v.z as f32]
            };
            shapes.push((key.target_weight, moved.into_iter().map(|v| there(to_node, v)).collect(), turned.into_iter().map(|v| there(for_normals, v)).collect()));
        }
        // Shapes on the negative side of a channel are rare: they are left out.
        shapes.retain(|shape: &(f64, Vec<[f32; 3]>, Vec<[f32; 3]>)| shape.0 > 0.0);
        if shapes.is_empty() {
            continue;
        }
        // Maya writes "blendShape1.Smile".
        let name = channel.element.name.as_ref() as &str;
        let name = name.rsplit('.').next().filter(|name| !name.is_empty()).unwrap_or(name).to_owned();
        out.push(Morph { channel: channel.element.element_id, name, weight: channel.weight, shapes });
    }
    out
}

fn vector(v: ufbx::Vec3) -> Vec3 {
    Vec3::new(v.x as f32, v.y as f32, v.z as f32)
}

#[derive(Default)]
struct Glb {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    meshes: Vec<Value>,
    nodes: Vec<Value>,
    skins: Vec<Value>,
    animations: Vec<Value>,
    materials: Vec<Value>,
    images: Vec<Value>,
    /// FBX node (`typed_id`) → glTF node.
    node_of: HashMap<u32, usize>,
    /// FBX material → glTF material.
    material_of: HashMap<u32, usize>,
    /// glTF node → the blend shapes of its mesh.
    morphs_of: HashMap<usize, Vec<Morph>>,
    /// Texture file or content → glTF texture.
    texture_of: HashMap<String, usize>,
    /// The textures that could not come along, by file name.
    missing: std::collections::BTreeSet<String>,
    /// A material shines more than one: the file says so among its extensions.
    strong_light: bool,
}

impl Glb {
    fn mesh(&mut self, index: usize, node: &ufbx::Node, mesh: &ufbx::Mesh, folder: &Path) {
        // A skinned mesh stays in the space its bones were bound in; the
        // others take the offset of their geometry from the node.
        let skin = mesh.skin_deformers.first().filter(|skin| !skin.clusters.is_empty() && skin.clusters.iter().all(|cluster| cluster.bone_node.is_some()));
        let to_node = if skin.is_some() { ufbx::transform_to_matrix(&ufbx::Transform { translation: ufbx::Vec3 { x: 0.0, y: 0.0, z: 0.0 }, rotation: ufbx::Quat { x: 0.0, y: 0.0, z: 0.0, w: 1.0 }, scale: ufbx::Vec3 { x: 1.0, y: 1.0, z: 1.0 } }) } else { node.geometry_to_node };
        let for_normals = ufbx::matrix_for_normals(&to_node);
        let morphs = morphs(mesh, &to_node, &for_normals);
        // Tangents are kept only with both their vectors: the sign needs them.
        let tangents = mesh.vertex_tangent.exists && mesh.vertex_bitangent.exists && mesh.vertex_uv.exists;
        let mut corners = vec![0u32; mesh.max_face_triangles * 3];
        let mut primitives = Vec::new();
        for part in mesh.material_parts.iter() {
            let mut vertices: Vec<Vertex> = Vec::new();
            let mut known: HashMap<([u32; 12], u32), u32> = HashMap::new();
            let mut indices: Vec<u32> = Vec::new();
            for &face in part.face_indices.iter() {
                let Some(face) = mesh.faces.get(face as usize).copied() else { continue };
                let triangles = mesh.triangulate_face(&mut corners, face) as usize;
                for &corner in &corners[..triangles * 3] {
                    let corner = corner as usize;
                    let p = ufbx::transform_position(&to_node, mesh.vertex_position[corner]);
                    let n = if mesh.vertex_normal.exists {
                        let n = ufbx::transform_direction(&for_normals, mesh.vertex_normal[corner]);
                        let length = (n.x * n.x + n.y * n.y + n.z * n.z).sqrt();
                        if length > 0.0 { [n.x / length, n.y / length, n.z / length] } else { [0.0, 1.0, 0.0] }
                    } else {
                        [0.0, 1.0, 0.0]
                    };
                    // FBX counts v from the bottom of the picture, glTF from the top.
                    let uv = if mesh.vertex_uv.exists { mesh.vertex_uv[corner] } else { ufbx::Vec2 { x: 0.0, y: 0.0 } };
                    let t = if tangents {
                        let t = vector(ufbx::transform_direction(&to_node, mesh.vertex_tangent[corner])).normalize_or_zero();
                        let b = vector(ufbx::transform_direction(&to_node, mesh.vertex_bitangent[corner]));
                        let n = Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32);
                        let t = if t == Vec3::ZERO { n.any_orthonormal_vector() } else { t };
                        t.extend(if n.cross(t).dot(b) < 0.0 { -1.0 } else { 1.0 }).to_array()
                    } else {
                        [0.0; 4]
                    };
                    let values = [p.x as f32, p.y as f32, p.z as f32, n[0] as f32, n[1] as f32, n[2] as f32, uv.x as f32, 1.0 - uv.y as f32, t[0], t[1], t[2], t[3]];
                    let vertex = mesh.vertex_indices.get(corner).copied().unwrap_or(0);
                    let index = *known.entry((values.map(f32::to_bits), vertex)).or_insert_with(|| {
                        let (joints, weights) = skin.map_or(([0; 4], [0.0; 4]), |skin| bones(skin, vertex as usize));
                        vertices.push(Vertex { values, source: vertex, joints, weights });
                        (vertices.len() - 1) as u32
                    });
                    indices.push(index);
                }
            }
            if indices.is_empty() {
                continue;
            }
            let material = mesh.materials.get(part.index as usize).map(|material| self.material(material, folder));
            let mut primitive = json!({ "attributes": self.vertices(&vertices, mesh.vertex_uv.exists, tangents, skin.is_some()), "indices": self.indices(&indices) });
            if let Some(material) = material {
                primitive["material"] = json!(material);
            }
            if !morphs.is_empty() {
                primitive["targets"] = self.targets(&vertices, &morphs);
            }
            primitives.push(primitive);
        }
        if primitives.is_empty() {
            return;
        }
        self.meshes.push(json!({ "name": node.element.name.as_ref() as &str, "primitives": primitives }));
        if !morphs.is_empty() {
            let names: Vec<String> = morphs
                .iter()
                .flat_map(|morph| morph.shapes.iter().enumerate().map(|(at, shape)| if at + 1 == morph.shapes.len() { morph.name.clone() } else { format!("{}_{}", morph.name, (shape.0 * 100.0).round()) }))
                .collect();
            let weights: Vec<f32> = morphs.iter().flat_map(|morph| morph.split(morph.weight)).collect();
            let entry = self.meshes.last_mut().unwrap();
            entry["extras"] = json!({ "targetNames": names });
            entry["weights"] = json!(weights);
            self.morphs_of.insert(index, morphs);
        }
        self.nodes[index]["mesh"] = json!(self.meshes.len() - 1);
        if let Some(skin) = skin {
            let joints: Vec<usize> = skin.clusters.iter().filter_map(|cluster| cluster.bone_node.as_ref()).filter_map(|bone| self.node_of.get(&bone.element.typed_id).copied()).collect();
            if joints.len() == skin.clusters.len() {
                let bytes: Vec<u8> = skin.clusters.iter().flat_map(|cluster| matrix(&cluster.geometry_to_bone)).flat_map(f32::to_le_bytes).collect();
                let view = self.view(&bytes, None);
                let inverse = self.accessor(json!({ "bufferView": view, "componentType": 5126, "count": joints.len(), "type": "MAT4" }));
                self.skins.push(json!({ "name": skin.element.name.as_ref() as &str, "joints": joints, "inverseBindMatrices": inverse }));
                self.nodes[index]["skin"] = json!(self.skins.len() - 1);
            }
        }
    }

    /// Every channel of a baked animation stack that moves.
    fn animation(&mut self, name: &str, baked: &ufbx::BakedAnim) {
        // Keys from zero, whatever frame the stack starts on.
        let start = baked
            .nodes
            .iter()
            .flat_map(|node| node.translation_keys.iter().map(|k| k.time).chain(node.rotation_keys.iter().map(|k| k.time)).chain(node.scale_keys.iter().map(|k| k.time)))
            .chain(baked.elements.iter().flat_map(|element| element.props.iter()).filter(|prop| prop.name.as_ref() as &str == WEIGHT).flat_map(|prop| prop.keys.iter().map(|k| k.time)))
            .fold(f64::INFINITY, f64::min);
        let mut channels = Vec::new();
        let mut samplers = Vec::new();
        for node in baked.nodes.iter() {
            let Some(&target) = self.node_of.get(&node.typed_id) else { continue };
            let tracks: [(&str, bool, Vec<f64>, Vec<f32>, &str); 3] = [
                ("translation", node.constant_translation, node.translation_keys.iter().map(|k| k.time).collect(), node.translation_keys.iter().flat_map(|k| [k.value.x, k.value.y, k.value.z]).map(|v| v as f32).collect(), "VEC3"),
                ("rotation", node.constant_rotation, node.rotation_keys.iter().map(|k| k.time).collect(), node.rotation_keys.iter().flat_map(|k| unit([k.value.x, k.value.y, k.value.z, k.value.w])).map(|v| v as f32).collect(), "VEC4"),
                ("scale", node.constant_scale, node.scale_keys.iter().map(|k| k.time).collect(), node.scale_keys.iter().flat_map(|k| [k.value.x, k.value.y, k.value.z]).map(|v| v as f32).collect(), "VEC3"),
            ];
            for (path, constant, times, values, kind) in tracks {
                if constant || times.is_empty() {
                    continue;
                }
                samplers.push(self.sampler(&times, start, &values, kind));
                channels.push(json!({ "sampler": samplers.len() - 1, "target": { "node": target, "path": path } }));
            }
        }
        // The weights of the blend shapes: one track per mesh with all of them.
        let mut nodes: Vec<usize> = self.morphs_of.keys().copied().collect();
        nodes.sort_unstable();
        for target in nodes {
            let morphs = &self.morphs_of[&target];
            let track = |morph: &Morph| {
                let element = baked.elements.iter().find(|element| element.element_id == morph.channel)?;
                element.props.iter().find(|prop| prop.name.as_ref() as &str == WEIGHT && !prop.constant_value && !prop.keys.is_empty())
            };
            let tracks: Vec<Option<&ufbx::BakedProp>> = morphs.iter().map(track).collect();
            let mut times: Vec<f64> = tracks.iter().flatten().flat_map(|track| track.keys.iter().map(|key| key.time)).collect();
            times.sort_by(f64::total_cmp);
            times.dedup();
            if times.is_empty() {
                continue;
            }
            let mut values = Vec::new();
            for time in &times {
                for (morph, track) in morphs.iter().zip(&tracks) {
                    let weight = track.map_or(morph.weight, |track| sample(&track.keys, *time) / 100.0);
                    values.extend(morph.split(weight));
                }
            }
            samplers.push(self.sampler(&times, start, &values, "SCALAR"));
            channels.push(json!({ "sampler": samplers.len() - 1, "target": { "node": target, "path": "weights" } }));
        }
        if channels.is_empty() {
            return;
        }
        // Blender writes "Armature|Walk": the action is the part after the bar.
        let name = name.rsplit('|').next().unwrap_or(name);
        self.animations.push(json!({ "name": name, "channels": channels, "samplers": samplers }));
    }

    /// A track of an animation: its times, from `start`, and its values.
    fn sampler(&mut self, times: &[f64], start: f64, values: &[f32], kind: &str) -> Value {
        let times: Vec<f32> = times.iter().map(|t| (t - start).max(0.0) as f32).collect();
        let bytes: Vec<u8> = times.iter().flat_map(|t| t.to_le_bytes()).collect();
        let view = self.view(&bytes, None);
        let low = times.iter().copied().fold(f32::INFINITY, f32::min);
        let high = times.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let input = self.accessor(json!({ "bufferView": view, "componentType": 5126, "count": times.len(), "type": "SCALAR", "min": [low], "max": [high] }));
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let view = self.view(&bytes, None);
        let components = match kind {
            "SCALAR" => 1,
            "VEC3" => 3,
            _ => 4,
        };
        let output = self.accessor(json!({ "bufferView": view, "componentType": 5126, "count": values.len() / components, "type": kind }));
        json!({ "input": input, "output": output, "interpolation": "LINEAR" })
    }

    /// The morph targets of a primitive, in the order of the names of its mesh.
    fn targets(&mut self, vertices: &[Vertex], morphs: &[Morph]) -> Value {
        let mut targets = Vec::new();
        for (_, moved, turned) in morphs.iter().flat_map(|morph| &morph.shapes) {
            let mut target = json!({});
            for (name, list) in [("POSITION", moved), ("NORMAL", turned)] {
                let values: Vec<[f32; 3]> = vertices.iter().map(|vertex| list.get(vertex.source as usize).copied().unwrap_or_default()).collect();
                let bytes: Vec<u8> = values.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
                let view = self.view(&bytes, Some(34962));
                let mut accessor = json!({ "bufferView": view, "componentType": 5126, "count": values.len(), "type": "VEC3" });
                if name == "POSITION" {
                    let limits = |pick: fn(f32, f32) -> f32, start: f32| [0, 1, 2].map(|axis| values.iter().map(|v| v[axis]).fold(start, pick));
                    accessor["min"] = json!(limits(f32::min, f32::INFINITY));
                    accessor["max"] = json!(limits(f32::max, f32::NEG_INFINITY));
                }
                target[name] = json!(self.accessor(accessor));
            }
            targets.push(target);
        }
        json!(targets)
    }

    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let mut view = json!({ "buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len() });
        if let Some(target) = target {
            view["target"] = json!(target);
        }
        self.bin.extend_from_slice(bytes);
        self.views.push(view);
        self.views.len() - 1
    }

    fn accessor(&mut self, accessor: Value) -> usize {
        self.accessors.push(accessor);
        self.accessors.len() - 1
    }

    fn vertices(&mut self, vertices: &[Vertex], uv: bool, tangents: bool, skinned: bool) -> Value {
        let mut attributes = serde_json::Map::new();
        let mut columns = vec![("POSITION", 0..3, "VEC3"), ("NORMAL", 3..6, "VEC3")];
        if uv {
            columns.push(("TEXCOORD_0", 6..8, "VEC2"));
        }
        if tangents {
            columns.push(("TANGENT", 8..12, "VEC4"));
        }
        for (name, range, kind) in columns {
            let bytes: Vec<u8> = vertices.iter().flat_map(|vertex| vertex.values[range.clone()].iter().flat_map(|value| value.to_le_bytes())).collect();
            let view = self.view(&bytes, Some(34962));
            let mut accessor = json!({ "bufferView": view, "componentType": 5126, "count": vertices.len(), "type": kind });
            if name == "POSITION" {
                let mut low = [f32::INFINITY; 3];
                let mut high = [f32::NEG_INFINITY; 3];
                for vertex in vertices {
                    for axis in 0..3 {
                        low[axis] = low[axis].min(vertex.values[axis]);
                        high[axis] = high[axis].max(vertex.values[axis]);
                    }
                }
                accessor["min"] = json!(low);
                accessor["max"] = json!(high);
            }
            attributes.insert(name.to_owned(), json!(self.accessor(accessor)));
        }
        if skinned {
            let bytes: Vec<u8> = vertices.iter().flat_map(|vertex| vertex.joints).flat_map(u16::to_le_bytes).collect();
            let view = self.view(&bytes, Some(34962));
            attributes.insert("JOINTS_0".into(), json!(self.accessor(json!({ "bufferView": view, "componentType": 5123, "count": vertices.len(), "type": "VEC4" }))));
            let bytes: Vec<u8> = vertices.iter().flat_map(|vertex| vertex.weights).flat_map(f32::to_le_bytes).collect();
            let view = self.view(&bytes, Some(34962));
            attributes.insert("WEIGHTS_0".into(), json!(self.accessor(json!({ "bufferView": view, "componentType": 5126, "count": vertices.len(), "type": "VEC4" }))));
        }
        Value::Object(attributes)
    }

    fn indices(&mut self, indices: &[u32]) -> usize {
        let bytes: Vec<u8> = indices.iter().flat_map(|index| index.to_le_bytes()).collect();
        let view = self.view(&bytes, Some(34963));
        self.accessor(json!({ "bufferView": view, "componentType": 5125, "count": indices.len(), "type": "SCALAR" }))
    }

    fn material(&mut self, material: &ufbx::Material, folder: &Path) -> usize {
        if let Some(done) = self.material_of.get(&material.element.element_id) {
            return *done;
        }
        let pbr = &material.pbr;
        let color = if pbr.base_color.has_value { pbr.base_color.value_vec4 } else { ufbx::Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 1.0 } };
        let factor = if pbr.base_factor.has_value { pbr.base_factor.value_vec4.x } else { 1.0 };
        // Some materials keep glossiness where roughness would be.
        let glossy = material.features.roughness_as_glossiness.enabled;
        let roughness = if pbr.roughness.has_value {
            let value = pbr.roughness.value_vec4.x.clamp(0.0, 1.0);
            if glossy { 1.0 - value } else { value }
        } else {
            0.5
        };
        let metallic = if pbr.metalness.has_value { pbr.metalness.value_vec4.x.clamp(0.0, 1.0) } else { 0.0 };
        let mut entry = json!({
            "name": material.element.name.as_ref() as &str,
            "pbrMetallicRoughness": {
                "baseColorFactor": [color.x * factor, color.y * factor, color.z * factor, 1.0],
                "roughnessFactor": roughness,
                "metallicFactor": metallic,
            }
        });
        let base = pbr.base_color.texture.as_ref().or(material.fbx.diffuse_color.texture.as_ref()).map(|texture| &**texture);
        let opacity = opacity(material);
        if opacity.map.is_none() && opacity.value < 0.999 {
            entry["pbrMetallicRoughness"]["baseColorFactor"][3] = json!(opacity.value);
            entry["alphaMode"] = json!("BLEND");
        }
        let mut texture = None;
        if let Some(map) = opacity.map
            && let Some((index, mode)) = self.with_opacity(base, map, folder)
        {
            // The picture may be only the opacity: the color stays the one of the material.
            entry["alphaMode"] = json!(mode);
            if base.is_none() {
                entry["pbrMetallicRoughness"]["baseColorTexture"] = json!({ "index": index });
            } else {
                texture = Some(index);
            }
        }
        if let Some(texture) = texture.or_else(|| base.and_then(|texture| self.texture(texture, folder))) {
            entry["pbrMetallicRoughness"]["baseColorTexture"] = json!({ "index": texture });
            // The texture carries the color: a tint would darken it twice.
            let alpha = entry["pbrMetallicRoughness"]["baseColorFactor"][3].take();
            entry["pbrMetallicRoughness"]["baseColorFactor"] = json!([1.0, 1.0, 1.0, alpha]);
        }
        let rough = pbr.roughness.texture.as_ref().map(|texture| &**texture);
        let metal = pbr.metalness.texture.as_ref().map(|texture| &**texture);
        // FBX has no slot of its own for the occlusion: the materials that know
        // about it say it, the others use the ambient color.
        let occlusion = pbr.ambient_occlusion.texture.as_ref().or(material.fbx.ambient_color.texture.as_ref()).map(|texture| &**texture);
        let occlusion = occlusion.filter(|map| base.is_none_or(|base| texture_name(base) != texture_name(map)));
        if let Some((texture, has_rough, has_metal, has_occlusion)) = self.surface(rough, metal, occlusion, glossy, folder) {
            if has_occlusion {
                entry["occlusionTexture"] = json!({ "index": texture });
            }
            let pbr = &mut entry["pbrMetallicRoughness"];
            if has_rough || has_metal {
                pbr["metallicRoughnessTexture"] = json!({ "index": texture });
            }
            // The map carries the value; where there is no map, the channel is
            // white and the factor stays.
            if has_rough {
                pbr["roughnessFactor"] = json!(1.0);
            }
            if has_metal {
                pbr["metallicFactor"] = json!(1.0);
            }
        }
        let normal = pbr.normal_map.texture.as_ref().or(material.fbx.normal_map.texture.as_ref());
        if let Some(texture) = normal.and_then(|texture| self.texture(texture, folder)) {
            entry["normalTexture"] = json!({ "index": texture });
        }
        self.emissive(material, &mut entry, folder);
        self.materials.push(entry);
        let index = self.materials.len() - 1;
        self.material_of.insert(material.element.element_id, index);
        index
    }

    /// The light a material gives off: its color times its strength, and its map.
    fn emissive(&mut self, material: &ufbx::Material, entry: &mut Value, folder: &Path) {
        let (color, factor) = (&material.pbr.emission_color, &material.pbr.emission_factor);
        let map = color.texture.as_ref().or(material.fbx.emission_color.texture.as_ref()).and_then(|texture| self.texture(texture, folder));
        let strength = if factor.has_value { factor.value_vec4.x.max(0.0) } else { 1.0 };
        let mut light = if color.has_value { [color.value_vec4.x, color.value_vec4.y, color.value_vec4.z] } else { [0.0; 3] }.map(|v| v.max(0.0));
        if let Some(map) = map {
            entry["emissiveTexture"] = json!({ "index": map });
            // Next to a map a black color means "not set", not "off".
            if light == [0.0; 3] {
                light = [1.0; 3];
            }
        }
        let light = light.map(|v| v * strength);
        let brightest = light.iter().copied().fold(0.0, f64::max);
        if brightest <= 0.0 {
            return;
        }
        // glTF keeps the color up to one, and what goes past it apart.
        let over = brightest.max(1.0);
        entry["emissiveFactor"] = json!(light.map(|v| v / over));
        if over > 1.0 {
            entry["extensions"]["KHR_materials_emissive_strength"] = json!({ "emissiveStrength": over });
            self.strong_light = true;
        }
    }

    /// The base color with the opacity in its alpha, as glTF wants, and the
    /// alpha mode that suits it: a cut-out when it is nearly all or nothing.
    fn with_opacity(&mut self, base: Option<&ufbx::Texture>, map: &ufbx::Texture, folder: &Path) -> Option<(usize, &'static str)> {
        let load = |texture: &ufbx::Texture| picture(texture, folder).and_then(|bytes| image::load_from_memory(&bytes).ok());
        let Some(opacity) = load(map) else {
            self.missing.insert(texture_name(map));
            return None;
        };
        let same = base.is_some_and(|base| base.element.element_id == map.element.element_id || texture_name(base) == texture_name(map));
        // A picture with something in its alpha means that; a grey one, its values.
        let alpha = opacity.to_rgba8();
        let by_alpha = opacity.color().has_alpha() && alpha.pixels().any(|pixel| pixel[3] < 250);
        if same && !by_alpha {
            return None;
        }
        let value = |pixel: &image::Rgba<u8>| if by_alpha { pixel[3] } else { ((pixel[0] as u32 * 54 + pixel[1] as u32 * 183 + pixel[2] as u32 * 19) >> 8) as u8 };
        let between = alpha.pixels().filter(|pixel| (26..230).contains(&value(pixel))).count();
        let mode = if between * 100 < alpha.pixels().len() * 15 { "MASK" } else { "BLEND" };
        if same {
            return Some((self.texture(map, folder)?, mode));
        }
        let key = format!("opacity|{}|{}", base.map_or(0, |t| t.element.element_id + 1), map.element.element_id);
        if let Some(done) = self.texture_of.get(&key) {
            return Some((*done, mode));
        }
        let mut color = match base.and_then(load) {
            Some(color) => color.to_rgba8(),
            None => image::RgbaImage::from_pixel(alpha.width(), alpha.height(), image::Rgba([255; 4])),
        };
        let mask = image::GrayImage::from_fn(alpha.width(), alpha.height(), |x, y| image::Luma([value(alpha.get_pixel(x, y))]));
        let mask = if mask.dimensions() == color.dimensions() { mask } else { image::imageops::resize(&mask, color.width(), color.height(), image::imageops::FilterType::Triangle) };
        for (x, y, pixel) in color.enumerate_pixels_mut() {
            pixel[3] = mask.get_pixel(x, y)[0];
        }
        let mut png = Vec::new();
        color.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
        let index = self.image(&png, "image/png");
        self.texture_of.insert(key, index);
        Some((index, mode))
    }

    /// The texture of an FBX texture: its embedded picture, or the file it
    /// names next to the FBX. Only PNG and JPEG: what the game reads in a GLB.
    fn texture(&mut self, texture: &ufbx::Texture, folder: &Path) -> Option<usize> {
        let key = format!("{}|{}", texture.absolute_filename.as_ref() as &str, texture.element.element_id);
        if let Some(done) = self.texture_of.get(&key) {
            return Some(*done);
        }
        let Some(bytes) = picture(texture, folder) else {
            self.missing.insert(texture_name(texture));
            return None;
        };
        let mime = if bytes.starts_with(b"\x89PNG") {
            "image/png"
        } else if bytes.starts_with(&[0xFF, 0xD8]) {
            "image/jpeg"
        } else {
            self.missing.insert(format!("{} (only PNG and JPEG)", texture_name(texture)));
            return None;
        };
        let index = self.image(&bytes, mime);
        self.texture_of.insert(key, index);
        Some(index)
    }

    fn image(&mut self, bytes: &[u8], mime: &str) -> usize {
        let view = self.view(bytes, None);
        self.images.push(json!({ "bufferView": view, "mimeType": mime }));
        self.images.len() - 1
    }

    /// glTF wants the ambient occlusion, the roughness and the metallic in one
    /// picture (red, green and blue): the maps of the FBX are packed into a PNG.
    /// Returns the texture and which of roughness, metallic and occlusion it holds.
    fn surface(&mut self, rough: Option<&ufbx::Texture>, metal: Option<&ufbx::Texture>, occlusion: Option<&ufbx::Texture>, glossy: bool, folder: &Path) -> Option<(usize, bool, bool, bool)> {
        let id = |texture: Option<&ufbx::Texture>| texture.map_or(0, |t| t.element.element_id + 1);
        let key = format!("surface|{}|{}|{}", id(rough), id(metal), id(occlusion));
        let mut load = |texture: Option<&ufbx::Texture>| {
            let texture = texture?;
            let map = picture(texture, folder).and_then(|bytes| image::load_from_memory(&bytes).ok()).map(|image| image.to_luma8());
            if map.is_none() {
                self.missing.insert(texture_name(texture));
            }
            map
        };
        let maps = [load(occlusion), load(rough), load(metal)];
        let has = [0, 1, 2].map(|at| maps[at].is_some());
        // The largest map decides the size: none of them loses detail.
        let (width, height) = maps.iter().flatten().map(|map| map.dimensions()).max()?;
        let known = self.texture_of.get(&key).copied();
        let index = match known {
            Some(done) => done,
            None => {
                let maps = maps.map(|map| {
                    map.map(|map| if map.dimensions() == (width, height) { map } else { image::imageops::resize(&map, width, height, image::imageops::FilterType::Triangle) })
                });
                let mut packed = image::RgbImage::new(width, height);
                for (x, y, pixel) in packed.enumerate_pixels_mut() {
                    // Without a map a channel is white, and the factor decides.
                    let value = |at: usize| maps[at].as_ref().map(|map| map.get_pixel(x, y)[0]);
                    let roughness = value(1).map_or(255, |value| if glossy { 255 - value } else { value });
                    *pixel = image::Rgb([value(0).unwrap_or(255), roughness, value(2).unwrap_or(255)]);
                }
                let mut png = Vec::new();
                packed.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
                let index = self.image(&png, "image/png");
                self.texture_of.insert(key, index);
                index
            }
        };
        Some((index, has[1], has[2], has[0]))
    }

    fn finish(self, roots: Vec<usize>, axes: ModelAxes) -> anyhow::Result<Vec<u8>> {
        let mut doc = json!({
            "asset": { "version": "2.0", "generator": "OxideEngine FBX import", "extras": { crate::axes::SOURCE_AXES: axes.key() } },
            "scene": 0,
            "scenes": [{ "nodes": roots }],
            "nodes": self.nodes,
            "accessors": self.accessors,
            "bufferViews": self.views,
            "buffers": [{ "byteLength": self.bin.len().next_multiple_of(4) }],
        });
        for (key, list) in [("meshes", self.meshes), ("skins", self.skins), ("animations", self.animations), ("materials", self.materials)] {
            if !list.is_empty() {
                doc[key] = json!(list);
            }
        }
        if !self.images.is_empty() {
            doc["textures"] = json!((0..self.images.len()).map(|source| json!({ "source": source })).collect::<Vec<_>>());
            doc["images"] = json!(self.images);
        }
        if self.strong_light {
            doc["extensionsUsed"] = json!(["KHR_materials_emissive_strength"]);
        }
        crate::axes::write_glb(&doc, &self.bin)
    }
}

/// The property of a blend channel that holds its weight, in percent.
const WEIGHT: &str = "DeformPercent";

/// The value of a baked track at `time`.
fn sample(keys: &[ufbx::BakedVec3], time: f64) -> f64 {
    let after = keys.partition_point(|key| key.time <= time);
    match (after.checked_sub(1).map(|at| &keys[at]), keys.get(after)) {
        (Some(before), Some(next)) if next.time > before.time => {
            before.value.x + (next.value.x - before.value.x) * (time - before.time) / (next.time - before.time)
        }
        (Some(key), _) | (None, Some(key)) => key.value.x,
        (None, None) => 0.0,
    }
}

struct Opacity<'a> {
    value: f64,
    map: Option<&'a ufbx::Texture>,
}

/// How opaque a material is. The formats and the programs say it in many ways;
/// a map is white where the material is solid, as Unreal reads it.
fn opacity(material: &ufbx::Material) -> Opacity<'_> {
    let (pbr, fbx) = (&material.pbr, &material.fbx);
    let map = [&pbr.opacity, &fbx.transparency_color, &fbx.transparency_factor].into_iter().find_map(|map| map.texture.as_ref()).map(|texture| &**texture);
    let own = ufbx::find_prop(&material.element.props, "Opacity").map(|prop| prop.value_vec4.x);
    let value = if pbr.opacity.has_value {
        pbr.opacity.value_vec4.x
    } else if let Some(own) = own {
        own
    } else if fbx.transparency_factor.has_value {
        let color = &fbx.transparency_color;
        let color = if color.has_value { (color.value_vec4.x + color.value_vec4.y + color.value_vec4.z) / 3.0 } else { 1.0 };
        1.0 - fbx.transparency_factor.value_vec4.x * color
    } else {
        1.0
    };
    // Several programs write "all transparent" for solid materials.
    Opacity { value: if value <= 0.001 { 1.0 } else { value.min(1.0) }, map }
}

/// The four strongest bones of a vertex, with weights that add up to one.
fn bones(skin: &ufbx::SkinDeformer, vertex: usize) -> ([u16; 4], [f32; 4]) {
    let Some(entry) = skin.vertices.get(vertex) else { return ([0; 4], [1.0, 0.0, 0.0, 0.0]) };
    let begin = entry.weight_begin as usize;
    let mut weights: Vec<(u32, f64)> = skin.weights.get(begin..begin + entry.num_weights as usize).unwrap_or(&[]).iter().map(|w| (w.cluster_index, w.weight)).collect();
    weights.sort_by(|a, b| b.1.total_cmp(&a.1));
    weights.truncate(4);
    let total: f64 = weights.iter().map(|w| w.1).sum();
    if total <= 0.0 {
        return ([0; 4], [1.0, 0.0, 0.0, 0.0]);
    }
    let mut joints = [0u16; 4];
    let mut out = [0f32; 4];
    for (slot, (cluster, weight)) in weights.into_iter().enumerate() {
        joints[slot] = cluster as u16;
        out[slot] = (weight / total) as f32;
    }
    (joints, out)
}

/// The file name a texture goes by, for the messages.
fn texture_name(texture: &ufbx::Texture) -> String {
    let names = [texture.relative_filename.as_ref() as &str, texture.absolute_filename.as_ref(), texture.filename.as_ref(), texture.element.name.as_ref()];
    let name = names.into_iter().find(|name| !name.is_empty()).unwrap_or("?").replace('\\', "/");
    name.rsplit('/').next().unwrap_or(&name).to_owned()
}

fn picture(texture: &ufbx::Texture, folder: &Path) -> Option<Vec<u8>> {
    if !texture.content.is_empty() {
        return Some(texture.content.to_vec());
    }
    if let Some(video) = texture.video.as_ref().filter(|video| !video.content.is_empty()) {
        return Some(video.content.to_vec());
    }
    let named = |name: &str| -> Option<Vec<u8>> {
        if name.is_empty() {
            return None;
        }
        let name = name.replace('\\', "/");
        let file = Path::new(&name);
        let base = file.file_name().map(|base| folder.join(base));
        [Some(file.to_path_buf()), Some(folder.join(file)), base].into_iter().flatten().find_map(|path| std::fs::read(path).ok())
    };
    named(texture.absolute_filename.as_ref()).or_else(|| named(texture.relative_filename.as_ref())).or_else(|| named(texture.filename.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cube in ASCII FBX, 10 units on a side in centimetres, Y up.
    const CUBE: &str = r#"; FBX 7.4.0 project file
FBXHeaderExtension:  {
	FBXHeaderVersion: 1003
	FBXVersion: 7400
}
GlobalSettings:  {
	Version: 1000
	Properties70:  {
		P: "UpAxis", "int", "Integer", "",1
		P: "UpAxisSign", "int", "Integer", "",1
		P: "FrontAxis", "int", "Integer", "",2
		P: "FrontAxisSign", "int", "Integer", "",1
		P: "CoordAxis", "int", "Integer", "",0
		P: "CoordAxisSign", "int", "Integer", "",1
		P: "UnitScaleFactor", "double", "Number", "",1
	}
}
Objects:  {
	Geometry: 100, "Geometry::Cube", "Mesh" {
		Vertices: *24 {
			a: -5,-5,5,5,-5,5,-5,5,5,5,5,5,-5,5,-5,5,5,-5,-5,-5,-5,5,-5,-5
		}
		PolygonVertexIndex: *24 {
			a: 0,1,3,-3,2,3,5,-5,4,5,7,-7,6,7,1,-1,1,7,5,-4,6,0,2,-5
		}
		GeometryVersion: 124
	}
	Model: 200, "Model::Cube", "Mesh" {
		Version: 232
	}
	Material: 300, "Material::Bark", "" {
		Version: 102
		ShadingModel: "lambert"
		Properties70:  {
			P: "DiffuseColor", "Color", "", "A",0.5,0.25,0.125
		}
	}
}
Connections:  {
	C: "OO",200,0
	C: "OO",100,200
	C: "OO",300,200
}
"#;

    #[test]
    fn a_cube_comes_in_metres_with_its_material() {
        let dir = std::env::temp_dir().join(format!("oxide-fbx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("cube.fbx");
        std::fs::write(&file, CUBE).unwrap();
        let glb = to_glb(&file).unwrap().glb;
        std::fs::remove_dir_all(&dir).ok();
        let gltf = gltf::Gltf::from_slice(&glb).unwrap();
        let mesh = gltf.meshes().next().unwrap();
        let primitive = mesh.primitives().next().unwrap();
        assert_eq!(primitive.indices().unwrap().count(), 36, "6 quads, 12 triangles");
        let bounds = primitive.bounding_box();
        assert!((bounds.max[1] - 0.05).abs() < 1e-4, "5 cm is 0.05 m: {bounds:?}");
        let color = primitive.material().pbr_metallic_roughness().base_color_factor();
        assert!((color[0] - 0.5).abs() < 1e-3 && (color[2] - 0.125).abs() < 1e-3, "{color:?}");
    }

    #[test]
    fn a_skinned_arm_keeps_its_bones_and_its_animation() {
        // Two bones, a cylinder bound to them, the upper bone bending 90°.
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/bend.fbx");
        let glb = to_glb(&file).unwrap().glb;
        let gltf = gltf::Gltf::from_slice(&glb).unwrap();
        let skin = gltf.skins().next().expect("a skin");
        let joints: Vec<_> = skin.joints().map(|joint| joint.name().unwrap_or_default().to_owned()).collect();
        assert_eq!(joints.len(), 2, "{joints:?}");
        let mesh = gltf.meshes().next().unwrap();
        let primitive = mesh.primitives().next().unwrap();
        assert!(primitive.get(&gltf::Semantic::Joints(0)).is_some() && primitive.get(&gltf::Semantic::Weights(0)).is_some());
        // In the bind pose every bone puts the vertices in the same place:
        // the world matrix of a bone times its inverse bind matrix.
        use oxide_axes::glam::Mat4;
        let nodes: Vec<_> = gltf.nodes().collect();
        let world = |mut index: usize| {
            let mut matrix = Mat4::IDENTITY;
            loop {
                matrix = Mat4::from_cols_array_2d(&nodes[index].transform().matrix()) * matrix;
                match nodes.iter().position(|parent| parent.children().any(|child| child.index() == index)) {
                    Some(parent) => index = parent,
                    None => return matrix,
                }
            }
        };
        let bin = crate::axes::glb_bin(&glb).unwrap();
        let accessor = skin.inverse_bind_matrices().unwrap();
        let at = accessor.view().unwrap().offset() + accessor.offset();
        let inverse: Vec<f32> = bin[at..at + 64].chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        let joint = skin.joints().next().unwrap().index();
        let to_world = world(joint) * Mat4::from_cols_slice(&inverse);
        let bounds = primitive.bounding_box();
        let (low, high) = (to_world.transform_point3(Vec3::from(bounds.min)), to_world.transform_point3(Vec3::from(bounds.max)));
        let height = (high - low).abs().max_element();
        assert!((height - 2.0).abs() < 0.01, "a 2 m arm: {low} {high}");
        let animation = gltf.animations().next().expect("an animation");
        assert_eq!(animation.name(), Some("Bend"));
        assert!(animation.channels().any(|channel| channel.target().property() == gltf::animation::Property::Rotation));
        // The import turns it to the engine's axes without complaint.
        let mut doc: Value = serde_json::from_slice(&glb[20..20 + u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize]).unwrap();
        crate::axes::convert(&mut doc, crate::axes::glb_bin(&glb), Default::default(), &|uri| bail!("{uri}")).unwrap();
    }

    #[test]
    fn normal_roughness_and_metallic_maps_come_along() {
        // A panel made by Blender: color, roughness 0.25, metallic 1 and a
        // flat normal map, embedded.
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/textured.fbx");
        let glb = to_glb(&file).unwrap().glb;
        let gltf = gltf::Gltf::from_slice(&glb).unwrap();
        let material = gltf.materials().find(|m| m.name() == Some("Metal")).expect("the material");
        assert!(material.normal_texture().is_some(), "normal map");
        let pbr = material.pbr_metallic_roughness();
        assert!(pbr.base_color_texture().is_some(), "color map");
        let packed = pbr.metallic_roughness_texture().expect("roughness and metallic map");
        assert_eq!((pbr.roughness_factor(), pbr.metallic_factor()), (1.0, 1.0));
        // Green is the roughness, blue the metallic.
        let gltf::image::Source::View { view, .. } = packed.texture().source().source() else { panic!("an embedded picture") };
        let bin = crate::axes::glb_bin(&glb).unwrap();
        let picture = image::load_from_memory(&bin[view.offset()..view.offset() + view.length()]).unwrap().to_rgb8();
        let pixel = picture.get_pixel(0, 0);
        assert!((pixel[1] as i32 - 64).abs() <= 2 && pixel[2] == 255, "{pixel:?}");
    }
    /// Numbers of an accessor of a GLB, one array per element.
    fn floats(glb: &[u8], accessor: &gltf::Accessor, width: usize) -> Vec<Vec<f32>> {
        let bin = crate::axes::glb_bin(glb).unwrap();
        let start = accessor.view().unwrap().offset() + accessor.offset();
        let values: Vec<f32> = bin[start..start + accessor.count() * width * 4].chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        values.chunks(width).map(<[f32]>::to_vec).collect()
    }

    #[test]
    fn blend_shapes_come_in_with_their_animation() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/face.fbx");
        let glb = to_glb(&file).unwrap().glb;
        let gltf = gltf::Gltf::from_slice(&glb).unwrap();
        let node = gltf.nodes().find(|node| node.name() == Some("Head_LOD0")).expect("the head");
        let mesh = node.mesh().unwrap();
        let names = mesh.extras().as_ref().map(|extras| extras.get().to_owned()).unwrap_or_default();
        assert!(names.contains("\"Smile\"") && names.contains("\"Blink\""), "{names}");
        let primitive = mesh.primitives().next().unwrap();
        let targets: Vec<_> = primitive.morph_targets().collect();
        assert_eq!(targets.len(), 2);
        // Whatever the scale of the node, the shapes move a quarter and half a
        // metre away in the world.
        let scale = node.transform().decomposed().2[0];
        let farthest = |index: usize| {
            let positions = targets[index].positions().expect("moved positions");
            floats(&glb, &positions, 3).iter().map(|v| Vec3::from_slice(v).length() * scale).fold(0.0, f32::max)
        };
        let smile = usize::from(names.find("Smile") > names.find("Blink"));
        assert!((farthest(smile) - 0.25).abs() < 1e-3 && (farthest(1 - smile) - 0.5).abs() < 1e-3, "{} {}", farthest(0), farthest(1));
        assert!((mesh.weights().unwrap()[smile] - 0.25).abs() < 1e-4, "{:?}", mesh.weights());

        let channel = gltf
            .animations()
            .flat_map(|animation| animation.channels().collect::<Vec<_>>())
            .find(|channel| channel.target().property() == gltf::animation::Property::MorphTargetWeights)
            .expect("the animation of the weights");
        assert_eq!(channel.target().node().index(), node.index());
        // One number per shape and key, as glTF wants.
        let weights = floats(&glb, &channel.sampler().output(), 1).concat();
        let weights: Vec<&[f32]> = weights.chunks(2).collect();
        assert_eq!(weights.len(), channel.sampler().input().count());
        let (first, last) = (weights[0], weights[weights.len() - 1]);
        assert!(first[1 - smile].abs() < 1e-3 && (last[1 - smile] - 1.0).abs() < 1e-3, "{first:?} {last:?}");
        assert!((last[smile] - 0.25).abs() < 1e-3, "the shape that is not animated keeps its weight: {last:?}");
    }

    #[test]
    fn a_material_glows_and_has_holes() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/face.fbx");
        let glb = to_glb(&file).unwrap().glb;
        let gltf = gltf::Gltf::from_slice(&glb).unwrap();
        let material = gltf.materials().find(|m| m.name() == Some("Skin")).expect("the material");
        assert!(material.emissive_texture().is_some());
        assert_eq!(material.emissive_factor(), [1.0; 3]);
        assert!((material.emissive_strength().unwrap_or(1.0) - 2.0).abs() < 1e-3, "{:?}", material.emissive_strength());
        // The picture of the opacity is in the alpha of the base color.
        assert_eq!(material.alpha_mode(), gltf::material::AlphaMode::Mask);
        let color = material.pbr_metallic_roughness().base_color_texture().expect("a base color");
        let gltf::image::Source::View { view, .. } = color.texture().source().source() else { panic!("an embedded picture") };
        let bin = crate::axes::glb_bin(&glb).unwrap();
        let picture = image::load_from_memory(&bin[view.offset()..view.offset() + view.length()]).unwrap().to_rgba8();
        assert_eq!((picture.get_pixel(0, 0)[3], picture.get_pixel(7, 0)[3]), (255, 0));
    }

    /// Two cubes under a LOD group that changes at 10 metres (1000 of its
    /// units) and ends at 40, and an occlusion map in the slot of the ambient color.
    fn with_levels(image: &str) -> String {
        let model = |id: u32, name: &str, class: &str| format!("Model: {id}, \"Model::{name}\", \"{class}\" {{\n\t\tVersion: 232\n\t}}\n\t");
        let nodes = [model(201, "Near", "Mesh"), model(202, "Far", "Mesh"), model(210, "Crate", "LodGroup")].concat();
        let extra = format!(
            r#"NodeAttribute: 211, "NodeAttribute::", "LodGroup" {{
		Properties70:  {{
			P: "MinMaxDistance", "bool", "", "",0
			P: "ThresholdsUsedAsPercentage", "bool", "", "",0
			P: "Thresholds", "Compound", "", ""
			P: "Thresholds|Level0", "Distance", "", "",1000, "cm"
			P: "Thresholds|Level1", "Distance", "", "",4000, "cm"
		}}
		TypeFlags: "LodGroup"
	}}
	Texture: 400, "Texture::ao", "" {{
		Type: "TextureVideoClip"
		Version: 202
		TextureName: "Texture::ao"
		FileName: "{image}"
		RelativeFilename: "{image}"
	}}
	"#
        );
        let links = "\tC: \"OO\",210,0\n\tC: \"OO\",211,210\n\tC: \"OO\",201,210\n\tC: \"OO\",202,210\n\tC: \"OO\",100,201\n\tC: \"OO\",100,202\n\tC: \"OO\",300,201\n\tC: \"OP\",400,300,\"AmbientColor\"\n";
        CUBE.replace("Model: 200, \"Model::Cube\", \"Mesh\" {\n\t\tVersion: 232\n\t}\n\t", &(nodes + &extra))
            .replace("\tC: \"OO\",200,0\n\tC: \"OO\",100,200\n\tC: \"OO\",300,200\n", links)
    }

    #[test]
    fn a_lod_group_and_an_occlusion_map_come_in() {
        let dir = std::env::temp_dir().join(format!("oxide-fbx-levels-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("crate.fbx");
        std::fs::write(&file, with_levels("ao.png")).unwrap();
        image::GrayImage::from_pixel(4, 4, image::Luma([128])).save(dir.join("ao.png")).unwrap();
        let converted = to_glb(&file).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let glb = converted.glb;
        assert!(converted.missing.is_empty(), "{:?}", converted.missing);
        let mut doc = oxide_project::gltf::parse_document(&glb).unwrap();
        let group = doc["nodes"].as_array().unwrap().iter().find(|node| node["name"] == "Crate").unwrap();
        let distances = &group["extras"][crate::lods::GROUP]["distances"];
        assert!(distances[0].as_f64().unwrap().abs() < 1e-6 && (distances[1].as_f64().unwrap() - 10.0).abs() < 1e-6, "{group}");
        assert_eq!(crate::lods::apply(&mut doc, 1.0, false), 1);

        let gltf = gltf::Gltf::from_slice(&glb).unwrap();
        let material = gltf.materials().find(|m| m.name() == Some("Bark")).unwrap();
        let occlusion = material.occlusion_texture().expect("the occlusion map");
        assert!(material.pbr_metallic_roughness().metallic_roughness_texture().is_none(), "no roughness map in the file");
        let gltf::image::Source::View { view, .. } = occlusion.texture().source().source() else { panic!("an embedded picture") };
        let bin = crate::axes::glb_bin(&glb).unwrap();
        let picture = image::load_from_memory(&bin[view.offset()..view.offset() + view.length()]).unwrap().to_rgb8();
        assert_eq!(picture.get_pixel(0, 0).0, [128, 255, 255]);
    }
}
