//! The builder of the DAG: how it works is in the module above.

use std::collections::HashMap;
use std::ops::Range;

use glam::Vec3;
use meshopt::{SimplifyOptions, VertexDataAdapter};
use rayon::prelude::*;

use super::super::math::{Aabb, Sphere};
use super::{
    Cluster, Dag, GROUP_MAX, GROUP_TARGET, Group, LevelStats, MAX_CLUSTER_TRIANGLES, MAX_CLUSTER_VERTICES, NO_GROUP, PositionMap, ROOT_PARENT_ERROR,
    STALL_RATIO, SourceMesh, position_remap,
};

fn adapter(positions: &[[f32; 3]]) -> VertexDataAdapter<'_> {
    VertexDataAdapter::new(bytemuck::cast_slice(positions), 12, 0).expect("valid positions")
}

fn cluster_from_indices(mesh: &SourceMesh, indices: Vec<u32>, level: u32) -> Cluster {
    let points = indices.iter().map(|&i| mesh.position(i));
    let aabb = Aabb::from_points(points.clone());
    let bounds = Sphere::from_points(points);
    Cluster {
        indices,
        aabb,
        bounds,
        lod_error: 0.0,
        lod_sphere: bounds,
        parent_error: ROOT_PARENT_ERROR,
        parent_sphere: bounds,
        level,
        group: NO_GROUP,
        generating_group: NO_GROUP,
    }
}

/// Splits a list of triangles into clusters. Returns the lists of indices
/// in the numbering of `positions`.
fn split_into_clusters(indices: &[u32], positions: &[[f32; 3]]) -> Vec<Vec<u32>> {
    let meshlets = meshopt::build_meshlets(
        indices,
        &adapter(positions),
        MAX_CLUSTER_VERTICES,
        MAX_CLUSTER_TRIANGLES,
        0.0,
    );
    meshlets
        .iter()
        .map(|m| m.triangles.iter().map(|&t| m.vertices[t as usize]).collect())
        .collect()
}

/// The levels go on past the last cluster until it has this many triangles. One full
/// cluster is little for a statue, not for a wood: a hundred thousand trees that could
/// not go under 128 triangles a material were 80 million triangles in the picture and 350
/// in the shadow maps, most of them for crowns a few pixels tall.
const ROOT_TRIANGLES: usize = 12;

/// Builds the DAG of a mesh.
///
/// A mesh made of loose pieces (leaves, needles, blades of grass) cannot be
/// simplified by collapsing edges: its coarse levels keep a share of the pieces
/// and enlarge them ([`thin_islands`]). The enlarged copies are new vertices,
/// added at the end of `mesh`.
pub fn build(mesh: &mut SourceMesh) -> Dag {
    let mut places = PositionMap::default();
    places.extend(&mesh.positions);
    let mut dag = Dag::default();

    for indices in split_into_clusters(&mesh.indices, &mesh.positions) {
        dag.clusters.push(cluster_from_indices(mesh, indices, 0));
    }
    let mut current: Vec<u32> = (0..dag.clusters.len() as u32).collect();
    let mut level = 0u32;

    while current.len() > 1 || current.first().is_some_and(|&c| dag.clusters[c as usize].triangle_count() > ROOT_TRIANGLES) {
        let remap = &places.remap;
        let groups = partition(&dag, &current, remap, &mesh.positions);
        let locked = locked_vertices(&dag, &groups, remap);

        let mut reduced: Vec<Option<Reduced>> = {
            let mesh = &*mesh;
            groups.par_iter().map(|children| reduce_group(mesh, &dag, children, &locked, remap)).collect()
        };
        // The vertices born in this level (enlarged pieces) enter the mesh, and
        // the clusters that use them take their final indices.
        let mut grown = false;
        for reduced in reduced.iter_mut().flatten() {
            if reduced.added.is_empty() {
                continue;
            }
            let base = mesh.positions.len() as u32;
            let first = reduced.added_from;
            for parent in &mut reduced.parents {
                for index in parent.iter_mut().filter(|index| **index >= first) {
                    *index = *index - first + base;
                }
            }
            for vertex in reduced.added.drain(..) {
                mesh.positions.push(vertex.position);
                if !mesh.normals.is_empty() {
                    mesh.normals.push(vertex.normal);
                }
                if !mesh.uvs.is_empty() {
                    mesh.uvs.push(vertex.uv);
                }
                if !mesh.colors.is_empty() {
                    mesh.colors.push(vertex.color);
                }
            }
            grown = true;
        }
        if grown {
            places.extend(&mesh.positions);
        }

        let mut stats = LevelStats {
            clusters: current.len(),
            triangles: current.iter().map(|&c| dag.clusters[c as usize].triangle_count()).sum(),
            groups: groups.len(),
            stalled: 0,
        };
        let mut next = Vec::new();
        for (children, reduced) in groups.into_iter().zip(reduced) {
            let Some(reduced) = reduced else {
                stats.stalled += 1;
                next.extend_from_slice(&children);
                continue;
            };
            let group_index = dag.groups.len() as u32;
            let mut parents = Vec::with_capacity(reduced.parents.len());
            for indices in reduced.parents {
                let mut parent = cluster_from_indices(mesh, indices, level + 1);
                parent.lod_error = reduced.error;
                parent.lod_sphere = reduced.sphere;
                parent.parent_sphere = reduced.sphere;
                parent.generating_group = group_index;
                parents.push(dag.clusters.len() as u32);
                dag.clusters.push(parent);
            }
            for &child in &children {
                let child = &mut dag.clusters[child as usize];
                child.group = group_index;
                child.parent_error = reduced.error;
                child.parent_sphere = reduced.sphere;
            }
            next.extend_from_slice(&parents);
            dag.groups.push(Group {
                level,
                children,
                parents,
                error: reduced.error,
                sphere: reduced.sphere,
                simplify_error: reduced.simplify_error,
            });
        }
        let progress = stats.stalled < stats.groups;
        dag.levels.push(stats);
        if !progress {
            // No group goes down yet: the remaining clusters are roots.
            break;
        }
        current = next;
        level += 1;
    }

    // Roots: infinite parent error, parent sphere = its own.
    for cluster in dag.clusters.iter_mut().filter(|c| c.group == NO_GROUP) {
        cluster.parent_error = ROOT_PARENT_ERROR;
        cluster.parent_sphere = cluster.lod_sphere;
    }
    dag
}

