//! The terrain seen by indirect light.
//!
//! Patina derives its scene from normal meshes, and the drawn chunks are not.
//! Every block of terrain therefore has a stand-in: a sparse mesh with the same
//! material, on a layer that no game camera draws.

use crate::core::Scale;
use crate::core::data::{TerrainData, normal_of};
use crate::render::TerrainGpus;
use crate::store::{Terrain, Terrains, normalize};
use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::ecs::entity::EntityHashMap;
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use oxide_axes::over_ground;
use oxide_protocol::terrain::CHUNK_QUADS;
use oxide_remote::EditorOnly;
use oxide_render::patina::Patina;

/// Chunks per side of a block.
const BLOCK: u32 = 4;
/// Samples skipped between one vertex and the next.
const STEP: u32 = 4;
/// The layer of the stand-ins: cameras sit on 0, Patina's captures
/// add their own.
const LAYER: usize = 23;
/// Seconds without edits before the blocks are redone: every new mesh costs
/// Patina a distance field.
const QUIET: f32 = 3.0;
/// Metres per unit of the stand-in. Patina decides voxels, pieces and cards in
/// the mesh's units: in metres a 256 m block would ask for 600,000 bricks (more
/// than the whole atlas, 131,072) and thousands of pieces with their cards, each
/// a view to capture. With 32 m units a block is 4 pieces and voxels of
/// about 3 m: for the diffuse light of hills and valleys that is enough. In the
/// demo valley the frame goes from 22.9 ms (8 m units) to 8.9 ms.
const UNIT: f32 = 32.0;
/// Blocks farther than this from every camera have no stand-in: the rays of Patina go
/// 200 m, and the 64 blocks of a valley of four kilometres took the whole atlas of the
/// distance fields, leaving the trees without.
const REACH: f32 = 400.0;
/// A stand-in goes away only this much farther than where it came in.
const KEEP: f32 = 1.3;

struct Proxies {
    path: String,
    generation: u64,
    blocks: Vec<Option<Entity>>,
    dirty: HashSet<UVec2>,
    edited: f32,
    task: Option<Task<Vec<(UVec2, Mesh)>>>,
}

#[derive(Resource, Default)]
pub(crate) struct TerrainProxies(EntityHashMap<Proxies>);

fn blocks(chunks: UVec2) -> UVec2 {
    chunks.map(|n| n.div_ceil(BLOCK))
}

/// Distance over the ground between a point of the terrain and a block.
fn distance(scale: &Scale, quads: UVec2, block: UVec2, point: Vec2) -> f32 {
    let low = (block * BLOCK * CHUNK_QUADS).min(quads);
    let high = (low + BLOCK * CHUNK_QUADS).min(quads);
    let (a, b) = (scale.to_local(low.as_vec2()), scale.to_local(high.as_vec2()));
    point.distance(point.clamp(a.min(b), a.max(b)))
}

