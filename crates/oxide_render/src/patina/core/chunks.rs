//! Splitting of large meshes into chunks, each one a Patina object with its own
//! distance field and its own cards.
//!
//! Merged meshes (Sponza: a whole floor of arches in one 36 m mesh) have
//! coarse distance fields (128 voxels per axis: 28 cm voxels) and few huge
//! cards: the GI rays hit the swollen shape of the distance field, far from
//! the surface captured in the cards, and the surface cache sample is
//! discarded. Split into 4 m chunks, each chunk has 10 cm voxels and cards of
//! its own size, like a modular mesh. Triangles longer than [`MAX_EDGE`] are
//! bisected first: a ground plane made of two 80 m triangles would otherwise
//! give two 80 m chunks, with voxels of more than half a metre, and the
//! reflection rays of an object lying on it would hit that swollen ground
//! right away.
//!
//! Chunks side by side are a group ([`Chunk::group`]). A group has a few coarse cards
//! for all of it, which give the chunks their light where the camera is too far for
//! their own.

use super::bvh::{Vec3, add, length_sq, scale, sub};

/// Side of the chunks, in metres (mesh space).
pub const CHUNK_SIZE: f32 = 4.0;
/// Meshes larger than this (longest side) are split.
pub const SPLIT_THRESHOLD: f32 = 1.5 * CHUNK_SIZE;
/// Longest edge of a triangle in a split mesh: with triangles assigned by
/// their barycentre, a chunk reaches at most this far beyond its cell.
pub const MAX_EDGE: f32 = 0.5 * CHUNK_SIZE;
/// Longest mesh extent (metres) up to which [`CHUNK_SIZE`] is kept untouched.
/// Regular 64 m terrain chunks and 80 m ground planes stay at 4 m / 10 cm voxels;
/// giant primitives (such as a 400 m ground plane) scale their chunk size so they
/// fit inside the SDF brick atlas and do not flood the surface cache with thousands
/// of cards.
const GIANT_EXTENT_THRESHOLD: f32 = 96.0;
/// Target cell count when scaling up giant meshes: each chunk caps at 128 voxels per
/// axis, so ≤ 64 chunks keeps a single giant plane well under half of the brick atlas.
const GIANT_MAX_CELLS: usize = 64;
/// At most this many chunks along each axis are in a group: 32 m, and for a giant
/// mesh, that has few chunks, more or all of it.
pub const GROUP: usize = 8;

/// A chunk: triangles with only the vertices they use.
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub positions: Vec<Vec3>,
    pub indices: Vec<u32>,
    /// The chunks with the same number are close to each other.
    pub group: u32,
}

