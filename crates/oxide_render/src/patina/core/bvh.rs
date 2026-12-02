//! BVH di triangoli per le query di punto più vicino del bake dei distance field.
//!
//! Costruzione con split a metà sull'asse più lungo dei centroidi, foglie
//! piccole, attraversamento con pila e potatura per distanza dal box.

pub type Vec3 = [f32; 3];

#[inline]
pub fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
#[inline]
pub fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
#[inline]
pub fn scale(a: Vec3, s: f32) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
#[inline]
pub fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
pub fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
#[inline]
pub fn length_sq(a: Vec3) -> f32 {
    dot(a, a)
}

#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub const EMPTY: Aabb = Aabb { min: [f32::INFINITY; 3], max: [f32::NEG_INFINITY; 3] };

    pub fn grow(&mut self, p: Vec3) {
        for i in 0..3 {
            self.min[i] = self.min[i].min(p[i]);
            self.max[i] = self.max[i].max(p[i]);
        }
    }

    pub fn merge(&mut self, other: &Aabb) {
        self.grow(other.min);
        self.grow(other.max);
    }

    pub fn is_empty(&self) -> bool {
        self.min[0] > self.max[0]
    }

    pub fn extent(&self) -> Vec3 {
        sub(self.max, self.min)
    }

    /// Distanza al quadrato da un punto (0 dentro).
    #[inline]
    pub fn distance_sq(&self, p: Vec3) -> f32 {
        let mut d = 0.0;
        for i in 0..3 {
            let v = (self.min[i] - p[i]).max(0.0).max(p[i] - self.max[i]);
            d += v * v;
        }
        d
    }
}

#[derive(Clone, Copy, Debug)]
struct Node {
    bounds: Aabb,
    /// Foglia: primo triangolo in `order`. Nei nodi interni il figlio sinistro
    /// è il nodo successivo, il destro è `right`.
    first: u32,
    /// Foglia: numero di triangoli; nodo interno: 0.
    count: u32,
    /// Nodo interno: indice del figlio destro (il sinistro è subito dopo il nodo).
    right: u32,
}

/// Il triangolo più vicino a un punto.
#[derive(Clone, Copy, Debug)]
pub struct Nearest {
    pub distance_sq: f32,
    pub point: Vec3,
    pub triangle: u32,
}

pub struct TriangleBvh {
    positions: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
    order: Vec<u32>,
    nodes: Vec<Node>,
    /// I vertici dei triangoli nell'ordine delle foglie: accesso contiguo nei raggi.
    leaf_vertices: Vec<[Vec3; 3]>,
}

const LEAF_SIZE: usize = 4;

impl TriangleBvh {
    pub fn new(positions: &[Vec3], indices: &[u32]) -> Self {
        let triangles: Vec<[u32; 3]> = indices
            .chunks_exact(3)
            .map(|t| [t[0], t[1], t[2]])
            .filter(|t| t.iter().all(|&i| (i as usize) < positions.len()))
            .collect();
        let mut bvh = TriangleBvh {
            positions: positions.to_vec(),
            order: (0..triangles.len() as u32).collect(),
            triangles,
            nodes: Vec::new(),
            leaf_vertices: Vec::new(),
        };
        if !bvh.triangles.is_empty() {
            let centroids: Vec<Vec3> = bvh.triangles.iter().map(|t| bvh.centroid(t)).collect();
            let count = bvh.order.len();
            bvh.nodes.reserve(2 * count / LEAF_SIZE + 1);
            bvh.build(&centroids, 0, count);
            bvh.leaf_vertices = bvh.order.iter().map(|&t| bvh.triangle(t)).collect();
        }
        bvh
    }

    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    pub fn bounds(&self) -> Aabb {
        self.nodes.first().map(|n| n.bounds).unwrap_or(Aabb::EMPTY)
    }

    pub fn triangle(&self, index: u32) -> [Vec3; 3] {
        let t = self.triangles[index as usize];
        [self.positions[t[0] as usize], self.positions[t[1] as usize], self.positions[t[2] as usize]]
    }

    /// Normale (non normalizzata, lunghezza = 2 × area) del triangolo.
    pub fn face_normal(&self, index: u32) -> Vec3 {
        let [a, b, c] = self.triangle(index);
        cross(sub(b, a), sub(c, a))
    }

    fn centroid(&self, t: &[u32; 3]) -> Vec3 {
        let [a, b, c] = [self.positions[t[0] as usize], self.positions[t[1] as usize], self.positions[t[2] as usize]];
        scale(add(add(a, b), c), 1.0 / 3.0)
    }

