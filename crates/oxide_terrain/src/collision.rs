//! I collider del terreno: un campo di altezze per chunk.
//!
//! Al caricamento si preparano tutti insieme, su tutti i thread, così niente
//! cade attraverso un terreno non ancora pronto. Durante una modifica i chunk
//! toccati si rifanno in un thread di lavoro, un giro alla volta: finché il
//! nuovo non è pronto vale il vecchio. La navmesh segue da sola.

use crate::core::TerrainData;
use crate::core::data::Scale;
use crate::store::{Terrain, TerrainState, Terrains, normalize};
use bevy::ecs::entity::EntityHashMap;
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, ComputeTaskPool, Task, block_on, futures_lite::future};
use oxide_axes::over_ground;
use oxide_physics::{ColliderOf, Heightfield, HeightfieldCollider};
use oxide_protocol::terrain::CHUNK_QUADS;
use oxide_remote::EditorOnly;

struct Colliders {
    path: String,
    generation: u64,
    /// Uno per chunk, riga per riga.
    chunks: Vec<Entity>,
    dirty: HashSet<UVec2>,
    task: Option<Task<Vec<(UVec2, HeightfieldCollider)>>>,
}

#[derive(Resource, Default)]
pub(crate) struct TerrainColliders(EntityHashMap<Colliders>);

const SAMPLES: usize = CHUNK_QUADS as usize + 1;

/// Le altezze di un chunk, copiate per un altro thread.
fn chunk_heights(data: &TerrainData, scale: &Scale, chunk: UVec2) -> Heightfield {
    let base = chunk * CHUNK_QUADS;
    let mut heights = Vec::with_capacity(SAMPLES * SAMPLES);
    for y in 0..SAMPLES as u32 {
        let row = data.index(base.x, base.y + y);
        heights.extend(data.heights[row..row + SAMPLES].iter().map(|&h| scale.height(h)));
    }
    Heightfield { samples: UVec2::splat(SAMPLES as u32), heights, extent: Vec2::splat(CHUNK_QUADS as f32 * scale.spacing) }
}

fn build_all(state: &TerrainState) -> Vec<HeightfieldCollider> {
    let (data, scale, chunks) = (&**state.data(), state.scale(), state.data().chunks());
    let count = chunks.x * chunks.y;
    let pool = ComputeTaskPool::get_or_init(Default::default);
    let part = count.div_ceil(pool.thread_num().max(1) as u32 * 2).max(1);
    pool.scope(|scope| {
        for start in (0..count).step_by(part as usize) {
            scope.spawn(async move {
                (start..(start + part).min(count))
                    .map(|i| HeightfieldCollider::new(chunk_heights(data, scale, UVec2::new(i % chunks.x, i / chunks.x))))
                    .collect::<Vec<_>>()
            });
        }
    })
    .into_iter()
    .flatten()
    .collect()
}

/// Dove sta il collider di un chunk: il motore lo vuole centrato.
fn place(terrain: &GlobalTransform, scale: &Scale, chunk: UVec2) -> Transform {
    let center = scale.to_local((chunk.as_vec2() + 0.5) * CHUNK_QUADS as f32);
    (*terrain * Transform::from_translation(over_ground(center, 0.0))).compute_transform()
}

