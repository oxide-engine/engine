//! Materiali a grafo: un grafo di nodi (`.oxmat`) che diventa uno shader WESL
//! agganciato alle passate di `StandardMaterial` (vedi `docs/material-graph.md`).
//!
//! - [`core`]: modello, libreria di nodi, validazione e generazione del
//!   codice. Niente Bevy.

pub mod core;
