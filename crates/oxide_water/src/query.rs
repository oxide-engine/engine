//! The water query (`docs/water.md`, *One query*): what is the water like at
//! a point. Buoyancy, the camera, the editor and gameplay ask only this.
//!
//! Where a Flow domain is wet its answer wins; then rivers and lakes; then
//! the oceans. Surface waves are a function of the water clock and the
//! body's numbers, so the answer is the same on every machine; a domain
//! says whether its answer is ([`FlowMode::Baked`](crate::FlowMode)).

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use oxide_water_core::WaterSample;

use crate::body::{BodyWaves, WaterBody, WaterShape};
use crate::flow::{FlowDomain, FlowRuntime};
use crate::surface::{BodyShape, Shore};
use crate::WaterClock;

/// The answer of the query: the water and who gave it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaterHit {
    /// The water body or Flow domain.
    pub entity: Entity,
    pub sample: WaterSample,
}

/// The water at any point, from any system.
///
/// ```ignore
/// fn splash(water: WaterQuery, rocks: Query<&GlobalTransform, With<Rock>>) {
///     for at in &rocks {
///         if water.at(at.translation()).is_some_and(|hit| hit.sample.submersion(at.translation()) > 0.0) { /* under */ }
///     }
/// }
/// ```
#[derive(SystemParam)]
pub struct WaterQuery<'w, 's> {
    bodies: Query<'w, 's, (Entity, &'static WaterBody, &'static BodyWaves, &'static GlobalTransform, Option<&'static BodyShape>)>,
    domains: Query<'w, 's, (Entity, &'static FlowDomain, &'static FlowRuntime)>,
    clock: Res<'w, WaterClock>,
    shore: Option<Res<'w, Shore>>,
    wakes: Option<Res<'w, crate::wakes::Wakes>>,
}

