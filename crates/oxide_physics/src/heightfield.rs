//! Collider a campo di altezze: i pezzi di terreno.
//!
//! Non è una variante di [`Collider`](crate::Collider) perché porta migliaia di
//! valori: lo crea chi ha il terreno (`oxide_terrain`), anche in un thread di
//! lavoro, e le scene non lo salvano.

use crate::components::STAND;
use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;
use oxide_remote::EditorOnly;
use std::sync::Arc;

/// Una griglia regolare di quote, centrata sull'entità.
#[derive(Debug, PartialEq)]
pub struct Heightfield {
    /// Samples along X and Y.
    pub samples: UVec2,
    /// Heights (Z), row by row: X runs faster.
    pub heights: Vec<f32>,
    /// Metres along X and Y.
    pub extent: Vec2,
}

impl Heightfield {
    /// Height and normal at a local point, on the same triangles as the collider.
    pub fn sample(&self, local: Vec2) -> Option<(f32, Vec3)> {
        let quads = (self.samples - UVec2::ONE).as_vec2();
        let grid = (local / self.extent + 0.5) * quads;
        if !(grid.x >= 0.0 && grid.y >= 0.0 && grid.x <= quads.x && grid.y <= quads.y) {
            return None;
        }
        let cell = grid.as_uvec2().min(self.samples - UVec2::splat(2));
        let f = grid - cell.as_vec2();
        let w = self.samples.x as usize;
        let i = cell.y as usize * w + cell.x as usize;
        let [a, b, c, d] = [i, i + 1, i + w, i + w + 1].map(|i| self.heights[i]);
        // The diagonal goes from (x, y+1) to (x+1, y).
        let (height, slope) = if f.x + f.y <= 1.0 {
            (a + (b - a) * f.x + (c - a) * f.y, Vec2::new(b - a, c - a))
        } else {
            (d + (c - d) * (1.0 - f.x) + (b - d) * (1.0 - f.y), Vec2::new(d - c, d - b))
        };
        let slope = slope * quads / self.extent;
        Some((height, Vec3::new(-slope.x, -slope.y, 1.0).normalize()))
    }
}

/// Il collider di un [`Heightfield`], già pronto per il motore.
#[derive(Component, Clone)]
pub struct HeightfieldCollider {
    pub field: Arc<Heightfield>,
    shape: rp::Collider,
}

impl HeightfieldCollider {
    /// Prepara il collider. Si può chiamare da qualsiasi thread.
    pub fn new(field: Heightfield) -> Self {
        // Rapier's height field stands along Y, with its rows along Z and its
        // columns along X, stored column by column. Turned by `STAND` the rows
        // run along our X and the columns along our Y: the same order as ours.
        let (rows, columns) = (field.samples.x as usize, field.samples.y as usize);
        let scale = Vec3::new(field.extent.y, 1.0, field.extent.x);
        // Without fixing the internal edges a rolling ball stumbles between
        // one triangle and the next.
        let shape = rp::Collider::heightfield_with_flags(field.heights.clone(), rows, columns, scale, rp::HeightFieldFlags::FIX_INTERNAL_EDGES);
        Self { field: Arc::new(field), shape }
    }
}

/// L'entità che il gioco deve vedere al posto di questo collider: i pezzi di
/// terreno rispondono ai raggi come il terreno intero.
#[derive(Component, Clone, Copy, Debug)]
pub struct ColliderOf(pub Entity);

/// The child that carries the shape of a [`HeightfieldCollider`], turned so that
/// the heights go up. (Inside a compound a height field answers to rays but
/// touches nothing.)
#[derive(Component)]
pub(crate) struct HeightfieldShape;

#[allow(clippy::type_complexity)]
pub(crate) fn sync_heightfields(
    mut commands: Commands,
    changed: Query<
        (Entity, &HeightfieldCollider, Option<&ColliderOf>, Option<&GlobalTransform>, Option<&Children>),
        Changed<HeightfieldCollider>,
    >,
    shapes: Query<(), With<HeightfieldShape>>,
) {
    for (entity, collider, owner, transform, children) in &changed {
        if let Some(child) = children.and_then(|children| children.iter().find(|&child| shapes.contains(child))) {
            commands.entity(child).insert(collider.shape.clone());
            continue;
        }
        let local = Transform::from_rotation(STAND);
        // The physics may step before the transforms are propagated.
        let global = transform.copied().unwrap_or_default() * local;
        commands.spawn((
            HeightfieldShape,
            EditorOnly,
            ColliderOf(owner.map_or(entity, |of| of.0)),
            ChildOf(entity),
            collider.shape.clone(),
            local,
            global,
        ));
    }
}
