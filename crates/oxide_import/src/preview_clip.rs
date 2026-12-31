//! A clip that is not in Content, ready for the preview of the editor: the same change of axes
//! of the import, in a file that the game reads (`oxide_protocol::animation::PREVIEW_FOLDER`).

use crate::axes::{Frame, convert, glb_bin, write_glb};
use anyhow::{Context as _, ensure};
use serde_json::Value;
use std::path::Path;
use std::time::SystemTime;

/// How many stay in the folder: the last ones, for who goes back and forth between two takes.
const KEPT: usize = 40;

/// Converts `source`, a `.glb` or a `.gltf`, into `folder`, and gives the name of the file and
/// the names of its animations. The name comes from the content: the same clip is converted
/// once, and one that changed is another file.
pub fn prepare(source: &Path, folder: &Path) -> anyhow::Result<(String, Vec<String>)> {
    let bytes = std::fs::read(source).with_context(|| format!("cannot read {}", source.display()))?;
    let name = format!("{}.glb", &blake3::hash(&bytes).to_hex()[..20]);
    let is_glb = bytes.starts_with(b"glTF");
    let mut doc: Value = if is_glb {
        let word = |at: usize| bytes.get(at..at + 4).map(|word| u32::from_le_bytes(word.try_into().unwrap_or_default()) as usize);
        let length = word(12).context("the file is cut short")?;
        serde_json::from_slice(bytes.get(20..20 + length).context("the file is cut short")?)?
    } else {
        serde_json::from_slice(&bytes)?
    };
    let animations: Vec<String> = doc["animations"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, animation)| animation["name"].as_str().map_or_else(|| index.to_string(), str::to_owned))
        .collect();
    ensure!(!animations.is_empty(), "{} has no animations", source.display());
    let out = folder.join(&name);
    if !out.exists() {
        let beside = source.parent().unwrap_or(Path::new("."));
        let bin = is_glb.then(|| glb_bin(&bytes)).flatten();
        let packed = convert(&mut doc, bin, Frame::default(), &|uri| std::fs::read(beside.join(uri)).with_context(|| format!("cannot read {uri}")))?;
        std::fs::create_dir_all(folder)?;
        let new = folder.join(format!("{name}.{}.new", std::process::id()));
        std::fs::write(&new, write_glb(&doc, &packed)?)?;
        std::fs::rename(&new, &out)?;
        sweep(folder);
    }
    Ok((name, animations))
}

fn sweep(folder: &Path) {
    let mut files: Vec<(SystemTime, std::path::PathBuf)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    files.sort();
    for (_, path) in files.iter().rev().skip(KEPT) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_clip_is_converted_once() {
        let folder = std::env::temp_dir().join(format!("oxide_preview_clip_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let bin: Vec<u8> = [0.0f32, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 2.0].iter().flat_map(|number| number.to_le_bytes()).collect();
        let doc = json!({
            "asset": { "version": "2.0" }, "scenes": [{ "nodes": [0] }], "nodes": [{ "name": "Hips", "translation": [0, 1, 0] }],
            "animations": [{ "name": "walk", "samplers": [{ "input": 0, "output": 1 }], "channels": [{ "sampler": 0, "target": { "node": 0, "path": "translation" } }] }],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0], "max": [1] },
                { "bufferView": 1, "componentType": 5126, "count": 2, "type": "VEC3" }],
            "bufferViews": [{ "buffer": 0, "byteLength": 8 }, { "buffer": 0, "byteOffset": 8, "byteLength": 24 }],
            "buffers": [{ "byteLength": 32 }],
        });
        let source = folder.join("take.glb");
        std::fs::write(&source, write_glb(&doc, &bin).unwrap()).unwrap();
        let (name, animations) = prepare(&source, &folder.join("out")).unwrap();
        assert_eq!(animations, ["walk"]);
        let first = std::fs::metadata(folder.join("out").join(&name)).unwrap().modified().unwrap();
        assert_eq!(prepare(&source, &folder.join("out")).unwrap().0, name);
        assert_eq!(std::fs::metadata(folder.join("out").join(&name)).unwrap().modified().unwrap(), first);
        // Forward in glTF is Z, here it is X; up is Z.
        let bytes = std::fs::read(folder.join("out").join(&name)).unwrap();
        let bin = glb_bin(&bytes).unwrap();
        let numbers: Vec<f32> = bin.chunks_exact(4).map(|word| f32::from_le_bytes(word.try_into().unwrap())).collect();
        assert!(numbers.windows(3).any(|at| at == [2.0, 0.0, 1.0]), "{numbers:?}");
        std::fs::write(&source, write_glb(&json!({ "asset": { "version": "2.0" } }), &[]).unwrap()).unwrap();
        assert!(prepare(&source, &folder.join("out")).unwrap_err().to_string().contains("no animations"));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
