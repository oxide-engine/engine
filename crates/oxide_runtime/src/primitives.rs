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
    /// How far from its middle it goes at most.
    pub fn reach(self) -> f32 {
        match self {
            Self::Cuboid { size } => size.length() / 2.0,
            Self::Plane { size } => size.length() / 2.0,
            Self::Sphere { radius } => radius,
            Self::Cylinder { radius, height } => radius.hypot(height / 2.0),
            Self::Capsule { radius, length } => radius + length / 2.0,
        }
    }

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

/// The mesh made for a [`Shape`]: it goes away with it (`change_mesh`), one that
/// someone else gave to the entity does not.
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct BuiltMesh(pub AssetId<Mesh>);

/// The material made for a [`BaseColor`], likewise: a mesh that comes back
/// to an entity needs it inserted again to be drawn.
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct BuiltMaterial(pub AssetId<StandardMaterial>);

/// Base colour of the standard material.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct BaseColor(pub Color);

impl Default for BaseColor {
    fn default() -> Self {
        Self(Color::WHITE)
    }
}

impl BaseColor {
    /// The colour of a shape made in the editor: a middle grey (0.21 of the light, a little
    /// above a grey card). The exposure of a day puts a surface of 0.18 at middle grey on the
    /// display, so a floor of this colour in the sun stays in the middle of the picture and
    /// the lit and shaded faces of a cube on it stay apart; a pale grey of 0.8 (0.6 of the
    /// light) ends near white there, and the faces merge.
    pub const NEW_SHAPE: Self = Self(Color::srgb(0.5, 0.5, 0.5));
}

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(PostUpdate, (build_meshes, build_materials, outliner_follows_shape));
}

/// The Outliner shows each shape with its own icon: when Details turns a cube
/// into a sphere, the editor has to read the entities again. Only a change of
/// shape counts, not a change of size (a slider drag would reload the list on
/// every frame).
fn outliner_follows_shape(
    shapes: Query<(Entity, &Shape), Changed<Shape>>,
    mut removed: RemovedComponents<Shape>,
    mut known: Local<bevy::platform::collections::HashMap<Entity, std::mem::Discriminant<Shape>>>,
    state: Option<ResMut<oxide_remote::editor::EditorState>>,
) {
    for entity in removed.read() {
        known.remove(&entity);
    }
    let mut changed = false;
    for (entity, shape) in &shapes {
        let kind = std::mem::discriminant(shape);
        // A new entity is already counted by the editor (`Added<Transform>`).
        changed |= known.insert(entity, kind).is_some_and(|before| before != kind);
    }
    if changed && let Some(mut state) = state {
        state.world_revision += 1;
    }
}

/// Bevy builds its shapes with Y up. Without the renderer nobody looks at them.
fn from_y_up(mesh: Mesh) -> Mesh {
    #[cfg(feature = "render")]
    let mesh = oxide_render::axes::MeshFromYUp::from_y_up(mesh);
    mesh
}

/// The mesh of each shape and size in use. Shapes that are the same share it: they are
/// drawn together, and what is made out of a mesh (the triangles of a displacement, the
/// distance field and the cards of the indirect light) is made and kept once. A level of
/// two hundred equal bricks had two hundred of each.
#[derive(Default)]
struct ShapeMeshes(bevy::platform::collections::HashMap<ShapeKey, AssetId<Mesh>>);

type ShapeKey = (std::mem::Discriminant<Shape>, [u32; 3]);

fn key(shape: &Shape) -> ShapeKey {
    let sizes = match *shape {
        Shape::Cuboid { size } => size.to_array(),
        Shape::Plane { size } => [size.x, size.y, 0.0],
        Shape::Sphere { radius } => [radius, 0.0, 0.0],
        Shape::Cylinder { radius, height } => [radius, height, 0.0],
        Shape::Capsule { radius, length } => [radius, length, 0.0],
    };
    (std::mem::discriminant(shape), sizes.map(f32::to_bits))
}

