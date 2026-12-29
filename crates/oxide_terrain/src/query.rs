//! The questions about the terrain that gameplay and procedural generation
//! need: height, slope, layer, distance, areas and scattered points.
//! Everything is in world coordinates.

use crate::core::brush::hash;
use crate::core::{Scale, TerrainData};
use crate::store::{Terrain, TerrainState, Terrains};
use bevy::ecs::system::SystemParam;
use bevy::math::Affine3A;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use oxide_axes::{UP, ground, over_ground};
use oxide_protocol::terrain::{MAX_LAYERS, TerrainArea, TerrainScatter};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Spots tried by a distribution, at most: beyond that, the points thin out.
const MAX_PLACES: f32 = 4_000_000.0;

/// The questions about the terrain, from any system.
///
/// ```ignore
/// fn fall(ground: TerrainQuery, bird: Single<&GlobalTransform, With<Bird>>) {
///     if ground.distance(bird.translation()).is_some_and(|d| d < 2.0) { /* about to land */ }
/// }
/// ```
#[derive(SystemParam)]
pub struct TerrainQuery<'w, 's> {
    terrains: Res<'w, Terrains>,
    scene: Query<'w, 's, (Entity, &'static Terrain, &'static GlobalTransform)>,
}

/// A point of the terrain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainPoint {
    /// The entity with the [`Terrain`] component.
    pub terrain: Entity,
    pub position: Vec3,
    pub normal: Vec3,
    /// Layer weights, 0–1, in the terrain's order.
    pub layers: [f32; MAX_LAYERS],
}

impl TerrainPoint {
    /// Slope in degrees: 0 on the flat, 90 on a wall.
    pub fn slope(&self) -> f32 {
        self.normal.z.clamp(-1.0, 1.0).acos().to_degrees()
    }
}

/// A terrain of the scene, with its transforms.
struct Ground<'a> {
    entity: Entity,
    state: &'a TerrainState,
    world: Affine3A,
    local: Affine3A,
}

impl Ground<'_> {
    fn point(&self, at: Vec2) -> Option<TerrainPoint> {
        let local = ground(self.local.transform_point3(over_ground(at, 0.0)));
        let height = self.state.height_at(local)?;
        let normal = self.state.normal_at(local)?;
        let grid = self.state.scale().to_grid(local);
        let count = self.state.def().layers.len();
        Some(TerrainPoint {
            terrain: self.entity,
            position: self.world.transform_point3(over_ground(local, height)),
            // The normals follow the scale inversely.
            normal: self.local.matrix3.transpose().mul_vec3(normal).normalize_or(UP),
            layers: std::array::from_fn(|i| if i < count { self.state.data().weight_at(grid, i).unwrap_or(0.0) } else { 0.0 }),
        })
    }
}

/// Where two terrains overlap the higher one wins.
fn top(grounds: &[Ground], at: Vec2) -> Option<(TerrainPoint, usize)> {
    let points = grounds.iter().enumerate().filter_map(|(i, ground)| Some((ground.point(at)?, i)));
    points.max_by(|(a, _), (b, _)| a.position.z.total_cmp(&b.position.z))
}