/// Groups the clusters of a level. The order of the groups and of the clusters
/// inside is deterministic.
fn partition(dag: &Dag, current: &[u32], remap: &[u32], positions: &[[f32; 3]]) -> Vec<Vec<u32>> {
    if current.len() <= GROUP_MAX {
        return vec![current.to_vec()];
    }
    let mut cluster_indices = Vec::new();
    let mut counts = Vec::with_capacity(current.len());
    for &c in current {
        let indices = &dag.clusters[c as usize].indices;
        cluster_indices.extend(indices.iter().map(|&i| remap[i as usize]));
        counts.push(indices.len() as u32);
    }
    let mut destination = vec![0u32; current.len()];
    let count = meshopt::partition_clusters_with_positions(
        &mut destination,
        &cluster_indices,
        &counts,
        &adapter(positions),
        GROUP_TARGET,
    );
    let mut groups = vec![Vec::new(); count];
    for (&c, &g) in current.iter().zip(&destination) {
        groups[g as usize].push(c);
    }
    groups.retain(|g| !g.is_empty());
    groups
}

/// Vertices (in the per-position numbering) used by more than one group of the
/// level: their border stays still.
fn locked_vertices(dag: &Dag, groups: &[Vec<u32>], remap: &[u32]) -> Vec<bool> {
    const FREE: u32 = u32::MAX;
    let mut owner = vec![FREE; remap.len()];
    let mut locked = vec![false; remap.len()];
    for (g, children) in groups.iter().enumerate() {
        for &c in children {
            for &i in &dag.clusters[c as usize].indices {
                let p = remap[i as usize] as usize;
                if owner[p] == FREE {
                    owner[p] = g as u32;
                } else if owner[p] != g as u32 {
                    locked[p] = true;
                }
            }
        }
    }
    locked
}

struct Reduced {
    /// Indices in the numbering of the mesh; those from `added_from` on are
    /// vertices of `added`, not in the mesh yet.
    parents: Vec<Vec<u32>>,
    error: f32,
    sphere: Sphere,
    simplify_error: f32,
    added: Vec<NewVertex>,
    added_from: u32,
}

/// A vertex born while building the DAG.
#[derive(Clone, Copy)]
struct NewVertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    color: [f32; 4],
}

/// A mesh is "loose" when it is made of many small pieces that share no vertex:
/// at least this many free pieces in a group, of at most this many triangles each
/// on average.
const LOOSE_MIN_ISLANDS: usize = 8;
const LOOSE_MAX_TRIANGLES: usize = 48;
/// The area of the pieces that stay grows by at most this factor per level.
const LOOSE_MAX_GROWTH: f32 = 2.5;
/// Share of the triangles of a loose group that goes at each level. Less than the
/// half of a connected surface: the thinnest pieces alone must be enough.
const LOOSE_THINNING: f32 = 0.45;
/// Pixels across a needle or a blade, and across a leaf, when their level comes in. The
/// width is the mean one, area over length: at its base a triangle is twice as wide. A
/// leaf two pixels wide is a leaf (with three, the trees of a far slope were made of
/// shards), but a needle two pixels wide is one too: a pine at forty metres was a maple.
const NEEDLE_PIXELS: f32 = 1.0;
const LEAF_PIXELS: f32 = 2.0;
/// Width over length of the widest needle and of the narrowest leaf.
const NEEDLE_TO_LEAF: Range<f32> = 0.35..0.6;
/// The error of a level is that of its typical piece; the worst one may be off by this
/// many times as much.
const LOOSE_OUTLIER: f32 = 2.0;
/// A piece grows in width alone until it is this wide, as a fraction of its length.
const LOOSE_MAX_ASPECT: f32 = 0.3;

/// The loose pieces of a group: for every triangle the piece it belongs to, and
/// the number of pieces. Two triangles are one piece when they share a position.
fn islands(indices: &[u32], positions: &[[f32; 3]]) -> (Vec<u32>, usize) {
    let remap = position_remap(positions);
    let mut parent: Vec<u32> = (0..positions.len() as u32).collect();
    fn find(parent: &mut [u32], mut v: u32) -> u32 {
        while parent[v as usize] != v {
            parent[v as usize] = parent[parent[v as usize] as usize];
            v = parent[v as usize];
        }
        v
    }
    for t in indices.chunks_exact(3) {
        let a = find(&mut parent, remap[t[0] as usize]);
        for &i in &t[1..] {
            let b = find(&mut parent, remap[i as usize]);
            if a != b {
                parent[b as usize] = a;
            }
        }
    }
    let mut id_of: HashMap<u32, u32> = HashMap::new();
    let of_triangle = indices
        .chunks_exact(3)
        .map(|t| {
            let root = find(&mut parent, remap[t[0] as usize]);
            let next = id_of.len() as u32;
            *id_of.entry(root).or_insert(next)
        })
        .collect();
    (of_triangle, id_of.len())
}

