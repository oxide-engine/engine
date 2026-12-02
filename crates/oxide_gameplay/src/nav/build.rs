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
//! Tutto lavora su una copia della geometria ([`NavGeometry`]), quindi gira
//! in un thread di lavoro senza toccare il mondo.

use std::collections::BinaryHeap;

use bevy::prelude::*;
use bevy::tasks::{ComputeTaskPool, ParallelSlice};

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
}

impl NavShape {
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

/// Indice dei triangoli per colonne di griglia grossolana.
struct TriangleBuckets {
    origin: Vec2,
    size: f32,
    width: usize,
    height: usize,
    /// (forma, triangolo) per bucket.
    buckets: Vec<Vec<(u32, u32)>>,
}

impl TriangleBuckets {
    fn new(geometry: &NavGeometry, origin: Vec2, extent: Vec2, size: f32) -> Self {
        let width = ((extent.x / size).ceil() as usize).max(1);
        let height = ((extent.y / size).ceil() as usize).max(1);
        let mut buckets = vec![Vec::new(); width * height];
        for (s, shape) in geometry.shapes.iter().enumerate() {
            let NavShape::Triangles(triangles) = shape else { continue };
            for (t, tri) in triangles.iter().enumerate() {
                let lo = tri.iter().fold(Vec2::splat(f32::MAX), |a, p| a.min(p.xz()));
                let hi = tri.iter().fold(Vec2::splat(f32::MIN), |a, p| a.max(p.xz()));
                let x0 = (((lo.x - origin.x) / size).floor().max(0.0) as usize).min(width - 1);
                let x1 = (((hi.x - origin.x) / size).floor().max(0.0) as usize).min(width - 1);
                let z0 = (((lo.y - origin.y) / size).floor().max(0.0) as usize).min(height - 1);
                let z1 = (((hi.y - origin.y) / size).floor().max(0.0) as usize).min(height - 1);
                for z in z0..=z1 {
                    for x in x0..=x1 {
                        buckets[z * width + x].push((s as u32, t as u32));
                    }
                }
            }
        }
        Self { origin, size, width, height, buckets }
    }