impl TerrainQuery<'_, '_> {
    fn grounds(&self) -> impl Iterator<Item = Ground<'_>> {
        self.scene.iter().filter_map(|(entity, terrain, at)| {
            let world = at.affine();
            Some(Ground { entity, state: self.terrains.get(&terrain.asset)?, world, local: world.inverse() })
        })
    }

    /// The terrain on the vertical of `position` (the closest in height).
    /// `None` outside the terrains.
    pub fn point(&self, position: Vec3) -> Option<TerrainPoint> {
        self.grounds()
            .filter_map(|terrain| terrain.point(ground(position)))
            .min_by(|a, b| (a.position.z - position.z).abs().total_cmp(&(b.position.z - position.z).abs()))
    }

    /// Metres between `position` and the terrain, vertically. Negative underground.
    pub fn distance(&self, position: Vec3) -> Option<f32> {
        self.point(position).map(|point| position.z - point.position.z)
    }

    /// The first point hit by a ray, within `max` metres.
    pub fn raycast(&self, ray: Ray3d, max: f32) -> Option<TerrainPoint> {
        let hits = self.grounds().filter_map(|terrain| {
            let (origin, direction) = (terrain.local.transform_point3(ray.origin), terrain.local.transform_vector3(*ray.direction));
            let distance = terrain.state.raycast(origin, direction, max)?;
            Some((distance, terrain.point(ground(ray.get_point(distance)))?))
        });
        hits.min_by(|(a, _), (b, _)| a.total_cmp(b)).map(|(_, point)| point)
    }

    /// The weight (0–1) of a layer, by name, on the vertical of `position`.
    pub fn layer(&self, position: Vec3, name: &str) -> Option<f32> {
        let point = self.point(position)?;
        let state = self.terrains.get(&self.scene.get(point.terrain).ok()?.1.asset)?;
        let layer = state.def().layers.iter().position(|layer| layer.name == name)?;
        Some(point.layers[layer])
    }

    /// Heights, slopes and layers of a round area.
    pub fn area(&self, center: Vec2, radius: f32) -> Option<TerrainArea> {
        const SIDE: i32 = 16;
        let grounds: Vec<Ground> = self.grounds().collect();
        let mut area = TerrainArea { min_height: f32::MAX, max_height: f32::MIN, ..default() };
        let mut count = 0.0;
        for i in 0..(SIDE * 2 + 1) * (SIDE * 2 + 1) {
            let offset = Vec2::new((i % (SIDE * 2 + 1) - SIDE) as f32, (i / (SIDE * 2 + 1) - SIDE) as f32) / SIDE as f32;
            if offset.length_squared() > 1.0 {
                continue;
            }
            let Some((point, ground)) = top(&grounds, center + offset * radius.max(0.0)) else { continue };
            count += 1.0;
            area.min_height = area.min_height.min(point.position.z);
            area.max_height = area.max_height.max(point.position.z);
            area.mean_height += point.position.z;
            area.mean_slope += point.slope();
            area.max_slope = area.max_slope.max(point.slope());
            for (layer, weight) in grounds[ground].state.def().layers.iter().zip(point.layers) {
                *area.layers.entry(layer.name.clone()).or_default() += weight;
            }
        }
        if count == 0.0 {
            return None;
        }
        area.mean_height /= count;
        area.mean_slope /= count;
        area.layers.values_mut().for_each(|weight| *weight /= count);
        Some(area)
    }

    /// Points scattered on the terrain, never closer than `spacing`.
    ///
    /// They depend only on the seed and the place: two areas that touch fit together,
    /// so a piece of the world can be generated at a time.
    pub fn scatter(&self, request: &TerrainScatter) -> Vec<TerrainPoint> {
        let grounds: Vec<Ground> = self.grounds().collect();
        let center = Vec2::from(request.center);
        let radius = request.radius;
        if grounds.is_empty() || !center.is_finite() || !(radius > 0.0 && radius.is_finite()) {
            return Vec::new();
        }
        let spacing = request.spacing.max(0.01).max(2.0 * radius / (0.7 * MAX_PLACES.sqrt()));
        let cell = spacing * 0.7;
        let (low, high) = (((center - radius) / cell).floor().as_ivec2(), ((center + radius) / cell).floor().as_ivec2());
        let layer: Vec<Option<usize>> =
            grounds.iter().map(|g| g.state.def().layers.iter().position(|layer| layer.name == request.layer)).collect();
        let within = |v: f32, range: [f32; 2]| v >= range[0] - 1e-3 && v <= range[1] + 1e-3;
        let accept = |place: Vec2| {
            if place.distance_squared(center) > radius * radius {
                return None;
            }
            let (point, ground) = top(&grounds, place)?;
            let grows = request.layer.is_empty() || layer[ground].is_some_and(|i| point.layers[i] >= request.layer_threshold);
            (grows && within(point.slope(), request.slope) && within(point.position.z, request.altitude)).then_some(point)
        };
        let (first, last) = (low.div_euclid(IVec2::splat(TILE)), high.div_euclid(IVec2::splat(TILE)));
        let tiles: Vec<IVec2> = (first.y..=last.y).flat_map(|y| (first.x..=last.x).map(move |x| IVec2::new(x, y))).collect();
        let pool = ComputeTaskPool::get_or_init(Default::default);
        let accept = &accept;
        let done = pool.scope(|scope| {
            for tile in tiles {
                scope.spawn(async move {
                    places(tile, cell, spacing, request.seed).into_iter().filter_map(accept).collect::<Vec<_>>()
                });
            }
        });
        done.into_iter().flatten().collect()
    }
}

