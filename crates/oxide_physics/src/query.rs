//! Queries on the physics world: raycast, shape cast and overlap.
//!
//! [`PhysicsQuery`] is a read-only `SystemParam`: several systems can
//! query together, and inside a system the calls can be split
//! across the threads of the `ComputeTaskPool` (for example with `par_chunk_map`, as
//! the benchmark does).
//!
//! Queries see the world as it was at the last physics step.

use crate::components::{Collider, CollisionLayers};
use crate::heightfield::ColliderOf;
use crate::model::ModelPart;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;
use bevy_rapier3d::rapier::geometry::Collider as RapierCollider;

/// Which colliders to consider.
#[derive(Clone, Debug, Default)]
pub struct QueryFilter {
    /// Bits of the layers to hit (see [`CollisionLayers::memberships`]).
    /// `None` = all.
    pub layers: Option<u32>,
    /// Entities to ignore, usually the one querying.
    pub exclude: Vec<Entity>,
    /// Ignores the [`Sensor`](crate::Sensor)s.
    pub exclude_sensors: bool,
    /// Ignores dynamic bodies: only the world that stays put (the bed under
    /// the water, the shore).
    pub exclude_dynamic: bool,
    /// Ignores the kinematic bodies: doors, lifts, characters.
    pub exclude_kinematic: bool,
}

impl QueryFilter {
    pub fn excluding(entities: impl IntoIterator<Item = Entity>) -> Self {
        Self { exclude: entities.into_iter().collect(), ..default() }
    }

    pub fn with_layers(mut self, layers: u32) -> Self {
        self.layers = Some(layers);
        self
    }

    pub fn without_sensors(mut self) -> Self {
        self.exclude_sensors = true;
        self
    }

    pub fn without_dynamic(mut self) -> Self {
        self.exclude_dynamic = true;
        self
    }

    /// Only what stands still: neither sensors nor bodies that move.
    pub fn only_still(self) -> Self {
        Self { exclude_kinematic: true, ..self.without_sensors().without_dynamic() }
    }

    /// The engine's filter; the predicate for exclusions lives as long as `predicate`.
    /// `owner` tells the entity the game knows a collider by.
    fn with_engine<T>(&self, owner: &dyn Fn(Entity) -> Entity, run: impl FnOnce(rp::QueryFilter) -> T) -> T {
        let exclude = |entity: Entity, _: &RapierCollider| !self.exclude.contains(&entity) && !self.exclude.contains(&owner(entity));
        let mut filter = rp::QueryFilter::default();
        if let Some(layers) = self.layers {
            filter = filter.groups(CollisionLayers::new(u32::MAX, layers).to_engine());
        }
        if self.exclude_sensors {
            filter = filter.exclude_sensors();
        }
        if self.exclude_dynamic {
            filter.flags |= bevy_rapier3d::pipeline::QueryFilterFlags::EXCLUDE_DYNAMIC;
        }
        if self.exclude_kinematic {
            filter.flags |= bevy_rapier3d::pipeline::QueryFilterFlags::EXCLUDE_KINEMATIC;
        }
        if !self.exclude.is_empty() {
            filter = filter.predicate(&exclude);
        }
        run(filter)
    }
}

/// The first collider hit by a ray.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    pub entity: Entity,
    /// Distance from the origin along the direction.
    pub distance: f32,
    pub point: Vec3,
    /// Normal of the surface hit, pointing outwards.
    pub normal: Vec3,
}

/// The first collider touched by a moving shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeHit {
    pub entity: Entity,
    /// How far the shape travelled before the contact.
    pub distance: f32,
    /// Contact point on the collider hit.
    pub point: Vec3,
    /// Normal of the collider hit at the contact point.
    pub normal: Vec3,
}

/// Raycast, shape cast and overlap on the physics world.
#[derive(SystemParam)]
pub struct PhysicsQuery<'w, 's> {
    context: rp::ReadRapierContext<'w, 's>,
    owners: Query<'w, 's, &'static ColliderOf>,
    parts: Query<'w, 's, (), With<ModelPart>>,
}

