//! Rendering di Oxide.
//!
//! - [`facet`]: geometria virtualizzata (cluster, DAG di LOD, streaming).
//!
//! Con `default-features = false` il crate non dipende da Bevy e offre solo
//! `facet::core`: lo usano l'import degli asset, la CLI e l'editor.

pub mod facet;
