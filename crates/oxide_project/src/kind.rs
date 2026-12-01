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
    /// Immagine HDR (`.hdr`, `.exr`): per ora copiata così com'è.
    HdrTexture,
}

impl AssetKind {
    /// `None` per i file che il database ignora (licenze, `desktop.ini`...).
    pub fn from_path(path: &str) -> Option<Self> {
        let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
        Some(match ext.as_str() {
            "gltf" | "glb" => Self::Gltf,
            "bin" => Self::Buffer,
            "png" | "jpg" | "jpeg" => Self::Texture,
            "hdr" | "exr" => Self::HdrTexture,
            _ => return None,
        })
    }
}
