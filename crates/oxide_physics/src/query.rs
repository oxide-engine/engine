//! Interrogazioni sul mondo fisico: raycast, shape cast e overlap.
//!
//! [`PhysicsQuery`] è una `SystemParam` di sola lettura: più sistemi possono
//! interrogare insieme, e dentro un sistema le chiamate si possono dividere
//! sui thread del `ComputeTaskPool` (per esempio con `par_chunk_map`, come fa
//! il benchmark).
//!
//! Le interrogazioni vedono il mondo com'era all'ultimo passo di fisica.

use crate::components::{Collider, CollisionLayers};
use crate::heightfield::ColliderOf;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;
use bevy_rapier3d::rapier::geometry::Collider as RapierCollider;

/// Quali collider considerare.
#[derive(Clone, Debug, Default)]
pub struct QueryFilter {
    /// Bit dei layer da colpire (vedi [`CollisionLayers::memberships`]).
    /// `None` = tutti.
    pub layers: Option<u32>,
    /// Entità da ignorare, di solito chi interroga.
    pub exclude: Vec<Entity>,
    /// Ignora i [`Sensor`](crate::Sensor).
    pub exclude_sensors: bool,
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

    /// Il filtro del motore; il predicato per le esclusioni vive quanto `predicate`.
    fn with_engine<T>(&self, run: impl FnOnce(rp::QueryFilter) -> T) -> T {
        let exclude = |entity: Entity, _: &RapierCollider| !self.exclude.contains(&entity);
        let mut filter = rp::QueryFilter::default();
        if let Some(layers) = self.layers {
            filter = filter.groups(CollisionLayers::new(u32::MAX, layers).to_engine());
        }
        if self.exclude_sensors {
            filter = filter.exclude_sensors();
        }
        if !self.exclude.is_empty() {
            filter = filter.predicate(&exclude);
        }
        run(filter)
    }
}

/// Il primo collider colpito da un raggio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    pub entity: Entity,
    /// Distanza dall'origine lungo la direzione.
    pub distance: f32,
    pub point: Vec3,
    /// Normale della superficie colpita, verso l'esterno.
    pub normal: Vec3,
}

/// Il primo collider toccato da una forma in movimento.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeHit {
    pub entity: Entity,
    /// Quanto la forma ha viaggiato prima del contatto.
    pub distance: f32,
    /// Punto di contatto sul collider colpito.
    pub point: Vec3,
    /// Normale del collider colpito nel punto di contatto.
    pub normal: Vec3,
}

/// Raycast, shape cast e overlap sul mondo fisico.
#[derive(SystemParam)]
pub struct PhysicsQuery<'w, 's> {
    context: rp::ReadRapierContext<'w, 's>,
    owners: Query<'w, 's, &'static ColliderOf>,
}

impl PhysicsQuery<'_, '_> {
    /// L'entità del gioco a cui appartiene un collider.
    fn owner(&self, entity: Entity) -> Entity {
        self.owners.get(entity).map_or(entity, |of| of.0)
    }

    /// Il primo collider lungo il raggio, entro `max_distance`. Un raggio che
    /// parte dentro un collider lo colpisce a distanza zero.
    pub fn raycast(&self, origin: Vec3, direction: Dir3, max_distance: f32, filter: &QueryFilter) -> Option<RayHit> {
        let context = self.context.single().ok()?;
        let (entity, hit) = filter
            .with_engine(|f| context.cast_ray_and_get_normal(origin, *direction, max_distance, true, f))?;
        Some(RayHit { entity: self.owner(entity), distance: hit.time_of_impact, point: hit.point, normal: hit.normal })
    }

    /// Tutti i collider lungo il raggio (al più `max_hits`), dal più vicino.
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
        filter.with_engine(|f| {
            context.intersect_ray(origin, *direction, max_distance, true, f, |entity, _, hit| {
                hits.push(RayHit { entity: self.owner(entity), distance: hit.time_of_impact, point: hit.point, normal: hit.normal });
                true
            })
        });
        hits.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        hits.truncate(max_hits);
        hits
    }

    /// Fa scorrere `shape` (ruotata di `rotation`) da `origin` lungo
    /// `direction` e restituisce il primo contatto. Le forme da mesh non sono
    /// ammesse: restituisce `None`.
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
            filter.with_engine(|f| context.cast_shape(origin, rotation, *direction, &shape, options, f))?;
        let details = hit.details?;
        Some(ShapeHit { entity: self.owner(entity), distance: hit.time_of_impact, point: details.witness1, normal: details.normal1 })
    }

    /// I collider che si sovrappongono a `shape` posta in `position`.
    pub fn overlap(&self, shape: &Collider, position: Vec3, rotation: Quat, filter: &QueryFilter) -> Vec<Entity> {
        let (Some(shape), Ok(context)) = (shape.to_engine(false), self.context.single()) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        filter.with_engine(|f| {
            context.intersect_shape(position, rotation, &shape, f, |entity, _| {
                found.push(self.owner(entity));
                true
            })
        });
        found
    }

    /// I collider che contengono il punto.
    pub fn point(&self, point: Vec3, filter: &QueryFilter) -> Vec<Entity> {
        let Ok(context) = self.context.single() else {
            return Vec::new();
        };
        let mut found = Vec::new();
        filter.with_engine(|f| {
            context.intersect_point(point, f, |entity, _| {
                found.push(self.owner(entity));
                true
            })
        });
        found
    }
}
