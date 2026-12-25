//! Procedural distant horizon skirt around each terrain (#38).
//!
//! Extends rolling foothills smoothly outward from the terrain border out to
//! ~5.2 km so the edge of a playable landscape blends naturally into the sky
//! and atmospheric haze instead of ending on a floating cliff over the void.
//!
//! The skirt uses `RenderInternal`, `EditorOnly`, `NotShadowCaster` and
//! `NoFrustumCulling`: it never enters the Outliner, physics colliders, shadow
//! maps, Patina's SDF atlas, or hardware RT BLAS/TLAS.

use crate::core::Scale;
use crate::core::data::TerrainData;
use crate::render::{TerrainGpus, shown};
use crate::store::{Terrain, Terrains, normalize};
use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::ecs::entity::EntityHashMap;
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use oxide_axes::over_ground;
use oxide_remote::EditorOnly;
use oxide_render::settings::RenderInternal;
use oxide_render::water::{WaterMaterial, mode as water_mode};

/// Maximum sample stride along the terrain border (in heightmap cells).
const BORDER_STEP: u32 = 2;

/// Radial distances (in metres) of the concentric skirt rings from the terrain border.
const RINGS: [f32; 12] = [
    0.0, 28.0, 75.0, 160.0, 320.0, 560.0, 900.0, 1380.0, 2000.0, 2850.0, 3900.0, 5200.0,
];

/// A terrain this wide (metres, its shorter side) carries on beyond its border as its
/// own mirror image; a smaller one is surrounded by foothills made of noise, because
/// its image would show the same hill over and over.
const MIRRORED: std::ops::RangeInclusive<f32> = 1000.0..=2000.0;

struct HorizonEntry {
    path: String,
    generation: u64,
    entity: Entity,
    mesh: Handle<Mesh>,
}

#[derive(Resource, Default)]
pub(crate) struct TerrainHorizons(EntityHashMap<HorizonEntry>);

#[derive(Component)]
pub(crate) struct TerrainHorizon;

fn hash2(ix: i32, iy: i32) -> f32 {
    let mut n = (ix as u32)
        .wrapping_mul(374_761_393)
        .wrapping_add((iy as u32).wrapping_mul(668_265_263));
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    ((n ^ (n >> 16)) & 0x00ff_ffff) as f32 / 16_777_216.0
}

fn value_noise(x: f32, y: f32) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let a = hash2(ix, iy);
    let b = hash2(ix + 1, iy);
    let c = hash2(ix, iy + 1);
    let d = hash2(ix + 1, iy + 1);
    let ab = a + (b - a) * ux;
    let cd = c + (d - c) * ux;
    ab + (cd - ab) * uy
}

/// Deterministic multi-octave mountain/foothills relief in roughly `[0, 1.3]`.
fn foothills_fbm(xy: Vec2) -> f32 {
    let p = xy * 0.00095;
    let broad = value_noise(xy.x * 0.00042 + 5.7, xy.y * 0.00042 + 19.3);
    let n1 = value_noise(p.x + 11.2, p.y + 3.8);
    let n2 = value_noise(p.x * 2.13 + 13.4, p.y * 2.13 + 7.9);
    let n3 = value_noise(p.x * 4.31 + 29.1, p.y * 4.31 + 41.7);
    // Ridged noise peaks shaped with power curve for distinct overlapping mountain ridges.
    let ridge1 = 1.0 - (broad * 2.0 - 1.0).abs();
    let ridge2 = 1.0 - (n1 * 2.0 - 1.0).abs();
    let ridges = ridge1 * ridge1 * 0.60 + ridge2 * ridge2 * 0.40;
    let hills = broad * 0.35 + n1 * 0.35 + n2 * 0.20 + n3 * 0.10;
    ridges * 0.75 + hills * 0.50
}

