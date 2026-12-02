//! Parte di Facet che non dipende da Bevy: builder del DAG, gerarchia,
//! selezione del LOD di riferimento e controlli di conformità.

// Riesportato: chi usa il core non deve allineare la versione di glam.
pub use glam;

pub mod cut;
pub mod dag;
pub mod encode;
pub mod fallback;
pub mod format;
pub mod hierarchy;
pub mod math;
pub mod residency;
pub mod testmesh;
pub mod validate;

#[cfg(test)]
mod tests;