/// The surface of a block, in terrain space.
fn block_mesh(data: &TerrainData, scale: &Scale, block: UVec2) -> Mesh {
    let quads = data.chunks() * CHUNK_QUADS;
    let size = (quads + 1).as_vec2();
    let low = block * BLOCK * CHUNK_QUADS;
    let high = (low + BLOCK * CHUNK_QUADS).min(quads);
    let count = (high - low) / STEP + 1;
    let height = |x: u32, y: u32| scale.height(data.heights[data.index(x, y)]);
    let (mut positions, mut normals, mut uvs) = (Vec::new(), Vec::new(), Vec::new());
    for j in 0..count.y {
        for i in 0..count.x {
            let cell = low + UVec2::new(i, j) * STEP;
            let plane = scale.to_local(cell.as_vec2());
            let (a, b) = (cell.saturating_sub(UVec2::splat(STEP)), (cell + STEP).min(quads));
            let slope = Vec2::new(
                (height(b.x, cell.y) - height(a.x, cell.y)) / ((b.x - a.x) as f32 * scale.spacing),
                (height(cell.x, b.y) - height(cell.x, a.y)) / ((b.y - a.y) as f32 * scale.spacing),
            );
            positions.push((over_ground(plane, height(cell.x, cell.y)) / UNIT).to_array());
            normals.push(normal_of(slope).to_array());
            uvs.push(((cell.as_vec2() + 0.5) / size).to_array());
        }
    }
    let mut indices = Vec::new();
    for j in 0..count.y - 1 {
        for i in 0..count.x - 1 {
            let a = j * count.x + i;
            let c = a + count.x;
            indices.extend([a, a + 1, c, a + 1, c + 1, c]);
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_proxies(
    mut commands: Commands,
    time: Res<Time<Real>>,
    terrains: Res<Terrains>,
    gpus: Res<TerrainGpus>,
    mut proxies: ResMut<TerrainProxies>,
    mut meshes: ResMut<Assets<Mesh>>,
    scene: Query<(Entity, &Terrain, Ref<GlobalTransform>, Ref<InheritedVisibility>)>,
    cameras: Query<&GlobalTransform, With<Patina>>,
) {
    let active = !cameras.is_empty();
    proxies.0.retain(|entity, own| {
        let keep = active
            && scene.get(*entity).is_ok_and(|(_, terrain, ..)| {
                normalize(&terrain.asset) == own.path && terrains.get(&own.path).is_some_and(|s| s.generation == own.generation)
            });
        if !keep {
            for &block in own.blocks.iter().flatten() {
                commands.entity(block).try_despawn();
            }
        }
        keep
    });
    if !active {
        return;
    }
    for (entity, terrain, transform, visible) in &scene {
        let path = normalize(&terrain.asset);
        let (Some(state), Some(gpu)) = (terrains.get(&path), gpus.terrains.get(&path)) else { continue };
        let grid = blocks(state.data().chunks());
        let now = time.elapsed_secs();
        let own = proxies.0.entry(entity).or_insert_with(|| Proxies {
            path: path.clone(),
            generation: state.generation,
            blocks: vec![None; (grid.x * grid.y) as usize],
            dirty: (0..grid.y).flat_map(|y| (0..grid.x).map(move |x| UVec2::new(x, y))).collect(),
            edited: now - QUIET,
            task: None,
        });
        let local = transform.compute_transform();
        let place = (
            local.with_scale(local.scale * UNIT),
            transform.mul_transform(Transform::from_scale(Vec3::splat(UNIT))),
            if visible.get() { Visibility::Visible } else { Visibility::Hidden },
        );
        if transform.is_changed() || visible.is_changed() {
            for &block in own.blocks.iter().flatten() {
                commands.entity(block).try_insert(place);
            }
        }
        if let Some(rect) = state.current.heights {
            own.dirty.extend(rect.chunks(state.data().chunks()).map(|chunk| chunk / BLOCK));
            own.edited = now;
        }
        // From the nearest camera, in the space of the terrain.
        let into = transform.affine().inverse();
        let eyes: Vec<Vec2> = cameras.iter().map(|camera| into.transform_point3(camera.translation()).truncate()).collect();
        let quads = state.data().chunks() * CHUNK_QUADS;
        let near = |block: UVec2| eyes.iter().map(|&eye| distance(state.scale(), quads, block, eye)).fold(f32::MAX, f32::min);
        for (index, slot) in own.blocks.iter_mut().enumerate() {
            let block = UVec2::new(index as u32 % grid.x, index as u32 / grid.x);
            if slot.is_some() && near(block) > REACH * KEEP {
                commands.entity(slot.take().unwrap()).try_despawn();
                own.dirty.insert(block);
            }
        }
        if let Some(task) = own.task.as_mut() {
            let Some(done) = block_on(future::poll_once(task)) else { continue };
            own.task = None;
            for (block, mesh) in done {
                // A new entity: Patina binds its cards to entities and meshes.
                let spawned = commands
                    .spawn((
                        EditorOnly,
                        NotShadowCaster,
                        Mesh3d(meshes.add(mesh)),
                        MeshMaterial3d(gpu.proxy_material.clone()),
                        RenderLayers::layer(LAYER),
                        place,
                    ))
                    .id();
                if let Some(old) = own.blocks[(block.y * grid.x + block.x) as usize].replace(spawned) {
                    commands.entity(old).try_despawn();
                }
            }
        }
        if own.task.is_none() && !own.dirty.is_empty() && now - own.edited >= QUIET {
            let wanted: Vec<UVec2> = own.dirty.extract_if(|block| near(*block) <= REACH).collect();
            if wanted.is_empty() {
                continue;
            }
            let (data, scale) = (state.data().clone(), *state.scale());
            own.task = Some(
                AsyncComputeTaskPool::get()
                    .spawn(async move { wanted.into_iter().map(|block| (block, block_mesh(&data, &scale, block))).collect() }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::terrain::TerrainDef;

    #[test]
    fn only_blocks_near_the_camera_have_a_stand_in() {
        let def = TerrainDef { chunks: [32, 32], spacing: 2.0, ..Default::default() };
        let scale = Scale::new(&def);
        let quads = UVec2::splat(32 * CHUNK_QUADS);
        let side = (BLOCK * CHUNK_QUADS) as f32 * def.spacing;
        let near = |eye: Vec2| {
            (0..64).filter(|i| distance(&scale, quads, UVec2::new(i % 8, i / 8), eye) <= REACH).count()
        };
        // In the middle of the terrain, on the corner of four blocks.
        assert_eq!(distance(&scale, quads, UVec2::new(4, 4), Vec2::ZERO), 0.0);
        assert!((distance(&scale, quads, UVec2::new(5, 4), Vec2::ZERO) - side).abs() < 1e-3);
        assert!((4..=16).contains(&near(Vec2::ZERO)), "{} blocks", near(Vec2::ZERO));
        assert_eq!(near(Vec2::splat(1.0e5)), 0);
    }

    #[test]
    fn blocks_cover_the_terrain_facing_up() {
        let def = TerrainDef { chunks: [5, 4], ..Default::default() };
        let scale = Scale::new(&def);
        let data = TerrainData::flat(&def);
        assert_eq!(blocks(data.chunks()), UVec2::new(2, 1));
        let mesh = block_mesh(&data, &scale, UVec2::new(1, 0));
        let positions = mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap().as_float3().unwrap();
        // The second block is just one chunk wide.
        assert_eq!(positions.len() as u32, (CHUNK_QUADS / STEP + 1) * (BLOCK * CHUNK_QUADS / STEP + 1));
        let Some(Indices::U32(indices)) = mesh.indices() else { panic!() };
        let [a, b, c] = [0, 1, 2].map(|i| Vec3::from(positions[indices[i] as usize]));
        assert!((b - a).cross(c - a).z > 0.0);
    }
}
