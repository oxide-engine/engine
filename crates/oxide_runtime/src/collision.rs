//! The collision of the imported models: the `<model>.collision` file that the
//! import writes becomes a [`ModelCollider`] on every [`AssetInstance`] of
//! that model.
//!
//! The files are read and prepared in worker threads, once per model; until
//! those of the level have arrived nothing moves
//! ([`PhysicsWaits::models_missing`]), so nobody falls through a floor that is still
//! loading. After a reimport `oxide.asset.reload` calls [`recheck`]: the models
//! whose file changed get the new shapes, without being loaded again.

use std::sync::Arc;

use bevy::ecs::entity::EntityHashMap;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use oxide_physics::{ModelCollider, ModelCollision, ModelShape, PhysicsWaits, RigidBody};
use oxide_remote::EditorOnly;
use oxide_project::collision::{CollisionAsset, CollisionGeometry, collision_path};

use crate::assets::ProjectAssets;
use crate::instances::AssetInstance;

/// The prepared collisions, by the processed file they come from.
#[derive(Resource, Default)]
pub(crate) struct ModelCollisions {
    ready: HashMap<String, Option<Arc<ModelCollision>>>,
    loading: HashMap<String, Task<Option<Arc<ModelCollision>>>>,
    /// The instances that wait, with the file of their model.
    wanted: EntityHashMap<String>,
    recheck: bool,
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<ModelCollisions>().add_systems(PostUpdate, follow_models);
}

/// The processed files may have changed: every instance looks at its own again.
pub(crate) fn recheck(world: &mut World) {
    if let Some(mut collisions) = world.get_resource_mut::<ModelCollisions>() {
        collisions.recheck = true;
    }
}

/// The collisions of these models are read now, before there is an instance of them: one that
/// had to wait for its own would stop everybody.
pub(crate) fn ahead(world: &mut World, models: impl IntoIterator<Item = String>) {
    let Some(assets) = world.get_resource::<ProjectAssets>().cloned() else { return };
    let Some(mut collisions) = world.get_resource_mut::<ModelCollisions>() else { return };
    for model in models {
        if let Some(blob) = assets.blob(&collision_path(&model)) {
            collisions.read(&assets, blob, model);
        }
    }
}

impl ModelCollisions {
    /// The collision of a model. `None`: it is still being read.
    #[cfg(any(feature = "gameplay", feature = "terrain"))]
    pub(crate) fn of(&self, assets: &ProjectAssets, model: &str) -> Option<Option<Arc<ModelCollision>>> {
        let Some(blob) = assets.blob(&collision_path(model)) else { return Some(None) };
        self.ready.get(&blob).cloned()
    }

    fn read(&mut self, assets: &ProjectAssets, blob: String, model: String) {
        if !self.ready.contains_key(&blob) && !self.loading.contains_key(&blob) {
            let assets = assets.clone();
            self.loading.insert(blob, AsyncComputeTaskPool::get().spawn(async move { load(&assets, &model).map(Arc::new) }));
        }
    }
}

/// Reads and prepares the collision of a model. `None` when it has none.
pub(crate) fn load(assets: &ProjectAssets, model: &str) -> Option<ModelCollision> {
    let path = collision_path(model);
    let asset = assets.read(&path).and_then(|bytes| CollisionAsset::from_bytes(&bytes));
    match asset {
        Ok(asset) => Some(prepare(asset)).filter(|collision| !collision.is_empty()),
        Err(error) => {
            warn!("the collision of {model} cannot be read: {error:#}");
            None
        }
    }
}

fn prepare(asset: CollisionAsset) -> ModelCollision {
    let shapes = asset.shapes.into_iter().map(|shape| {
        let geometry = match shape.geometry {
            CollisionGeometry::Box { half } => ModelShape::Box { half: half.into() },
            CollisionGeometry::Sphere { radius } => ModelShape::Sphere { radius },
            CollisionGeometry::Capsule { half_height, radius } => ModelShape::Capsule { half_height, radius },
            CollisionGeometry::Hull { points } => ModelShape::Hull { points: points.into_iter().map(Vec3::from).collect() },
            CollisionGeometry::Mesh { vertices, indices } => ModelShape::Mesh { vertices: vertices.into_iter().map(Vec3::from).collect(), indices },
        };
        (Vec3::from(shape.position), Quat::from_array(shape.rotation).normalize(), geometry)
    });
    ModelCollision::new(shapes.collect())
}

