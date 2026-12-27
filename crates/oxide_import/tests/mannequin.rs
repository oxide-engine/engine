//! The engine's characters use the Mannequin of the Third Person template, already
//! imported, from inside the executable (`oxide_runtime/assets/mannequin`).

use oxide_import::{ImportOptions, import};
use oxide_project::{AssetDatabase, Manifest, Project};
use std::path::{Path, PathBuf};

fn engine() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The description and the data of a `.glb`. The names in the first can be in another order: it
/// depends on which crates are compiled together (`preserve_order` of `serde_json`).
fn parts(glb: &[u8]) -> (serde_json::Value, &[u8]) {
    let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let (description, data) = glb[20..].split_at(length);
    (serde_json::from_slice(description).unwrap(), data)
}

/// When the import or the model changes: `OXIDE_BLESS=1 cargo test -p oxide_import --test mannequin`.
#[test]
fn the_mannequin_is_the_one_of_the_template() {
    let root = std::env::temp_dir().join(format!("oxide-mannequin-{}", std::process::id()));
    let project = Project::create(&root, "Mannequin").unwrap();
    let folder = project.content_dir().join("characters/mannequin");
    std::fs::create_dir_all(&folder).unwrap();
    let source = engine().join("templates/third_person/Content/characters/mannequin/Mannequin.glb");
    std::fs::copy(source, folder.join("Mannequin.glb")).unwrap();
    let (db, _) = AssetDatabase::scan(&project).unwrap();
    import(&project, &db, &ImportOptions::default()).unwrap();
    let manifest = Manifest::read(&project.imported_dir().join(oxide_project::manifest::MANIFEST_FILE)).unwrap();
    let blob = &manifest.get("characters/mannequin/Mannequin.glb").unwrap().blob;
    let imported = std::fs::read(project.imported_dir().join(blob)).unwrap();
    let _ = std::fs::remove_dir_all(&root);

    let builtin = engine().join("crates/oxide_runtime/assets/mannequin/Mannequin.glb");
    if std::env::var_os("OXIDE_BLESS").is_some() {
        std::fs::write(&builtin, &imported).unwrap();
    }
    assert!(parts(&std::fs::read(&builtin).unwrap()) == parts(&imported), "{} is not what the import writes now: run this test with OXIDE_BLESS=1", builtin.display());
}