/// The terrains of the scene as they are at a moment, for work that goes on in other threads. The
/// samples are shared, not copied.
#[derive(Clone, Default)]
pub struct GroundCopy {
    grounds: Vec<CopiedGround>,
    /// The names of the layers of all of them.
    layers: Vec<String>,
}

#[derive(Clone)]
struct CopiedGround {
    entity: Entity,
    data: Arc<TerrainData>,
    scale: Scale,
    world: Affine3A,
    local: Affine3A,
    /// Where each of its layers is among those of the copy.
    layers: Vec<usize>,
}

impl TerrainQuery<'_, '_> {
    /// The terrains as they are now.
    pub fn copy(&self) -> GroundCopy {
        let mut copy = GroundCopy::default();
        for ground in self.grounds() {
            let layers = ground.state.def().layers.iter().map(|layer| {
                copy.layers.iter().position(|name| *name == layer.name).unwrap_or_else(|| {
                    copy.layers.push(layer.name.clone());
                    copy.layers.len() - 1
                })
            });
            let layers = layers.collect();
            let (data, scale) = (ground.state.data().clone(), *ground.state.scale());
            copy.grounds.push(CopiedGround { entity: ground.entity, data, scale, world: ground.world, local: ground.local, layers });
        }
        copy.grounds.sort_by_key(|ground| ground.entity);
        copy
    }
}

impl GroundCopy {
    pub fn is_empty(&self) -> bool {
        self.grounds.is_empty()
    }

    /// The names of the layers, each at its place in [`TerrainPoint::layers`].
    pub fn layers(&self) -> &[String] {
        &self.layers
    }

    /// The place of a layer in [`TerrainPoint::layers`] of the points of this copy.
    pub fn layer(&self, name: &str) -> Option<usize> {
        self.layers.iter().position(|layer| layer == name)
    }

    /// The highest ground at a place.
    pub fn point(&self, at: Vec2) -> Option<TerrainPoint> {
        let points = self.grounds.iter().filter_map(|terrain| {
            let local = ground(terrain.local.transform_point3(over_ground(at, 0.0)));
            let grid = terrain.scale.to_grid(local);
            let height = terrain.data.height_at(&terrain.scale, grid)?;
            let normal = terrain.data.normal_at(&terrain.scale, grid)?;
            let mut layers = [0.0; MAX_LAYERS];
            for (layer, place) in terrain.layers.iter().enumerate().filter(|(_, place)| **place < MAX_LAYERS) {
                layers[*place] += terrain.data.weight_at(grid, layer).unwrap_or(0.0);
            }
            let position = terrain.world.transform_point3(over_ground(local, height));
            let normal = terrain.local.matrix3.transpose().mul_vec3(normal).normalize_or(UP);
            Some(TerrainPoint { terrain: terrain.entity, position, normal, layers })
        });
        points.max_by(|a, b| a.position.z.total_cmp(&b.position.z))
    }

