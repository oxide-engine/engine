//! FBX files become GLB when they come into a project: the game reads glTF
//! only. The GLB is written in glTF's own axes and metres, so the usual import
//! turns it to the engine's axes like any other glTF.
//!
//! The hierarchy of nodes, meshes with their materials (base color, normal,
//! roughness and metallic maps), skins (up to four bones per vertex) and every animation stack,
//! sampled into linear keys.

use anyhow::{Context as _, anyhow, bail};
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
    Ok(Converted { glb: out.finish(roots)?, missing })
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

/// A corner of a triangle: position, normal, uv, and its bones.
#[derive(Clone, Copy)]
struct Vertex {
    values: [f32; 8],
    joints: [u16; 4],
    weights: [f32; 4],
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
    /// Texture file or content → glTF texture.
    texture_of: HashMap<String, usize>,
    /// The textures that could not come along, by file name.
    missing: std::collections::BTreeSet<String>,
}

impl Glb {
    fn mesh(&mut self, index: usize, node: &ufbx::Node, mesh: &ufbx::Mesh, folder: &Path) {
        // A skinned mesh stays in the space its bones were bound in; the
        // others take the offset of their geometry from the node.
        let skin = mesh.skin_deformers.first().filter(|skin| !skin.clusters.is_empty() && skin.clusters.iter().all(|cluster| cluster.bone_node.is_some()));
        let to_node = if skin.is_some() { ufbx::transform_to_matrix(&ufbx::Transform { translation: ufbx::Vec3 { x: 0.0, y: 0.0, z: 0.0 }, rotation: ufbx::Quat { x: 0.0, y: 0.0, z: 0.0, w: 1.0 }, scale: ufbx::Vec3 { x: 1.0, y: 1.0, z: 1.0 } }) } else { node.geometry_to_node };
        let for_normals = ufbx::matrix_for_normals(&to_node);
        let mut corners = vec![0u32; mesh.max_face_triangles * 3];
        let mut primitives = Vec::new();
        for part in mesh.material_parts.iter() {
            let mut vertices: Vec<Vertex> = Vec::new();
            let mut known: HashMap<([u32; 8], u32), u32> = HashMap::new();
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
                    let values = [p.x as f32, p.y as f32, p.z as f32, n[0] as f32, n[1] as f32, n[2] as f32, uv.x as f32, 1.0 - uv.y as f32];
                    let vertex = mesh.vertex_indices.get(corner).copied().unwrap_or(0);
                    let index = *known.entry((values.map(f32::to_bits), vertex)).or_insert_with(|| {
                        let (joints, weights) = skin.map_or(([0; 4], [0.0; 4]), |skin| bones(skin, vertex as usize));
                        vertices.push(Vertex { values, joints, weights });
                        (vertices.len() - 1) as u32
                    });
                    indices.push(index);
                }
            }
            if indices.is_empty() {
                continue;
            }
            let material = mesh.materials.get(part.index as usize).map(|material| self.material(material, folder));
            let mut primitive = json!({ "attributes": self.vertices(&vertices, mesh.vertex_uv.exists, skin.is_some()), "indices": self.indices(&indices) });
            if let Some(material) = material {
                primitive["material"] = json!(material);
            }
            primitives.push(primitive);
        }
        if primitives.is_empty() {
            return;
        }
        self.meshes.push(json!({ "name": node.element.name.as_ref() as &str, "primitives": primitives }));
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
                let times: Vec<f32> = times.iter().map(|t| (t - start).max(0.0) as f32).collect();
                let bytes: Vec<u8> = times.iter().flat_map(|t| t.to_le_bytes()).collect();
                let view = self.view(&bytes, None);
                let low = times.iter().copied().fold(f32::INFINITY, f32::min);
                let high = times.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let input = self.accessor(json!({ "bufferView": view, "componentType": 5126, "count": times.len(), "type": "SCALAR", "min": [low], "max": [high] }));
                let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
                let view = self.view(&bytes, None);
                let output = self.accessor(json!({ "bufferView": view, "componentType": 5126, "count": times.len(), "type": kind }));
                samplers.push(json!({ "input": input, "output": output, "interpolation": "LINEAR" }));
                channels.push(json!({ "sampler": samplers.len() - 1, "target": { "node": target, "path": path } }));
            }
        }
        if channels.is_empty() {
            return;
        }
        // Blender writes "Armature|Walk": the action is the part after the bar.
        let name = name.rsplit('|').next().unwrap_or(name);
        self.animations.push(json!({ "name": name, "channels": channels, "samplers": samplers }));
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

    fn vertices(&mut self, vertices: &[Vertex], uv: bool, skinned: bool) -> Value {
        let mut attributes = serde_json::Map::new();
        let mut columns = vec![("POSITION", 0..3, "VEC3"), ("NORMAL", 3..6, "VEC3")];
        if uv {
            columns.push(("TEXCOORD_0", 6..8, "VEC2"));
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
        let texture = pbr.base_color.texture.as_ref().or(material.fbx.diffuse_color.texture.as_ref());
        if let Some(texture) = texture.and_then(|texture| self.texture(texture, folder)) {
            entry["pbrMetallicRoughness"]["baseColorTexture"] = json!({ "index": texture });
            // The texture carries the color: a tint would darken it twice.
            entry["pbrMetallicRoughness"]["baseColorFactor"] = json!([1.0, 1.0, 1.0, 1.0]);
        }
        let rough = pbr.roughness.texture.as_ref().map(|texture| &**texture);
        let metal = pbr.metalness.texture.as_ref().map(|texture| &**texture);
        if let Some((texture, has_rough, has_metal)) = self.metal_rough(rough, metal, glossy, folder) {
            let pbr = &mut entry["pbrMetallicRoughness"];
            pbr["metallicRoughnessTexture"] = json!({ "index": texture });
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
        self.materials.push(entry);
        let index = self.materials.len() - 1;
        self.material_of.insert(material.element.element_id, index);
        index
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

    /// glTF wants roughness and metallic in one picture (green and blue): the
    /// two maps of the FBX are packed into a PNG. Returns the texture and
    /// which of the two maps it holds.
    fn metal_rough(&mut self, rough: Option<&ufbx::Texture>, metal: Option<&ufbx::Texture>, glossy: bool, folder: &Path) -> Option<(usize, bool, bool)> {
        let key = format!("metal-rough|{}|{}", rough.map_or(0, |t| t.element.element_id + 1), metal.map_or(0, |t| t.element.element_id + 1));
        let load = |texture: Option<&ufbx::Texture>| texture.and_then(|t| picture(t, folder)).and_then(|bytes| image::load_from_memory(&bytes).ok()).map(|image| image.to_luma8());
        let (rough, metal) = (load(rough), load(metal));
        let (width, height) = rough.as_ref().or(metal.as_ref())?.dimensions();
        let (has_rough, has_metal) = (rough.is_some(), metal.is_some());
        if let Some(done) = self.texture_of.get(&key) {
            return Some((*done, has_rough, has_metal));
        }
        let fit = |map: image::GrayImage| {
            if map.dimensions() == (width, height) { map } else { image::imageops::resize(&map, width, height, image::imageops::FilterType::Triangle) }
        };
        let metal = metal.map(fit);
        let mut packed = image::RgbImage::new(width, height);
        for (x, y, pixel) in packed.enumerate_pixels_mut() {
            let roughness = rough.as_ref().map_or(255, |map| {
                let value = map.get_pixel(x, y)[0];
                if glossy { 255 - value } else { value }
            });
            let metallic = metal.as_ref().map_or(255, |map| map.get_pixel(x, y)[0]);
            *pixel = image::Rgb([255, roughness, metallic]);
        }
        let mut png = Vec::new();
        packed.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
        let index = self.image(&png, "image/png");
        self.texture_of.insert(key, index);
        Some((index, has_rough, has_metal))
    }

    fn finish(self, roots: Vec<usize>) -> anyhow::Result<Vec<u8>> {
        let mut doc = json!({
            "asset": { "version": "2.0", "generator": "OxideEngine FBX import" },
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
        crate::axes::write_glb(&doc, &self.bin)
    }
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
        use oxide_axes::glam::{Mat4, Vec3};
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
        crate::axes::convert(&mut doc, crate::axes::glb_bin(&glb), &|uri| bail!("{uri}")).unwrap();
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
}
