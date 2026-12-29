//! The collision that comes with an imported model.
//!
//! Like the height fields it is not a variant of [`Collider`]: a model may
//! have many shapes, or thousands of triangles. Who loads the model
//! (`oxide_runtime::collision`) prepares a [`ModelCollision`] in a worker thread
//! and puts a [`ModelCollider`] on its entity; the shapes are children of that
//! entity, hidden from the editor and from saved scenes. Queries and triggers
//! answer with the entity of the model.
//!
//! What a level or a game says about the entity wins: with a [`Collider`] of
//! its own, a [`CharacterController`] or [`NoCollision`] the model brings
//! nothing. Without a [`RigidBody`] it is still, like any other collider.

use std::sync::{Arc, OnceLock};

use bevy::ecs::entity::EntityHashSet;
use bevy::prelude::*;
use bevy_rapier3d::parry::shape::TypedShape;
use bevy_rapier3d::prelude as rp;
use oxide_remote::EditorOnly;

use crate::character::CharacterController;
use crate::components::{Collider, CollisionLayers, Mass, PhysicsMaterial, RigidBody, Sensor};
use crate::heightfield::ColliderOf;

/// The form of a piece of a model's collision.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelShape {
    Box { half: Vec3 },
    Sphere { radius: f32 },
    /// Standing along Z; `half_height` is that of the straight part.
    Capsule { half_height: f32, radius: f32 },
    /// The corners of a convex solid.
    Hull { points: Vec<Vec3> },
    /// Triangles: for bodies that do not move.
    Mesh { vertices: Vec<Vec3>, indices: Vec<[u32; 3]> },
}

/// A piece ready for the engine, in its place in the model.
#[derive(Clone)]
struct Piece {
    place: Transform,
    shape: rp::Collider,
    /// Its part of the volume of the model (for the mass).
    volume: f32,
}

/// The collision of a model, ready for the engine and shared by its instances.
pub struct ModelCollision {
    still: Vec<Piece>,
    /// For dynamic bodies, which cannot be made of triangles.
    moving: Vec<Piece>,
    has_triangles: bool,
    faces: OnceLock<Vec<[Vec3; 3]>>,
    /// The box around the shapes that stand still.
    bounds: Option<(Vec3, Vec3)>,
}

fn piece(place: Transform, shape: rp::Collider) -> Piece {
    let volume = shape.raw.mass_properties(1.0).mass().abs().max(1e-6);
    Piece { place, shape, volume }
}

fn piece_bounds(piece: &Piece) -> (Vec3, Vec3) {
    let bounds = piece.shape.raw.compute_local_aabb();
    let corners = (0..8).map(|corner| {
        let pick = |axis: usize| if corner >> axis & 1 == 0 { bounds.mins[axis] } else { bounds.maxs[axis] };
        piece.place.transform_point(Vec3::new(pick(0), pick(1), pick(2)))
    });
    corners.fold((Vec3::MAX, Vec3::MIN), |(low, high), corner| (low.min(corner), high.max(corner)))
}

fn hull(points: &[Vec3]) -> Option<rp::Collider> {
    rp::Collider::convex_hull(points).or_else(|| {
        // Points on a plane: a thin box around them.
        let (low, high) = points.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), p| (low.min(*p), high.max(*p)));
        let half = ((high - low) / 2.0).max(Vec3::splat(0.005));
        half.is_finite().then(|| rp::Collider::compound(vec![((low + high) / 2.0, Quat::IDENTITY, rp::Collider::cuboid(half.x, half.y, half.z))]))
    })
}

impl std::fmt::Debug for ModelCollision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ModelCollision of {} shapes", self.still.len())
    }
}

