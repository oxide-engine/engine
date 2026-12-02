//! Rendering della scena dall'editor: stato per i pannelli Render Settings e
//! Lights, bake delle reflection probe.
//!
//! I valori si modificano con i metodi generici dei componenti (BRP
//! `world.mutate_components`): questi metodi danno solo ciò che serve a
//! trovarli e le azioni che non sono un campo (bake).

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Nessun parametro. Risponde con [`super::RenderState`].
    pub const STATE: &str = "oxide.render.state";
    /// [`super::BakeProbe`] → [`super::BakeStarted`]. Il bake dura qualche
    /// frame; a lavoro finito il campo `cubemap` della probe punta al file e
    /// [`super::RenderState::last_bake`] lo riporta.
    pub const BAKE_PROBE: &str = "oxide.render.bake_probe";
}

/// Percorso del componente delle impostazioni di rendering (per BRP e scene).
pub const RENDER_SETTINGS: &str = "oxide_render::settings::RenderSettings";
pub const REFLECTION_PROBE: &str = "oxide_render::probes::ReflectionProbe";
pub const DECAL: &str = "oxide_render::decals::Decal";
pub const FOG_VOLUME: &str = "bevy_light::volumetric::FogVolume";
pub const DIRECTIONAL_LIGHT: &str = "bevy_light::directional_light::DirectionalLight";
pub const POINT_LIGHT: &str = "bevy_light::point_light::PointLight";
pub const SPOT_LIGHT: &str = "bevy_light::spot_light::SpotLight";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BakeProbe {
    pub entity: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BakeStarted {
    /// Percorso nel Content della cubemap che il bake scriverà.
    pub cubemap: String,
    /// Dove sul disco, se il progetto è aperto in sviluppo.
    pub file: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    Directional,
    Point,
    Spot,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LightRow {
    pub entity: u64,
    pub name: String,
    pub kind: LightKind,
    /// Lux per le direzionali, lumen per le altre.
    pub intensity: f32,
    /// sRGB, 0..1.
    pub color: [f32; 3],
    pub shadows: bool,
    /// Scelta come sole del cielo fisico.
    pub sun: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CameraRow {
    pub entity: u64,
    pub name: String,
    /// Ha impostazioni di rendering sue.
    pub own_settings: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EntityRow {
    pub entity: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProbeBakeStatus {
    pub entity: Option<u64>,
    pub cubemap: String,
    pub finished: bool,
    pub error: Option<String>,
}

/// Cosa c'è nella scena per il rendering.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct RenderState {
    /// L'entità con le impostazioni globali (senza camera), se c'è.
    pub global_settings: Option<u64>,
    /// Le camere 3D del gioco (non quelle dell'editor né quelle interne).
    pub cameras: Vec<CameraRow>,
    pub lights: Vec<LightRow>,
    pub probes: Vec<EntityRow>,
    pub decals: Vec<EntityRow>,
    pub fog_volumes: Vec<EntityRow>,
    pub last_bake: ProbeBakeStatus,
}
