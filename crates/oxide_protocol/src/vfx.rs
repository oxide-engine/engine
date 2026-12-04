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
    /// [`super::PreviewParams`] → [`super::PreviewReply`]: un effetto da solo,
    /// anche non salvato, reso fuori dalla scena. Va richiamato a intervalli:
    /// senza richieste il gioco smonta l'anteprima.
    pub const PREVIEW: &str = "oxide.vfx.preview";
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
pub struct PreviewParams {
    /// Il documento che chiede: ognuno ha il suo studio.
    pub session: String,
    /// RON dell'effetto (quello di un `.oxfx`).
    pub effect: String,
    /// Pixel dell'immagine.
    pub size: [u32; 2],
    /// Orbita della camera: gradi, distanza in metri e punto guardato.
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub target: [f32; 3],
    pub paused: bool,
    /// 1 = tempo reale.
    pub speed: f32,
    /// Un effetto che finisce da solo ricomincia.
    pub looping: bool,
    pub floor: bool,
    /// Quando cambia, l'effetto riparte da zero.
    pub restart: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PreviewReply {
    /// Il blocco con l'ultima immagine (BGRA, vedi [`crate::shared_image`]);
    /// vuoto finché non ce n'è una.
    pub shared: String,
    /// Cambia a ogni immagine nuova.
    pub frame: u64,
    /// Particelle vive.
    pub alive: u32,
    /// Secondi dall'ultima partenza.
    pub time: f32,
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