fn follow_models(
    mut commands: Commands,
    assets: Option<Res<ProjectAssets>>,
    mut collisions: ResMut<ModelCollisions>,
    changed: Query<Entity, (Changed<AssetInstance>, Without<EditorOnly>)>,
    instances: Query<(Entity, &AssetInstance, Has<ModelCollider>, Option<&RigidBody>), Without<EditorOnly>>,
    mut removed: RemovedComponents<AssetInstance>,
    waits: Option<ResMut<PhysicsWaits>>,
) {
    let Some(assets) = assets else { return };
    for entity in removed.read() {
        if !instances.contains(entity) {
            collisions.wanted.remove(&entity);
            if let Ok(mut entity) = commands.get_entity(entity) {
                entity.try_remove::<ModelCollider>();
            }
        }
    }
    let recheck = std::mem::take(&mut collisions.bypass_change_detection().recheck);
    let look: Vec<Entity> = if recheck { instances.iter().map(|(entity, ..)| entity).collect() } else { changed.iter().collect() };
    if look.is_empty() && collisions.wanted.is_empty() {
        return;
    }
    let collisions = &mut *collisions;
    for entity in look {
        let Ok((_, instance, has, _)) = instances.get(entity) else { continue };
        match assets.blob(&collision_path(&instance.path)) {
            Some(blob) => {
                collisions.wanted.insert(entity, blob.clone());
                collisions.read(&assets, blob, instance.path.clone());
            }
            None => {
                collisions.wanted.remove(&entity);
                if has {
                    commands.entity(entity).try_remove::<ModelCollider>();
                }
            }
        }
    }
    let ready = &mut collisions.ready;
    collisions.loading.retain(|blob, task| match block_on(future::poll_once(task)) {
        Some(done) => {
            ready.insert(blob.clone(), done);
            false
        }
        None => true,
    });
    collisions.wanted.retain(|entity, blob| {
        let Some(collision) = ready.get(blob) else { return instances.contains(*entity) };
        if let Ok(mut entity) = commands.get_entity(*entity) {
            match collision {
                Some(collision) => entity.try_insert(ModelCollider(collision.clone())),
                None => entity.try_remove::<ModelCollider>(),
            };
        }
        false
    });
    if let Some(mut waits) = waits {
        // Only what stands still holds the others up: a crate thrown in while
        // the game runs does not stop it.
        let still = |entity: &Entity| instances.get(*entity).is_ok_and(|(.., body)| !matches!(body, Some(RigidBody::Dynamic)));
        waits.bypass_change_detection().models_missing(collisions.wanted.keys().filter(|entity| still(entity)).count());
    }
    if recheck {
        // The files of before are no longer used by anyone.
        let used: bevy::platform::collections::HashSet<String> =
            instances.iter().filter_map(|(_, instance, ..)| assets.blob(&collision_path(&instance.path))).collect();
        collisions.ready.retain(|blob, _| used.contains(blob));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_project::collision::CollisionShape;

    #[test]
    fn the_system_has_no_access_conflicts() {
        IntoSystem::into_system(follow_models).initialize(&mut World::new());
    }

    #[test]
    fn shapes_keep_their_place() {
        let shape = CollisionShape {
            name: "Box".into(),
            position: [1.0, 0.0, 0.5],
            rotation: [0.0, 0.0, 0.0, 1.0],
            geometry: CollisionGeometry::Box { half: [0.5, 1.0, 0.5] },
            added: false,
        };
        let collision = prepare(CollisionAsset { shapes: vec![shape] });
        let (low, high) = collision.faces().iter().flatten().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), p| (low.min(*p), high.max(*p)));
        assert_eq!((low, high), (Vec3::new(0.5, -1.0, 0.0), Vec3::new(1.5, 1.0, 1.0)));
    }
}
