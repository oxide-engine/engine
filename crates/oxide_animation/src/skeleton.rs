//! Lo scheletro di un glTF: nodi con nome, genitore, posa di riposo e
//! `AnimationTargetId` (lo stesso che il loader glTF di Bevy dà alle entità:
//! il percorso dei nomi dalla radice della scena).

use bevy::animation::AnimationTargetId;
use bevy::gltf::{Gltf, GltfNode};
use bevy::prelude::*;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct Bone {
    pub name: String,
    pub parent: Option<usize>,
    /// Trasformazione locale di riposo (quella del nodo nel file).
    pub rest: Transform,
    pub target: AnimationTargetId,
}

/// Nodi in ordine di gerarchia: un genitore viene sempre prima dei figli.
#[derive(Clone, Debug, Default)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
    by_name: HashMap<String, usize>,
    by_target: HashMap<AnimationTargetId, usize>,
}

impl Skeleton {
    /// Da una lista (nome, genitore, riposo) già in ordine di gerarchia.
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

    /// Dai nodi del glTF: le radici sono i nodi che non sono figli di nessuno.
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
            // Le mesh non sono ossa, ma restano nell'albero (non hanno figli di solito).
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

    /// `true` se `bone` è `ancestor` o un suo discendente.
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

    /// Trasformazioni globali di riposo (rispetto alla radice della scena).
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

    /// I figli diretti di ogni osso.
    pub fn children(&self) -> Vec<Vec<usize>> {
        let mut out = vec![Vec::new(); self.bones.len()];
        for (i, bone) in self.bones.iter().enumerate() {
            if let Some(p) = bone.parent {
                out[p].push(i);
            }
        }
        out
    }

    /// Le ossa della maschera: `include` con i discendenti (tutte se vuoto),
    /// meno `exclude` con i discendenti. Nomi sconosciuti: errore.
    pub fn mask(&self, include: &[String], exclude: &[String]) -> Result<Vec<bool>, String> {
        let resolve = |names: &[String]| -> Result<Vec<usize>, String> {
            names.iter().map(|n| self.index(n).ok_or_else(|| format!("mask bone \"{n}\" is not in the model"))).collect()
        };
        let inc = resolve(include)?;
        let exc = resolve(exclude)?;
        Ok((0..self.bones.len())
            .map(|b| (inc.is_empty() || inc.iter().any(|&a| self.is_under(b, a))) && !exc.iter().any(|&a| self.is_under(b, a)))
            .collect())
    }
}
