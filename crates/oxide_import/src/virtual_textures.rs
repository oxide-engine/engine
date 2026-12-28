//! Which textures of a project are virtual, and the two files of each.
//!
//! A virtual texture keeps on the GPU only the tiles that are seen
//! (`oxide_render::virtual_texture`). Its large levels go in a file of tiles
//! ([`oxide_project::VIRTUAL_TEXTURE`]) next to a KTX2 with the small ones.
//!
//! - The *Virtual Texture* setting of a texture says yes or no.
//! - Without it a texture is virtual when it has the texels of a square with the side of
//!   `[import] virtual_texture_size` and a model or a graph material uses it: these are the ones that
//!   read tiles. Whoever else loads it (the UI, a decal, a terrain layer) gets it whole.
//! - The pictures of a UDIM set (`skin.1001.png`, `skin.1002.png`, …) are one virtual
//!   texture, with the name of the first one.

use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;
use std::path::Path;

use oxide_project::{AssetDatabase, AssetGuid, AssetKind, AssetRecord};
use oxide_render::texture_files::tiles::{COARSE_SIDE, COARSE_SIDE_OF_SET, tiled_levels, udim_name, udim_place, whole_size};

/// Changes whenever the tiles change: it invalidates their blobs.
pub const TILES_VERSION: u32 = 1;
/// The side of the square from whose texels on a texture is virtual by itself, for the projects that do not say.
pub const DEFAULT_VIRTUAL_TEXTURE_SIZE: u32 = 8192;

/// The pictures of a UDIM set.
#[derive(Clone, Debug)]
pub struct UdimSet<'a> {
    pub columns: u32,
    pub rows: u32,
    /// Row by row; `None` where there is no picture.
    pub pictures: Vec<Option<&'a AssetRecord>>,
}

/// The UDIM sets of a project, by the picture 1001, and the pictures that are a part of one.
/// A set starts at 1001 and has at least another picture.
pub fn udim_sets(db: &AssetDatabase) -> (BTreeMap<AssetGuid, UdimSet<'_>>, HashSet<AssetGuid>) {
    let mut groups: BTreeMap<(&str, &str), Vec<([u32; 2], &AssetRecord)>> = BTreeMap::new();
    for record in db.assets.values().filter(|record| record.kind == AssetKind::Texture) {
        if let Some((before, number, after)) = udim_name(&record.path)
            && let Some(place) = udim_place(number)
        {
            groups.entry((before, after)).or_default().push((place, record));
        }
    }
    let (mut sets, mut parts) = (BTreeMap::new(), HashSet::new());
    for group in groups.into_values().filter(|group| group.len() > 1) {
        let Some(&(_, first)) = group.iter().find(|(place, _)| *place == [0, 0]) else { continue };
        let columns = group.iter().map(|(place, _)| place[0] + 1).max().unwrap_or(1);
        let rows = group.iter().map(|(place, _)| place[1] + 1).max().unwrap_or(1);
        let mut pictures = vec![None; (columns * rows) as usize];
        for ([column, row], record) in group {
            // Rows of UV space go up, rows of a texture go down.
            pictures[((rows - 1 - row) * columns + column) as usize] = Some(record);
            if record.guid != first.guid {
                parts.insert(record.guid);
            }
        }
        sets.insert(first.guid, UdimSet { columns, rows, pictures });
    }
    (sets, parts)
}

/// The sides of a picture, from the beginning of its file.
pub fn sides(path: &Path) -> Option<(u32, u32)> {
    if let Ok(sides) = image::ImageReader::open(path).and_then(|reader| reader.with_guessed_format()).map(|reader| reader.into_dimensions()) {
        return sides.ok();
    }
    let bytes = std::fs::read(path).ok()?;
    image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()
}

/// The sides of a picture after `max_size`.
fn reduced((width, height): (u32, u32), max_size: Option<u32>) -> (u32, u32) {
    match max_size {
        Some(max) if width.max(height) > max => {
            let scale = max as f32 / width.max(height) as f32;
            (((width as f32 * scale) as u32).max(1), ((height as f32 * scale) as u32).max(1))
        }
        _ => (width, height),
    }
}

/// The sides a virtual texture is imported with. `None` if it is not virtual.
///
/// `setting`: the *Virtual Texture* of the asset; `auto`: the side of the square from whose
/// texels on it is virtual by itself (0: never); `read_by_tiles`: a model or a graph material uses it.
pub fn virtual_size(sides: (u32, u32), max_size: Option<u32>, setting: Option<bool>, auto: u32, read_by_tiles: bool, set: bool) -> Option<(u32, u32)> {
    let (width, height) = reduced(sides, max_size);
    let by_itself = set || read_by_tiles && auto > 0 && u64::from(width) * u64::from(height) >= u64::from(auto).pow(2);
    if !setting.unwrap_or(by_itself) {
        return None;
    }
    let levels = tiled_levels(width, height, if set { COARSE_SIDE_OF_SET } else { COARSE_SIDE });
    (levels > 0).then(|| whole_size(width, height, levels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_texture_is_virtual_by_itself_when_it_is_large_and_somebody_reads_its_tiles() {
        let size = |side, setting, reads| virtual_size((side, side), None, setting, 4096, reads, false);
        assert_eq!(size(4096, None, true), Some((4096, 4096)));
        assert_eq!(size(2048, None, true), None);
        assert_eq!(size(4096, None, false), None, "a picture of the UI");
        assert_eq!(size(2048, Some(true), false), Some((2048, 2048)));
        assert_eq!(size(8192, Some(false), true), None);
        assert_eq!(size(512, Some(true), true), None, "there is nothing to cut");
        assert_eq!(virtual_size((8192, 8192), None, None, 0, true, false), None, "never by itself");
        assert_eq!(virtual_size((8192, 8192), Some(2048), None, 4096, true, false), None, "smaller once imported");
        assert_eq!(virtual_size((5000, 3000), None, None, 4096, true, false), None, "fewer texels");
        assert_eq!(virtual_size((6000, 3000), None, None, 4096, true, false).map(|(_, height)| height), Some(3008));
        assert_eq!(virtual_size((1024, 1024), None, None, 0, false, true), Some((1024, 1024)), "a UDIM set");
    }
}
