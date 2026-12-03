//! Pesi dei blend space.
//!
//! - 1D: i punti ordinati sull'asse; un valore fra due punti pesa i due
//!   vicini linearmente, fuori dall'intervallo vale il punto all'estremo.
//! - 2D: triangolazione di Delaunay dei punti (Bowyer–Watson, i blend space
//!   hanno pochi punti) e pesi baricentrici nel triangolo che contiene il
//!   valore. Fuori dall'inviluppo convesso vale il punto più vicino sul bordo
//!   (interpolato sul lato). Con meno di tre punti, o punti allineati, si
//!   ricade sull'interpolazione lungo la retta.

use bevy::math::Vec2;
use smallvec::SmallVec;

/// (indice del punto, peso), pesi non nulli che sommano a 1.
pub type Weights = SmallVec<[(usize, f32); 4]>;

/// Blend space 1D: `positions` in ordine qualsiasi.
pub fn weights_1d(positions: &[f32], x: f32) -> Weights {
    let mut out = Weights::new();
    if positions.is_empty() {
        return out;
    }
    let mut order: SmallVec<[usize; 8]> = (0..positions.len()).collect();
    order.sort_by(|&a, &b| positions[a].total_cmp(&positions[b]));
    let first = order[0];
    let last = order[order.len() - 1];
    if !x.is_finite() || x <= positions[first] {
        out.push((first, 1.0));
        return out;
    }
    if x >= positions[last] {
        out.push((last, 1.0));
        return out;
    }
    for pair in order.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let (pa, pb) = (positions[a], positions[b]);
        if x >= pa && x <= pb {
            let span = pb - pa;
            let t = if span > f32::EPSILON { (x - pa) / span } else { 0.0 };
            push(&mut out, a, 1.0 - t);
            push(&mut out, b, t);
            return out;
        }
    }
    out.push((last, 1.0));
    out
}

fn push(out: &mut Weights, index: usize, weight: f32) {
    if weight > 1e-5 {
        out.push((index, weight));
    }
}

/// Blend space 2D già triangolato.
#[derive(Clone, Debug, Default)]
pub struct BlendSpace2D {
    pub points: Vec<Vec2>,
    /// Triangoli (indici dei punti), in senso antiorario.
    pub triangles: Vec<[usize; 3]>,
    /// Lati del bordo (usati da un solo triangolo), o la retta dei punti
    /// allineati.
    pub hull: Vec<[usize; 2]>,
}

impl BlendSpace2D {
    pub fn new(points: Vec<Vec2>) -> Self {
        let triangles = delaunay(&points);
        let hull = if triangles.is_empty() { collinear_chain(&points) } else { hull_edges(&triangles) };
        Self { points, triangles, hull }
    }