    fn at(&self, p: Vec2) -> &[(u32, u32)] {
        let x = ((p.x - self.origin.x) / self.size).floor();
        let z = ((p.y - self.origin.y) / self.size).floor();
        if x < 0.0 || z < 0.0 || x as usize >= self.width || z as usize >= self.height {
            return &[];
        }
        &self.buckets[z as usize * self.width + x as usize]
    }
}

/// Gli span di una forma lungo la verticale per `(x, z)`.
fn shape_spans(shape: &NavShape, x: f32, z: f32, y_range: (f32, f32), thickness: f32, out: &mut Vec<Span>) {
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
        NavShape::Triangles(_) => {
            let _ = thickness;
        }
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
#[derive(Clone, Copy, Debug)]
pub(crate) struct Grid {
    pub origin: Vec2,
    pub width: usize,
    pub depth: usize,
    pub cell: f32,
}

/// Genera la navmesh. Può girare in qualunque thread; usa il pool di
/// calcolo di Bevy per le colonne.
pub fn build(geometry: &NavGeometry, settings: &NavMeshSettings) -> NavMesh {
    let started = std::time::Instant::now();
    let cell = settings.cell_size.max(0.02);
    let (lo, hi) = if settings.auto_bounds {
        match geometry.aabb() {
            Some(bounds) => bounds,
            None => return NavMesh::empty(settings.clone()),
        }
    } else {
        (settings.bounds_min, settings.bounds_max)
    };
    let origin = lo.xz();
    let extent = (hi.xz() - lo.xz()).max(Vec2::splat(cell));
    let grid = Grid {
        origin,
        width: (extent.x / cell).ceil() as usize,
        depth: (extent.y / cell).ceil() as usize,
        cell,
    };
    let y_range = (lo.y - 1.0, hi.y + settings.agent_height + 1.0);
    let buckets = TriangleBuckets::new(geometry, origin, extent, cell * 8.0);
    let max_slope_cos = settings.max_slope_degrees.to_radians().cos();

    // 1-2. Superfici calpestabili per colonna, una riga di colonne per volta.
    let rows: Vec<usize> = (0..grid.depth).collect();
    let pool = ComputeTaskPool::get();
    let chunk = (grid.depth / (pool.thread_num().max(1) * 4)).max(1);
    let row_surfaces: Vec<Vec<Vec<f32>>> = rows
        .par_chunk_map(pool, chunk, |_, rows| {
            let mut spans = Vec::new();
            rows.iter()
                .map(|&z| {
                    (0..grid.width)
                        .map(|x| {
                            let p = grid.origin + (Vec2::new(x as f32, z as f32) + 0.5) * cell;
                            column_surfaces(geometry, &buckets, p, y_range, settings, max_slope_cos, &mut spans)
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        })
        .into_iter()
        .flatten()
        .collect();

    let mut columns = Vec::with_capacity(grid.width * grid.depth);
    let mut heights = Vec::new();
    let mut owners = Vec::new();
    for row in row_surfaces {
        for surfaces in row {
            owners.extend(std::iter::repeat_n(columns.len() as u32, surfaces.len()));
            columns.push((heights.len() as u32, surfaces.len() as u8));
            heights.extend(surfaces);
        }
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

fn column_surfaces(
    geometry: &NavGeometry,
    buckets: &TriangleBuckets,
    p: Vec2,
    y_range: (f32, f32),
    settings: &NavMeshSettings,
    max_slope_cos: f32,
    spans: &mut Vec<Span>,
) -> Vec<f32> {
    spans.clear();
    for shape in &geometry.shapes {
        shape_spans(shape, p.x, p.y, y_range, settings.cell_size, spans);
    }
    for &(s, t) in buckets.at(p) {
        let NavShape::Triangles(triangles) = &geometry.shapes[s as usize] else { continue };
        if let Some((y, normal)) = triangle_hit(&triangles[t as usize], p) {
            // Un triangolo è una superficie sottile: lo span ha lo spessore di una cella.
            spans.push(Span { bottom: y - settings.cell_size, top: y, normal });
        }
    }
    if spans.is_empty() {
        return Vec::new();
    }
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
    let mut surfaces = Vec::new();
    for (i, span) in merged.iter().enumerate() {
        let ceiling = merged.get(i + 1).map_or(f32::MAX, |next| next.bottom);
        if span.normal.y >= max_slope_cos && ceiling - span.top >= settings.agent_height && surfaces.len() < 255 {
            surfaces.push(span.top);
        }
    }
    surfaces
}

/// Le 4 direzioni dei collegamenti: +x, +z, -x, -z.
pub(super) const DIRS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];

fn compute_links(mesh: &NavMesh, pool: &ComputeTaskPool) -> Vec<[u32; 4]> {
    let grid = mesh.grid.expect("griglia presente");
    let step = mesh.settings.step_height;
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
                // Inizio di una striscia: nessun vicino a -x collegato.
                if mesh.links[node as usize][2] != NO_LINK {
                    continue;
                }
                let mut end = node;
                let mut x1 = x;
                while mesh.links[end as usize][0] != NO_LINK {
                    end = mesh.links[end as usize][0];
                    x1 += 1;
                }
                strips[z].push((x, x1, node, end));
            }
        }
    }
    let mut out = Vec::new();
    let mut open: Vec<(usize, usize, u32, u32, usize, f32, f32)> = Vec::new(); // x0, x1, start nodes, z0, h0, h1
    for z in 0..=grid.depth {
        let row = strips.get(z).cloned().unwrap_or_default();
        let mut still_open = Vec::new();
        let mut used = vec![false; row.len()];
        for item in open.drain(..) {
            let (x0, x1, a, b, z0, _, _) = item;
            let continues = row.iter().enumerate().find(|(i, (rx0, rx1, ra, rb))| {
                !used[*i]
                    && *rx0 == x0
                    && *rx1 == x1
                    && (mesh.heights[*ra as usize] - mesh.heights[a as usize]).abs() < 1e-3
                    && (mesh.heights[*rb as usize] - mesh.heights[b as usize]).abs() < 1e-3
            });
            match continues {
                Some((i, _)) => {
                    used[i] = true;
                    still_open.push(item);
                }
                None => out.push(quad(mesh, &grid, x0, x1, z0, z - 1, a, b)),
            }
        }
        for (i, (x0, x1, a, b)) in row.into_iter().enumerate() {
            if !used[i] {
                still_open.push((x0, x1, a, b, z, 0.0, 0.0));
            }
        }
        open = still_open;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn quad(mesh: &NavMesh, grid: &Grid, x0: usize, x1: usize, z0: usize, z1: usize, a: u32, b: u32) -> NavPolygon {
    let (ha, hb) = (mesh.heights[a as usize], mesh.heights[b as usize]);
    let lo = grid.origin + Vec2::new(x0 as f32, z0 as f32) * grid.cell;
    let hi = grid.origin + Vec2::new(x1 as f32 + 1.0, z1 as f32 + 1.0) * grid.cell;
    NavPolygon {
        corners: [
            Vec3::new(lo.x, ha, lo.y),
            Vec3::new(hi.x, hb, lo.y),
            Vec3::new(hi.x, hb, hi.y),
            Vec3::new(lo.x, ha, hi.y),
        ],
    }
}
