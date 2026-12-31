//! An animation as a `.glb`: a skeleton and one clip, to show in a preview
//! ([`crate::elements::Preview`]) or to put in Content, where an `.oxanim` uses it with
//! `retarget: true` on any humanoid.
//!
//! The numbers are those of glTF: metres, Y up, the character looks along +Z. The import of
//! the engine turns them into its own axes.

use serde_json::json;

#[derive(Debug, Clone, PartialEq)]
pub struct Joint {
    pub name: String,
    /// Its place in the list; the parent comes first.
    pub parent: Option<usize>,
    /// At rest, from the parent. For a retarget, the T-pose.
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
}

impl Joint {
    pub fn new(name: &str, parent: Option<usize>, translation: [f32; 3]) -> Self {
        Self { name: name.to_owned(), parent, translation, rotation: [0.0, 0.0, 0.0, 1.0] }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub name: String,
    pub fps: f32,
    pub joints: Vec<Joint>,
    /// By joint, one per frame, from the parent (x, y, z, w); empty: it stays at rest.
    pub rotations: Vec<Vec<[f32; 4]>>,
    /// The same, for the joints that move: usually only the hips.
    pub translations: Vec<Vec<[f32; 3]>>,
}

impl Clip {
    pub fn frames(&self) -> usize {
        let rotations = self.rotations.iter().map(Vec::len);
        rotations.chain(self.translations.iter().map(Vec::len)).max().unwrap_or(0)
    }

    /// Seconds: the last frame is the end of the clip.
    pub fn duration(&self) -> f32 {
        self.frames().saturating_sub(1) as f32 / self.fps
    }

    fn check(&self) -> Result<(), String> {
        if self.joints.is_empty() || self.frames() == 0 {
            return Err("the clip is empty".into());
        }
        if self.fps.is_nan() || self.fps <= 0.0 {
            return Err("`fps` must be above 0".into());
        }
        if self.rotations.len() > self.joints.len() || self.translations.len() > self.joints.len() {
            return Err("there are more tracks than joints".into());
        }
        if self.joints.iter().enumerate().any(|(index, joint)| joint.parent.is_some_and(|parent| parent >= index)) {
            return Err("a joint comes before its parent".into());
        }
        let frames = self.frames();
        let lengths = self.rotations.iter().map(Vec::len).chain(self.translations.iter().map(Vec::len));
        if lengths.into_iter().any(|length| length != 0 && length != frames) {
            return Err("the tracks have different lengths".into());
        }
        let numbers = self.rotations.iter().flatten().flatten().chain(self.translations.iter().flatten().flatten());
        if numbers.into_iter().any(|number| !number.is_finite()) {
            return Err("a track has a number that is not one".into());
        }
        Ok(())
    }

