//! IK dei piedi sul terreno: i piedi si appoggiano su pendii e gradini, il
//! bacino scende quanto serve al piede più basso.
//!
//! L'animazione è fatta su un pavimento piano, il piano dell'origine del
//! modello (il genitore dell'osso radice). Per ogni piede si lancia un raggio
//! verticale nel punto del piede animato e si misura quanto il suolo vero sta
//! sopra o sotto quel piano: il piede si sposta di tanto, e conserva la sua
//! altezza dal suolo. Così un piede alzato nel passo resta alzato (non serve
//! capire quando un piede è in appoggio) e su un piano non cambia niente.
//!
//! Il bacino scende del dislivello del piede più basso (fino a
//! `max_pelvis_drop`): sul gradino la gamba di sotto arriva a terra senza
//! stendersi. Il piede si gira verso la normale del suolo, entro
//! `max_foot_angle`. Tutto si smorza nel tempo, e in aria (character
//! controller non a terra) il peso va a zero.
//!
//! Gira dopo il root motion e prima di [`solve_ik`](crate::ik::solve_ik): le
//! catene `TwoBoneIk` dell'utente (le mani) partono dalla posa con i piedi
//! già appoggiati.

use crate::animator::AnimatorRuntime;
use crate::ik::{global_of, solve_two_bone};
use bevy::prelude::*;
use oxide_physics::{CharacterState, PhysicsQuery, QueryFilter};

/// I piedi del personaggio sul suolo della fisica.
#[derive(Component, Reflect, Clone, Debug)]
#[reflect(Component, Default, Clone)]
pub struct FootIk {
    pub enabled: bool,
    /// L'osso che si abbassa (il bacino).
    pub pelvis: String,
    pub legs: Vec<FootIkLeg>,
    /// Da quanto sopra il piede parte il raggio (metri): i gradini più alti
    /// di così non si vedono.
    pub ray_above: f32,
    /// Quanto sotto il piano dell'animazione si cerca il suolo (metri).
    pub ray_below: f32,
    /// Quanto può scendere il bacino (metri).
    pub max_pelvis_drop: f32,
    /// Quanto può salire un piede sopra la sua posa animata (metri).
    pub max_foot_raise: f32,
    /// Angolo massimo del piede rispetto al piano (gradi).
    pub max_foot_angle: f32,
    /// Davanti del personaggio nello spazio dell'entità animata: le
    /// ginocchia si piegano da questa parte se la posa è a gamba tesa.
    pub forward: Vec3,
    /// Secondi per seguire un cambio di suolo o di peso.
    pub smoothing: f32,
    /// 0 = animazione, 1 = piedi sul suolo.
    pub weight: f32,
    /// Bit dei layer di collisione del suolo; `None` = tutti.
    pub ground_layers: Option<u32>,
    #[reflect(ignore)]
    pub state: FootIkState,
}

/// Una gamba: coscia, ginocchio, piede.
#[derive(Reflect, Clone, Debug, Default)]
pub struct FootIkLeg {
    pub thigh: String,
    pub calf: String,
    pub foot: String,
}

/// Valori smorzati fra un frame e l'altro.
#[derive(Clone, Debug, Default)]
pub struct FootIkState {
    pub weight: f32,
    /// Spostamento del bacino lungo Y (metri, ≤ 0).
    pub pelvis: f32,
    /// Per gamba: dislivello del suolo e normale.
    pub feet: Vec<(f32, Vec3)>,
}

impl Default for FootIk {
    fn default() -> Self {
        Self {
            enabled: true,
            pelvis: "pelvis".into(),
            legs: vec![
                FootIkLeg { thigh: "thigh_l".into(), calf: "calf_l".into(), foot: "foot_l".into() },
                FootIkLeg { thigh: "thigh_r".into(), calf: "calf_r".into(), foot: "foot_r".into() },
            ],
            ray_above: 0.5,
            ray_below: 0.6,
            max_pelvis_drop: 0.45,
            max_foot_raise: 0.5,
            max_foot_angle: 30.0,
            forward: Vec3::NEG_Z,
            smoothing: 0.08,
            weight: 1.0,
            ground_layers: None,
            state: FootIkState::default(),
        }
    }
}

