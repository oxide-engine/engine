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
    /// Effetto di particelle (`.oxfx`, RON): copiato così com'è, ricaricato a
    /// caldo dal gioco quando cambia.
    Effect,
}

impl AssetKind {
    /// `None` per i file che il database ignora (licenze, `desktop.ini`...).
    pub fn from_path(path: &str) -> Option<Self> {
        let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
        Some(match ext.as_str() {
            "gltf" | "glb" => Self::Gltf,
            "bin" => Self::Buffer,
            "png" | "jpg" | "jpeg" => Self::Texture,
            "hdr" | "exr" | "ktx2" => Self::HdrTexture,
            "wesl" | "wgsl" => Self::Shader,
            "oxfx" => Self::Effect,
            _ => return None,
        })
    }
}