    /// The bytes of the `.glb`.
    pub fn to_glb(&self) -> Result<Vec<u8>, String> {
        self.check()?;
        let (mut bin, mut views, mut accessors) = (Vec::new(), Vec::new(), Vec::new());
        let mut add = |numbers: &[f32], kind: &str, components: usize, bounds: bool| {
            let start = bin.len();
            for number in numbers {
                bin.extend_from_slice(&number.to_le_bytes());
            }
            views.push(json!({ "buffer": 0, "byteOffset": start, "byteLength": bin.len() - start }));
            let mut accessor = json!({ "bufferView": views.len() - 1, "componentType": 5126, "count": numbers.len() / components, "type": kind });
            if bounds {
                accessor["min"] = json!([numbers.first()]);
                accessor["max"] = json!([numbers.last()]);
            }
            accessors.push(accessor);
            accessors.len() - 1
        };
        let times: Vec<f32> = (0..self.frames()).map(|frame| frame as f32 / self.fps).collect();
        let input = add(&times, "SCALAR", 1, true);
        let (mut samplers, mut channels) = (Vec::new(), Vec::new());
        let mut track = |output: usize, joint: usize, path: &str| {
            samplers.push(json!({ "input": input, "output": output, "interpolation": "LINEAR" }));
            channels.push(json!({ "sampler": samplers.len() - 1, "target": { "node": joint, "path": path } }));
        };
        for (joint, rotations) in self.rotations.iter().enumerate().filter(|(_, track)| !track.is_empty()) {
            // A quaternion and its opposite are the same turn, but not on the way between two.
            let mut last = [0.0, 0.0, 0.0, 1.0];
            let mut numbers = Vec::with_capacity(rotations.len() * 4);
            for rotation in rotations {
                let length = rotation.iter().map(|x| x * x).sum::<f32>().sqrt();
                let same_side = rotation.iter().zip(&last).map(|(a, b)| a * b).sum::<f32>() >= 0.0;
                let by = if length > 1e-6 { if same_side { 1.0 / length } else { -1.0 / length } } else { 0.0 };
                last = if by == 0.0 { [0.0, 0.0, 0.0, 1.0] } else { rotation.map(|x| x * by) };
                numbers.extend(last);
            }
            track(add(&numbers, "VEC4", 4, false), joint, "rotation");
        }
        for (joint, translations) in self.translations.iter().enumerate().filter(|(_, track)| !track.is_empty()) {
            track(add(translations.as_flattened(), "VEC3", 3, false), joint, "translation");
        }
        let nodes = self.joints.iter().enumerate().map(|(index, joint)| {
            let children: Vec<usize> = self.joints.iter().enumerate().filter(|(_, child)| child.parent == Some(index)).map(|(child, _)| child).collect();
            let mut node = json!({ "name": joint.name, "translation": joint.translation, "rotation": joint.rotation });
            if !children.is_empty() {
                node["children"] = json!(children);
            }
            node
        });
        let nodes: Vec<_> = nodes.collect();
        let roots: Vec<usize> = self.joints.iter().enumerate().filter(|(_, joint)| joint.parent.is_none()).map(|(index, _)| index).collect();
        let document = json!({
            "asset": { "version": "2.0", "generator": "oxide_addon" },
            "scene": 0,
            "scenes": [{ "nodes": roots }],
            "nodes": nodes,
            "skins": [{ "joints": (0..self.joints.len()).collect::<Vec<_>>() }],
            "animations": [{ "name": self.name, "samplers": samplers, "channels": channels }],
            "accessors": accessors,
            "bufferViews": views,
            "buffers": [{ "byteLength": bin.len() }],
        });
        let mut text = document.to_string().into_bytes();
        text.resize(text.len().next_multiple_of(4), b' ');
        bin.resize(bin.len().next_multiple_of(4), 0);
        let mut glb = Vec::with_capacity(28 + text.len() + bin.len());
        let total = 28 + text.len() + bin.len();
        for word in [0x4654_6c67, 2, total as u32, text.len() as u32, 0x4e4f_534a] {
            glb.extend_from_slice(&word.to_le_bytes());
        }
        glb.extend_from_slice(&text);
        for word in [bin.len() as u32, 0x004e_4942] {
            glb.extend_from_slice(&word.to_le_bytes());
        }
        glb.extend_from_slice(&bin);
        Ok(glb)
    }

    /// Writes the `.glb`: whoever reads the file finds it whole.
    pub fn write(&self, file: &std::path::Path) -> Result<(), String> {
        let bytes = self.to_glb()?;
        let say = |error: std::io::Error| format!("cannot write {}: {error}", file.display());
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder).map_err(say)?;
        }
        let new = file.with_extension("glb.new");
        std::fs::write(&new, bytes).map_err(say)?;
        std::fs::rename(&new, file).map_err(say)
    }
}

/// The turn of `angle` radians around an axis.
pub fn turn(axis: [f32; 3], angle: f32) -> [f32; 4] {
    let length = axis.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
    let (sin, cos) = (angle / 2.0).sin_cos();
    [axis[0] / length * sin, axis[1] / length * sin, axis[2] / length * sin, cos]
}

