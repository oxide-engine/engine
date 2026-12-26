//! Change Mesh in the editor: the entities of the level that show a mesh, a
//! [`Shape`] or a model ([`AssetInstance`]), show another one and stay the same
//! entities: same place, name, children and components.
//!
//! What depends on the mesh follows it. The size of a shape carries over to the
//! next one, the collider made for the old shape becomes the one of the new
//! shape (a model brings its own collision), and the material stays where it
//! still means something. The reply lists every component that changed, before
//! and after, so that the editor undoes it all in one step.
//!
//! Undoing removes and inserts components one by one: what a system made from
//! them (the mesh of a shape, the pieces of a model) goes away with the
//! component, see [`shape_removed`] and [`model_removed`].

use crate::instances::{AssetInstance, ImportedScene, is_instantiable};
use crate::primitives::{BaseColor, BuiltMaterial, BuiltMesh, Shape};
use bevy::prelude::*;
use bevy::reflect::serde::TypedReflectSerializer;
use bevy::remote::BrpResult;
use bevy::world_serialization::{WorldAssetRoot, WorldInstance, WorldInstanceSpawner};
use oxide_protocol::editing::{ChangeMesh, ChangedMeshes, ComponentChange, MeshTarget, Primitive, methods};
use oxide_remote::{AssetPart, OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin.with_method(methods::ENTITY_CHANGE_MESH, change_method)
}

pub(crate) fn plugin(app: &mut App) {
    app.add_observer(shape_removed).add_observer(model_removed);
}

fn change_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ChangeMesh = parse_params(params)?;
    let changed = change(world, &request).map_err(invalid_params)?;
    serde_json::to_value(changed).map_err(|err| internal_error(err.to_string()))
}

/// The mesh an entity gets.
#[derive(Clone, Debug, PartialEq)]
enum Mesh {
    /// A primitive as large as the shape that was there.
    Primitive(Primitive),
    Shape(Shape),
    Model(String),
}

/// Gives another mesh to the entities that have one; the others are left alone.
pub fn change(world: &mut World, request: &ChangeMesh) -> Result<ChangedMeshes, String> {
    let find = |world: &World, bits: u64| {
        Entity::try_from_bits(bits).filter(|entity| world.get_entity(*entity).is_ok()).ok_or_else(|| format!("entity {bits} does not exist"))
    };
    let mut source = None;
    let mesh = match &request.to {
        MeshTarget::Primitive(primitive) => Mesh::Primitive(*primitive),
        MeshTarget::Model(path) => Mesh::Model(path.trim().replace('\\', "/")),
        MeshTarget::Entity(bits) => {
            let entity = find(world, *bits)?;
            source = Some(entity);
            match (world.get::<AssetInstance>(entity), world.get::<Shape>(entity)) {
                (Some(model), _) => Mesh::Model(model.path.clone()),
                (None, Some(shape)) => Mesh::Shape(*shape),
                (None, None) => return Err("that object has no mesh to take".to_owned()),
            }
        }
    };
    if let Mesh::Model(path) = &mesh {
        if !is_instantiable(path) {
            return Err(format!("{path} is not a model (.gltf, .glb)"));
        }
        if world.get_resource::<crate::assets::ProjectAssets>().is_some_and(|assets| !assets.contains(path)) {
            return Err(format!("{path} is not among the imported assets of the project"));
        }
    }
    let mut targets = Vec::new();
    for bits in &request.entities {
        let entity = find(world, *bits)?;
        let has_mesh = world.get::<Shape>(entity).is_some() || world.get::<AssetInstance>(entity).is_some();
        if has_mesh && Some(entity) != source && !targets.contains(&entity) {
            targets.push(entity);
        }
    }
    if targets.is_empty() {
        return Err("none of these objects has a mesh to change".to_owned());
    }
    let mut changes = Vec::new();
    for entity in targets {
        Changer { world, entity, changes: &mut changes }.change(&mesh)?;
    }
    Ok(ChangedMeshes { changes })
}

/// Changes the components of an entity and keeps what they were.
struct Changer<'a> {
    world: &'a mut World,
    entity: Entity,
    changes: &'a mut Vec<ComponentChange>,
}

