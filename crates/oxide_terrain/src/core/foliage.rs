//! Vegetation: where plants grow, the brush that places and removes them.

use super::brush::{Brush, hash};
use super::data::{PaintedPlant, Plants, Scale, TerrainData};
use super::journal::{Dirty, Edit, PlantEdit};
use bevy::math::{Affine3A, IVec2, Quat, Vec2, Vec3};
use oxide_axes::{UP, over_ground};
use oxide_protocol::terrain::{FoliageType, TerrainDef};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Side, in metres, of the blocks in which plants are gathered.
pub const CELL: f32 = 32.0;
/// Plants of a type spread on their own around the camera, at most: with
/// more density they are seen less far.
const BUDGET: f32 = 250_000.0;

pub fn cell_of(local: Vec2) -> IVec2 {
    (local / CELL).floor().as_ivec2()
}

/// A repeatable number in [0, 1).
fn unit(a: u32, b: u32) -> f32 {
    (hash(a, b) >> 8) as f32 / (1u32 << 24) as f32
}

fn bits(p: Vec2) -> (u32, u32) {
    (p.x.to_bits(), p.y.to_bits())
}

/// Do slope and height suit the plant?
pub fn allowed(data: &TerrainData, scale: &Scale, kind: &FoliageType, local: Vec2) -> bool {
    let grid = scale.to_grid(local);
    let (Some(height), Some(normal)) = (data.height_at(scale, grid), data.normal_at(scale, grid)) else { return false };
    let slope = normal.z.clamp(-1.0, 1.0).acos().to_degrees();
    let within = |v: f32, range: [f32; 2]| v >= range[0] - 1e-3 && v <= range[1] + 1e-3;
    within(slope, kind.slope) && within(height, kind.altitude)
}

/// A new plant at a point, with random scale and rotation.
fn seedling(kind: &FoliageType, position: Vec2, seed: u32) -> PaintedPlant {
    let (x, y) = bits(position);
    let t = unit(x ^ seed, y.wrapping_add(1));
    let yaw = if kind.random_yaw { unit(x.wrapping_add(2), y ^ seed) * std::f32::consts::TAU } else { 0.0 };
    PaintedPlant { position, scale: kind.scale[0] + (kind.scale[1] - kind.scale[0]) * t, yaw }
}

/// Smooth noise in 0..1 over the ground, one bump every `size` metres: where a
/// plant with `patches` grows thick and where it thins out. It depends only on
/// the place and on `size`, so plants with the same size share their patches.
fn patch_noise(local: Vec2, size: f32) -> f32 {
    let seed = size.max(0.1).to_bits();
    let octave = |p: Vec2, salt: u32| -> f32 {
        let cell = p.floor();
        let f = p - cell;
        let f = f * f * (Vec2::splat(3.0) - 2.0 * f);
        let corner = |dx: i32, dy: i32| unit(hash((cell.x as i32 + dx) as u32, (cell.y as i32 + dy) as u32), seed ^ salt);
        let low = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * f.x;
        let high = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * f.x;
        low + (high - low) * f.y
    };
    let p = local / size.max(0.1);
    // A second, finer layer breaks the round shapes of the first.
    (octave(p, 0x51) * 0.7 + octave(p * 2.7 + Vec2::new(13.1, 7.7), 0xa3) * 0.3).clamp(0.0, 1.0)
}

/// The share of the plants of `kind` that grow at `local`, for its patches: 1
/// everywhere when it has none.
pub fn patch_share(kind: &FoliageType, local: Vec2) -> f32 {
    let patches = kind.patches.clamp(0.0, 1.0);
    if patches <= 0.0 {
        return 1.0;
    }
    let noise = patch_noise(local, kind.patch_size);
    let noise = if kind.patch_gaps { 1.0 - noise } else { noise };
    // Thick above the middle of the noise, thin below, with a soft edge.
    let inside = ((noise - 0.4) / 0.2).clamp(0.0, 1.0);
    let inside = inside * inside * (3.0 - 2.0 * inside);
    1.0 - patches * (1.0 - inside)
}