fn build_meshes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    shapes: Query<(Entity, &Shape), Changed<Shape>>,
    mut shared: Local<ShapeMeshes>,
) {
    if shapes.is_empty() {
        return;
    }
    // Only the entities keep them alive: a size nobody has any more goes away.
    shared.0.retain(|_, id| meshes.contains(*id));
    for (entity, shape) in &shapes {
        let key = key(shape);
        if let Some(mesh) = shared.0.get(&key).and_then(|id| meshes.get_strong_handle(*id)) {
            commands.entity(entity).insert((BuiltMesh(mesh.id()), Mesh3d(mesh)));
            continue;
        }
        let mesh = match *shape {
            Shape::Cuboid { size } => meshes.add(from_y_up(Cuboid::from_size(y_up::size_back(size)).into())),
            Shape::Plane { size } => meshes.add(from_y_up(Plane3d::default().mesh().size(size.y, size.x).into())),
            Shape::Sphere { radius } => meshes.add(from_y_up(Sphere::new(radius).mesh().uv(32, 18))),
            Shape::Cylinder { radius, height } => meshes.add(from_y_up(Cylinder::new(radius, height).into())),
            Shape::Capsule { radius, length } => meshes.add(from_y_up(Capsule3d::new(radius, length).into())),
        };
        shared.0.insert(key, mesh.id());
        commands.entity(entity).insert((BuiltMesh(mesh.id()), Mesh3d(mesh)));
    }
}

fn build_materials(
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
    colors: Query<(Entity, &BaseColor, Option<&MeshMaterial3d<StandardMaterial>>), Or<(Changed<BaseColor>, Added<Shape>)>>,
) {
    for (entity, color, existing) in &colors {
        // The existing material is updated instead of creating a new one on every
        // change from the inspector.
        if let Some(mut material) = existing.and_then(|handle| materials.get_mut(&handle.0)) {
            material.base_color = color.0;
            continue;
        }
        let handle = materials.add(StandardMaterial::from(color.0));
        commands.entity(entity).insert((BuiltMaterial(handle.id()), MeshMaterial3d(handle)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_remote::editor::EditorState;

    #[test]
    fn outliner_follows_shape_initializes() {
        let mut world = World::new();
        IntoSystem::into_system(outliner_follows_shape).initialize(&mut world);
    }

    #[test]
    fn equal_shapes_share_their_mesh() {
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        let mut schedule = Schedule::default();
        schedule.add_systems(build_meshes);
        let brick = Shape::Cuboid { size: Vec3::new(2.0, 1.0, 0.5) };
        let first = world.spawn(brick).id();
        schedule.run(&mut world);
        // One that comes later too.
        let second = world.spawn(brick).id();
        let ball = world.spawn(Shape::Sphere { radius: 2.0 }).id();
        schedule.run(&mut world);
        let mesh = |world: &World, entity| world.get::<Mesh3d>(entity).unwrap().0.clone();
        assert_eq!(mesh(&world, first), mesh(&world, second));
        assert_ne!(mesh(&world, first), mesh(&world, ball));
        // A new size is a mesh of its own, and the other brick stays as it was.
        *world.get_mut::<Shape>(second).unwrap() = Shape::Cuboid { size: Vec3::ONE };
        schedule.run(&mut world);
        assert_ne!(mesh(&world, first), mesh(&world, second));
        assert_eq!(world.resource::<Assets<Mesh>>().len(), 3);
    }

    #[test]
    fn a_new_shape_reloads_the_outliner_a_new_size_does_not() {
        let mut world = World::new();
        world.init_resource::<EditorState>();
        let mut schedule = Schedule::default();
        schedule.add_systems(outliner_follows_shape);
        let revision = |world: &World| world.resource::<EditorState>().world_revision;

        let entity = world.spawn(Shape::Cuboid { size: Vec3::ONE }).id();
        schedule.run(&mut world);
        assert_eq!(revision(&world), 0, "a new entity is counted by the editor already");

        *world.get_mut::<Shape>(entity).unwrap() = Shape::Cuboid { size: Vec3::splat(2.0) };
        schedule.run(&mut world);
        assert_eq!(revision(&world), 0, "same shape, new size");

        *world.get_mut::<Shape>(entity).unwrap() = Shape::Sphere { radius: 0.5 };
        schedule.run(&mut world);
        assert_eq!(revision(&world), 1, "cube to sphere");
    }
}
