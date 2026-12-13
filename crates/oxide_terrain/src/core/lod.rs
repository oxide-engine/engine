//! Livelli di dettaglio dei chunk.
//!
//! Il livello `k` di un chunk disegna un campione ogni `2^k`. L'errore di un
//! livello è la distanza verticale più grande tra la sua superficie e quella
//! piena: si sceglie il livello più grezzo il cui errore, visto dalla camera,
//! resta sotto un pixel. Le crepe non esistono per costruzione: il bordo verso
//! un vicino più grezzo si aggancia ai suoi campioni (vedi lo shader).

use super::data::{Scale, TerrainData};
use bevy::math::{UVec2, Vec3};
use oxide_protocol::terrain::CHUNK_QUADS;

/// Livelli da 64×64 quadrati a 1×1.
pub const LODS: usize = 7;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ChunkInfo {
    /// Quota più bassa e più alta, in metri.
    pub min: f32,
    pub max: f32,
    /// Errore di ogni livello, in metri (mai decrescente).
    pub errors: [f32; LODS],
}

/// Quote estreme ed errori di un chunk.
pub fn chunk_info(data: &TerrainData, scale: &Scale, chunk: UVec2) -> ChunkInfo {
    const N: usize = CHUNK_QUADS as usize + 1;
    let base = chunk * CHUNK_QUADS;
    let mut h = [0f32; N * N];
    let (mut min, mut max) = (u16::MAX, 0);
    for y in 0..N {
        let row = data.index(base.x, base.y + y as u32);
        for (x, &v) in data.heights[row..row + N].iter().enumerate() {
            h[y * N + x] = v as f32;
            min = min.min(v);
            max = max.max(v);
        }
    }
    let mut errors = [0f32; LODS];
    for lod in 1..LODS {
        let step = 1usize << lod;
        let inv = 1.0 / step as f32;
        let mut worst = errors[lod - 1];
        for y in 0..N {
            let y0 = (y / step * step).min(N - 1 - step);
            let fy = (y - y0) as f32 * inv;
            for x in 0..N {
                let x0 = (x / step * step).min(N - 1 - step);
                let fx = (x - x0) as f32 * inv;
                let i = y0 * N + x0;
                let [a, b, c, d] = [h[i], h[i + step], h[i + step * N], h[i + step * N + step]];
                let flat = if fx + fy <= 1.0 {
                    a + (b - a) * fx + (c - a) * fy
                } else {
                    d + (c - d) * (1.0 - fx) + (b - d) * (1.0 - fy)
                };
                worst = worst.max((h[y * N + x] - flat).abs());
            }
        }
        errors[lod] = worst;
    }
    ChunkInfo { min: scale.height(min), max: scale.height(max), errors: errors.map(|e| e * scale.step) }
}

/// Il livello più grezzo il cui errore sta sotto `tolerance` metri per metro
/// di distanza (un pixel: `2·tan(fov/2) / altezza in pixel`).
pub fn select(info: &ChunkInfo, distance: f32, tolerance: f32, spacing: f32) -> u8 {
    let allowed = distance * tolerance;
    let mut lod = 0;
    for (k, &error) in info.errors.iter().enumerate().skip(1) {
        // Anche su un terreno piatto, da vicino i triangoli restano piccoli:
        // posizioni e motion vector interpolati restano precisi.
        let close = distance < (1 << k) as f32 * spacing;
        if error > allowed || close {
            break;
        }
        lod = k as u8;
    }
    lod
}

/// Distanza da un punto (nello spazio del terreno) al volume di un chunk.
pub fn distance(point: Vec3, min: Vec3, max: Vec3) -> f32 {
    point.distance(point.clamp(min, max))
}

/// The grid `64 >> lod`, with coordinates from 0 to 1 and triangles that face
/// up (counter-clockwise by the numbers, from X to Y).
pub fn grid(lod: usize) -> (Vec<[f32; 2]>, Vec<u16>) {
    let quads = CHUNK_QUADS >> lod;
    let n = quads + 1;
    let uvs = (0..n * n).map(|i| [(i % n) as f32 / quads as f32, (i / n) as f32 / quads as f32]).collect();
    let mut indices = Vec::with_capacity((quads * quads * 6) as usize);
    for y in 0..quads {
        for x in 0..quads {
            let i = (y * n + x) as u16;
            let n = n as u16;
            indices.extend([i, i + 1, i + n, i + n, i + 1, i + n + 1]);
        }
    }
    (uvs, indices)
}

