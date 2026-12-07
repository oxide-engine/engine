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
//!   <Nome>.oxideprj     configurazione del progetto (TOML; prima oxide.toml)
//!   Content/            sorgenti (glTF, PNG, HDR...) e i loro sidecar `.oxmeta`
//!   .oxide/             cache locale, mai in git
//!     assets.json       database degli asset (rigenerabile con una scansione)
//!     imported/         processati indirizzati per contenuto + manifest.json
//!   Build/              output del packaging
//! ```

pub mod cvars;
pub mod db;
pub mod gltf;
pub mod guid;
pub mod kind;
pub mod manifest;
pub mod meta;
pub mod pack;
pub mod project;

pub use db::{AssetDatabase, AssetRecord, ScanReport};
pub use guid::AssetGuid;
pub use kind::{AssetKind, companion};
pub use manifest::{Manifest, ManifestEntry};
pub use meta::{AssetMeta, GltfSettings, TextureRole, TextureSettings};
pub use project::{BuildConfiguration, Project, ProjectConfig};

/// Percorso di un asset relativo alla cartella `Content`, sempre con `/`.
/// È anche il percorso logico con cui il gioco carica il processato.
pub type ContentPath = String;
