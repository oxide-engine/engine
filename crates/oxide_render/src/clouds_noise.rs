//! Il rumore 3D delle nuvole, generato sulla CPU una volta sola (niente Bevy).
//!
//! Una texture `SIZE³` RGBA8 che si ripete su tutti i lati:
//! - R: Perlin-Worley (fbm di Perlin rimappato sul Worley): la forma dei cumuli;
//! - G, B, A: fbm di Worley a frequenze crescenti (4, 8, 16 celle per lato e
//!   ottave sopra), per erodere la forma e per i dettagli.
//!
//! Il Worley è invertito (1 al centro delle celle), come nelle nuvole di
//! Horizon Zero Dawn e di Unreal.

/// Lato della texture in texel.
pub const SIZE: usize = 128;

/// Un intero in un hash a 32 bit (lowbias32).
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

/// Worley invertito in [0, 1], con `freq` celle per lato: si ripete ogni 1.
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
    // I 12 spigoli del cubo, come nel Perlin migliorato.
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

/// Perlin in circa [-1, 1], con `freq` celle per lato: si ripete ogni 1.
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

/// I quattro canali di un punto in [0, 1)³.
pub fn texel(p: [f32; 3]) -> [f32; 4] {
    let w: [f32; 6] = std::array::from_fn(|k| worley(p, 4 << k, 17 + k as u32));
    let fbm = |a: f32, b: f32, c: f32| a * 0.625 + b * 0.25 + c * 0.125;
    // fbm di Perlin, 4 ottave, in [0, 1].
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
    [perlin_worley, fbm(w[1], w[2], w[3]), fbm(w[2], w[3], w[4]), fbm(w[3], w[4], w[5])]
}

/// La texture intera, RGBA8, in fette Z: `SIZE³ · 4` byte. Usa `threads` thread.
pub fn generate(threads: usize) -> Vec<u8> {
    let slice = SIZE * SIZE * 4;
    let mut data = vec![0u8; SIZE * slice];
    let threads = threads.clamp(1, SIZE);
    let per_thread = SIZE.div_ceil(threads);
    std::thread::scope(|scope| {
        for (chunk_index, chunk) in data.chunks_mut(per_thread * slice).enumerate() {
            scope.spawn(move || {
                for (local_z, layer) in chunk.chunks_mut(slice).enumerate() {
                    let z = chunk_index * per_thread + local_z;
                    for y in 0..SIZE {
                        for x in 0..SIZE {
                            let p = [(x as f32 + 0.5) / SIZE as f32, (y as f32 + 0.5) / SIZE as f32, (z as f32 + 0.5) / SIZE as f32];
                            let t = texel(p);
                            let o = (y * SIZE + x) * 4;
                            for c in 0..4 {
                                layer[o + c] = (t[c].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                            }
                        }
                    }
                }
            });
        }
    });
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn il_rumore_si_ripete_sui_lati() {
        for &p in &[[0.1f32, 0.7, 0.3], [0.95, 0.02, 0.5], [0.0, 0.0, 0.0]] {
            let q = [p[0] + 1.0, p[1] - 1.0, p[2] + 2.0];
            assert!((worley(p, 8, 1) - worley(q, 8, 1)).abs() < 1e-4);
            assert!((perlin(p, 4, 1) - perlin(q, 4, 1)).abs() < 1e-4);
        }
    }

    #[test]
    fn i_canali_stanno_in_zero_uno_e_variano() {
        let mut low = [1.0f32; 4];
        let mut high = [0.0f32; 4];
        for i in 0..400 {
            let p = [unit(hash(i * 3)), unit(hash(i * 3 + 1)), unit(hash(i * 3 + 2))];
            let t = texel(p);
            for c in 0..4 {
                assert!((0.0..=1.0).contains(&t[c]), "canale {c}: {}", t[c]);
                low[c] = low[c].min(t[c]);
                high[c] = high[c].max(t[c]);
            }
        }
        for c in 0..4 {
            assert!(high[c] - low[c] > 0.3, "il canale {c} è quasi costante: {}..{}", low[c], high[c]);
        }
    }

    #[test]
    fn la_texture_ha_la_dimensione_giusta() {
        // Una texture piccola con la stessa funzione: qui conta solo l'impaginazione.
        let data = generate(4);
        assert_eq!(data.len(), SIZE * SIZE * SIZE * 4);
        assert!(data.iter().any(|&b| b > 0));
    }
}

#[cfg(test)]
mod percentili {
    #[test]
    #[ignore]
    fn stampa_i_percentili() {
        let mut v: [Vec<f32>; 5] = Default::default();
        for i in 0..20000u32 {
            let p = [super::unit(super::hash(i * 3)), super::unit(super::hash(i * 3 + 1)), super::unit(super::hash(i * 3 + 2))];
            let t = super::texel(p);
            for c in 0..4 {
                v[c].push(t[c]);
            }
            let w = t[1] * 0.625 + t[2] * 0.25 + t[3] * 0.125;
            v[4].push(((t[0] - (w - 1.0)) / (2.0 - w)).clamp(0.0, 1.0));
        }
        for (c, values) in v.iter_mut().enumerate() {
            values.sort_by(f32::total_cmp);
            let q = |f: f32| values[((values.len() - 1) as f32 * f) as usize];
            println!("canale {c}: 10% {:.2} 30% {:.2} 50% {:.2} 70% {:.2} 90% {:.2}", q(0.1), q(0.3), q(0.5), q(0.7), q(0.9));
        }
    }
}
