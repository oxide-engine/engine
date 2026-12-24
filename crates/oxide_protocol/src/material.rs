//! Graph materials from the editor: compile state, live edits,
//! preview rendered by the game, assignment to a mesh.
//!
//! Graphs travel as RON text (the same as the `.oxmat` files): this
//! crate does not know their model, which lives in `oxide_render`.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// [`super::StatusParams`] → [`super::MaterialStatus`].
    pub const STATUS: &str = "oxide.material.status";
    /// [`super::SetLive`]: the game uses the given graph (or instance) instead
    /// of the file, until `null` arrives. This way the editor's edits show
    /// on the meshes of the scene before saving.
    pub const SET_LIVE: &str = "oxide.material.set_live";
    /// [`super::PreviewParams`] → [`super::PreviewReply`]. Must be called again
    /// at intervals: with no requests for a few seconds the game tears down
    /// the preview.
    pub const PREVIEW: &str = "oxide.material.preview";
    /// [`super::Assign`]: puts (or removes, with an empty path) the
    /// `GraphMaterial` component on an entity.
    pub const ASSIGN: &str = "oxide.material.assign";
    /// [`super::SlotsParams`] → [`super::Slots`]: the material slots of a
    /// model placed in the level (an asset instance).
    pub const SLOTS: &str = "oxide.material.slots";
}

/// Path of the component (for BRP and scenes).
pub const GRAPH_MATERIAL: &str = "oxide_render::material_graph::runtime::GraphMaterial";

/// The materials chosen for the slots of a model placed in the level,
/// `{ "slots": [{ "slot", "material" }] }`: saved with the level on the
/// instance, since the meshes of a glTF are not.
pub const MODEL_MATERIALS: &str = "oxide_runtime::material::ModelMaterials";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlotsParams {
    /// The asset instance.
    pub entity: u64,
    /// A mesh of the instance: the reply names its slot.
    #[serde(default)]
    pub part: Option<u64>,
}

/// A material of a glTF, which its meshes share.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Slot {
    /// The name of the glTF material.
    pub name: String,
    /// The material chosen for it (`.oxmat` or `.oxmatinst`), empty if none.
    pub material: String,
    /// How many meshes use it.
    pub meshes: usize,
    /// The material that came with the model, which the meshes show while
    /// `material` is empty. `None` when the game has not loaded it.
    pub imported: Option<ImportedMaterial>,
}