/// Circular 1D smoothing pass along the closed terrain perimeter so narrow border
/// dips (e.g. a road or stream notch) do not project outward as radial creases.
fn smooth_perimeter(values: &[f32], passes: usize) -> Vec<f32> {
    let n = values.len();
    if n < 3 {
        return values.to_vec();
    }
    let mut cur = values.to_vec();
    let mut next = vec![0.0; n];
    for _ in 0..passes {
        for i in 0..n {
            let prev = cur[(i + n - 1) % n];
            let mid = cur[i];
            let nxt = cur[(i + 1) % n];
            next[i] = prev * 0.25 + mid * 0.5 + nxt * 0.25;
        }
        std::mem::swap(&mut cur, &mut next);
    }
    cur
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How much of the land beyond the border is the mirror image of the terrain (1) or
/// foothills (0). The shader decides the layers in the same way.
fn mirrored(scale: &Scale, quads: UVec2) -> f32 {
    smoothstep(*MIRRORED.start(), *MIRRORED.end(), quads.min_element() as f32 * scale.spacing)
}

/// Distances of the rings from the border for a mirrored terrain, and how many border
/// samples there are between two vertices of each: as fine as the terrain where the
/// two meet, a vertex every thirty metres or so on the mountains far away.
fn mirrored_rings(spacing: f32) -> Vec<(f32, usize)> {
    let mut rings = vec![(0.0, 1)];
    let mut distance = 0.0f32;
    while distance < RINGS[RINGS.len() - 1] {
        let step = (distance * 0.18).clamp(spacing * 2.0, 34.0);
        distance += step;
        let every = if distance < 40.0 { 1 } else if distance < 300.0 { 4 } else { 8 };
        rings.push((distance, every));
    }
    rings
}

/// The height of the mirror image of the terrain at a point outside it, averaged over
/// about `width` metres so that a coarse ring does not catch single rocks.
fn mirrored_height(data: &TerrainData, scale: &Scale, local: Vec2, width: f32) -> f32 {
    let last = (data.size - UVec2::ONE).as_vec2();
    let fold = |v: f32, last: f32| {
        let v = v.rem_euclid(last * 2.0);
        if v > last { last * 2.0 - v } else { v }
    };
    let mut sum = 0.0;
    for j in 0..3 {
        for i in 0..3 {
            let offset = (Vec2::new(i as f32, j as f32) - 1.0) * width / 3.0;
            let grid = scale.to_grid(local + offset);
            let grid = Vec2::new(fold(grid.x, last.x), fold(grid.y, last.y));
            sum += data.height_at(scale, grid).unwrap_or(0.0);
        }
    }
    sum / 9.0
}

/// Builds a seamless distant horizon skirt mesh around `data` in terrain local space.
///
/// Ring 0 sits directly on the terrain border vertices so there is no crack; outer
/// rings expand radially out to 5.2 km into rolling distant foothills.
pub fn build_horizon_mesh(data: &TerrainData, scale: &Scale) -> Mesh {
    let quads = data.size - UVec2::ONE;
    let max_x = quads.x;
    let max_y = quads.y;
    let step_x = BORDER_STEP.min(max_x.max(1));
    let step_y = BORDER_STEP.min(max_y.max(1));

    // Perimeter samples ordered counter-clockwise in XY when viewed from +Z:
    //   (-Y edge: +X) -> (+X edge: +Y) -> (+Y edge: -X) -> (-X edge: -Y)
    // With outward radial expansion, `out_dir × tangent = +Z` (upward-facing winding).
    let mut border_cells: Vec<UVec2> = Vec::new();
    let mut x = 0;
    while x < max_x {
        border_cells.push(UVec2::new(x, 0));
        x = (x + step_x).min(max_x);
    }
    let mut y = 0;
    while y < max_y {
        border_cells.push(UVec2::new(max_x, y));
        y = (y + step_y).min(max_y);
    }
    let mut x = max_x;
    while x > 0 {
        border_cells.push(UVec2::new(x, max_y));
        x = x.saturating_sub(step_x);
    }
    let mut y = max_y;
    while y > 0 {
        border_cells.push(UVec2::new(0, y));
        y = y.saturating_sub(step_y);
    }

    let perim = border_cells.len();
    // Prepend 1 underground inner tuck ring (`-1.5 m` inside the terrain border) so
    // coarse terrain LOD edges never open a sub-pixel sky gap against ring 0.
    let own = mirrored(scale, quads);
    let rings: Vec<(f32, usize)> = if own > 0.0 { mirrored_rings(scale.spacing) } else { RINGS.iter().map(|&distance| (distance, 1)).collect() };
    let total_rings = rings.len() + 1;
    // First vertex and number of vertices of every ring, the tuck ring included. A
    // coarser ring keeps one vertex in `every`: the border is a closed line of a
    // length that 8 divides (chunks are 64 squares wide).
    let mut starts = vec![(0usize, perim)];
    for &(_, every) in &rings {
        let (start, count) = starts[starts.len() - 1];
        starts.push((start + count, perim / if perim.is_multiple_of(every) { every } else { 1 }));
    }
    let size_f = data.size.as_vec2();
    let sample_height = |cell: UVec2| scale.height(data.heights[data.index(cell.x, cell.y)]);

    let mut border_xy = Vec::with_capacity(perim);
    let mut border_z = Vec::with_capacity(perim);
    let mut inner_xy = Vec::with_capacity(perim);
    let mut inner_z = Vec::with_capacity(perim);
    let mut border_uv = Vec::with_capacity(perim);
    let mut avg_z = 0.0f32;
    let mut min_z = f32::INFINITY;
    for &cell in &border_cells {
        let xy = scale.to_local(cell.as_vec2());
        let z = sample_height(cell);
        avg_z += z;
        min_z = min_z.min(z);
        border_xy.push(xy);
        border_z.push(z);
        border_uv.push((cell.as_vec2() + 0.5) / size_f);

        let dir = xy.normalize_or(Vec2::X);
        let in_xy = xy - dir * (scale.spacing * 1.5).max(1.5);
        let in_cell_f = (in_xy - scale.to_local(Vec2::ZERO)) / scale.spacing;
        let ix = in_cell_f.x.round().clamp(0.0, max_x as f32) as u32;
        let iy = in_cell_f.y.round().clamp(0.0, max_y as f32) as u32;
        let iz = sample_height(UVec2::new(ix, iy)).min(z) - 0.85;
        inner_xy.push(in_xy);
        inner_z.push(iz);
    }
    avg_z /= perim.max(1) as f32;
    let far_base_z = (min_z * 0.55 + avg_z * 0.45) - 6.0;
    let smooth_z = smooth_perimeter(&border_z, 10);
    let broad_z = smooth_perimeter(&border_z, 36);
    let origin_xy = scale.to_local(Vec2::ZERO);
    let inv_span = Vec2::ONE / (size_f * scale.spacing);

    let mut positions: Vec<Vec3> = Vec::with_capacity(perim * total_rings);
    let mut uvs: Vec<[f32; 2]> = Vec::with_capacity(perim * total_rings);
    // Ring 0 (tuck): slightly inside and below the terrain border.
    for p in 0..perim {
        positions.push(over_ground(inner_xy[p], inner_z[p]));
        uvs.push(border_uv[p].to_array());
    }
    // Rings 1..=RINGS.len(): exact border ring followed by expanding foothills & distant ranges.
    for (r, &(dist, _)) in rings.iter().enumerate() {
        let local_smooth = smoothstep(0.0, 55.0, dist);
        let broad_smooth = smoothstep(25.0, 220.0, dist);
        let relax = smoothstep(60.0, 620.0, dist);
        let foothill_env =
            smoothstep(45.0, 520.0, dist) * (1.0 - 0.55 * smoothstep(2600.0, 5200.0, dist));
        let range_env =
            smoothstep(550.0, 2100.0, dist) * (1.0 - 0.72 * smoothstep(3400.0, 5200.0, dist));
        let outer_drop = smoothstep(3600.0, 5200.0, dist) * 45.0;
        let every = perim / starts[r + 1].1;
        for p in (0..perim).step_by(every) {
            let b_xy = border_xy[p];
            let dir = b_xy.normalize_or(Vec2::X);
            let xy = b_xy + dir * dist;
            let z = if r == 0 {
                border_z[p]
            } else {
                // Smooth away sharp border trenches/notches within the first two rings
                // while lifting layered foothills and distant mountain silhouettes.
                let z0 = border_z[p] + (smooth_z[p] - border_z[p]) * local_smooth;
                let z1 = z0 + (broad_z[p] - z0) * broad_smooth;
                let ridge_boost = (broad_z[p] - min_z).clamp(0.0, 140.0) * 0.55;
                let base = z1 + (far_base_z - z1) * relax;
                let fbm = foothills_fbm(xy);
                let foothills = (fbm - 0.35) * (82.0 + ridge_boost) * foothill_env;
                let peaks = (fbm * fbm) * 210.0 * range_env;
                let hills = base + foothills + peaks;
                let image = if own > 0.0 { mirrored_height(data, scale, xy, (dist * 0.18).clamp(0.1, 34.0)) } else { 0.0 };
                hills + (image - hills) * own - outer_drop
            };
            positions.push(over_ground(xy, z));
            // Exact border ring matches terrain border UVs; outer rings carry unclamped UVs
            // so the fragment shader can compute exact local distance past the border.
            let uv = if r == 0 {
                border_uv[p]
            } else {
                (xy - origin_xy) * inv_span + (0.5 / size_f)
            };
            uvs.push(uv.to_array());
        }
    }

    let mut indices: Vec<u32> = Vec::with_capacity(perim * (total_rings - 1) * 6);
    let mut normals: Vec<Vec3> = vec![Vec3::ZERO; positions.len()];
    let mut add = |r: usize, triangle: [usize; 3]| {
        let [a, b, c] = triangle;
        indices.extend([a as u32, b as u32, c as u32]);
        if r > 0 {
            let n = (positions[b] - positions[a]).cross(positions[c] - positions[a]);
            normals[a] += n;
            normals[b] += n;
            normals[c] += n;
        }
    };
    for r in 0..total_rings - 1 {
        let ((row0, count0), (row1, count1)) = (starts[r], starts[r + 1]);
        // Fine vertices along each side of the outer ring.
        let fine = count0 / count1;
        for p in 0..count1 {
            let (outer, outer_next) = (row1 + p, row1 + (p + 1) % count1);
            let inner = |i: usize| row0 + (p * fine + i) % count0;
            // A fan from the outer vertex, the outer side, a fan from the next one.
            for i in 0..fine.div_ceil(2) {
                add(r, [inner(i), outer, inner(i + 1)]);
            }
            add(r, [outer, outer_next, inner(fine.div_ceil(2))]);
            for i in fine.div_ceil(2)..fine {
                add(r, [inner(i), outer_next, inner(i + 1)]);
            }
        }
    }
    // Keep border ring lighting seamless: copy the visible border normals onto the underground tuck ring.
    for p in 0..perim {
        normals[p] = normals[perim + p];
    }

    let positions: Vec<[f32; 3]> = positions.into_iter().map(|p| p.to_array()).collect();
    let normals: Vec<[f32; 3]> = normals
        .into_iter()
        .map(|n| n.normalize_or(Vec3::Z).to_array())
        .collect();

    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_indices(Indices::U32(indices))
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn update_horizons(
    mut commands: Commands,
    terrains: Res<Terrains>,
    gpus: Res<TerrainGpus>,
    mut horizons: ResMut<TerrainHorizons>,
    mut meshes: ResMut<Assets<Mesh>>,
    water_materials: Option<Res<Assets<WaterMaterial>>>,
    water_meshes: Query<(&MeshMaterial3d<WaterMaterial>, &InheritedVisibility)>,
    scene: Query<(Entity, &Terrain, &GlobalTransform, &InheritedVisibility)>,
    mut existing: Query<
        (&mut Transform, &mut GlobalTransform, &mut Visibility, &mut InheritedVisibility),
        (With<TerrainHorizon>, Without<Terrain>, Without<MeshMaterial3d<WaterMaterial>>),
    >,
) {
    // Suppress the procedural skirt when multiple terrains are visible (so one terrain's
    // horizon never covers a neighbouring terrain) or when an ocean is present (no hills on the sea).
    let visible_terrains = scene.iter().filter(|(_, _, _, vis)| vis.get()).count();
    let has_ocean = water_materials.as_deref().is_some_and(|mats| {
        water_meshes.iter().any(|(handle, vis)| {
            vis.get()
                && mats
                    .get(&handle.0)
                    .is_some_and(|mat| mat.extension.params.counts.x == water_mode::OCEAN)
        })
    });
    let allow_horizon = visible_terrains <= 1 && !has_ocean;

    horizons.0.retain(|terrain_entity, entry| {
        let keep = allow_horizon
            && scene
                .get(*terrain_entity)
                .ok()
                .is_some_and(|(_, terrain, _, _)| {
                    let path = normalize(&terrain.asset);
                    path == entry.path && terrains.get(&path).is_some_and(|state| state.def().horizon)
                });
        if !keep {
            commands.entity(entry.entity).try_despawn();
        }
        keep
    });

    if !allow_horizon {
        return;
    }

    for (terrain_entity, terrain, at, visible) in &scene {
        let path = normalize(&terrain.asset);
        let (Some(state), Some(gpu)) = (terrains.get(&path), gpus.terrains.get(&path)) else {
            continue;
        };
        let enabled = state.def().horizon;
        if !enabled {
            continue;
        }
        let transform = Transform::from_matrix(at.to_matrix());
        let vis = shown(visible.get());

        if let Some(entry) = horizons.0.get_mut(&terrain_entity) {
            if entry.generation != state.generation || state.current.heights.is_some() {
                let mesh = build_horizon_mesh(state.data(), state.scale());
                let _ = meshes.insert(&entry.mesh, mesh);
                entry.generation = state.generation;
            }
            // As the chunks, in the same frame.
            if let Ok((mut place, mut global, mut visibility, mut inherited)) = existing.get_mut(entry.entity) {
                place.set_if_neq(transform);
                global.set_if_neq(*at);
                visibility.set_if_neq(vis.0);
                inherited.set_if_neq(vis.1);
            }
            continue;
        }

        let mesh_handle = meshes.add(build_horizon_mesh(state.data(), state.scale()));
        let entity = commands
            .spawn((
                Name::new("Terrain Horizon"),
                TerrainHorizon,
                EditorOnly,
                RenderInternal,
                NotShadowCaster,
                NoFrustumCulling,
                bevy::picking::Pickable::IGNORE,
                Mesh3d(mesh_handle.clone()),
                MeshMaterial3d(gpu.horizon_material.clone()),
                transform,
                *at,
                vis,
            ))
            .id();
        horizons.0.insert(
            terrain_entity,
            HorizonEntry {
                path,
                generation: state.generation,
                entity,
                mesh: mesh_handle,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::data::TerrainData;
    use oxide_protocol::terrain::TerrainDef;

    #[test]
    fn horizon_ring_stitches_border_and_faces_up() {
        let def = TerrainDef {
            chunks: [2, 2],
            spacing: 2.0,
            ..Default::default()
        };
        let mut data = TerrainData::flat(&def);
        // Give the border varying heights.
        let size = data.size;
        for x in 0..size.x {
            let idx = data.index(x, 0);
            data.heights[idx] = 32768 + (x * 40) as u16;
        }
        let scale = Scale::new(&def);
        let mesh = build_horizon_mesh(&data, &scale);

        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap();
        let normals = mesh
            .attribute(Mesh::ATTRIBUTE_NORMAL)
            .unwrap()
            .as_float3()
            .unwrap();
        let Indices::U32(indices) = mesh.indices().unwrap() else {
            panic!("expected u32 indices")
        };

        assert!(!positions.is_empty() && !indices.is_empty());
        // Ring 0 is the underground tuck; ring 1 vertex 0 sits exactly at terrain cell (0, 0).
        let perim = positions.len() / (RINGS.len() + 1);
        let p0 = Vec3::from_array(positions[perim]);
        let expected_xy = scale.to_local(Vec2::ZERO);
        let expected_z = scale.height(data.heights[data.index(0, 0)]);
        assert!((p0.x - expected_xy.x).abs() < 1e-4);
        assert!((p0.y - expected_xy.y).abs() < 1e-4);
        assert!((p0.z - expected_z).abs() < 1e-4);

        // Every triangle faces upward (+Z) and every vertex normal is unit length pointing up.
        for tri in indices.chunks_exact(3) {
            let a = Vec3::from_array(positions[tri[0] as usize]);
            let b = Vec3::from_array(positions[tri[1] as usize]);
            let c = Vec3::from_array(positions[tri[2] as usize]);
            assert!(
                (b - a).cross(c - a).z > 0.0,
                "flipped triangle: {a} {b} {c}"
            );
        }
        for n in normals {
            let n = Vec3::from_array(*n);
            assert!(
                (n.length() - 1.0).abs() < 1e-4 && n.z > 0.0,
                "bad normal: {n}"
            );
        }
    }

    /// Beyond the border of a large terrain there is its mirror image: it starts at
    /// the height of the border, has no flipped triangle where a ring has fewer
    /// vertices than the one before, and far away it is as high as the terrain is.
    #[test]
    fn a_large_terrain_goes_on_as_its_mirror_image() {
        let def = TerrainDef { chunks: [8, 8], spacing: 4.0, ..Default::default() };
        let scale = Scale::new(&def);
        let mut data = TerrainData::flat(&def);
        for y in 0..data.size.y {
            for x in 0..data.size.x {
                let i = data.index(x, y);
                data.heights[i] = scale.value(60.0 + (x as f32 * 0.05).sin() * 40.0 + (y as f32 * 0.03).cos() * 30.0) as u16;
            }
        }
        let mesh = build_horizon_mesh(&data, &scale);
        let positions = mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap().as_float3().unwrap();
        let Indices::U32(indices) = mesh.indices().unwrap() else { panic!("expected u32 indices") };
        let at = |i: u32| Vec3::from_array(positions[i as usize]);
        for t in indices.chunks_exact(3) {
            let (a, b, c) = (at(t[0]), at(t[1]), at(t[2]));
            assert!((b - a).cross(c - a).z > 0.0, "flipped triangle: {a} {b} {c}");
        }
        let half = def.extent()[0] * 0.5;
        let beyond = |p: &Vec3| p.x.abs().max(p.y.abs()) - half;
        for p in positions.iter().map(|p| Vec3::from_array(*p)).filter(|p| (100.0..1500.0).contains(&beyond(p))) {
            // An average over a few metres: close to the height on the other side.
            let fold = |v: f32| if v.abs() > half { v.signum() * (2.0 * half - v.abs()) } else { v };
            let image = data.height_at(&scale, scale.to_grid(Vec2::new(fold(p.x), fold(p.y)))).unwrap();
            assert!((p.z - image).abs() < 8.0, "{p} is not at {image}");
        }
    }

    #[test]
    fn horizon_system_has_no_access_conflicts() {
        IntoSystem::into_system(update_horizons).initialize(&mut World::new());
    }

    #[test]
    fn horizon_suppressed_with_ocean_or_multiple_terrains() {
        use bevy::ecs::system::RunSystemOnce;
        use oxide_render::water::{WaterShader, WaterUniform};

        let mut world = World::new();
        world.init_resource::<Terrains>();
        world.init_resource::<TerrainGpus>();
        world.init_resource::<TerrainHorizons>();
        world.init_resource::<Assets<Mesh>>();
        let mut water_mats = Assets::<WaterMaterial>::default();
        let ocean_mat = water_mats.add(WaterMaterial {
            base: StandardMaterial::default(),
            extension: WaterShader {
                params: WaterUniform {
                    counts: UVec4::new(water_mode::OCEAN, 0, 0, 32),
                    ..Default::default()
                },
                ..Default::default()
            },
        });
        world.insert_resource(water_mats);

        // Spawn a pre-existing horizon entry + 1 terrain + 1 visible ocean -> horizon must be despawned.
        let terrain_e = world.spawn((Terrain::new("t.oxterrain"), GlobalTransform::default(), InheritedVisibility::VISIBLE)).id();
        let horizon_e = world.spawn(TerrainHorizon).id();
        world.resource_mut::<TerrainHorizons>().0.insert(
            terrain_e,
            HorizonEntry {
                path: "t.oxterrain".into(),
                generation: 0,
                entity: horizon_e,
                mesh: Handle::default(),
            },
        );
        let ocean_e = world.spawn((MeshMaterial3d(ocean_mat), InheritedVisibility::VISIBLE)).id();

        world.run_system_once(update_horizons).unwrap();
        assert!(world.resource::<TerrainHorizons>().0.is_empty(), "ocean must suppress terrain horizon");
        assert!(world.get_entity(horizon_e).is_err());

        // Remove ocean, add a second visible terrain -> multiple terrains must also suppress horizon.
        world.despawn(ocean_e);
        let horizon_e2 = world.spawn(TerrainHorizon).id();
        world.resource_mut::<TerrainHorizons>().0.insert(
            terrain_e,
            HorizonEntry {
                path: "t.oxterrain".into(),
                generation: 0,
                entity: horizon_e2,
                mesh: Handle::default(),
            },
        );
        world.spawn((Terrain::new("t2.oxterrain"), GlobalTransform::default(), InheritedVisibility::VISIBLE));
        world.run_system_once(update_horizons).unwrap();
        assert!(world.resource::<TerrainHorizons>().0.is_empty(), "multiple visible terrains must suppress horizon");
        assert!(world.get_entity(horizon_e2).is_err());
    }
}