    fn build(&mut self, centroids: &[Vec3], start: usize, end: usize) -> u32 {
        let mut bounds = Aabb::EMPTY;
        let mut centroid_bounds = Aabb::EMPTY;
        for &tri in &self.order[start..end] {
            for v in self.triangles[tri as usize] {
                bounds.grow(self.positions[v as usize]);
            }
            centroid_bounds.grow(centroids[tri as usize]);
        }
        let index = self.nodes.len() as u32;
        self.nodes.push(Node { bounds, first: start as u32, count: (end - start) as u32, right: 0 });
        if end - start <= LEAF_SIZE {
            return index;
        }
        let extent = centroid_bounds.extent();
        let axis = if extent[0] >= extent[1] && extent[0] >= extent[2] {
            0
        } else if extent[1] >= extent[2] {
            1
        } else {
            2
        };
        if extent[axis] <= 0.0 {
            // Centroidi coincidenti: una foglia grande è meglio di una ricorsione infinita.
            return index;
        }
        let mid = (start + end) / 2;
        self.order[start..end].select_nth_unstable_by(mid - start, |a, b| {
            centroids[*a as usize][axis].total_cmp(&centroids[*b as usize][axis])
        });
        self.build(centroids, start, mid);
        let right = self.build(centroids, mid, end);
        let node = &mut self.nodes[index as usize];
        node.count = 0;
        node.right = right;
        index
    }

    /// Il punto della mesh più vicino a `p`, entro `max_distance`.
    pub fn nearest(&self, p: Vec3, max_distance: f32) -> Option<Nearest> {
        let limit_sq = max_distance * max_distance;
        let mut best = Nearest { distance_sq: limit_sq, point: p, triangle: u32::MAX };
        self.visit_within(p, &mut |bvh, tri, best_sq| {
            let [a, b, c] = bvh.triangle(tri);
            let q = closest_point_on_triangle(p, a, b, c);
            let d = length_sq(sub(p, q));
            if d < *best_sq {
                *best_sq = d;
                best = Nearest { distance_sq: d, point: q, triangle: tri };
            }
        }, limit_sq);
        (best.triangle != u32::MAX).then_some(best)
    }

    /// Somma delle normali (pesate per area) dei triangoli che stanno entro
    /// `radius` da `p`: approssima la pseudo-normale quando il punto più vicino
    /// cade su uno spigolo o su un vertice.
    pub fn normal_sum_within(&self, p: Vec3, radius: f32) -> Vec3 {
        let mut sum = [0.0; 3];
        let radius_sq = radius * radius;
        self.visit_within(p, &mut |bvh, tri, _| {
            let [a, b, c] = bvh.triangle(tri);
            let q = closest_point_on_triangle(p, a, b, c);
            if length_sq(sub(p, q)) <= radius_sq {
                let n = bvh.face_normal(tri);
                let len = length_sq(n).sqrt();
                if len > 0.0 {
                    sum = add(sum, scale(n, 1.0 / len));
                }
            }
        }, radius_sq);
        sum
    }

    fn visit_within(&self, p: Vec3, visit: &mut dyn FnMut(&Self, u32, &mut f32), limit_sq: f32) {
        if self.nodes.is_empty() {
            return;
        }
        let mut limit_sq = limit_sq;
        let mut stack: Vec<u32> = Vec::with_capacity(64);
        stack.push(0);
        while let Some(index) = stack.pop() {
            let node = self.nodes[index as usize];
            if node.bounds.distance_sq(p) > limit_sq {
                continue;
            }
            if node.count > 0 {
                for &tri in &self.order[node.first as usize..(node.first + node.count) as usize] {
                    visit(self, tri, &mut limit_sq);
                }
                continue;
            }
            // Prima il figlio più vicino: pota di più.
            let left = index + 1;
            let right = node.right;
            let dl = self.nodes[left as usize].bounds.distance_sq(p);
            let dr = self.nodes[right as usize].bounds.distance_sq(p);
            if dl < dr {
                stack.push(right);
                stack.push(left);
            } else {
                stack.push(left);
                stack.push(right);
            }
        }
    }
}

/// Intersezione di un raggio con la mesh.
#[derive(Clone, Copy, Debug)]
pub struct RayHit {
    pub t: f32,
    pub triangle: u32,
}

