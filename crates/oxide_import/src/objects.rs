//! The objects of a model: where its origin (pivot) goes, and one model per
//! object of a file that holds several.
//!
//! The pivot is moved by a node on top of the scene, so bones, animations and
//! Facet see a model that already has its origin in the right place.

use crate::axes::{array, floats, index};
use anyhow::{Context, bail};
use oxide_axes::glam::{Mat4, Quat, Vec3};
use oxide_project::Pivot;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The local transform of a node.
fn local(node: &Value) -> Mat4 {
    if let Some(matrix) = floats::<16>(&node["matrix"]) {
        return Mat4::from_cols_array(&matrix);
    }
    let translation = floats(&node["translation"]).map(Vec3::from_array).unwrap_or(Vec3::ZERO);
    let rotation = floats(&node["rotation"]).map(Quat::from_array).unwrap_or(Quat::IDENTITY);
    let scale = floats(&node["scale"]).map(Vec3::from_array).unwrap_or(Vec3::ONE);
    Mat4::from_scale_rotation_translation(scale, rotation, translation)
}

/// The root nodes of the scene the file shows.
fn scene_roots(doc: &Value) -> Vec<usize> {
    let scene = index(&doc["scene"]).unwrap_or(0);
    array(&doc["scenes"][scene]["nodes"]).iter().filter_map(index).collect()
}

/// The bounds of the meshes under `roots`, in the space of the file.
fn bounds(doc: &Value, roots: &[(usize, Mat4)]) -> Option<(Vec3, Vec3)> {
    let mut found: Option<(Vec3, Vec3)> = None;
    let mut stack: Vec<(usize, Mat4)> = roots.to_vec();
    let mut seen = BTreeSet::new();
    while let Some((node, parent)) = stack.pop() {
        if !seen.insert(node) {
            continue;
        }
        let entry = &doc["nodes"][node];
        let world = parent * local(entry);
        if let Some(mesh) = index(&entry["mesh"]) {
            for primitive in array(&doc["meshes"][mesh]["primitives"]) {
                let Some(accessor) = index(&primitive["attributes"]["POSITION"]) else { continue };
                let accessor = &doc["accessors"][accessor];
                let (Some(low), Some(high)) = (floats::<3>(&accessor["min"]), floats::<3>(&accessor["max"])) else { continue };
                for corner in 0..8 {
                    let pick = |bit: usize, axis: usize| if corner & bit == 0 { low[axis] } else { high[axis] };
                    let point = world.transform_point3(Vec3::new(pick(1, 0), pick(2, 1), pick(4, 2)));
                    found = Some(match found {
                        Some((min, max)) => (min.min(point), max.max(point)),
                        None => (point, point),
                    });
                }
            }
        }
        stack.extend(array(&entry["children"]).iter().filter_map(index).map(|child| (child, world)));
    }
    found
}

/// Moves the origin of a model already in the engine's axes (Z up): a new
/// root node carries the scene so that the chosen point lands on the origin.
/// `offset` moves the pivot further, in the model's axes.
pub fn apply_pivot(doc: &mut Value, pivot: Pivot, offset: [f32; 3]) -> anyhow::Result<()> {
    let offset = Vec3::from_array(offset);
    if pivot == Pivot::File && offset == Vec3::ZERO {
        return Ok(());
    }
    let roots = scene_roots(doc);
    let base = match pivot {
        Pivot::File => Vec3::ZERO,
        Pivot::Center | Pivot::BottomCenter => {
            let Some((min, max)) = bounds(doc, &roots.iter().map(|root| (*root, Mat4::IDENTITY)).collect::<Vec<_>>()) else {
                return Ok(());
            };
            let center = (min + max) / 2.0;
            if pivot == Pivot::Center { center } else { Vec3::new(center.x, center.y, min.z) }
        }
    };
    let point = base + offset;
    if point == Vec3::ZERO {
        return Ok(());
    }
    let nodes = doc["nodes"].as_array_mut().context("a model without nodes")?;
    nodes.push(json!({ "name": "Pivot", "translation": (-point).to_array(), "children": roots }));
    let pivot_node = nodes.len() - 1;
    let scene = index(&doc["scene"]).unwrap_or(0);
    doc["scenes"][scene]["nodes"] = json!([pivot_node]);
    Ok(())
}