/// The typical width of the pieces of a loose group (area over length, the
/// median), or `None` if the group is not loose. Branches are not: they are pieces of
/// their own, but there is a surface to simplify before any of them has to go.
fn loose_width(indices: &[u32], positions: &[[f32; 3]]) -> Option<f32> {
    let triangles = indices.len() / 3;
    let (of_triangle, count) = islands(indices, positions);
    if count < LOOSE_MIN_ISLANDS || triangles > count * LOOSE_MAX_TRIANGLES {
        return None;
    }
    let mut area = vec![0.0f32; count];
    let mut lo = vec![Vec3::splat(f32::MAX); count];
    let mut hi = vec![Vec3::splat(f32::MIN); count];
    for (t, &island) in of_triangle.iter().enumerate() {
        let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(positions[indices[t * 3 + k] as usize]));
        area[island as usize] += 0.5 * (b - a).cross(c - a).length();
        lo[island as usize] = lo[island as usize].min(a).min(b).min(c);
        hi[island as usize] = hi[island as usize].max(a).max(b).max(c);
    }
    let round = round_pieces(indices, positions, &of_triangle, count);
    let leaves: f32 = (0..count).filter(|&i| !round[i].0).map(|i| area[i]).sum();
    if leaves < 0.5 * area.iter().sum::<f32>() {
        return None;
    }
    let mut widths: Vec<f32> = (0..count).map(|i| area[i] / (hi[i] - lo[i]).length().max(1e-12)).collect();
    widths.sort_by(f32::total_cmp);
    Some(widths[count / 2])
}

/// Which pieces are branches and not leaves: those with a surface that closes on itself.
/// In the trees of the Landscape template a leaf has one open edge a triangle, a branch
/// less than 0.4 (its two ends); how flat a piece is does not tell, because leaves bend.
fn round_pieces(indices: &[u32], positions: &[[f32; 3]], of_triangle: &[u32], count: usize) -> Vec<(bool, bool)> {
    let remap = position_remap(positions);
    let mut edges: HashMap<(u32, u32), (u32, u32)> = HashMap::with_capacity(indices.len());
    let mut triangles = vec![0u32; count];
    for (t, &island) in indices.chunks_exact(3).zip(of_triangle) {
        triangles[island as usize] += 1;
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (a, b) = (remap[a as usize], remap[b as usize]);
            edges.entry((a.min(b), a.max(b))).or_insert((island, 0)).1 += 1;
        }
    }
    let mut open = vec![0u32; count];
    for (island, uses) in edges.into_values() {
        open[island as usize] += (uses == 1) as u32;
    }
    open.iter().zip(triangles).map(|(&open, triangles)| (open * 2 < triangles, open == 0)).collect()
}

/// A closed piece at least this part as wide as it is long is a stone, not a branch.
const STOUT: f32 = 0.25;

/// Shape of a loose piece: what decides when it can go and how it grows.
#[derive(Clone, Default)]
struct Island {
    triangles: Vec<u32>,
    area: f32,
    /// Weighted by area: the piece grows around where most of it is.
    centre: Vec3,
    /// Unit vector along the piece.
    axis: Vec3,
    /// Unit vector across the piece, in its plane.
    across: Vec3,
    /// A branch: it has no plane.
    round: bool,
    /// A sheet, or closed and flat (a shingle, a plank, a row of them). Not a branch,
    /// however bent.
    flat: bool,
    /// It covers something: it is flat, or as stout as a stone (a slab of a roof, a block of
    /// a wall). A branch is many times longer than it is wide.
    covers: bool,
    length: f32,
    /// The width it is seen with: of a blade, of a branch, the side of a square leaf.
    width: f32,
    locked: bool,
}

/// The direction along a cloud of points, and how long it is that way. The two points
/// farthest apart would give the diagonal: fine for a blade of grass, but a square leaf
/// would come out a third narrower than it is, and the error of its level with it.
fn long_axis(points: impl Iterator<Item = Vec3> + Clone) -> (Vec3, f32) {
    let count = points.clone().count().max(1) as f32;
    let middle = points.clone().sum::<Vec3>() / count;
    let farthest = |from: Vec3| {
        points.clone().fold(from, |best, p| if p.distance_squared(from) > best.distance_squared(from) { p } else { best })
    };
    let one = farthest(middle);
    let mut axis = (farthest(one) - one).normalize_or_zero();
    // Power iteration on the covariance: from the diagonal a few steps are enough,
    // and where two directions are as long as each other either will do.
    for _ in 0..12 {
        let pulled = points.clone().map(|p| (p - middle) * (p - middle).dot(axis)).sum::<Vec3>();
        axis = pulled.try_normalize().unwrap_or(axis);
    }
    let (low, high) = points.map(|p| p.dot(axis)).fold((f32::MAX, f32::MIN), |(low, high), d| (low.min(d), high.max(d)));
    (axis, (high - low).max(0.0))
}

