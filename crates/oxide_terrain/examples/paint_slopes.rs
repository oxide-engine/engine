//! Paints the layers of a terrain from its shape: meadow where it is gentle,
//! climbing the slopes in patches; scree under the cliffs; rock where it is
//! steep, in lighter and darker strata. Layers painted by hand that are not
//! named here (a path, the floor of a wood) stay as they are, and the others
//! share what those leave.
//!
//! ```text
//! cargo run -p oxide_terrain --example paint_slopes -- <file.oxterrain> Meadow Rock Scree "Dark Rock"
//! ```
//!
//! The four names are the layers for meadow, rock, scree and dark rock. This is
//! how the valley of the Landscape template got its slopes.

use bevy::math::{UVec2, Vec2};
use oxide_protocol::terrain::{TerrainDef, data_path};
use oxide_terrain::core::{Scale, TerrainData};

fn hash(x: i32, y: i32, salt: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9e37_79b1) ^ (y as u32).wrapping_mul(0x85eb_ca77) ^ salt.wrapping_mul(0xc2b2_ae3d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    (h >> 8) as f32 / (1u32 << 24) as f32
}

/// Smooth noise in 0..1, one bump every `size` metres, two layers.
fn noise(p: Vec2, size: f32, salt: u32) -> f32 {
    let octave = |p: Vec2, salt: u32| {
        let cell = p.floor();
        let f = p - cell;
        let f = f * f * (Vec2::splat(3.0) - 2.0 * f);
        let c = |dx: i32, dy: i32| hash(cell.x as i32 + dx, cell.y as i32 + dy, salt);
        let low = c(0, 0) + (c(1, 0) - c(0, 0)) * f.x;
        let high = c(0, 1) + (c(1, 1) - c(0, 1)) * f.x;
        low + (high - low) * f.y
    };
    octave(p / size, salt) * 0.65 + octave(p / size * 2.9 + Vec2::new(17.3, 5.1), salt ^ 0x55) * 0.35
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, meadow, rock, scree, dark] = args.as_slice() else {
        eprintln!("usage: paint_slopes <file.oxterrain> <meadow layer> <rock layer> <scree layer> <dark rock layer>");
        std::process::exit(2);
    };
    let def = TerrainDef::from_ron(&std::fs::read_to_string(file).expect("the terrain file")).expect("a terrain definition");
    let layer = |name: &String| def.layers.iter().position(|l| &l.name == name).unwrap_or_else(|| panic!("no layer named {name}"));
    let (meadow, rock, scree, dark) = (layer(meadow), layer(rock), layer(scree), layer(dark));
    let ours = [meadow, rock, scree, dark];
    let data_file = data_path(file);
    let mut data = TerrainData::decode(&std::fs::read(&data_file).expect("the terrain data")).expect("terrain data");
    let scale = Scale::new(&def);
    let mut share = [0.0f64; 4];
    for y in 0..data.size.y {
        for x in 0..data.size.x {
            let i = data.index(x, y);
            let p = scale.origin + UVec2::new(x, y).as_vec2() * scale.spacing;
            let height = scale.height(data.heights[i]);
            let steep = data.slope(&scale, x, y).length().atan().to_degrees();
            // The meadow climbs in patches: here up to 24 degrees, there up to 38, and
            // less the higher one goes.
            let reach = 31.0 + (noise(p, 46.0, 1) - 0.5) * 22.0 - smoothstep(45.0, 110.0, height) * 9.0;
            let grass = 1.0 - smoothstep(reach - 5.0, reach + 5.0, steep);
            // Scree: the band just steeper than the meadow, under the cliffs, in tongues.
            let tongues = noise(p, 28.0, 2);
            let debris = smoothstep(reach - 3.0, reach + 4.0, steep) * (1.0 - smoothstep(reach + 8.0, reach + 17.0, steep)) * smoothstep(0.25, 0.6, tongues);
            let stone = (1.0 - grass - debris).max(0.0);
            // Strata: bands that follow the height, bent by a wide noise.
            let band = ((height * 0.16 + noise(p, 70.0, 3) * 5.5).sin() * 0.5 + 0.5) * 0.7 + noise(p, 19.0, 4) * 0.3;
            let darker = smoothstep(0.42, 0.62, band);
            let wanted = [grass, stone * (1.0 - darker), debris, stone * darker];
            // What the layers painted by hand leave.
            let weights = &mut data.weights[i];
            let kept: u32 = (0..weights.len()).filter(|l| !ours.contains(l)).map(|l| weights[l] as u32).sum();
            let free = 255u32.saturating_sub(kept) as f32;
            let total: f32 = wanted.iter().sum::<f32>().max(1e-6);
            let mut given = 0u32;
            for (k, &l) in ours.iter().enumerate() {
                let w = (wanted[k] / total * free).round().min(free - given as f32).max(0.0) as u32;
                weights[l] = w as u8;
                given += w;
                share[k] += w as f64;
            }
            // Rounding: the remainder goes to the largest of ours.
            let rest = (free as u32).saturating_sub(given);
            if rest > 0 {
                let largest = ours.iter().copied().max_by_key(|&l| weights[l]).expect("four layers");
                weights[largest] = weights[largest].saturating_add(rest as u8);
            }
        }
    }
    std::fs::write(&data_file, data.encode()).expect("writing the terrain data");
    let all: f64 = (data.size.x * data.size.y) as f64 * 255.0;
    println!("meadow {:.0}%, rock {:.0}%, scree {:.0}%, dark rock {:.0}%", share[0] / all * 100.0, share[1] / all * 100.0, share[2] / all * 100.0, share[3] / all * 100.0);
}
