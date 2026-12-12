//! Vegetazione: dove crescono le piante, il pennello che le mette e le toglie.

use super::brush::{Brush, hash};
use super::data::{PaintedPlant, Plants, Scale, TerrainData};
use super::journal::{Dirty, Edit, PlantEdit};
use bevy::math::{Affine3A, IVec2, Quat, Vec2, Vec3};
use oxide_axes::{UP, over_ground};
use oxide_protocol::terrain::{FoliageType, TerrainDef};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Lato, in metri, dei blocchi in cui si raccolgono le piante.
pub const CELL: f32 = 32.0;
/// Piante di un tipo distribuite da sole attorno alla camera, al massimo: con
/// più densità si vedono meno lontano.
const BUDGET: f32 = 250_000.0;

pub fn cell_of(local: Vec2) -> IVec2 {
    (local / CELL).floor().as_ivec2()
}

/// Un numero in [0, 1) ripetibile.
fn unit(a: u32, b: u32) -> f32 {
    (hash(a, b) >> 8) as f32 / (1u32 << 24) as f32
}

fn bits(p: Vec2) -> (u32, u32) {
    (p.x.to_bits(), p.y.to_bits())
}

/// Pendenza e quota vanno bene alla pianta?
pub fn allowed(data: &TerrainData, scale: &Scale, kind: &FoliageType, local: Vec2) -> bool {
    let grid = scale.to_grid(local);
    let (Some(height), Some(normal)) = (data.height_at(scale, grid), data.normal_at(scale, grid)) else { return false };
    let slope = normal.z.clamp(-1.0, 1.0).acos().to_degrees();
    let within = |v: f32, range: [f32; 2]| v >= range[0] - 1e-3 && v <= range[1] + 1e-3;
    within(slope, kind.slope) && within(height, kind.altitude)
}

/// Una pianta nuova in un punto, con scala e rotazione a caso.
fn seedling(kind: &FoliageType, position: Vec2, seed: u32) -> PaintedPlant {
    let (x, y) = bits(position);
    let t = unit(x ^ seed, y.wrapping_add(1));
    let yaw = if kind.random_yaw { unit(x.wrapping_add(2), y ^ seed) * std::f32::consts::TAU } else { 0.0 };
    PaintedPlant { position, scale: kind.scale[0] + (kind.scale[1] - kind.scale[0]) * t, yaw }
}

/// Le piante che crescono da sole in un blocco. Dipende solo dal terreno: ogni
/// volta che la camera torna qui sono le stesse.
pub fn grow(data: &TerrainData, scale: &Scale, def: &TerrainDef, index: usize, cell: IVec2) -> Vec<PaintedPlant> {
    let kind = &def.foliage[index];
    let Some(layer) = def.layers.iter().position(|l| !kind.layer.is_empty() && l.name == kind.layer) else { return Vec::new() };
    if kind.density <= 0.0 {
        return Vec::new();
    }
    // Una griglia storta: un posto per pianta, spostato a caso nel suo quadrato.
    let side = (CELL / (100.0 / kind.density).sqrt()).round().clamp(1.0, 320.0) as u32;
    let step = CELL / side as f32;
    let seed = hash(index as u32 + 1, 77);
    let corner = cell.as_vec2() * CELL;
    let home = hash(cell.x as u32, cell.y as u32) ^ seed;
    let mut out = Vec::new();
    for i in 0..side * side {
        let place = Vec2::new((i % side) as f32, (i / side) as f32) + Vec2::new(unit(home, i * 3), unit(home, i * 3 + 1));
        let local = corner + place * step;
        let Some(weight) = data.weight_at(scale.to_grid(local), layer) else { continue };
        // Dove il layer sfuma le piante si diradano.
        if weight < kind.layer_threshold || unit(home, i * 3 + 2) > weight || !allowed(data, scale, kind, local) {
            continue;
        }
        out.push(seedling(kind, local, seed));
    }
    out
}

/// Fin dove si distribuiscono da sole le piante di un tipo.
pub fn grow_distance(kind: &FoliageType) -> f32 {
    let limit = (BUDGET * 100.0 / (kind.density.max(1e-3) * std::f32::consts::PI)).sqrt();
    if kind.draw_distance > 0.0 { kind.draw_distance.min(limit) } else { limit }
}

