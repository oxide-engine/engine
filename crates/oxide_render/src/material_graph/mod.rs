//! Materiali a grafo: un grafo di nodi (`.oxmat`) che diventa uno shader WESL
//! agganciato alle passate di `StandardMaterial` (vedi `docs/material-graph.md`).
//!
//! - [`core`]: modello, libreria di nodi, validazione e generazione del
//!   codice. Niente Bevy.
//! - `runtime` (feature `bevy`): gli asset, il componente [`GraphMaterial`] e
//!   il materiale di Bevy che usa lo shader generato.
//! - [`preview`] (feature `bevy`): l'anteprima per l'editor, renderizzata dal gioco.

pub mod core;

#[cfg(feature = "bevy")]
pub mod preview;
#[cfg(feature = "bevy")]
mod runtime;

#[cfg(feature = "bevy")]
pub use runtime::*;