    /// A number that says what the ground is between two corners, `low` and `high`: as long as it
    /// is the same, so is whatever was worked out from it. Who keeps this and not the copy does
    /// not make a brush copy the whole terrain.
    pub fn digest(&self, low: Vec2, high: Vec2) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        self.layers.hash(&mut hasher);
        for terrain in &self.grounds {
            let numbers = terrain.world.to_cols_array().into_iter().chain([terrain.scale.spacing, terrain.scale.min_height, terrain.scale.step]);
            numbers.for_each(|number| number.to_bits().hash(&mut hasher));
            terrain.layers.hash(&mut hasher);
            let corners = [low, high, Vec2::new(low.x, high.y), Vec2::new(high.x, low.y)];
            let corners = corners.map(|corner| terrain.scale.to_grid(ground(terrain.local.transform_point3(over_ground(corner, 0.0)))));
            // One more sample on each side: the normals look at them.
            let low = corners.iter().fold(Vec2::INFINITY, |low, corner| low.min(*corner)).floor().as_ivec2() - 1;
            let high = corners.iter().fold(Vec2::NEG_INFINITY, |high, corner| high.max(*corner)).ceil().as_ivec2() + 2;
            let (low, high) = (low.max(IVec2::ZERO), high.min(terrain.data.size.as_ivec2() - 1));
            for y in low.y..=high.y {
                let first = (y * terrain.data.size.x as i32) as usize;
                let row = first + low.x as usize..first + (high.x + 1).max(low.x) as usize;
                terrain.data.heights[row.clone()].hash(&mut hasher);
                terrain.data.weights[row].hash(&mut hasher);
            }
        }
        hasher.finish()
    }
}

/// Side, in squares, of the tiles that are computed by themselves.
const TILE: i32 = 64;
/// Rounds of choice: each fills the holes left by the previous one.
const ROUNDS: i32 = 3;
/// Squares around the tile on which the choice may depend.
const MARGIN: i32 = ROUNDS * 4;

/// The point proposed by a square of the grid, and how much it counts.
fn candidate(home: IVec2, cell: f32, seed: u32) -> (Vec2, u32) {
    let a = hash(home.x as u32 ^ seed.wrapping_mul(0x9E37_79B1), home.y as u32);
    let b = hash(a, 1);
    let unit = |v: u32| (v >> 8) as f32 / (1u32 << 24) as f32;
    ((home.as_vec2() + Vec2::new(unit(a), unit(b))) * cell, hash(a, 2))
}