/// The material of a glTF as it was imported (not an asset of the Content).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ImportedMaterial {
    /// Base color, sRGB with alpha, 0..1.
    pub base_color: [f32; 4],
    /// Whether a texture paints the base color.
    pub textured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Slots {
    pub slots: Vec<Slot>,
    /// The slot of `part`, when it was asked.
    pub part_slot: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusParams {
    /// Path in the Content of the material or instance.
    pub path: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MaterialState {
    /// No mesh uses it (the game has not compiled it yet).
    #[default]
    Unused,
    /// The files are loading.
    Pending,
    Ready,
    /// Errors in the graph or the shader: the meshes get the error material.
    Failed,
}

/// An error or a warning of the graph, on the node that causes it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiagnosticRow {
    #[serde(default)]
    pub node: Option<u64>,
    #[serde(default)]
    pub pin: Option<String>,
    /// `false` = warning.
    pub error: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MaterialStatus {
    pub state: MaterialState,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<DiagnosticRow>,
    /// Hash of the generated WESL (hexadecimal), if compiled.
    #[serde(default)]
    pub shader: Option<String>,
    #[serde(default)]
    pub parameters: usize,
    #[serde(default)]
    pub textures: usize,
    #[serde(default)]
    pub uses_world_position_offset: bool,
    /// Entities of the scene that use this path.
    #[serde(default)]
    pub users: Vec<u64>,
    /// The game is using a live version instead of the file.
    #[serde(default)]
    pub live: bool,
    /// The estimated cost of the pixel shader, as the Shader Complexity view
    /// colours it; once compiled.
    #[serde(default)]
    pub cost: Option<ShaderCost>,
}

/// The estimated cost of a pixel shader: weighted operations counted on the
/// compiled shader, not a measure of the GPU (see `oxide_render::shader_cost`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct ShaderCost {
    /// Instructions plus the weighted texture samples: the number of the view.
    pub total: f32,
    pub instructions: f32,
    pub texture_samples: f32,
    /// `total` as a fraction of the scale of the view (1 = white).
    pub fraction: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SetLive {
    /// Path in the Content of the file that the live version replaces.
    pub path: String,
    /// RON of a graph (`.oxmat`, `.oxmatfn`); with `instance` absent and
    /// `graph` absent it goes back to the file.
    #[serde(default)]
    pub graph: Option<String>,
    /// RON of an instance (`.oxmatinst`).
    #[serde(default)]
    pub instance: Option<String>,
}

/// The output of a node whose thumbnail is wanted.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct PreviewNode {
    pub node: u64,
    pub pin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PreviewParams {
    /// Who asks (usually the path of the open asset): tells the
    /// previews of different documents apart.
    pub session: String,
    /// RON of the graph to show (even unsaved).
    #[serde(default)]
    pub graph: Option<String>,
    /// RON of an instance to show (even unsaved).
    #[serde(default)]
    pub instance: Option<String>,
    /// Alternatively: a material or an instance of the Content as it is.
    #[serde(default)]
    pub material: Option<String>,
    /// `sphere`, `cube`, `plane`, `cylinder`.
    #[serde(default)]
    pub mesh: String,
    /// Side of the image in pixels (rounded to multiples of 64).
    #[serde(default = "default_size")]
    pub size: u32,
    /// Orbit of the camera, in degrees, and distance in metres.
    #[serde(default = "default_yaw")]
    pub yaw: f32,
    #[serde(default = "default_pitch")]
    pub pitch: f32,
    #[serde(default = "default_distance")]
    pub distance: f32,
    /// Colours only, without light: the pixels are those of the material.
    #[serde(default)]
    pub unlit: bool,
    /// The outputs of the nodes to make a thumbnail of (at most 64).
    #[serde(default)]
    pub nodes: Vec<PreviewNode>,
    #[serde(default = "default_thumbnail")]
    pub thumbnail_size: u32,
    /// The serial numbers of the images the requester already has: if the game
    /// has no newer ones it does not send them again.
    #[serde(default)]
    pub have_frame: u64,
    #[serde(default)]
    pub have_thumbnails: u64,
    /// The thumbnails are not needed this time (they update less often).
    #[serde(default)]
    pub skip_thumbnails: bool,
}

fn default_size() -> u32 {
    256
}
fn default_yaw() -> f32 {
    35.0
}
fn default_pitch() -> f32 {
    20.0
}
fn default_distance() -> f32 {
    2.4
}
fn default_thumbnail() -> u32 {
    96
}

/// An RGBA8 sRGB image, rows from the top, in base64.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct FrameData {
    pub width: u32,
    pub height: u32,
    pub serial: u64,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PreviewReply {
    /// The state of the material in preview.
    pub status: MaterialStatus,
    /// The image of the studio, if newer than `have_frame`.
    #[serde(default)]
    pub frame: Option<FrameData>,
    /// The grid of thumbnails (cells from left to right, from the top), if
    /// newer than `have_thumbnails`.
    #[serde(default)]
    pub thumbnails: Option<FrameData>,
    #[serde(default)]
    pub thumbnail_columns: u32,
    /// Current serial numbers (even when the image is not sent again).
    #[serde(default)]
    pub frame_serial: u64,
    #[serde(default)]
    pub thumbnails_serial: u64,
    /// Triangles of the preview mesh, subdivided for Displacement if the material asks for it.
    #[serde(default)]
    pub triangles: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Assign {
    pub entity: u64,
    /// Path in the Content (`.oxmat` or `.oxmatinst`); empty = removes the graph material.
    pub material: String,
}

/// Standard Base64 (with padding), without dependencies: only needed for the
/// preview images.
pub mod base64 {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            out.push(ALPHABET[(n >> 18) as usize & 63] as char);
            out.push(ALPHABET[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 { ALPHABET[(n >> 6) as usize & 63] as char } else { '=' });
            out.push(if chunk.len() > 2 { ALPHABET[n as usize & 63] as char } else { '=' });
        }
        out
    }

    /// `None` if the text is not valid base64.
    pub fn decode(text: &str) -> Option<Vec<u8>> {
        let text = text.trim_end_matches('=').as_bytes();
        let mut out = Vec::with_capacity(text.len() * 3 / 4);
        let mut buffer = 0u32;
        let mut bits = 0;
        for byte in text {
            let value = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            buffer = (buffer << 6) | u32::from(value);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buffer >> bits) as u8);
                buffer &= (1 << bits) - 1;
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip() {
        for len in 0..40usize {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let text = base64::encode(&bytes);
            assert_eq!(text.len() % 4, 0);
            assert_eq!(base64::decode(&text).as_deref(), Some(bytes.as_slice()));
        }
        assert_eq!(base64::encode(b"Oxide"), "T3hpZGU=");
        assert_eq!(base64::decode("not base64!"), None);
    }

    #[test]
    fn preview_params_have_defaults() {
        let params: PreviewParams = serde_json::from_str(r#"{"session":"a.oxmat"}"#).unwrap();
        assert_eq!((params.size, params.thumbnail_size), (256, 96));
        assert!(params.nodes.is_empty() && params.graph.is_none());
    }
}
