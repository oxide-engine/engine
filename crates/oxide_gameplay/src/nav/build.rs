//! Navmesh generation from the colliders' geometry.
//!
//! It is the first half of Recast, simplified:
//!
//! 1. **Heightfield**: for each column of the grid (side `cell_size`) the
//!    vertical intervals occupied by colliders (`spans`) are computed,
//!    with the normal of the top face. Columns are independent and
//!    are computed in parallel on the compute pool.
//! 2. **Walkable surfaces**: the top of a span is walkable if the
//!    slope is within `max_slope_degrees` and above it there is room for the agent
//!    (`agent_height`). A column can have several surfaces (bridges, floors).
//! 3. **Links**: two surfaces in neighbouring columns are linked if the
//!    height difference does not exceed `step_height`.
//! 4. **Erosion**: surfaces closer than `agent_radius` to an
//!    edge (wall, cliff) are removed, so the agent's centre can be anywhere
//!    something is left.
//! 5. **Regions and polygons**: connected components (to reject impossible
//!    paths right away) and merged quadrilaterals for the debug draw.
//!
//! The surfaces of the columns stay in the [`NavCache`]: when a
//! shape changes (for example a sculpted terrain chunk) only the
//! columns it touches or used to touch are recomputed. On huge levels the cell grows just enough
//! to stay under [`MAX_COLUMNS`].
//!
//! Everything works on a copy of the geometry ([`NavGeometry`]), so it runs
//! in a worker thread without touching the world.

use std::collections::{BinaryHeap, HashSet};

use bevy::math::Affine3A;
use bevy::prelude::*;
use bevy::tasks::{ComputeTaskPool, ParallelSlice};
use oxide_physics::Heightfield;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use super::{NavMesh, NavMeshSettings, NavPolygon, NO_LINK};

/// A shape of the geometry, already in world space.
#[derive(Clone, Debug)]
pub enum NavShape {
    Box { center: Vec3, rotation: Quat, half: Vec3 },
    Sphere { center: Vec3, radius: f32 },
    /// Segment `a`-`b` with radius.
    Capsule { a: Vec3, b: Vec3, radius: f32 },
    /// A cylinder along its local Z.
    Cylinder { center: Vec3, rotation: Quat, half_height: f32, radius: f32 },
    /// Triangles (mesh), in world space.
    Triangles(Vec<[Vec3; 3]>),
    /// A piece of terrain. Below it is solid: you cannot walk into it.
    Heightfield { field: Arc<Heightfield>, world_from_local: Affine3A, local_from_world: Affine3A, aabb: (Vec3, Vec3) },
}

/// Columns of the navmesh, at most: 2048×2048 metres become one-metre cells.
pub const MAX_COLUMNS: f32 = 4.2e6;