/// One object of a file: its top nodes, with the transform of the nodes
/// above them that do not go along.
struct Object {
    roots: Vec<(usize, Mat4)>,
    nodes: BTreeSet<usize>,
}

/// The nodes under `node`, itself included.
fn subtree(doc: &Value, node: usize, into: &mut BTreeSet<usize>) {
    if into.insert(node) {
        for child in array(&doc["nodes"][node]["children"]).iter().filter_map(index) {
            subtree(doc, child, into);
        }
    }
}

/// The objects of a file: the top nodes of its scene, below the nodes that
/// only hold others (the root that FBX and many exporters add). Objects that
/// share a skeleton stay together.
fn objects(doc: &Value) -> Vec<Object> {
    let mut roots: Vec<(usize, Mat4)> = scene_roots(doc).into_iter().map(|root| (root, Mat4::IDENTITY)).collect();
    while let [(node, parent)] = roots.as_slice() {
        let entry = &doc["nodes"][*node];
        let children = array(&entry["children"]);
        if entry.get("mesh").is_some() || entry.get("skin").is_some() || entry.get("camera").is_some() || children.is_empty() {
            break;
        }
        let world = *parent * local(entry);
        roots = children.iter().filter_map(index).map(|child| (child, world)).collect();
    }
    let mut objects: Vec<Object> = roots
        .into_iter()
        .map(|root| {
            let mut nodes = BTreeSet::new();
            subtree(doc, root.0, &mut nodes);
            Object { roots: vec![root], nodes }
        })
        .collect();
    // A skinned mesh goes with the object that holds its bones.
    loop {
        let owner = |node: usize, objects: &[Object]| objects.iter().position(|object| object.nodes.contains(&node));
        let mut join = None;
        'search: for (at, object) in objects.iter().enumerate() {
            for node in &object.nodes {
                let Some(skin) = index(&doc["nodes"][*node]["skin"]) else { continue };
                let skin = &doc["skins"][skin];
                let bones = array(&skin["joints"]).iter().chain(skin.get("skeleton")).filter_map(index);
                for bone in bones {
                    if let Some(other) = owner(bone, &objects).filter(|other| *other != at) {
                        join = Some((at.min(other), at.max(other)));
                        break 'search;
                    }
                }
            }
        }
        let Some((keep, merged)) = join else { break };
        let merged = objects.remove(merged);
        objects[keep].roots.extend(merged.roots);
        objects[keep].nodes.extend(merged.nodes);
    }
    objects
}

/// The name of an object: its node, else its mesh.
fn object_name(doc: &Value, object: &Object, at: usize) -> String {
    let node = &doc["nodes"][object.roots[0].0];
    let name = node["name"].as_str().or_else(|| index(&node["mesh"]).and_then(|mesh| doc["meshes"][mesh]["name"].as_str())).unwrap_or("");
    let clean: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let clean = clean.trim_matches('_');
    if clean.is_empty() { format!("Object{}", at + 1) } else { clean.to_owned() }
}

/// Keeps the entries of `list` marked in `used`; answers the new place of each.
fn keep_entries(doc: &mut Value, list: &str, used: &BTreeSet<usize>) -> BTreeMap<usize, usize> {
    let places: BTreeMap<usize, usize> = used.iter().enumerate().map(|(place, old)| (*old, place)).collect();
    if let Some(entries) = doc.get_mut(list).and_then(Value::as_array_mut) {
        let mut at = 0;
        entries.retain(|_| {
            at += 1;
            used.contains(&(at - 1))
        });
    }
    places
}