impl ModelCollision {
    /// Prepares the shapes, each with its place in the model. It can be
    /// called from any thread.
    pub fn new(shapes: Vec<(Vec3, Quat, ModelShape)>) -> Self {
        let (mut still, mut moving, mut hulls) = (Vec::new(), Vec::new(), Vec::new());
        let mut has_triangles = false;
        for (position, rotation, shape) in shapes {
            let place = Transform { translation: position, rotation, scale: Vec3::ONE };
            let simple = match shape {
                ModelShape::Box { half } => rp::Collider::cuboid(half.x, half.y, half.z),
                ModelShape::Sphere { radius } => rp::Collider::ball(radius),
                ModelShape::Capsule { half_height, radius } => rp::Collider::capsule_z(half_height, radius),
                ModelShape::Hull { points } => {
                    let points: Vec<Vec3> = points.iter().map(|p| place.transform_point(*p)).collect();
                    hulls.extend(hull(&points));
                    continue;
                }
                ModelShape::Mesh { vertices, indices } => {
                    has_triangles = true;
                    if let Some(hull) = hull(&vertices) {
                        moving.push(piece(place, hull));
                    }
                    match rp::Collider::trimesh(vertices, indices) {
                        Ok(mesh) => still.push(piece(place, mesh)),
                        Err(error) => warn!("model collision: {error}"),
                    }
                    continue;
                }
            };
            still.push(piece(place, simple.clone()));
            moving.push(piece(place, simple));
        }
        // The hulls are one compound: a table is one collider, not five. Their
        // points are already in place, so no part of it is turned.
        let together = match hulls.len() {
            0 => None,
            1 => hulls.pop(),
            _ => Some(rp::Collider::compound(hulls.into_iter().map(|hull| (Vec3::ZERO, Quat::IDENTITY, hull)).collect())),
        };
        if let Some(shape) = together {
            still.push(piece(Transform::IDENTITY, shape.clone()));
            moving.push(piece(Transform::IDENTITY, shape));
        }
        let bounds = still.iter().map(piece_bounds).reduce(|(low, high), (l, h)| (low.min(l), high.max(h)));
        Self { still, moving, has_triangles, faces: OnceLock::new(), bounds }
    }

    pub fn is_empty(&self) -> bool {
        self.still.is_empty()
    }

    /// The box around all of it, in the space of the model. `None`: it has no shapes.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        self.bounds
    }

    /// The triangles of all the shapes, in the space of the model: for the
    /// navigation mesh and for whoever draws them.
    pub fn faces(&self) -> &[[Vec3; 3]] {
        self.faces.get_or_init(|| {
            let mut out = Vec::new();
            for piece in &self.still {
                add_faces(piece.shape.raw.as_typed_shape(), piece.place, &mut out);
            }
            out
        })
    }
}

fn add_faces(shape: TypedShape, place: Transform, out: &mut Vec<[Vec3; 3]>) {
    let (points, triangles) = match shape {
        TypedShape::Cuboid(shape) => shape.to_trimesh(),
        TypedShape::Ball(shape) => shape.to_trimesh(24, 12),
        TypedShape::Capsule(shape) => shape.to_trimesh(24, 12),
        TypedShape::ConvexPolyhedron(shape) => shape.to_trimesh(),
        TypedShape::TriMesh(shape) => (shape.vertices().to_vec(), shape.indices().to_vec()),
        TypedShape::Compound(shape) => {
            for (pose, part) in shape.shapes() {
                let at = Vec3::new(pose.translation.x, pose.translation.y, pose.translation.z);
                add_faces(part.as_typed_shape(), place * Transform::from_translation(at), out);
            }
            return;
        }
        _ => return,
    };
    let point = |index: u32| {
        let p = points[index as usize];
        place.transform_point(Vec3::new(p.x, p.y, p.z))
    };
    out.extend(triangles.into_iter().map(|t| t.map(point)));
}

/// The collision of the model of this entity.
#[derive(Component, Clone)]
pub struct ModelCollider(pub Arc<ModelCollision>);

/// The model of this entity (and those below it) does not collide, whatever
/// its import settings say.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct NoCollision;

/// A child that carries a shape of a [`ModelCollider`].
#[derive(Component)]
pub(crate) struct ModelPart;

