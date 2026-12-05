//! Generazione della navmesh dalla geometria dei collider.
//!
//! È la prima metà di Recast, semplificata:
//!
//! 1. **Heightfield**: per ogni colonna della griglia (lato `cell_size`) si
//!    calcolano gli intervalli verticali occupati dai collider (`spans`),
//!    con la normale della faccia superiore. Le colonne sono indipendenti e
//!    si calcolano in parallelo sul pool di calcolo.
//! 2. **Superfici calpestabili**: la cima di uno span è calpestabile se la
//!    pendenza è entro `max_slope_degrees` e sopra c'è spazio per l'agente
//!    (`agent_height`). Una colonna può avere più superfici (ponti, piani).
//! 3. **Collegamenti**: due superfici in colonne vicine sono collegate se il
//!    dislivello non supera `step_height`.
//! 4. **Erosione**: si tolgono le superfici più vicine di `agent_radius` a un
//!    bordo (muro, burrone), così il centro dell'agente può stare ovunque
//!    resti qualcosa.
//! 5. **Regioni e poligoni**: componenti connesse (per rifiutare subito i
//!    percorsi impossibili) e quadrilateri fusi per il debug draw.
//!
//! Le superfici delle colonne restano nella [`NavCache`]: quando cambia una
//! forma (per esempio un chunk di terreno scolpito) si ricalcolano solo le
//! colonne che tocca o toccava. Su livelli enormi la cella cresce quanto basta
//! per restare sotto [`MAX_COLUMNS`].
//!
//! Tutto lavora su una copia della geometria ([`NavGeometry`]), quindi gira
//! in un thread di lavoro senza toccare il mondo.

use std::collections::{BinaryHeap, HashSet};

use bevy::math::Affine3A;
use bevy::prelude::*;
use bevy::tasks::{ComputeTaskPool, ParallelSlice};
use oxide_physics::Heightfield;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use super::{NavMesh, NavMeshSettings, NavPolygon, NO_LINK};

/// Una forma della geometria, già nello spazio del mondo.
#[derive(Clone, Debug)]
pub enum NavShape {
    Box { center: Vec3, rotation: Quat, half: Vec3 },
    Sphere { center: Vec3, radius: f32 },
    /// Segmento `a`-`b` con raggio.
    Capsule { a: Vec3, b: Vec3, radius: f32 },
    /// Cilindro con asse Y locale.
    Cylinder { center: Vec3, rotation: Quat, half_height: f32, radius: f32 },
    /// Triangoli (mesh), nello spazio del mondo.
    Triangles(Vec<[Vec3; 3]>),
    /// Un pezzo di terreno. Sotto è pieno: non ci si cammina dentro.
    Heightfield { field: Arc<Heightfield>, world_from_local: Affine3A, local_from_world: Affine3A, aabb: (Vec3, Vec3) },
}

/// Colonne della navmesh, al massimo: 2048×2048 metri diventano celle da un metro.
pub const MAX_COLUMNS: f32 = 4.2e6;

