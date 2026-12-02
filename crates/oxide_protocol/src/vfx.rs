//! Effetti di particelle dall'editor (pannello Particles, control API).
//!
//! I valori dell'effetto si modificano con i metodi generici dei componenti
//! sul campo `definition` di `ParticleEffect`: se l'effetto viene da un file
//! `.oxfx`, il gioco riscrive il file (e gli altri effetti che lo usano si
//! aggiornano).

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Nessun parametro. Risponde con `Vec<`[`super::EffectRow`]`>`.
    pub const STATE: &str = "oxide.vfx.state";
    /// `{ "entity": id }`: l'effetto riparte da zero (nessuna particella).
    pub const RESTART: &str = "oxide.vfx.restart";
    /// [`super::SaveEffect`] → [`super::SavedEffect`]: la definizione
    /// dell'effetto in un file `.oxfx` del Content, che l'effetto poi usa.
    pub const SAVE: &str = "oxide.vfx.save";
}

/// Percorso del componente (per BRP e scene).
pub const PARTICLE_EFFECT: &str = "oxide_render::vfx::ParticleEffect";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EffectRow {
    pub entity: u64,
    pub name: String,
    /// File `.oxfx`; vuoto se la definizione è nel componente.
    pub effect: String,
    pub playing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SaveEffect {
    pub entity: u64,
    /// Percorso nel Content; senza, `effects/<nome>.oxfx`.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedEffect {
    pub path: String,
    pub file: String,
}