impl PhysicsQuery<'_, '_> {
    /// The game entity a collider belongs to.
    fn owner(&self, entity: Entity) -> Entity {
        self.owners.get(entity).map_or(entity, |of| of.0)
    }

    /// The first collider along the ray, within `max_distance`. A ray that
    /// starts inside a collider hits it at distance zero.
    pub fn raycast(&self, origin: Vec3, direction: Dir3, max_distance: f32, filter: &QueryFilter) -> Option<RayHit> {
        let context = self.context.single().ok()?;
        let (entity, hit) = filter
            .with_engine(&|entity| self.owner(entity), |f| context.cast_ray_and_get_normal(origin, *direction, max_distance, true, f))?;
        Some(RayHit { entity: self.owner(entity), distance: hit.time_of_impact, point: hit.point, normal: hit.normal })
    }

    /// All the colliders along the ray (at most `max_hits`), from the nearest.
    pub fn raycast_all(
        &self,
        origin: Vec3,
        direction: Dir3,
        max_distance: f32,
        max_hits: usize,
        filter: &QueryFilter,
    ) -> Vec<RayHit> {
        let Ok(context) = self.context.single() else {
            return Vec::new();
        };
        let mut hits = Vec::new();
        let mut model_hits = bevy::ecs::entity::EntityHashSet::default();
        filter.with_engine(&|entity| self.owner(entity), |f| {
            context.intersect_ray(origin, *direction, max_distance, true, f, |entity, _, hit| {
                if self.parts.contains(entity) {
                    model_hits.insert(self.owner(entity));
                }
                hits.push(RayHit { entity: self.owner(entity), distance: hit.time_of_impact, point: hit.point, normal: hit.normal });
                true
            })
        });
        hits.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        // A model with several shapes is hit once, where the ray enters it.
        let mut models = bevy::ecs::entity::EntityHashSet::default();
        hits.retain(|hit| !model_hits.contains(&hit.entity) || models.insert(hit.entity));
        hits.truncate(max_hits);
        hits
    }

    /// Slides `shape` (rotated by `rotation`) from `origin` along
    /// `direction` and returns the first contact. Mesh shapes are not
    /// allowed: it returns `None`.
    pub fn shape_cast(
        &self,
        shape: &Collider,
        origin: Vec3,
        rotation: Quat,
        direction: Dir3,
        max_distance: f32,
        filter: &QueryFilter,
    ) -> Option<ShapeHit> {
        let shape = shape.to_engine(false)?;
        let context = self.context.single().ok()?;
        let options = rp::ShapeCastOptions {
            max_time_of_impact: max_distance,
            target_distance: 0.0,
            stop_at_penetration: true,
            compute_impact_geometry_on_penetration: true,
        };
        let (entity, hit) =
            filter.with_engine(&|entity| self.owner(entity), |f| context.cast_shape(origin, rotation, *direction, &shape, options, f))?;
        let details = hit.details?;
        Some(ShapeHit { entity: self.owner(entity), distance: hit.time_of_impact, point: details.witness1, normal: details.normal1 })
    }

    /// The colliders that overlap `shape` placed at `position`.
    pub fn overlap(&self, shape: &Collider, position: Vec3, rotation: Quat, filter: &QueryFilter) -> Vec<Entity> {
        let (Some(shape), Ok(context)) = (shape.to_engine(false), self.context.single()) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        filter.with_engine(&|entity| self.owner(entity), |f| {
            context.intersect_shape(position, rotation, &shape, f, |entity, _| {
                let owner = self.owner(entity);
                if !found.contains(&owner) {
                    found.push(owner);
                }
                true
            })
        });
        found
    }

    /// The colliders that contain the point.
    pub fn point(&self, point: Vec3, filter: &QueryFilter) -> Vec<Entity> {
        let Ok(context) = self.context.single() else {
            return Vec::new();
        };
        let mut found = Vec::new();
        filter.with_engine(&|entity| self.owner(entity), |f| {
            context.intersect_point(point, f, |entity, _| {
                let owner = self.owner(entity);
                if !found.contains(&owner) {
                    found.push(owner);
                }
                true
            })
        });
        found
    }
}
