//! Progetto e database degli asset di Oxide.
//!
//! Questo crate non dipende né da Bevy né da GPUI: lo usano la CLI, la build,
//! l'editor (che legge il database direttamente) e il runtime (che legge solo
//! il manifest dei processati).
//!
//! Struttura di un progetto:
//!
//! ```text
//! MioGioco/
//!   <Nome>.oxideprj     configurazione del progetto (TOML)
//!   Content/            sources (glTF, PNG, HDR…), and `.oxassets`: GUIDs and
//!                       import settings of every asset (`registry`)
//!   .oxide/             local cache, never in git
//!     index.db          asset index: hashes, dependencies, search (SQLite)
//!     imported/         processati indirizzati per contenuto + manifest.json
//!   Build/              output del packaging
//! ```

pub mod cvars;
#[cfg(feature = "index")]
pub mod db;
pub mod gltf;
pub mod guid;
pub mod kind;
pub mod manifest;
pub mod pack;
pub mod project;
pub mod registry;

#[cfg(feature = "index")]
pub use db::{AssetDatabase, AssetRecord, ScanReport, SearchHit};
pub use guid::AssetGuid;
pub use kind::{AssetKind, companions};
pub use manifest::{Manifest, ManifestEntry};
pub use registry::{AssetMeta, AssetRegistry, GltfSettings, SplatAxes, SplatSettings, TextureRole, TextureSettings};
pub use project::{BuildConfiguration, Project, ProjectConfig};

/// Percorso di un asset relativo alla cartella `Content`, sempre con `/`.
/// È anche il percorso logico con cui il gioco carica il processato.
pub type ContentPath = String;