/// La pianta nello spazio del terreno, e la distanza a cui sparisce: ognuna la
/// sua, così il bosco non finisce su una linea.
pub fn transform(data: &TerrainData, scale: &Scale, kind: &FoliageType, plant: &PaintedPlant, reach: f32) -> Option<(Affine3A, f32)> {
    let grid = scale.to_grid(plant.position);
    let height = data.height_at(scale, grid)?;
    let up = UP.lerp(data.normal_at(scale, grid)?, kind.align.clamp(0.0, 1.0)).normalize_or(UP);
    let rotation = Quat::from_rotation_arc(UP, up) * Quat::from_rotation_z(plant.yaw);
    let position = over_ground(plant.position, height) + up * kind.offset * plant.scale;
    let (x, y) = bits(plant.position);
    let distance = if reach > 0.0 { reach * (0.7 + 0.3 * unit(x, y)) } else { 0.0 };
    Some((Affine3A::from_scale_rotation_translation(Vec3::splat(plant.scale), rotation, position), distance))
}

/// Una pennellata di vegetazione: ciò che ha aggiunto e tolto finora.
#[derive(Default)]
pub struct PlantStroke {
    edits: BTreeMap<String, (Vec<PaintedPlant>, Vec<PaintedPlant>)>,
    passes: u32,
}

impl PlantStroke {
    /// Un passaggio. `dt` è il tempo dall'ultimo, in secondi.
    #[allow(clippy::too_many_arguments)]
    pub fn dab(
        &mut self,
        data: &mut TerrainData,
        scale: &Scale,
        kinds: &[&FoliageType],
        center: Vec2,
        brush: &Brush,
        erase: bool,
        dt: f32,
    ) -> Dirty {
        self.passes += 1;
        let passes = self.passes;
        let mut changed = false;
        for kind in kinds {
            let (added, removed) = self.edits.entry(kind.name.clone()).or_default();
            if erase {
                let chance = if brush.strength >= 1.0 { 1.0 } else { brush.strength * 8.0 * dt };
                let Some(plants) = data.plants.get_mut(&kind.name) else { continue };
                let mut gone = Vec::new();
                plants.retain(|p| {
                    let (x, y) = bits(p.position);
                    let hit = p.position.distance(center) < brush.radius && unit(x ^ passes, y) < chance;
                    if hit {
                        gone.push(*p);
                    }
                    !hit
                });
                changed |= !gone.is_empty();
                // Ciò che questa stessa pennellata aveva messo non si ricorda.
                let gone_bits: HashSet<_> = gone.iter().map(|p| bits(p.position)).collect();
                let mine: HashSet<_> = added.iter().map(|p| bits(p.position)).collect();
                added.retain(|p| !gone_bits.contains(&bits(p.position)));
                removed.extend(gone.into_iter().filter(|p| !mine.contains(&bits(p.position))));
            } else {
                let new = scatter(&data.plants, data, scale, kind, center, brush, dt, passes);
                changed |= !new.is_empty();
                added.extend(&new);
                data.plants.entry(kind.name.clone()).or_default().extend(new);
            }
        }
        Dirty { plants: changed, ..Default::default() }
    }

    /// La modifica da registrare per l'annulla.
    pub fn finish(self) -> Edit {
        let plants = self
            .edits
            .into_iter()
            .filter(|(_, (added, removed))| !added.is_empty() || !removed.is_empty())
            .map(|(kind, (added, removed))| PlantEdit { kind, added, removed })
            .collect();
        Edit { plants, ..Default::default() }
    }
}

