//! Levels of detail made by hand: several versions of the same object, each
//! with fewer triangles, shown one at a time by distance.
//!
//! They come from the names of the nodes (`Crate_LOD0`, `Crate_LOD1`…, any
//! case; a plain `Crate` next to `Crate_LOD1` is the first level) and from the
//! LOD groups of an FBX file ([`GROUP`]). The converted model keeps every level
//! as a node of its own with the distances it is shown at in its extras
//! ([`LEVEL`]): the game turns them into visibility ranges.
//!
//! Virtual geometry makes its own levels, continuous and per cluster, from the
//! most detailed one: with it only the first level is kept.

use std::collections::{BTreeMap, BTreeSet};

use oxide_axes::glam::Mat4;
use serde_json::{Value, json};

use crate::axes::{array, index};
use crate::objects;

/// In the extras of a node: its children are the levels, with the distances
/// of the file (`{"distances": [0, 10, 30]}`, metres) or the part of the height
/// of the screen (`{"screen": [1, 0.5, 0.1]}`) they start at.
pub const GROUP: &str = "oxide_lod_group";

/// In the extras of a node of the converted model: `{"level", "start", "end"}`,
/// distances in metres for the model at its own size; no `end` for the last level.
/// `size` is the scale of the node in the model, if it is not one (Blender
/// gives 100 to the objects of an FBX): the game takes it out of the scale it
/// finds, to know how large the instance is.
pub const LEVEL: &str = "oxide_lod";

/// `Crate_LOD2` is the level 2 of `Crate`.
pub(crate) fn level_of(name: &str) -> Option<(&str, u32)> {
    let digits = name.len() - name.bytes().rev().take_while(u8::is_ascii_digit).count();
    let level = name[digits..].parse().ok()?;
    let base = name.get(..digits.checked_sub(4)?)?;
    name.get(base.len()..digits)?.eq_ignore_ascii_case("_LOD").then_some((base, level)).filter(|(base, _)| !base.is_empty())
}

struct Group {
    /// The nodes of every level, the most detailed first.
    levels: Vec<Vec<usize>>,
    /// Where each level starts, when the file says it.
    starts: Option<Vec<f32>>,
}

/// The groups of the scene. `scale` is the size the import gives the model.
fn groups(doc: &Value, scale: f32) -> Vec<Group> {
    let mut out = Vec::new();
    let nodes = objects::scene_nodes(doc);
    let world: BTreeMap<usize, Mat4> = nodes.iter().copied().collect();
    let mut done: BTreeSet<usize> = BTreeSet::new();
    for (node, _) in &nodes {
        let entry = &doc["nodes"][*node];
        let group = &entry["extras"][GROUP];
        let children: Vec<usize> = array(&entry["children"]).iter().filter_map(index).filter(|child| has_mesh(doc, *child)).collect();
        if group.is_null() || children.len() < 2 {
            continue;
        }
        done.extend(&children);
        let list = |key: &str| -> Option<Vec<f32>> {
            let values: Vec<f32> = array(&group[key]).iter().filter_map(Value::as_f64).map(|v| v as f32).collect();
            (values.len() >= children.len()).then(|| values[..children.len()].to_vec())
        };
        let starts = list("distances").map(|list| list.into_iter().map(|d| d * scale).collect::<Vec<f32>>()).or_else(|| {
            // The part of the screen the object fills, seen with a 60 degree view.
            let radius = radius(doc, &children[..1], &world);
            Some(list("screen")?.into_iter().enumerate().map(|(i, part)| if i == 0 { 0.0 } else { radius / (0.577 * part.max(1e-3)) }).collect())
        });
        let rising = |starts: &Vec<f32>| starts.windows(2).all(|pair| pair[1] > pair[0]) && starts[1] > 0.0;
        out.push(Group { levels: children.into_iter().map(|child| vec![child]).collect(), starts: starts.filter(rising) });
    }
    // By name, among the nodes that have the same parent.
    let roots: Vec<usize> = array(&doc["scenes"][index(&doc["scene"]).unwrap_or(0)]["nodes"]).iter().filter_map(index).collect();
    let families = std::iter::once(roots).chain(nodes.iter().map(|(node, _)| array(&doc["nodes"][*node]["children"]).iter().filter_map(index).collect()));
    for family in families {
        let family: Vec<usize> = family.into_iter().filter(|node| !done.contains(node)).collect();
        let mut named: BTreeMap<String, BTreeMap<u32, Vec<usize>>> = BTreeMap::new();
        for node in &family {
            if let Some((base, level)) = level_of(objects::node_name(doc, *node)) {
                named.entry(base.to_lowercase()).or_default().entry(level).or_default().push(*node);
            }
        }
        for (base, mut levels) in named {
            if !levels.contains_key(&0) {
                let first: Vec<usize> = family.iter().copied().filter(|node| objects::node_name(doc, *node).to_lowercase() == base).collect();
                if !first.is_empty() {
                    levels.insert(0, first);
                }
            }
            if levels.len() > 1 {
                out.push(Group { levels: levels.into_values().collect(), starts: None });
            }
        }
    }
    out
}