fn island_shapes(indices: &[u32], positions: &[[f32; 3]], locks: &[bool], of_triangle: &[u32], count: usize) -> Vec<Island> {
    let mut all = vec![Island::default(); count];
    let mut normals = vec![Vec3::ZERO; count];
    let at = |t: u32, k: usize| Vec3::from_array(positions[indices[t as usize * 3 + k] as usize]);
    for (t, &id) in of_triangle.iter().enumerate() {
        let [a, b, c] = [0, 1, 2].map(|k| at(t as u32, k));
        let normal = 0.5 * (b - a).cross(c - a);
        let island = &mut all[id as usize];
        island.triangles.push(t as u32);
        island.area += normal.length();
        island.centre += (a + b + c) / 3.0 * normal.length().max(1e-12);
        island.locked |= (0..3).any(|k| locks[indices[t * 3 + k] as usize]);
        // The two sides of a leaf may wind the opposite way.
        let sum = &mut normals[id as usize];
        *sum += if sum.dot(normal) < 0.0 { -normal } else { normal };
    }
    let round = round_pieces(indices, positions, of_triangle, count);
    for ((island, normal), (round, closed)) in all.iter_mut().zip(normals).zip(round) {
        island.centre /= island.area.max(1e-12 * island.triangles.len() as f32);
        let points = island.triangles.iter().flat_map(|&t| [at(t, 0), at(t, 1), at(t, 2)]);
        (island.axis, island.length) = long_axis(points.clone());
        island.width = island.area / island.length.max(1e-12);
        island.across = island.axis.cross(normal).normalize_or_zero();
        island.round = round;
        if round {
            // Its area goes all the way round: round a branch, or over the two faces of
            // something flat (a shingle, a plank, a row of them), which is as wide as it
            // looks and not a third of that.
            let beside = points.clone().map(|point| point - island.axis * point.dot(island.axis));
            let (second, breadth) = long_axis(beside);
            island.across = second;
            let third = island.axis.cross(second);
            let (low, high) = points.map(|point| point.dot(third)).fold((f32::MAX, f32::MIN), |(low, high), d| (low.min(d), high.max(d)));
            // Flat is thin with its surface looking one way: a bent twig is thin too, seen from
            // its side, but its surface looks all around it (2/pi of it that way). A shingle
            // without its lower face has three quarters of what is left of it on top.
            let facing = island.triangles.iter().map(|&t| ((at(t, 1) - at(t, 0)).cross(at(t, 2) - at(t, 0)).dot(third)).abs()).sum::<f32>() * 0.5;
            island.flat = high - low < 0.5 * breadth && facing > 0.7 * island.area;
            // A length of trunk between two groups is as stout, but it is open at its ends.
            let stout = closed && !island.locked && breadth > STOUT * island.length;
            island.covers = island.flat || stout;
            // A stone is as wide as it looks; its surface says less, with all its sides.
            island.width = match (island.flat, stout) {
                (true, _) => island.width / 2.0,
                (false, true) => breadth,
                (false, false) => island.width / std::f32::consts::PI,
            };
        } else {
            // An open sheet that goes on in another group is a part of something larger, bark
            // most of all, and not a piece by itself.
            (island.flat, island.covers) = (true, !island.locked);
        }
    }
    all
}

/// Fewer loose pieces, enlarged so that the area they cover stays the same (what
/// another engine calls Preserve Area): from far away a tree keeps its crown and a meadow
/// its cover, where collapsing edges would leave slivers thinner than a pixel, or
/// nothing.
///
/// The thinnest pieces go first, one in two of them, and those that stay grow in
/// *width*: a blade of grass becomes a wider blade, not a taller one. A piece wider
/// than the ones being thinned is left as it is until the others have caught up, so
/// no level draws a piece larger than its error says. Pieces with a locked vertex
/// (shared with another group) stay as they are.
///
/// Returns the new list of triangles, the new vertices (numbered from
/// `positions.len()`) and the error: that of the typical piece that grew, its width over
/// [`loose_pixels`] or how far its ends moved. Not of the widest one: a twig among the
/// needles made every level of a pine wait until it was four times farther than it had
/// to be, with sixteen triangles in every pixel. The worst is still never off by more
/// than [`LOOSE_OUTLIER`] errors. `None` if there are too few pieces.
///
/// With `solid` pieces ([`SourceMesh::solid`]) the error is at least twice the width of
/// the widest one that goes, as in [`hole`].
fn thin_islands(
    indices: &[u32],
    positions: &[[f32; 3]],
    locks: &[bool],
    solid: bool,
) -> Option<(Vec<u32>, Vec<(u32, [f32; 3])>, f32)> {
    let triangles = indices.len() / 3;
    let (of_triangle, count) = islands(indices, positions);
    if count < LOOSE_MIN_ISLANDS {
        return None;
    }
    let all = island_shapes(indices, positions, locks, &of_triangle, count);
    let is_free = |i: &usize| !all[*i].locked && all[*i].area > 0.0;
    let is_round = |i: &usize| all[*i].round;
    let round_area: f32 = (0..count).filter(is_round).map(|i| all[i].area).sum();
    if round_area > 0.5 * all.iter().map(|island| island.area).sum::<f32>() {
        return drop_thinnest(indices, &all, (0..count).filter(is_free).collect());
    }
    let mut free: Vec<usize> = (0..count).filter(is_free).filter(|i| !is_round(i)).collect();
    if free.len() < LOOSE_MIN_ISLANDS / 2 {
        return None;
    }
    // Only as many of the thinnest pieces as it takes to lighten the group.
    free.sort_by(|&a, &b| all[a].width.total_cmp(&all[b].width).then(a.cmp(&b)));
    let wanted = triangles as f32 * LOOSE_THINNING * 2.0;
    let mut seen = 0usize;
    let enough = free.iter().position(|&i| {
        seen += all[i].triangles.len();
        seen as f32 >= wanted
    });
    free.truncate(enough.map_or(free.len(), |last| last + 1).max(LOOSE_MIN_ISLANDS / 2));

    // Along a space-filling order, one piece in two goes: what stays is spread
    // like what was there. The first of every pair stays, whatever its size: keeping
    // the larger one left a pine its twigs and took its needles.
    let lo = free.iter().map(|&i| all[i].centre).fold(Vec3::splat(f32::MAX), Vec3::min);
    let hi = free.iter().map(|&i| all[i].centre).fold(Vec3::splat(f32::MIN), Vec3::max);
    let extent = (hi - lo).max(Vec3::splat(1e-6));
    let morton = |p: Vec3| -> u32 {
        let q = ((p - lo) / extent * 1023.0).clamp(Vec3::ZERO, Vec3::splat(1023.0));
        let spread = |v: f32| {
            let mut x = v as u32;
            x = (x | (x << 16)) & 0x0300_00ff;
            x = (x | (x << 8)) & 0x0300_f00f;
            x = (x | (x << 4)) & 0x030c_30c3;
            (x | (x << 2)) & 0x0924_9249
        };
        spread(q.x) | (spread(q.y) << 1) | (spread(q.z) << 2)
    };
    free.sort_by_key(|&i| (morton(all[i].centre), i));
    #[derive(Clone, Copy, PartialEq)]
    enum Fate {
        AsItIs,
        Grows,
        Goes,
    }
    let mut fate = vec![Fate::AsItIs; count];
    let (mut free_area, mut kept_area) = (0.0f32, 0.0f32);
    for pair in free.chunks(2) {
        fate[pair[0]] = Fate::Grows;
        kept_area += all[pair[0]].area;
        free_area += pair.iter().map(|&i| all[i].area).sum::<f32>();
        if let Some(&gone) = pair.get(1) {
            fate[gone] = Fate::Goes;
        }
    }
    let growth = (free_area / kept_area.max(1e-12)).clamp(1.0, LOOSE_MAX_GROWTH);

    let mut out = Vec::with_capacity(indices.len());
    let mut added: Vec<(u32, [f32; 3])> = Vec::new();
    let mut moved: HashMap<u32, u32> = HashMap::new();
    // Error and area of every piece that grew.
    let mut grown: Vec<(f32, f32)> = Vec::new();
    // Where the triangles of the twigs are in `out`, to drop those too thin to be seen.
    let mut twigs: Vec<(Range<usize>, f32)> = Vec::new();
    let mut hole = 0.0f32;
    for (island, fate) in all.iter().zip(fate) {
        match fate {
            Fate::Goes => hole = hole.max(2.0 * island.width),
            Fate::AsItIs => {
                if island.round && !island.locked {
                    twigs.push((out.len()..out.len() + island.triangles.len() * 3, island.width));
                }
                for &t in &island.triangles {
                    out.extend_from_slice(&indices[t as usize * 3..t as usize * 3 + 3]);
                }
            }
            Fate::Grows => {
                // In width as long as it stays longer than wide, then all of it.
                let widen = (island.length * LOOSE_MAX_ASPECT / island.width.max(1e-12)).clamp(1.0, growth);
                let scale = (growth / widen).sqrt();
                let first = added.len();
                for &t in &island.triangles {
                    for k in 0..3 {
                        let source = indices[t as usize * 3 + k];
                        let from = Vec3::from_array(positions[source as usize]) - island.centre;
                        let sideways = island.across * from.dot(island.across);
                        let position = island.centre + (from + sideways * (widen - 1.0)) * scale;
                        let index = *moved.entry(source).or_insert_with(|| {
                            added.push((source, position.to_array()));
                            positions.len() as u32 + added.len() as u32 - 1
                        });
                        out.push(index);
                    }
                }
                let (_, length) = long_axis(added[first..].iter().map(|(_, p)| Vec3::from_array(*p)));
                let width = island.area * growth / length.max(1e-12);
                let ends = 0.5 * island.length * (scale - 1.0);
                grown.push(((width / loose_pixels(width / length.max(1e-12))).max(ends), island.area));
            }
        }
    }
    if added.is_empty() {
        return None;
    }
    grown.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = grown.iter().map(|(_, area)| area).sum::<f32>() * 0.5;
    let mut below = 0.0;
    let typical = grown.iter().find(|(_, area)| {
        below += area;
        below >= half
    });
    let worst = grown.last().map_or(0.0, |(error, _)| *error);
    let error = typical.map_or(worst, |(error, _)| *error).max(worst / LOOSE_OUTLIER);
    let error = if solid { error.max(hole) } else { error };
    // Twigs do not grow, or from afar a crown would be full of brown sausages: they go
    // when they are thinner than a pixel.
    for (place, _) in twigs.into_iter().rev().filter(|(_, width)| *width <= error) {
        out.drain(place);
    }
    Some((out, added, error))
}

