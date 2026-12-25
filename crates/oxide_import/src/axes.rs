//! glTF and GLB in the axes of the engine: X forward, Y right, Z up
//! (docs/axes.md). glTF is right-handed with Y up and the front along +Z.
//!
//! The conversion is in the file the game loads, not in a node on top of it:
//! vertices, morph targets, winding of the triangles, joints, bind matrices,
//! animation tracks and nodes all change, so a bone, a socket or a piece of a
//! model has the same axes as the world. Bevy's loader, Facet and the bakes
//! read a file that is already right.
//!
//! The converted data goes to new accessors and everything still in use is
//! packed in one buffer: sources share, interleave and compress their accessors
//! in too many ways to change them in place.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, bail};
use oxide_axes::y_up;
use oxide_axes::glam::{Mat3, Mat4, Quat, Vec3, Vec4};
use oxide_project::{GltfSettings, ModelAxes};
use serde_json::{Value, json};

/// Changes with the conversion: invalidates the processed glTF.
pub const GLTF_PIPELINE_VERSION: u32 = 6;

const FLOAT: u64 = 5126;
const UNSIGNED_INT: u64 = 5125;
const UNSIGNED_SHORT: u64 = 5123;
const SHORT: u64 = 5122;
const UNSIGNED_BYTE: u64 = 5121;
const BYTE: u64 = 5120;

/// What the numbers of an accessor are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Role {
    /// Positions and displacements: they follow the scale of the import.
    Point,
    /// Normals and other vectors that only turn.
    Direction,
    /// Tangents with their sign.
    Tangent,
    Rotation,
    Scale,
    Matrix,
}

/// What the import settings do to the space of a model, on top of the change
/// of axes: it goes into the vertices like the axes do, so nothing in the
/// converted file carries a scale or a turn of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// A turn by right angles, in the axes of the engine.
    turn: Quat,
    turned: Mat3,
    scale: f32,
}

impl Default for Frame {
    fn default() -> Self {
        Self { turn: Quat::IDENTITY, turned: Mat3::IDENTITY, scale: 1.0 }
    }
}

/// The key in `asset.extras` with the axis that was up in the file a GLB was
/// made from (the FBX import writes it).
pub const SOURCE_AXES: &str = "oxide_source_axes";

impl Frame {
    /// The frame the settings ask for `doc`, before its conversion.
    pub fn of(doc: &Value, settings: &GltfSettings) -> Self {
        let scale = settings.scale.filter(|scale| scale.is_finite() && *scale > 0.0).unwrap_or(1.0);
        // The pieces of an assembly keep the axes of their file.
        let assembled = array(&doc["meshes"]).iter().flat_map(|mesh| array(&mesh["primitives"])).any(|p| p.pointer(crate::assembly::PARTS).is_some());
        if assembled {
            return Self { scale, ..Self::default() };
        }
        let declared = doc.pointer(&format!("/asset/extras/{SOURCE_AXES}")).and_then(Value::as_str).and_then(ModelAxes::from_key).unwrap_or(ModelAxes::YUp);
        // The file has already been turned from the axes it declares: this
        // undoes that turn, or does the one that was missing.
        let quarter = std::f32::consts::FRAC_PI_2;
        let up = match (declared, settings.axes.unwrap_or(declared)) {
            (ModelAxes::YUp, ModelAxes::ZUp) => Quat::from_rotation_x(-quarter),
            (ModelAxes::ZUp, ModelAxes::YUp) => Quat::from_rotation_x(quarter),
            _ => Quat::IDENTITY,
        };
        let steps = settings.turn.unwrap_or(0) / 90 % 4;
        let turn = Quat::from_rotation_z(steps as f32 * quarter) * y_up::rotation(up);
        if up == Quat::IDENTITY && steps == 0 {
            return Self { scale, ..Self::default() };
        }
        let exact = Mat3::from_quat(turn).to_cols_array().map(f32::round);
        Self { turn, turned: Mat3::from_cols_array(&exact), scale }
    }

    fn point(&self, v: Vec3) -> Vec3 {
        self.direction(v) * self.scale
    }

    fn direction(&self, v: Vec3) -> Vec3 {
        self.turned * y_up::point(v)
    }

    fn size(&self, v: Vec3) -> Vec3 {
        // A right angle only swaps the axes; a mirror keeps its sign.
        self.turned.abs() * y_up::size(v)
    }

    fn rotation(&self, q: Quat) -> Quat {
        if self.turned == Mat3::IDENTITY { y_up::rotation(q) } else { (self.turn * y_up::rotation(q) * self.turn.inverse()).normalize() }
    }

    fn matrix(&self, m: Mat4) -> Mat4 {
        let turned = Mat4::from_mat3(self.turned);
        let mut out = turned * y_up::matrix(m) * turned.transpose();
        out.w_axis = (out.w_axis.truncate() * self.scale).extend(out.w_axis.w);
        out
    }

    /// The rotation of a camera or a light inside the node it hangs from.
    fn look(&self) -> Quat {
        if self.turned == Mat3::IDENTITY { y_up::LOOK } else { (self.turn * y_up::LOOK).normalize() }
    }
}

/// A glTF with its data in memory.
pub(crate) struct Document<'a> {
    pub(crate) doc: &'a mut Value,
    frame: Frame,
    buffers: Vec<Vec<u8>>,
    /// The converted data, after the buffers of the source.
    added: Vec<u8>,
    converted: HashMap<(usize, Role), usize>,
    /// Triangle lists already turned: (indices, vertices, mode).
    turned: HashMap<(Option<usize>, usize, u64), usize>,
}

