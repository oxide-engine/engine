//! Parte di Facet che non dipende da Bevy: builder del DAG, gerarchia,
//! selezione del LOD di riferimento e controlli di conformità.

pub mod cut;
pub mod dag;
pub mod hierarchy;
pub mod math;
pub mod testmesh;
pub mod validate;

#[cfg(test)]
mod tests;
