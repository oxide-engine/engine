//! Asset thumbnails rendered by the game, and the model viewer.
//!
//! The thumbnails of materials, effects and glTFs are drawn by the game in a
//! studio outside the scene and written as PNG in the project cache: the editor
//! asks for them in a queue ([`methods::RENDER`]) and shows them as soon as the
//! file is there. The effects also have the frames of a short animation, which
//! the Content Browser plays when the mouse passes over them.
//!
//! The model viewer ([`methods::MODEL_PREVIEW`]) is the studio of
//! a glTF open in a document: the camera turns around the model and
//! the image arrives in shared memory, like the effects preview.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// [`super::RenderParams`] → [`super::RenderReply`]. Called again as long
    /// as there are jobs in progress: each call repeats the ones not yet finished
    /// (the game ignores those it already has), so a restarted game starts again.
    pub const RENDER: &str = "oxide.thumbnail.render";
    /// [`super::ModelPreviewParams`] → [`super::ModelPreviewReply`]. Must be
    /// called again at intervals: without requests the game tears down the studio.
    pub const MODEL_PREVIEW: &str = "oxide.model.preview";
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ThumbnailKind {
    /// A material or an instance (`.oxmat`, `.oxmatinst`) on a sphere.
    Material,
    /// A particle effect (`.oxfx`): one frame plus the animation.
    Effect,
    /// The first scene of a glTF, framed whole.
    Model,
    /// A Gaussian splat (`.ply`, `.spz`), framed whole.
    Splat,
    /// An actor (`.oxactor`): what can be seen of its objects, framed whole.
    Actor,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThumbnailJob {
    /// Tells jobs apart: changes when the asset or what it uses changes.
    pub key: String,
    pub kind: ThumbnailKind,
    /// Path in the Content.
    pub path: String,
    /// The PNG to write (absolute path). The frames of an effect
    /// go to [`frames_dir`] and are written first: when this file is there
    /// everything is there.
    pub out: String,
    /// Side of the image in pixels.
    pub size: u32,
    /// Frames of the animation (effects only; 0 = none).
    #[serde(default)]
    pub frames: u32,
}

/// The folder of the animation frames of a thumbnail (`<out>.frames`,
/// files `00.png`, `01.png`...).
pub fn frames_dir(out: &std::path::Path) -> std::path::PathBuf {
    let mut name = out.file_name().unwrap_or_default().to_os_string();
    name.push(".frames");
    out.with_file_name(name)
}

/// The file of frame `index` in [`frames_dir`].
pub fn frame_file(dir: &std::path::Path, index: u32) -> std::path::PathBuf {
    dir.join(format!("{index:02}.png"))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct RenderParams {
    pub jobs: Vec<ThumbnailJob>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThumbnailDone {
    pub key: String,
    /// `None` if the file is written.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct RenderReply {
    /// The requested jobs that are finished (also in a previous call).
    pub finished: Vec<ThumbnailDone>,
    /// How many jobs the game still has to do.
    pub working: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelPreviewParams {
    /// The document that asks: each has its own studio.
    pub session: String,
    /// The glTF, path in the Content.
    pub path: String,
    /// Pixels of the image.
    pub size: [u32; 2],
    /// Orbit: degrees around the vertical axis and above the horizon.
    pub yaw: f32,
    pub pitch: f32,
    /// Distance as a multiple of the one that frames the whole model.
    pub zoom: f32,
    /// Displacement of the looked-at point from the centre of the model, in radii.
    pub pan: [f32; 3],
    pub floor: bool,
    /// Draws the collision shapes over the model.
    #[serde(default)]
    pub collision: bool,
    /// When it changes, the model reloads.
    #[serde(default)]
    pub reload: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ModelPreviewReply {
    /// The block with the latest image (BGRA, see [`crate::shared_image`]);
    /// empty until there is one.
    pub shared: String,
    /// Changes with every new image.
    pub frame: u64,
    /// The model is still loading.
    pub loading: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// Dimensions of the model in metres (width, height, depth).
    pub size: [f32; 3],
    /// Radius of the sphere that contains it, in metres.
    pub radius: f32,
    pub meshes: u32,
    pub triangles: u64,
    pub materials: u32,
    /// Levels of detail after the first (their triangles are not counted).
    #[serde(default)]
    pub lower_levels: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_sit_beside_the_poster() {
        let out = std::path::Path::new("C:/p/.oxide/thumbnails/fx-0123.png");
        let dir = frames_dir(out);
        assert_eq!(dir, std::path::Path::new("C:/p/.oxide/thumbnails/fx-0123.png.frames"));
        assert_eq!(frame_file(&dir, 7), dir.join("07.png"));
    }

    #[test]
    fn jobs_without_frames_parse() {
        let job: ThumbnailJob =
            serde_json::from_str(r#"{"key":"k","kind":"model","path":"a.glb","out":"C:/a.png","size":128}"#).unwrap();
        assert_eq!((job.kind, job.frames), (ThumbnailKind::Model, 0));
    }
}
