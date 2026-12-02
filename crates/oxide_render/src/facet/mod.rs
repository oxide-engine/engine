//! Facet: geometria virtualizzata.
//!
//! Le mesh vengono spezzate in cluster da al più 128 triangoli, organizzati in
//! un DAG di livelli di dettaglio con bordi bloccati ed errori monotoni. A
//! runtime la GPU sceglie per ogni vista un taglio del DAG che proietta al più
//! circa un pixel di errore.
//!
//! - [`core`]: builder offline, formato, riferimenti CPU. Niente Bevy.

pub mod core;

#[cfg(feature = "bevy")]
mod plugin;
#[cfg(feature = "bevy")]
pub use plugin::{FacetPlugin, FacetSupport};