impl FootIk {
    /// Le osse con i nomi di Mixamo (`mixamorig:` compreso).
    pub fn mixamo() -> Self {
        Self {
            pelvis: "mixamorig:Hips".into(),
            legs: vec![
                FootIkLeg { thigh: "mixamorig:LeftUpLeg".into(), calf: "mixamorig:LeftLeg".into(), foot: "mixamorig:LeftFoot".into() },
                FootIkLeg { thigh: "mixamorig:RightUpLeg".into(), calf: "mixamorig:RightLeg".into(), foot: "mixamorig:RightFoot".into() },
            ],
            ..default()
        }
    }
}

/// Il suolo sotto un piede: quota del contatto e normale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ground {
    pub height: f32,
    pub normal: Vec3,
}

/// Dislivelli dei piedi rispetto al piano dell'animazione e discesa del
/// bacino. Un piede senza suolo sotto resta com'è; nessun piede sale più di
/// `max_raise`. Il bacino scende del dislivello più basso (mai sale: sui
/// gradini in salita lo alza già il character controller).
pub fn plan(ground_y: f32, feet: &[Option<Ground>], max_drop: f32, max_raise: f32) -> (f32, Vec<f32>) {
    let deltas: Vec<f32> = feet.iter().map(|g| g.map_or(0.0, |g| (g.height - ground_y).clamp(-max_drop, max_raise))).collect();
    let lowest = deltas.iter().copied().fold(0.0f32, f32::min);
    (lowest.max(-max_drop), deltas)
}

/// La rotazione nel mondo che allinea il piede alla normale del suolo, entro
/// `max_angle` gradi.
pub fn tilt(normal: Vec3, max_angle: f32) -> Quat {
    let normal = normal.normalize_or(Vec3::Y);
    if normal.y <= 0.0 {
        return Quat::IDENTITY;
    }
    let angle = Vec3::Y.angle_between(normal);
    let max = max_angle.max(0.0).to_radians();
    let full = Quat::from_rotation_arc(Vec3::Y, normal);
    if angle > max && angle > 1e-6 { Quat::IDENTITY.slerp(full, max / angle) } else { full }
}

/// Il polo del ginocchio: dalla parte dove la posa lo piega già, o davanti
/// se la gamba è tesa.
pub fn knee_pole(hip: Vec3, knee: Vec3, foot: Vec3, forward: Vec3) -> Vec3 {
    let length = (knee - hip).length() + (foot - knee).length();
    let bent = knee - (hip + foot) * 0.5;
    let toward = (bent + forward.normalize_or(Vec3::NEG_Z) * 0.05 * length).normalize_or(forward);
    knee + toward * length
}

/// Il primo `CharacterState` dall'entità in su: dice se il personaggio è a terra.
fn grounded(entity: Entity, states: &Query<&CharacterState>, parents: &Query<&ChildOf>) -> Option<bool> {
    let mut cursor = Some(entity);
    while let Some(e) = cursor {
        if let Ok(state) = states.get(e) {
            return Some(state.grounded);
        }
        cursor = parents.get(e).ok().map(ChildOf::parent);
    }
    None
}