/// What is missed of a piece that goes: a gap as wide as the piece. One thinner than a
/// pixel is not seen, however long. What is flat covers something, and its neighbour may go
/// in the next level: it counts for twice its width, a gap of half a pixel. (Only closed
/// pieces come here: [`drop_thinnest`], and [`lost_pieces`] of solid things.)
fn hole(island: &Island) -> f32 {
    if island.covers { 2.0 * island.width } else { island.width }
}

/// The area of the convex outline of points in a plane.
fn outline_area(mut points: Vec<(f32, f32)>) -> f32 {
    points.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    points.dedup();
    if points.len() < 3 {
        return 0.0;
    }
    let turn = |o: (f32, f32), a: (f32, f32), b: (f32, f32)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let mut hull: Vec<(f32, f32)> = Vec::with_capacity(points.len() * 2);
    for half in 0..2 {
        let start = hull.len();
        let side: Box<dyn Iterator<Item = &(f32, f32)>> = if half == 0 { Box::new(points.iter()) } else { Box::new(points.iter().rev()) };
        for &point in side {
            while hull.len() >= start + 2 && turn(hull[hull.len() - 2], hull[hull.len() - 1], point) <= 0.0 {
                hull.pop();
            }
            hull.push(point);
        }
        hull.pop();
    }
    0.5 * (0..hull.len()).map(|i| hull[i].0 * hull[(i + 1) % hull.len()].1 - hull[(i + 1) % hull.len()].0 * hull[i].1).sum::<f32>().abs()
}

/// What a simplification did to the pieces of a group that cover something.
struct Lost {
    /// The gap that each piece leaves: 0 where it is whole, twice the width of what is missing
    /// at its edge where it is worn, and its [`hole`] where it is gone. Collapsing along the
    /// plane of a piece moves no surface, and is no error for the simplification.
    gaps: Vec<f32>,
    /// The width of the thinnest one that is not whole.
    thinnest: f32,
    /// Some closed piece is not there at all.
    gone: bool,
    /// The piece of every triangle of `before` and of every vertex.
    of_triangle: Vec<u32>,
    of_vertex: Vec<u32>,
}

impl Lost {
    /// The largest gap.
    fn error(&self) -> f32 {
        self.gaps.iter().copied().fold(0.0, f32::max)
    }

