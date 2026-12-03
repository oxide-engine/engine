//! Retarget di base fra scheletri umanoidi.
//!
//! 1. **Ruoli**: le ossa di ogni scheletro si riconoscono dal nome (convenzioni
//!    di Unreal, Mixamo, Blender/Rigify, Unity): bacino, catena della schiena,
//!    collo, testa, clavicole, braccia, gambe, piedi, dita dei piedi. Le
//!    catene di lunghezza diversa (5 vertebre contro 3) si accoppiano in
//!    proporzione.
//! 2. **Orientamento**: dalle pose di riposo si ricavano gli assi del corpo
//!    (su, sinistra, avanti) dei due scheletri e la rotazione che porta l'uno
//!    sull'altro; per ogni osso degli arti, la rotazione che allinea la sua
//!    direzione di riposo (A-pose contro T-pose).
//! 3. **Pose**: a ogni campione (30 al secondo) la rotazione globale di un osso
//!    sorgente rispetto al riposo si trasporta sull'osso bersaglio: la
//!    direzione delle ossa è la stessa, la torsione segue quella sorgente.
//! 4. **Bacino**: lo spostamento si scala con il rapporto delle altezze del
//!    bacino. Se il bersaglio ha un osso radice sopra il bacino (root motion),
//!    la parte orizzontale va alla radice.
//!
//! Le ossa senza ruolo (dita, ossa di torsione) restano a riposo.

use crate::curves::{TransformFields, sample_local, sample_times};
use crate::skeleton::Skeleton;
use bevy::animation::AnimationClip;
use bevy::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Role {
    Hips,
    Spine,
    Neck,
    Head,
    Shoulder(Side),
    UpperArm(Side),
    LowerArm(Side),
    Hand(Side),
    UpperLeg(Side),
    LowerLeg(Side),
    Foot(Side),
    Toes(Side),
}

/// Il nome senza prefissi comuni, in minuscolo.
fn clean(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let lower = lower.rsplit(':').next().unwrap_or(&lower).to_owned();
    for prefix in ["def-", "def_", "bip01 ", "bip001 ", "b_", "j_", "bone_"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return rest.to_owned();
        }
    }
    lower
}

fn side_of(name: &str) -> (Option<Side>, String) {
    let n = name.to_owned();
    for (suffixes, side) in [(["_l", ".l", "-l", " l"], Side::Left), (["_r", ".r", "-r", " r"], Side::Right)] {
        for s in suffixes {
            if let Some(base) = n.strip_suffix(s) {
                return (Some(side), base.to_owned());
            }
        }
    }
    for (prefixes, side) in [(["left", "l_", "l."], Side::Left), (["right", "r_", "r."], Side::Right)] {
        for p in prefixes {
            if let Some(base) = n.strip_prefix(p) {
                return (Some(side), base.trim_start_matches(['_', ' ', '.']).to_owned());
            }
        }
    }
    (None, n)
}

/// Il ruolo di un osso dal nome. `None` per dita, torsioni, IK e accessori.
pub fn role_of(name: &str) -> Option<Role> {
    let cleaned = clean(name);
    if ["twist", "ik_", "ik ", "metacarpal", "thumb", "index", "middle", "ring", "pinky", "leaf", "end", "roll", "pole", "weapon", "prop", "socket"]
        .iter()
        .any(|w| cleaned.contains(w))
    {
        return None;
    }
    let (side, base) = side_of(&cleaned);
    let base = base.replace([' ', '_', '.'], "");
    match side {
        None => {
            if matches!(base.as_str(), "pelvis" | "hips" | "hip") {
                Some(Role::Hips)
            } else if base.starts_with("spine") || base.starts_with("chest") || base.starts_with("upperchest") || base == "torso" {
                Some(Role::Spine)
            } else if base.starts_with("neck") {
                Some(Role::Neck)
            } else if base == "head" {
                Some(Role::Head)
            } else {
                None
            }
        }
        Some(s) => Some(match base.as_str() {
            "clavicle" | "shoulder" | "collar" | "collarbone" => Role::Shoulder(s),
            "upperarm" | "arm" | "uparm" => Role::UpperArm(s),
            "lowerarm" | "forearm" | "elbow" => Role::LowerArm(s),
            "hand" | "wrist" => Role::Hand(s),
            "thigh" | "upleg" | "upperleg" | "leg_upper" => Role::UpperLeg(s),
            "calf" | "leg" | "lowerleg" | "shin" | "knee" => Role::LowerLeg(s),
            "foot" | "ankle" => Role::Foot(s),
            "ball" | "toe" | "toes" | "toebase" => Role::Toes(s),
            _ => return None,
        }),
    }
}