/// The plants that grow on their own in a block. It depends only on the terrain: every
/// time the camera comes back here they are the same.
pub fn grow(data: &TerrainData, scale: &Scale, def: &TerrainDef, index: usize, cell: IVec2) -> Vec<PaintedPlant> {
    let kind = &def.foliage[index];
    let Some(layer) = def.layers.iter().position(|l| !kind.layer.is_empty() && l.name == kind.layer) else { return Vec::new() };
    if kind.density <= 0.0 {
        return Vec::new();
    }
    // A crooked grid: one spot per plant, randomly shifted inside its square.
    let side = (CELL / (100.0 / kind.density).sqrt()).round().clamp(1.0, 320.0) as u32;
    let step = CELL / side as f32;
    // The plant's own id, not its place in the list: a plant added or removed
    // elsewhere leaves these where they are.
    let seed = hash(kind.id, 77);
    let corner = cell.as_vec2() * CELL;
    let home = hash(cell.x as u32, cell.y as u32) ^ seed;
    let mut out = Vec::new();
    for i in 0..side * side {
        let place = Vec2::new((i % side) as f32, (i / side) as f32) + Vec2::new(unit(home, i * 3), unit(home, i * 3 + 1));
        let local = corner + place * step;
        let Some(weight) = data.weight_at(scale.to_grid(local), layer) else { continue };
        // Where the layer fades, the plants thin out.
        if weight < kind.layer_threshold || unit(home, i * 3 + 2) > weight || !allowed(data, scale, kind, local) {
            continue;
        }
        // In patches: thick in some places, thin or absent in others.
        if kind.patches > 0.0 && unit(home ^ 0x9e37_79b9, i) > patch_share(kind, local) {
            continue;
        }
        out.push(seedling(kind, local, seed));
    }
    out
}

/// How far the plants of a type spread on their own.
pub fn grow_distance(kind: &FoliageType) -> f32 {
    let limit = (BUDGET * 100.0 / (kind.density.max(1e-3) * std::f32::consts::PI)).sqrt();
    if kind.draw_distance > 0.0 { kind.draw_distance.min(limit) } else { limit }
}

/// How many cells per side are drawn together, as one block, for a type: plants seen
/// from far away (trees) cover so much ground that a group for each cell would be a
/// hundred thousand entities.
pub fn block_cells(kind: &FoliageType) -> i32 {
    match grow_distance(kind) {
        reach if reach > 1000.0 => 8,
        reach if reach > 300.0 => 4,
        _ => 1,
    }
}

/// A plant on its ground.
#[derive(Clone, Copy, Debug)]
pub struct Standing {
    /// In terrain space.
    pub at: Affine3A,
    /// The distance at which it disappears: each one has its own, so the wood does not
    /// end on a line.
    pub reach: f32,
    /// How much longer the vertical is than the shortest way out of the ground, as a
    /// fraction: 0 on flat ground.
    pub steep: f32,
}

/// Puts a plant on the ground.
pub fn transform(data: &TerrainData, scale: &Scale, kind: &FoliageType, plant: &PaintedPlant, reach: f32) -> Option<Standing> {
    let grid = scale.to_grid(plant.position);
    let height = data.height_at(scale, grid)?;
    let normal = data.normal_at(scale, grid)?;
    let up = UP.lerp(normal, kind.align.clamp(0.0, 1.0)).normalize_or(UP);
    let rotation = Quat::from_rotation_arc(UP, up) * Quat::from_rotation_z(plant.yaw);
    let position = over_ground(plant.position, height) + up * kind.offset * plant.scale;
    let (x, y) = bits(plant.position);
    let reach = if reach > 0.0 { reach * (0.7 + 0.3 * unit(x, y)) } else { 0.0 };
    let at = Affine3A::from_scale_rotation_translation(Vec3::splat(plant.scale), rotation, position);
    Some(Standing { at, reach, steep: 1.0 / normal.z.max(0.3) - 1.0 })
}

/// A vegetation stroke: what it has added and removed so far.
#[derive(Default)]
pub struct PlantStroke {
    edits: BTreeMap<String, (Vec<PaintedPlant>, Vec<PaintedPlant>)>,
    passes: u32,
}

impl PlantStroke {
    /// One pass. `dt` is the time since the last one, in seconds.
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
                // What this very stroke had placed is not remembered.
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