    pub fn weights(&self, p: Vec2) -> Weights {
        let mut out = Weights::new();
        match self.points.len() {
            0 => return out,
            1 => {
                out.push((0, 1.0));
                return out;
            }
            _ => {}
        }
        for tri in &self.triangles {
            let [a, b, c] = tri.map(|i| self.points[i]);
            if let Some([wa, wb, wc]) = barycentric(p, a, b, c)
                && wa >= -1e-4
                && wb >= -1e-4
                && wc >= -1e-4
            {
                let (wa, wb, wc) = (wa.max(0.0), wb.max(0.0), wc.max(0.0));
                let sum = wa + wb + wc;
                push(&mut out, tri[0], wa / sum);
                push(&mut out, tri[1], wb / sum);
                push(&mut out, tri[2], wc / sum);
                return out;
            }
        }
        // Fuori: il punto più vicino sui lati del bordo.
        let mut best: Option<(f32, usize, usize, f32)> = None;
        for &[i, j] in &self.hull {
            let (a, b) = (self.points[i], self.points[j]);
            let ab = b - a;
            let t = if ab.length_squared() > f32::EPSILON { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
            let distance = (a + ab * t).distance_squared(p);
            if best.is_none_or(|(d, ..)| distance < d) {
                best = Some((distance, i, j, t));
            }
        }
        match best {
            Some((_, i, j, t)) => {
                push(&mut out, i, 1.0 - t);
                push(&mut out, j, t);
                if out.is_empty() {
                    out.push((i, 1.0));
                }
            }
            None => {
                // Punti tutti coincidenti.
                out.push((0, 1.0));
            }
        }
        out
    }
}

fn barycentric(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> Option<[f32; 3]> {
    let v0 = b - a;
    let v1 = c - a;
    let v2 = p - a;
    let den = v0.x * v1.y - v1.x * v0.y;
    if den.abs() < 1e-9 {
        return None;
    }
    let v = (v2.x * v1.y - v1.x * v2.y) / den;
    let w = (v0.x * v2.y - v2.x * v0.y) / den;
    Some([1.0 - v - w, v, w])
}

fn cross(o: Vec2, a: Vec2, b: Vec2) -> f32 {
    (a - o).perp_dot(b - o)
}

/// Bowyer–Watson. Vuoto se i punti sono meno di tre o tutti allineati.
fn delaunay(points: &[Vec2]) -> Vec<[usize; 3]> {
    let n = points.len();
    if n < 3 {
        return Vec::new();
    }
    let (min, max) = points.iter().fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
    let size = (max - min).max_element().max(1e-3);
    let mid = (min + max) * 0.5;
    // Super-triangolo che contiene tutto, con margine.
    let mut verts: Vec<Vec2> = points.to_vec();
    verts.push(mid + Vec2::new(-20.0 * size, -20.0 * size));
    verts.push(mid + Vec2::new(20.0 * size, -20.0 * size));
    verts.push(mid + Vec2::new(0.0, 20.0 * size));
    let mut tris: Vec<[usize; 3]> = vec![[n, n + 1, n + 2]];
    for i in 0..n {
        let p = verts[i];
        let mut bad = Vec::new();
        for (t, tri) in tris.iter().enumerate() {
            if in_circumcircle(p, verts[tri[0]], verts[tri[1]], verts[tri[2]]) {
                bad.push(t);
            }
        }
        // Bordo del buco: lati dei triangoli cattivi non condivisi fra loro.
        let mut edges: Vec<[usize; 2]> = Vec::new();
        for &t in &bad {
            let tri = tris[t];
            for e in [[tri[0], tri[1]], [tri[1], tri[2]], [tri[2], tri[0]]] {
                if let Some(k) = edges.iter().position(|x| (x[0] == e[1] && x[1] == e[0]) || *x == e) {
                    edges.swap_remove(k);
                } else {
                    edges.push(e);
                }
            }
        }
        for &t in bad.iter().rev() {
            tris.swap_remove(t);
        }
        for e in edges {
            let mut tri = [e[0], e[1], i];
            if cross(verts[tri[0]], verts[tri[1]], verts[tri[2]]) < 0.0 {
                tri.swap(0, 1);
            }
            tris.push(tri);
        }
    }
    tris.retain(|tri| tri.iter().all(|&v| v < n) && cross(verts[tri[0]], verts[tri[1]], verts[tri[2]]).abs() > 1e-7);
    tris
}

fn in_circumcircle(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> bool {
    // Con a, b, c antiorari il determinante è positivo dentro il cerchio.
    let (a, b, c) = if cross(a, b, c) < 0.0 { (b, a, c) } else { (a, b, c) };
    let (ax, ay) = ((a.x - p.x) as f64, (a.y - p.y) as f64);
    let (bx, by) = ((b.x - p.x) as f64, (b.y - p.y) as f64);
    let (cx, cy) = ((c.x - p.x) as f64, (c.y - p.y) as f64);
    let det = (ax * ax + ay * ay) * (bx * cy - cx * by) - (bx * bx + by * by) * (ax * cy - cx * ay) + (cx * cx + cy * cy) * (ax * by - bx * ay);
    det > 1e-12
}

fn hull_edges(tris: &[[usize; 3]]) -> Vec<[usize; 2]> {
    let mut count = std::collections::HashMap::<(usize, usize), usize>::new();
    for tri in tris {
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            *count.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let mut out: Vec<[usize; 2]> = count.into_iter().filter(|(_, c)| *c == 1).map(|((a, b), _)| [a, b]).collect();
    out.sort();
    out
}

/// Punti allineati (o due): la catena in ordine lungo la direzione principale.
fn collinear_chain(points: &[Vec2]) -> Vec<[usize; 2]> {
    if points.len() < 2 {
        return Vec::new();
    }
    let (min, max) = points.iter().fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
    let axis = (max - min).normalize_or(Vec2::X);
    let mut order: Vec<usize> = (0..points.len()).collect();
    order.sort_by(|&a, &b| points[a].dot(axis).total_cmp(&points[b].dot(axis)));
    order.windows(2).map(|w| [w[0], w[1]]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn weight_of(w: &Weights, index: usize) -> f32 {
        w.iter().filter(|(i, _)| *i == index).map(|(_, w)| *w).sum()
    }

    #[test]
    fn uno_d_interpola_e_satura() {
        let pos = [0.0, 1.0, 3.5, 6.0];
        let w = weights_1d(&pos, 2.25);
        assert!((weight_of(&w, 1) - 0.5).abs() < 1e-5 && (weight_of(&w, 2) - 0.5).abs() < 1e-5);
        assert_eq!(weights_1d(&pos, -3.0).as_slice(), &[(0, 1.0)]);
        assert_eq!(weights_1d(&pos, 10.0).as_slice(), &[(3, 1.0)]);
        // Punti fuori ordine.
        let w = weights_1d(&[3.0, 0.0], 0.75);
        assert!((weight_of(&w, 1) - 0.75).abs() < 1e-5);
    }

    #[test]
    fn due_d_quadrato_con_centro() {
        let pts = vec![Vec2::new(0.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(-1.0, 0.0), Vec2::new(0.0, 1.0), Vec2::new(0.0, -1.0)];
        let space = BlendSpace2D::new(pts);
        assert_eq!(space.triangles.len(), 4, "{:?}", space.triangles);
        let w = space.weights(Vec2::ZERO);
        assert!((weight_of(&w, 0) - 1.0).abs() < 1e-4, "{w:?}");
        let w = space.weights(Vec2::new(0.5, 0.0));
        assert!((weight_of(&w, 0) - 0.5).abs() < 1e-4 && (weight_of(&w, 1) - 0.5).abs() < 1e-4, "{w:?}");
        let w = space.weights(Vec2::new(0.25, 0.25));
        assert!((w.iter().map(|x| x.1).sum::<f32>() - 1.0).abs() < 1e-4);
        assert!((weight_of(&w, 1) - 0.25).abs() < 1e-4 && (weight_of(&w, 3) - 0.25).abs() < 1e-4, "{w:?}");
        // Fuori dal rombo: il bordo più vicino.
        let w = space.weights(Vec2::new(3.0, 0.0));
        assert!((weight_of(&w, 1) - 1.0).abs() < 1e-4, "{w:?}");
        let w = space.weights(Vec2::new(1.0, 1.0));
        assert!((weight_of(&w, 1) - 0.5).abs() < 1e-4 && (weight_of(&w, 3) - 0.5).abs() < 1e-4, "{w:?}");
    }

    #[test]
    fn due_d_punti_allineati_e_pochi() {
        let space = BlendSpace2D::new(vec![Vec2::new(0.0, 0.0), Vec2::new(2.0, 0.0), Vec2::new(1.0, 0.0)]);
        assert!(space.triangles.is_empty());
        let w = space.weights(Vec2::new(1.5, 4.0));
        assert!((weight_of(&w, 2) - 0.5).abs() < 1e-4 && (weight_of(&w, 1) - 0.5).abs() < 1e-4, "{w:?}");
        let single = BlendSpace2D::new(vec![Vec2::new(5.0, 5.0)]);
        assert_eq!(single.weights(Vec2::ZERO).as_slice(), &[(0, 1.0)]);
    }
}
