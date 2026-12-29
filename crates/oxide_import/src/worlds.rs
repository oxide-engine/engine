//! Large worlds in a packaged game (`docs/large-worlds.md`): in place of its tiles a level has
//! one file, with what is known of its objects and their text in pieces that are read when
//! somebody comes near ([`oxide_mosaic::ready`]).
//!
//! The file stays in the project's cache: the next time only the pieces whose objects changed
//! are made.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

use anyhow::{Context, anyhow, ensure};
use oxide_mosaic::ready::{self, Key};
use oxide_mosaic::{Index, Tile, grid};
use oxide_project::{AssetDatabase, AssetGuid, AssetKind, Manifest, Project};

/// The component that a large world has on one of its objects.
const LARGE_WORLD: &str = "oxide_runtime::mosaic::LargeWorld";

/// A level that is ready.
#[derive(Clone, Debug)]
pub struct World {
    /// Where the game finds it.
    pub path: String,
    pub file: PathBuf,
    pub source: AssetGuid,
    /// The folder of its tiles, which the game does not need.
    pub tiles: String,
    pub pieces: usize,
    /// How many of the pieces are those of the last time.
    pub kept: usize,
}

/// Makes the large worlds among these assets ready.
pub fn make(project: &Project, db: &AssetDatabase, among: &BTreeSet<AssetGuid>, manifest: &Manifest) -> anyhow::Result<Vec<World>> {
    let content = project.content_dir();
    let mut worlds = Vec::new();
    let mut levels: Vec<_> = db.assets.values().filter(|record| record.kind == AssetKind::Scene && among.contains(&record.guid)).collect();
    levels.sort_by(|a, b| a.path.cmp(&b.path));
    for record in levels {
        let text = std::fs::read_to_string(content.join(&record.path)).with_context(|| record.path.clone())?;
        if !text.contains(LARGE_WORLD) {
            continue;
        }
        let tiles = grid::tiles_folder(&record.path);
        let index = index_of(project, &record.path, &text)?;
        let radii = radii_of(project, manifest, &index);
        let folder = project.cache_dir().join("worlds");
        std::fs::create_dir_all(&folder)?;
        let file = folder.join(format!("{}.{}", record.guid, ready::EXTENSION));
        let old = std::fs::read(&file).ok();
        let made = ready::make(&index, &radii, old.as_deref(), key).map_err(|err| anyhow!("{}: {err}", record.path))?;
        if old.as_ref() != Some(&made.bytes) {
            let new = file.with_extension("new");
            std::fs::write(&new, &made.bytes)?;
            std::fs::rename(&new, &file)?;
        }
        worlds.push(World { path: ready::file_of(&record.path), file, source: record.guid, tiles, pieces: made.pieces, kept: made.kept });
    }
    Ok(worlds)
}

fn key(text: &str) -> Key {
    let mut key = Key::default();
    key.copy_from_slice(&blake3::hash(text.as_bytes()).as_bytes()[..16]);
    key
}

/// Everything the files of a level say. A tile that cannot be read stops the package: the game
/// would be without what stands in it.
fn index_of(project: &Project, level: &str, text: &str) -> anyhow::Result<Index> {
    let content = project.content_dir();
    let mut index = Index::default();
    index.set(None, text.into()).map_err(|err| anyhow!("{level}: {err}"))?;
    let files = oxide_project::companion_files(&content, level);
    // The side of the tiles is in their names; a game does not care which one it is.
    let sides = std::iter::successors(Some(grid::LARGEST), |side| Some(side / 2.0)).take_while(|side| *side >= grid::SMALLEST);
    let names: Vec<&str> = files.iter().filter_map(|file| file.rsplit('/').next()).collect();
    let side = sides.into_iter().find(|side| names.iter().all(|name| Tile::from_file(name, *side).is_some())).unwrap_or(grid::SMALLEST);
    for (file, name) in files.iter().zip(&names) {
        let tile = Tile::from_file(name, side);
        ensure!(tile.is_some(), "{file} is not the name of a tile");
        let text = std::fs::read_to_string(content.join(file)).with_context(|| file.clone())?;
        index.set(tile, text.into()).map_err(|err| anyhow!("{file}: {err}"))?;
    }
    Ok(index)
}