    /// `after` with the pieces that leave more than `most` as they are in `before`, and the
    /// largest gap of the others.
    fn put_back(&self, before: &[u32], after: &[u32], most: f32) -> (Vec<u32>, f32) {
        let ruined = |piece: u32| self.gaps[piece as usize] > most;
        let stays = after.chunks_exact(3).filter(|triangle| !ruined(self.of_vertex[triangle[0] as usize]));
        let back = before.chunks_exact(3).zip(&self.of_triangle).filter(|(_, piece)| ruined(**piece)).map(|(triangle, _)| triangle);
        (stays.chain(back).flatten().copied().collect(), self.gaps.iter().copied().filter(|gap| *gap <= most).fold(0.0, f32::max))
    }
}

/// The pieces of `before` that cover something and are not whole in `after` any more: gone,
/// shorter, or covering less (a square cut down to one of its triangles is half a hole; the
/// surface is no measure, because a box pressed flat has half of it and covers the same).
/// Each of their two faces counts by itself: a slab left with the lower one has the same
/// outline and is a hole from above, where that face is seen from behind and not drawn.
/// `after` uses the vertices of `before`.
fn lost_pieces(before: &[u32], after: &[u32], positions: &[[f32; 3]], locks: &[bool]) -> Lost {
    let (of_triangle, count) = islands(before, positions);
    if count < 2 {
        return Lost { gaps: vec![0.0; count], thinnest: 0.0, gone: false, of_triangle, of_vertex: vec![0; positions.len()] };
    }
    let all = island_shapes(before, positions, locks, &of_triangle, count);
    let mut of_vertex = vec![u32::MAX; positions.len()];
    for (triangle, &island) in before.chunks_exact(3).zip(&of_triangle) {
        for &vertex in triangle {
            of_vertex[vertex as usize] = island;
        }
    }
    // Every piece seen from its flat side, before and after.
    let flat = |island: usize, vertex: u32| {
        let point = Vec3::from_array(positions[vertex as usize]);
        (point.dot(all[island].axis), point.dot(all[island].across))
    };
    // Which way a triangle looks, 0 or 1; those on the edge of the piece are of neither face.
    let face = |island: usize, triangle: &[u32]| {
        let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(positions[triangle[k] as usize]));
        let normal = (b - a).cross(c - a);
        let facing = normal.dot(all[island].axis.cross(all[island].across));
        (facing.abs() > 0.5 * normal.length()).then_some((facing > 0.0) as usize)
    };
    let mut was: Vec<[Vec<(f32, f32)>; 2]> = vec![Default::default(); count];
    let mut is: Vec<[Vec<(f32, f32)>; 2]> = vec![Default::default(); count];
    for (triangle, &island) in before.chunks_exact(3).zip(&of_triangle) {
        if let Some(face) = face(island as usize, triangle) {
            was[island as usize][face].extend(triangle.iter().map(|&vertex| flat(island as usize, vertex)));
        }
    }
    for triangle in after.chunks_exact(3) {
        let island = of_vertex[triangle[0] as usize] as usize;
        if let Some(face) = face(island, triangle) {
            is[island][face].extend(triangle.iter().map(|&vertex| flat(island, vertex)));
        }
    }
    // Branches are not counted: leaves hide most of them, and a wood that kept every twig
    // until it was thinner than a pixel had twice the triangles.
    let long = |points: &[(f32, f32)]| {
        let (low, high) = points.iter().fold((f32::MAX, f32::MIN), |(low, high), point| (low.min(point.0), high.max(point.0)));
        (high - low).max(0.0)
    };
    let gaps = (0..count).map(|i| {
        let whole = hole(&all[i]);
        let gap = |was: &Vec<(f32, f32)>, is: &Vec<(f32, f32)>| {
            let covered = outline_area(was.clone());
            // The other face of a sheet, or a splinter of it.
            if covered <= 0.1 * all[i].area {
                return 0.0;
            }
            let (length, left) = (long(was), long(is));
            let worn = (length - left).max((covered - outline_area(is.clone())) / length.max(1e-12));
            if is.is_empty() { whole } else { (2.0 * worn).clamp(0.0, whole) }
        };
        if all[i].covers { was[i].iter().zip(&is[i]).map(|(was, is)| gap(was, is)).fold(0.0, f32::max) } else { 0.0 }
    });
    let gaps: Vec<f32> = gaps.collect();
    let thinnest = all.iter().zip(&gaps).filter(|(_, gap)| **gap > 0.0).map(|(piece, _)| piece.width).reduce(f32::min).unwrap_or(0.0);
    let gone = (0..count).any(|i| all[i].covers && all[i].round && is[i].iter().all(Vec::is_empty) && was[i].iter().any(|face| !face.is_empty()));
    Lost { gaps, thinnest, gone, of_triangle, of_vertex }
}

/// Fewer closed pieces: the thinnest go, and the others stay as they are. Leaves hide most
/// twigs, and what is thinner than a pixel is not missed: the error is the width of the
/// widest one that goes, as it is seen ([`island_shapes`]: the rows of shingles of a roof
/// counted for a third of their width, and went when they were three pixels wide).
fn drop_thinnest(indices: &[u32], all: &[Island], mut free: Vec<usize>) -> Option<(Vec<u32>, Vec<(u32, [f32; 3])>, f32)> {
    let size = |i: usize| hole(&all[i]);
    free.sort_by(|&a, &b| size(a).total_cmp(&size(b)).then(a.cmp(&b)));
    let wanted = (indices.len() / 3) as f32 * LOOSE_THINNING;
    let (mut seen, mut error) = (0usize, 0.0f32);
    let mut goes = vec![false; all.len()];
    for &i in &free {
        if seen as f32 >= wanted {
            break;
        }
        seen += all[i].triangles.len();
        error = size(i);
        goes[i] = true;
    }
    if seen == 0 || seen * 3 >= indices.len() {
        return None;
    }
    let stays = all.iter().zip(goes).filter(|(_, goes)| !goes).flat_map(|(island, _)| &island.triangles);
    let out = stays.flat_map(|&t| indices[t as usize * 3..t as usize * 3 + 3].iter().copied()).collect();
    Some((out, Vec::new(), error))
}

