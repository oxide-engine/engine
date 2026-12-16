//! FBX files become GLB when they come into a project: the game reads glTF
//! only. The GLB is written in glTF's own axes and metres, so the usual import
//! turns it to the engine's axes like any other glTF.
//!
//! Static meshes with their materials and base color textures. Skeletons and
//! animations are not converted yet: a skinned mesh comes in its bind pose.

use anyhow::{Context as _, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

/// The GLB of the FBX file at `path`.
pub fn to_glb(path: &Path) -> anyhow::Result<Vec<u8>> {
    let opts = ufbx::LoadOpts {
        target_axes: ufbx::CoordinateAxes::right_handed_y_up(),
        target_unit_meters: 1.0,
        space_conversion: ufbx::SpaceConversion::ModifyGeometry,
        geometry_transform_handling: ufbx::GeometryTransformHandling::ModifyGeometry,
        generate_missing_normals: true,
        ..Default::default()
    };
    let name = path.to_str().context("the path of the FBX file is not valid text")?;
    let scene = ufbx::load_file(name, opts).map_err(|error| anyhow!("{} is not a readable FBX file: {}", path.display(), error.description))?;
    let folder = path.parent().unwrap_or(Path::new("."));
    let mut out = Glb::default();
    for node in scene.nodes.iter() {
        let Some(mesh) = node.mesh.as_ref() else { continue };
        out.mesh(node, mesh, folder);
    }
    if out.nodes.is_empty() {
        bail!("{} has no meshes", path.display());
    }
    out.finish()
}

#[derive(Default)]
struct Glb {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    meshes: Vec<Value>,
    nodes: Vec<Value>,
    materials: Vec<Value>,
    images: Vec<Value>,
    /// FBX material → glTF material.
    material_of: HashMap<u32, usize>,
    /// Texture file or content → glTF texture.
    texture_of: HashMap<String, usize>,
}

impl Glb {
    fn mesh(&mut self, node: &ufbx::Node, mesh: &ufbx::Mesh, folder: &Path) {
        let to_world = node.geometry_to_world;
        let for_normals = ufbx::matrix_for_normals(&to_world);
        // A mirrored node turns its triangles inside out.
        let mirrored = ufbx::matrix_determinant(&to_world) < 0.0;
        let mut corners = vec![0u32; mesh.max_face_triangles * 3];
        let mut primitives = Vec::new();
        for part in mesh.material_parts.iter() {
            let mut vertices: Vec<[f32; 8]> = Vec::new();
            let mut known: HashMap<[u32; 8], u32> = HashMap::new();
            let mut indices: Vec<u32> = Vec::new();
            for &face in part.face_indices.iter() {
                let Some(face) = mesh.faces.get(face as usize).copied() else { continue };
                let triangles = mesh.triangulate_face(&mut corners, face) as usize;
                for triangle in corners[..triangles * 3].chunks_exact(3) {
                    let order = if mirrored { [triangle[0], triangle[2], triangle[1]] } else { [triangle[0], triangle[1], triangle[2]] };
                    for corner in order {
                        let corner = corner as usize;
                        let p = ufbx::transform_position(&to_world, mesh.vertex_position[corner]);
                        let n = if mesh.vertex_normal.exists {
                            let n = ufbx::transform_direction(&for_normals, mesh.vertex_normal[corner]);
                            let length = (n.x * n.x + n.y * n.y + n.z * n.z).sqrt();
                            if length > 0.0 { [n.x / length, n.y / length, n.z / length] } else { [0.0, 1.0, 0.0] }
                        } else {
                            [0.0, 1.0, 0.0]
                        };
                        // FBX counts v from the bottom of the picture, glTF from the top.
                        let uv = if mesh.vertex_uv.exists { mesh.vertex_uv[corner] } else { ufbx::Vec2 { x: 0.0, y: 0.0 } };
                        let vertex = [p.x as f32, p.y as f32, p.z as f32, n[0] as f32, n[1] as f32, n[2] as f32, uv.x as f32, 1.0 - uv.y as f32];
                        let key = vertex.map(f32::to_bits);
                        let index = *known.entry(key).or_insert_with(|| {
                            vertices.push(vertex);
                            (vertices.len() - 1) as u32
                        });
                        indices.push(index);
                    }
                }
            }
            if indices.is_empty() {
                continue;
            }
            let material = mesh.materials.get(part.index as usize).map(|material| self.material(material, folder));
            let mut primitive = json!({ "attributes": self.vertices(&vertices, mesh.vertex_uv.exists), "indices": self.indices(&indices) });
            if let Some(material) = material {
                primitive["material"] = json!(material);
            }
            primitives.push(primitive);
        }
        if primitives.is_empty() {
            return;
        }
        self.meshes.push(json!({ "name": node.element.name.as_ref() as &str, "primitives": primitives }));
        self.nodes.push(json!({ "name": node.element.name.as_ref() as &str, "mesh": self.meshes.len() - 1 }));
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

    fn vertices(&mut self, vertices: &[[f32; 8]], uv: bool) -> Value {
        let mut attributes = serde_json::Map::new();
        let columns: &[(&str, std::ops::Range<usize>, &str)] =
            if uv { &[("POSITION", 0..3, "VEC3"), ("NORMAL", 3..6, "VEC3"), ("TEXCOORD_0", 6..8, "VEC2")] } else { &[("POSITION", 0..3, "VEC3"), ("NORMAL", 3..6, "VEC3")] };
        for (name, range, kind) in columns {
            let bytes: Vec<u8> = vertices.iter().flat_map(|vertex| vertex[range.clone()].iter().flat_map(|value| value.to_le_bytes())).collect();
            let view = self.view(&bytes, Some(34962));
            let mut accessor = json!({ "bufferView": view, "componentType": 5126, "count": vertices.len(), "type": kind });
            if *name == "POSITION" {
                let mut low = [f32::INFINITY; 3];
                let mut high = [f32::NEG_INFINITY; 3];
                for vertex in vertices {
                    for axis in 0..3 {
                        low[axis] = low[axis].min(vertex[axis]);
                        high[axis] = high[axis].max(vertex[axis]);
                    }
                }
                accessor["min"] = json!(low);
                accessor["max"] = json!(high);
            }
            attributes.insert((*name).to_owned(), json!(self.accessor(accessor)));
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
        let roughness = if pbr.roughness.has_value { pbr.roughness.value_vec4.x.clamp(0.0, 1.0) } else { 0.5 };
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
        let bytes = picture(texture, folder)?;
        let mime = if bytes.starts_with(b"\x89PNG") {
            "image/png"
        } else if bytes.starts_with(&[0xFF, 0xD8]) {
            "image/jpeg"
        } else {
            return None;
        };
        let view = self.view(&bytes, None);
        self.images.push(json!({ "bufferView": view, "mimeType": mime }));
        let index = self.images.len() - 1;
        self.texture_of.insert(key, index);
        Some(index)
    }

    fn finish(self) -> anyhow::Result<Vec<u8>> {
        let mut doc = json!({
            "asset": { "version": "2.0", "generator": "OxideEngine FBX import" },
            "scene": 0,
            "scenes": [{ "nodes": (0..self.nodes.len()).collect::<Vec<_>>() }],
            "nodes": self.nodes,
            "meshes": self.meshes,
            "accessors": self.accessors,
            "bufferViews": self.views,
            "buffers": [{ "byteLength": self.bin.len().next_multiple_of(4) }],
        });
        if !self.materials.is_empty() {
            doc["materials"] = json!(self.materials);
        }
        if !self.images.is_empty() {
            doc["textures"] = json!((0..self.images.len()).map(|source| json!({ "source": source })).collect::<Vec<_>>());
            doc["images"] = json!(self.images);
        }
        crate::axes::write_glb(&doc, &self.bin)
    }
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
        let glb = to_glb(&file).unwrap();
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
}