impl Changer<'_> {
    fn get<C: Component + Clone>(&self) -> Option<C> {
        self.world.get::<C>(self.entity).cloned()
    }

    /// Writes (`Some`) or removes (`None`) a component; nothing if it is already so.
    fn set<C: Component<Mutability = bevy::ecs::component::Mutable> + Reflect + TypePath + Clone + PartialEq>(&mut self, after: Option<C>) -> Result<(), String> {
        let before = self.get::<C>();
        if before == after {
            return Ok(());
        }
        let registry = self.world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let json = |value: &Option<C>| {
            value.as_ref().map(|value| serde_json::to_value(TypedReflectSerializer::new(value.as_partial_reflect(), &registry))).transpose().map_err(|err| err.to_string())
        };
        self.changes.push(ComponentChange {
            entity: self.entity.to_bits(),
            component: C::type_path().to_owned(),
            before: json(&before)?,
            after: json(&after)?,
        });
        let mut entity = self.world.entity_mut(self.entity);
        match after {
            Some(value) => entity.insert(value),
            None => entity.remove::<C>(),
        };
        Ok(())
    }

    fn change(&mut self, mesh: &Mesh) -> Result<(), String> {
        let old = self.get::<Shape>();
        match mesh {
            Mesh::Model(path) => {
                if self.get::<AssetInstance>().is_some_and(|model| model.path == *path) {
                    return Ok(());
                }
                self.collider(old, None)?;
                self.set::<Shape>(None)?;
                // The model has its own materials. From model to model the
                // slots stay: they count again for the materials with the same name.
                self.set::<BaseColor>(None)?;
                #[cfg(feature = "render")]
                self.set::<oxide_render::material_graph::GraphMaterial>(None)?;
                self.set(Some(AssetInstance { path: path.clone() }))
            }
            Mesh::Primitive(_) | Mesh::Shape(_) => {
                let shape = match mesh {
                    Mesh::Shape(shape) => *shape,
                    Mesh::Primitive(primitive) => shape_like(*primitive, old),
                    Mesh::Model(_) => unreachable!("handled above"),
                };
                self.collider(old, Some(shape))?;
                self.set::<AssetInstance>(None)?;
                self.set(Some(shape))?;
                #[cfg(feature = "render")]
                self.first_slot_as_material()?;
                if self.get::<BaseColor>().is_none() {
                    self.set(Some(BaseColor(Color::srgb(0.8, 0.8, 0.8))))?;
                }
                Ok(())
            }
        }
    }

    /// A shape has one material: the first one chosen for the model.
    #[cfg(feature = "render")]
    fn first_slot_as_material(&mut self) -> Result<(), String> {
        use oxide_render::material_graph::GraphMaterial;
        let Some(slots) = self.get::<crate::material::ModelMaterials>() else { return Ok(()) };
        self.set::<crate::material::ModelMaterials>(None)?;
        match slots.slots.iter().find(|slot| !slot.material.is_empty()) {
            Some(slot) if self.get::<GraphMaterial>().is_none() => self.set(Some(GraphMaterial::new(&slot.material))),
            _ => Ok(()),
        }
    }

    /// The collider made for the old mesh becomes the one of the new mesh; one
    /// of another size or shape was chosen by hand and stays.
    #[cfg(feature = "physics")]
    fn collider(&mut self, old: Option<Shape>, new: Option<Shape>) -> Result<(), String> {
        use oxide_physics::{Collider, ModelCollider, RigidBody};
        let collider = self.get::<Collider>();
        if collider.is_some() && collider != old.map(Shape::collider) {
            return Ok(());
        }
        let Some(shape) = new else { return self.set::<Collider>(None) };
        let body = self.get::<RigidBody>();
        // A model with a collision blocks also without a body of its own.
        let blocks = collider.is_some() || body.is_some() || self.world.get::<ModelCollider>(self.entity).is_some();
        if !blocks {
            return Ok(());
        }
        if body.is_none() {
            self.set(Some(RigidBody::Static))?;
        }
        self.set(Some(shape.collider()))
    }

    #[cfg(not(feature = "physics"))]
    fn collider(&mut self, _old: Option<Shape>, _new: Option<Shape>) -> Result<(), String> {
        Ok(())
    }
}

