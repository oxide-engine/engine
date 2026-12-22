//! Writes the data of a terrain (`.oxterraindata`) from two raw files: the heights,
//! in metres, and the weights of the layers. For terrains made outside the editor.
//!
//! ```text
//! cargo run -p oxide_terrain --example from_rasters -- <file.oxterrain> <heights.f32> <weights.u8>
//! ```
//!
//! Heights are little-endian `f32`, one per sample, row by row (X first, then Y);
//! weights are eight bytes per sample, one per layer. The size is the one of the
//! `.oxterrain` file. This is how the valley of the Landscape template was made
//! (`tools/forest_pack/valley.py`).

use oxide_protocol::terrain::{MAX_LAYERS, TerrainDef, data_path};
use oxide_terrain::core::{Scale, TerrainData};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, heights, weights] = args.as_slice() else {
        eprintln!("usage: from_rasters <file.oxterrain> <heights.f32> <weights.u8>");
        std::process::exit(2);
    };
    let def = TerrainDef::from_ron(&std::fs::read_to_string(file).expect("the terrain file")).expect("a terrain definition");
    let mut data = TerrainData::flat(&def);
    let scale = Scale::new(&def);
    let heights = std::fs::read(heights).expect("the heights");
    let weights = std::fs::read(weights).expect("the weights");
    let count = data.heights.len();
    assert_eq!((heights.len(), weights.len()), (count * 4, count * MAX_LAYERS), "the files do not match a terrain of {} samples", data.size);
    for (to, from) in data.heights.iter_mut().zip(heights.chunks_exact(4)) {
        *to = scale.value(f32::from_le_bytes([from[0], from[1], from[2], from[3]])).round() as u16;
    }
    for (to, from) in data.weights.iter_mut().zip(weights.chunks_exact(MAX_LAYERS)) {
        to.copy_from_slice(from);
        // The weights of a sample always add up to 255: what is missing goes to the first layer.
        let others: u32 = to[1..].iter().map(|w| *w as u32).sum();
        assert!(others <= 255, "the weights of a sample add up to {others}");
        to[0] = (255 - others) as u8;
    }
    let out = data.encode();
    println!("{} samples, {:.1} MB", data.size, out.len() as f64 / 1e6);
    std::fs::write(data_path(file), out).expect("writing the terrain data");
}