pub(crate) fn update_colliders(
    mut commands: Commands,
    terrains: Res<Terrains>,
    mut colliders: ResMut<TerrainColliders>,
    scene: Query<(Entity, &Terrain, Ref<GlobalTransform>)>,
) {
    colliders.0.retain(|entity, own| {
        let keep = scene.get(*entity).is_ok_and(|(_, terrain, _)| {
            let path = normalize(&terrain.asset);
            terrain.collision && path == own.path && terrains.get(&path).is_some_and(|state| state.generation == own.generation)
        });
        if !keep {
            for &chunk in &own.chunks {
                commands.entity(chunk).try_despawn();
            }
        }
        keep
    });

    for (entity, terrain, transform) in &scene {
        let path = normalize(&terrain.asset);
        let Some(state) = terrains.get(&path).filter(|_| terrain.collision) else { continue };
        let grid = state.data().chunks();
        let Some(own) = colliders.0.get_mut(&entity) else {
            let chunks = build_all(state)
                .into_iter()
                .enumerate()
                .map(|(i, collider)| {
                    let chunk = UVec2::new(i as u32 % grid.x, i as u32 / grid.x);
                    let at = place(&transform, state.scale(), chunk);
                    commands.spawn((EditorOnly, ColliderOf(entity), collider, at, GlobalTransform::from(at))).id()
                })
                .collect();
            let own = Colliders { path, generation: state.generation, chunks, dirty: HashSet::default(), task: None };
            colliders.0.insert(entity, own);
            continue;
        };
        if transform.is_changed() || state.current.def {
            for (i, &chunk) in own.chunks.iter().enumerate() {
                let at = place(&transform, state.scale(), UVec2::new(i as u32 % grid.x, i as u32 / grid.x));
                commands.entity(chunk).try_insert((at, GlobalTransform::from(at)));
            }
        }
        if let Some(rect) = state.current.heights {
            own.dirty.extend(rect.chunks(grid));
        }
        if let Some(task) = own.task.as_mut() {
            let Some(done) = block_on(future::poll_once(task)) else { continue };
            own.task = None;
            for (chunk, collider) in done {
                commands.entity(own.chunks[(chunk.y * grid.x + chunk.x) as usize]).try_insert(collider);
            }
        }
        if own.task.is_none() && !own.dirty.is_empty() {
            let fields: Vec<(UVec2, Heightfield)> =
                own.dirty.drain().map(|chunk| (chunk, chunk_heights(state.data(), state.scale(), chunk))).collect();
            own.task = Some(AsyncComputeTaskPool::get().spawn(async move {
                fields.into_iter().map(|(chunk, field)| (chunk, HeightfieldCollider::new(field))).collect()
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::data::tests::hills;
    use crate::query::TerrainQuery;
    use bevy::ecs::system::RunSystemOnce;
    use oxide_axes::{DOWN, UP};
    use oxide_physics::{OxidePhysicsPlugin, PhysicsQuery, QueryFilter};

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(update_colliders).initialize(&mut World::new());
    }

    /// What one touches is what one asks about: on every chunk, also of a
    /// terrain that is moved and turned, the colliders and the query give the
    /// same height and (but for the facets) the same normal.
    #[test]
    fn colliders_match_the_query() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, OxidePhysicsPlugin))
            .init_resource::<Terrains>()
            .init_resource::<TerrainColliders>()
            .add_systems(PostUpdate, update_colliders.after(TransformSystems::Propagate));
        // More columns than rows: swapping the two would show.
        let (def, data) = hills([3, 2]);
        app.world_mut().resource_mut::<Terrains>().insert("t.oxterrain", def, Some(data));
        let at = Transform::from_xyz(30.0, -20.0, 5.0).with_rotation(Quat::from_rotation_z(0.4));
        let terrain = app.world_mut().spawn((Terrain::new("t.oxterrain"), at)).id();
        for _ in 0..4 {
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        app.world_mut()
            .run_system_once(move |physics: PhysicsQuery, ground: TerrainQuery| {
                for i in 0..300 {
                    let local = Vec3::new((i as f32 * 7.31) % 190.0 - 95.0, (i as f32 * 3.77) % 126.0 - 63.0, 0.0);
                    let above = at.transform_point(local) + UP * 200.0;
                    let point = ground.point(above).unwrap();
                    let hit = physics.raycast(above, Dir3::new(DOWN).unwrap(), 400.0, &QueryFilter::default()).expect("a chunk everywhere");
                    assert!(hit.point.distance(point.position) < 0.02, "{local}: {} {}", hit.point, point.position);
                    assert!(hit.normal.dot(point.normal) > 0.98 && point.normal.z > 0.0, "{local}: {} {}", hit.normal, point.normal);
                    assert_eq!(hit.entity, terrain);
                }
            })
            .unwrap();
    }
}
