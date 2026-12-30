//! Facet: virtualized geometry.
//!
//! Meshes are split into clusters of at most 128 triangles, organized in
//! a DAG of levels of detail with locked borders and monotonic errors. At
//! runtime, for each view a cut of the DAG is chosen that projects at most
//! about one pixel of error.
//!
//! - [`core`]: offline builder, format, CPU references. No Bevy.
//! - [`graph`]: the WESL module of the material pass for a graph-based
//!   material. No Bevy.
//! - [`FacetPlugin`]: rendering (feature `bevy`).

pub mod core;
pub mod graph;

#[cfg(feature = "bevy")]
pub(crate) mod readback;

#[cfg(feature = "bevy")]
mod asset;
#[cfg(feature = "bevy")]
mod bulk;
#[cfg(feature = "bevy")]
mod far_shadows;
#[cfg(feature = "bevy")]
mod material;
#[cfg(feature = "bevy")]
pub(crate) use bulk::BulkInstances;
#[cfg(feature = "bevy")]
pub(crate) use material::graph_layout_entries;
#[cfg(feature = "bevy")]
pub(crate) use readback::ReadbackRing;
#[cfg(feature = "bevy")]
mod paint;
#[cfg(feature = "bevy")]
mod plugin;
#[cfg(feature = "bevy")]
pub(crate) mod render;
#[cfg(feature = "bevy")]
mod settled;
#[cfg(feature = "bevy")]
mod streaming;
#[cfg(feature = "bevy")]
mod texture_feedback;
#[cfg(feature = "bevy")]
pub use streaming::StreamingStats;

#[cfg(feature = "bevy")]
pub use asset::{FacetAsset, FacetLoader, FacetMesh3d, FacetPageReader, FacetPageSource, FacetSources, FacetUse, PageData, StaysMesh};
#[cfg(feature = "bevy")]
pub use bulk::{BulkInstance, FacetInstances, FarCopies, Foot, OnGround};
#[cfg(feature = "bevy")]
pub use plugin::{FacetDebugView, FacetPlugin, FacetStats, FacetSupport};
#[cfg(feature = "bevy")]
pub use render::{FacetCounters, FacetShadowCounters};