impl WaterQuery<'_, '_> {
    /// No water in the level.
    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty() && self.domains.is_empty()
    }

    /// Like [`Self::at`], for deterministic gameplay logic (triggers, Tarsia
    /// scripts): logs a warning when the answering water is not deterministic
    /// across machines (`docs/water.md`, *Multiplayer*).
    pub fn at_for_gameplay(&self, position: Vec3, caller: &str) -> Option<WaterHit> {
        let hit = self.at(position)?;
        if !hit.sample.deterministic {
            warn_once!(
                "Gameplay ({caller}) queried non-deterministic water on entity {:?} at {position}: use Surface or Baked Flow for synchronized multiplayer logic.",
                hit.entity
            );
        }
        Some(hit)
    }

    /// The water over or under `position` (only its ground position counts),
    /// `None` where there is none.
    pub fn at(&self, position: Vec3) -> Option<WaterHit> {
        let ground = position.truncate();
        // Flow domains first: their water is the most precise.
        let mut domains: Vec<_> = self.domains.iter().collect();
        domains.sort_by_key(|(entity, ..)| *entity);
        for (entity, domain, runtime) in domains {
            if let Some(mut sample) = runtime.sample(ground) {
                sample.deterministic = domain.mode == crate::FlowMode::Baked && !runtime.locally_changed(ground);
                return Some(WaterHit { entity, sample });
            }
        }
        self.surface_at(position)
    }

    /// The Surface water at a point (oceans, lakes, rivers), leaving the
    /// Flow domains out: what lies beyond a domain's joined edge.
    pub fn surface_at(&self, position: Vec3) -> Option<WaterHit> {
        let ground = position.truncate();
        let time = self.clock.seconds();
        let mut best: Option<(u8, WaterHit)> = None;
        for (entity, body, waves, transform, shape) in &self.bodies {
            let (rank, level, current) = match (body.shape, shape) {
                (WaterShape::Ocean, _) => (2, transform.translation().z, Vec2::ZERO),
                (WaterShape::Lake, Some(BodyShape::Lake(outline))) => {
                    if !oxide_spline::inside(outline, ground) {
                        continue;
                    }
                    (1, transform.translation().z, Vec2::ZERO)
                }
                (WaterShape::River, Some(BodyShape::River(river))) => {
                    let Some((level, direction, across)) = river.at(ground) else { continue };
                    // Fastest mid-stream, slower at the banks.
                    let profile = 1.5 * (1.0 - across * across).max(0.0);
                    (0, level, direction * body.flow_speed * profile)
                }
                _ => continue,
            };
            if best.as_ref().is_some_and(|(r, hit)| *r < rank || (*r == rank && hit.entity < entity)) {
                continue;
            }
            let (scale, bed) = self.shore.as_deref().map_or((1.0, None), |shore| shore.at(ground));
            let shallow = match (body.shape, bed) {
                (WaterShape::Ocean, Some(depth)) => smoothstep(0.0, 6.0, depth),
                _ => 1.0,
            };
            let mut sample = waves.field.sample_scaled(ground, level, time, scale * shallow);
            sample.velocity += current.extend(0.0);
            // The wakes of floating bodies: physics made them, so the water
            // there is no longer the same on every machine.
            let wake = self.wakes.as_deref().map_or(0.0, |wakes| wakes.height_at(ground));
            if wake != 0.0 {
                sample.height += wake;
                sample.deterministic = false;
            }
            sample.depth = bed.map(|depth| depth + (sample.height - level));
            best = Some((rank, WaterHit { entity, sample }));
        }
        best.map(|(_, hit)| hit)
    }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use oxide_water_core::waves::{Gerstner, Modes, WaveField};

    fn world_with(body: WaterBody, at: Vec3, shape: Option<BodyShape>) -> (World, Entity) {
        let mut world = World::new();
        world.insert_resource(WaterClock(0.0));
        let waves = BodyWaves::with_field(WaveField::new(
            Modes::default(),
            vec![Gerstner { height: 1.0, sharpness: 0.0, length: 20.0, ..Default::default() }],
            0.0,
        ));
        let mut entity = world.spawn((body, waves, GlobalTransform::from_translation(at)));
        if let Some(shape) = shape {
            entity.insert(shape);
        }
        let id = entity.id();
        (world, id)
    }

    #[test]
    fn an_ocean_answers_everywhere_at_its_level() {
        let (mut world, ocean) = world_with(WaterBody::ocean(), Vec3::new(0.0, 0.0, 3.0), None);
        let hit = world.run_system_once(|water: WaterQuery| water.at(Vec3::new(0.0, 0.0, -50.0))).unwrap().expect("water");
        assert_eq!(hit.entity, ocean);
        // The crest of the wave at x = 0, time 0.
        assert!((hit.sample.height - 3.5).abs() < 1e-3, "{}", hit.sample.height);
        assert!(hit.sample.deterministic);
    }

    #[test]
    fn a_lake_answers_only_inside_and_wins_over_the_sea() {
        let outline = vec![Vec2::new(-10.0, -10.0), Vec2::new(10.0, -10.0), Vec2::new(10.0, 10.0), Vec2::new(-10.0, 10.0)];
        let (mut world, lake) = world_with(WaterBody::lake(), Vec3::new(0.0, 0.0, 20.0), Some(BodyShape::Lake(outline)));
        let inside = world.run_system_once(|water: WaterQuery| water.at(Vec3::new(1.0, 2.0, 0.0))).unwrap();
        assert_eq!(inside.map(|hit| hit.entity), Some(lake));
        let outside = world.run_system_once(|water: WaterQuery| water.at(Vec3::new(30.0, 2.0, 0.0))).unwrap();
        assert!(outside.is_none());
        let waves = BodyWaves::with_field(WaveField::default());
        world.spawn((WaterBody::ocean(), waves, GlobalTransform::default()));
        let inside = world.run_system_once(|water: WaterQuery| water.at(Vec3::new(1.0, 2.0, 0.0))).unwrap();
        assert_eq!(inside.map(|hit| hit.entity), Some(lake));
    }
}