/// Pixels across a piece when its level comes in, by its width over its length.
fn loose_pixels(aspect: f32) -> f32 {
    let leaf = (aspect - NEEDLE_TO_LEAF.start) / (NEEDLE_TO_LEAF.end - NEEDLE_TO_LEAF.start);
    NEEDLE_PIXELS + (LEAF_PIXELS - NEEDLE_PIXELS) * leaf.clamp(0.0, 1.0)
}

/// How wide the triangles are, seen from the front: the height over the longest side,
/// each triangle counting as much as its area.
fn triangle_width(indices: &[u32], positions: &[[f32; 3]]) -> f32 {
    let (mut total, mut area) = (0.0f32, 0.0f32);
    for t in indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(positions[i as usize]));
        let twice = (b - a).cross(c - a).length();
        total += twice * twice / a.distance(b).max(b.distance(c)).max(c.distance(a)).max(1e-12);
        area += twice;
    }
    total / area.max(1e-12)
}

/// Mean length of the edges of `indices` (each edge counted once per triangle).
fn mean_edge(indices: &[u32], positions: &[[f32; 3]]) -> f32 {
    let mut total = 0.0;
    for t in indices.chunks_exact(3) {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            total += Vec3::from(positions[a as usize]).distance(Vec3::from(positions[b as usize]));
        }
    }
    total / indices.len().max(1) as f32
}

/// Weight of the attributes in the simplification, relative to the position.
const NORMAL_WEIGHT: f32 = 0.5;
const UV_WEIGHT: f32 = 0.1;
const COLOR_WEIGHT: f32 = 0.25;