fn has_mesh(doc: &Value, node: usize) -> bool {
    objects::placed(doc, &[(node, Mat4::IDENTITY)]).iter().any(|(node, _)| doc["nodes"][*node].get("mesh").is_some())
}

/// Half the diagonal of the bounds of these nodes.
fn radius(doc: &Value, nodes: &[usize], world: &BTreeMap<usize, Mat4>) -> f32 {
    let placed: Vec<(usize, Mat4)> = nodes
        .iter()
        .filter_map(|node| {
            let own = objects::local(&doc["nodes"][*node]);
            Some((*node, *world.get(node)? * own.inverse()))
        })
        .collect();
    objects::bounds(doc, &placed).map_or(1.0, |(low, high)| (high - low).length() / 2.0).max(0.01)
}

/// Where a level starts when the file does not say it, in radii of the
/// object: the picture has then about a third of the size it had before.
const STARTS: [f32; 4] = [0.0, 15.0, 40.0, 100.0];

fn automatic_start(level: usize, radius: f32) -> f32 {
    match STARTS.get(level) {
        Some(start) => start * radius,
        None => STARTS[3] * radius * 2.5f32.powi(level as i32 - 3),
    }
}

/// The nodes of every level but the first, with those below them.
pub(crate) fn lower_levels(doc: &Value) -> BTreeSet<usize> {
    let mut lower = BTreeSet::new();
    for group in groups(doc, 1.0) {
        for node in group.levels[1..].iter().flatten() {
            objects::subtree(doc, *node, &mut lower);
        }
    }
    lower
}