/// Converts `doc` and returns its only buffer, which the caller writes and
/// links (`buffers[0]` has no `uri`). `buffer` reads the external buffers; `bin`
/// is the binary chunk of a GLB. `frame` is what the import settings add.
pub fn convert(doc: &mut Value, bin: Option<&[u8]>, frame: Frame, buffer: &dyn Fn(&str) -> anyhow::Result<Vec<u8>>) -> anyhow::Result<Vec<u8>> {
    for name in array(&doc["extensionsRequired"]).iter().filter_map(Value::as_str) {
        if name.contains("draco") || name.contains("meshopt") {
            bail!("{name} is not supported: export the file without compression");
        }
    }
    let buffers = array(&doc["buffers"])
        .iter()
        .enumerate()
        .map(|(index, entry)| match entry["uri"].as_str() {
            Some(uri) if uri.starts_with("data:") => data_uri(uri),
            Some(uri) => buffer(uri),
            None if index == 0 => Ok(bin.context("buffer without data")?.to_vec()),
            None => bail!("buffer {index} without data"),
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let mut document = Document { doc, frame, buffers, added: Vec::new(), converted: HashMap::new(), turned: HashMap::new() };
    document.meshes()?;
    document.skins()?;
    document.animations()?;
    document.nodes()?;
    // KHR_mesh_quantization (gltfpack, glTF-Transform): every attribute it
    // touches is now float, and Bevy's loader refuses a file that requires it.
    for list in ["extensionsRequired", "extensionsUsed"] {
        if let Some(names) = document.doc.get_mut(list).and_then(Value::as_array_mut) {
            names.retain(|name| name.as_str() != Some("KHR_mesh_quantization"));
        }
    }
    document.pack()
}

/// Drops the accessors and buffer views that nothing uses any more and packs
/// the rest in one buffer, which it returns (as [`convert`] does, without
/// converting anything). `bin` is the GLB's binary chunk.
pub fn prune(doc: &mut Value, bin: &[u8]) -> anyhow::Result<Vec<u8>> {
    Document::open(doc, bin).pack()
}

/// The binary chunk of a GLB, if it has one.
pub fn glb_bin(bytes: &[u8]) -> Option<&[u8]> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let mut at = 12;
    while let (Some(length), Some(kind)) = (u32_at(at), u32_at(at + 4)) {
        let data = bytes.get(at + 8..at + 8 + length as usize)?;
        if kind == 0x004E_4942 {
            return Some(data);
        }
        at += 8 + length as usize;
    }
    None
}

/// A GLB with these two chunks.
pub fn write_glb(doc: &Value, bin: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut json = serde_json::to_vec(doc)?;
    json.resize(json.len().next_multiple_of(4), b' ');
    let bin_length = bin.len().next_multiple_of(4);
    let total = 12 + 8 + json.len() + if bin.is_empty() { 0 } else { 8 + bin_length };
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&u32::try_from(total).context("GLB over 4 GB")?.to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json);
    if !bin.is_empty() {
        out.extend_from_slice(&(bin_length as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(bin);
        out.resize(total, 0);
    }
    Ok(out)
}

pub(crate) fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub(crate) fn index(value: &Value) -> Option<usize> {
    value.as_u64().map(|index| index as usize)
}

pub(crate) fn floats<const N: usize>(value: &Value) -> Option<[f32; N]> {
    let values: Vec<f32> = value.as_array()?.iter().map(|v| v.as_f64().unwrap_or(0.0) as f32).collect();
    values.try_into().ok()
}

fn data_uri(uri: &str) -> anyhow::Result<Vec<u8>> {
    let (_, text) = uri.split_once(";base64,").context("data URI that is not base64")?;
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0u32, 0);
    for byte in text.bytes().filter(|byte| !byte.is_ascii_whitespace() && *byte != b'=') {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => bail!("data URI that is not base64"),
        };
        bits = bits << 6 | value as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Ok(out)
}

impl<'a> Document<'a> {
    /// A document with one buffer, `bin`: what the conversion leaves.
    pub(crate) fn open(doc: &'a mut Value, bin: &[u8]) -> Self {
        Self { doc, frame: Frame::default(), buffers: vec![bin.to_vec()], added: Vec::new(), converted: HashMap::new(), turned: HashMap::new() }
    }

    fn meshes(&mut self) -> anyhow::Result<()> {
        for mesh in 0..array(&self.doc["meshes"]).len() {
            for part in 0..array(&self.doc["meshes"][mesh]["primitives"]).len() {
                let mut primitive = self.doc["meshes"][mesh]["primitives"][part].take();
                let vertices = index(&primitive["attributes"]["POSITION"]).and_then(|a| index(&self.doc["accessors"][a]["count"])).unwrap_or(0);
                self.attributes(&mut primitive["attributes"])?;
                if let Some(targets) = primitive.get_mut("targets").and_then(Value::as_array_mut) {
                    for target in targets {
                        for (name, role) in [("POSITION", Role::Point), ("NORMAL", Role::Direction), ("TANGENT", Role::Direction)] {
                            self.replace(target, name, role)?;
                        }
                    }
                }
                let mode = primitive["mode"].as_u64().unwrap_or(4);
                if mode >= 4 {
                    let indices = self.turn(index(&primitive["indices"]), vertices, mode)?;
                    primitive["indices"] = json!(indices);
                    primitive["mode"] = json!(4);
                }
                self.assembly(&mut primitive)?;
                self.doc["meshes"][mesh]["primitives"][part] = primitive;
            }
        }
        Ok(())
    }

    /// The pieces and the places of an assembly (see [`crate::assembly`]).
    fn assembly(&mut self, primitive: &mut Value) -> anyhow::Result<()> {
        let Some(parts) = primitive.pointer_mut(crate::assembly::PARTS).and_then(Value::as_array_mut) else { return Ok(()) };
        for part in parts {
            self.attributes(&mut part["attributes"])?;
            let indices = index(&part["indices"]).context("a part of an assembly without indices")?;
            part["indices"] = json!(self.turn(Some(indices), 0, 4)?);
            for (name, role) in [("TRANSLATION", Role::Point), ("X", Role::Direction), ("Y", Role::Direction), ("Z", Role::Direction), ("LEAN", Role::Direction)] {
                self.replace(&mut part["instances"], name, role)?;
            }
        }
        Ok(())
    }

    fn attributes(&mut self, attributes: &mut Value) -> anyhow::Result<()> {
        self.replace(attributes, "POSITION", Role::Point)?;
        self.replace(attributes, "NORMAL", Role::Direction)?;
        self.replace(attributes, "TANGENT", Role::Tangent)?;
        // Quantized texture coordinates (KHR_mesh_quantization) become float:
        // Bevy reads only float or normalized unsigned ones.
        let names: Vec<String> = attributes.as_object().map(|map| map.keys().filter(|name| name.starts_with("TEXCOORD_")).cloned().collect()).unwrap_or_default();
        for name in names {
            let Some(accessor) = index(&attributes[&name]) else { continue };
            if self.doc["accessors"][accessor]["componentType"].as_u64() != Some(FLOAT) {
                attributes[&name] = json!(self.floats(accessor, 2)?);
            }
        }
        Ok(())
    }

    /// The same values as float, with no change of axes.
    fn floats(&mut self, accessor: usize, components: usize) -> anyhow::Result<usize> {
        let values = self.read(accessor, components)?;
        let kind = if components == 2 { "VEC2" } else { "VEC3" };
        let bytes: Vec<u8> = values.iter().flat_map(|value| value.to_le_bytes()).collect();
        Ok(self.add(json!({ "componentType": FLOAT, "count": values.len() / components, "type": kind }), &bytes))
    }

    fn skins(&mut self) -> anyhow::Result<()> {
        for skin in 0..array(&self.doc["skins"]).len() {
            let mut entry = self.doc["skins"][skin].take();
            self.replace(&mut entry, "inverseBindMatrices", Role::Matrix)?;
            self.doc["skins"][skin] = entry;
        }
        Ok(())
    }

    fn animations(&mut self) -> anyhow::Result<()> {
        for animation in 0..array(&self.doc["animations"]).len() {
            let mut entry = self.doc["animations"][animation].take();
            // A sampler belongs to one path in practice; the first one decides.
            // In order: the same model always gives the same file.
            let mut roles: BTreeMap<usize, Role> = BTreeMap::new();
            for channel in array(&entry["channels"]) {
                let role = match channel["target"]["path"].as_str() {
                    Some("translation") => Role::Point,
                    Some("rotation") => Role::Rotation,
                    Some("scale") => Role::Scale,
                    _ => continue,
                };
                if let Some(sampler) = index(&channel["sampler"]) {
                    roles.entry(sampler).or_insert(role);
                }
            }
            for (sampler, role) in roles {
                if let Some(sampler) = entry["samplers"].get_mut(sampler) {
                    self.replace(sampler, "output", role)?;
                }
            }
            self.doc["animations"][animation] = entry;
        }
        Ok(())
    }

    fn nodes(&mut self) -> anyhow::Result<()> {
        let lights: Vec<bool> = array(&self.doc["extensions"]["KHR_lights_punctual"]["lights"]).iter().map(|light| light["type"] != "point").collect();
        let mut lookers = Vec::new();
        let count = array(&self.doc["nodes"]).len();
        for node in 0..count {
            let mut entry = self.doc["nodes"][node].take();
            if let Some(v) = floats(&entry["translation"]) {
                entry["translation"] = json!(self.frame.point(Vec3::from_array(v)).to_array());
            }
            if let Some(v) = floats(&entry["rotation"]) {
                entry["rotation"] = json!(self.frame.rotation(Quat::from_array(v)).to_array());
            }
            if let Some(v) = floats(&entry["scale"]) {
                entry["scale"] = json!(self.frame.size(Vec3::from_array(v)).to_array());
            }
            if let Some(v) = floats::<16>(&entry["matrix"]) {
                entry["matrix"] = json!(self.frame.matrix(Mat4::from_cols_array(&v)).to_cols_array());
            }
            let instancing = "/extensions/EXT_mesh_gpu_instancing/attributes";
            if let Some(mut attributes) = entry.pointer_mut(instancing).map(Value::take) {
                for (name, role) in [("TRANSLATION", Role::Point), ("ROTATION", Role::Rotation), ("SCALE", Role::Scale)] {
                    self.replace(&mut attributes, name, role)?;
                }
                *entry.pointer_mut(instancing).unwrap() = attributes;
            }
            // A camera or a light looks along its own -Z: it moves to a child
            // that points where the node pointed.
            let mut looker = json!({});
            if let Some(object) = entry.as_object_mut() {
                // Reading a missing key through `IndexMut` leaves a null behind.
                object.retain(|_, value| !value.is_null());
                if let Some(camera) = object.remove("camera") {
                    looker["camera"] = camera;
                }
                let light = object.get("extensions").and_then(|e| e["KHR_lights_punctual"]["light"].as_u64());
                if light.is_some_and(|light| lights.get(light as usize) == Some(&true))
                    && let Some(light) = object.get_mut("extensions").and_then(|e| e.as_object_mut()).and_then(|e| e.remove("KHR_lights_punctual"))
                {
                    looker["extensions"] = json!({ "KHR_lights_punctual": light });
                }
                if looker != json!({}) {
                    let name = object.get("name").and_then(Value::as_str).unwrap_or("Node");
                    looker["name"] = json!(format!("{name} View"));
                    looker["rotation"] = json!(self.frame.look().to_array());
                    let children = object.entry("children").or_insert_with(|| json!([]));
                    children.as_array_mut().context("children of a node")?.push(json!(count + lookers.len()));
                    lookers.push(looker);
                }
            }
            self.doc["nodes"][node] = entry;
        }
        if let Some(nodes) = self.doc.get_mut("nodes").and_then(Value::as_array_mut) {
            nodes.extend(lookers);
        }
        Ok(())
    }

    /// Points `owner[key]` to the converted accessor.
    fn replace(&mut self, owner: &mut Value, key: &str, role: Role) -> anyhow::Result<()> {
        let Some(accessor) = owner.get(key).and_then(index) else { return Ok(()) };
        owner[key] = json!(self.accessor(accessor, role)?);
        Ok(())
    }

    fn accessor(&mut self, accessor: usize, role: Role) -> anyhow::Result<usize> {
        if let Some(done) = self.converted.get(&(accessor, role)) {
            return Ok(*done);
        }
        let (kind, components) = match self.doc["accessors"][accessor]["type"].as_str() {
            Some("VEC3") => ("VEC3", 3),
            Some("VEC4") => ("VEC4", 4),
            Some("MAT4") => ("MAT4", 16),
            other => bail!("accessor {accessor}: unexpected type {other:?}"),
        };
        let mut values = self.read(accessor, components)?;
        let expected = match role {
            Role::Point | Role::Direction | Role::Scale => 3,
            Role::Tangent | Role::Rotation => 4,
            Role::Matrix => 16,
        };
        if components != expected {
            bail!("accessor {accessor}: {kind} is not a {role:?}");
        }
        let frame = self.frame;
        for value in values.chunks_exact_mut(components) {
            match role {
                Role::Point => value.copy_from_slice(&frame.point(Vec3::from_slice(value)).to_array()),
                Role::Direction => value.copy_from_slice(&frame.direction(Vec3::from_slice(value)).to_array()),
                Role::Scale => value.copy_from_slice(&frame.size(Vec3::from_slice(value)).to_array()),
                Role::Tangent => {
                    let tangent = Vec4::from_slice(value);
                    value.copy_from_slice(&frame.direction(tangent.truncate()).extend(-tangent.w).to_array());
                }
                Role::Rotation => value.copy_from_slice(&frame.rotation(Quat::from_slice(value)).to_array()),
                Role::Matrix => value.copy_from_slice(&frame.matrix(Mat4::from_cols_slice(value)).to_cols_array()),
            }
        }
        let mut entry = json!({ "componentType": FLOAT, "count": values.len() / components, "type": kind });
        if role == Role::Point && !values.is_empty() {
            let (low, high) = values.chunks_exact(3).fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), v| (low.min(Vec3::from_slice(v)), high.max(Vec3::from_slice(v))));
            entry["min"] = json!(low.to_array());
            entry["max"] = json!(high.to_array());
        }
        let bytes: Vec<u8> = values.iter().flat_map(|value| value.to_le_bytes()).collect();
        let new = self.add(entry, &bytes);
        self.converted.insert((accessor, role), new);
        Ok(new)
    }

    /// A triangle list wound the other way round.
    fn turn(&mut self, indices: Option<usize>, vertices: usize, mode: u64) -> anyhow::Result<usize> {
        // Without indices the list depends on how many vertices there are.
        let key = (indices, if indices.is_some() { 0 } else { vertices }, mode);
        if let Some(done) = self.turned.get(&key) {
            return Ok(*done);
        }
        let source: Vec<u32> = match indices {
            Some(indices) => self.read_indices(indices)?,
            None => (0..vertices as u32).collect(),
        };
        let mut out = Vec::with_capacity(source.len());
        match mode {
            4 => source.chunks_exact(3).for_each(|t| out.extend([t[0], t[2], t[1]])),
            // In a strip every other triangle is already turned.
            5 => source.windows(3).enumerate().for_each(|(i, t)| out.extend(if i % 2 == 0 { [t[0], t[2], t[1]] } else { [t[0], t[1], t[2]] })),
            6 => source.get(1..).unwrap_or_default().windows(2).for_each(|t| out.extend([source[0], t[1], t[0]])),
            other => bail!("primitive mode {other}"),
        }
        let small = out.iter().all(|index| *index < 0xFFFF);
        let bytes: Vec<u8> = if small { out.iter().flat_map(|i| (*i as u16).to_le_bytes()).collect() } else { out.iter().flat_map(|i| i.to_le_bytes()).collect() };
        let entry = json!({ "componentType": if small { UNSIGNED_SHORT } else { UNSIGNED_INT }, "count": out.len(), "type": "SCALAR" });
        let new = self.add(entry, &bytes);
        self.turned.insert(key, new);
        Ok(new)
    }

    /// A new accessor with its own data.
    pub(crate) fn add(&mut self, mut accessor: Value, bytes: &[u8]) -> usize {
        self.added.resize(self.added.len().next_multiple_of(4), 0);
        let offset = self.added.len();
        self.added.extend_from_slice(bytes);
        // The data in preparation is the buffer after the ones of the source.
        let view = json!({ "buffer": self.buffers.len(), "byteOffset": offset, "byteLength": bytes.len().max(1) });
        if bytes.is_empty() {
            self.added.push(0);
        }
        if !self.doc["bufferViews"].is_array() {
            self.doc["bufferViews"] = json!([]);
        }
        let views = self.doc["bufferViews"].as_array_mut().unwrap();
        views.push(view);
        accessor["bufferView"] = json!(views.len() - 1);
        let accessors = self.doc["accessors"].as_array_mut().expect("a document with accessors");
        accessors.push(accessor);
        accessors.len() - 1
    }

    /// The bytes of a buffer view from `offset`, with its stride.
    fn view(&self, view: &Value, offset: &Value) -> anyhow::Result<(&[u8], Option<usize>)> {
        let view = &self.doc["bufferViews"][index(view).context("accessor without a view")?];
        let buffer = self.buffers.get(index(&view["buffer"]).unwrap_or(0)).context("missing buffer")?;
        let start = index(&view["byteOffset"]).unwrap_or(0);
        let end = start + index(&view["byteLength"]).context("view without a length")?;
        let data = buffer.get(start..end.min(buffer.len())).context("view past the end of the buffer")?;
        Ok((data.get(index(offset).unwrap_or(0)..).context("accessor past the end of the view")?, index(&view["byteStride"])))
    }

    /// All the numbers of an accessor as `f32`: strides, normalized integers and
    /// sparse accessors included.
    pub(crate) fn read(&self, accessor: usize, components: usize) -> anyhow::Result<Vec<f32>> {
        let entry = &self.doc["accessors"][accessor];
        let component = entry["componentType"].as_u64().context("accessor without componentType")?;
        let normalized = entry["normalized"].as_bool().unwrap_or(false);
        let count = index(&entry["count"]).context("accessor without count")?;
        let size = component_size(component)?;
        let element = size * components;
        let copy = |data: &[u8], stride: usize, at: &dyn Fn(usize) -> usize, count: usize, out: &mut [f32]| -> anyhow::Result<()> {
            for i in 0..count {
                let source = data.get(i * stride..i * stride + element).context("accessor past the end of the view")?;
                let target = out.get_mut(at(i) * components..(at(i) + 1) * components).context("sparse index past the end")?;
                for (value, bytes) in target.iter_mut().zip(source.chunks_exact(size)) {
                    *value = number(bytes, component, normalized);
                }
            }
            Ok(())
        };
        let mut out = vec![0.0; count * components];
        if !entry["bufferView"].is_null() {
            let (data, stride) = self.view(&entry["bufferView"], &entry["byteOffset"])?;
            copy(data, stride.unwrap_or(element), &|i| i, count, &mut out)?;
        }
        if let Some(sparse) = entry.get("sparse") {
            let count = index(&sparse["count"]).unwrap_or(0);
            let kind = sparse["indices"]["componentType"].as_u64().context("sparse indices without componentType")?;
            let (data, _) = self.view(&sparse["indices"]["bufferView"], &sparse["indices"]["byteOffset"])?;
            let places = integers(data, None, kind, count)?;
            let (data, _) = self.view(&sparse["values"]["bufferView"], &sparse["values"]["byteOffset"])?;
            copy(data, element, &|i| places[i] as usize, count, &mut out)?;
        }
        Ok(out)
    }

    /// A new accessor with the elements `from` of another, in its own type.
    /// `bounds` gives it the limits the vertices of a mesh must have.
    pub(crate) fn gather(&mut self, accessor: usize, from: &[usize], bounds: bool) -> anyhow::Result<usize> {
        let entry = self.doc["accessors"][accessor].clone();
        let components = match entry["type"].as_str() {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            other => bail!("accessor {accessor}: unexpected type {other:?}"),
        };
        let mut new = json!({ "componentType": entry["componentType"], "count": from.len(), "type": entry["type"] });
        if entry.get("sparse").is_some() {
            // Written out in full, as float.
            let values = self.read(accessor, components)?;
            let bytes: Vec<u8> = from.iter().flat_map(|at| &values[at * components..(at + 1) * components]).flat_map(|v| v.to_le_bytes()).collect();
            new["componentType"] = json!(FLOAT);
            return Ok(self.add(new, &bytes));
        }
        if entry["normalized"] == true {
            new["normalized"] = json!(true);
        }
        let size = component_size(entry["componentType"].as_u64().context("accessor without componentType")?)? * components;
        let (data, stride) = self.view(&entry["bufferView"], &entry["byteOffset"])?;
        let stride = stride.unwrap_or(size);
        // Vertex data starts on four bytes.
        let padded = size.next_multiple_of(4);
        let mut bytes = Vec::with_capacity(from.len() * padded);
        for at in from {
            bytes.extend_from_slice(data.get(at * stride..at * stride + size).context("accessor past the end of the view")?);
            bytes.resize(bytes.len().next_multiple_of(4), 0);
        }
        if bounds {
            let values = self.read(accessor, components)?;
            let (low, high) = from.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), at| {
                let point = Vec3::from_slice(&values[at * 3..at * 3 + 3]);
                (low.min(point), high.max(point))
            });
            new["min"] = json!(low.to_array());
            new["max"] = json!(high.to_array());
        }
        let place = self.add(new, &bytes);
        if padded != size {
            let view = self.doc["accessors"][place]["bufferView"].as_u64().unwrap_or(0) as usize;
            self.doc["bufferViews"][view]["byteStride"] = json!(padded);
        }
        Ok(place)
    }

    pub(crate) fn read_indices(&self, accessor: usize) -> anyhow::Result<Vec<u32>> {
        let entry = &self.doc["accessors"][accessor];
        if !entry["sparse"].is_null() {
            bail!("sparse indices are not supported");
        }
        let (data, stride) = self.view(&entry["bufferView"], &entry["byteOffset"])?;
        integers(data, stride, entry["componentType"].as_u64().unwrap_or(0), index(&entry["count"]).unwrap_or(0))
    }

    /// Everything still in use in one buffer; what is not stays as an empty
    /// entry, so no number in the document changes.
    pub(crate) fn pack(mut self) -> anyhow::Result<Vec<u8>> {
        // What nothing uses any more goes away for real: the loader refuses an
        // accessor without data.
        let mut used = vec![false; array(&self.doc["accessors"]).len()];
        accessor_links(self.doc, &mut |link| mark(&mut used, link));
        let places = keep(&mut self.doc["accessors"], &used);
        accessor_links(self.doc, &mut |link| relink(&places, link));
        for accessor in list(self.doc, "accessors").iter_mut().filter_map(Value::as_object_mut) {
            accessor.retain(|_, value| !value.is_null());
        }

        let mut used = vec![false; array(&self.doc["bufferViews"]).len()];
        view_links(self.doc, &mut |link| mark(&mut used, link));
        let places = keep(&mut self.doc["bufferViews"], &used);
        view_links(self.doc, &mut |link| relink(&places, link));

        self.buffers.push(std::mem::take(&mut self.added));
        let mut out: Vec<u8> = Vec::new();
        for view in self.doc["bufferViews"].as_array_mut().into_iter().flatten() {
            let buffer = self.buffers.get(index(&view["buffer"]).unwrap_or(0)).context("missing buffer")?;
            let start = view.get("byteOffset").and_then(index).unwrap_or(0);
            let end = start + index(&view["byteLength"]).context("view without a length")?;
            let data = buffer.get(start..end).context("view past the end of the buffer")?;
            out.resize(out.len().next_multiple_of(4), 0);
            view["buffer"] = json!(0);
            view["byteOffset"] = json!(out.len());
            out.extend_from_slice(data);
        }
        out.resize(out.len().next_multiple_of(4), 0);
        if let Some(object) = self.doc.as_object_mut() {
            // An empty list is not valid glTF.
            object.retain(|_, value| !value.is_null() && value.as_array().is_none_or(|list| !list.is_empty()));
            if out.is_empty() {
                object.remove("buffers");
            } else {
                object.insert("buffers".into(), json!([{ "byteLength": out.len() }]));
            }
        }
        Ok(out)
    }
}

