//! Rendering of the scene from the editor: state for the Render Settings and
//! Lights panels, reflection probe bake.
//!
//! Values are changed with the generic component methods (BRP
//! `world.mutate_components`): these methods only provide what is needed to
//! find them and the actions that are not a field (bake).

use serde::{Deserialize, Serialize};

pub mod methods {
    /// No parameters. Replies with [`super::RenderState`].
    pub const STATE: &str = "oxide.render.state";
    /// [`super::BakeProbe`] → [`super::BakeStarted`]. The bake takes a few
    /// frames; when it is done the probe's `cubemap` field points to the file and
    /// [`super::RenderState::last_bake`] reports it.
    pub const BAKE_PROBE: &str = "oxide.render.bake_probe";
}

/// Path of the rendering settings component (for BRP and scenes).
pub const RENDER_SETTINGS: &str = "oxide_render::settings::RenderSettings";
pub const REFLECTION_PROBE: &str = "oxide_render::probes::ReflectionProbe";
pub const DECAL: &str = "oxide_render::decals::Decal";
pub const FOG_VOLUME: &str = "bevy_light::volumetric::FogVolume";
pub const DIRECTIONAL_LIGHT: &str = "bevy_light::directional_light::DirectionalLight";
pub const POINT_LIGHT: &str = "bevy_light::point_light::PointLight";
pub const SPOT_LIGHT: &str = "bevy_light::spot_light::SpotLight";
/// The picture a spot light projects.
pub const LIGHT_PATTERN: &str = "oxide_render::light_patterns::LightPattern";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BakeProbe {
    pub entity: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BakeStarted {
    /// Path in the Content of the cubemap the bake will write.
    pub cubemap: String,
    /// Where on disk, if the project is open in development.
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
    /// Lux for directional lights, lumens for the others.
    pub intensity: f32,
    /// sRGB, 0..1.
    pub color: [f32; 3],
    pub shadows: bool,
    /// Chosen as the sun of the physical sky.
    pub sun: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CameraRow {
    pub entity: u64,
    pub name: String,
    /// Has rendering settings of its own.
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

/// What is in the scene for rendering.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct RenderState {
    /// The entity with the global settings (without a camera), if there is one.
    pub global_settings: Option<u64>,
    /// The game's 3D cameras (not the editor's nor the internal ones).
    pub cameras: Vec<CameraRow>,
    pub lights: Vec<LightRow>,
    pub probes: Vec<EntityRow>,
    pub decals: Vec<EntityRow>,
    pub fog_volumes: Vec<EntityRow>,
    pub last_bake: ProbeBakeStatus,
}
