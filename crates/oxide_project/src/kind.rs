use serde::{Deserialize, Serialize};

/// Tipo di sorgente, deciso dall'estensione. Determina l'importer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// Scena o modello glTF (`.gltf` con buffer esterni, oppure `.glb`).
    Gltf,
    /// Buffer binario referenziato da un glTF.
    Buffer,
    /// Immagine LDR (PNG, JPEG): diventa KTX2 BCn.
    Texture,
    /// Immagine HDR (`.hdr`, `.exr`) o già pronta per la GPU (`.ktx2`, come
    /// le cubemap del bake delle probe): copiata così com'è.
    HdrTexture,
    /// Shader WESL o WGSL (materiali custom): copiato così com'è, e ricaricato
    /// a caldo dal gioco quando cambia.
    Shader,
    /// Suono (OGG Vorbis, WAV, FLAC, MP3): copiato così com'è; il gioco lo
    /// decodifica al caricamento (clip brevi) o in streaming (musica).
    Audio,
    /// Configurazione del mixer audio (`.oxmixer`, RON): bus, volumi, effetti.
    AudioMixer,
    /// Effetto di particelle (`.oxfx`, RON): copiato così com'è, ricaricato a
    /// caldo dal gioco quando cambia.
    Effect,
    /// Vector field of particle effects (`.fga`, text: grid size, box and one
    /// vector per cell): copied as it is.
    VectorField,
    /// Gaussian splat (`.ply` from 3DGS training, `.spz`): imported to the
    /// runtime `.oxsplat` (`<source>.oxsplat`).
    Splat,
    /// Documento della UI di gioco (`.oxui`, RON): albero di widget, stili,
    /// binding. Copiato così com'è, ricaricato a caldo dal gioco.
    Ui,
    /// Tema della UI (`.oxtheme`, RON): colori, font, classi di stile.
    UiTheme,
    /// Tabella di stringhe di una lingua (`.oxloc`, RON).
    Locale,
    /// Font (`.ttf`, `.otf`): copiato così com'è.
    Font,
    /// Scena salvata dall'editor (`.scn.ron`): un livello, che si apre nel
    /// viewport con un doppio click nel Content Browser.
    Scene,
    /// Macchina a stati di animazione (`.oxanim`, RON): clip dei glTF, stati,
    /// transizioni, layer. Copiata così com'è, ricaricata a caldo dal gioco.
    AnimGraph,
    /// Materiale a grafo (`.oxmat`, RON): copiato così com'è; il gioco lo
    /// compila in uno shader e lo ricarica a caldo quando cambia.
    Material,
    /// Funzione di materiale (`.oxmatfn`, RON): un sotto-grafo riusabile.
    MaterialFunction,
    /// Istanza di materiale (`.oxmatinst`, RON): un genitore più i parametri
    /// che cambiano.
    MaterialInstance,
    /// Terreno (`.oxterrain`, RON): dimensioni, layer e vegetazione. Altezze e
    /// pesi stanno nel file accanto (`.oxterraindata`), che non è un asset a sé.
    Terrain,
    /// Script di gameplay Tarsia (`.ox`).
    Script,
}

/// The files that go with an asset, if its kind has any: the data of a
/// terrain (`.oxterraindata`), the analysis of a music track (`.oxbeat`,
/// `oxide_protocol::track::analysis_path`) and the edits of a clip
/// (`.oxwave`, `oxide_protocol::wave::edit_path`). They move, are copied and
/// are deleted with it.
pub fn companions(path: &str) -> Vec<String> {
    match AssetKind::from_path(path) {
        Some(AssetKind::Terrain) => vec![format!("{path}data")],
        Some(AssetKind::Audio) => vec![format!("{path}.oxbeat"), format!("{path}.oxwave")],
        _ => Vec::new(),
    }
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
            Scene | Material | MaterialInstance | MaterialFunction | Effect | Ui | UiTheme | Locale | AnimGraph | AudioMixer | Terrain | Script | Shader
        )
    }

    /// `None` per i file che il database ignora (licenze, `desktop.ini`...).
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
            _ => return None,
        })
    }
}