/// Le ossa di uno scheletro per ruolo. Schiena e collo sono catene ordinate
/// dalla radice in su.
#[derive(Clone, Debug, Default)]
pub struct Humanoid {
    pub hips: Option<usize>,
    pub spine: Vec<usize>,
    pub neck: Vec<usize>,
    pub head: Option<usize>,
    pub limbs: Vec<(Role, usize)>,
}

impl Humanoid {
    pub fn detect(skeleton: &Skeleton) -> Self {
        let mut out = Self::default();
        let depth = |mut b: usize| {
            let mut d = 0;
            while let Some(p) = skeleton.bones[b].parent {
                d += 1;
                b = p;
            }
            d
        };
        for (i, bone) in skeleton.bones.iter().enumerate() {
            match role_of(&bone.name) {
                Some(Role::Hips) if out.hips.is_none() => out.hips = Some(i),
                Some(Role::Spine) => out.spine.push(i),
                Some(Role::Neck) => out.neck.push(i),
                Some(Role::Head) if out.head.is_none() => out.head = Some(i),
                Some(role) if !matches!(role, Role::Hips | Role::Head) => {
                    if !out.limbs.iter().any(|(r, _)| *r == role) {
                        out.limbs.push((role, i));
                    }
                }
                _ => {}
            }
        }
        out.spine.sort_by_key(|&b| depth(b));
        out.neck.sort_by_key(|&b| depth(b));
        out
    }

    pub fn limb(&self, role: Role) -> Option<usize> {
        self.limbs.iter().find(|(r, _)| *r == role).map(|(_, b)| *b)
    }

    pub fn is_usable(&self) -> bool {
        self.hips.is_some()
            && self.limb(Role::UpperArm(Side::Left)).is_some()
            && self.limb(Role::UpperArm(Side::Right)).is_some()
            && self.limb(Role::UpperLeg(Side::Left)).is_some()
            && self.limb(Role::UpperLeg(Side::Right)).is_some()
    }
}

/// Le coppie (osso sorgente, osso bersaglio).
pub fn pair_bones(source: &Humanoid, target: &Humanoid) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    if let (Some(s), Some(t)) = (source.hips, target.hips) {
        pairs.push((s, t));
    }
    for (s_chain, t_chain) in [(&source.spine, &target.spine), (&source.neck, &target.neck)] {
        if s_chain.is_empty() {
            continue;
        }
        for (j, &t) in t_chain.iter().enumerate() {
            let k = if t_chain.len() == 1 { s_chain.len() - 1 } else { (j * (s_chain.len() - 1) + (t_chain.len() - 1) / 2) / (t_chain.len() - 1) };
            pairs.push((s_chain[k.min(s_chain.len() - 1)], t));
        }
    }
    if let (Some(s), Some(t)) = (source.head, target.head) {
        pairs.push((s, t));
    }
    for (role, t) in &target.limbs {
        if let Some(s) = source.limb(*role) {
            pairs.push((s, *t));
        }
    }
    pairs
}