/// Rewrites an index through `places`; false when it points to something gone.
fn relink(link: &mut Value, places: &BTreeMap<usize, usize>) -> bool {
    match index(link).and_then(|old| places.get(&old)) {
        Some(place) => {
            *link = json!(place);
            true
        }
        None => false,
    }
}

/// The texture references of a material: objects with an `index` under a key
/// that ends in `Texture` (core and extensions).
fn texture_links(value: &mut Value, visit: &mut dyn FnMut(&mut Value)) {
    match value {
        Value::Object(object) => {
            for (key, child) in object.iter_mut() {
                if key.ends_with("Texture") && child.get("index").is_some() {
                    visit(child.get_mut("index").unwrap());
                }
                texture_links(child, visit);
            }
        }
        Value::Array(list) => list.iter_mut().for_each(|child| texture_links(child, visit)),
        _ => {}
    }
}

/// The images a texture shows: its `source` and those of its extensions.
fn image_links(texture: &mut Value, visit: &mut dyn FnMut(&mut Value)) {
    if let Some(source) = texture.get_mut("source") {
        visit(source);
    }
    if let Some(extensions) = texture.get_mut("extensions").and_then(Value::as_object_mut) {
        for extension in extensions.values_mut() {
            if let Some(source) = extension.get_mut("source") {
                visit(source);
            }
        }
    }
}