/// Calls `visit` on every place of the document that names an accessor.
fn accessor_links(doc: &mut Value, visit: &mut dyn FnMut(&mut Value)) {
    fn all(object: Option<&mut Value>, visit: &mut dyn FnMut(&mut Value)) {
        object.and_then(Value::as_object_mut).into_iter().flat_map(|object| object.values_mut()).for_each(visit);
    }
    for mesh in list(doc, "meshes") {
        for primitive in list(mesh, "primitives") {
            all(primitive.get_mut("attributes"), visit);
            list(primitive, "targets").iter_mut().for_each(|target| all(Some(target), visit));
            primitive.get_mut("indices").map(&mut *visit);
            for part in primitive.pointer_mut(crate::assembly::PARTS).and_then(Value::as_array_mut).into_iter().flatten() {
                all(part.get_mut("attributes"), visit);
                all(part.get_mut("instances"), visit);
                part.get_mut("indices").map(&mut *visit);
            }
        }
    }
    for skin in list(doc, "skins") {
        skin.get_mut("inverseBindMatrices").map(&mut *visit);
    }
    for animation in list(doc, "animations") {
        for sampler in list(animation, "samplers") {
            sampler.get_mut("input").map(&mut *visit);
            sampler.get_mut("output").map(&mut *visit);
        }
    }
    for node in list(doc, "nodes") {
        all(node.pointer_mut("/extensions/EXT_mesh_gpu_instancing/attributes"), visit);
    }
}

