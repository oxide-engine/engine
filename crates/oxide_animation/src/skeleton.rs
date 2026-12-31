//! The skeleton of a glTF: named nodes, parent, rest pose and
//! `AnimationTargetId` (the same that Bevy's glTF loader gives to entities:
//! the path of names from the scene root).

use bevy::animation::AnimationTargetId;
use bevy::gltf::{Gltf, GltfNode};
use bevy::prelude::*;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct Bone {
    pub name: String,
    pub parent: Option<usize>,
    /// Local rest transform (the node's in the file).
    pub rest: Transform,
    pub target: AnimationTargetId,
}

/// Nodes in hierarchy order: a parent always comes before its children.
#[derive(Clone, Debug, Default)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
    by_name: HashMap<String, usize>,
    by_target: HashMap<AnimationTargetId, usize>,
}

impl Skeleton {
    /// From a list (name, parent, rest) already in hierarchy order.
    pub fn from_bones(list: Vec<(String, Option<usize>, Transform)>) -> Self {
        let mut bones: Vec<Bone> = Vec::with_capacity(list.len());
        for (name, parent, rest) in list {
            let mut path: Vec<Name> = Vec::new();
            let mut cursor = parent;
            while let Some(p) = cursor {
                path.push(Name::new(bones[p].name.clone()));
                cursor = bones[p].parent;
            }
            path.reverse();
            path.push(Name::new(name.clone()));
            bones.push(Bone { target: AnimationTargetId::from_names(path.iter()), name, parent, rest });
        }
        let by_name = bones.iter().enumerate().map(|(i, b)| (b.name.clone(), i)).collect();
        let by_target = bones.iter().enumerate().map(|(i, b)| (b.target, i)).collect();
        Self { bones, by_name, by_target }
    }

    /// From the glTF nodes: the roots are the nodes that are nobody's children.
    pub fn from_gltf(gltf: &Gltf, nodes: &Assets<GltfNode>) -> Option<Self> {
        let all: Vec<&GltfNode> = gltf.nodes.iter().map(|h| nodes.get(h)).collect::<Option<_>>()?;
        let mut is_child = vec![false; all.len()];
        for node in &all {
            for child in &node.children {
                if let Some(c) = nodes.get(child) {
                    is_child[c.index] = true;
                }
            }
        }
        let mut list = Vec::new();
        let mut stack: Vec<(usize, Option<usize>)> = all.iter().filter(|n| !is_child[n.index]).rev().map(|n| (n.index, None)).collect();
        while let Some((index, parent)) = stack.pop() {
            let Some(node) = all.iter().find(|n| n.index == index) else { continue };
            // Meshes are not bones, but they stay in the tree (they usually have no children).
            list.push((node.name.clone(), parent, node.transform));
            let me = list.len() - 1;
            for child in node.children.iter().rev() {
                if let Some(c) = nodes.get(child) {
                    stack.push((c.index, Some(me)));
                }
            }
        }
        Some(Self::from_bones(list))
    }

    pub fn index(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }

    pub fn by_target(&self, target: &AnimationTargetId) -> Option<usize> {
        self.by_target.get(target).copied()
    }

    /// From the parent of a bone to the model, at rest.
    pub fn above_at_rest(&self, bone: usize) -> Transform {
        self.bones[bone].parent.map_or(Transform::IDENTITY, |parent| self.above_at_rest(parent) * self.bones[parent].rest)
    }

    /// `true` if `bone` is `ancestor` or one of its descendants.
    pub fn is_under(&self, bone: usize, ancestor: usize) -> bool {
        let mut cursor = Some(bone);
        while let Some(b) = cursor {
            if b == ancestor {
                return true;
            }
            cursor = self.bones[b].parent;
        }
        false
    }

    /// Global rest transforms (relative to the scene root).
    pub fn rest_globals(&self) -> Vec<Transform> {
        let mut out: Vec<Transform> = Vec::with_capacity(self.bones.len());
        for bone in &self.bones {
            let global = match bone.parent {
                Some(p) => out[p].mul_transform(bone.rest),
                None => bone.rest,
            };
            out.push(global);
        }
        out
    }

    /// The direct children of each bone.
    pub fn children(&self) -> Vec<Vec<usize>> {
        let mut out = vec![Vec::new(); self.bones.len()];
        for (i, bone) in self.bones.iter().enumerate() {
            if let Some(p) = bone.parent {
                out[p].push(i);
            }
        }
        out
    }

    /// How much of each bone a mask takes: `include` with descendants (all if
    /// empty), minus `exclude` with descendants. From the bones of `include` down,
    /// it grows to 1 in `steps` bones. Unknown names: error.
    pub fn mask(&self, include: &[String], exclude: &[String], steps: u32) -> Result<Vec<f32>, String> {
        let resolve = |names: &[String]| -> Result<Vec<usize>, String> {
            names.iter().map(|n| self.index(n).ok_or_else(|| format!("mask bone \"{n}\" is not in the model"))).collect()
        };
        let inc = resolve(include)?;
        let exc = resolve(exclude)?;
        let mut out: Vec<f32> = Vec::with_capacity(self.bones.len());
        let step = 1.0 / steps.max(1) as f32;
        for (b, bone) in self.bones.iter().enumerate() {
            let above = bone.parent.map_or(0.0, |p| out[p]);
            out.push(if inc.is_empty() {
                1.0
            } else if inc.contains(&b) || above > 0.0 {
                (above + step).min(1.0)
            } else {
                0.0
            });
        }
        for b in 0..self.bones.len() {
            if exc.iter().any(|&a| self.is_under(b, a)) {
                out[b] = 0.0;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mask_grows_along_the_bones() {
        let bone = |name: &str, parent| (name.to_owned(), parent, Transform::IDENTITY);
        let skeleton = Skeleton::from_bones(vec![bone("root", None), bone("spine", Some(0)), bone("chest", Some(1)), bone("arm", Some(2)), bone("hand", Some(3)), bone("leg", Some(0))]);
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert_eq!(skeleton.mask(&names(&["spine"]), &[], 1).unwrap(), [0.0, 1.0, 1.0, 1.0, 1.0, 0.0]);
        assert_eq!(skeleton.mask(&names(&["spine"]), &names(&["hand"]), 2).unwrap(), [0.0, 0.5, 1.0, 1.0, 0.0, 0.0]);
        assert_eq!(skeleton.mask(&[], &names(&["leg"]), 3).unwrap(), [1.0, 1.0, 1.0, 1.0, 1.0, 0.0]);
        assert!(skeleton.mask(&names(&["tail"]), &[], 1).is_err());
    }
}
