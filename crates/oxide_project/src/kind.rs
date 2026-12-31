use serde::{Deserialize, Serialize};

/// Kind of source, decided by the extension. It determines the importer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// glTF scene or model (`.gltf` with external buffers, or `.glb`).
    Gltf,
    /// Binary buffer referenced by a glTF.
    Buffer,
    /// LDR image (PNG, JPEG): becomes KTX2 BCn.
    Texture,
    /// HDR image (`.hdr`, `.exr`) or already GPU-ready (`.ktx2`, like the
    /// cubemaps of the probe bake): copied as it is.
    HdrTexture,
    /// WESL or WGSL shader (custom materials): copied as it is, and hot-reloaded
    /// by the game when it changes.
    Shader,
    /// Sound (OGG Vorbis, WAV, FLAC, MP3): copied as it is; the game decodes
    /// it at load time (short clips) or streams it (music).
    Audio,
    /// Audio mixer configuration (`.oxmixer`, RON): buses, volumes, effects.
    AudioMixer,
    /// Particle effect (`.oxfx`, RON): copied as it is, hot-reloaded by the
    /// game when it changes.
    Effect,
    /// Vector field of particle effects (`.fga`, text: grid size, box and one
    /// vector per cell): copied as it is.
    VectorField,
    /// Gaussian splat (`.ply` from 3DGS training, `.spz`): imported to the
    /// runtime `.oxsplat` (`<source>.oxsplat`).
    Splat,
    /// In-game UI document (`.oxui`, RON): widget tree, styles, bindings.
    /// Copied as it is, hot-reloaded by the game.
    Ui,
    /// UI theme (`.oxtheme`, RON): colours, fonts, style classes.
    UiTheme,
    /// String table of one language (`.oxloc`, RON).
    Locale,
    /// Font (`.ttf`, `.otf`): copied as it is.
    Font,
    /// Scene saved by the editor (`.scn.ron`): a level, opened in the
    /// viewport with a double click in the Content Browser.
    Scene,
    /// Animation state machine (`.oxanim`, RON): glTF clips, states,
    /// transitions, layers. Copied as it is, hot-reloaded by the game.
    AnimGraph,
    /// Graph material (`.oxmat`, RON): copied as it is; the game compiles it
    /// into a shader and hot-reloads it when it changes.
    Material,
    /// Material function (`.oxmatfn`, RON): a reusable subgraph.
    MaterialFunction,
    /// Material instance (`.oxmatinst`, RON): a parent plus the parameters
    /// that change.
    MaterialInstance,
    /// Terrain (`.oxterrain`, RON): size, layers and vegetation. Heights and
    /// weights live in the file next to it (`.oxterraindata`), which is not an
    /// asset on its own.
    Terrain,
    /// Tarsia gameplay script (`.ox`).
    Script,
    /// Weather preset (`.oxweather`, RON): one number per weather value
    /// (`docs/weather.md`). Copied as it is, hot-reloaded by the game.
    WeatherPreset,
    /// Climate (`.oxclimate`, RON): the presets of each season, for the forecast.
    Climate,
    /// AI query (`.oxquery`, RON): how to find the best place (`docs/ai.md`).
    AiQuery,
    /// Actor (`.oxactor`, RON): objects made once and placed in the levels many
    /// times (`docs/actors.md`).
    Actor,
    /// Procedural graph (`.oxproc`, RON): where things go in a level
    /// (`docs/procedural.md`).
    ProceduralGraph,
    /// Document of an editor add-on (`<name>.<type>.oxdoc`, JSON, `docs/addons.md`): the
    /// editor and its add-on work on it, the game never has it.
    AddonDocument,
}

/// Folders of Content that are the data of a document next to them, not assets.
pub fn is_data_folder(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".oxdocdata")
}