/// Calls `visit` on every place of the document that names a buffer view.
fn view_links(doc: &mut Value, visit: &mut dyn FnMut(&mut Value)) {
    for accessor in list(doc, "accessors") {
        for link in ["/bufferView", "/sparse/indices/bufferView", "/sparse/values/bufferView"] {
            accessor.pointer_mut(link).map(&mut *visit);
        }
    }
    for image in list(doc, "images") {
        image.get_mut("bufferView").map(&mut *visit);
    }
}

fn list<'a>(value: &'a mut Value, key: &str) -> &'a mut [Value] {
    value.get_mut(key).and_then(Value::as_array_mut).map_or(&mut [], Vec::as_mut_slice)
}

fn mark(used: &mut [bool], link: &Value) {
    if let Some(slot) = index(link).and_then(|at| used.get_mut(at)) {
        *slot = true;
    }
}

/// Leaves the used entries and returns the new place of each one.
fn keep(entries: &mut Value, used: &[bool]) -> Vec<usize> {
    let mut next = 0;
    let places = used.iter().map(|used| { let place = next; next += *used as usize; place }).collect();
    if let Some(entries) = entries.as_array_mut() {
        let mut used = used.iter();
        entries.retain(|_| used.next() == Some(&true));
    }
    places
}

fn relink(places: &[usize], link: &mut Value) {
    if let Some(place) = index(link).and_then(|at| places.get(at)) {
        *link = json!(place);
    }
}