/// Prepares the levels of a converted model. With `first_only` the others go;
/// answers how many levels were found beyond the first.
pub(crate) fn apply(doc: &mut Value, scale: f32, first_only: bool) -> usize {
    if first_only {
        let lower = lower_levels(doc);
        if lower.is_empty() {
            return 0;
        }
        let joints: BTreeSet<usize> = array(&doc["skins"]).iter().flat_map(|skin| array(&skin["joints"])).filter_map(index).collect();
        let kept = (0..array(&doc["nodes"]).len()).filter(|node| !lower.contains(node) || joints.contains(node)).collect();
        objects::keep_nodes(doc, &kept);
        return lower.len();
    }
    let world: BTreeMap<usize, Mat4> = objects::scene_nodes(doc).into_iter().collect();
    let mut found = 0;
    for group in groups(doc, scale) {
        let radius = radius(doc, &group.levels[0], &world);
        let start = |level: usize| group.starts.as_ref().map_or_else(|| automatic_start(level, radius), |starts| starts[level]);
        for (level, nodes) in group.levels.iter().enumerate() {
            let mut value = json!({ "level": level, "start": if level == 0 { 0.0 } else { start(level) } });
            if level + 1 < group.levels.len() {
                value["end"] = json!(start(level + 1));
            }
            for node in nodes {
                let mut value = value.clone();
                let size = world.get(node).map_or(1.0, |world| world.to_scale_rotation_translation().0.abs().max_element());
                if (size - 1.0).abs() > 1e-4 {
                    value["size"] = json!(size);
                }
                let entry = &mut doc["nodes"][*node];
                if !entry["extras"].is_object() {
                    entry["extras"] = json!({});
                }
                entry["extras"][LEVEL] = value;
            }
        }
        found += group.levels.len() - 1;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(nodes: Value, roots: Value) -> Value {
        json!({
            "scenes": [{ "nodes": roots }],
            "nodes": nodes,
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }, { "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "accessors": [{ "count": 1, "min": [-3.0, 0.0, 0.0], "max": [3.0, 8.0, 0.0] }]
        })
    }

    #[test]
    fn names_say_the_level() {
        assert_eq!(level_of("Crate_LOD0"), Some(("Crate", 0)));
        assert_eq!(level_of("sm_rock_lod12"), Some(("sm_rock", 12)));
        assert_eq!(level_of("Crate_01"), None);
        assert_eq!(level_of("_LOD1"), None);
        assert_eq!(level_of("Reload2"), None);
        assert_eq!(level_of("è_LOD1"), Some(("è", 1)));
        assert_eq!(level_of("1"), None);
    }

    #[test]
    fn levels_get_their_distances() {
        let mut model = doc(
            json!([{ "name": "Crate", "mesh": 0 }, { "name": "Crate_LOD1", "mesh": 1 }, { "name": "Crate_LOD2", "mesh": 1 }, { "name": "Other", "mesh": 0 }]),
            json!([0, 1, 2, 3]),
        );
        assert_eq!(apply(&mut model, 1.0, false), 2);
        // A radius of 5 m.
        assert_eq!(model["nodes"][0]["extras"][LEVEL], json!({ "level": 0, "start": 0.0, "end": 75.0 }));
        assert_eq!(model["nodes"][1]["extras"][LEVEL], json!({ "level": 1, "start": 75.0, "end": 200.0 }));
        assert_eq!(model["nodes"][2]["extras"][LEVEL], json!({ "level": 2, "start": 200.0 }));
        assert!(model["nodes"][3].get("extras").is_none());
    }

    #[test]
    fn the_scale_of_a_node_is_not_the_one_of_the_instance() {
        let mut model = doc(json!([{ "name": "A_LOD0", "mesh": 0, "scale": [100.0, 100.0, 100.0] }, { "name": "A_LOD1", "mesh": 1 }]), json!([0, 1]));
        apply(&mut model, 1.0, false);
        assert!((model["nodes"][0]["extras"][LEVEL]["size"].as_f64().unwrap() - 100.0).abs() < 1e-3);
        assert!(model["nodes"][1]["extras"][LEVEL].get("size").is_none());
    }

    #[test]
    fn a_group_of_the_file_brings_its_distances() {
        let group = |extras: Value| doc(json!([{ "name": "Tree", "children": [1, 2], "extras": { GROUP: extras } }, { "mesh": 0 }, { "mesh": 1 }]), json!([0]));
        let mut model = group(json!({ "distances": [0.0, 12.0] }));
        assert_eq!(apply(&mut model, 2.0, false), 1);
        assert_eq!(model["nodes"][1]["extras"][LEVEL]["end"], json!(24.0));
        // Distances that make no sense are replaced.
        let mut model = group(json!({ "distances": [0.0, 0.0] }));
        apply(&mut model, 1.0, false);
        assert_eq!(model["nodes"][2]["extras"][LEVEL]["start"], json!(75.0));
        // Half the screen for an object of 5 m of radius.
        let mut model = group(json!({ "screen": [1.0, 0.5] }));
        apply(&mut model, 1.0, false);
        let start = model["nodes"][2]["extras"][LEVEL]["start"].as_f64().unwrap();
        assert!((start - 17.3).abs() < 0.1, "{start}");
    }

    #[test]
    fn virtual_geometry_keeps_the_first_level() {
        let mut model = doc(json!([{ "name": "A_LOD0", "mesh": 0 }, { "name": "A_LOD1", "mesh": 1 }]), json!([0, 1]));
        assert_eq!(apply(&mut model, 1.0, true), 1);
        assert_eq!(array(&model["nodes"]).len(), 1);
        assert_eq!(array(&model["meshes"]).len(), 1);
        assert_eq!(model["scenes"][0]["nodes"], json!([0]));
    }
}