/// The chunks of a mesh: a single one (the whole mesh) if it is small. Triangles go
/// to the chunk of their barycentre, empty chunks are skipped.
pub fn split(positions: &[Vec3], indices: &[u32]) -> Vec<Chunk> {
    let triangles: Vec<[u32; 3]> = indices
        .chunks_exact(3)
        .map(|t| [t[0], t[1], t[2]])
        .filter(|t| t.iter().all(|&i| (i as usize) < positions.len()))
        .collect();
    if triangles.is_empty() {
        return Vec::new();
    }
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    for t in &triangles {
        for &i in t {
            let p = positions[i as usize];
            for k in 0..3 {
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
        }
    }
    let extent = sub(max, min);
    let max_dim = extent[0].max(extent[1]).max(extent[2]);
    if max_dim <= SPLIT_THRESHOLD {
        return vec![Chunk { positions: positions.to_vec(), indices: triangles.into_iter().flatten().collect(), group: 0 }];
    }
    let grid_cells = |size: f32| {
        let d = extent.map(|e| ((e / size).ceil() as usize).max(1));
        (d, d[0].saturating_mul(d[1]).saturating_mul(d[2]))
    };
    let mut chunk_size = CHUNK_SIZE;
    let (mut dims, cells) = grid_cells(chunk_size);
    if max_dim > GIANT_EXTENT_THRESHOLD && cells > GIANT_MAX_CELLS {
        let active_axes = dims.iter().filter(|&&d| d > 1).count().max(1) as f32;
        chunk_size *= (cells as f32 / GIANT_MAX_CELLS as f32).powf(1.0 / active_axes);
        loop {
            let (d, c) = grid_cells(chunk_size);
            if c <= GIANT_MAX_CELLS {
                dims = d;
                break;
            }
            chunk_size *= 1.1;
        }
    }
    let max_edge = 0.5 * chunk_size;
    let mut positions = positions.to_vec();
    let triangles = bisect_long_edges(&mut positions, triangles, max_edge);
    let cell = [0, 1, 2].map(|k| (extent[k] / dims[k] as f32).max(1e-6));
    let mut buckets: Vec<Vec<[u32; 3]>> = vec![Vec::new(); dims[0] * dims[1] * dims[2]];
    for t in triangles {
        let centroid =
            scale(add(add(positions[t[0] as usize], positions[t[1] as usize]), positions[t[2] as usize]), 1.0 / 3.0);
        let c = [0, 1, 2].map(|k| (((centroid[k] - min[k]) / cell[k]) as usize).min(dims[k] - 1));
        buckets[(c[2] * dims[1] + c[1]) * dims[0] + c[0]].push(t);
    }
    // Groups of the same size: nine chunks are five and four, not eight and one.
    let groups = dims.map(|d| d.div_ceil(GROUP));
    let group_of = |bucket: usize| {
        let c = [bucket % dims[0], bucket / dims[0] % dims[1], bucket / (dims[0] * dims[1])];
        let g = [0, 1, 2].map(|k| c[k] * groups[k] / dims[k]);
        ((g[2] * groups[1] + g[1]) * groups[0] + g[0]) as u32
    };
    buckets
        .into_iter()
        .enumerate()
        .filter(|(_, b)| !b.is_empty())
        .map(|(index, bucket)| {
            let mut remap = std::collections::HashMap::new();
            let mut chunk = Chunk { positions: Vec::new(), indices: Vec::with_capacity(bucket.len() * 3), group: group_of(index) };
            for t in bucket {
                for i in t {
                    let next = chunk.positions.len() as u32;
                    let local = *remap.entry(i).or_insert_with(|| {
                        chunk.positions.push(positions[i as usize]);
                        next
                    });
                    chunk.indices.push(local);
                }
            }
            chunk
        })
        .collect()
}

/// Some chunks as one mesh.
pub fn together<'a>(chunks: impl Iterator<Item = &'a Chunk>) -> (Vec<Vec3>, Vec<u32>) {
    let (mut positions, mut indices) = (Vec::new(), Vec::new());
    for chunk in chunks {
        let first = positions.len() as u32;
        positions.extend_from_slice(&chunk.positions);
        indices.extend(chunk.indices.iter().map(|index| first + index));
    }
    (positions, indices)
}