/// Assi del corpo nella posa di riposo: (sinistra, su, avanti), come colonne.
fn body_basis(skeleton: &Skeleton, human: &Humanoid, globals: &[Transform]) -> Option<Mat3> {
    let pos = |b: usize| globals[b].translation;
    let hips = pos(human.hips?);
    let top = human.head.or(human.neck.last().copied()).or(human.spine.last().copied())?;
    let up = (pos(top) - hips).normalize_or_zero();
    let left = match (human.limb(Role::UpperLeg(Side::Left)), human.limb(Role::UpperLeg(Side::Right))) {
        (Some(l), Some(r)) => pos(l) - pos(r),
        _ => pos(human.limb(Role::UpperArm(Side::Left))?) - pos(human.limb(Role::UpperArm(Side::Right))?),
    };
    let _ = skeleton;
    let fwd = left.cross(up).normalize_or_zero();
    let left = up.cross(fwd).normalize_or_zero();
    (up != Vec3::ZERO && fwd != Vec3::ZERO).then(|| Mat3::from_cols(left, up, fwd))
}

/// Il primo figlio con un ruolo, per la direzione di un osso.
fn role_child(skeleton: &Skeleton, children: &[Vec<usize>], human: &Humanoid, bone: usize) -> Option<usize> {
    let mapped = |b: usize| {
        human.hips == Some(b) || human.head == Some(b) || human.spine.contains(&b) || human.neck.contains(&b) || human.limbs.iter().any(|(_, x)| *x == b)
    };
    let mut stack: Vec<usize> = children[bone].clone();
    while let Some(c) = stack.pop() {
        if mapped(c) {
            return Some(c);
        }
        stack.extend(children[c].iter().copied());
    }
    let _ = skeleton;
    None
}

pub struct Retargeter {
    pairs: Vec<(usize, usize)>,
    /// Per ogni coppia: correzione di riposo (A⁻¹) dell'osso bersaglio.
    fix: Vec<Quat>,
    align: Quat,
    source_rest: Vec<Transform>,
    target_rest: Vec<Transform>,
    scale: f32,
    source_hips: usize,
    target_hips: usize,
    /// L'osso radice del bersaglio (root motion), se sta sopra il bacino.
    target_root: Option<usize>,
}

impl Retargeter {
    pub fn new(source: &Skeleton, target: &Skeleton, target_root: Option<usize>) -> Result<Self, String> {
        let hs = Humanoid::detect(source);
        let ht = Humanoid::detect(target);
        if !hs.is_usable() {
            return Err("retarget: the source skeleton is not recognized as humanoid".to_owned());
        }
        if !ht.is_usable() {
            return Err("retarget: the model skeleton is not recognized as humanoid".to_owned());
        }
        let source_rest = source.rest_globals();
        let target_rest = target.rest_globals();
        let bs = body_basis(source, &hs, &source_rest).ok_or("retarget: cannot find the body axes of the source")?;
        let bt = body_basis(target, &ht, &target_rest).ok_or("retarget: cannot find the body axes of the model")?;
        let align = Quat::from_mat3(&(bt * bs.transpose())).normalize();
        let pairs = pair_bones(&hs, &ht);
        let source_children = source.children();
        let target_children = target.children();
        let fix = pairs
            .iter()
            .map(|&(s, t)| {
                // Solo per gli arti: la schiena ha direzioni già concordi e le
                // catene accoppiate in proporzione falserebbero la correzione.
                let limb = ht.limbs.iter().any(|(_, b)| *b == t);
                if !limb {
                    return Quat::IDENTITY;
                }
                let (Some(sc), Some(tc)) = (role_child(source, &source_children, &hs, s), role_child(target, &target_children, &ht, t)) else {
                    return Quat::IDENTITY;
                };
                let ds = align * (source_rest[sc].translation - source_rest[s].translation);
                let dt = target_rest[tc].translation - target_rest[t].translation;
                if ds.length_squared() < 1e-10 || dt.length_squared() < 1e-10 {
                    return Quat::IDENTITY;
                }
                // A porta la direzione sorgente (allineata) su quella bersaglio.
                Quat::from_rotation_arc(ds.normalize(), dt.normalize()).inverse()
            })
            .collect();
        let (source_hips, target_hips) = (hs.hips.unwrap(), ht.hips.unwrap());
        let height = |rest: &[Transform], hips: usize, feet: [Option<usize>; 2]| {
            let ground = feet.iter().flatten().map(|&f| rest[f].translation).fold(None, |m: Option<f32>, p| Some(m.map_or(p.y, |m| m.min(p.y))));
            rest[hips].translation.y - ground.unwrap_or(0.0)
        };
        // Altezza del bacino sopra i piedi, misurata lungo l'asse "su" di ciascuno.
        let hs_h = {
            let up = bs.y_axis;
            let hips = source_rest[source_hips].translation.dot(up);
            let feet = [hs.limb(Role::Foot(Side::Left)), hs.limb(Role::Foot(Side::Right))];
            let ground = feet.iter().flatten().map(|&f| source_rest[f].translation.dot(up)).fold(f32::MAX, f32::min);
            if ground == f32::MAX { height(&source_rest, source_hips, [None, None]) } else { hips - ground }
        };
        let ht_h = {
            let up = bt.y_axis;
            let hips = target_rest[target_hips].translation.dot(up);
            let feet = [ht.limb(Role::Foot(Side::Left)), ht.limb(Role::Foot(Side::Right))];
            let ground = feet.iter().flatten().map(|&f| target_rest[f].translation.dot(up)).fold(f32::MAX, f32::min);
            if ground == f32::MAX { height(&target_rest, target_hips, [None, None]) } else { hips - ground }
        };
        let scale = if hs_h.abs() > 1e-5 { (ht_h / hs_h).abs() } else { 1.0 };
        let target_root = target_root.filter(|&r| r != target_hips && target.is_under(target_hips, r));
        Ok(Self { pairs, fix, align, source_rest, target_rest, scale, source_hips, target_hips, target_root })
    }