/// Piedi e bacino di tutti i personaggi con `FootIk`, in parallelo.
#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_foot_ik(
    time: Res<Time>,
    mut animators: Query<(Entity, &AnimatorRuntime, &mut FootIk)>,
    transforms: Query<&mut Transform>,
    parents: Query<&ChildOf>,
    globals: Query<&GlobalTransform>,
    states: Query<&CharacterState>,
    physics: PhysicsQuery,
) {
    let dt = time.delta_secs();
    animators.par_iter_mut().for_each(|(entity, runtime, mut foot_ik)| {
        let Some(compiled) = &runtime.compiled else { return };
        let bone = |name: &str| compiled.skeleton.index(name).and_then(|i| runtime.bones.get(i).copied().flatten());
        // SAFETY: come in `solve_ik`: ogni osso è di un solo scheletro e ogni
        // scheletro di una sola entità animata; si scrivono solo ossa sue.
        let transforms: &Query<&mut Transform> = &transforms;
        let get = |e: Entity| -> Option<Mut<Transform>> { unsafe { transforms.get_unchecked(e).ok() } };
        let global = |e: Entity| global_of(e, transforms, &parents, &globals, entity);

        let ik = foot_ik.as_mut();
        let k = if ik.smoothing > 0.0 { (dt / ik.smoothing).min(1.0) } else { 1.0 };
        let wanted = if ik.enabled && grounded(entity, &states, &parents) != Some(false) { ik.weight.clamp(0.0, 1.0) } else { 0.0 };
        ik.state.weight += (wanted - ik.state.weight) * k;
        ik.state.feet.resize(ik.legs.len(), (0.0, Vec3::Y));
        if ik.state.weight <= 1e-3 {
            ik.state.pelvis = 0.0;
            ik.state.feet.iter_mut().for_each(|f| *f = (0.0, Vec3::Y));
            return;
        }

        // Il piano dell'animazione: l'origine del genitore dell'osso radice.
        let Some(root) = compiled.skeleton.bones.iter().position(|b| b.parent.is_none()) else { return };
        let frame = runtime.bones[root].and_then(|r| parents.get(r).ok()).map(ChildOf::parent).or(runtime.player);
        let Some(frame) = frame.and_then(|f| global(f)) else { return };
        let ground_y = frame.translation.y;
        let body = global(entity).unwrap_or_default();
        let forward = body.rotation * ik.forward;

        // Ossa delle gambe e suolo sotto ogni piede.
        let mut exclude = vec![entity];
        let mut cursor = parents.get(entity).ok().map(ChildOf::parent);
        while let Some(e) = cursor {
            exclude.push(e);
            cursor = parents.get(e).ok().map(ChildOf::parent);
        }
        let mut filter = QueryFilter::excluding(exclude).without_sensors();
        filter.layers = ik.ground_layers;
        let legs: Vec<Option<(Entity, Entity, Entity)>> = ik.legs.iter().map(|leg| Some((bone(&leg.thigh)?, bone(&leg.calf)?, bone(&leg.foot)?))).collect();
        let grounds: Vec<Option<Ground>> = legs
            .iter()
            .map(|leg| {
                let (_, _, foot) = (*leg)?;
                let at = global(foot)?.translation;
                let origin = Vec3::new(at.x, at.y.max(ground_y) + ik.ray_above, at.z);
                let reach = origin.y - ground_y + ik.ray_below;
                let hit = physics.raycast(origin, Dir3::NEG_Y, reach, &filter)?;
                // Partito dentro un collider: il suolo è più alto del raggio.
                (hit.distance > 0.0).then_some(Ground { height: hit.point.y, normal: hit.normal })
            })
            .collect();
        let (pelvis, deltas) = plan(ground_y, &grounds, ik.max_pelvis_drop, ik.max_foot_raise);
        ik.state.pelvis += (pelvis - ik.state.pelvis) * k;
        for (i, delta) in deltas.iter().enumerate() {
            let normal = grounds[i].map_or(Vec3::Y, |g| g.normal);
            let (d, n) = &mut ik.state.feet[i];
            *d += (delta - *d) * k;
            *n = n.lerp(normal, k).normalize_or(Vec3::Y);
        }
        let weight = ik.state.weight;

        // Il bacino scende lungo Y del mondo.
        if let Some(p) = bone(&ik.pelvis)
            && let Some(parent) = parents.get(p).ok().and_then(|c| global(c.parent()))
            && let Some(mut t) = get(p)
        {
            let world = Vec3::Y * ik.state.pelvis * weight;
            t.translation += (parent.rotation.inverse() * world) / parent.scale.max(Vec3::splat(1e-6));
        }

        // Le gambe: il piede animato spostato del dislivello del suo suolo.
        for (i, leg) in legs.iter().enumerate() {
            let Some((ra, rb, rc)) = *leg else { continue };
            let (Some(ga), Some(gb), Some(gc)) = (global(ra), global(rb), global(rc)) else { continue };
            let (delta, normal) = ik.state.feet[i];
            // Dopo la discesa del bacino il piede animato è sceso con lui.
            let animated = gc.translation - Vec3::Y * ik.state.pelvis * weight;
            let target = animated + Vec3::Y * delta * weight;
            let pole = knee_pole(ga.translation, gb.translation, gc.translation, forward);
            let (r_root, r_mid) = solve_two_bone(ga.translation, gb.translation, gc.translation, target, pole);
            let parent_a = ga.rotation * get(ra).map(|t| t.rotation).unwrap_or_default().inverse();
            let new_ga = r_root * ga.rotation;
            let new_gb = r_mid * r_root * gb.rotation;
            let foot = Quat::IDENTITY.slerp(tilt(normal, ik.max_foot_angle), weight) * gc.rotation;
            if let Some(mut t) = get(ra) {
                t.rotation = (parent_a.inverse() * new_ga).normalize();
            }
            if let Some(mut t) = get(rb) {
                t.rotation = (new_ga.inverse() * new_gb).normalize();
            }
            if let Some(mut t) = get(rc) {
                t.rotation = (new_gb.inverse() * foot).normalize();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn su_un_piano_non_cambia_niente() {
        let flat = Some(Ground { height: 0.0, normal: Vec3::Y });
        assert_eq!(plan(0.0, &[flat, flat], 0.45, 0.5), (0.0, vec![0.0, 0.0]));
        assert_eq!(tilt(Vec3::Y, 30.0), Quat::IDENTITY);
    }

    #[test]
    fn sul_gradino_il_bacino_scende_per_il_piede_di_sotto() {
        // Il personaggio sta sul gradino (piano a 0,25), un piede è giù.
        let up = Some(Ground { height: 0.25, normal: Vec3::Y });
        let down = Some(Ground { height: 0.0, normal: Vec3::Y });
        let (pelvis, deltas) = plan(0.25, &[up, down], 0.45, 0.5);
        assert!((pelvis + 0.25).abs() < 1e-6 && deltas[0] == 0.0 && (deltas[1] + 0.25).abs() < 1e-6);
        // Troppo in basso: il bacino si ferma, il piede no oltre il limite.
        let (pelvis, deltas) = plan(1.0, &[up, down], 0.45, 0.5);
        assert_eq!(pelvis, -0.45);
        assert_eq!(deltas[1], -0.45);
        // Senza suolo sotto (bordo nel vuoto) il piede resta animato.
        assert_eq!(plan(0.0, &[None, up], 0.45, 0.5), (0.0, vec![0.0, 0.25]));
    }

    #[test]
    fn il_piede_segue_il_pendio_fino_al_limite() {
        let slope = Vec3::new(-15f32.to_radians().sin(), 15f32.to_radians().cos(), 0.0);
        let q = tilt(slope, 30.0);
        assert!((q * Vec3::Y - slope).length() < 1e-5);
        let steep = Vec3::new(-60f32.to_radians().sin(), 60f32.to_radians().cos(), 0.0);
        let q = tilt(steep, 30.0);
        assert!(((q * Vec3::Y).angle_between(Vec3::Y).to_degrees() - 30.0).abs() < 1e-3);
        // Un soffitto non gira il piede.
        assert_eq!(tilt(Vec3::NEG_Y, 30.0), Quat::IDENTITY);
    }

    #[test]
    fn il_ginocchio_si_piega_davanti_anche_a_gamba_tesa() {
        let (hip, knee, foot) = (Vec3::new(0.0, 0.9, 0.0), Vec3::new(0.0, 0.5, 0.0), Vec3::new(0.0, 0.1, 0.0));
        let pole = knee_pole(hip, knee, foot, Vec3::NEG_Z);
        assert!(pole.z < -0.5, "{pole}");
        // Ginocchio già piegato all'indietro (posa strana): il polo lo segue.
        let back = knee_pole(hip, Vec3::new(0.0, 0.5, 0.2), foot, Vec3::NEG_Z);
        assert!(back.z > 0.0, "{back}");
        // Il solver porta il piede sul bersaglio più in alto con il ginocchio davanti.
        let target = foot + Vec3::Y * 0.25;
        let (r_root, r_mid) = solve_two_bone(hip, knee, foot, target, pole);
        let nb = hip + r_root * (knee - hip);
        let nc = nb + r_mid * (r_root * (foot - knee));
        assert!((nc - target).length() < 1e-3 && nb.z < 0.0, "{nb} {nc}");
    }
}
