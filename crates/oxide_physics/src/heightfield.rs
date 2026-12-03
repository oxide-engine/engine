//! Collider a campo di altezze: i pezzi di terreno.
//!
//! Non è una variante di [`Collider`](crate::Collider) perché porta migliaia di
//! valori: lo crea chi ha il terreno (`oxide_terrain`), anche in un thread di
//! lavoro, e le scene non lo salvano.

use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;
use std::sync::Arc;

/// Una griglia regolare di quote, centrata sull'entità.
#[derive(Debug, PartialEq)]
pub struct Heightfield {
    /// Campioni lungo X e Z.
    pub samples: UVec2,
    /// Quote riga per riga (X scorre più in fretta).
    pub heights: Vec<f32>,
    /// Metri lungo X e Z.
    pub extent: Vec2,
}

impl Heightfield {
    /// Quota e normale in un punto locale, sugli stessi triangoli del collider.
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
        // La diagonale va da (x, z+1) a (x+1, z).
        let (height, slope) = if f.x + f.y <= 1.0 {
            (a + (b - a) * f.x + (c - a) * f.y, Vec2::new(b - a, c - a))
        } else {
            (d + (c - d) * (1.0 - f.x) + (b - d) * (1.0 - f.y), Vec2::new(d - c, d - b))
        };
        let slope = slope * quads / self.extent;
        Some((height, Vec3::new(-slope.x, 1.0, -slope.y).normalize()))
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
        // Il motore vuole le colonne (X) una dopo l'altra, righe lungo Z.
        let (w, h) = (field.samples.x as usize, field.samples.y as usize);
        let columns = (0..w).flat_map(|x| (0..h).map(move |z| (x, z))).map(|(x, z)| field.heights[z * w + x]).collect();
        let scale = Vec3::new(field.extent.x, 1.0, field.extent.y);
        // Senza correggere gli spigoli interni una palla che rotola inciampa
        // tra un triangolo e l'altro.
        let shape = rp::Collider::heightfield_with_flags(columns, h, w, scale, rp::HeightFieldFlags::FIX_INTERNAL_EDGES);
        Self { field: Arc::new(field), shape }
    }
}

/// L'entità che il gioco deve vedere al posto di questo collider: i pezzi di
/// terreno rispondono ai raggi come il terreno intero.
#[derive(Component, Clone, Copy, Debug)]
pub struct ColliderOf(pub Entity);

pub(crate) fn sync_heightfields(mut commands: Commands, changed: Query<(Entity, &HeightfieldCollider), Changed<HeightfieldCollider>>) {
    for (entity, collider) in &changed {
        commands.entity(entity).insert(collider.shape.clone());
    }
}