impl TriangleBvh {
    /// Il primo triangolo colpito con `t` in `(t_min, t_max)`, saltando `skip`.
    pub fn ray_closest(&self, origin: Vec3, dir: Vec3, t_min: f32, t_max: f32, skip: u32) -> Option<RayHit> {
        if self.nodes.is_empty() {
            return None;
        }
        let inv = [1.0 / dir[0], 1.0 / dir[1], 1.0 / dir[2]];
        let mut best: Option<RayHit> = None;
        let mut limit = t_max;
        // Pila sullo stack: niente allocazioni per raggio.
        let mut stack = [0u32; 96];
        let mut top = 1usize;
        while top > 0 {
            top -= 1;
            let index = stack[top];
            let node = &self.nodes[index as usize];
            if node.count > 0 {
                let first = node.first as usize;
                for slot in first..first + node.count as usize {
                    let tri = self.order[slot];
                    if tri == skip {
                        continue;
                    }
                    let [a, b, c] = self.leaf_vertices[slot];
                    if let Some(t) = ray_triangle(origin, dir, a, b, c)
                        && t > t_min
                        && t < limit
                    {
                        limit = t;
                        best = Some(RayHit { t, triangle: tri });
                    }
                }
                continue;
            }
            let left = index + 1;
            let right = node.right;
            let tl = ray_box_entry(origin, inv, &self.nodes[left as usize].bounds, t_min, limit);
            let tr = ray_box_entry(origin, inv, &self.nodes[right as usize].bounds, t_min, limit);
            // Prima il figlio più vicino (in cima alla pila).
            match (tl, tr) {
                (Some(l), Some(r)) => {
                    if top + 2 > stack.len() {
                        continue;
                    }
                    let (near, far) = if l <= r { (left, right) } else { (right, left) };
                    stack[top] = far;
                    stack[top + 1] = near;
                    top += 2;
                }
                (Some(_), None) if top < stack.len() => {
                    stack[top] = left;
                    top += 1;
                }
                (None, Some(_)) if top < stack.len() => {
                    stack[top] = right;
                    top += 1;
                }
                _ => {}
            }
        }
        best
    }
}

/// Ingresso del raggio nel box entro `(t_min, t_max)`, se lo attraversa.
fn ray_box_entry(origin: Vec3, inv: Vec3, bounds: &Aabb, t_min: f32, t_max: f32) -> Option<f32> {
    let mut near = t_min;
    let mut far = t_max;
    for i in 0..3 {
        let t0 = (bounds.min[i] - origin[i]) * inv[i];
        let t1 = (bounds.max[i] - origin[i]) * inv[i];
        let (lo, hi) = if t0 < t1 { (t0, t1) } else { (t1, t0) };
        if !lo.is_nan() {
            near = near.max(lo);
        }
        if !hi.is_nan() {
            far = far.min(hi);
        }
        if near > far {
            return None;
        }
    }
    Some(near)
}

/// Möller–Trumbore, a doppia faccia.
pub fn ray_triangle(origin: Vec3, dir: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e1 = sub(b, a);
    let e2 = sub(c, a);
    let p = cross(dir, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    let s = sub(origin, a);
    let u = dot(s, p) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(dir, q) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    Some(dot(e2, q) * inv_det)
}

/// Punto più vicino a `p` sul triangolo `abc` (Ericson, Real-Time Collision Detection 5.1.5).
pub fn closest_point_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let ap = sub(p, a);
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return add(a, scale(ab, v));
    }
    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return add(a, scale(ac, w));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return add(b, scale(sub(c, b), w));
    }
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    add(a, add(scale(ab, v), scale(ac, w)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_matches_brute_force() {
        // Una griglia di triangoli su un piano ondulato.
        let n = 20;
        let mut positions = Vec::new();
        for z in 0..=n {
            for x in 0..=n {
                let (fx, fz) = (x as f32 * 0.1, z as f32 * 0.1);
                positions.push([fx, (fx * 3.0).sin() * 0.2, fz]);
            }
        }
        let mut indices = Vec::new();
        for z in 0..n {
            for x in 0..n {
                let i = z * (n + 1) + x;
                indices.extend_from_slice(&[i, i + n + 1, i + 1, i + 1, i + n + 1, i + n + 2]);
            }
        }
        let bvh = TriangleBvh::new(&positions, &indices);
        for k in 0..50 {
            let p = [(k as f32 * 0.37).fract() * 2.5 - 0.3, (k as f32 * 0.71).fract() - 0.5, (k as f32 * 0.13).fract() * 2.5 - 0.3];
            let got = bvh.nearest(p, f32::INFINITY).unwrap();
            let mut best = f32::INFINITY;
            for t in indices.chunks_exact(3) {
                let q = closest_point_on_triangle(p, positions[t[0] as usize], positions[t[1] as usize], positions[t[2] as usize]);
                best = best.min(length_sq(sub(p, q)));
            }
            assert!((got.distance_sq - best).abs() < 1e-6, "{} vs {}", got.distance_sq, best);
        }
    }
}
