//! Raggio contro il terreno: quadrato per quadrato lungo il raggio.

use super::data::{Scale, TerrainData};
use bevy::math::{IVec2, UVec2, Vec3};
use oxide_axes::ground;

/// Il primo punto in cui il raggio tocca il terreno, da sopra o da sotto:
/// distanza in multipli di `direction` (che può avere qualsiasi lunghezza).
/// Origine e direzione sono nello spazio locale del terreno.
pub fn raycast(data: &TerrainData, scale: &Scale, origin: Vec3, direction: Vec3, max: f32) -> Option<f32> {
    let last = (data.size - UVec2::ONE).as_vec2();
    let grid = scale.to_grid(ground(origin));
    let dir = ground(direction) / scale.spacing;

    // Dove il raggio entra ed esce dalla griglia, visto dall'alto.
    let (mut start, mut end) = (0f32, max);
    for axis in 0..2 {
        if dir[axis].abs() < 1e-9 {
            if !(0.0..=last[axis]).contains(&grid[axis]) {
                return None;
            }
            continue;
        }
        let (a, b) = (-grid[axis] / dir[axis], (last[axis] - grid[axis]) / dir[axis]);
        start = start.max(a.min(b));
        end = end.min(a.max(b));
    }
    if start > end {
        return None;
    }

    let cells = (data.size - UVec2::splat(2)).as_ivec2();
    let mut cell = (grid + dir * start).floor().as_ivec2().clamp(IVec2::ZERO, cells);
    let step = IVec2::new(if dir.x >= 0.0 { 1 } else { -1 }, if dir.y >= 0.0 { 1 } else { -1 });
    // L'uscita dal quadrato si calcola dalla cella, non per somme: su migliaia
    // di quadrati non si accumula errore.
    let leaves = |cell: IVec2, axis: usize| -> f32 {
        if dir[axis].abs() < 1e-9 {
            return f32::INFINITY;
        }
        let edge = if step[axis] > 0 { cell[axis] + 1 } else { cell[axis] };
        (edge as f32 - grid[axis]) / dir[axis]
    };
    let mut t = start;
    loop {
        let (nx, ny) = (leaves(cell, 0), leaves(cell, 1));
        let leave = nx.min(ny).min(end);
        if let Some(hit) = cell_hit(data, scale, cell.as_uvec2(), origin, direction, t, leave) {
            return (hit <= max).then_some(hit);
        }
        if leave >= end {
            return None;
        }
        let axis = if nx <= ny { 0 } else { 1 };
        cell[axis] += step[axis];
        if !(0..=cells[axis]).contains(&cell[axis]) {
            return None;
        }
        t = leave;
    }
}

fn cell_hit(data: &TerrainData, scale: &Scale, cell: UVec2, origin: Vec3, direction: Vec3, t0: f32, t1: f32) -> Option<f32> {
    let i = data.index(cell.x, cell.y);
    let w = data.size.x as usize;
    let h = [i, i + 1, i + w, i + w + 1].map(|i| scale.height(data.heights[i]));
    let (low, high) = (h.iter().copied().fold(f32::MAX, f32::min), h.iter().copied().fold(f32::MIN, f32::max));
    // `t1` può essere infinito (raggio verticale): anche la quota lo è, e va bene.
    let (z0, z1) = (origin.z + direction.z * t0, origin.z + direction.z * t1);
    let slack = 1e-3 * scale.spacing;
    if z0.min(z1) > high + slack || z0.max(z1) < low - slack {
        return None;
    }
    let corner = scale.to_local(cell.as_vec2());
    let p = |x: f32, y: f32, h: f32| Vec3::new(corner.x + x * scale.spacing, corner.y + y * scale.spacing, h);
    let [a, b, c, d] = [p(0.0, 0.0, h[0]), p(1.0, 0.0, h[1]), p(0.0, 1.0, h[2]), p(1.0, 1.0, h[3])];
    match (triangle(origin, direction, a, c, b), triangle(origin, direction, c, d, b)) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn triangle(origin: Vec3, direction: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let (ab, ac) = (b - a, c - a);
    let p = direction.cross(ac);
    let det = ab.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = origin - a;
    let u = s.dot(p) * inv;
    let q = s.cross(ab);
    let v = direction.dot(q) * inv;
    // Un margine minimo: tra un triangolo e l'altro il raggio non deve passare.
    const E: f32 = 1e-4;
    if u < -E || v < -E || u + v > 1.0 + E {
        return None;
    }
    let t = ac.dot(q) * inv;
    (t >= 0.0).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::super::data::tests::hills;
    use super::*;
    use bevy::math::Vec2;

    #[test]
    fn vertical_rays_find_the_height() {
        let (def, data) = hills([2, 2]);
        let scale = Scale::new(&def);
        for i in 0..200 {
            let local = Vec2::new((i as f32 * 7.31) % 127.0 - 63.5, (i as f32 * 3.77) % 127.0 - 63.5);
            let h = data.height_at(&scale, scale.to_grid(local)).unwrap();
            let t = raycast(&data, &scale, Vec3::new(local.x, local.y, 200.0), Vec3::NEG_Z, 1e4).unwrap();
            assert!((200.0 - t - h).abs() < 0.01, "{local}: {} {h}", 200.0 - t);
        }
    }

    #[test]
    fn slanted_rays_stop_at_the_first_hill() {
        let (def, data) = hills([2, 2]);
        let scale = Scale::new(&def);
        let mut hits = 0;
        for i in 0..300 {
            let angle = i as f32 * 0.37;
            let origin = Vec3::new(angle.cos() * 40.0, angle.sin() * 40.0, 60.0);
            let target = Vec3::new((i % 17) as f32 * 5.0 - 40.0, (i % 13) as f32 * 5.0 - 30.0, 0.0);
            let direction = (target - origin).normalize();
            // Riferimento: passi piccoli finché si scende sotto il terreno.
            let below = |t: f32| {
                let p = origin + direction * t;
                data.height_at(&scale, scale.to_grid(ground(p))).is_some_and(|h| p.z < h)
            };
            let slow = (0..20_000).map(|i| i as f32 * 0.02).find(|&t| below(t));
            let fast = raycast(&data, &scale, origin, direction, 1e4);
            match (slow, fast) {
                (Some(a), Some(b)) => {
                    assert!((a - b).abs() < 0.3, "{i}: {a} {b}");
                    hits += 1;
                }
                (None, None) => {}
                other => panic!("{i}: {other:?}"),
            }
        }
        assert!(hits > 200, "{hits}");
    }

    #[test]
    fn misses() {
        let (def, data) = hills([1, 1]);
        let scale = Scale::new(&def);
        assert!(raycast(&data, &scale, Vec3::new(0.0, 0.0, 200.0), Vec3::Z, 1e4).is_none());
        assert!(raycast(&data, &scale, Vec3::new(500.0, 0.0, 200.0), Vec3::NEG_Z, 1e4).is_none());
        assert!(raycast(&data, &scale, Vec3::new(0.0, 0.0, 200.0), Vec3::NEG_Z, 10.0).is_none());
    }
}
