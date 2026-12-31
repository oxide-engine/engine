//! Project and asset database of Oxide.
//!
//! This crate depends on neither Bevy nor GPUI: it is used by the CLI, the build,
//! the editor (which reads the database directly) and the runtime (which reads
//! only the manifest of the processed assets).
//!
//! Layout of a project:
//!
//! ```text
//! MyGame/
//!   <Name>.oxideprj      project configuration (TOML)
//!   Content/            sources (glTF, PNG, HDR…), and `.oxassets`: GUIDs and
//!                       import settings of every asset (`registry`)
//!   .oxide/             local cache, never in git
//!     index.db          asset index: hashes, dependencies, search (SQLite)
//!     imported/         processed assets addressed by content + manifest.json
//!   Build/              packaging output
//! ```

pub mod collision;
pub mod cvars;
#[cfg(feature = "index")]
pub mod db;
pub mod git;
pub mod gltf;
pub mod guid;
pub mod kind;
pub mod manifest;
pub mod pack;
pub mod project;
pub mod registry;

#[cfg(feature = "index")]
pub use db::{AssetDatabase, AssetRecord, ScanReport, SearchHit};
pub use collision::{CollisionMode, CollisionSettings};
pub use guid::AssetGuid;
pub use kind::{AssetKind, companion_files, is_data_folder, companions};
pub use manifest::{Manifest, ManifestEntry};
pub use registry::{AssetMeta, AssetRegistry, GltfSettings, ModelAxes, Pivot, SplatAxes, SplatSettings, TextureRole, TextureSettings, VectorSource};
pub use project::{BuildConfiguration, DEFAULT_GAME_ICON, Project, ProjectConfig};

/// Path of an asset relative to the `Content` folder, always with `/`.
/// It is also the logical path the game uses to load the processed asset.
pub type ContentPath = String;

/// How the name of a texture ends in a processed glTF. It is the texture whose name ends in
/// `.ktx2` instead, and says that it may load with its small mips alone: the renderer
/// brings the large ones when they are seen (`oxide_render::texture_streaming`).
pub const STREAMED_TEXTURE: &str = ".stream.ktx2";

/// How the name of the tiles of a virtual texture ends: they are next to its `.ktx2`, which
/// has only the small levels (`oxide_render::texture_files::tiles`).
pub const VIRTUAL_TEXTURE: &str = ".vt";

/// The tiles of a processed texture, if it is virtual (`a.ktx2` → `a.vt`).
pub fn texture_tiles(path: &str) -> Option<ContentPath> {
    path.strip_suffix(".ktx2").map(|stem| format!("{stem}{VIRTUAL_TEXTURE}"))
}

/// The asset behind the name a texture has in a processed glTF
/// (`a.stream.ktx2` → `a.ktx2`). `None` for any other asset.
pub fn streamed_texture(path: &str) -> Option<ContentPath> {
    path.strip_suffix(STREAMED_TEXTURE).map(|stem| format!("{stem}.ktx2"))
}