    /// The edit to record for undo.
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

/// New plants under the brush, while the density is that of the type.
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
    // Minimum distance between two plants of the same type: they do not pile up.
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
    // The brush fills up in about a third of a second.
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
        def.add_foliage(FoliageType { name: "Bush".into(), layer: "Grass".into(), density: 20.0, ..Default::default() });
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
        // Nothing outside the terrain.
        assert!(grow(&data, &scale, &def, 0, IVec2::splat(40)).is_empty());
    }

    /// Adding or removing a plant leaves the others where they stand: where a
    /// plant grows depends on its own id, not on its place in the list.
    #[test]
    fn a_new_plant_does_not_move_the_others() {
        let (mut def, data) = flat();
        let scale = Scale::new(&def);
        let tree = def.add_foliage(FoliageType { name: "Tree".into(), layer: "Grass".into(), density: 5.0, ..Default::default() });
        let bushes = grow(&data, &scale, &def, 0, IVec2::ZERO);
        let trees = grow(&data, &scale, &def, tree, IVec2::ZERO);
        // Same density would mean the same grid: the two must still differ.
        def.foliage[tree].density = 20.0;
        assert_ne!(grow(&data, &scale, &def, tree, IVec2::ZERO), bushes, "two plants do not stand on the same spots");
        def.foliage[tree].density = 5.0;
        // A flower in the middle of the list, then the bush gone.
        let flower = FoliageType { name: "Flower".into(), layer: "Grass".into(), ..Default::default() };
        let at = def.add_foliage(flower);
        let flower = def.foliage.remove(at);
        def.foliage.insert(1, flower);
        assert_eq!(grow(&data, &scale, &def, 0, IVec2::ZERO), bushes);
        assert_eq!(grow(&data, &scale, &def, 2, IVec2::ZERO), trees);
        def.foliage.remove(0);
        assert_eq!(grow(&data, &scale, &def, 1, IVec2::ZERO), trees);
        let ids: Vec<u32> = def.foliage.iter().map(|k| k.id).collect();
        assert!(ids.iter().all(|id| *id != 0) && ids[0] != ids[1], "{ids:?}");
    }

    /// A plant with patches leaves part of the ground to others: fewer plants,
    /// gathered where the noise is high; one that grows in the gaps takes the
    /// rest, and the two hardly meet.
    #[test]
    fn patches_gather_the_plants_and_gaps_take_the_rest() {
        let (mut def, data) = flat();
        def.foliage[0].density = 200.0;
        def.foliage[0].patch_size = 12.0;
        let scale = Scale::new(&def);
        let even = grow(&data, &scale, &def, 0, IVec2::ZERO).len();
        def.foliage[0].patches = 1.0;
        let patched = grow(&data, &scale, &def, 0, IVec2::ZERO);
        def.foliage[0].patch_gaps = true;
        let gaps = grow(&data, &scale, &def, 0, IVec2::ZERO);
        assert!(patched.len() * 10 > even && patched.len() * 10 < even * 9, "{} of {even}", patched.len());
        assert!(gaps.len() * 10 > even && gaps.len() * 10 < even * 9, "{} of {even}", gaps.len());
        // Together they are about the even cover: they take turns.
        let both = patched.len() + gaps.len();
        assert!((both as f32 - even as f32).abs() < even as f32 * 0.25, "{both} of {even}");
        let share = |plants: &[PaintedPlant], kind: &FoliageType| plants.iter().map(|p| patch_share(kind, p.position)).sum::<f32>() / plants.len() as f32;
        assert!(share(&gaps, &def.foliage[0]) > 0.8, "plants stand where their share is high");
        // Half way, the thin places keep half of their plants.
        def.foliage[0].patches = 0.5;
        def.foliage[0].patch_gaps = false;
        let half = grow(&data, &scale, &def, 0, IVec2::ZERO).len();
        assert!(half > patched.len() && half < even, "{} < {half} < {even}", patched.len());
    }

    /// A plant stands on the ground with its top towards +Z; a positive yaw
    /// turns its front (+X) to the right (+Y).
    #[test]
    fn plants_stand_on_the_ground() {
        let (def, data) = flat();
        let plant = PaintedPlant { position: Vec2::new(4.0, -7.0), scale: 2.0, yaw: std::f32::consts::FRAC_PI_2 };
        let Standing { at, .. } = transform(&data, &Scale::new(&def), &def.foliage[0], &plant, 0.0).unwrap();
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