/// What the shapes of a model were made for: when it changes they are made again.
#[derive(Component, Clone, PartialEq)]
pub(crate) struct Applied {
    collision: usize,
    dynamic: bool,
    material: Option<PhysicsMaterial>,
    layers: Option<CollisionLayers>,
    mass: Option<f32>,
    sensor: bool,
}

type OwnChange = Or<(
    Changed<ModelCollider>,
    Changed<RigidBody>,
    Changed<PhysicsMaterial>,
    Changed<Mass>,
    Changed<CollisionLayers>,
    Added<Sensor>,
    Changed<ChildOf>,
)>;
type Around = Or<(Added<Collider>, Changed<RigidBody>, Added<CharacterController>, Added<NoCollision>, Added<Sensor>)>;

/// Which of the things that decide for a model were removed.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Removed<'w, 's> {
    colliders: RemovedComponents<'w, 's, Collider>,
    bodies: RemovedComponents<'w, 's, RigidBody>,
    characters: RemovedComponents<'w, 's, CharacterController>,
    off: RemovedComponents<'w, 's, NoCollision>,
    sensors: RemovedComponents<'w, 's, Sensor>,
    materials: RemovedComponents<'w, 's, PhysicsMaterial>,
    layers: RemovedComponents<'w, 's, CollisionLayers>,
    masses: RemovedComponents<'w, 's, Mass>,
    parents: RemovedComponents<'w, 's, ChildOf>,
    models: RemovedComponents<'w, 's, ModelCollider>,
}

impl Removed<'_, '_> {
    fn read(&mut self) -> Vec<Entity> {
        let mut out: Vec<Entity> = self.colliders.read().collect();
        out.extend(self.bodies.read());
        out.extend(self.characters.read());
        out.extend(self.off.read());
        out.extend(self.sensors.read());
        out.extend(self.materials.read());
        out.extend(self.layers.read());
        out.extend(self.masses.read());
        out.extend(self.parents.read());
        out.extend(self.models.read());
        out
    }
}

type Above<'a> = (Option<&'a RigidBody>, Has<Collider>, Has<CharacterController>, Has<NoCollision>, Has<Sensor>);

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn sync_models(
    mut commands: Commands,
    own: Query<Entity, (With<ModelCollider>, OwnChange)>,
    around: Query<(Entity, Has<Children>), Around>,
    mut removed: Removed,
    models: Query<(Entity, &ModelCollider, Option<&Applied>, Option<&PhysicsMaterial>, Option<&CollisionLayers>, Option<&Mass>, Has<Sensor>, Option<&GlobalTransform>)>,
    applied: Query<(), With<Applied>>,
    above: Query<Above>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    parts: Query<(), With<ModelPart>>,
) {
    let mut dirty: EntityHashSet = own.iter().collect();
    let touched = around.iter().filter(|(entity, has_children)| *has_children || models.contains(*entity)).map(|(entity, _)| entity);
    for entity in touched.chain(removed.read()) {
        // What is on an entity also decides for the models below it.
        dirty.insert(entity);
        dirty.extend(children.iter_descendants(entity).filter(|child| models.contains(*child)));
    }
    let clear = |commands: &mut Commands, entity: Entity| {
        for child in children.get(entity).into_iter().flatten().filter(|child| parts.contains(**child)) {
            commands.entity(*child).try_despawn();
        }
    };
    for entity in dirty {
        let Ok((_, model, before, material, layers, mass, sensor, global)) = models.get(entity) else {
            if applied.contains(entity) {
                clear(&mut commands, entity);
                commands.entity(entity).try_remove::<Applied>();
            }
            continue;
        };
        let wanted = body_of(entity, &above, &parents).map(|dynamic| Applied {
            collision: Arc::as_ptr(&model.0) as usize,
            dynamic,
            material: material.copied(),
            layers: layers.copied(),
            mass: mass.map(|mass| mass.0),
            sensor,
        });
        if wanted.as_ref() == before {
            continue;
        }
        clear(&mut commands, entity);
        let Some(wanted) = wanted else {
            commands.entity(entity).try_remove::<Applied>();
            continue;
        };
        if wanted.dynamic && model.0.has_triangles {
            debug!("{entity}: a body that moves cannot collide with triangles, it uses the convex hull of the model");
        }
        let pieces = if wanted.dynamic { &model.0.moving } else { &model.0.still };
        let total: f32 = pieces.iter().map(|piece| piece.volume).sum();
        for piece in pieces {
            // The physics may step before the transforms are propagated.
            let at = global.copied().unwrap_or_default() * piece.place;
            let mut child = commands.spawn((ModelPart, EditorOnly, ColliderOf(entity), ChildOf(entity), piece.shape.clone(), piece.place, at));
            if let Some(material) = wanted.material {
                child.insert((rp::Friction::coefficient(material.friction), rp::Restitution::coefficient(material.restitution)));
            }
            if let Some(layers) = wanted.layers {
                child.insert(layers.to_engine());
            }
            if let Some(mass) = wanted.mass {
                child.insert(rp::ColliderMassProperties::Mass((mass * piece.volume / total).max(1e-4)));
            }
            if wanted.sensor {
                child.insert((rp::Sensor, rp::ActiveEvents::COLLISION_EVENTS));
            }
        }
        commands.entity(entity).try_insert(wanted);
    }
}