    pub fn pairs(&self) -> &[(usize, usize)] {
        &self.pairs
    }

    /// Converte `clip` (dello scheletro sorgente) in una clip del bersaglio.
    pub fn retarget(&self, fields: &TransformFields, source: &Skeleton, target: &Skeleton, clip: &AnimationClip, fps: f32) -> AnimationClip {
        let times = sample_times(clip.duration(), fps);
        let n_t = target.bones.len();
        let mut rotations: Vec<Vec<(f32, Quat)>> = vec![Vec::with_capacity(times.len()); n_t];
        let mut hips_translation: Vec<(f32, Vec3)> = Vec::with_capacity(times.len());
        let mut root_translation: Vec<(f32, Vec3)> = Vec::with_capacity(times.len());
        let target_of: Vec<Option<usize>> = {
            let mut v = vec![None; n_t];
            for (k, &(_, t)) in self.pairs.iter().enumerate() {
                v[t] = Some(k);
            }
            v
        };
        let source_hips_rest = self.source_rest[self.source_hips].translation;
        let target_hips_rest = self.target_rest[self.target_hips].translation;
        for &t in &times {
            // Pose globali della sorgente.
            let mut sg: Vec<Transform> = Vec::with_capacity(source.bones.len());
            for bone in &source.bones {
                let local = sample_local(fields, clip, bone.target, bone.rest, t);
                sg.push(match bone.parent {
                    Some(p) => sg[p].mul_transform(local),
                    None => local,
                });
            }
            // Pose globali del bersaglio, dalla radice in giù.
            let mut tg: Vec<Transform> = Vec::with_capacity(n_t);
            let mut hips_world = target_hips_rest;
            {
                let ds = sg[self.source_hips].translation - source_hips_rest;
                hips_world += self.align * ds * self.scale;
            }
            let mut root_offset = Vec3::ZERO;
            for (i, bone) in target.bones.iter().enumerate() {
                let parent = bone.parent.map(|p| tg[p]).unwrap_or(Transform::IDENTITY);
                let mut local = bone.rest;
                if let Some(k) = target_of[i] {
                    let (s, _) = self.pairs[k];
                    let delta = sg[s].rotation * self.source_rest[s].rotation.inverse();
                    let global = (self.align * delta * self.align.inverse() * self.fix[k] * self.target_rest[i].rotation).normalize();
                    local.rotation = (parent.rotation.inverse() * global).normalize();
                }
                if Some(i) == self.target_root {
                    // La parte orizzontale dello spostamento del bacino va qui.
                    let horizontal = Vec3::new(hips_world.x - target_hips_rest.x, 0.0, hips_world.z - target_hips_rest.z);
                    root_offset = horizontal;
                    let parent_inv = parent.compute_affine().inverse();
                    let world = self.target_rest[i].translation + horizontal;
                    local.translation = parent_inv.transform_point3(world);
                    root_translation.push((t, local.translation));
                }
                if i == self.target_hips {
                    let parent_inv = parent.compute_affine().inverse();
                    let world = if self.target_root.is_some() { hips_world } else { hips_world };
                    local.translation = parent_inv.transform_point3(world);
                    hips_translation.push((t, local.translation));
                }
                let _ = root_offset;
                tg.push(parent.mul_transform(local));
                rotations[i].push((t, local.rotation));
            }
        }
        let mut out = AnimationClip::default();
        for (i, bone) in target.bones.iter().enumerate() {
            if let Some(curve) = fields.rotation_curve(std::mem::take(&mut rotations[i])) {
                out.add_variable_curve_to_target(bone.target, curve);
            }
            if i == self.target_hips
                && let Some(curve) = fields.translation_curve(std::mem::take(&mut hips_translation))
            {
                out.add_variable_curve_to_target(bone.target, curve);
            } else if Some(i) == self.target_root
                && let Some(curve) = fields.translation_curve(std::mem::take(&mut root_translation))
            {
                out.add_variable_curve_to_target(bone.target, curve);
            } else if let Some(curve) = fields.translation_curve(vec![(0.0, bone.rest.translation), (clip.duration(), bone.rest.translation)]) {
                // Le altre traslazioni restano a riposo: senza curva Bevy
                // lascerebbe quella dell'ultima clip suonata.
                out.add_variable_curve_to_target(bone.target, curve);
            }
            if let Some(curve) = fields.scale_curve(vec![(0.0, bone.rest.scale), (clip.duration(), bone.rest.scale)]) {
                out.add_variable_curve_to_target(bone.target, curve);
            }
        }
        out.set_duration(clip.duration());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruoli_dai_nomi() {
        assert_eq!(role_of("pelvis"), Some(Role::Hips));
        assert_eq!(role_of("mixamorig:Hips"), Some(Role::Hips));
        assert_eq!(role_of("spine_03"), Some(Role::Spine));
        assert_eq!(role_of("Head"), Some(Role::Head));
        assert_eq!(role_of("upperarm_l"), Some(Role::UpperArm(Side::Left)));
        assert_eq!(role_of("mixamorig:LeftArm"), Some(Role::UpperArm(Side::Left)));
        assert_eq!(role_of("mixamorig:RightForeArm"), Some(Role::LowerArm(Side::Right)));
        assert_eq!(role_of("calf_r"), Some(Role::LowerLeg(Side::Right)));
        assert_eq!(role_of("mixamorig:LeftUpLeg"), Some(Role::UpperLeg(Side::Left)));
        assert_eq!(role_of("mixamorig:LeftLeg"), Some(Role::LowerLeg(Side::Left)));
        assert_eq!(role_of("ball_l"), Some(Role::Toes(Side::Left)));
        assert_eq!(role_of("thigh.L"), Some(Role::UpperLeg(Side::Left)));
        assert_eq!(role_of("lowerarm_twist_01_l"), None);
        assert_eq!(role_of("index_01_l"), None);
        assert_eq!(role_of("ik_foot_root"), None);
    }

    /// Scheletro minimo: bacino, schiena, testa, braccia e gambe. `arm_down`
    /// abbassa le braccia di riposo (A-pose).
    fn rig(prefix: &str, spine: usize, scale: f32, arm_down: f32) -> Skeleton {
        let mut list: Vec<(String, Option<usize>, Transform)> = Vec::new();
        let mut add = |name: String, parent: Option<usize>, t: Vec3, r: Quat| {
            list.push((name, parent, Transform::from_translation(t * scale).with_rotation(r)));
            list.len() - 1
        };
        let root = add(format!("{prefix}root"), None, Vec3::ZERO, Quat::IDENTITY);
        let hips = add("pelvis".into(), Some(root), Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY);
        let mut top = hips;
        for i in 0..spine {
            top = add(format!("spine_0{}", i + 1), Some(top), Vec3::new(0.0, 0.5 / spine as f32, 0.0), Quat::IDENTITY);
        }
        add("head".into(), Some(top), Vec3::new(0.0, 0.2, 0.0), Quat::IDENTITY);
        for (side, x) in [("l", 1.0f32), ("r", -1.0)] {
            let dir = Vec3::new(x * arm_down.cos(), -arm_down.sin(), 0.0);
            let up = add(format!("upperarm_{side}"), Some(top), Vec3::new(0.2 * x, 0.0, 0.0), Quat::IDENTITY);
            let low = add(format!("lowerarm_{side}"), Some(up), dir * 0.3, Quat::IDENTITY);
            add(format!("hand_{side}"), Some(low), dir * 0.3, Quat::IDENTITY);
            let thigh = add(format!("thigh_{side}"), Some(hips), Vec3::new(0.1 * x, 0.0, 0.0), Quat::IDENTITY);
            let calf = add(format!("calf_{side}"), Some(thigh), Vec3::new(0.0, -0.45, 0.0), Quat::IDENTITY);
            add(format!("foot_{side}"), Some(calf), Vec3::new(0.0, -0.45, 0.0), Quat::IDENTITY);
        }
        Skeleton::from_bones(list)
    }

    #[test]
    fn braccio_alzato_resta_alzato() {
        // Sorgente in A-pose (braccia giù di 45°), più grande, 4 vertebre;
        // bersaglio in T-pose con 2 vertebre.
        let source = rig("s_", 4, 1.5, std::f32::consts::FRAC_PI_4);
        let target = rig("t_", 2, 1.0, 0.0);
        let fields = TransformFields::default();
        // La sorgente alza il braccio sinistro in verticale: rotazione di 135°
        // intorno a Z del braccio (da 45° sotto l'orizzontale a verticale).
        let up_l = source.index("upperarm_l").unwrap();
        let mut clip = AnimationClip::default();
        let lift = Quat::from_rotation_z(std::f32::consts::FRAC_PI_4 * 3.0);
        clip.add_variable_curve_to_target(source.bones[up_l].target, fields.rotation_curve(vec![(0.0, lift), (1.0, lift)]).unwrap());
        let hips = source.index("pelvis").unwrap();
        clip.add_variable_curve_to_target(
            source.bones[hips].target,
            fields.translation_curve(vec![(0.0, Vec3::new(0.0, 1.5, 0.0)), (1.0, Vec3::new(0.0, 1.5, 3.0))]).unwrap(),
        );
        let r = Retargeter::new(&source, &target, target.index("t_root")).unwrap();
        let out = r.retarget(&fields, &source, &target, &clip, 30.0);
        // Posa del bersaglio a t = 0,5.
        let mut g: Vec<Transform> = Vec::new();
        for bone in &target.bones {
            let local = sample_local(&fields, &out, bone.target, bone.rest, 0.5);
            g.push(match bone.parent {
                Some(p) => g[p].mul_transform(local),
                None => local,
            });
        }
        let up = target.index("upperarm_l").unwrap();
        let low = target.index("lowerarm_l").unwrap();
        let dir = (g[low].translation - g[up].translation).normalize();
        assert!(dir.dot(Vec3::Y) > 0.99, "il braccio deve puntare in alto: {dir}");
        // Bacino: avanti di 3 m nella sorgente (alta 1,5) = 2 m nel bersaglio,
        // spostati sulla radice; a metà clip 1 m.
        let root = target.index("t_root").unwrap();
        let hips_t = target.index("pelvis").unwrap();
        assert!((g[root].translation.z - 1.0).abs() < 1e-3, "{}", g[root].translation);
        assert!((g[hips_t].translation - Vec3::new(0.0, 1.0, 1.0)).length() < 1e-3, "{}", g[hips_t].translation);
    }
}