/// `primitive` as large as the box around `old`; as large as in the Add menu
/// when it takes the place of a model.
fn shape_like(primitive: Primitive, old: Option<Shape>) -> Shape {
    let Some(old) = old else {
        return match primitive {
            Primitive::Cube => Shape::Cuboid { size: Vec3::ONE },
            Primitive::Sphere => Shape::Sphere { radius: 0.5 },
            Primitive::Plane => Shape::Plane { size: Vec2::splat(4.0) },
            Primitive::Cylinder => Shape::Cylinder { radius: 0.5, height: 1.0 },
            Primitive::Capsule => Shape::Capsule { radius: 0.4, length: 1.0 },
        };
    };
    let size = match old {
        Shape::Cuboid { size } => size,
        // A plane has no height: a metre, as the shapes of the Add menu.
        Shape::Plane { size } => size.extend(1.0),
        Shape::Sphere { radius } => Vec3::splat(radius * 2.0),
        Shape::Cylinder { radius, height } => Vec3::new(radius * 2.0, radius * 2.0, height),
        Shape::Capsule { radius, length } => Vec3::new(radius * 2.0, radius * 2.0, length + radius * 2.0),
    };
    let across = size.x.max(size.y) / 2.0;
    match (primitive, old) {
        // The same shape keeps its exact size.
        (Primitive::Cube, Shape::Cuboid { .. })
        | (Primitive::Sphere, Shape::Sphere { .. })
        | (Primitive::Plane, Shape::Plane { .. })
        | (Primitive::Cylinder, Shape::Cylinder { .. })
        | (Primitive::Capsule, Shape::Capsule { .. }) => old,
        (Primitive::Cube, _) => Shape::Cuboid { size },
        (Primitive::Sphere, _) => Shape::Sphere { radius: size.max_element() / 2.0 },
        (Primitive::Plane, _) => Shape::Plane { size: size.truncate() },
        (Primitive::Cylinder, _) => Shape::Cylinder { radius: across, height: size.z },
        (Primitive::Capsule, _) => {
            // As tall as the old one, and never a ball: it would look like a sphere.
            let radius = across.min(size.z * 0.4);
            Shape::Capsule { radius, length: size.z - radius * 2.0 }
        }
    }
}

/// The mesh of an entity before it was subdivided or painted.
fn original(entity: &EntityWorldMut, mesh: &Mesh3d) -> AssetId<bevy::mesh::Mesh> {
    #[cfg(feature = "render")]
    let mesh = oxide_render::vertex_paint::unpainted_mesh(mesh, entity.get(), entity.get());
    #[cfg(not(feature = "render"))]
    let _ = entity;
    mesh.id()
}

/// A shape removed (Change Mesh, its undo, Details) takes its mesh and its
/// material away. Those that someone else put in their place stay.
fn shape_removed(removed: On<Remove<Shape>>, mut commands: Commands) {
    let entity = removed.entity;
    commands.queue(move |world: &mut World| {
        let Ok(mut entity) = world.get_entity_mut(entity) else { return };
        if entity.contains::<Shape>() {
            return;
        }
        if let Some(built) = entity.take::<BuiltMesh>()
            && entity.get::<Mesh3d>().is_some_and(|mesh| original(&entity, mesh) == built.0)
        {
            entity.remove::<Mesh3d>();
        }
        if let Some(built) = entity.take::<BuiltMaterial>()
            && entity.get::<MeshMaterial3d<StandardMaterial>>().is_some_and(|material| material.id() == built.0)
        {
            entity.remove::<MeshMaterial3d<StandardMaterial>>();
        }
    });
}

/// A model removed takes its pieces away. What hangs from a piece stays, on
/// the entity.
fn model_removed(removed: On<Remove<AssetInstance>>, mut commands: Commands) {
    let entity = removed.entity;
    commands.queue(move |world: &mut World| {
        if !world.get_entity(entity).is_ok_and(|entity| !entity.contains::<AssetInstance>()) {
            return;
        }
        let mut stack: Vec<Entity> = children_of(world, entity);
        let mut hanging = Vec::new();
        while let Some(at) = stack.pop() {
            if world.get::<AssetPart>(at).is_some_and(|part| part.instance == entity) {
                stack.extend(children_of(world, at));
            } else if world.get::<ChildOf>(at).is_some_and(|child| child.parent() != entity) {
                hanging.push(at);
            }
        }
        for child in hanging {
            world.entity_mut(child).set_parent_in_place(entity);
        }
        let instance = world.get::<WorldInstance>(entity).map(|instance| **instance);
        if let Some(instance) = instance
            && world.contains_resource::<WorldInstanceSpawner>()
        {
            world.resource_scope(|world, mut spawner: Mut<WorldInstanceSpawner>| spawner.despawn_instance_sync(world, &instance));
        }
        // Pieces that no instance accounts for (after Play they are made again
        // from the level).
        for piece in children_of(world, entity) {
            if world.get::<AssetPart>(piece).is_some_and(|part| part.instance == entity) {
                world.entity_mut(piece).despawn();
            }
        }
        world.entity_mut(entity).remove::<(WorldAssetRoot, WorldInstance, ImportedScene)>();
    });
}