/// Splits every triangle longer than `max_edge` at the middle of its longest
/// edge, until none is. The two halves keep the winding of the triangle; the
/// midpoints are shared between the triangles of the same edge.
fn bisect_long_edges(positions: &mut Vec<Vec3>, triangles: Vec<[u32; 3]>, max_edge: f32) -> Vec<[u32; 3]> {
    let mut midpoints = std::collections::HashMap::new();
    let mut done = Vec::with_capacity(triangles.len());
    let mut pending = triangles;
    let max_edge_sq = max_edge * max_edge;
    while let Some(t) = pending.pop() {
        let edge_length = |k: usize| length_sq(sub(positions[t[k] as usize], positions[t[(k + 1) % 3] as usize]));
        let k = (0..3).max_by(|&a, &b| edge_length(a).total_cmp(&edge_length(b))).unwrap_or(0);
        if edge_length(k) <= max_edge_sq {
            done.push(t);
            continue;
        }
        let (a, b, c) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
        let m = *midpoints.entry((a.min(b), a.max(b))).or_insert_with(|| {
            positions.push(scale(add(positions[a as usize], positions[b as usize]), 0.5));
            positions.len() as u32 - 1
        });
        pending.push([a, m, c]);
        pending.push([m, b, c]);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(at: Vec3, positions: &mut Vec<Vec3>, indices: &mut Vec<u32>) {
        let base = positions.len() as u32;
        for (x, z) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            positions.push([at[0] + x, at[1], at[2] + z]);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    #[test]
    fn small_meshes_stay_whole() {
        let (mut p, mut i) = (Vec::new(), Vec::new());
        quad([0.0; 3], &mut p, &mut i);
        quad([3.0, 0.0, 2.0], &mut p, &mut i);
        assert_eq!(split(&p, &i), vec![Chunk { positions: p.clone(), indices: i.clone(), group: 0 }]);
    }

    #[test]
    fn groups_are_of_chunks_side_by_side_and_of_the_same_size() {
        let plane = |x: f32, y: f32| split(&[[0.0; 3], [x, 0.0, 0.0], [x, y, 0.0], [0.0, y, 0.0]], &[0, 1, 2, 0, 2, 3]);
        let chunks_of = |chunks: &[Chunk]| {
            let mut count = std::collections::BTreeMap::new();
            chunks.iter().for_each(|chunk| *count.entry(chunk.group).or_insert(0) += 1);
            count.into_values().collect::<Vec<usize>>()
        };
        assert_eq!(chunks_of(&plane(64.0, 64.0)), [64; 4]);
        assert_eq!(chunks_of(&plane(36.0, 4.0)), [5, 4]);
        assert_eq!(chunks_of(&plane(8.0, 8.0)), [4]);
        // The chunks of a giant are large, and all of them are one group.
        assert_eq!(chunks_of(&plane(400.0, 400.0)).len(), 1);
        for group in 0..4 {
            let (p, i) = together(plane(64.0, 64.0).iter().filter(|chunk| chunk.group == group));
            assert!(i.iter().all(|&v| (v as usize) < p.len()));
            for axis in 0..2 {
                let (low, high) = p.iter().fold((f32::MAX, f32::MIN), |(low, high), v| (low.min(v[axis]), high.max(v[axis])));
                assert!(high - low <= GROUP as f32 * CHUNK_SIZE + 2.0 * MAX_EDGE, "{low} {high}");
            }
        }
    }

    #[test]
    fn large_meshes_split_into_chunks_that_keep_every_triangle_once() {
        // A row of squares 30 m long, like a merged floor.
        let (mut p, mut i) = (Vec::new(), Vec::new());
        for k in 0..30 {
            quad([k as f32, 0.0, 0.0], &mut p, &mut i);
        }
        let chunks = split(&p, &i);
        assert_eq!(chunks.len(), 8, "31 m / 4 m");
        let triangles: usize = chunks.iter().map(|c| c.indices.len() / 3).sum();
        assert_eq!(triangles, i.len() / 3);
        for chunk in &chunks {
            // Compact vertices and chunks no wider than one chunk plus one triangle.
            assert!(chunk.indices.iter().all(|&v| (v as usize) < chunk.positions.len()));
            let xs: Vec<f32> = chunk.positions.iter().map(|v| v[0]).collect();
            let width = xs.iter().cloned().fold(f32::MIN, f32::max) - xs.iter().cloned().fold(f32::MAX, f32::min);
            assert!(width <= CHUNK_SIZE + 1.5, "{width}");
        }
    }

    #[test]
    fn large_triangles_are_bisected_into_small_chunks() {
        // An 80 m ground plane made of two triangles, like Bevy's `Plane3d`.
        let p = vec![[-40.0, -40.0, 0.0], [40.0, -40.0, 0.0], [40.0, 40.0, 0.0], [-40.0, 40.0, 0.0]];
        let i = vec![0, 1, 2, 0, 2, 3];
        let chunks = split(&p, &i);
        assert!(chunks.len() >= 400, "{} chunks", chunks.len());
        let mut area = 0.0;
        for chunk in &chunks {
            let mut min = [f32::MAX; 2];
            let mut max = [f32::MIN; 2];
            for v in &chunk.positions {
                for k in 0..2 {
                    min[k] = min[k].min(v[k]);
                    max[k] = max[k].max(v[k]);
                }
            }
            assert!(max[0] - min[0] <= CHUNK_SIZE + 2.0 * MAX_EDGE, "{min:?} {max:?}");
            assert!(max[1] - min[1] <= CHUNK_SIZE + 2.0 * MAX_EDGE, "{min:?} {max:?}");
            for t in chunk.indices.chunks_exact(3) {
                let [a, b, c] = [0, 1, 2].map(|k| chunk.positions[t[k] as usize]);
                let n = super::super::bvh::cross(sub(b, a), sub(c, a));
                // Same winding as the plane: the normal stays +Z.
                assert!(n[2] > 0.0);
                area += 0.5 * n[2];
            }
        }
        assert!((area - 6400.0f32).abs() < 1.0, "{area}");
    }

    #[test]
    fn giant_plane_scales_chunk_size_to_stay_within_atlas_budget() {
        // A 400 m ground plane (as in Showcase `facet`): would produce 10,000 chunks
        // at 4 m and overflow the SDF brick atlas without adaptive scaling.
        let p = vec![[-200.0, -200.0, 0.0], [200.0, -200.0, 0.0], [200.0, 200.0, 0.0], [-200.0, 200.0, 0.0]];
        let i = vec![0, 1, 2, 0, 2, 3];
        let chunks = split(&p, &i);
        assert!(chunks.len() <= GIANT_MAX_CELLS && chunks.len() >= 16, "{} chunks", chunks.len());
        let mut area = 0.0;
        for chunk in &chunks {
            for t in chunk.indices.chunks_exact(3) {
                let [a, b, c] = [0, 1, 2].map(|k| chunk.positions[t[k] as usize]);
                let n = super::super::bvh::cross(sub(b, a), sub(c, a));
                assert!(n[2] > 0.0);
                area += 0.5 * n[2];
            }
        }
        assert!((area - 160_000.0f32).abs() < 10.0, "{area}");
    }
}