/// Merges a group, simplifies it to half the triangles with the border locked
/// and splits it again. `None` if it did not shrink enough.
fn reduce_group(
    mesh: &SourceMesh,
    dag: &Dag,
    children: &[u32],
    locked: &[bool],
    remap: &[u32],
) -> Option<Reduced> {
    // Local vertices of the group: meshoptimizer allocates by number of vertices,
    // and on a mesh of millions of vertices doing it for every group would cost too much.
    let mut global: Vec<u32> = Vec::new();
    let mut local_of: HashMap<u32, u32> = HashMap::new();
    let mut indices = Vec::new();
    for &c in children {
        for &i in &dag.clusters[c as usize].indices {
            let local = *local_of.entry(i).or_insert_with(|| {
                global.push(i);
                global.len() as u32 - 1
            });
            indices.push(local);
        }
    }
    let triangles = indices.len() / 3;
    let positions: Vec<[f32; 3]> = global.iter().map(|&i| mesh.positions[i as usize]).collect();
    // Normal and UV; per-vertex colors only if the mesh has them.
    let stride = if mesh.colors.is_empty() { 5 } else { 9 };
    let mut attributes = Vec::with_capacity(global.len() * stride);
    for &i in &global {
        let n = mesh.normals.get(i as usize).copied().unwrap_or_default();
        let uv = mesh.uvs.get(i as usize).copied().unwrap_or_default();
        attributes.extend_from_slice(&[n[0], n[1], n[2], uv[0], uv[1]]);
        if let Some(c) = mesh.colors.get(i as usize) {
            attributes.extend_from_slice(c);
        }
    }
    let weights = [
        NORMAL_WEIGHT,
        NORMAL_WEIGHT,
        NORMAL_WEIGHT,
        UV_WEIGHT,
        UV_WEIGHT,
        COLOR_WEIGHT,
        COLOR_WEIGHT,
        COLOR_WEIGHT,
        COLOR_WEIGHT,
    ];
    let weights = &weights[..stride];
    // The same with the shape alone to decide: normals and UVs only break the ties.
    let faint: Vec<f32> = weights.iter().map(|weight| weight * 0.05).collect();
    let locks: Vec<bool> = global.iter().map(|&i| locked[remap[i as usize] as usize]).collect();

    let target = (triangles / 2) * 3;
    // Loose pieces: pruning the small ones, or collapsing a whole piece because it
    // is the cheapest edge around, is what makes foliage vanish. Their edges
    // collapse only while the piece keeps its shape (an error well under its
    // width); past that, `thin_islands` takes over.
    let width = loose_width(&indices, &positions);
    let loose = width.is_some();
    let limit = |part: f32| width.map_or(f32::MAX, |width| width * part);
    let simplify = |options: SimplifyOptions, weights: &[f32], limit: f32| {
        let mut error = 0.0f32;
        let result = meshopt::simplify_with_attributes_and_locks(
            &indices,
            &adapter(&positions),
            &attributes,
            weights,
            stride * 4,
            &locks,
            target,
            limit,
            options,
            Some(&mut error),
        );
        (result, error)
    };
    let stalled = |s: &Vec<u32>| s.is_empty() || s.len() / 3 > (triangles as f32 * STALL_RATIO) as usize;
    let (mut simplified, mut simplify_error) = if loose {
        let (by_look, error) = simplify(SimplifyOptions::ErrorAbsolute, weights, limit(0.25));
        // With the shape alone when normals and seams stop it: a maple kept a dozen
        // triangles in each of its leaves until a leaf was as large as a pixel.
        if stalled(&by_look) {
            let (by_shape, moved) = simplify(SimplifyOptions::ErrorAbsolute | SimplifyOptions::Permissive, &faint, limit(0.4));
            if by_shape.len() < by_look.len() && !by_shape.is_empty() { (by_shape, moved) } else { (by_look, error) }
        } else {
            (by_look, error)
        }
    } else {
        let options = SimplifyOptions::ErrorAbsolute | SimplifyOptions::Prune;
        let (by_look, error) = simplify(options, weights, f32::MAX);
        // The error of a normal is measured in lengths too, and on a thin branch it is as
        // long as the branch: a pine kept its bark whole until it was half a kilometre
        // away. Once the triangles are narrower than a pixel nobody sees where a normal
        // points or where a picture has its seam, and only how far the surface moves
        // counts. The seams alone would stop a branch at eight triangles a joint.
        let narrow = triangle_width(&indices, &positions);
        if error > narrow || stalled(&by_look) {
            let (by_shape, moved) = simplify(options | SimplifyOptions::Permissive, &faint, f32::MAX);
            let moved = moved.max(narrow);
            let better = if stalled(&by_look) { by_shape.len() < by_look.len() } else { moved < error };
            if better && !by_shape.is_empty() { (by_shape, moved) } else { (by_look, error) }
        } else {
            (by_look, error)
        }
    };
    if simplified.is_empty() {
        // Pruning removed everything: without pruning the group stays visible.
        (simplified, simplify_error) = simplify(SimplifyOptions::ErrorAbsolute, weights, limit(0.25));
    }
    // Whole pieces that went. Collapsing a flat piece along its own plane moves no surface,
    // so it costs nothing by the measure of the simplification, and leaves a hole as large
    // as the piece: the shingles of a roof went with an error of two centimetres.
    if mesh.solid && !loose {
        let lost = lost_pieces(&indices, &simplified, &positions, &locks);
        if lost.error() > simplify_error {
            // What can be done inside the pieces comes first, with those it ruins put back as
            // they were; with the shape alone to decide where normals and seams stop it (as
            // above, its triangles are then narrower than a pixel).
            let inside = |options: SimplifyOptions, weights: &[f32], at_least: f32| {
                let most = lost.thinnest * 0.25;
                let (inside, error) = simplify(options | SimplifyOptions::ErrorAbsolute, weights, most);
                let (whole, gap) = lost_pieces(&indices, &inside, &positions, &locks).put_back(&indices, &inside, most);
                (whole, error.max(gap).max(at_least))
            };
            let (mut whole, mut error) = inside(SimplifyOptions::empty(), weights, 0.0);
            if stalled(&whole) {
                (whole, error) = inside(SimplifyOptions::Permissive, &faint, triangle_width(&indices, &positions));
            }
            if !stalled(&whole) && error < lost.error() {
                (simplified, simplify_error) = (whole, error);
            } else {
                simplify_error = lost.error();
            }
        }
    }
    let mut added: Vec<NewVertex> = Vec::new();
    let mut positions = positions;
    // Fewer pieces, larger: when the pieces are already as simple as they get (a
    // triangle or two each), and when it costs less than what simplification did. A
    // branch that is pruned counts as an error as long as the branch, however thin.
    if stalled(&simplified) || !loose {
        if let Some((thinned, new, error)) = thin_islands(&indices, &positions, &locks, mesh.solid) {
            if !stalled(&thinned) && (stalled(&simplified) || error < simplify_error) {
                for (source, position) in new {
                    let source = global[source as usize] as usize;
                    added.push(NewVertex {
                        position,
                        normal: mesh.normals.get(source).copied().unwrap_or([0.0, 0.0, 1.0]),
                        uv: mesh.uvs.get(source).copied().unwrap_or_default(),
                        color: mesh.colors.get(source).copied().unwrap_or([1.0; 4]),
                    });
                    positions.push(position);
                }
                simplified = thinned;
                simplify_error = error;
            }
        }
    }
    if stalled(&simplified) {
        // Fallback (spec §3.3, "the builder must terminate"): simplification
        // by vertex clustering, which does not preserve the topology but
        // reaches the target even with many small closed pieces. The
        // locked vertices stay where they are. The error is relative
        // to the extent: we report it in mesh units.
        let mut relative = 0.0f32;
        let sloppy = meshopt::simplify_sloppy_with_locks(
            &indices,
            &adapter(&positions),
            &locks,
            target,
            1.0,
            Some(&mut relative),
        );
        if stalled(&sloppy) {
            return None;
        }
        simplified = sloppy;
        simplify_error = relative * meshopt::simplify_scale(&adapter(&positions));
    }

    // Whatever way was taken, the pieces that are not there any more are its error: the
    // fallback knows nothing of pieces, and a piece can also wear away a little at a time.
    // Fewer, larger pieces (new vertices) have said their own.
    if added.is_empty() && mesh.solid {
        let lost = lost_pieces(&indices, &simplified, &positions, &locks);
        simplify_error = simplify_error.max(lost.error());
        if lost.gone {
            // Half of them went, and half of those before them in the level before: the holes
            // are next to each other, and wider by as much as there is less of the rest.
            let before = children.iter().map(|&c| dag.clusters[c as usize].lod_error).fold(0.0, f32::max);
            simplify_error = simplify_error.max(before * std::f32::consts::SQRT_2);
        }
    }

    // New vertices come after every vertex of the mesh: `build` moves them to
    // their place once the level is done.
    let added_from = mesh.positions.len() as u32;
    let first_new = global.len() as u32;
    let parents: Vec<Vec<u32>> = split_into_clusters(&simplified, &positions)
        .into_iter()
        .map(|local| {
            local.into_iter().map(|l| if l < first_new { global[l as usize] } else { added_from + (l - first_new) }).collect()
        })
        .collect();

    let child_spheres: Vec<Sphere> =
        children.iter().map(|&c| dag.clusters[c as usize].lod_sphere).collect();
    let max_child_error =
        children.iter().map(|&c| dag.clusters[c as usize].lod_error).fold(0.0f32, f32::max);
    let floor = if mesh.detail_floor > 0.0 { mesh.detail_floor * mean_edge(&simplified, &positions) } else { 0.0 };
    Some(Reduced {
        parents,
        error: simplify_error.max(floor).max(max_child_error),
        sphere: Sphere::enclosing(&child_spheres),
        simplify_error,
        added,
        added_from,
    })
}