fn children_of(world: &World, entity: Entity) -> Vec<Entity> {
    world.get::<Children>(entity).map(|children| children.iter().collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(TransformPlugin).add_plugins(plugin);
        app.register_type::<Shape>().register_type::<BaseColor>().register_type::<AssetInstance>();
        #[cfg(feature = "physics")]
        app.register_type::<oxide_physics::Collider>().register_type::<oxide_physics::RigidBody>();
        #[cfg(feature = "render")]
        app.register_type::<crate::material::ModelMaterials>().register_type::<oxide_render::material_graph::GraphMaterial>();
        app
    }

    fn to(world: &mut World, entities: &[Entity], target: MeshTarget) -> Result<ChangedMeshes, String> {
        change(world, &ChangeMesh { entities: entities.iter().map(|entity| entity.to_bits()).collect(), to: target })
    }

    #[test]
    fn a_cube_becomes_a_model_and_stays_the_same_entity() {
        let mut app = app();
        let world = app.world_mut();
        let cube = crate::editing::create(world, oxide_protocol::editing::EntityKind::Cube, None);
        world.entity_mut(cube).insert(Transform::from_xyz(1.0, 2.0, 3.0));
        let child = world.spawn((Name::new("Lamp"), ChildOf(cube))).id();
        let changed = to(world, &[cube], MeshTarget::Model("props\\chair.glb".into())).unwrap();
        assert_eq!(world.get::<AssetInstance>(cube).unwrap().path, "props/chair.glb");
        assert!(world.get::<Shape>(cube).is_none() && world.get::<BaseColor>(cube).is_none());
        assert_eq!(world.get::<Transform>(cube).unwrap().translation, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(world.get::<Name>(cube).unwrap().as_str(), "Cube");
        assert_eq!(world.get::<ChildOf>(child).unwrap().parent(), cube);
        #[cfg(feature = "physics")]
        {
            assert!(world.get::<oxide_physics::Collider>(cube).is_none(), "the model brings its own collision");
            assert!(world.get::<oxide_physics::RigidBody>(cube).is_some());
        }
        // Everything needed to go back.
        let shape = changed.changes.iter().find(|change| change.component.ends_with("::Shape")).unwrap();
        assert!(shape.before.is_some() && shape.after.is_none());
        // Again: nothing to do, nothing to undo.
        assert!(to(world, &[cube], MeshTarget::Model("props/chair.glb".into())).unwrap().changes.is_empty());
    }

    #[test]
    fn the_size_and_the_collider_follow_the_shape() {
        let mut app = app();
        let world = app.world_mut();
        let cube = crate::editing::create(world, oxide_protocol::editing::EntityKind::Cube, None);
        world.entity_mut(cube).insert(BaseColor(Color::srgb(1.0, 0.0, 0.0)));
        to(world, &[cube], MeshTarget::Primitive(Primitive::Cylinder)).unwrap();
        assert_eq!(*world.get::<Shape>(cube).unwrap(), Shape::Cylinder { radius: 0.5, height: 1.0 });
        assert_eq!(world.get::<BaseColor>(cube).unwrap().0, Color::srgb(1.0, 0.0, 0.0), "the colour stays");
        #[cfg(feature = "physics")]
        {
            use oxide_physics::Collider;
            assert_eq!(*world.get::<Collider>(cube).unwrap(), Collider::Cylinder { radius: 0.5, height: 1.0 });
            // One chosen by hand stays.
            world.entity_mut(cube).insert(Collider::Sphere { radius: 9.0 });
            to(world, &[cube], MeshTarget::Primitive(Primitive::Cube)).unwrap();
            assert_eq!(*world.get::<Collider>(cube).unwrap(), Collider::Sphere { radius: 9.0 });
        }
    }

    #[test]
    fn sizes_carry_over() {
        let wall = Shape::Cuboid { size: Vec3::new(4.0, 0.5, 3.0) };
        assert_eq!(shape_like(Primitive::Cube, Some(wall)), wall);
        assert_eq!(shape_like(Primitive::Plane, Some(wall)), Shape::Plane { size: Vec2::new(4.0, 0.5) });
        assert_eq!(shape_like(Primitive::Sphere, Some(wall)), Shape::Sphere { radius: 2.0 });
        assert_eq!(shape_like(Primitive::Cylinder, Some(wall)), Shape::Cylinder { radius: 2.0, height: 3.0 });
        for primitive in [Primitive::Cube, Primitive::Sphere, Primitive::Cylinder, Primitive::Capsule] {
            let Shape::Capsule { radius, length } = shape_like(Primitive::Capsule, Some(shape_like(primitive, Some(wall)))) else { panic!() };
            assert!(radius > 0.0 && length > 0.0, "{primitive:?}");
        }
    }

    #[test]
    fn the_mesh_of_another_object_and_objects_without_a_mesh() {
        let mut app = app();
        let world = app.world_mut();
        let ball = world.spawn(Shape::Sphere { radius: 2.5 }).id();
        let model = world.spawn(AssetInstance { path: "a.glb".into() }).id();
        let empty = world.spawn(Name::new("Empty")).id();
        let cube = world.spawn(Shape::default()).id();
        to(world, &[ball, model, empty, cube], MeshTarget::Entity(ball.to_bits())).unwrap();
        assert_eq!(world.get::<Shape>(cube), Some(&Shape::Sphere { radius: 2.5 }));
        assert_eq!(world.get::<Shape>(model), Some(&Shape::Sphere { radius: 2.5 }));
        assert!(world.get::<AssetInstance>(model).is_none() && world.get::<Shape>(empty).is_none());
        assert!(to(world, &[empty], MeshTarget::Primitive(Primitive::Cube)).is_err());
        assert!(to(world, &[cube], MeshTarget::Entity(empty.to_bits())).is_err());
        assert!(to(world, &[cube], MeshTarget::Model("sound.ogg".into())).is_err());
    }

    #[test]
    fn what_hangs_from_a_piece_of_the_model_stays() {
        let mut app = app();
        let world = app.world_mut();
        let model = world.spawn((AssetInstance { path: "a.glb".into() }, Transform::from_xyz(5.0, 0.0, 0.0))).id();
        let hand = world.spawn((AssetPart { instance: model }, Transform::from_xyz(0.0, 1.0, 0.0), ChildOf(model))).id();
        let sword = world.spawn((Name::new("Sword"), Transform::default(), ChildOf(hand))).id();
        app.update();
        let world = app.world_mut();
        to(world, &[model], MeshTarget::Primitive(Primitive::Cube)).unwrap();
        world.flush();
        assert!(world.get_entity(hand).is_err(), "the pieces go away");
        assert_eq!(world.get::<ChildOf>(sword).unwrap().parent(), model);
        assert_eq!(world.get::<Transform>(sword).unwrap().translation, Vec3::new(0.0, 1.0, 0.0));
    }

    #[test]
    fn a_removed_shape_takes_only_its_own_mesh_away() {
        let mut app = app();
        let world = app.world_mut();
        let built = Handle::<bevy::mesh::Mesh>::default();
        let material = Handle::<StandardMaterial>::default();
        let entity = world.spawn((Shape::default(), BuiltMesh(built.id()), Mesh3d(built), BuiltMaterial(material.id()), MeshMaterial3d(material))).id();
        world.entity_mut(entity).remove::<Shape>();
        world.flush();
        assert!(world.get::<Mesh3d>(entity).is_none() && world.get::<MeshMaterial3d<StandardMaterial>>(entity).is_none());
        let entity = world.spawn((Shape::default(), Mesh3d::default())).id();
        world.entity_mut(entity).remove::<Shape>();
        world.flush();
        assert!(world.get::<Mesh3d>(entity).is_some(), "someone else's");
    }
}