/// The points of a tile, at minimum distance from each other and from those of the neighbouring
/// tiles: among neighbours the one that counts more wins, whatever area is asked.
fn places(tile: IVec2, cell: f32, spacing: f32, seed: u32) -> Vec<Vec2> {
    let side = TILE + MARGIN * 2;
    let corner = tile * TILE - MARGIN;
    let all: Vec<(Vec2, u32)> = (0..side * side).map(|i| candidate(corner + IVec2::new(i % side, i / side), cell, seed)).collect();
    // 0: waiting, 1: chosen, 2: too close to a chosen one.
    let mut state = vec![0u8; all.len()];
    let near = |i: usize| {
        let (x, y) = (i as i32 % side, i as i32 / side);
        let ys = (y - 2).max(0)..=(y + 2).min(side - 1);
        let all = &all;
        ys.flat_map(move |v| ((x - 2).max(0)..=(x + 2).min(side - 1)).map(move |u| (v * side + u) as usize))
            .filter(move |&j| j != i && all[j].0.distance_squared(all[i].0) < spacing * spacing)
    };
    for _ in 0..ROUNDS {
        let chosen: Vec<usize> =
            (0..all.len()).filter(|&i| state[i] == 0 && near(i).all(|j| state[j] != 0 || (all[j].1, j) < (all[i].1, i))).collect();
        for i in chosen {
            state[i] = 1;
            near(i).for_each(|j| state[j] = 2);
        }
    }
    let inside = |i: &usize| {
        let p = IVec2::new(*i as i32 % side, *i as i32 / side) - MARGIN;
        p.cmpge(IVec2::ZERO).all() && p.cmplt(IVec2::splat(TILE)).all()
    };
    (0..all.len()).filter(|&i| state[i] == 1).filter(inside).map(|i| all[i].0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::data::tests::hills;
    use bevy::ecs::system::RunSystemOnce;

    fn world() -> World {
        let mut world = World::new();
        world.init_resource::<Terrains>();
        let (def, data) = hills([4, 4]);
        world.resource_mut::<Terrains>().insert("t.oxterrain", def, Some(data));
        world.spawn((Terrain::new("t.oxterrain"), GlobalTransform::from_xyz(100.0, 0.0, 50.0)));
        world
    }

    fn on_map(point: &TerrainPoint) -> Vec2 {
        ground(point.position)
    }

    #[test]
    fn distance_and_slope_are_in_world_space() {
        world()
            .run_system_once(|ground: TerrainQuery| {
                let point = ground.point(Vec3::new(110.0, 5.0, 0.0)).unwrap();
                assert!((ground.distance(point.position + UP * 3.0).unwrap() - 3.0).abs() < 1e-3);
                assert!((0.0..80.0).contains(&point.slope()));
                assert_eq!(ground.layer(point.position, "Grass"), Some(1.0));
                assert!(ground.point(Vec3::new(-100.0, 0.0, 0.0)).is_none());
                let ray = Ray3d::new(point.position + UP * 40.0, Dir3::NEG_Z);
                assert!(ground.raycast(ray, 100.0).unwrap().position.distance(point.position) < 0.01);
                let area = ground.area(Vec2::new(100.0, 0.0), 40.0).unwrap();
                assert!(area.min_height < area.mean_height && area.mean_height < area.max_height && area.mean_slope < area.max_slope);
            })
            .unwrap();
    }

    #[test]
    fn a_copy_answers_the_same_and_knows_what_changed() {
        let mut world = world();
        let copy = |ground: TerrainQuery| ground.copy();
        let before = world.run_system_once(copy).unwrap();
        world
            .run_system_once(move |ground: TerrainQuery| {
                let copy = ground.copy();
                assert_eq!(copy.layer("Grass"), Some(0));
                for at in [Vec3::new(110.0, 5.0, 60.0), Vec3::new(80.0, -20.0, 60.0)] {
                    assert_eq!(copy.point(at.truncate()), ground.point(at));
                }
                assert!(copy.point(Vec2::new(-100.0, 0.0)).is_none());
            })
            .unwrap();
        let near = |copy: &GroundCopy| copy.digest(Vec2::new(105.0, 0.0), Vec2::new(115.0, 10.0));
        let far = |copy: &GroundCopy| copy.digest(Vec2::new(70.0, -30.0), Vec2::new(80.0, -20.0));
        let after = world.run_system_once(copy).unwrap();
        assert_eq!(near(&after), near(&before));
        let mut terrains = world.resource_mut::<Terrains>();
        let state = terrains.get_mut("t.oxterrain").unwrap();
        state.edit(|data, scale| {
            let sample = scale.to_grid(Vec2::new(10.0, 5.0)).round().as_uvec2();
            let index = (sample.y * data.size.x + sample.x) as usize;
            data.heights[index] += 100;
            crate::core::Dirty::default()
        });
        let after = world.run_system_once(copy).unwrap();
        assert_ne!(near(&after), near(&before));
        assert_eq!(far(&after), far(&before), "it did not change there");
    }

    #[test]
    fn scattered_points_keep_apart_and_match_across_areas() {
        world()
            .run_system_once(|ground: TerrainQuery| {
                let request = TerrainScatter { center: [100.0, 0.0], radius: 60.0, spacing: 3.0, ..default() };
                let points = ground.scatter(&request);
                assert!(points.len() > 600, "{}", points.len());
                for (i, a) in points.iter().enumerate() {
                    assert!(points[..i].iter().all(|b| on_map(a).distance(on_map(b)) >= 2.999));
                }
                let flat = ground.scatter(&TerrainScatter { slope: [0.0, 45.0], ..request.clone() });
                assert_eq!(flat, points.iter().copied().filter(|p| p.slope() <= 45.0).collect::<Vec<_>>());
                // A shifted area finds the same points where it overlaps.
                let moved = ground.scatter(&TerrainScatter { center: [120.0, 0.0], ..request.clone() });
                let shared = |p: &&TerrainPoint| on_map(p).distance(Vec2::new(120.0, 0.0)) < 59.9;
                assert!(points.iter().filter(shared).all(|p| moved.contains(p)));
            })
            .unwrap();
    }
}
