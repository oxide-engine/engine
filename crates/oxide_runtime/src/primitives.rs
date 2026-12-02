//! Forme e colori descritti da dati, quindi serializzabili e modificabili
//! dall'inspector.
//!
//! Finché non esiste una pipeline di asset (Fase 2) una mesh creata a
//! runtime ha un handle senza percorso, che una scena non può salvare. Questi
//! componenti descrivono la forma e il colore; un sistema ne ricava `Mesh3d` e
//! `MeshMaterial3d` ogni volta che cambiano.

use bevy::prelude::*;

#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub enum Shape {
    Cuboid { size: Vec3 },
    Plane { size: Vec2 },
    Sphere { radius: f32 },
    Cylinder { radius: f32, height: f32 },
    Capsule { radius: f32, length: f32 },
}

impl Default for Shape {
    fn default() -> Self {
        Self::Cuboid { size: Vec3::ONE }
    }
}

/// Colore base del materiale standard.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct BaseColor(pub Color);

impl Default for BaseColor {
    fn default() -> Self {
        Self(Color::WHITE)
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(PostUpdate, (build_meshes, build_materials));
}

fn build_meshes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    shapes: Query<(Entity, &Shape), Changed<Shape>>,
) {
    for (entity, shape) in &shapes {
        let mesh = match *shape {
            Shape::Cuboid { size } => meshes.add(Cuboid::from_size(size)),
            Shape::Plane { size } => meshes.add(Plane3d::default().mesh().size(size.x, size.y)),
            Shape::Sphere { radius } => meshes.add(Sphere::new(radius).mesh().uv(32, 18)),
            Shape::Cylinder { radius, height } => meshes.add(Cylinder::new(radius, height)),
            Shape::Capsule { radius, length } => meshes.add(Capsule3d::new(radius, length)),
        };
        commands.entity(entity).insert(Mesh3d(mesh));
    }
}

fn build_materials(
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
    colors: Query<(Entity, &BaseColor, Option<&MeshMaterial3d<StandardMaterial>>), Changed<BaseColor>>,
) {
    for (entity, color, existing) in &colors {
        // Si aggiorna il materiale esistente invece di crearne uno nuovo a ogni
        // modifica dall'inspector.
        if let Some(mut material) = existing.and_then(|handle| materials.get_mut(&handle.0)) {
            material.base_color = color.0;
            continue;
        }
        let handle = materials.add(StandardMaterial::from(color.0));
        commands.entity(entity).insert(MeshMaterial3d(handle));
    }
}