impl NavShape {
    /// A height field in the world. `None` if it is tilted: the vertical would not
    /// meet it at a single point.
    pub fn heightfield(field: Arc<Heightfield>, world_from_local: Affine3A) -> Option<Self> {
        let up = world_from_local.transform_vector3(Vec3::Z);
        if up.xy().length() > 1e-3 * up.length() || up.z <= 0.0 {
            return None;
        }
        let (low, high) = field.heights.iter().fold((f32::MAX, f32::MIN), |(a, b), &h| (a.min(h), b.max(h)));
        let half = field.extent * 0.5;
        let corners = [Vec3::new(-half.x, -half.y, low), Vec3::new(half.x, half.y, high)];
        let points = (0..8).map(|i| {
            let pick = |axis: usize| corners[(i >> axis) & 1][axis];
            world_from_local.transform_point3(Vec3::new(pick(0), pick(1), pick(2)))
        });
        let aabb = points.fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(p), hi.max(p)));
        Some(Self::Heightfield { field, world_from_local, local_from_world: world_from_local.inverse(), aabb })
    }

    /// Changes when the shape changes.
    fn fingerprint(&self) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        let mut put = |values: &[f32]| values.iter().for_each(|v| v.to_bits().hash(&mut hasher));
        match self {
            NavShape::Box { center, rotation, half } => {
                put(&[1.0]);
                put(&center.to_array());
                put(&rotation.to_array());
                put(&half.to_array());
            }
            NavShape::Sphere { center, radius } => {
                put(&[2.0, *radius]);
                put(&center.to_array());
            }
            NavShape::Capsule { a, b, radius } => {
                put(&[3.0, *radius]);
                put(&a.to_array());
                put(&b.to_array());
            }
            NavShape::Cylinder { center, rotation, half_height, radius } => {
                put(&[4.0, *half_height, *radius]);
                put(&center.to_array());
                put(&rotation.to_array());
            }
            NavShape::Triangles(triangles) => {
                put(&[5.0]);
                triangles.iter().flatten().for_each(|p| put(&p.to_array()));
            }
            NavShape::Heightfield { field, world_from_local, .. } => {
                put(&[6.0]);
                put(&field.heights);
                put(&world_from_local.to_cols_array());
            }
        }
        hasher.finish()
    }

    /// Bounding box in the world.
    pub fn aabb(&self) -> (Vec3, Vec3) {
        match self {
            NavShape::Box { center, rotation, half } => {
                // Projection of the rotated axes: |R| * half.
                let m = Mat3::from_quat(*rotation);
                let extent = m.x_axis.abs() * half.x + m.y_axis.abs() * half.y + m.z_axis.abs() * half.z;
                (*center - extent, *center + extent)
            }
            NavShape::Sphere { center, radius } => (*center - Vec3::splat(*radius), *center + Vec3::splat(*radius)),
            NavShape::Capsule { a, b, radius } => (a.min(*b) - Vec3::splat(*radius), a.max(*b) + Vec3::splat(*radius)),
            NavShape::Cylinder { center, rotation, half_height, radius } => {
                let axis = *rotation * Vec3::Z * *half_height;
                let r = Vec3::splat(*radius);
                ((*center - axis).min(*center + axis) - r, (*center - axis).max(*center + axis) + r)
            }
            NavShape::Heightfield { aabb, .. } => *aabb,
            NavShape::Triangles(triangles) => triangles.iter().flatten().fold(
                (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
                |(lo, hi), p| (lo.min(*p), hi.max(*p)),
            ),
        }
    }

    /// Signed distance from the surface (negative inside), for convex
    /// shapes without a direct formula.
    fn sdf(&self, p: Vec3) -> f32 {
        match self {
            NavShape::Capsule { a, b, radius } => {
                let ab = *b - *a;
                let t = if ab.length_squared() > 0.0 { ((p - *a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
                p.distance(*a + ab * t) - radius
            }
            NavShape::Cylinder { center, rotation, half_height, radius } => {
                let local = rotation.inverse() * (p - *center);
                let d = Vec2::new(local.xy().length() - radius, local.z.abs() - half_height);
                d.max_element().min(0.0) + d.max(Vec2::ZERO).length()
            }
            _ => f32::MAX,
        }
    }
}

/// A span: vertical interval occupied, with the normal of the top.
#[derive(Clone, Copy, Debug)]
struct Span {
    bottom: f32,
    top: f32,
    normal: Vec3,
}

/// The geometry the navmesh is generated from (a copy, without ECS).
#[derive(Clone, Debug, Default)]
pub struct NavGeometry {
    pub shapes: Vec<NavShape>,
}

impl NavGeometry {
    pub fn aabb(&self) -> Option<(Vec3, Vec3)> {
        self.shapes.iter().map(NavShape::aabb).reduce(|(a0, a1), (b0, b1)| (a0.min(b0), a1.max(b1)))
    }
}

/// Which shapes and triangles touch each cell of a coarse grid.
struct Buckets {
    origin: Vec2,
    size: f32,
    width: usize,
    height: usize,
    triangles: Vec<Vec<(u32, u32)>>,
    shapes: Vec<Vec<u32>>,
}

impl Buckets {
    fn new(geometry: &NavGeometry, origin: Vec2, extent: Vec2, size: f32) -> Self {
        let width = ((extent.x / size).ceil() as usize).max(1);
        let height = ((extent.y / size).ceil() as usize).max(1);
        let mut triangles = vec![Vec::new(); width * height];
        let mut shapes = vec![Vec::new(); width * height];
        let cells = |lo: Vec2, hi: Vec2| {
            let at = |v: f32, origin: f32, count: usize| (((v - origin) / size).floor().max(0.0) as usize).min(count - 1);
            let (x0, x1) = (at(lo.x, origin.x, width), at(hi.x, origin.x, width));
            let (y0, y1) = (at(lo.y, origin.y, height), at(hi.y, origin.y, height));
            (y0..=y1).flat_map(move |y| (x0..=x1).map(move |x| y * width + x))
        };
        for (s, shape) in geometry.shapes.iter().enumerate() {
            if let NavShape::Triangles(list) = shape {
                for (t, tri) in list.iter().enumerate() {
                    let lo = tri.iter().fold(Vec2::splat(f32::MAX), |a, p| a.min(p.xy()));
                    let hi = tri.iter().fold(Vec2::splat(f32::MIN), |a, p| a.max(p.xy()));
                    for bucket in cells(lo, hi) {
                        triangles[bucket].push((s as u32, t as u32));
                    }
                }
            } else {
                let (lo, hi) = shape.aabb();
                for bucket in cells(lo.xy(), hi.xy()) {
                    shapes[bucket].push(s as u32);
                }
            }
        }
        Self { origin, size, width, height, triangles, shapes }
    }

    fn at(&self, p: Vec2) -> Option<usize> {
        let x = ((p.x - self.origin.x) / self.size).floor();
        let y = ((p.y - self.origin.y) / self.size).floor();
        let inside = x >= 0.0 && y >= 0.0 && (x as usize) < self.width && (y as usize) < self.height;
        inside.then(|| y as usize * self.width + x as usize)
    }
}

/// The spans of a shape along the vertical through `(x, y)`.
fn shape_spans(shape: &NavShape, x: f32, y: f32, z_range: (f32, f32), out: &mut Vec<Span>) {
    match shape {
        NavShape::Box { center, rotation, half } => {
            // Vertical line in the box's local space: slab method.
            let inv = rotation.inverse();
            let origin = inv * (Vec3::new(x, y, 0.0) - *center);
            let dir = inv * Vec3::Z;
            let (mut t0, mut t1) = (f32::MIN, f32::MAX);
            let mut exit_axis = 2;
            let mut exit_sign = 1.0;
            for axis in 0..3 {
                let (o, d, h) = (origin[axis], dir[axis], half[axis]);
                if d.abs() < 1e-6 {
                    if o.abs() > h {
                        return;
                    }
                    continue;
                }
                let (a, b) = ((-h - o) / d, (h - o) / d);
                let (near, far) = if a < b { (a, b) } else { (b, a) };
                t0 = t0.max(near);
                if far < t1 {
                    t1 = far;
                    exit_axis = axis;
                    // The face it exits from going up.
                    exit_sign = if b > a { 1.0 } else { -1.0 };
                }
            }
            if t0 <= t1 {
                let mut normal = Vec3::ZERO;
                normal[exit_axis] = exit_sign;
                out.push(Span { bottom: t0, top: t1, normal: (*rotation * normal).normalize() });
            }
        }
        NavShape::Sphere { center, radius } => {
            let d2 = (x - center.x).powi(2) + (y - center.y).powi(2);
            if d2 < radius * radius {
                let h = (radius * radius - d2).sqrt();
                let normal = Vec3::new(x - center.x, y - center.y, h).normalize();
                out.push(Span { bottom: center.z - h, top: center.z + h, normal });
            }
        }
        NavShape::Capsule { .. } | NavShape::Cylinder { .. } => {
            // Convex shapes: the signed distance along the vertical is
            // convex, so it has a single minimum. The minimum is searched (ternary)
            // and then the two zeros (bisection).
            let (lo, hi) = shape.aabb();
            if x < lo.x || x > hi.x || y < lo.y || y > hi.y {
                return;
            }
            let f = |z: f32| shape.sdf(Vec3::new(x, y, z));
            let (mut a, mut b) = (lo.z.max(z_range.0), hi.z.min(z_range.1));
            if a > b {
                return;
            }
            for _ in 0..40 {
                let m1 = a + (b - a) / 3.0;
                let m2 = b - (b - a) / 3.0;
                if f(m1) < f(m2) { b = m2 } else { a = m1 }
            }
            let zmin = (a + b) / 2.0;
            if f(zmin) > 0.0 {
                return;
            }
            let root = |mut inside: f32, mut outside: f32| {
                for _ in 0..30 {
                    let m = (inside + outside) / 2.0;
                    if f(m) <= 0.0 { inside = m } else { outside = m }
                }
                inside
            };
            let top = root(zmin, hi.z + 1e-3);
            let bottom = root(zmin, lo.z - 1e-3);
            let e = 1e-3;
            let p = Vec3::new(x, y, top);
            let grad = Vec3::new(
                shape.sdf(p + Vec3::X * e) - shape.sdf(p - Vec3::X * e),
                shape.sdf(p + Vec3::Y * e) - shape.sdf(p - Vec3::Y * e),
                shape.sdf(p + Vec3::Z * e) - shape.sdf(p - Vec3::Z * e),
            );
            out.push(Span { bottom, top, normal: grad.normalize_or(Vec3::Z) });
        }
        NavShape::Heightfield { field, world_from_local, local_from_world, aabb } => {
            let local = local_from_world.transform_point3(Vec3::new(x, y, 0.0));
            if let Some((height, normal)) = field.sample(local.xy()) {
                let top = world_from_local.transform_point3(Vec3::new(local.x, local.y, height)).z;
                // The normal is transformed with the inverse transpose.
                let normal = local_from_world.matrix3.transpose() * Vec3A::from(normal);
                out.push(Span { bottom: aabb.0.z - 1.0, top, normal: Vec3::from(normal).normalize_or(Vec3::Z) });
            }
        }
        NavShape::Triangles(_) => {}
    }
}

/// Intersection of the vertical through `p` with a triangle: (height, normal).
fn triangle_hit(tri: &[Vec3; 3], p: Vec2) -> Option<(f32, Vec3)> {
    let [a, b, c] = *tri;
    let (a2, b2, c2) = (a.xy(), b.xy(), c.xy());
    let denom = (b2 - a2).perp_dot(c2 - a2);
    if denom.abs() < 1e-9 {
        return None; // vertical triangle
    }
    let u = (p - a2).perp_dot(c2 - a2) / denom;
    let v = (b2 - a2).perp_dot(p - a2) / denom;
    if u < -1e-5 || v < -1e-5 || u + v > 1.0 + 1e-5 {
        return None;
    }
    let z = a.z + u * (b.z - a.z) + v * (c.z - a.z);
    let normal = (b - a).cross(c - a).normalize_or(Vec3::Z);
    Some((z, normal))
}

/// The spans of a mesh along a vertical, from its hits. Between a face that looks
/// down and the one above it that looks up there is matter: nobody walks inside
/// a wall. A face on its own is a thin surface, as thick as a cell.
fn mesh_spans(hits: &mut [(f32, Vec3)], thickness: f32, spans: &mut Vec<Span>) {
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    // The two sides of a sheet are at the same height: the lower one comes first,
    // or the sheet would open a solid that ends at the next floor.
    for i in 1..hits.len() {
        if hits[i - 1].1.z > 0.0 && hits[i].1.z < 0.0 && hits[i].0 - hits[i - 1].0 < 1e-3 {
            hits.swap(i - 1, i);
        }
    }
    let (mut depth, mut bottom) = (0, 0.0);
    for &(z, normal) in hits.iter() {
        // Alone until something closes it.
        spans.push(Span { bottom: z - thickness, top: z, normal });
        if normal.z < 0.0 {
            if depth == 0 {
                bottom = z;
            }
            depth += 1;
        } else if depth > 0 {
            depth -= 1;
            if depth == 0 {
                spans.push(Span { bottom, top: z, normal });
            }
        }
    }
}

/// The navmesh grid: origin and size in cells.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Grid {
    pub origin: Vec2,
    pub width: usize,
    pub depth: usize,
    pub cell: f32,
}

/// The surfaces of a row of columns.
#[derive(Clone, Default)]
struct Row {
    counts: Vec<u8>,
    heights: Vec<f32>,
}

/// What one generation leaves to the next.
#[derive(Default)]
pub struct NavCache {
    key: Option<(Grid, NavMeshSettings)>,
    /// Footprint and bounds of the shapes.
    shapes: Vec<(u64, (Vec3, Vec3))>,
    rows: Vec<Row>,
    /// Columns recomputed in the last generation.
    pub recomputed: usize,
}

/// Generates the navmesh from scratch. It can run on any thread; it uses Bevy's
/// compute pool for the columns.
pub fn build(geometry: &NavGeometry, settings: &NavMeshSettings) -> NavMesh {
    build_cached(geometry, settings, &mut NavCache::default())
}

/// Generates the navmesh recomputing only the columns touched by what has
/// changed since the generation that filled `cache`.
pub fn build_cached(geometry: &NavGeometry, settings: &NavMeshSettings, cache: &mut NavCache) -> NavMesh {
    let started = oxide_platform::time::Instant::now();
    let (lo, hi) = if settings.auto_bounds {
        match geometry.aabb() {
            Some(bounds) => bounds,
            None => return NavMesh::empty(settings.clone()),
        }
    } else {
        (settings.bounds_min, settings.bounds_max)
    };
    let origin = lo.xy();
    let wanted = settings.cell_size.max(0.02);
    let extent = (hi.xy() - lo.xy()).max(Vec2::splat(wanted));
    let cell = wanted.max((extent.x * extent.y / MAX_COLUMNS).sqrt());
    let grid = Grid {
        origin,
        width: (extent.x / cell).ceil() as usize,
        depth: (extent.y / cell).ceil() as usize,
        cell,
    };
    let z_range = (lo.z - 1.0, hi.z + settings.agent_height + 1.0);
    let buckets = Buckets::new(geometry, origin, extent, cell * 8.0);
    let max_slope_cos = settings.max_slope_degrees.to_radians().cos();

    // What changed: the new or vanished shapes, with their footprint.
    let shapes: Vec<_> = geometry.shapes.iter().map(|shape| (shape.fingerprint(), shape.aabb())).collect();
    let reuse = cache.key.as_ref().is_some_and(|(g, s)| *g == grid && *s == *settings);
    let dirty: Vec<(Vec3, Vec3)> = if reuse {
        let old: HashSet<u64> = cache.shapes.iter().map(|s| s.0).collect();
        let new: HashSet<u64> = shapes.iter().map(|s| s.0).collect();
        let gone = cache.shapes.iter().filter(|s| !new.contains(&s.0));
        shapes.iter().filter(|s| !old.contains(&s.0)).chain(gone).map(|s| s.1).collect()
    } else {
        Vec::new()
    };

    // 1-2. Walkable surfaces per column, one row of columns at a time.
    let rows: Vec<usize> = (0..grid.depth).collect();
    let pool = ComputeTaskPool::get();
    let chunk = (grid.depth / (pool.thread_num().max(1) * 4)).max(1);
    let old = &cache.rows;
    let results: Vec<Vec<(Row, usize)>> = rows.par_chunk_map(pool, chunk, |_, rows| {
        let mut spans = Vec::new();
        rows.iter()
            .map(|&y| {
                let center = |x: usize| grid.origin + (Vec2::new(x as f32, y as f32) + 0.5) * cell;
                // The columns to redo in this row.
                let mut again = vec![!reuse; grid.width];
                let py = center(0).y;
                for (lo, hi) in &dirty {
                    if py < lo.y - cell || py > hi.y + cell {
                        continue;
                    }
                    let x0 = ((lo.x - grid.origin.x) / cell - 1.0).max(0.0) as usize;
                    let x1 = ((hi.x - grid.origin.x) / cell + 1.0).max(0.0) as usize;
                    again[x0.min(grid.width)..(x1 + 1).min(grid.width)].fill(true);
                }
                let redone = again.iter().filter(|a| **a).count();
                if redone == 0 {
                    return (old[y].clone(), 0);
                }
                let mut row = Row { counts: Vec::with_capacity(grid.width), heights: Vec::with_capacity(grid.width) };
                let mut from = 0;
                for (x, again) in again.into_iter().enumerate() {
                    let start = row.heights.len();
                    let kept = if reuse { old[y].counts[x] as usize } else { 0 };
                    if again {
                        column_surfaces(geometry, &buckets, center(x), z_range, settings, max_slope_cos, &mut spans, &mut row.heights);
                    } else {
                        row.heights.extend_from_slice(&old[y].heights[from..from + kept]);
                    }
                    from += kept;
                    row.counts.push((row.heights.len() - start) as u8);
                }
                (row, redone)
            })
            .collect()
    });
    let (new_rows, redone): (Vec<Row>, Vec<usize>) = results.into_iter().flatten().unzip();
    cache.recomputed = redone.into_iter().sum();
    cache.rows = new_rows;
    cache.shapes = shapes;
    cache.key = Some((grid, settings.clone()));

    let mut columns = Vec::with_capacity(grid.width * grid.depth);
    let mut heights = Vec::with_capacity(cache.rows.iter().map(|r| r.heights.len()).sum());
    let mut owners = Vec::with_capacity(heights.capacity());
    for row in &cache.rows {
        let mut first = heights.len() as u32;
        for &count in &row.counts {
            owners.extend(std::iter::repeat_n(columns.len() as u32, count as usize));
            columns.push((first, count));
            first += count as u32;
        }
        heights.extend_from_slice(&row.heights);
    }
    let mut mesh = NavMesh {
        settings: settings.clone(),
        grid: Some(grid),
        columns,
        heights,
        owners,
        links: Vec::new(),
        removed: Vec::new(),
        regions: Vec::new(),
        polygons: Vec::new(),
        build_ms: 0.0,
        generation: 0,
    };
    // 3. Links.
    mesh.links = compute_links(&mesh, pool);
    // 4. Erosion.
    erode(&mut mesh, settings.agent_radius);
    // 5. Regions and polygons.
    mesh.regions = regions(&mesh);
    mesh.polygons = polygons(&mesh);
    mesh.build_ms = started.elapsed().as_secs_f32() * 1000.0;
    mesh
}

#[allow(clippy::too_many_arguments)]
fn column_surfaces(
    geometry: &NavGeometry,
    buckets: &Buckets,
    p: Vec2,
    z_range: (f32, f32),
    settings: &NavMeshSettings,
    max_slope_cos: f32,
    spans: &mut Vec<Span>,
    surfaces: &mut Vec<f32>,
) {
    spans.clear();
    let Some(bucket) = buckets.at(p) else { return };
    for &shape in &buckets.shapes[bucket] {
        shape_spans(&geometry.shapes[shape as usize], p.x, p.y, z_range, spans);
    }
    // The triangles of a shape are together in the bucket.
    let mut hits: Vec<(f32, Vec3)> = Vec::new();
    for triangles_of_one in buckets.triangles[bucket].chunk_by(|a, b| a.0 == b.0) {
        let NavShape::Triangles(triangles) = &geometry.shapes[triangles_of_one[0].0 as usize] else { continue };
        hits.clear();
        hits.extend(triangles_of_one.iter().filter_map(|&(_, t)| triangle_hit(&triangles[t as usize], p)));
        mesh_spans(&mut hits, settings.cell_size, spans);
    }
    if spans.is_empty() {
        return;
    }
    let start = surfaces.len();
    spans.sort_by(|a, b| a.bottom.total_cmp(&b.bottom));
    // Merges the spans that touch; the normal is that of the highest top.
    let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
    for span in spans.iter() {
        match merged.last_mut() {
            Some(last) if span.bottom <= last.top + 1e-4 => {
                if span.top > last.top {
                    last.top = span.top;
                    last.normal = span.normal;
                }
            }
            _ => merged.push(*span),
        }
    }
    for (i, span) in merged.iter().enumerate() {
        let ceiling = merged.get(i + 1).map_or(f32::MAX, |next| next.bottom);
        if span.normal.z >= max_slope_cos && ceiling - span.top >= settings.agent_height && surfaces.len() - start < 255 {
            surfaces.push(span.top);
        }
    }
}

/// The 4 directions of the links: +x, +y, -x, -y.
pub(super) const DIRS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];

fn compute_links(mesh: &NavMesh, pool: &ComputeTaskPool) -> Vec<[u32; 4]> {
    let grid = mesh.grid.expect("grid present");
    // On an allowed slope two neighbouring cells differ in height by more than a step
    // when the cell is large: the limit follows the slope.
    let slope = grid.cell * mesh.settings.max_slope_degrees.clamp(0.0, 80.0).to_radians().tan();
    let step = mesh.settings.step_height.max(slope * 1.01);
    let nodes: Vec<u32> = (0..mesh.heights.len() as u32).collect();
    let chunk = (nodes.len() / (pool.thread_num().max(1) * 4)).max(256);
    nodes
        .par_chunk_map(pool, chunk, |_, nodes| {
            nodes
                .iter()
                .map(|&node| {
                    let (x, y) = mesh.node_column(node);
                    let h = mesh.heights[node as usize];
                    let mut links = [NO_LINK; 4];
                    for (d, (dx, dy)) in DIRS.iter().enumerate() {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        if nx < 0 || ny < 0 || nx as usize >= grid.width || ny as usize >= grid.depth {
                            continue;
                        }
                        // The neighbouring surface with the smallest height difference, if within the step.
                        links[d] = mesh
                            .column_nodes(nx as usize, ny as usize)
                            .filter(|&n| (mesh.heights[n as usize] - h).abs() <= step)
                            .min_by(|&a, &b| (mesh.heights[a as usize] - h).abs().total_cmp(&(mesh.heights[b as usize] - h).abs()))
                            .unwrap_or(NO_LINK);
                    }
                    links
                })
                .collect::<Vec<_>>()
        })
        .into_iter()
        .flatten()
        .collect()
}

/// Removes the nodes within `radius` of an edge, with a chamfer distance
/// (1 and √2 cells) computed from all the edge nodes together.
fn erode(mesh: &mut NavMesh, radius: f32) {
    let count = mesh.heights.len();
    if radius <= 0.0 || count == 0 {
        return;
    }
    let cell = mesh.grid.expect("grid").cell;
    #[derive(PartialEq, PartialOrd)]
    struct Item(f32, u32);
    impl Eq for Item {}
    impl Ord for Item {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            // Min heap on the distance.
            other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
        }
    }
    let mut dist = vec![f32::MAX; count];
    let mut heap = BinaryHeap::new();
    for node in 0..count {
        // Edge: a link is missing (wall, cliff or end of the grid).
        if mesh.links[node].contains(&NO_LINK) {
            dist[node] = 0.0;
            heap.push(Item(0.0, node as u32));
        }
    }
    // Distance beyond which there is no need to propagate.
    let limit = radius / cell + 1.0;
    while let Some(Item(d, node)) = heap.pop() {
        if d > dist[node as usize] || d > limit {
            continue;
        }
        let links = mesh.links[node as usize];
        for (dir, &next) in links.iter().enumerate() {
            if next == NO_LINK {
                continue;
            }
            relax(&mut dist, &mut heap, next, d + 1.0, &Item);
            // Diagonal: going through two consecutive sides.
            let side = mesh.links[next as usize][(dir + 1) % 4];
            if side != NO_LINK {
                relax(&mut dist, &mut heap, side, d + std::f32::consts::SQRT_2, &Item);
            }
        }
    }
    fn relax<T: Ord>(dist: &mut [f32], heap: &mut BinaryHeap<T>, node: u32, d: f32, item: &dyn Fn(f32, u32) -> T) {
        if d < dist[node as usize] {
            dist[node as usize] = d;
            heap.push(item(d, node));
        }
    }
    // The real edge is half a cell past the edge node's centre.
    let removed: Vec<bool> = dist.iter().map(|&d| (d + 0.5) * cell < radius).collect();
    for node in 0..count {
        if removed[node] {
            mesh.links[node] = [NO_LINK; 4];
            continue;
        }
        for link in &mut mesh.links[node] {
            if *link != NO_LINK && removed[*link as usize] {
                *link = NO_LINK;
            }
        }
    }
    mesh.removed = removed;
}