/// How far every model of the level goes from its origin, as the game would work it out.
fn radii_of(project: &Project, manifest: &Manifest, index: &Index) -> BTreeMap<String, f32> {
    let imported = project.imported_dir();
    let models: HashSet<&str> = index.objects().filter_map(|object| object.model).map(|word| index.word(word)).collect();
    let radius = |model: &str| {
        let bytes = std::fs::read(imported.join(&manifest.get(model)?.blob)).ok()?;
        let (low, high) = oxide_project::gltf::bounds(&oxide_project::gltf::parse_document(&bytes).ok()?)?;
        Some(low[0].abs().max(high[0].abs()).hypot(low[1].abs().max(high[1].abs())))
    };
    models.into_iter().filter_map(|model| Some((model.to_owned(), radius(model)?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{ImportOptions, Quality};
    use crate::package::pack_project;
    use oxide_project::pack::PackReader;

    fn object(number: u64, x: f32, name: &str) -> String {
        format!(
            "    {number}: (components: {{\n      \"bevy_ecs::name::Name\": {name:?},\n      \"bevy_transform::components::transform::Transform\": (translation: ({x:?}, 0.0, 0.0)),\n    }}),\n"
        )
    }

    #[test]
    fn a_large_world_is_packed_ready() {
        let root = std::env::temp_dir().join(format!("oxide_worlds_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = Project::create(&root, "Test").unwrap();
        let levels = project.content_dir().join("levels");
        std::fs::create_dir_all(levels.join("city.tiles")).unwrap();
        let whole = format!("(resources: {{}}, entities: {{\n    1: (components: {{ \"{LARGE_WORLD}\": (loading_range: 100.0) }}),\n}})");
        std::fs::write(levels.join("city.scn.ron"), &whole).unwrap();
        std::fs::write(levels.join("small.scn.ron"), "(resources: {}, entities: {})").unwrap();
        let write = |name: &str| {
            for (tile, first) in [("x0_y0", 0), ("x256_y0", 256), ("x-256_y0", -256)] {
                let objects: String = (0..8).map(|i| object((first + 1000 + i * 32) as u64, (first + i * 32) as f32, if first == 0 && i == 0 { name } else { "Lamp" })).collect();
                std::fs::write(levels.join(format!("city.tiles/{tile}.oxtile")), format!("(resources: {{}}, entities: {{\n{objects}}})")).unwrap();
            }
        };
        write("First");
        let options = ImportOptions { quality: Quality::UltraFast, force: false };
        let out = root.join("game.oxpak");
        let summary = pack_project(&project, &out, &options).unwrap();
        assert_eq!((summary.worlds.len(), summary.worlds[0].pieces, summary.worlds[0].kept), (1, 12, 0), "a piece every 64 m");

        let pack = PackReader::open(&out).unwrap();
        let paths: Vec<&str> = pack.index().entries.keys().map(String::as_str).filter(|path| path.starts_with("levels/")).collect();
        assert_eq!(paths, ["levels/city.oxworld", "levels/city.scn.ron", "levels/small.scn.ron"], "without the tiles");
        let read = |pack: &PackReader| {
            let entry = pack.get("levels/city.oxworld").unwrap();
            let end = ready::table_end(&pack.read_range(entry, 0, ready::HEAD as u64).unwrap()).unwrap();
            let level = ready::open(&pack.read_range(entry, 0, end).unwrap()).unwrap();
            let first = level.index.get(1000).unwrap().clone();
            let place = level.pieces.place(first.piece.unwrap()).unwrap();
            let text = level.pieces.text(first.piece.unwrap(), &pack.read_range(entry, place.start, place.end - place.start).unwrap()).unwrap();
            (level.index.len(), text[first.body.start as usize..first.body.end as usize].contains("\"First\""))
        };
        assert_eq!(read(&pack), (24, true));
        drop(pack);

        // One object changes: one piece is made again.
        write("Another");
        let summary = pack_project(&project, &out, &options).unwrap();
        assert_eq!((summary.worlds[0].pieces, summary.worlds[0].kept), (12, 11));
        assert_eq!(read(&PackReader::open(&out).unwrap()), (24, false));

        std::fs::write(levels.join("city.tiles/x0_y0.oxtile"), "(entities: {").unwrap();
        let err = pack_project(&project, &out, &options).unwrap_err();
        assert!(format!("{err:#}").contains("city.tiles/x0_y0.oxtile"), "{err:#}");
        std::fs::remove_dir_all(&root).ok();
    }
}
