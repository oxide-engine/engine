//! Il terreno visto dalla luce indiretta.
//!
//! Patina ricava la sua scena da mesh normali, e i chunk disegnati non lo sono.
//! Ogni blocco di terreno ha quindi una controfigura: una mesh rada con lo stesso
//! materiale, su un layer che nessuna camera di gioco disegna.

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

/// Chunk per lato di un blocco.
const BLOCK: u32 = 4;
/// Campioni saltati fra un vertice e l'altro.
const STEP: u32 = 4;
/// Il layer delle controfigure: le camere stanno sullo 0, le catture di Patina
/// aggiungono il loro.
const LAYER: usize = 23;
/// Secondi senza modifiche prima di rifare i blocchi: ogni mesh nuova costa a
/// Patina un distance field.
const QUIET: f32 = 3.0;
/// Metri per unità della controfigura. Patina decide voxel, pezzi e card nelle
/// unità della mesh: in metri un blocco da 256 m chiederebbe 600 000 brick (più
/// dell'atlas intero, 131 072) e migliaia di pezzi con le loro card, ognuna una
/// vista da catturare. Con unità da 32 m un blocco sono 4 pezzi e voxel di
/// circa 3 m: per la luce diffusa di colline e valli basta. Nella valle della
/// demo il frame passa da 22,9 ms (unità da 8 m) a 8,9 ms.
const UNIT: f32 = 32.0;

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

/// La superficie di un blocco, nello spazio del terreno.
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
    cameras: Query<(), With<Patina>>,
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
        if let Some(task) = own.task.as_mut() {
            let Some(done) = block_on(future::poll_once(task)) else { continue };
            own.task = None;
            for (block, mesh) in done {
                // Un'entità nuova: Patina lega le sue card a entità e mesh.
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
            let wanted: Vec<UVec2> = own.dirty.drain().collect();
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
    fn blocks_cover_the_terrain_facing_up() {
        let def = TerrainDef { chunks: [5, 4], ..Default::default() };
        let scale = Scale::new(&def);
        let data = TerrainData::flat(&def);
        assert_eq!(blocks(data.chunks()), UVec2::new(2, 1));
        let mesh = block_mesh(&data, &scale, UVec2::new(1, 0));
        let positions = mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap().as_float3().unwrap();
        // Il secondo blocco è largo un solo chunk.
        assert_eq!(positions.len() as u32, (CHUNK_QUADS / STEP + 1) * (BLOCK * CHUNK_QUADS / STEP + 1));
        let Some(Indices::U32(indices)) = mesh.indices() else { panic!() };
        let [a, b, c] = [0, 1, 2].map(|i| Vec3::from(positions[indices[i] as usize]));
        assert!((b - a).cross(c - a).z > 0.0);
    }
}