/// Connected component of each node (`NO_LINK` for removed nodes).
fn regions(mesh: &NavMesh) -> Vec<u32> {
    let mut region = vec![NO_LINK; mesh.heights.len()];
    let mut next = 0;
    let mut stack = Vec::new();
    for start in 0..mesh.heights.len() {
        if region[start] != NO_LINK || mesh.is_removed(start as u32) {
            continue;
        }
        region[start] = next;
        stack.push(start as u32);
        while let Some(node) = stack.pop() {
            for &link in &mesh.links[node as usize] {
                if link != NO_LINK && region[link as usize] == NO_LINK {
                    region[link as usize] = next;
                    stack.push(link);
                }
            }
        }
        next += 1;
    }
    region
}

/// How far a quadrilateral of the debug draw can be from the surfaces it
/// covers, in metres.
const POLYGON_TOLERANCE: f32 = 0.15;

/// Quadrilaterals for the debug draw: strips along x of linked nodes, then
/// merged along y when they cover the same columns at the same height.
fn polygons(mesh: &NavMesh) -> Vec<NavPolygon> {
    let Some(grid) = mesh.grid else { return Vec::new() };
    // (x0, x1, h0, h1) per row.
    let mut strips: Vec<Vec<(usize, usize, u32, u32)>> = vec![Vec::new(); grid.depth];
    for y in 0..grid.depth {
        for x in 0..grid.width {
            for node in mesh.column_nodes(x, y) {
                if mesh.is_removed(node) {
                    continue;
                }
                // Start of a run: no neighbour at -x linked.
                if mesh.links[node as usize][2] != NO_LINK {
                    continue;
                }
                // The run breaks into nearly straight strips: a single strip
                // between the two ends would cut hills and valleys (and the drawing
                // would show straight edges that the navmesh does not have).
                let (mut start, mut x0) = (node, x);
                let (mut end, mut x1) = (node, x);
                let (mut low, mut high) = (f32::MIN, f32::MAX);
                loop {
                    let next = mesh.links[end as usize][0];
                    if next == NO_LINK {
                        break;
                    }
                    let run = (x1 + 1 - x0) as f32;
                    let rise = mesh.heights[next as usize] - mesh.heights[start as usize];
                    let (lo, hi) = (low.max((rise - POLYGON_TOLERANCE) / run), high.min((rise + POLYGON_TOLERANCE) / run));
                    if lo > hi {
                        strips[y].push((x0, x1, start, end));
                        (start, x0, low, high) = (next, x1 + 1, f32::MIN, f32::MAX);
                    } else {
                        (low, high) = (lo, hi);
                    }
                    end = next;
                    x1 += 1;
                }
                strips[y].push((x0, x1, start, end));
            }
        }
    }
    let height = |node: u32| mesh.heights[node as usize];
    let mut out = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    for y in 0..=grid.depth {
        let row = strips.get(y).cloned().unwrap_or_default();
        let mut still_open = Vec::new();
        let mut used = vec![false; row.len()];
        for mut item in open.drain(..) {
            // The strip below continues the quadrilateral if it has the same ends
            // and their heights stay close to the line starting from the first.
            let run = (y - item.y0) as f32;
            let corridor = |side: &[f32; 2], from: u32, to: u32| {
                let rise = height(to) - height(from);
                [side[0].max((rise - POLYGON_TOLERANCE) / run), side[1].min((rise + POLYGON_TOLERANCE) / run)]
            };
            let continues = row.iter().enumerate().find_map(|(i, &(rx0, rx1, ra, rb))| {
                if used[i] || rx0 != item.x0 || rx1 != item.x1 {
                    return None;
                }
                let (left, right) = (corridor(&item.left, item.a, ra), corridor(&item.right, item.b, rb));
                (left[0] <= left[1] && right[0] <= right[1]).then_some((i, ra, rb, left, right))
            });
            match continues {
                Some((i, ra, rb, left, right)) => {
                    used[i] = true;
                    (item.last_a, item.last_b, item.left, item.right) = (ra, rb, left, right);
                    still_open.push(item);
                }
                None => out.push(quad(&grid, &item, y - 1, [height(item.a), height(item.b), height(item.last_b), height(item.last_a)])),
            }
        }
        for (i, (x0, x1, a, b)) in row.into_iter().enumerate() {
            if !used[i] {
                let any = [f32::MIN, f32::MAX];
                still_open.push(Open { x0, x1, y0: y, a, b, last_a: a, last_b: b, left: any, right: any });
            }
        }
        open = still_open;
    }
    out
}

