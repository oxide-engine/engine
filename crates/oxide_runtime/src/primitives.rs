//! Shapes and colors described by data, so a level can save them and Details
//! can edit them.
//!
//! A mesh made at runtime has a handle without a path, which a level cannot
//! save. These components describe the shape and the color; a system turns them
//! into `Mesh3d` and `MeshMaterial3d` every time they change.
//!
//! Sizes are along the axes of the engine: cylinders and capsules stand along Z,
//! planes lie on the ground (X by Y) and look up.

use bevy::prelude::*;
use oxide_axes::y_up;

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

/// Thickness of the collider of a plane, which has none of its own.
#[cfg(feature = "physics")]
const PLANE_THICKNESS: f32 = 0.02;

impl Shape {
    /// The collider that has the same size as the shape.
    #[cfg(feature = "physics")]
    pub fn collider(self) -> oxide_physics::Collider {
        use oxide_physics::Collider;
        match self {
            Self::Cuboid { size } => Collider::Cuboid { size },
            Self::Plane { size } => Collider::Cuboid { size: size.extend(PLANE_THICKNESS) },
            Self::Sphere { radius } => Collider::Sphere { radius },
            Self::Cylinder { radius, height } => Collider::Cylinder { radius, height },
            // `length` is the straight part; the collider counts the caps too.
            Self::Capsule { radius, length } => Collider::Capsule { radius, height: length + 2.0 * radius },
        }
    }
}

/// Base colour of the standard material.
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

/// Bevy builds its shapes with Y up. Without the renderer nobody looks at them.
fn from_y_up(mesh: Mesh) -> Mesh {
    #[cfg(feature = "render")]
    let mesh = oxide_render::axes::MeshFromYUp::from_y_up(mesh);
    mesh
}

fn build_meshes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    shapes: Query<(Entity, &Shape), Changed<Shape>>,
) {
    for (entity, shape) in &shapes {
        let mesh = match *shape {
            Shape::Cuboid { size } => meshes.add(from_y_up(Cuboid::from_size(y_up::size_back(size)).into())),
            Shape::Plane { size } => meshes.add(from_y_up(Plane3d::default().mesh().size(size.y, size.x).into())),
            Shape::Sphere { radius } => meshes.add(from_y_up(Sphere::new(radius).mesh().uv(32, 18))),
            Shape::Cylinder { radius, height } => meshes.add(from_y_up(Cylinder::new(radius, height).into())),
            Shape::Capsule { radius, length } => meshes.add(from_y_up(Capsule3d::new(radius, length).into())),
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
        // The existing material is updated instead of creating a new one on every
        // change from the inspector.
        if let Some(mut material) = existing.and_then(|handle| materials.get_mut(&handle.0)) {
            material.base_color = color.0;
            continue;
        }
        let handle = materials.add(StandardMaterial::from(color.0));
        commands.entity(entity).insert(MeshMaterial3d(handle));
    }
}
