//! Facet: geometria virtualizzata.
//!
//! Le mesh vengono spezzate in cluster da al più 128 triangoli, organizzati in
//! un DAG di livelli di dettaglio con bordi bloccati ed errori monotoni. A
//! runtime si sceglie per ogni vista un taglio del DAG che proietta al più
//! circa un pixel di errore.
//!
//! - [`core`]: builder offline, formato, riferimenti CPU. Niente Bevy.
//! - [`graph`]: il modulo WESL della passata dei materiali per un materiale a
//!   grafo. Niente Bevy.
//! - [`FacetPlugin`]: rendering (feature `bevy`).

pub mod core;
pub mod graph;

#[cfg(feature = "bevy")]
mod readback;

#[cfg(feature = "bevy")]
mod asset;
#[cfg(feature = "bevy")]
mod bulk;
#[cfg(feature = "bevy")]
mod material;
#[cfg(feature = "bevy")]
mod plugin;
#[cfg(feature = "bevy")]
mod render;
#[cfg(feature = "bevy")]
mod streaming;
#[cfg(feature = "bevy")]
pub use streaming::StreamingStats;

#[cfg(feature = "bevy")]
pub use asset::{FacetAsset, FacetLoader, FacetMesh3d, FacetPageReader, FacetPageSource, FacetSources, PageData};
#[cfg(feature = "bevy")]
pub use bulk::{BulkInstance, FacetInstances};
#[cfg(feature = "bevy")]
pub use plugin::{FacetDebugView, FacetPlugin, FacetStats, FacetSupport};
#[cfg(feature = "bevy")]
pub use render::{FacetCounters, FacetShadowCounters};
