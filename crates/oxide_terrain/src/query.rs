//! Le domande sul terreno che servono al gameplay e alla generazione
//! procedurale: quota, pendenza, layer, distanza, zone e punti distribuiti.
//! Tutto è in coordinate del mondo.

use crate::core::brush::hash;
use crate::store::{Terrain, TerrainState, Terrains};
use bevy::ecs::system::SystemParam;
use bevy::math::Affine3A;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use oxide_axes::{UP, ground, over_ground};
use oxide_protocol::terrain::{MAX_LAYERS, TerrainArea, TerrainScatter};

/// Posti provati da una distribuzione, al massimo: oltre, i punti si diradano.
const MAX_PLACES: f32 = 4_000_000.0;

/// Le domande sul terreno, da qualunque sistema.
///
/// ```ignore
/// fn fall(ground: TerrainQuery, bird: Single<&GlobalTransform, With<Bird>>) {
///     if ground.distance(bird.translation()).is_some_and(|d| d < 2.0) { /* sta per atterrare */ }
/// }
/// ```
#[derive(SystemParam)]
pub struct TerrainQuery<'w, 's> {
    terrains: Res<'w, Terrains>,
    scene: Query<'w, 's, (Entity, &'static Terrain, &'static GlobalTransform)>,
}

/// Un punto del terreno.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainPoint {
    /// L'entità con il componente [`Terrain`].
    pub terrain: Entity,
    pub position: Vec3,
    pub normal: Vec3,
    /// Peso dei layer, 0–1, nell'ordine del terreno.
    pub layers: [f32; MAX_LAYERS],
}

impl TerrainPoint {
    /// Pendenza in gradi: 0 in piano, 90 su una parete.
    pub fn slope(&self) -> f32 {
        self.normal.z.clamp(-1.0, 1.0).acos().to_degrees()
    }
}

/// Un terreno della scena, con le sue trasformazioni.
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
            // Le normali seguono la scala al contrario.
            normal: self.local.matrix3.transpose().mul_vec3(normal).normalize_or(UP),
            layers: std::array::from_fn(|i| if i < count { self.state.data().weight_at(grid, i).unwrap_or(0.0) } else { 0.0 }),
        })
    }
}

/// Dove due terreni si sovrappongono vale il più alto.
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

    /// Il terreno sulla verticale di `position` (il più vicino in altezza).
    /// `None` fuori dai terreni.
    pub fn point(&self, position: Vec3) -> Option<TerrainPoint> {
        self.grounds()
            .filter_map(|terrain| terrain.point(ground(position)))
            .min_by(|a, b| (a.position.z - position.z).abs().total_cmp(&(b.position.z - position.z).abs()))
    }

    /// Metri fra `position` e il terreno, in verticale. Sotto terra è negativa.
    pub fn distance(&self, position: Vec3) -> Option<f32> {
        self.point(position).map(|point| position.z - point.position.z)
    }

    /// Il primo punto colpito da un raggio, entro `max` metri.
    pub fn raycast(&self, ray: Ray3d, max: f32) -> Option<TerrainPoint> {
        let hits = self.grounds().filter_map(|terrain| {
            let (origin, direction) = (terrain.local.transform_point3(ray.origin), terrain.local.transform_vector3(*ray.direction));
            let distance = terrain.state.raycast(origin, direction, max)?;
            Some((distance, terrain.point(ground(ray.get_point(distance)))?))
        });
        hits.min_by(|(a, _), (b, _)| a.total_cmp(b)).map(|(_, point)| point)
    }

    /// Il peso (0–1) di un layer, per nome, sulla verticale di `position`.
    pub fn layer(&self, position: Vec3, name: &str) -> Option<f32> {
        let point = self.point(position)?;
        let state = self.terrains.get(&self.scene.get(point.terrain).ok()?.1.asset)?;
        let layer = state.def().layers.iter().position(|layer| layer.name == name)?;
        Some(point.layers[layer])
    }

    /// Quote, pendenze e layer di una zona tonda.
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

    /// Punti distribuiti sul terreno, mai più vicini di `spacing`.
    ///
    /// Dipendono solo dal seme e dal posto: due zone che si toccano combaciano,
    /// quindi si può generare un pezzo di mondo alla volta.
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

/// Lato, in quadrati, dei riquadri che si calcolano da soli.
const TILE: i32 = 64;
/// Giri di scelta: ognuno riempie i buchi lasciati dal precedente.
const ROUNDS: i32 = 3;
/// Quadrati attorno al riquadro da cui la scelta può dipendere.
const MARGIN: i32 = ROUNDS * 4;

/// Il punto proposto da un quadrato della griglia, e quanto conta.
fn candidate(home: IVec2, cell: f32, seed: u32) -> (Vec2, u32) {
    let a = hash(home.x as u32 ^ seed.wrapping_mul(0x9E37_79B1), home.y as u32);
    let b = hash(a, 1);
    let unit = |v: u32| (v >> 8) as f32 / (1u32 << 24) as f32;
    ((home.as_vec2() + Vec2::new(unit(a), unit(b))) * cell, hash(a, 2))
}

/// I punti di un riquadro, a distanza minima fra loro e da quelli dei riquadri
/// accanto: fra i vicini vince chi conta di più, qualunque sia la zona chiesta.
fn places(tile: IVec2, cell: f32, spacing: f32, seed: u32) -> Vec<Vec2> {
    let side = TILE + MARGIN * 2;
    let corner = tile * TILE - MARGIN;
    let all: Vec<(Vec2, u32)> = (0..side * side).map(|i| candidate(corner + IVec2::new(i % side, i / side), cell, seed)).collect();
    // 0: in attesa, 1: scelto, 2: troppo vicino a uno scelto.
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
                // Una zona spostata ritrova gli stessi punti dove si sovrappone.
                let moved = ground.scatter(&TerrainScatter { center: [120.0, 0.0], ..request.clone() });
                let shared = |p: &&TerrainPoint| on_map(p).distance(Vec2::new(120.0, 0.0)) < 59.9;
                assert!(points.iter().filter(shared).all(|p| moved.contains(p)));
            })
            .unwrap();
    }
}
