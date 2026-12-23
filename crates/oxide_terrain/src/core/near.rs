//! The ground near the camera, finer than the samples of the terrain.
//!
//! The relief of the layers (`TerrainLayerDef::displacement`) wants triangles of a few
//! centimetres, where a terrain has a sample every metre or two. The chunks around the
//! camera are therefore divided in four, and the parts near it again, down to patches of
//! one square: each has as many triangles as a chunk, so they are half as large at every
//! step.
//!
//! No cracks, for the same reason as between the chunks: along an edge towards a coarser
//! patch the vertices snap to its own (see `near_cell` in the shader), and the place of a
//! vertex depends only on where it is in the terrain.

use super::lod;
use bevy::math::{IVec2, UVec2, Vec2, Vec3};
use oxide_protocol::terrain::CHUNK_QUADS;

/// Quads per side of a patch, as those of a chunk.
const QUADS: u32 = CHUNK_QUADS;
/// A patch is divided when it is nearer than this many times its side.
const SPLIT: f32 = 1.25;
/// Metres: quads are never smaller.
const SMALLEST: f32 = 0.025;

/// A square of ground, inside a chunk, drawn with the grid of a whole chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Patch {
    /// Its first sample, and its side in squares of the terrain.
    pub origin: UVec2,
    pub side: u32,
    /// How large its quads are: squares of the terrain, as a power of two.
    pub quad: i32,
    /// The same of the neighbours, towards -X, +X, -Y, +Y.
    pub around: [i32; 4],
}

/// The ground of a terrain, as this module needs it.
pub struct Ground<'a> {
    /// Chunks per side.
    pub chunks: UVec2,
    pub spacing: f32,
    /// Place of the first sample.
    pub origin: Vec2,
    /// Lowest and highest point of a chunk.
    pub heights: &'a dyn Fn(UVec2) -> (f32, f32),
}

impl Ground<'_> {
    fn distance(&self, eye: Vec3, first: UVec2, side: u32, heights: (f32, f32)) -> f32 {
        let min = self.origin + first.as_vec2() * self.spacing;
        let max = min + side as f32 * self.spacing;
        lod::distance(eye, min.extend(heights.0), max.extend(heights.1))
    }
}

/// The patches around `eye` (in the space of the terrain), where the relief goes flat at
/// `end` metres. The chunks they stand for are left out by the caller: `lods` tells which,
/// with [`DIVIDED`]. Those next to them are drawn with all their samples.
pub fn patches(ground: &Ground, eye: Vec3, end: f32, lods: &mut [u8]) -> Vec<Patch> {
    let mut patches = Vec::new();
    let at = |chunk: UVec2| (chunk.y * ground.chunks.x + chunk.x) as usize;
    let smallest = (SMALLEST * QUADS as f32 / ground.spacing).ceil().max(1.0) as u32;
    let smallest = smallest.next_power_of_two().min(CHUNK_QUADS);
    let mut divided = Vec::new();
    for y in 0..ground.chunks.y {
        for x in 0..ground.chunks.x {
            let chunk = UVec2::new(x, y);
            let heights = (ground.heights)(chunk);
            if ground.distance(eye, chunk * CHUNK_QUADS, CHUNK_QUADS, heights) < end {
                divide(ground, eye, end, smallest, heights, chunk * CHUNK_QUADS, CHUNK_QUADS, &mut patches);
                divided.push(chunk);
            }
        }
    }
    for chunk in &divided {
        for y in chunk.y.saturating_sub(1)..(chunk.y + 2).min(ground.chunks.y) {
            for x in chunk.x.saturating_sub(1)..(chunk.x + 2).min(ground.chunks.x) {
                lods[at(UVec2::new(x, y))] = 0;
            }
        }
    }
    let quads: std::collections::HashMap<(UVec2, u32), i32> = patches.iter().map(|p| ((p.origin, p.side), p.quad)).collect();
    let quad_at = |cell: IVec2| {
        let cell = cell.cmpge(IVec2::ZERO).all().then(|| cell.as_uvec2())?;
        (0..=CHUNK_QUADS.ilog2()).find_map(|power| quads.get(&(cell >> power << power, 1 << power)).copied())
    };
    for patch in &mut patches {
        let (first, side) = (patch.origin.as_ivec2(), patch.side as i32);
        let sides = [IVec2::new(-1, 0), IVec2::new(side, 0), IVec2::new(0, -1), IVec2::new(0, side)];
        // Elsewhere there is a chunk with all its samples, or nothing.
        patch.around = sides.map(|to| quad_at(first + to).unwrap_or(0));
    }
    for chunk in divided {
        lods[at(chunk)] = DIVIDED;
    }
    patches
}

/// In the levels of the chunks: this one is drawn by its patches.
pub const DIVIDED: u8 = u8::MAX;

#[allow(clippy::too_many_arguments)]
fn divide(ground: &Ground, eye: Vec3, end: f32, smallest: u32, heights: (f32, f32), origin: UVec2, side: u32, out: &mut Vec<Patch>) {
    if side > smallest && ground.distance(eye, origin, side, heights) < end.min(SPLIT * side as f32 * ground.spacing) {
        let half = side / 2;
        for corner in [UVec2::ZERO, UVec2::X, UVec2::Y, UVec2::ONE] {
            divide(ground, eye, end, smallest, heights, origin + corner * half, half, out);
        }
        return;
    }
    // Even where the relief has gone flat: a smaller patch never has larger quads, or a side
    // of its neighbour would have to meet two sizes at once.
    let quad = side.ilog2() as i32 - QUADS.ilog2() as i32;
    out.push(Patch { origin, side, quad, around: [0; 4] });
}