/// The file with only this object.
fn only(doc: &Value, bin: &[u8], object: &Object, alone: bool) -> anyhow::Result<Vec<u8>> {
    let mut doc = doc.clone();
    // The top of the object: the transform of the nodes above it is kept; a
    // single object stands on its own origin, as in the file it was drawn.
    for (root, parent) in &object.roots {
        let world = *parent * local(&doc["nodes"][*root]);
        let (scale, rotation, translation) = world.to_scale_rotation_translation();
        let translation = if alone { Vec3::ZERO } else { translation };
        let node = doc["nodes"][*root].as_object_mut().context("a node that is not an object")?;
        node.remove("matrix");
        node.insert("translation".into(), json!(translation.to_array()));
        node.insert("rotation".into(), json!(rotation.to_array()));
        node.insert("scale".into(), json!(scale.to_array()));
    }
    let roots: Vec<usize> = object.roots.iter().map(|(root, _)| *root).collect();
    doc["scenes"] = json!([{ "nodes": roots }]);
    doc["scene"] = json!(0);

    // Nodes.
    let places = keep_entries(&mut doc, "nodes", &object.nodes);
    for scene in doc["scenes"].as_array_mut().into_iter().flatten() {
        for node in scene["nodes"].as_array_mut().into_iter().flatten() {
            relink(node, &places);
        }
    }
    for node in doc["nodes"].as_array_mut().into_iter().flatten() {
        if let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) {
            children.retain_mut(|child| relink(child, &places));
        }
    }
    for skin in doc.get_mut("skins").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(joints) = skin.get_mut("joints").and_then(Value::as_array_mut) {
            joints.iter_mut().for_each(|joint| {
                relink(joint, &places);
            });
        }
        if let Some(skeleton) = skin.get_mut("skeleton")
            && !relink(skeleton, &places)
        {
            skin.as_object_mut().unwrap().remove("skeleton");
        }
    }
    // Animations: only the tracks of these nodes.
    if let Some(animations) = doc.get_mut("animations").and_then(Value::as_array_mut) {
        for animation in animations.iter_mut() {
            if let Some(channels) = animation.get_mut("channels").and_then(Value::as_array_mut) {
                channels.retain_mut(|channel| channel.pointer_mut("/target/node").is_some_and(|node| relink(node, &places)));
            }
            let used: BTreeSet<usize> = array(&animation["channels"]).iter().filter_map(|channel| index(&channel["sampler"])).collect();
            let samplers = keep_entries(animation, "samplers", &used);
            for channel in animation["channels"].as_array_mut().into_iter().flatten() {
                relink(&mut channel["sampler"], &samplers);
            }
        }
        animations.retain(|animation| !array(&animation["channels"]).is_empty());
    }
    // Meshes, skins, cameras and lights of the nodes left.
    for (list, key) in [("meshes", "/mesh"), ("skins", "/skin"), ("cameras", "/camera")] {
        let used: BTreeSet<usize> = array(&doc["nodes"]).iter().filter_map(|node| node.pointer(key).and_then(index)).collect();
        let places = keep_entries(&mut doc, list, &used);
        for node in doc["nodes"].as_array_mut().into_iter().flatten() {
            if let Some(link) = node.pointer_mut(key) {
                relink(link, &places);
            }
        }
    }
    let light = "/extensions/KHR_lights_punctual/light";
    let used: BTreeSet<usize> = array(&doc["nodes"]).iter().filter_map(|node| node.pointer(light).and_then(index)).collect();
    if let Some(lights) = doc.pointer_mut("/extensions/KHR_lights_punctual") {
        let places = keep_entries(lights, "lights", &used);
        for node in doc["nodes"].as_array_mut().into_iter().flatten() {
            if let Some(link) = node.pointer_mut(light) {
                relink(link, &places);
            }
        }
    }
    // Materials, textures, images and samplers of those meshes.
    let used: BTreeSet<usize> = array(&doc["meshes"]).iter().flat_map(|mesh| array(&mesh["primitives"])).filter_map(|primitive| index(&primitive["material"])).collect();
    let places = keep_entries(&mut doc, "materials", &used);
    for mesh in doc["meshes"].as_array_mut().into_iter().flatten() {
        for primitive in mesh["primitives"].as_array_mut().into_iter().flatten() {
            if let Some(material) = primitive.get_mut("material") {
                relink(material, &places);
            }
        }
    }
    let mut used = BTreeSet::new();
    for material in doc["materials"].as_array_mut().into_iter().flatten() {
        texture_links(material, &mut |link| {
            used.extend(index(link));
        });
    }
    let places = keep_entries(&mut doc, "textures", &used);
    for material in doc["materials"].as_array_mut().into_iter().flatten() {
        texture_links(material, &mut |link| {
            relink(link, &places);
        });
    }
    let (mut images, mut samplers) = (BTreeSet::new(), BTreeSet::new());
    for texture in doc["textures"].as_array_mut().into_iter().flatten() {
        image_links(texture, &mut |link| {
            images.extend(index(link));
        });
        samplers.extend(index(&texture["sampler"]));
    }
    let (images, samplers) = (keep_entries(&mut doc, "images", &images), keep_entries(&mut doc, "samplers", &samplers));
    for texture in doc["textures"].as_array_mut().into_iter().flatten() {
        image_links(texture, &mut |link| {
            relink(link, &images);
        });
        if let Some(sampler) = texture.get_mut("sampler") {
            relink(sampler, &samplers);
        }
    }
    let bin = crate::axes::prune(&mut doc, bin)?;
    crate::axes::write_glb(&doc, &bin)
}

