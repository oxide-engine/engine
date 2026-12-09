//! Miniature degli asset rese dal gioco, e il visualizzatore dei modelli.
//!
//! Le miniature di materiali, effetti e glTF le disegna il gioco in uno studio
//! fuori dalla scena e le scrive come PNG nella cache del progetto: l'editor
//! le chiede in coda ([`methods::RENDER`]) e le mostra appena il file c'è. Gli
//! effetti hanno anche i fotogrammi di un'animazione breve, che il Content
//! Browser fa girare quando ci si passa sopra col mouse.
//!
//! Il visualizzatore dei modelli ([`methods::MODEL_PREVIEW`]) è lo studio di
//! un glTF aperto in un documento: la camera gira intorno al modello e
//! l'immagine arriva in memoria condivisa, come l'anteprima degli effetti.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// [`super::RenderParams`] → [`super::RenderReply`]. Si richiama finché
    /// ci sono lavori in corso: ogni chiamata ripete quelli non ancora finiti
    /// (il gioco ignora quelli che ha già), così un gioco riavviato riparte.
    pub const RENDER: &str = "oxide.thumbnail.render";
    /// [`super::ModelPreviewParams`] → [`super::ModelPreviewReply`]. Va
    /// richiamato a intervalli: senza richieste il gioco smonta lo studio.
    pub const MODEL_PREVIEW: &str = "oxide.model.preview";
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ThumbnailKind {
    /// Un materiale o un'istanza (`.oxmat`, `.oxmatinst`) su una sfera.
    Material,
    /// Un effetto di particelle (`.oxfx`): un fotogramma più l'animazione.
    Effect,
    /// La prima scena di un glTF, inquadrata per intero.
    Model,
    /// A Gaussian splat (`.ply`, `.spz`), framed whole.
    Splat,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThumbnailJob {
    /// Distingue i lavori: cambia quando cambiano l'asset o ciò che usa.
    pub key: String,
    pub kind: ThumbnailKind,
    /// Percorso nel Content.
    pub path: String,
    /// Il PNG da scrivere (percorso assoluto). I fotogrammi di un effetto
    /// vanno in [`frames_dir`] e si scrivono prima: quando c'è questo file
    /// c'è tutto.
    pub out: String,
    /// Lato dell'immagine in pixel.
    pub size: u32,
    /// Fotogrammi dell'animazione (solo effetti; 0 = nessuna).
    #[serde(default)]
    pub frames: u32,
}

/// La cartella dei fotogrammi dell'animazione di una miniatura (`<out>.frames`,
/// file `00.png`, `01.png`...).
pub fn frames_dir(out: &std::path::Path) -> std::path::PathBuf {
    let mut name = out.file_name().unwrap_or_default().to_os_string();
    name.push(".frames");
    out.with_file_name(name)
}

/// Il file del fotogramma `index` in [`frames_dir`].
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
    /// `None` se il file è scritto.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct RenderReply {
    /// I lavori chiesti che sono finiti (anche in una chiamata precedente).
    pub finished: Vec<ThumbnailDone>,
    /// Quanti lavori il gioco ha ancora da fare.
    pub working: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelPreviewParams {
    /// Il documento che chiede: ognuno ha il suo studio.
    pub session: String,
    /// Il glTF, percorso nel Content.
    pub path: String,
    /// Pixel dell'immagine.
    pub size: [u32; 2],
    /// Orbita: gradi intorno all'asse verticale e sopra l'orizzonte.
    pub yaw: f32,
    pub pitch: f32,
    /// Distanza come multiplo di quella che inquadra tutto il modello.
    pub zoom: f32,
    /// Spostamento del punto guardato dal centro del modello, in raggi.
    pub pan: [f32; 3],
    pub floor: bool,
    /// Quando cambia, il modello si ricarica.
    #[serde(default)]
    pub reload: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ModelPreviewReply {
    /// Il blocco con l'ultima immagine (BGRA, vedi [`crate::shared_image`]);
    /// vuoto finché non ce n'è una.
    pub shared: String,
    /// Cambia a ogni immagine nuova.
    pub frame: u64,
    /// Il modello si sta ancora caricando.
    pub loading: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// Dimensioni del modello in metri (larghezza, altezza, profondità).
    pub size: [f32; 3],
    /// Raggio della sfera che lo contiene, in metri.
    pub radius: f32,
    pub meshes: u32,
    pub triangles: u64,
    pub materials: u32,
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