impl NavShape {
    /// Un campo di altezze nel mondo. `None` se è inclinato: la verticale non
    /// lo incontrerebbe in un punto solo.
    pub fn heightfield(field: Arc<Heightfield>, world_from_local: Affine3A) -> Option<Self> {
        let up = world_from_local.transform_vector3(Vec3::Y);
        if up.xz().length() > 1e-3 * up.length() || up.y <= 0.0 {
            return None;
        }
        let (low, high) = field.heights.iter().fold((f32::MAX, f32::MIN), |(a, b), &h| (a.min(h), b.max(h)));
        let half = field.extent * 0.5;
        let corners = [Vec3::new(-half.x, low, -half.y), Vec3::new(half.x, high, half.y)];
        let points = (0..8).map(|i| {
            let pick = |axis: usize| corners[(i >> axis) & 1][axis];
            world_from_local.transform_point3(Vec3::new(pick(0), pick(1), pick(2)))
        });
        let aabb = points.fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(p), hi.max(p)));
        Some(Self::Heightfield { field, world_from_local, local_from_world: world_from_local.inverse(), aabb })
    }

    /// Cambia quando cambia la forma.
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

    /// Bounding box nel mondo.
    pub fn aabb(&self) -> (Vec3, Vec3) {
        match self {
            NavShape::Box { center, rotation, half } => {
                // Proiezione degli assi ruotati: |R| * half.
                let m = Mat3::from_quat(*rotation);
                let extent = m.x_axis.abs() * half.x + m.y_axis.abs() * half.y + m.z_axis.abs() * half.z;
                (*center - extent, *center + extent)
            }
            NavShape::Sphere { center, radius } => (*center - Vec3::splat(*radius), *center + Vec3::splat(*radius)),
            NavShape::Capsule { a, b, radius } => (a.min(*b) - Vec3::splat(*radius), a.max(*b) + Vec3::splat(*radius)),
            NavShape::Cylinder { center, rotation, half_height, radius } => {
                let axis = *rotation * Vec3::Y * *half_height;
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

    /// Distanza con segno dalla superficie (negativa dentro), per le forme
    /// convesse senza formula diretta.
    fn sdf(&self, p: Vec3) -> f32 {
        match self {
            NavShape::Capsule { a, b, radius } => {
                let ab = *b - *a;
                let t = if ab.length_squared() > 0.0 { ((p - *a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
                p.distance(*a + ab * t) - radius
            }
            NavShape::Cylinder { center, rotation, half_height, radius } => {
                let local = rotation.inverse() * (p - *center);
                let d = Vec2::new(Vec2::new(local.x, local.z).length() - radius, local.y.abs() - half_height);
                d.max_element().min(0.0) + d.max(Vec2::ZERO).length()
            }
            _ => f32::MAX,
        }
    }
}

/// Uno span: intervallo verticale occupato, con la normale della cima.
#[derive(Clone, Copy, Debug)]
struct Span {
    bottom: f32,
    top: f32,
    normal: Vec3,
}

/// La geometria da cui si genera la navmesh (una copia, senza ECS).
#[derive(Clone, Debug, Default)]
pub struct NavGeometry {
    pub shapes: Vec<NavShape>,
}

impl NavGeometry {
    pub fn aabb(&self) -> Option<(Vec3, Vec3)> {
        self.shapes.iter().map(NavShape::aabb).reduce(|(a0, a1), (b0, b1)| (a0.min(b0), a1.max(b1)))
    }
}

/// Quali forme e triangoli toccano ogni riquadro di una griglia grossolana.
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
            let (z0, z1) = (at(lo.y, origin.y, height), at(hi.y, origin.y, height));
            (z0..=z1).flat_map(move |z| (x0..=x1).map(move |x| z * width + x))
        };
        for (s, shape) in geometry.shapes.iter().enumerate() {
            if let NavShape::Triangles(list) = shape {
                for (t, tri) in list.iter().enumerate() {
                    let lo = tri.iter().fold(Vec2::splat(f32::MAX), |a, p| a.min(p.xz()));
                    let hi = tri.iter().fold(Vec2::splat(f32::MIN), |a, p| a.max(p.xz()));
                    for bucket in cells(lo, hi) {
                        triangles[bucket].push((s as u32, t as u32));
                    }
                }
            } else {
                let (lo, hi) = shape.aabb();
                for bucket in cells(lo.xz(), hi.xz()) {
                    shapes[bucket].push(s as u32);
                }
            }
        }
        Self { origin, size, width, height, triangles, shapes }
    }

    fn at(&self, p: Vec2) -> Option<usize> {
        let x = ((p.x - self.origin.x) / self.size).floor();
        let z = ((p.y - self.origin.y) / self.size).floor();
        let inside = x >= 0.0 && z >= 0.0 && (x as usize) < self.width && (z as usize) < self.height;
        inside.then(|| z as usize * self.width + x as usize)
    }
}

/// Gli span di una forma lungo la verticale per `(x, z)`.
fn shape_spans(shape: &NavShape, x: f32, z: f32, y_range: (f32, f32), out: &mut Vec<Span>) {
    match shape {
        NavShape::Box { center, rotation, half } => {
            // Retta verticale nello spazio locale della scatola: metodo delle lastre.
            let inv = rotation.inverse();
            let origin = inv * (Vec3::new(x, 0.0, z) - *center);
            let dir = inv * Vec3::Y;
            let (mut t0, mut t1) = (f32::MIN, f32::MAX);
            let mut exit_axis = 1;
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
                    // La faccia da cui si esce salendo.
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
            let d2 = (x - center.x).powi(2) + (z - center.z).powi(2);
            if d2 < radius * radius {
                let h = (radius * radius - d2).sqrt();
                let normal = Vec3::new(x - center.x, h, z - center.z).normalize();
                out.push(Span { bottom: center.y - h, top: center.y + h, normal });
            }
        }
        NavShape::Capsule { .. } | NavShape::Cylinder { .. } => {
            // Forme convesse: la distanza con segno lungo la verticale è
            // convessa, quindi ha un solo minimo. Si cerca il minimo (ternaria)
            // e poi i due zeri (bisezione).
            let (lo, hi) = shape.aabb();
            if x < lo.x || x > hi.x || z < lo.z || z > hi.z {
                return;
            }
            let f = |y: f32| shape.sdf(Vec3::new(x, y, z));
            let (mut a, mut b) = (lo.y.max(y_range.0), hi.y.min(y_range.1));
            if a > b {
                return;
            }
            for _ in 0..40 {
                let m1 = a + (b - a) / 3.0;
                let m2 = b - (b - a) / 3.0;
                if f(m1) < f(m2) { b = m2 } else { a = m1 }
            }
            let ymin = (a + b) / 2.0;
            if f(ymin) > 0.0 {
                return;
            }
            let root = |mut inside: f32, mut outside: f32| {
                for _ in 0..30 {
                    let m = (inside + outside) / 2.0;
                    if f(m) <= 0.0 { inside = m } else { outside = m }
                }
                inside
            };
            let top = root(ymin, hi.y + 1e-3);
            let bottom = root(ymin, lo.y - 1e-3);
            let e = 1e-3;
            let p = Vec3::new(x, top, z);
            let grad = Vec3::new(
                shape.sdf(p + Vec3::X * e) - shape.sdf(p - Vec3::X * e),
                shape.sdf(p + Vec3::Y * e) - shape.sdf(p - Vec3::Y * e),
                shape.sdf(p + Vec3::Z * e) - shape.sdf(p - Vec3::Z * e),
            );
            out.push(Span { bottom, top, normal: grad.normalize_or(Vec3::Y) });
        }
        NavShape::Heightfield { field, world_from_local, local_from_world, aabb } => {
            let local = local_from_world.transform_point3(Vec3::new(x, 0.0, z));
            if let Some((height, normal)) = field.sample(local.xz()) {
                let top = world_from_local.transform_point3(Vec3::new(local.x, height, local.z)).y;
                // La normale si trasforma con l'inversa trasposta.
                let normal = local_from_world.matrix3.transpose() * Vec3A::from(normal);
                out.push(Span { bottom: aabb.0.y - 1.0, top, normal: Vec3::from(normal).normalize_or(Vec3::Y) });
            }
        }
        NavShape::Triangles(_) => {}
    }
}

/// Intersezione della verticale per `p` con un triangolo: (altezza, normale).
fn triangle_hit(tri: &[Vec3; 3], p: Vec2) -> Option<(f32, Vec3)> {
    let [a, b, c] = *tri;
    let (a2, b2, c2) = (a.xz(), b.xz(), c.xz());
    let denom = (b2 - a2).perp_dot(c2 - a2);
    if denom.abs() < 1e-9 {
        return None; // triangolo verticale
    }
    let u = (p - a2).perp_dot(c2 - a2) / denom;
    let v = (b2 - a2).perp_dot(p - a2) / denom;
    if u < -1e-5 || v < -1e-5 || u + v > 1.0 + 1e-5 {
        return None;
    }
    let y = a.y + u * (b.y - a.y) + v * (c.y - a.y);
    let normal = (b - a).cross(c - a).normalize_or(Vec3::Y);
    Some((y, normal))
}

/// La griglia della navmesh: origine e dimensioni in celle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Grid {
    pub origin: Vec2,
    pub width: usize,
    pub depth: usize,
    pub cell: f32,
}

/// Le superfici di una riga di colonne.
#[derive(Clone, Default)]
struct Row {
    counts: Vec<u8>,
    heights: Vec<f32>,
}

/// Ciò che una generazione lascia alla successiva.
#[derive(Default)]
pub struct NavCache {
    key: Option<(Grid, NavMeshSettings)>,
    /// Impronta e ingombro delle forme.
    shapes: Vec<(u64, (Vec3, Vec3))>,
    rows: Vec<Row>,
    /// Colonne ricalcolate nell'ultima generazione.
    pub recomputed: usize,
}

/// Genera la navmesh da zero. Può girare in qualunque thread; usa il pool di
/// calcolo di Bevy per le colonne.
pub fn build(geometry: &NavGeometry, settings: &NavMeshSettings) -> NavMesh {
    build_cached(geometry, settings, &mut NavCache::default())
}

/// Genera la navmesh ricalcolando solo le colonne toccate da ciò che è
/// cambiato dalla generazione che ha riempito `cache`.
pub fn build_cached(geometry: &NavGeometry, settings: &NavMeshSettings, cache: &mut NavCache) -> NavMesh {
    let started = std::time::Instant::now();
    let (lo, hi) = if settings.auto_bounds {
        match geometry.aabb() {
            Some(bounds) => bounds,
            None => return NavMesh::empty(settings.clone()),
        }
    } else {
        (settings.bounds_min, settings.bounds_max)
    };
    let origin = lo.xz();
    let wanted = settings.cell_size.max(0.02);
    let extent = (hi.xz() - lo.xz()).max(Vec2::splat(wanted));
    let cell = wanted.max((extent.x * extent.y / MAX_COLUMNS).sqrt());
    let grid = Grid {
        origin,
        width: (extent.x / cell).ceil() as usize,
        depth: (extent.y / cell).ceil() as usize,
        cell,
    };
    let y_range = (lo.y - 1.0, hi.y + settings.agent_height + 1.0);
    let buckets = Buckets::new(geometry, origin, extent, cell * 8.0);
    let max_slope_cos = settings.max_slope_degrees.to_radians().cos();

    // Cosa è cambiato: le forme nuove o sparite, con il loro ingombro.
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

    // 1-2. Superfici calpestabili per colonna, una riga di colonne per volta.
    let rows: Vec<usize> = (0..grid.depth).collect();
    let pool = ComputeTaskPool::get();
    let chunk = (grid.depth / (pool.thread_num().max(1) * 4)).max(1);
    let old = &cache.rows;
    let results: Vec<Vec<(Row, usize)>> = rows.par_chunk_map(pool, chunk, |_, rows| {
        let mut spans = Vec::new();
        rows.iter()
            .map(|&z| {
                let center = |x: usize| grid.origin + (Vec2::new(x as f32, z as f32) + 0.5) * cell;
                // Le colonne da rifare in questa riga.
                let mut again = vec![!reuse; grid.width];
                let pz = center(0).y;
                for (lo, hi) in &dirty {
                    if pz < lo.z - cell || pz > hi.z + cell {
                        continue;
                    }
                    let x0 = ((lo.x - grid.origin.x) / cell - 1.0).max(0.0) as usize;
                    let x1 = ((hi.x - grid.origin.x) / cell + 1.0).max(0.0) as usize;
                    again[x0.min(grid.width)..(x1 + 1).min(grid.width)].fill(true);
                }
                let redone = again.iter().filter(|a| **a).count();
                if redone == 0 {
                    return (old[z].clone(), 0);
                }
                let mut row = Row { counts: Vec::with_capacity(grid.width), heights: Vec::with_capacity(grid.width) };
                let mut from = 0;
                for (x, again) in again.into_iter().enumerate() {
                    let start = row.heights.len();
                    let kept = if reuse { old[z].counts[x] as usize } else { 0 };
                    if again {
                        column_surfaces(geometry, &buckets, center(x), y_range, settings, max_slope_cos, &mut spans, &mut row.heights);
                    } else {
                        row.heights.extend_from_slice(&old[z].heights[from..from + kept]);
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
    // 3. Collegamenti.
    mesh.links = compute_links(&mesh, pool);
    // 4. Erosione.
    erode(&mut mesh, settings.agent_radius);
    // 5. Regioni e poligoni.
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
    y_range: (f32, f32),
    settings: &NavMeshSettings,
    max_slope_cos: f32,
    spans: &mut Vec<Span>,
    surfaces: &mut Vec<f32>,
) {
    spans.clear();
    let Some(bucket) = buckets.at(p) else { return };
    for &shape in &buckets.shapes[bucket] {
        shape_spans(&geometry.shapes[shape as usize], p.x, p.y, y_range, spans);
    }
    for &(s, t) in &buckets.triangles[bucket] {
        let NavShape::Triangles(triangles) = &geometry.shapes[s as usize] else { continue };
        if let Some((y, normal)) = triangle_hit(&triangles[t as usize], p) {
            // Un triangolo è una superficie sottile: lo span ha lo spessore di una cella.
            spans.push(Span { bottom: y - settings.cell_size, top: y, normal });
        }
    }
    if spans.is_empty() {
        return;
    }
    let start = surfaces.len();
    spans.sort_by(|a, b| a.bottom.total_cmp(&b.bottom));
    // Fonde gli span che si toccano; la normale è quella della cima più alta.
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
        if span.normal.y >= max_slope_cos && ceiling - span.top >= settings.agent_height && surfaces.len() - start < 255 {
            surfaces.push(span.top);
        }
    }
}

/// Le 4 direzioni dei collegamenti: +x, +z, -x, -z.
pub(super) const DIRS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];

fn compute_links(mesh: &NavMesh, pool: &ComputeTaskPool) -> Vec<[u32; 4]> {
    let grid = mesh.grid.expect("griglia presente");
    // Su un pendio ammesso due celle vicine distano in altezza più di un gradino
    // quando la cella è grande: il limite segue la pendenza.
    let slope = grid.cell * mesh.settings.max_slope_degrees.clamp(0.0, 80.0).to_radians().tan();
    let step = mesh.settings.step_height.max(slope * 1.01);
    let nodes: Vec<u32> = (0..mesh.heights.len() as u32).collect();
    let chunk = (nodes.len() / (pool.thread_num().max(1) * 4)).max(256);
    nodes
        .par_chunk_map(pool, chunk, |_, nodes| {
            nodes
                .iter()
                .map(|&node| {
                    let (x, z) = mesh.node_column(node);
                    let h = mesh.heights[node as usize];
                    let mut links = [NO_LINK; 4];
                    for (d, (dx, dz)) in DIRS.iter().enumerate() {
                        let (nx, nz) = (x as i32 + dx, z as i32 + dz);
                        if nx < 0 || nz < 0 || nx as usize >= grid.width || nz as usize >= grid.depth {
                            continue;
                        }
                        // La superficie vicina con il dislivello minore, se entro il gradino.
                        links[d] = mesh
                            .column_nodes(nx as usize, nz as usize)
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

/// Toglie i nodi entro `radius` da un bordo, con una distanza a chamfer
/// (1 e √2 celle) calcolata da tutti i nodi di bordo insieme.
fn erode(mesh: &mut NavMesh, radius: f32) {
    let count = mesh.heights.len();
    if radius <= 0.0 || count == 0 {
        return;
    }
    let cell = mesh.grid.expect("griglia").cell;
    #[derive(PartialEq, PartialOrd)]
    struct Item(f32, u32);
    impl Eq for Item {}
    impl Ord for Item {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            // Heap minimo sulla distanza.
            other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
        }
    }
    let mut dist = vec![f32::MAX; count];
    let mut heap = BinaryHeap::new();
    for node in 0..count {
        // Bordo: manca un collegamento (muro, burrone o fine della griglia).
        if mesh.links[node].contains(&NO_LINK) {
            dist[node] = 0.0;
            heap.push(Item(0.0, node as u32));
        }
    }
    // Distanza oltre cui non serve propagare.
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
            // Diagonale: passando per due lati consecutivi.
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
    // Il bordo vero sta mezza cella oltre il centro del nodo di bordo.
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

/// Componente connessa di ogni nodo (`NO_LINK` per i nodi tolti).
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

/// Quadrilateri per il debug draw: strisce lungo x di nodi collegati, poi
/// fuse lungo z quando coprono le stesse colonne alla stessa altezza.
/// Quanto un quadrilatero del debug draw può staccarsi dalle superfici che
/// copre, in metri.
const POLYGON_TOLERANCE: f32 = 0.15;

fn polygons(mesh: &NavMesh) -> Vec<NavPolygon> {
    let Some(grid) = mesh.grid else { return Vec::new() };
    // (x0, x1, h0, h1) per riga.
    let mut strips: Vec<Vec<(usize, usize, u32, u32)>> = vec![Vec::new(); grid.depth];
    for z in 0..grid.depth {
        for x in 0..grid.width {
            for node in mesh.column_nodes(x, z) {
                if mesh.is_removed(node) {
                    continue;
                }
                // Inizio di una fila: nessun vicino a -x collegato.
                if mesh.links[node as usize][2] != NO_LINK {
                    continue;
                }
                // La fila si spezza in strisce quasi diritte: una sola striscia
                // fra i due capi taglierebbe colline e valli (e il disegno
                // mostrerebbe bordi dritti che la navmesh non ha).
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
                        strips[z].push((x0, x1, start, end));
                        (start, x0, low, high) = (next, x1 + 1, f32::MIN, f32::MAX);
                    } else {
                        (low, high) = (lo, hi);
                    }
                    end = next;
                    x1 += 1;
                }
                strips[z].push((x0, x1, start, end));
            }
        }
    }
    let height = |node: u32| mesh.heights[node as usize];
    let mut out = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    for z in 0..=grid.depth {
        let row = strips.get(z).cloned().unwrap_or_default();
        let mut still_open = Vec::new();
        let mut used = vec![false; row.len()];
        for mut item in open.drain(..) {
            // La striscia sotto continua il quadrilatero se ha gli stessi capi
            // e le loro quote restano vicine alla retta che parte dalla prima.
            let run = (z - item.z0) as f32;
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
                None => out.push(quad(&grid, &item, z - 1, [height(item.a), height(item.b), height(item.last_b), height(item.last_a)])),
            }
        }
        for (i, (x0, x1, a, b)) in row.into_iter().enumerate() {
            if !used[i] {
                let any = [f32::MIN, f32::MAX];
                still_open.push(Open { x0, x1, z0: z, a, b, last_a: a, last_b: b, left: any, right: any });
            }
        }
        open = still_open;
    }
    out
}

/// Un quadrilatero del debug draw che cresce lungo z.
struct Open {
    x0: usize,
    x1: usize,
    z0: usize,
    /// Nodi ai capi della prima striscia e dell'ultima.
    a: u32,
    b: u32,
    last_a: u32,
    last_b: u32,
    /// Pendenze lungo z ancora possibili per i due capi.
    left: [f32; 2],
    right: [f32; 2],
}

/// Angoli in ordine: (x0, z0), (x1, z0), (x1, z1), (x0, z1).
fn quad(grid: &Grid, open: &Open, z1: usize, heights: [f32; 4]) -> NavPolygon {
    let lo = grid.origin + Vec2::new(open.x0 as f32, open.z0 as f32) * grid.cell;
    let hi = grid.origin + Vec2::new(open.x1 as f32 + 1.0, z1 as f32 + 1.0) * grid.cell;
    NavPolygon {
        corners: [
            Vec3::new(lo.x, heights[0], lo.y),
            Vec3::new(hi.x, heights[1], lo.y),
            Vec3::new(hi.x, heights[2], hi.y),
            Vec3::new(lo.x, heights[3], hi.y),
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
        let wall = NavShape::Box { center: Vec3::new(4.0, 1.0, 0.0), rotation: Quat::IDENTITY, half: Vec3::new(0.2, 2.0, 5.0) };
        let first = NavGeometry { shapes: vec![chunk(0.0, 0.4), chunk(16.0, 0.4), chunk(32.0, 0.4), wall.clone()] };
        let mut cache = NavCache::default();
        let mesh = build_cached(&first, &settings, &mut cache);
        assert!(mesh.walkable_nodes() > 8000 && mesh.region_count() == 1, "{} {}", mesh.walkable_nodes(), mesh.region_count());
        let total = cache.recomputed;

        let second = NavGeometry { shapes: vec![chunk(0.0, 0.4), chunk(16.0, 0.4), chunk(32.0, 0.1), wall] };
        let updated = build_cached(&second, &settings, &mut cache);
        assert!(cache.recomputed < total / 2, "{} di {total}", cache.recomputed);
        let scratch = build(&second, &settings);
        assert_eq!((updated.heights, updated.columns, updated.links), (scratch.heights, scratch.columns, scratch.links));
    }
    #[test]
    fn polygons_follow_the_hills() {
        ComputeTaskPool::get_or_init(Default::default);
        // Onde lungo x e lungo z: una striscia diritta per riga le taglierebbe.
        let n = 65;
        let heights = (0..n * n).map(|i| ((i % n) as f32 * 0.15).sin() * 1.5 + ((i / n) as f32 * 0.1).cos()).collect();
        let field = Arc::new(Heightfield { samples: UVec2::splat(n as u32), heights, extent: Vec2::splat(64.0) });
        let geometry = NavGeometry { shapes: vec![NavShape::heightfield(field.clone(), Affine3A::IDENTITY).unwrap()] };
        let mesh = build(&geometry, &NavMeshSettings::default());
        assert!(!mesh.polygons.is_empty());
        let mut worst = 0.0f32;
        for polygon in &mesh.polygons {
            let [a, b, c, d] = polygon.corners;
            // I punti a metà dei lati: il debug draw disegna solo i bordi.
            for p in [(a + b) / 2.0, (b + c) / 2.0, (c + d) / 2.0, (d + a) / 2.0] {
                let Some((ground, _)) = field.sample(p.xz()) else { continue };
                worst = worst.max((p.y - ground).abs());
            }
        }
        // Tolleranza più mezza cella di pendenza: i capi stanno al centro delle celle.
        assert!(worst < 0.4, "il disegno si stacca dal terreno di {worst} m");
        assert!(mesh.polygons.len() < mesh.walkable_nodes() / 4, "{} poligoni", mesh.polygons.len());
    }
}