/// One GLB per object of a GLB: the names (from the file's objects, made
/// unique) and the bytes. Fails when the file has a single object.
pub fn split_glb(bytes: &[u8]) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    let doc = oxide_project::gltf::parse_document(bytes)?;
    for name in array(&doc["extensionsRequired"]).iter().filter_map(Value::as_str) {
        if name.contains("draco") || name.contains("meshopt") {
            bail!("{name} is not supported: export the file without compression");
        }
    }
    if array(&doc["buffers"]).iter().any(|buffer| buffer.get("uri").is_some()) {
        bail!("the file reads its data from other files: only a GLB with everything inside can be split");
    }
    let bin = crate::axes::glb_bin(bytes).unwrap_or(&[]);
    let objects = objects(&doc);
    if objects.len() < 2 {
        bail!("the model has a single object: there is nothing to split");
    }
    let mut taken = BTreeSet::new();
    let mut out = Vec::new();
    for (at, object) in objects.iter().enumerate() {
        let base = object_name(&doc, object, at);
        let name = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}_{n}") }).find(|name| !taken.contains(&name.to_lowercase())).unwrap();
        taken.insert(name.to_lowercase());
        let alone = object.roots.len() == 1;
        out.push((name, only(&doc, bin, object, alone).with_context(|| format!("object {}", at + 1))?));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two boxes under a root node, the second with a texture.
    fn two_boxes() -> Vec<u8> {
        let mut bin = Vec::new();
        for value in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 2.0, 0.0] {
            bin.extend_from_slice(&value.to_le_bytes());
        }
        let doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [
                { "name": "RootNode", "children": [1, 2] },
                { "name": "Table", "mesh": 0, "translation": [5.0, 0.0, 0.0] },
                { "name": "Chair leg", "mesh": 1, "translation": [0.0, 0.0, 3.0] }
            ],
            "meshes": [
                { "primitives": [{ "attributes": { "POSITION": 0 } }] },
                { "primitives": [{ "attributes": { "POSITION": 0 }, "material": 0 }] }
            ],
            "materials": [{ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }],
            "textures": [{ "source": 0 }],
            "images": [{ "uri": "wood.png" }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 2.0, 0.0] }],
            "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
            "buffers": [{ "byteLength": 36 }]
        });
        crate::axes::write_glb(&doc, &bin).unwrap()
    }

    #[test]
    fn a_file_splits_into_its_objects() {
        let parts = split_glb(&two_boxes()).unwrap();
        let names: Vec<&str> = parts.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["Table", "Chair_leg"]);
        let table = oxide_project::gltf::parse_document(&parts[0].1).unwrap();
        assert_eq!(array(&table["nodes"]).len(), 1);
        assert_eq!(table["nodes"][0]["translation"], json!([0.0, 0.0, 0.0]));
        assert!(table.get("materials").is_none() && table.get("textures").is_none());
        let chair = oxide_project::gltf::parse_document(&parts[1].1).unwrap();
        assert_eq!(chair["meshes"][0]["primitives"][0]["material"], json!(0));
        assert_eq!(chair["images"][0]["uri"], json!("wood.png"));
        assert_eq!(chair["scenes"][0]["nodes"], json!([0]));
    }

    #[test]
    fn a_single_object_is_not_split() {
        let doc = oxide_project::gltf::parse_document(&two_boxes()).unwrap();
        let mut one = doc.clone();
        one["scenes"][0]["nodes"] = json!([1]);
        let bin = crate::axes::glb_bin(&two_boxes()).unwrap().to_vec();
        assert!(split_glb(&crate::axes::write_glb(&one, &bin).unwrap()).is_err());
    }

    #[test]
    fn the_pivot_goes_to_the_bottom_center() {
        let mut doc = oxide_project::gltf::parse_document(&two_boxes()).unwrap();
        apply_pivot(&mut doc, Pivot::BottomCenter, [0.0; 3]).unwrap();
        // Bounds: x 0..6, y 0..2, z 0..3 → bottom centre (3, 1, 0).
        let pivot = array(&doc["nodes"]).len() - 1;
        assert_eq!(doc["nodes"][pivot]["translation"], json!([-3.0, -1.0, -0.0]));
        assert_eq!(doc["scenes"][0]["nodes"], json!([pivot]));
        let mut file = oxide_project::gltf::parse_document(&two_boxes()).unwrap();
        apply_pivot(&mut file, Pivot::File, [0.0, 0.0, 1.0]).unwrap();
        let pivot = array(&file["nodes"]).len() - 1;
        assert_eq!(file["nodes"][pivot]["translation"], json!([-0.0, -0.0, -1.0]));
    }
}