/// A quadrilateral of the debug draw that grows along y.
struct Open {
    x0: usize,
    x1: usize,
    y0: usize,
    /// Nodes at the ends of the first strip and the last one.
    a: u32,
    b: u32,
    last_a: u32,
    last_b: u32,
    /// Slopes along y still possible for the two ends.
    left: [f32; 2],
    right: [f32; 2],
}

/// Corners in order: (x0, y0), (x1, y0), (x1, y1), (x0, y1).
fn quad(grid: &Grid, open: &Open, y1: usize, heights: [f32; 4]) -> NavPolygon {
    let lo = grid.origin + Vec2::new(open.x0 as f32, open.y0 as f32) * grid.cell;
    let hi = grid.origin + Vec2::new(open.x1 as f32 + 1.0, y1 as f32 + 1.0) * grid.cell;
    NavPolygon {
        corners: [
            Vec3::new(lo.x, lo.y, heights[0]),
            Vec3::new(hi.x, lo.y, heights[1]),
            Vec3::new(hi.x, hi.y, heights[2]),
            Vec3::new(lo.x, hi.y, heights[3]),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(x: f32, bump: f32) -> NavShape {
        let samples = UVec2::splat(17);
        let heights = (0..17 * 17).map(|i| if i == 8 * 17 + 8 { bump } else { ((i % 17) as f32 - 8.0).abs() * 0.05 }).collect();
        let field = Arc::new(Heightfield { samples, heights, extent: Vec2::splat(16.0) });
        NavShape::heightfield(field, Affine3A::from_translation(Vec3::new(x, 0.0, 0.0))).unwrap()
    }

    #[test]
    fn a_changed_chunk_recomputes_only_its_columns() {
        ComputeTaskPool::get_or_init(Default::default);
        let settings = NavMeshSettings::default();
        let wall = NavShape::Box { center: Vec3::new(4.0, 0.0, 1.0), rotation: Quat::IDENTITY, half: Vec3::new(0.2, 5.0, 2.0) };
        let first = NavGeometry { shapes: vec![chunk(0.0, 0.4), chunk(16.0, 0.4), chunk(32.0, 0.4), wall.clone()] };
        let mut cache = NavCache::default();
        let mesh = build_cached(&first, &settings, &mut cache);
        assert!(mesh.walkable_nodes() > 8000 && mesh.region_count() == 1, "{} {}", mesh.walkable_nodes(), mesh.region_count());
        let total = cache.recomputed;

        let second = NavGeometry { shapes: vec![chunk(0.0, 0.4), chunk(16.0, 0.4), chunk(32.0, 0.1), wall] };
        let updated = build_cached(&second, &settings, &mut cache);
        assert!(cache.recomputed < total / 2, "{} of {total}", cache.recomputed);
        let scratch = build(&second, &settings);
        assert_eq!((updated.heights, updated.columns, updated.links), (scratch.heights, scratch.columns, scratch.links));
    }
    #[test]
    fn polygons_follow_the_hills() {
        ComputeTaskPool::get_or_init(Default::default);
        // Waves along x and along y: one straight strip per row would cut them.
        let n = 65;
        let heights = (0..n * n).map(|i| ((i % n) as f32 * 0.15).sin() * 1.5 + ((i / n) as f32 * 0.1).cos()).collect();
        let field = Arc::new(Heightfield { samples: UVec2::splat(n as u32), heights, extent: Vec2::splat(64.0) });
        let geometry = NavGeometry { shapes: vec![NavShape::heightfield(field.clone(), Affine3A::IDENTITY).unwrap()] };
        let mesh = build(&geometry, &NavMeshSettings::default());
        assert!(!mesh.polygons.is_empty());
        let mut worst = 0.0f32;
        for polygon in &mesh.polygons {
            let [a, b, c, d] = polygon.corners;
            // The midpoints of the edges: the debug draw only draws the borders.
            for p in [(a + b) / 2.0, (b + c) / 2.0, (c + d) / 2.0, (d + a) / 2.0] {
                let Some((ground, _)) = field.sample(p.xy()) else { continue };
                worst = worst.max((p.z - ground).abs());
            }
        }
        // Tolerance plus half a cell of slope: the corners sit at the centre of the cells.
        assert!(worst < 0.4, "the drawing lifts off the terrain by {worst} m");
        assert!(mesh.polygons.len() < mesh.walkable_nodes() / 4, "{} polygons", mesh.polygons.len());
    }

    #[test]
    fn a_mesh_is_solid_between_its_faces() {
        let (up, down) = (Vec3::Z, Vec3::NEG_Z);
        let solid = |hits: &[(f32, Vec3)]| {
            let mut spans = Vec::new();
            mesh_spans(&mut hits.to_vec(), 0.25, &mut spans);
            spans.into_iter().map(|span| (span.bottom, span.top)).filter(|(bottom, top)| top - bottom > 0.3).collect::<Vec<_>>()
        };
        // A wall on a slab, whichever of the two faces at zero comes first.
        assert_eq!(solid(&[(3.0, up), (0.0, up), (0.0, down), (-0.5, down)]), [(-0.5, 3.0)]);
        // A sheet with two sides under a roof leaves the room between them free.
        assert_eq!(solid(&[(0.0, up), (0.0, down), (3.0, down), (3.5, up)]), [(3.0, 3.5)]);
        // Open surfaces.
        assert!(solid(&[(0.0, up), (4.0, up)]).is_empty() && solid(&[(0.0, up), (3.0, down)]).is_empty());
    }
}