/// The files that go with an asset, if its kind has any: the data of a
/// terrain (`.oxterraindata`), the analysis of a music track (`.oxbeat`,
/// `oxide_protocol::track::analysis_path`) and the edits of a clip
/// (`.oxwave`, `oxide_protocol::wave::edit_path`). Of a large world, the folder with its
/// tiles (`docs/large-worlds.md`), of a document of an add-on, that of its data. They move, are copied and are deleted with it.
pub fn companions(path: &str) -> Vec<String> {
    match AssetKind::from_path(path) {
        Some(AssetKind::Scene) => vec![oxide_mosaic::grid::tiles_folder(path)],
        Some(AssetKind::Terrain | AssetKind::AddonDocument) => vec![format!("{path}data")],
        Some(AssetKind::Audio) => vec![format!("{path}.oxbeat"), format!("{path}.oxwave")],
        _ => Vec::new(),
    }
}

/// [`companions`] that are there, as files: a folder is what is in it. `content` is the folder
/// `path` starts from.
pub fn companion_files(content: &std::path::Path, path: &str) -> Vec<String> {
    let mut files = Vec::new();
    for companion in companions(path) {
        let place = content.join(&companion);
        if place.is_file() {
            files.push(companion);
        } else if let Ok(entries) = std::fs::read_dir(&place) {
            let names = entries.flatten().filter(|entry| entry.path().is_file()).map(|entry| entry.file_name().to_string_lossy().into_owned());
            // Not what a program that stopped while it was saving left behind.
            files.extend(names.filter(|name| !name.ends_with(".new")).map(|name| format!("{companion}/{name}")));
        }
    }
    files.sort();
    files
}

impl AssetKind {
    /// The name used in the index, the control API and the CLI (`scene`,
    /// `material`, …): the serde name.
    pub fn key(self) -> String {
        serde_json::to_value(self).ok().and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_default()
    }

    pub fn from_key(key: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(key.to_owned())).ok()
    }

    /// Text formats of the engine and shaders: their content is searchable,
    /// and the paths they quote are rewritten when an asset is renamed.
    pub fn is_text(self) -> bool {
        use AssetKind::*;
        matches!(
            self,
            Scene | Material | MaterialInstance | MaterialFunction | Effect | Ui | UiTheme | Locale | AnimGraph | AudioMixer | Terrain | Script | Shader | WeatherPreset | Climate | AiQuery | Actor | ProceduralGraph | AddonDocument
        )
    }

    /// `None` for the files the database ignores (licences, `desktop.ini`...).
    pub fn from_path(path: &str) -> Option<Self> {
        if path.to_ascii_lowercase().ends_with(".scn.ron") {
            return Some(Self::Scene);
        }
        let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
        Some(match ext.as_str() {
            "gltf" | "glb" => Self::Gltf,
            "bin" => Self::Buffer,
            "png" | "jpg" | "jpeg" => Self::Texture,
            "hdr" | "exr" | "ktx2" => Self::HdrTexture,
            "wesl" | "wgsl" => Self::Shader,
            "ogg" | "wav" | "flac" | "mp3" => Self::Audio,
            "oxmixer" => Self::AudioMixer,
            "oxfx" => Self::Effect,
            "fga" => Self::VectorField,
            "ply" | "spz" => Self::Splat,
            "oxmat" => Self::Material,
            "oxmatfn" => Self::MaterialFunction,
            "oxmatinst" => Self::MaterialInstance,
            "oxui" => Self::Ui,
            "oxtheme" => Self::UiTheme,
            "oxloc" => Self::Locale,
            "ttf" | "otf" => Self::Font,
            "oxanim" => Self::AnimGraph,
            "ox" => Self::Script,
            "oxterrain" => Self::Terrain,
            "oxweather" => Self::WeatherPreset,
            "oxclimate" => Self::Climate,
            "oxquery" => Self::AiQuery,
            "oxactor" => Self::Actor,
            "oxproc" => Self::ProceduralGraph,
            "oxdoc" => Self::AddonDocument,
            _ => return None,
        })
    }
}
