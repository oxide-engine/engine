//! Materiali a grafo dall'editor: stato di compilazione, modifiche dal vivo,
//! anteprima renderizzata dal gioco, assegnazione a una mesh.
//!
//! I grafi viaggiano come testo RON (lo stesso dei file `.oxmat`): questo
//! crate non conosce il loro modello, che sta in `oxide_render`.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// [`super::StatusParams`] → [`super::MaterialStatus`].
    pub const STATUS: &str = "oxide.material.status";
    /// [`super::SetLive`]: il gioco usa il grafo (o l'istanza) dato al posto
    /// del file, finché non arriva `null`. Così le modifiche dell'editor si
    /// vedono sulle mesh della scena prima di salvare.
    pub const SET_LIVE: &str = "oxide.material.set_live";
    /// [`super::PreviewParams`] → [`super::PreviewReply`]. Va richiamato a
    /// intervalli: senza richieste per qualche secondo il gioco smonta
    /// l'anteprima.
    pub const PREVIEW: &str = "oxide.material.preview";
    /// [`super::Assign`]: mette (o toglie, con un percorso vuoto) il
    /// componente `GraphMaterial` su un'entità.
    pub const ASSIGN: &str = "oxide.material.assign";
}

/// Percorso del componente (per BRP e scene).
pub const GRAPH_MATERIAL: &str = "oxide_render::material_graph::runtime::GraphMaterial";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusParams {
    /// Percorso nel Content del materiale o dell'istanza.
    pub path: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MaterialState {
    /// Nessuna mesh lo usa (il gioco non lo ha ancora compilato).
    #[default]
    Unused,
    /// I file si stanno caricando.
    Pending,
    Ready,
    /// Errori nel grafo o nello shader: le mesh hanno il materiale d'errore.
    Failed,
}

/// Un errore o un avviso del grafo, sul nodo che lo causa.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiagnosticRow {
    #[serde(default)]
    pub node: Option<u64>,
    #[serde(default)]
    pub pin: Option<String>,
    /// `false` = avviso.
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
    /// Hash del WESL generato (esadecimale), se compilato.
    #[serde(default)]
    pub shader: Option<String>,
    #[serde(default)]
    pub parameters: usize,
    #[serde(default)]
    pub textures: usize,
    #[serde(default)]
    pub uses_world_position_offset: bool,
    /// Entità della scena che usano questo percorso.
    #[serde(default)]
    pub users: Vec<u64>,
    /// Il gioco sta usando una versione dal vivo al posto del file.
    #[serde(default)]
    pub live: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SetLive {
    /// Percorso nel Content del file che la versione dal vivo sostituisce.
    pub path: String,
    /// RON di un grafo (`.oxmat`, `.oxmatfn`); con `instance` assente e
    /// `graph` assente si torna al file.
    #[serde(default)]
    pub graph: Option<String>,
    /// RON di un'istanza (`.oxmatinst`).
    #[serde(default)]
    pub instance: Option<String>,
}

/// L'uscita di un nodo di cui si vuole la miniatura.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct PreviewNode {
    pub node: u64,
    pub pin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PreviewParams {
    /// Chi chiede (di solito il percorso dell'asset aperto): distingue le
    /// anteprime di documenti diversi.
    pub session: String,
    /// RON del grafo da mostrare (anche non salvato).
    #[serde(default)]
    pub graph: Option<String>,
    /// RON di un'istanza da mostrare (anche non salvata).
    #[serde(default)]
    pub instance: Option<String>,
    /// In alternativa: un materiale o un'istanza del Content così com'è.
    #[serde(default)]
    pub material: Option<String>,
    /// `sphere`, `cube`, `plane`, `cylinder`.
    #[serde(default)]
    pub mesh: String,
    /// Lato dell'immagine in pixel (arrotondato a multipli di 64).
    #[serde(default = "default_size")]
    pub size: u32,
    /// Orbita della camera, in gradi, e distanza in metri.
    #[serde(default = "default_yaw")]
    pub yaw: f32,
    #[serde(default = "default_pitch")]
    pub pitch: f32,
    #[serde(default = "default_distance")]
    pub distance: f32,
    /// Solo i colori, senza luce: i pixel sono quelli del materiale.
    #[serde(default)]
    pub unlit: bool,
    /// Le uscite dei nodi di cui fare la miniatura (al più 64).
    #[serde(default)]
    pub nodes: Vec<PreviewNode>,
    #[serde(default = "default_thumbnail")]
    pub thumbnail_size: u32,
    /// I numeri di serie delle immagini che chi chiede ha già: se il gioco
    /// non ne ha di più nuove non le rimanda.
    #[serde(default)]
    pub have_frame: u64,
    #[serde(default)]
    pub have_thumbnails: u64,
    /// Le miniature stavolta non servono (si aggiornano più di rado).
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

/// Un'immagine RGBA8 sRGB, righe dall'alto, in base64.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct FrameData {
    pub width: u32,
    pub height: u32,
    pub serial: u64,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PreviewReply {
    /// Lo stato del materiale in anteprima.
    pub status: MaterialStatus,
    /// L'immagine dello studio, se più nuova di `have_frame`.
    #[serde(default)]
    pub frame: Option<FrameData>,
    /// La griglia delle miniature (celle da sinistra a destra, dall'alto), se
    /// più nuova di `have_thumbnails`.
    #[serde(default)]
    pub thumbnails: Option<FrameData>,
    #[serde(default)]
    pub thumbnail_columns: u32,
    /// Numeri di serie correnti (anche quando l'immagine non viene rimandata).
    #[serde(default)]
    pub frame_serial: u64,
    #[serde(default)]
    pub thumbnails_serial: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Assign {
    pub entity: u64,
    /// Percorso nel Content (`.oxmat` o `.oxmatinst`); vuoto = toglie il materiale a grafo.
    pub material: String,
}

/// Base64 standard (con padding), senza dipendenze: serve solo alle immagini
/// dell'anteprima.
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

    /// `None` se il testo non è base64 valido.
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
