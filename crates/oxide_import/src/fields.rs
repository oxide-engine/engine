//! The distance fields of the models in a packaged game (`docs/patina.md`). The global light
//! is traced in them, and a game that does not find them makes them while it is played: until
//! then its light is not the right one. Here they are made once, with the package, for
//! everybody who plays the game.
//!
//! They are those of the models with virtual geometry, as a level asks for them. What depends
//! on the scene (a material of another kind on a model, a model made much smaller) the game
//! still makes by itself.

use std::collections::{BTreeSet, HashSet};
use std::fs::File;
use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::Context;
use oxide_project::{AssetDatabase, AssetGuid, AssetKind, Manifest, Project, gltf};
use oxide_render::facet::core::format::FacetFile;
use oxide_render::patina::core::made::{self, Book, Folder, Keep, Name, Things, Want};
use rayon::prelude::*;
use serde_json::Value;

pub struct Fields {
    /// All of them ([`Book`]).
    pub file: PathBuf,
    pub meshes: usize,
}

/// Makes the fields of the models among these assets, or takes those of the last time.
pub fn make(project: &Project, db: &AssetDatabase, among: &BTreeSet<AssetGuid>, manifest: &Manifest) -> anyhow::Result<Option<Fields>> {
    // What a terrain scatters is simpler than the same model placed by hand.
    let (mut scattered, mut placed) = (HashSet::new(), HashSet::new());
    for record in among.iter().filter_map(|guid| db.get(*guid)) {
        let users = if record.kind == AssetKind::Terrain { &mut scattered } else { &mut placed };
        users.extend(record.dependencies.iter().copied());
    }
    let imported = project.imported_dir();
    let mut wanted = Vec::new();
    for (path, entry) in manifest.entries.iter().filter(|(_, entry)| among.contains(&entry.source)) {
        let Some(model) = path.strip_suffix(".facet").and_then(|model| manifest.get(model)) else { continue };
        let bytes = std::fs::read(imported.join(&entry.blob)).with_context(|| path.clone())?;
        let (meshes, _) = FacetFile::read_meta(&bytes).with_context(|| path.clone())?;
        let doc = gltf::parse_document(&std::fs::read(imported.join(&model.blob)).with_context(|| path.clone())?)?;
        let scales = gltf::mesh_scales(&doc);
        let by_terrain = scattered.contains(&entry.source);
        for mesh in meshes.into_iter().filter(|mesh| mesh.fallback.indices.len() >= 3) {
            let Some((index, look)) = look_of(&doc, &mesh.name) else { continue };
            if look.blends {
                continue;
            }
            let want = Want { unit: made::metres(scales.get(index).copied().unwrap_or(1.0)), two_sided: look.two_sided, foliage: false, level: 0 };
            if !by_terrain || placed.contains(&entry.source) {
                wanted.push((mesh.fallback.clone(), want));
            }
            if by_terrain {
                wanted.push((mesh.fallback, Want { foliage: true, ..want }));
            }
        }
    }
    if wanted.is_empty() {
        return Ok(None);
    }

    let file = project.cache_dir().join("patina.oxfields");
    let old = File::open(&file).ok().and_then(|old| {
        Book::open(move |at, len| {
            let mut bytes = vec![0; len as usize];
            let mut done = 0;
            while done < bytes.len() {
                done += oxide_project::pack::read_at(&old, &mut bytes[done..], at + done as u64).ok().filter(|read| *read > 0)?;
            }
            Some(bytes)
        })
    });
    let folder = oxide_platform::folders::engine_cache("patina-cache").map(Folder);
    let shelf = Shelf { old, folder, used: Mutex::default() };
    let meshes = wanted.len();
    wanted.into_par_iter().for_each(|(mesh, want)| {
        made::make(mesh.positions, &mesh.indices, want, &shelf);
    });
    let Shelf { old, used, .. } = shelf;
    drop(old);
    let new = file.with_extension("new");
    std::fs::write(&new, Book::write(&used.into_inner().unwrap())?)?;
    std::fs::rename(&new, &file)?;
    Ok(Some(Fields { file, meshes }))
}

struct Look {
    two_sided: bool,
    blends: bool,
}

/// The mesh of the document that a mesh of the virtual geometry is of, and its material.
fn look_of(doc: &Value, name: &str) -> Option<(usize, Look)> {
    let (mesh, primitive) = name.strip_prefix("Mesh")?.split_once("/Primitive")?;
    let (mesh, primitive): (usize, usize) = (mesh.parse().ok()?, primitive.parse().ok()?);
    let material = doc["meshes"][mesh]["primitives"][primitive]["material"].as_u64().map_or(&Value::Null, |index| &doc["materials"][index as usize]);
    let look = Look { two_sided: material["doubleSided"].as_bool().unwrap_or(false), blends: material["alphaMode"].as_str() == Some("BLEND") };
    Some((mesh, look))
}

/// What there was is looked for in the last package and in the folder that the games on this
/// machine share; what is used is kept, in the file of this project only.
struct Shelf {
    old: Option<Book>,
    folder: Option<Folder>,
    used: Mutex<Things>,
}

impl Keep for Shelf {
    fn get(&self, mesh: u64, names: &[Name]) -> Things {
        let mut things = Things::new();
        {
            let used = self.used.lock().unwrap();
            things.extend(names.iter().filter_map(|name| Some((*name, used.get(name)?.clone()))));
        }
        if let Some(old) = &self.old {
            for name in names {
                if !things.contains_key(name) && let Some(bytes) = old.get(*name) {
                    things.insert(*name, bytes);
                }
            }
        }
        let missing: Vec<Name> = names.iter().filter(|name| !things.contains_key(name)).copied().collect();
        if !missing.is_empty() && let Some(folder) = &self.folder {
            things.extend(folder.get(mesh, &missing));
        }
        self.used.lock().unwrap().extend(things.iter().map(|(name, bytes)| (*name, bytes.clone())));
        things
    }

    fn put(&self, _: u64, things: Things, _: bool) {
        self.used.lock().unwrap().extend(things);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_material_of_a_mesh_says_how_its_light_is_kept() {
        let doc = serde_json::json!({
            "meshes": [{ "primitives": [{}] }, { "primitives": [{ "material": 1 }, { "material": 0 }] }],
            "materials": [{ "alphaMode": "BLEND" }, { "doubleSided": true }],
        });
        let look = |name: &str| look_of(&doc, name).map(|(mesh, look)| (mesh, look.two_sided, look.blends));
        assert_eq!(look("Mesh0/Primitive0"), Some((0, false, false)));
        assert_eq!(look("Mesh1/Primitive0"), Some((1, true, false)));
        assert_eq!(look("Mesh1/Primitive1"), Some((1, false, true)));
        assert_eq!(look("something"), None);
    }
}