/// Piante nuove sotto il pennello, finché la densità è quella del tipo.
#[allow(clippy::too_many_arguments)]
fn scatter(
    plants: &Plants,
    data: &TerrainData,
    scale: &Scale,
    kind: &FoliageType,
    center: Vec2,
    brush: &Brush,
    dt: f32,
    pass: u32,
) -> Vec<PaintedPlant> {
    if kind.density <= 0.0 || brush.strength <= 0.0 {
        return Vec::new();
    }
    let area = std::f32::consts::PI * brush.radius * brush.radius;
    let target = (area / 100.0 * kind.density * brush.strength).max(1.0);
    // Distanza minima tra due piante dello stesso tipo: non si ammucchiano.
    let spacing = (100.0 / kind.density).sqrt() * 0.6;
    let cell = |p: Vec2| (p / spacing).floor().as_ivec2();
    let mut near: HashMap<IVec2, Vec<Vec2>> = HashMap::new();
    let mut present = 0.0;
    for p in plants.get(&kind.name).into_iter().flatten() {
        let distance = p.position.distance(center);
        if distance < brush.radius + spacing {
            near.entry(cell(p.position)).or_default().push(p.position);
            present += (distance < brush.radius) as u32 as f32;
        }
    }
    // Il pennello si riempie in circa un terzo di secondo.
    let wanted = ((target - present).max(0.0).min((target * dt * 3.0).max(1.0)).ceil() as u32).min(4096);
    let mut out = Vec::new();
    let (cx, cy) = bits(center);
    for attempt in 0..wanted * 4 {
        if out.len() as u32 >= wanted {
            break;
        }
        let seed = hash(cx ^ pass.wrapping_mul(7919), cy.wrapping_add(attempt));
        let distance = unit(seed, 1).sqrt() * brush.radius;
        if unit(seed, 2) > brush.weight(distance) {
            continue;
        }
        let local = center + Vec2::from_angle(unit(seed, 3) * std::f32::consts::TAU) * distance;
        let home = cell(local);
        let crowded = (-1..=1).any(|y| {
            (-1..=1).any(|x| near.get(&(home + IVec2::new(x, y))).is_some_and(|c| c.iter().any(|p| p.distance(local) < spacing)))
        });
        if crowded || !allowed(data, scale, kind, local) {
            continue;
        }
        near.entry(home).or_default().push(local);
        out.push(seedling(kind, local, seed));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Content;
    use std::sync::Arc;

    fn flat() -> (TerrainDef, TerrainData) {
        let mut def = TerrainDef { chunks: [2, 2], ..Default::default() };
        def.foliage = vec![FoliageType { name: "Bush".into(), layer: "Grass".into(), density: 20.0, ..Default::default() }];
        let data = TerrainData::flat(&def);
        (def, data)
    }

    #[test]
    fn layers_grow_the_wanted_density_and_always_the_same_plants() {
        let (def, data) = flat();
        let scale = Scale::new(&def);
        let plants = grow(&data, &scale, &def, 0, IVec2::ZERO);
        let expected = CELL * CELL / 100.0 * 20.0;
        assert!((plants.len() as f32 - expected).abs() < expected * 0.1, "{}", plants.len());
        assert_eq!(plants, grow(&data, &scale, &def, 0, IVec2::ZERO));
        assert_ne!(plants, grow(&data, &scale, &def, 0, IVec2::new(1, 0)));
        // Fuori dal terreno niente.
        assert!(grow(&data, &scale, &def, 0, IVec2::splat(40)).is_empty());
    }

    /// A plant stands on the ground with its top towards +Z; a positive yaw
    /// turns its front (+X) to the right (+Y).
    #[test]
    fn plants_stand_on_the_ground() {
        let (def, data) = flat();
        let plant = PaintedPlant { position: Vec2::new(4.0, -7.0), scale: 2.0, yaw: std::f32::consts::FRAC_PI_2 };
        let (at, _) = transform(&data, &Scale::new(&def), &def.foliage[0], &plant, 0.0).unwrap();
        assert!(at.transform_point3(Vec3::Z).abs_diff_eq(Vec3::new(4.0, -7.0, 2.0), 0.02));
        assert!(at.transform_vector3(Vec3::X).abs_diff_eq(Vec3::Y * 2.0, 1e-4));
    }

    #[test]
    fn strokes_fill_up_erase_and_undo() {
        let (def, data) = flat();
        let scale = Scale::new(&def);
        let mut content = Content { def: def.clone(), data: Arc::new(data) };
        let brush = Brush { radius: 10.0, strength: 1.0, falloff: 0.2 };
        let kinds = [&def.foliage[0]];
        let mut stroke = PlantStroke::default();
        for _ in 0..60 {
            stroke.dab(Arc::make_mut(&mut content.data), &scale, &kinds, Vec2::ZERO, &brush, false, 0.05);
        }
        let count = content.data.plants["Bush"].len();
        assert!((30..=64).contains(&count), "{count}");
        let paint = stroke.finish();

        let mut stroke = PlantStroke::default();
        stroke.dab(Arc::make_mut(&mut content.data), &scale, &kinds, Vec2::new(8.0, 0.0), &brush, true, 0.05);
        let left = content.data.plants["Bush"].len();
        assert!(left < count && left > 0);
        stroke.finish().undo(&mut content);
        assert_eq!(content.data.plants["Bush"].len(), count);
        paint.undo(&mut content);
        assert_eq!(content.data.plants.get("Bush").map_or(0, Vec::len), 0);
    }

    #[test]
    fn slopes_outside_the_range_stay_empty() {
        let (mut def, data) = flat();
        def.foliage[0].slope = [20.0, 60.0];
        assert!(grow(&data, &Scale::new(&def), &def, 0, IVec2::ZERO).is_empty());
    }
}