fn component_size(component: u64) -> anyhow::Result<usize> {
    Ok(match component {
        FLOAT | UNSIGNED_INT => 4,
        SHORT | UNSIGNED_SHORT => 2,
        BYTE | UNSIGNED_BYTE => 1,
        other => bail!("componentType {other}"),
    })
}

fn number(bytes: &[u8], component: u64, normalized: bool) -> f32 {
    let (value, scale) = match component {
        FLOAT => return f32::from_le_bytes(bytes.try_into().unwrap()),
        UNSIGNED_INT => (u32::from_le_bytes(bytes.try_into().unwrap()) as f32, u32::MAX as f32),
        SHORT => (i16::from_le_bytes(bytes.try_into().unwrap()) as f32, 32767.0),
        UNSIGNED_SHORT => (u16::from_le_bytes(bytes.try_into().unwrap()) as f32, 65535.0),
        BYTE => (bytes[0] as i8 as f32, 127.0),
        _ => (bytes[0] as f32, 255.0),
    };
    if normalized { (value / scale).max(-1.0) } else { value }
}

fn integers(data: &[u8], stride: Option<usize>, component: u64, count: usize) -> anyhow::Result<Vec<u32>> {
    let size = component_size(component)?;
    let stride = stride.unwrap_or(size);
    (0..count)
        .map(|i| {
            let bytes = data.get(i * stride..i * stride + size).context("indices past the end of the view")?;
            Ok(match component {
                UNSIGNED_INT => u32::from_le_bytes(bytes.try_into().unwrap()),
                UNSIGNED_SHORT => u16::from_le_bytes(bytes.try_into().unwrap()) as u32,
                UNSIGNED_BYTE => bytes[0] as u32,
                other => bail!("componentType {other} is not supported for indices"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_axes::{DOWN, FORWARD, LEFT, RIGHT, UP};

    struct Source {
        doc: Value,
        bin: Vec<u8>,
        frame: Frame,
    }

    impl Source {
        fn new() -> Self {
            Self { doc: json!({ "asset": { "version": "2.0" }, "bufferViews": [], "accessors": [] }), bin: Vec::new(), frame: Frame::default() }
        }

        fn push(&mut self, bytes: &[u8]) -> usize {
            self.bin.resize(self.bin.len().next_multiple_of(4), 0);
            let views = self.doc["bufferViews"].as_array_mut().unwrap();
            views.push(json!({ "buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len() }));
            self.bin.extend_from_slice(bytes);
            views.len() - 1
        }

        fn accessor(&mut self, kind: &str, component: u64, count: usize, bytes: &[u8]) -> usize {
            let view = self.push(bytes);
            let accessors = self.doc["accessors"].as_array_mut().unwrap();
            accessors.push(json!({ "bufferView": view, "componentType": component, "count": count, "type": kind }));
            accessors.len() - 1
        }

        fn floats(&mut self, kind: &str, values: &[&[f32]]) -> usize {
            let bytes: Vec<u8> = values.iter().flat_map(|v| v.iter()).flat_map(|v| v.to_le_bytes()).collect();
            self.accessor(kind, FLOAT, values.len(), &bytes)
        }

        fn convert(mut self) -> Converted {
            self.doc["buffers"] = json!([{ "byteLength": self.bin.len() }]);
            let bin = convert(&mut self.doc, Some(&self.bin), self.frame, &|uri| bail!("{uri}")).unwrap();
            // The loader of the game has to take every converted file.
            gltf::Gltf::from_slice(&write_glb(&self.doc, &bin).unwrap()).unwrap();
            Converted { doc: self.doc, bin }
        }
    }

    struct Converted {
        doc: Value,
        bin: Vec<u8>,
    }

    impl Converted {
        fn reader<R>(&self, read: impl FnOnce(&Document) -> R) -> R {
            let mut doc = self.doc.clone();
            read(&Document::open(&mut doc, &self.bin))
        }

        fn vectors(&self, accessor: &Value) -> Vec<Vec3> {
            self.reader(|d| d.read(index(accessor).unwrap(), 3).unwrap()).chunks_exact(3).map(Vec3::from_slice).collect()
        }

        fn indices(&self, accessor: &Value) -> Vec<u32> {
            self.reader(|d| d.read_indices(index(accessor).unwrap()).unwrap())
        }
    }

    /// The left hand of a model that faces +Z, as glTF wants: a triangle that
    /// looks forward.
    const HAND: [&[f32]; 3] = [&[1.0, 0.0, 0.0], &[2.0, 0.0, 0.0], &[1.0, 1.0, 0.0]];

    #[test]
    fn quantized_meshes_load_in_the_game() {
        // As gltfpack writes them: integer positions, normalized byte normals,
        // short texture coordinates, KHR_mesh_quantization required.
        let mut source = Source::new();
        let positions: Vec<u8> = [[0u16, 0, 0, 0], [100, 0, 0, 0], [0, 100, 0, 0]].iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        let position = source.accessor("VEC3", UNSIGNED_SHORT, 3, &positions);
        source.doc["bufferViews"][0]["byteStride"] = json!(8);
        let normal = source.accessor("VEC3", BYTE, 3, &[0, 0, 127, 0, 0, 0, 127, 0, 0, 0, 127, 0]);
        source.doc["bufferViews"][1]["byteStride"] = json!(4);
        source.doc["accessors"][normal]["normalized"] = json!(true);
        let uv: Vec<u8> = [[0i16, 0], [32767, 0], [0, 32767]].iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        let uv = source.accessor("VEC2", SHORT, 3, &uv);
        source.doc["accessors"][uv]["normalized"] = json!(true);
        source.doc["meshes"] = json!([{ "primitives": [{ "attributes": { "POSITION": position, "NORMAL": normal, "TEXCOORD_0": uv } }] }]);
        source.doc["extensionsUsed"] = json!(["KHR_mesh_quantization"]);
        source.doc["extensionsRequired"] = json!(["KHR_mesh_quantization"]);
        let out = source.convert();
        assert!(out.doc.get("extensionsRequired").is_none());
        let primitive = &out.doc["meshes"][0]["primitives"][0];
        assert_eq!(out.vectors(&primitive["attributes"]["POSITION"])[1], LEFT * 100.0);
        let uv = &out.doc["accessors"][index(&primitive["attributes"]["TEXCOORD_0"]).unwrap()];
        assert_eq!(uv["componentType"], json!(FLOAT));
        assert_eq!(out.reader(|d| d.read(index(&primitive["attributes"]["TEXCOORD_0"]).unwrap(), 2).unwrap())[2], 1.0);
    }

    #[test]
    fn a_triangle_keeps_facing_forward() {
        for (mode, indices) in [(4, Some(vec![0u16, 1, 2])), (4, None), (5, Some(vec![0, 1, 2])), (6, None)] {
            let mut source = Source::new();
            let position = source.floats("VEC3", &HAND);
            let normal = source.floats("VEC3", &[&[0.0, 0.0, 1.0][..]; 3]);
            let tangent = source.floats("VEC4", &[&[1.0, 0.0, 0.0, 1.0][..]; 3]);
            let mut primitive = json!({ "attributes": { "POSITION": position, "NORMAL": normal, "TANGENT": tangent }, "mode": mode });
            if let Some(indices) = &indices {
                let bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
                primitive["indices"] = json!(source.accessor("SCALAR", UNSIGNED_SHORT, 3, &bytes));
            }
            source.doc["meshes"] = json!([{ "primitives": [primitive] }]);
            let out = source.convert();
            let primitive = &out.doc["meshes"][0]["primitives"][0];
            let p = out.vectors(&primitive["attributes"]["POSITION"]);
            assert_eq!(p[0], LEFT, "the left hand is on the left");
            assert_eq!(p[2], LEFT + UP);
            let t = out.indices(&primitive["indices"]);
            assert_eq!(t.len(), 3);
            let [a, b, c] = [0, 1, 2].map(|i| p[t[i] as usize]);
            assert_eq!((b - a).cross(c - a), FORWARD);
            assert_eq!(out.vectors(&primitive["attributes"]["NORMAL"])[0], FORWARD);
            // The bitangent (the v of the texture) still points up.
            let tangent = out.reader(|d| d.read(index(&primitive["attributes"]["TANGENT"]).unwrap(), 4).unwrap());
            assert_eq!(FORWARD.cross(Vec3::from_slice(&tangent)) * tangent[3], UP);
            let accessor = &out.doc["accessors"][index(&primitive["attributes"]["POSITION"]).unwrap()];
            assert_eq!(accessor["min"], json!([0.0, -2.0, 0.0]));
            assert_eq!(accessor["max"], json!([0.0, -1.0, 1.0]));
        }
    }

    #[test]
    fn a_strip_alternates() {
        let mut source = Source::new();
        let position = source.floats("VEC3", &[&[0.0, 0.0, 0.0], &[1.0, 0.0, 0.0], &[0.0, 1.0, 0.0], &[1.0, 1.0, 0.0]]);
        source.doc["meshes"] = json!([{ "primitives": [{ "attributes": { "POSITION": position }, "mode": 5 }] }]);
        let out = source.convert();
        let primitive = &out.doc["meshes"][0]["primitives"][0];
        let (p, t) = (out.vectors(&primitive["attributes"]["POSITION"]), out.indices(&primitive["indices"]));
        assert_eq!(t.len(), 6);
        for t in t.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|i| p[t[i] as usize]);
            assert_eq!((b - a).cross(c - a), FORWARD);
        }
    }

    /// A vertex skinned to an animated chain lands where the original one
    /// lands, converted.
    #[test]
    fn skin_and_animation_agree_with_the_mesh() {
        let settings = |scale, axes, turn| GltfSettings { scale, axes, turn, ..Default::default() };
        for settings in [settings(None, None, None), settings(Some(0.5), None, Some(90)), settings(Some(3.0), Some(ModelAxes::ZUp), Some(180)), settings(None, Some(ModelAxes::ZUp), None)] {
            skin_and_animation_agree(Frame::of(&json!({}), &settings));
        }
    }

    #[test]
    fn the_settings_turn_and_scale_a_model() {
        let frame = |axes, turn, declared: &str| Frame::of(&json!({ "asset": { "extras": { SOURCE_AXES: declared } } }), &GltfSettings { axes, turn, ..Default::default() });
        // The front of a glTF is +Z; turned once it looks right.
        assert_eq!(frame(None, None, "y_up").point(Vec3::Z), FORWARD);
        assert_eq!(frame(None, Some(90), "y_up").point(Vec3::Z), RIGHT);
        assert_eq!(frame(None, Some(270), "y_up").point(Vec3::Z), LEFT);
        // Drawn with Z up and -Y in front, as Blender does, but not declared.
        assert_eq!(frame(Some(ModelAxes::ZUp), None, "y_up").point(Vec3::Z), UP);
        assert_eq!(frame(Some(ModelAxes::ZUp), None, "y_up").point(Vec3::NEG_Y), FORWARD);
        // An FBX that says Z up and has been turned for it, but was Y up.
        assert_eq!(frame(Some(ModelAxes::YUp), None, "z_up").point(Vec3::NEG_Z), UP);
        assert_eq!(frame(Some(ModelAxes::ZUp), None, "z_up"), Frame::default());
        let big = Frame::of(&json!({}), &GltfSettings { scale: Some(2.0), ..Default::default() });
        assert_eq!((big.point(Vec3::Y), big.direction(Vec3::Y)), (UP * 2.0, UP));
        assert_eq!(frame(None, Some(90), "y_up").size(Vec3::new(1.0, 2.0, -3.0)), Vec3::new(1.0, -3.0, 2.0));
    }

    fn skin_and_animation_agree(frame: Frame) {
        let turn = Quat::from_euler(oxide_axes::glam::EulerRot::XYZ, 0.3, 0.8, -0.5);
        let (at, scale, vertex) = (Vec3::new(0.2, 1.5, -0.4), Vec3::new(1.0, 2.0, 0.5), Vec3::new(0.7, 1.9, 0.1));
        let bind = Mat4::from_translation(Vec3::new(0.0, 1.0, 0.3)).inverse();
        let mut source = Source::new();
        source.frame = frame;
        let ibm = source.floats("MAT4", &[&bind.to_cols_array()]);
        let time = source.floats("SCALAR", &[&[0.0]]);
        let outputs = [source.floats("VEC3", &[&at.to_array()]), source.floats("VEC4", &[&turn.to_array()]), source.floats("VEC3", &[&scale.to_array()])];
        let position = source.floats("VEC3", &[&vertex.to_array()]);
        source.doc["nodes"] = json!([{ "name": "Hips", "matrix": Mat4::from_rotation_translation(turn, at).to_cols_array() }]);
        source.doc["skins"] = json!([{ "joints": [0], "inverseBindMatrices": ibm }]);
        source.doc["meshes"] = json!([{ "primitives": [{ "attributes": { "POSITION": position }, "mode": 0 }] }]);
        let samplers = outputs.map(|output| json!({ "input": time, "output": output }));
        let channels = [(0, "translation"), (1, "rotation"), (2, "scale")].map(|(i, path)| json!({ "sampler": i, "target": { "node": 0, "path": path } }));
        source.doc["animations"] = json!([{ "samplers": samplers, "channels": channels }]);
        let expected = frame.point((Mat4::from_scale_rotation_translation(scale, turn, at) * bind).transform_point3(vertex));
        let out = source.convert();
        let output = |i: usize, n: usize| out.reader(|d| d.read(index(&out.doc["animations"][0]["samplers"][i]["output"]).unwrap(), n).unwrap());
        let joint = Mat4::from_scale_rotation_translation(Vec3::from_slice(&output(2, 3)), Quat::from_slice(&output(1, 4)), Vec3::from_slice(&output(0, 3)));
        let bind = Mat4::from_cols_slice(&out.reader(|d| d.read(index(&out.doc["skins"][0]["inverseBindMatrices"]).unwrap(), 16).unwrap()));
        let vertex = out.vectors(&out.doc["meshes"][0]["primitives"][0]["attributes"]["POSITION"])[0];
        assert!((joint * bind).transform_point3(vertex).abs_diff_eq(expected, 2e-5));
        // Times do not move, and the node carries the same pose.
        let input = index(&out.doc["animations"][0]["samplers"][0]["input"]).unwrap();
        assert_eq!(out.reader(|d| d.read(input, 1).unwrap()), [0.0]);
        let node = Mat4::from_cols_array(&floats(&out.doc["nodes"][0]["matrix"]).unwrap());
        assert!(node.transform_point3(Vec3::ZERO).abs_diff_eq(frame.point(at), 1e-5));
    }

    #[test]
    fn lights_and_cameras_keep_their_aim() {
        // glTF's lights look along -Z: this one is turned to look down.
        let down = Quat::from_rotation_x(-90f32.to_radians());
        let mut source = Source::new();
        source.doc["extensions"] = json!({ "KHR_lights_punctual": { "lights": [{ "type": "spot", "spot": {} }, { "type": "point" }] } });
        source.doc["cameras"] = json!([{ "type": "perspective", "perspective": { "yfov": 1.0, "znear": 0.1 } }]);
        source.doc["nodes"] = json!([
            { "name": "Lamp", "rotation": down.to_array(), "extensions": { "KHR_lights_punctual": { "light": 0 } } },
            { "name": "Bulb", "translation": [0, 3, 0], "extensions": { "KHR_lights_punctual": { "light": 1 } } },
            { "name": "Eye", "camera": 0, "children": [1] }
        ]);
        let out = source.convert();
        let nodes = array(&out.doc["nodes"]);
        assert_eq!(nodes.len(), 5);
        let rotation = |node: &Value| Quat::from_array(floats(&node["rotation"]).unwrap_or([0.0, 0.0, 0.0, 1.0]));
        assert!(nodes[0].get("extensions").is_none_or(|e| e.get("KHR_lights_punctual").is_none()));
        assert_eq!(nodes[0]["children"], json!([3]));
        assert!((rotation(&nodes[0]) * rotation(&nodes[3]) * Vec3::NEG_Z).abs_diff_eq(DOWN, 1e-5));
        assert_eq!(nodes[3]["extensions"]["KHR_lights_punctual"]["light"], 0);
        // A point light has no direction: no extra entity.
        assert_eq!(nodes[1]["translation"], json!([0.0, 0.0, 3.0]));
        assert_eq!(nodes[1]["extensions"]["KHR_lights_punctual"]["light"], 1);
        // A camera with no rotation looks backwards from the front of a model.
        assert_eq!(nodes[2]["children"], json!([1, 4]));
        assert!((rotation(&nodes[4]) * Vec3::NEG_Z).abs_diff_eq(-FORWARD, 1e-5));
        assert!((rotation(&nodes[4]) * Vec3::Y).abs_diff_eq(UP, 1e-5));
    }

    #[test]
    fn packed_sources_are_read() {
        let mut source = Source::new();
        // Normalized bytes with a stride, and a sparse accessor without a base.
        let view = source.push(&[127, 0, 0, 0, 0, 127, 0, 0]);
        source.doc["bufferViews"][view]["byteStride"] = json!(4);
        let (places, values) = (source.push(&[1, 0]), source.push(&[0.0f32, 2.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()));
        source.doc["accessors"] = json!([
            { "bufferView": view, "componentType": BYTE, "normalized": true, "count": 2, "type": "VEC3" },
            { "componentType": FLOAT, "count": 2, "type": "VEC3", "sparse": { "count": 1, "indices": { "bufferView": places, "componentType": UNSIGNED_SHORT }, "values": { "bufferView": values } } }
        ]);
        source.doc["images"] = json!([{ "bufferView": places, "mimeType": "image/png" }]);
        source.doc["meshes"] = json!([{ "primitives": [{ "attributes": { "POSITION": 1, "NORMAL": 0 }, "mode": 0 }] }]);
        let out = source.convert();
        let attributes = &out.doc["meshes"][0]["primitives"][0]["attributes"];
        assert_eq!(out.vectors(&attributes["NORMAL"]), [LEFT, UP]);
        assert_eq!(out.vectors(&attributes["POSITION"]), [Vec3::ZERO, UP * 2.0]);
        // The embedded image is still there, the old vertices are not.
        let image = &out.doc["bufferViews"][index(&out.doc["images"][0]["bufferView"]).unwrap()];
        assert_eq!(&out.bin[index(&image["byteOffset"]).unwrap()..][..2], &[1, 0]);
        assert_eq!(array(&out.doc["accessors"]).len(), 2);
        assert_eq!(array(&out.doc["bufferViews"]).len(), 3);
    }

    #[test]
    fn glb_round_trip() {
        let doc = json!({ "asset": { "version": "2.0" } });
        let glb = write_glb(&doc, &[1, 2, 3, 4, 5]).unwrap();
        assert_eq!(glb.len() % 4, 0);
        assert_eq!(oxide_project::gltf::parse_document(&glb).unwrap(), doc);
        assert_eq!(glb_bin(&glb).unwrap(), [1, 2, 3, 4, 5, 0, 0, 0]);
        assert_eq!(glb_bin(&write_glb(&doc, &[]).unwrap()), None);
        assert_eq!(data_uri("data:application/octet-stream;base64,AQIDBAU=").unwrap(), [1, 2, 3, 4, 5]);
    }
}