/// Whether the body a model belongs to is moved by the simulation; `None`
/// when the model must not collide.
fn body_of(entity: Entity, above: &Query<Above>, parents: &Query<&ChildOf>) -> Option<bool> {
    let mut dynamic = None;
    for (level, at) in std::iter::once(entity).chain(parents.iter_ancestors(entity)).enumerate() {
        let Ok((body, collider, character, off, sensor)) = above.get(at) else { continue };
        if off || character {
            return None;
        }
        let moves = matches!(body, Some(RigidBody::Dynamic | RigidBody::Kinematic));
        // Its own collider replaces the model's. That of a parent only when
        // the two are one body: a crate placed under a floor in the Outliner
        // keeps its own.
        if collider && (level == 0 || moves && !sensor && dynamic.is_none()) {
            return None;
        }
        if let (None, Some(body)) = (dynamic, body) {
            dynamic = Some(*body == RigidBody::Dynamic);
        }
    }
    Some(dynamic.unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(sync_models).initialize(&mut World::new());
    }

    #[test]
    fn hulls_are_one_piece_and_keep_their_place() {
        let cube = |at: Vec3| {
            let points = (0..8).map(|i| Vec3::new((i & 1) as f32, (i >> 1 & 1) as f32, (i >> 2) as f32)).collect();
            (at, Quat::IDENTITY, ModelShape::Hull { points })
        };
        let model = ModelCollision::new(vec![cube(Vec3::ZERO), cube(Vec3::X * 3.0), (Vec3::Z, Quat::IDENTITY, ModelShape::Sphere { radius: 0.5 })]);
        assert_eq!((model.still.len(), model.moving.len()), (2, 2));
        assert!((model.still[1].volume - 2.0).abs() < 1e-3);
        let high = model.faces().iter().flatten().fold(Vec3::NEG_INFINITY, |high, p| high.max(*p));
        assert!(high.abs_diff_eq(Vec3::new(4.0, 1.0, 1.5), 1e-3), "{high}");
    }

    #[test]
    fn triangles_become_a_hull_when_they_move() {
        let vertices = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z];
        let indices = vec![[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]];
        let model = ModelCollision::new(vec![(Vec3::ZERO, Quat::IDENTITY, ModelShape::Mesh { vertices, indices })]);
        assert!(model.has_triangles && !model.is_empty());
        assert!(matches!(model.still[0].shape.raw.as_typed_shape(), TypedShape::TriMesh(_)));
        assert!(matches!(model.moving[0].shape.raw.as_typed_shape(), TypedShape::ConvexPolyhedron(_)));
        assert_eq!(model.faces().len(), 4);
    }
}