/// The sample (in squares, 0–64) of a vertex of the chunk, with the edges
/// snapped to coarser neighbours. The shader has the same rule.
/// `neighbors`: levels of the neighbours towards -X, +X, -Y, +Y.
pub fn snap(mut p: UVec2, lod: u8, neighbors: [u8; 4]) -> UVec2 {
    let end = CHUNK_QUADS;
    // Verso l'angolo più vicino: così negli angoli i triangoli non si rovesciano.
    let along = |v: u32, n: u8| match n > lod {
        true if v > end / 2 => v.next_multiple_of(1 << n),
        true => v >> n << n,
        false => v,
    };
    let from = p;
    if from.x == 0 {
        p.y = along(p.y, neighbors[0]);
    } else if from.x == end {
        p.y = along(p.y, neighbors[1]);
    }
    if from.y == 0 {
        p.x = along(p.x, neighbors[2]);
    } else if from.y == end {
        p.x = along(p.x, neighbors[3]);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::super::data::tests::hills;
    use super::*;
    use oxide_protocol::terrain::TerrainDef;
    use std::collections::BTreeSet;

    #[test]
    fn errors_grow_and_flat_is_zero() {
        let (def, data) = hills([1, 1]);
        let info = chunk_info(&data, &Scale::new(&def), UVec2::ZERO);
        assert!(info.errors.windows(2).all(|w| w[0] <= w[1]));
        assert!(info.errors[6] > 1.0 && info.errors[1] < 0.5, "{info:?}");
        let flat = chunk_info(&TerrainData::flat(&TerrainDef::default()), &Scale::new(&def), UVec2::ZERO);
        assert_eq!(flat.errors, [0.0; LODS]);
    }

    #[test]
    fn nearer_means_finer() {
        let (def, data) = hills([1, 1]);
        let info = chunk_info(&data, &Scale::new(&def), UVec2::ZERO);
        let lods: Vec<u8> = [0.0, 50.0, 500.0, 5000.0, 1e6].iter().map(|&d| select(&info, d, 0.001, 1.0)).collect();
        assert!(lods.windows(2).all(|w| w[0] <= w[1]), "{lods:?}");
        assert_eq!((lods[0], lods[4]), (0, 6));
    }

    /// Seen from above: X and Y of the grid are X and Y of the world.
    #[test]
    fn the_grid_faces_up() {
        let (uvs, indices) = grid(3);
        for t in indices.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|i| Vec3::new(uvs[t[i] as usize][0], uvs[t[i] as usize][1], 0.0));
            assert!((b - a).cross(c - a).z > 0.0);
        }
    }

    #[test]
    fn every_edge_matches_its_neighbor() {
        // Per ogni coppia di livelli i vertici sul bordo comune sono gli stessi:
        // i due chunk disegnano la stessa spezzata, senza crepe.
        let edge = |lod: u8, other: u8, side: u32| -> BTreeSet<u32> {
            let step = 1 << lod;
            let neighbors = if side == 0 { [other, 0, 0, 0] } else { [0, other, 0, 0] };
            (0..=64 / step).map(|i| snap(UVec2::new(side * 64, i * step), lod, neighbors).y).collect()
        };
        for a in 0..LODS as u8 {
            for b in 0..LODS as u8 {
                assert_eq!(edge(a, b, 1), edge(b, a, 0), "{a} {b}");
            }
        }
    }

    #[test]
    fn snapped_triangles_never_flip() {
        for lod in 0..LODS {
            for n in 0..LODS as u8 {
                let (uvs, indices) = grid(lod);
                let points: Vec<_> = uvs
                    .iter()
                    .map(|uv| snap(UVec2::new((uv[0] * 64.0) as u32, (uv[1] * 64.0) as u32), lod as u8, [n; 4]).as_ivec2())
                    .collect();
                for t in indices.chunks_exact(3) {
                    let [a, b, c] = [0, 1, 2].map(|i| points[t[i] as usize]);
                    assert!((b - a).perp_dot(c - a) >= 0, "lod {lod} neighbors {n}: {a} {b} {c}");
                }
            }
        }
    }
}