/// Where a vertex of a patch is, in samples of the terrain. `p`: its place in the patch,
/// in quads. The shader has the same rule (`near_cell`).
#[cfg(test)]
pub fn cell(patch: &Patch, p: UVec2) -> Vec2 {
    let quads = (patch.side as f32 / (patch.quad as f32).exp2()) as u32;
    let snap = |value: u32, neighbor: i32| {
        let step = ((neighbor - patch.quad) as f32).exp2().max(1.0);
        let steps = value as f32 / step;
        (if value > quads / 2 { steps.ceil() } else { steps.floor() }) * step
    };
    let mut at = p.as_vec2();
    if p.x == 0 {
        at.y = snap(p.y, patch.around[0]);
    } else if p.x == quads {
        at.y = snap(p.y, patch.around[1]);
    }
    if p.y == 0 {
        at.x = snap(p.x, patch.around[2]);
    } else if p.y == quads {
        at.x = snap(p.x, patch.around[3]);
    }
    patch.origin.as_vec2() + at * (patch.quad as f32).exp2()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const FLAT: Ground = Ground { chunks: UVec2::new(4, 4), spacing: 2.0, origin: Vec2::new(-256.0, -256.0), heights: &|_| (0.0, 0.0) };

    #[test]
    fn the_quads_are_small_near_and_the_terrains_own_far() {
        let mut lods = [3; 16];
        let eye = Vec3::new(10.0, 10.0, 1.7);
        let patches = patches(&FLAT, eye, 64.0, &mut lods);
        assert!(patches.len() < 160, "{} patches", patches.len());
        // They cover the divided chunks, each square once.
        let area: u32 = patches.iter().map(|p| p.side * p.side).sum();
        let divided = lods.iter().filter(|&&lod| lod == DIVIDED).count() as u32;
        assert_eq!(area, divided * CHUNK_QUADS * CHUNK_QUADS);
        assert_eq!(divided, 4);
        assert!(lods.iter().all(|&lod| lod == DIVIDED || lod == 0), "all the others are next to them");
        for patch in &patches {
            let distance = FLAT.distance(eye, patch.origin, patch.side, (0.0, 0.0));
            let quad = FLAT.spacing * (patch.quad as f32).exp2();
            assert!(quad <= (distance / 40.0).max(0.032) || distance >= 64.0, "{quad} m at {distance} m");
        }
        assert_eq!(patches.iter().map(|p| p.quad).min(), Some(-6), "3 cm");
    }

    #[test]
    fn who_flies_high_has_none() {
        let mut lods = [3; 16];
        assert!(patches(&FLAT, Vec3::new(0.0, 0.0, 70.0), 64.0, &mut lods).is_empty());
        assert_eq!(lods, [3; 16]);
    }

    /// Every edge of a triangle inside the ground belongs to two triangles.
    #[test]
    fn there_are_no_cracks() {
        for spacing in [0.5, 1.0, 2.0, 4.0] {
            for eye in [Vec3::new(3.0, 5.0, 1.7), Vec3::new(-0.1, 63.9, 0.5), Vec3::new(30.0, -41.0, 9.0)] {
                let ground = Ground { chunks: UVec2::splat(3), spacing, origin: Vec2::splat(-96.0 * spacing), heights: &|_| (0.0, 0.0) };
                let mut lods = [0; 9];
                let patches = patches(&ground, eye, 48.0, &mut lods);
                let mut edges: HashMap<([u32; 2], [u32; 2]), i32> = HashMap::new();
                for patch in &patches {
                    let (_, indices) = lod::grid(0);
                    let quads = QUADS;
                    assert_eq!(quads as f32, patch.side as f32 / (patch.quad as f32).exp2());
                    let vertex = |i: u16| {
                        let at = cell(patch, UVec2::new(i as u32 % (quads + 1), i as u32 / (quads + 1)));
                        (at * 64.0).as_uvec2().to_array()
                    };
                    for triangle in indices.chunks(3) {
                        let [a, b, c] = [vertex(triangle[0]), vertex(triangle[1]), vertex(triangle[2])];
                        if a == b || b == c || c == a {
                            continue;
                        }
                        for (from, to) in [(a, b), (b, c), (c, a)] {
                            *edges.entry((from, to)).or_default() += 1;
                            *edges.entry((to, from)).or_default() -= 1;
                        }
                    }
                }
                // Those that belong to one triangle are on the border of the divided chunks,
                // and there they are as long as a square of the terrain.
                for ((from, to), count) in edges {
                    if count == 0 {
                        continue;
                    }
                    let on_border = (0..2).any(|axis| from[axis] == to[axis] && from[axis] % (64 * CHUNK_QUADS) == 0);
                    let length = from[0].abs_diff(to[0]) + from[1].abs_diff(to[1]);
                    assert!(on_border && length % 64 == 0, "spacing {spacing}, eye {eye}: open edge {from:?} {to:?}");
                }
            }
        }
    }
}
