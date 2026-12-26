//! The part of Facet that does not depend on Bevy: DAG builder, hierarchy,
//! reference LOD selection and conformance checks.

// Re-exported: users of the core do not have to match the glam version.
pub use glam;

pub mod cut;
pub mod dag;
pub mod encode;
pub mod fallback;
pub mod format;
pub mod hierarchy;
pub mod leaves;
pub mod math;
pub mod residency;
pub mod tessellate;
pub mod testmesh;
pub mod validate;

#[cfg(test)]
mod tests;