/// A person of 1.7 m in T-pose, with the names of Mixamo: enough for a retarget.
pub fn person() -> Vec<Joint> {
    let mut joints = vec![
        Joint::new("Hips", None, [0.0, 0.95, 0.0]),
        Joint::new("Spine", Some(0), [0.0, 0.1, 0.0]),
        Joint::new("Spine1", Some(1), [0.0, 0.12, 0.0]),
        Joint::new("Spine2", Some(2), [0.0, 0.14, 0.0]),
        Joint::new("Neck", Some(3), [0.0, 0.16, 0.0]),
        Joint::new("Head", Some(4), [0.0, 0.1, 0.0]),
    ];
    // It looks along +Z: its left is +X.
    for (side, x) in [("Left", 1.0), ("Right", -1.0)] {
        let shoulder = joints.len();
        joints.push(Joint::new(&format!("{side}Shoulder"), Some(3), [0.05 * x, 0.12, 0.0]));
        joints.push(Joint::new(&format!("{side}Arm"), Some(shoulder), [0.13 * x, 0.0, 0.0]));
        joints.push(Joint::new(&format!("{side}ForeArm"), Some(shoulder + 1), [0.27 * x, 0.0, 0.0]));
        joints.push(Joint::new(&format!("{side}Hand"), Some(shoulder + 2), [0.25 * x, 0.0, 0.0]));
        let leg = joints.len();
        joints.push(Joint::new(&format!("{side}UpLeg"), Some(0), [0.09 * x, -0.05, 0.0]));
        joints.push(Joint::new(&format!("{side}Leg"), Some(leg), [0.0, -0.41, 0.0]));
        joints.push(Joint::new(&format!("{side}Foot"), Some(leg + 1), [0.0, -0.41, 0.0]));
        joints.push(Joint::new(&format!("{side}ToeBase"), Some(leg + 2), [0.0, -0.06, 0.13]));
    }
    joints
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn clip() -> Clip {
        let joints = person();
        let mut rotations = vec![Vec::new(); joints.len()];
        // The second is the opposite of the same turn.
        rotations[1] = vec![turn([0.0, 0.0, 1.0], 0.1), turn([0.0, 0.0, 1.0], 0.2).map(|x| -x), turn([0.0, 0.0, 1.0], 0.1)];
        let mut translations = vec![Vec::new(); joints.len()];
        translations[0] = vec![[0.0, 0.95, 0.0], [0.0, 0.94, 0.1], [0.0, 0.95, 0.2]];
        Clip { name: "sway".into(), fps: 30.0, joints, rotations, translations }
    }

    #[test]
    fn a_clip_is_a_glb() {
        let glb = clip().to_glb().unwrap();
        let word = |at: usize| u32::from_le_bytes(glb[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!((&glb[..4], word(8)), (&b"glTF"[..], glb.len()));
        let text = word(12);
        let document: Value = serde_json::from_slice(&glb[20..20 + text]).unwrap();
        assert_eq!(document["animations"][0]["channels"].as_array().unwrap().len(), 2);
        assert_eq!(document["nodes"].as_array().unwrap().len(), 22);
        let bin = &glb[28 + text..];
        assert_eq!(bin.len(), word(20 + text));
        // The turns stay on the same side: 3 times, then 3 quaternions.
        let number = |index: usize| f32::from_le_bytes(bin[index * 4..index * 4 + 4].try_into().unwrap());
        assert!(number(3 + 4 + 3) > 0.9 && number(3 + 4 + 2) > 0.09);
    }

    #[test]
    fn a_clip_that_is_wrong_is_refused() {
        let mut short = clip();
        short.rotations[2] = vec![[0.0, 0.0, 0.0, 1.0]];
        assert!(short.to_glb().unwrap_err().contains("different lengths"));
        let mut broken = clip();
        broken.translations[0][1][0] = f32::NAN;
        assert!(broken.to_glb().is_err());
    }
}
