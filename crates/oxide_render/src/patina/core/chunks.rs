//! Divisione delle mesh grandi in pezzi, ognuno un oggetto di Patina con il suo
//! distance field e le sue card.
//!
//! Le mesh accorpate (Sponza: un piano intero di archi in una mesh da 36 m)
//! hanno distance field grossolani (128 voxel per asse: voxel da 28 cm) e
//! poche card enormi: i raggi della GI colpiscono la forma gonfia del distance
//! field, lontano dalla superficie catturata nelle card, e il campione della
//! surface cache viene scartato. Divise in pezzi da 4 m, ogni pezzo ha voxel da
//! 10 cm e card della sua taglia, come una mesh modulare.

use super::bvh::{Vec3, add, scale, sub};

/// Lato dei pezzi, in metri (spazio della mesh).
pub const CHUNK_SIZE: f32 = 4.0;
/// Le mesh più grandi di così (lato maggiore) si dividono.
pub const SPLIT_THRESHOLD: f32 = 1.5 * CHUNK_SIZE;

/// Un pezzo: triangoli con i soli vertici che usano.
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub positions: Vec<Vec3>,
    pub indices: Vec<u32>,
}

/// I pezzi di una mesh: uno solo (tutta la mesh) se è piccola. I triangoli vanno
/// al pezzo del loro baricentro, i pezzi vuoti si saltano.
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
        return vec![Chunk { positions: positions.to_vec(), indices: triangles.into_iter().flatten().collect() }];
    }
    let dims = extent.map(|e| ((e / CHUNK_SIZE).ceil() as usize).max(1));
    let cell = [0, 1, 2].map(|k| (extent[k] / dims[k] as f32).max(1e-6));
    let mut buckets: Vec<Vec<[u32; 3]>> = vec![Vec::new(); dims[0] * dims[1] * dims[2]];
    for t in triangles {
        let centroid =
            scale(add(add(positions[t[0] as usize], positions[t[1] as usize]), positions[t[2] as usize]), 1.0 / 3.0);
        let c = [0, 1, 2].map(|k| (((centroid[k] - min[k]) / cell[k]) as usize).min(dims[k] - 1));
        buckets[(c[2] * dims[1] + c[1]) * dims[0] + c[0]].push(t);
    }
    buckets
        .into_iter()
        .filter(|b| !b.is_empty())
        .map(|bucket| {
            let mut remap = std::collections::HashMap::new();
            let mut chunk = Chunk { positions: Vec::new(), indices: Vec::with_capacity(bucket.len() * 3) };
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
        assert_eq!(split(&p, &i), vec![Chunk { positions: p.clone(), indices: i.clone() }]);
    }

    #[test]
    fn large_meshes_split_into_chunks_that_keep_every_triangle_once() {
        // Una fila di quadrati lungo 30 m, come un pavimento accorpato.
        let (mut p, mut i) = (Vec::new(), Vec::new());
        for k in 0..30 {
            quad([k as f32, 0.0, 0.0], &mut p, &mut i);
        }
        let chunks = split(&p, &i);
        assert_eq!(chunks.len(), 8, "31 m / 4 m");
        let triangles: usize = chunks.iter().map(|c| c.indices.len() / 3).sum();
        assert_eq!(triangles, i.len() / 3);
        for chunk in &chunks {
            // Vertici compatti e pezzi non più larghi di un pezzo più un triangolo.
            assert!(chunk.indices.iter().all(|&v| (v as usize) < chunk.positions.len()));
            let xs: Vec<f32> = chunk.positions.iter().map(|v| v[0]).collect();
            let width = xs.iter().cloned().fold(f32::MIN, f32::max) - xs.iter().cloned().fold(f32::MAX, f32::min);
            assert!(width <= CHUNK_SIZE + 1.5, "{width}");
        }
    }
}
