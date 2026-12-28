//! The 3D noise of the clouds, generated on the CPU just once (no Bevy).
//!
//! A `SIZE³` RGBA8 texture that repeats on all sides:
//! - R: the shape of the cumulus, Perlin-Worley eroded by the Worley and equalized;
//! - G, B, A: Worley fbm at increasing frequencies (4, 8, 16 cells per side and
//!   octaves above), to erode the shape and for the details.
//!
//! The Worley is inverted (1 at the centre of the cells), as in the clouds of
//! Horizon Zero Dawn and of another engine.

/// Side of the texture in texels.
pub const SIZE: usize = 128;

/// An integer into a 32-bit hash (lowbias32).
fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

fn hash3(x: i32, y: i32, z: i32, seed: u32) -> u32 {
    hash((x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663) ^ (z as u32).wrapping_mul(83_492_791) ^ seed)
}

fn unit(h: u32) -> f32 {
    (h >> 8) as f32 / 16_777_216.0
}

/// Inverted Worley in [0, 1], with `freq` cells per side: repeats every 1.
pub fn worley(p: [f32; 3], freq: i32, seed: u32) -> f32 {
    let q = [p[0] * freq as f32, p[1] * freq as f32, p[2] * freq as f32];
    let cell = [q[0].floor() as i32, q[1].floor() as i32, q[2].floor() as i32];
    let mut best = f32::MAX;
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let c = [cell[0] + dx, cell[1] + dy, cell[2] + dz];
                let w = [c[0].rem_euclid(freq), c[1].rem_euclid(freq), c[2].rem_euclid(freq)];
                let h = hash3(w[0], w[1], w[2], seed);
                let point = [
                    c[0] as f32 + unit(h),
                    c[1] as f32 + unit(hash(h ^ 0x9e37_79b9)),
                    c[2] as f32 + unit(hash(h ^ 0x85eb_ca6b)),
                ];
                let d = [point[0] - q[0], point[1] - q[1], point[2] - q[2]];
                best = best.min(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
            }
        }
    }
    1.0 - best.sqrt().min(1.0)
}

fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn gradient(x: i32, y: i32, z: i32, seed: u32) -> [f32; 3] {
    // The 12 edges of the cube, as in improved Perlin.
    const G: [[f32; 3]; 12] = [
        [1., 1., 0.],
        [-1., 1., 0.],
        [1., -1., 0.],
        [-1., -1., 0.],
        [1., 0., 1.],
        [-1., 0., 1.],
        [1., 0., -1.],
        [-1., 0., -1.],
        [0., 1., 1.],
        [0., -1., 1.],
        [0., 1., -1.],
        [0., -1., -1.],
    ];
    G[(hash3(x, y, z, seed) % 12) as usize]
}

/// Perlin in about [-1, 1], with `freq` cells per side: repeats every 1.
pub fn perlin(p: [f32; 3], freq: i32, seed: u32) -> f32 {
    let q = [p[0] * freq as f32, p[1] * freq as f32, p[2] * freq as f32];
    let i = [q[0].floor() as i32, q[1].floor() as i32, q[2].floor() as i32];
    let f = [q[0] - i[0] as f32, q[1] - i[1] as f32, q[2] - i[2] as f32];
    let u = [fade(f[0]), fade(f[1]), fade(f[2])];
    let corner = |dx: i32, dy: i32, dz: i32| {
        let g = gradient((i[0] + dx).rem_euclid(freq), (i[1] + dy).rem_euclid(freq), (i[2] + dz).rem_euclid(freq), seed);
        g[0] * (f[0] - dx as f32) + g[1] * (f[1] - dy as f32) + g[2] * (f[2] - dz as f32)
    };
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let x00 = lerp(corner(0, 0, 0), corner(1, 0, 0), u[0]);
    let x10 = lerp(corner(0, 1, 0), corner(1, 1, 0), u[0]);
    let x01 = lerp(corner(0, 0, 1), corner(1, 0, 1), u[0]);
    let x11 = lerp(corner(0, 1, 1), corner(1, 1, 1), u[0]);
    lerp(lerp(x00, x10, u[1]), lerp(x01, x11, u[1]), u[2])
}

fn remap(v: f32, lo: f32, hi: f32, new_lo: f32, new_hi: f32) -> f32 {
    new_lo + (v - lo) / (hi - lo).max(1e-5) * (new_hi - new_lo)
}

/// The four channels of a point in [0, 1)³.
pub fn texel(p: [f32; 3]) -> [f32; 4] {
    let w: [f32; 6] = std::array::from_fn(|k| worley(p, 4 << k, 17 + k as u32));
    let fbm = |a: f32, b: f32, c: f32| a * 0.625 + b * 0.25 + c * 0.125;
    // Perlin fbm, 4 octaves, in [0, 1].
    let mut perlin_fbm = 0.0;
    let mut amplitude = 1.0;
    let mut total = 0.0;
    for octave in 0..4 {
        perlin_fbm += perlin(p, 4 << octave, 3 + octave as u32) * amplitude;
        total += amplitude;
        amplitude *= 0.5;
    }
    let perlin_fbm = (perlin_fbm / total * 0.5 + 0.5).clamp(0.0, 1.0);
    let worley_fbm = fbm(w[0], w[1], w[2]);
    let perlin_worley = remap(perlin_fbm, worley_fbm - 1.0, 1.0, 0.0, 1.0).clamp(0.0, 1.0);
    let erosion = [fbm(w[1], w[2], w[3]), fbm(w[2], w[3], w[4]), fbm(w[3], w[4], w[5])];
    // The shape already eroded by the Worley: the edges of the cumulus. It lies in a
    // narrow range (about 0.72..0.84): `generate` equalizes it.
    let shape = remap(perlin_worley, fbm(erosion[0], erosion[1], erosion[2]) - 1.0, 1.0, 0.0, 1.0).clamp(0.0, 1.0);
    [shape, erosion[0], erosion[1], erosion[2]]
}

