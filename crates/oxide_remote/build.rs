//! The actor icons of the viewport (`src/editor/icons.rs`) are the editor's
//! SVGs (`crates/oxide_editor/assets/icons`, made from `docs/brand/icons`):
//! here they become 64×64 alpha masks that the game embeds, so it needs no
//! file at run time and the icons are always those of the editor.

use std::path::PathBuf;

/// Keep in step with `ActorIcon::svg` in `src/editor/icons.rs`.
const ICONS: &[&str] = &[
    "light-point",
    "light-spot",
    "light-directional",
    "camera",
    "cameraman",
    "camera-rail",
    "player-start",
    "audio",
    "particles",
    "splat",
    "decal",
    "probe",
    "fog",
    "procedural-graph",
    "sky",
    "zone-sphere",
    "zone-region",
    "flow-domain",
    "flow-source",
    "render-settings",
    "level-settings",
    "fixture",
    "projector",
    "laser",
    "player-first-person",
    "actor-trigger",
    "actor",
];

const SIZE: u32 = 64;

fn main() {
    // Read when the script runs, not when it is compiled: worktrees can share a build dir.
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let sources = manifest.join("../oxide_editor/assets/icons");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("set by cargo")).join("actor_icons");
    std::fs::create_dir_all(&out).expect("creating the folder of the actor icons");
    for name in ICONS {
        let path = sources.join(format!("{name}.svg"));
        println!("cargo::rerun-if-changed={}", path.display());
        let data = std::fs::read(&path).unwrap_or_else(|err| panic!("reading {}: {err}", path.display()));
        let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
        let mut pixmap = resvg::tiny_skia::Pixmap::new(SIZE, SIZE).expect("a non-empty picture");
        let size = tree.size();
        let scale = SIZE as f32 / size.width().max(size.height());
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        // The SVGs are masks: white, with the coverage in the alpha (the game tints them).
        let mask: Vec<u8> = pixmap.data().chunks_exact(4).flat_map(|pixel| [255, 255, 255, pixel[3]]).collect();
        std::fs::write(out.join(format!("{name}.rgba")), mask).expect("writing an actor icon");
    }
}