/// The whole texture, RGBA8, in Z slices: `SIZE³ · 4` bytes. Uses `threads` threads.
///
/// The R channel (the shape) is equalized: the texel with the shape higher than
/// the k-th percent is worth k/100. So the coverage threshold is linear:
/// `coverage` 0.4 leaves about 40% of the volume cloudy.
pub fn generate(threads: usize) -> Vec<u8> {
    let slice = SIZE * SIZE * 4;
    let mut data = vec![0u8; SIZE * slice];
    let threads = threads.clamp(1, SIZE);
    let per_thread = SIZE.div_ceil(threads);
    std::thread::scope(|scope| {
        for (chunk_index, chunk) in data.chunks_mut(per_thread * slice).enumerate() {
            scope.spawn(move || {
                for (k, row) in chunk.chunks_mut(SIZE * 4).enumerate() {
                    fill_row(chunk_index * per_thread * SIZE + k, row);
                }
            });
        }
    });
    equalize_red(&mut data);
    data
}

/// [`generate`] where there is one thread, that draws the page too: a few milliseconds at a time.
#[cfg(target_arch = "wasm32")]
pub async fn generate_between_frames() -> Vec<u8> {
    use oxide_platform::time::{Duration, Instant};
    let mut data = vec![0u8; SIZE * SIZE * SIZE * 4];
    let mut since = Instant::now();
    for (k, row) in data.chunks_mut(SIZE * 4).enumerate() {
        fill_row(k, row);
        if since.elapsed() > Duration::from_millis(4) {
            oxide_platform::background::breathe().await;
            since = Instant::now();
        }
    }
    equalize_red(&mut data);
    data
}

/// The texels of a row along X; the rows go along Y, slice after slice.
fn fill_row(row: usize, out: &mut [u8]) {
    let at = |k: usize| (k as f32 + 0.5) / SIZE as f32;
    for (x, out) in out.chunks_mut(4).enumerate() {
        let t = texel([at(x), at(row % SIZE), at(row / SIZE)]);
        for c in 0..4 {
            out[c] = (t[c].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    }
}

/// Replaces the R channel with its rank, in [0, 255].
fn equalize_red(data: &mut [u8]) {
    let count = data.len() / 4;
    let mut histogram = [0usize; 256];
    for texel in data.chunks(4) {
        histogram[texel[0] as usize] += 1;
    }
    // Each value goes to the centre of its slice of the cumulative distribution.
    let mut map = [0u8; 256];
    let mut below = 0usize;
    for (value, &n) in histogram.iter().enumerate() {
        let middle = below as f32 + n as f32 * 0.5;
        map[value] = ((middle / count.max(1) as f32) * 255.0).round().clamp(0.0, 255.0) as u8;
        below += n;
    }
    for texel in data.chunks_mut(4) {
        texel[0] = map[texel[0] as usize];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_repeats_on_the_sides() {
        for &p in &[[0.1f32, 0.7, 0.3], [0.95, 0.02, 0.5], [0.0, 0.0, 0.0]] {
            let q = [p[0] + 1.0, p[1] - 1.0, p[2] + 2.0];
            assert!((worley(p, 8, 1) - worley(q, 8, 1)).abs() < 1e-4);
            assert!((perlin(p, 4, 1) - perlin(q, 4, 1)).abs() < 1e-4);
        }
    }

    #[test]
    fn channels_stay_in_zero_one_and_vary() {
        let mut low = [1.0f32; 4];
        let mut high = [0.0f32; 4];
        for i in 0..400 {
            let p = [unit(hash(i * 3)), unit(hash(i * 3 + 1)), unit(hash(i * 3 + 2))];
            let t = texel(p);
            for c in 0..4 {
                assert!((0.0..=1.0).contains(&t[c]), "channel {c}: {}", t[c]);
                low[c] = low[c].min(t[c]);
                high[c] = high[c].max(t[c]);
            }
        }
        // The raw shape (R) lies in a narrow range: `generate` equalizes it.
        for c in 0..4 {
            let wanted = if c == 0 { 0.08 } else { 0.3 };
            assert!(high[c] - low[c] > wanted, "channel {c} is almost constant: {}..{}", low[c], high[c]);
        }
    }

    #[test]
    fn whole_texture_has_the_equalized_shape() {
        let data = generate(4);
        assert_eq!(data.len(), SIZE * SIZE * SIZE * 4);
        // With the equalized shape, the threshold 1 - c leaves about c above.
        let count = data.len() / 4;
        for coverage in [0.2f32, 0.4, 0.6] {
            let threshold = ((1.0 - coverage) * 255.0) as u8;
            let above = data.chunks(4).filter(|t| t[0] > threshold).count() as f32 / count as f32;
            assert!((above - coverage).abs() < 0.08, "coverage {coverage}: above {above}");
        }
    }
}

