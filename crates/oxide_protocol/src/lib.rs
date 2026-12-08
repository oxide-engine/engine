//! Contratto tra l'editor e il processo di gioco.
//!
//! Questo crate non dipende né da Bevy né da GPUI: è l'unica cosa che i due
//! processi condividono.

use serde::{Deserialize, Serialize};

pub mod animation;
pub mod audio;
pub mod cvar;
pub mod devloop;
pub mod editing;
pub mod editor_control;
pub mod gameplay;
pub mod live;
pub mod profiler;
pub mod shared_image;
pub mod stage;
pub mod material;
pub mod render;
pub mod terrain;
pub mod thumbnail;
pub mod ui;
pub mod vfx;
pub mod visualization;

/// Va incrementato a ogni modifica incompatibile dei messaggi.
///
/// - 1: `oxide.hello`, `oxide.viewport.set_bounds`.
/// - 2: aggancio a un HWND qualsiasi (finestre flottanti), visibilità del
///   viewport, picking, selezione, gizmo, simulazione e scene.
/// - 3: Play-In-Editor, selezione multipla, operazioni sulle entità
///   ([`editing`]), snapping, modi di vista, statistiche.
/// - 4: asset del progetto: istanze di glTF trascinate dal Content Browser
///   (`oxide.asset.spawn`) e ricarica dopo un reimport (`oxide.asset.reload`).
/// - 5: visualizer del renderer: `ViewMode::Visualize` e l'elenco dei modi
///   disponibili (`oxide.view.modes`, vedi [`visualization`]).
/// - 6: rendering della scena: stato per i pannelli Render Settings e Lights
///   e bake delle reflection probe ([`render`]).
/// - 7: effetti di particelle ([`vfx`]): stato, riavvio, salvataggio.
/// - 8: audio ([`audio`]): stato, bus, effetti, mixer, emitter, clip;
///   `EntityKind::AudioEmitter`.
/// - 9: UI di gioco ([`ui`]): `oxide.ui.*` (radici, albero, anteprima del
///   UI Editor, pick, poll, lingua, schermate, click, navigazione,
///   impostazioni); `EntityKind::UiRoot`; `oxide.asset.spawn` accetta i `.oxui`.
/// - 10: animazione ([`animation`]): entità animate, parametri, macchine a
///   stati `.oxanim`, anteprima dell'Asset Editor.
/// - 11: materiali a grafo ([`material`]): stato, grafo dal vivo, anteprima
///   renderizzata dal gioco, assegnazione a una mesh.
/// - 12: `oxide.view.set_show` (griglia e gizmo); `EditorPoll::keystrokes`.
/// - 13: `oxide.scene.copy`/`recover`, `oxide.view.camera`; camera nel poll.
/// - 14: `oxide.scene.new`, `oxide.view.frame`.
/// - 15: più ritagli nel viewport (`ViewportAttach::holes`).
/// - 16: `oxide.view.camera_speed`, `oxide.view.quality`; `EditorPoll::camera_speed`.
/// - 17: `oxide.entity.assets`.
/// - 18: `oxide.vfx.preview`.
/// - 19: terreno ([`terrain`]): `oxide.terrain.*`, `EditorPoll::terrain_edits`,
///   `EntityKind::Terrain`.
/// - 20: virtual stage of the Live module ([`stage`]): `oxide.live.stage`,
///   `oxide.live.dmx*`, `oxide.live.laser.*`; `EntityKind::Fixture`,
///   `Projector`, `Screen`, `Laser`, `LaserZone`.
pub const PROTOCOL_VERSION: u32 = 20;

/// Porta BRP (HTTP su localhost) usata quando l'editor non ne indica una.
pub const DEFAULT_BRP_PORT: u16 = 15702;

/// Metodi BRP aggiunti da Oxide a quelli standard di `bevy_remote`.
pub mod methods {
    /// Nessun parametro. Risponde con [`super::Hello`].
    pub const HELLO: &str = "oxide.hello";
    /// Parametri: [`super::ViewportBounds`]. Sposta e ridimensiona la finestra
    /// di gioco dentro la finestra che la ospita in quel momento.
    pub const VIEWPORT_SET_BOUNDS: &str = "oxide.viewport.set_bounds";
    /// Parametri: [`super::ViewportAttach`]. Rende la finestra di gioco figlia
    /// di `parent_hwnd` (se non lo è già), la posiziona e la mostra o nasconde.
    /// Serve quando il viewport passa in una finestra flottante.
    pub const VIEWPORT_ATTACH: &str = "oxide.viewport.attach";
    /// Parametri: [`super::PickRequest`]. Raycast dalla camera dell'editor.
    /// Risponde con [`super::PickResult`] e aggiorna la selezione del runtime.
    pub const PICK: &str = "oxide.pick";
    /// Parametri: [`super::Selection`]. La selezione decisa dall'editor.
    pub const EDITOR_SELECT: &str = "oxide.editor.select";
    /// Nessun parametro. Risponde con [`super::EditorPoll`]: quello che è
    /// successo nel viewport (selezione, modifiche col gizmo) dall'ultima volta.
    pub const EDITOR_POLL: &str = "oxide.editor.poll";
    /// Parametri: [`super::GizmoMode`].
    pub const GIZMO_SET_MODE: &str = "oxide.gizmo.set_mode";
    /// Parametri: [`super::Simulation`]. Mette in pausa o riprende il tempo di gioco.
    pub const SIMULATION_SET: &str = "oxide.simulation.set";
    /// Parametri: [`super::ScenePath`]. Risponde con [`super::SceneSaved`].
    pub const SCENE_SAVE: &str = "oxide.scene.save";
    /// Parametri: [`super::ScenePath`]. Risponde con [`super::SceneLoaded`].
    pub const SCENE_LOAD: &str = "oxide.scene.load";
    /// Nessun parametro. Al posto della scena ne mette una vuota, con una luce
    /// e una camera. Risponde con [`super::SceneLoaded`].
    pub const SCENE_NEW: &str = "oxide.scene.new";
    /// Parametri facoltativi: [`super::PhysicsDebugDraw`]; senza parametri
    /// inverte lo stato. Risponde con [`super::PhysicsDebugDraw`]: il disegno
    /// dei collider attivo o no. Esiste solo nei giochi con la fisica.
    pub const PHYSICS_DEBUG_DRAW: &str = "oxide.physics.debug_draw";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hello {
    pub protocol_version: u32,
}

/// Rettangolo del viewport in pixel fisici, relativo all'area client della
/// finestra che lo ospita.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ViewportBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Dove deve stare la finestra di gioco.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ViewportAttach {
    /// Finestra dell'editor (principale o flottante) che ospita il viewport.
    pub parent_hwnd: isize,
    pub bounds: ViewportBounds,
    /// Falso quando qualcosa dell'editor deve comparire sopra il viewport
    /// (trascinamenti, menu) o quando la scheda del viewport non è visibile.
    pub visible: bool,
    /// Quanti pixel fisici, dall'alto, restano visibili. Il resto è ritagliato
    /// (senza cambiare la dimensione del gioco) perché lì l'editor disegna
    /// qualcosa sopra, come il cassetto dell'Output Log. `None`: tutto visibile.
    #[serde(default)]
    pub clip_height: Option<u32>,
    /// I rettangoli (x, y, larghezza, altezza in pixel fisici, relativi al
    /// viewport) da ritagliare: lì l'editor mostra menu e avvisi sopra il
    /// gioco, che resta visibile tutto attorno.
    #[serde(default)]
    pub holes: Vec<[i32; 4]>,
}

/// Coordinate in pixel fisici, relative all'angolo del viewport.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PickRequest {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PickResult {
    /// L'entità colpita, nel formato bit di `Entity` usato dal BRP.
    pub entity: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Selection {
    /// L'entità principale (quella del gizmo e del pannello Details).
    pub entity: Option<u64>,
    /// Tutta la selezione, principale compresa (ultima). Vuota con un solo
    /// elemento: vale `entity`.
    #[serde(default)]
    pub entities: Vec<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum GizmoMode {
    #[default]
    Translate,
    Rotate,
    Scale,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Simulation {
    pub paused: bool,
}

/// Disegno di debug della fisica (collider, contatti) nel viewport.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PhysicsDebugDraw {
    pub enabled: bool,
}

/// Un `Transform` in forma neutra, senza dipendere da Bevy.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct TransformData {
    pub translation: [f32; 3],
    /// Quaternione `[x, y, z, w]`.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

/// Una modifica fatta nel viewport (col gizmo), che l'editor registra nel
/// suo log di comandi per poterla annullare.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct TransformEdit {
    pub entity: u64,
    pub before: TransformData,
    pub after: TransformData,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct EditorPoll {
    /// Cresce a ogni cambio di selezione fatto nel viewport.
    pub selection_revision: u64,
    pub selected: Option<u64>,
    pub transform_edits: Vec<TransformEdit>,
    pub gizmo_mode: GizmoMode,
    pub paused: bool,
    /// Cresce quando cambia l'insieme delle entità (spawn, despawn, gerarchia,
    /// caricamento di una scena): l'editor allora rilegge l'outliner.
    pub world_revision: u64,
    /// Tutta la selezione del viewport, principale compresa (ultima).
    #[serde(default)]
    pub selection: Vec<u64>,
    /// Play-In-Editor in corso.
    #[serde(default)]
    pub playing: bool,
    /// Cresce a ogni Play e a ogni Stop: le entità di prima non esistono più.
    #[serde(default)]
    pub play_revision: u64,
    /// In Play ma staccati dalla camera del gioco.
    #[serde(default)]
    pub ejected: bool,
    /// In Play con il mouse libero: l'input non va al gioco.
    #[serde(default)]
    pub mouse_released: bool,
    #[serde(default)]
    pub snap: editing::Snap,
    #[serde(default)]
    pub view_mode: editing::ViewMode,
    /// Tasti premuti nel viewport e non usati dal gioco, nella sintassi delle
    /// scorciatoie (`ctrl-z`, `delete`): il focus è della finestra del gioco,
    /// quindi l'editor non li riceve da sé.
    #[serde(default)]
    pub keystrokes: Vec<String>,
    /// Dov'è la camera dell'editor: ci torna se il gioco riparte.
    #[serde(default)]
    pub camera: Option<editing::CameraPose>,
    /// La velocità della camera, se la rotellina l'ha cambiata dall'ultima volta.
    #[serde(default)]
    pub camera_speed: Option<f32>,
    /// Pennellate sul terreno finite dall'ultima volta.
    #[serde(default)]
    pub terrain_edits: Vec<terrain::TerrainEdit>,
    /// Gli shader di ciò che si vede sono compilati (o ci mettono troppo).
    #[serde(default)]
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScenePath {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneSaved {
    pub entities: usize,
    /// Componenti non serializzabili, lasciati fuori dal file.
    pub skipped_components: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneLoaded {
    pub entities: usize,
}

/// Argomenti con cui l'editor avvia il processo di gioco.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LaunchArgs {
    /// HWND della finestra dell'editor che ospita il viewport.
    /// `None` quando il gioco parte da solo, con una finestra normale.
    pub parent_hwnd: Option<isize>,
    pub brp_port: Option<u16>,
}

const ARG_PARENT_HWND: &str = "--oxide-parent-hwnd";
const ARG_BRP_PORT: &str = "--oxide-brp-port";

impl LaunchArgs {
    pub fn to_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(hwnd) = self.parent_hwnd {
            args.push(ARG_PARENT_HWND.to_owned());
            args.push(hwnd.to_string());
        }
        if let Some(port) = self.brp_port {
            args.push(ARG_BRP_PORT.to_owned());
            args.push(port.to_string());
        }
        args
    }

    /// Gli argomenti sconosciuti o malformati vengono ignorati: appartengono al gioco.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Self {
        let mut out = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                ARG_PARENT_HWND => out.parent_hwnd = args.next().and_then(|v| v.parse().ok()),
                ARG_BRP_PORT => out.brp_port = args.next().and_then(|v| v.parse().ok()),
                _ => {}
            }
        }
        out
    }

    pub fn from_env() -> Self {
        Self::parse(std::env::args().skip(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_args_round_trip() {
        let args = LaunchArgs {
            parent_hwnd: Some(0x1234_5678),
            brp_port: Some(4242),
        };
        assert_eq!(LaunchArgs::parse(args.to_args()), args);
    }

    #[test]
    fn launch_args_ignore_unknown() {
        let parsed = LaunchArgs::parse(["--fullscreen".to_owned(), "--oxide-brp-port".to_owned(), "x".to_owned()]);
        assert_eq!(parsed, LaunchArgs::default());
    }

    #[test]
    fn messages_round_trip_through_json() {
        let attach = ViewportAttach {
            parent_hwnd: 0x00ab_cdef,
            bounds: ViewportBounds { x: 10, y: 20, width: 640, height: 480 },
            visible: false,
            clip_height: Some(300),
            holes: vec![[10, 20, 200, 300], [400, 20, 50, 60]],
        };
        let json = serde_json::to_value(&attach).unwrap();
        assert_eq!(serde_json::from_value::<ViewportAttach>(json).unwrap(), attach);

        let poll = EditorPoll {
            selected: Some(4_294_966_830),
            transform_edits: vec![TransformEdit {
                entity: 7,
                before: TransformData { translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] },
                after: TransformData { translation: [1.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] },
            }],
            ..EditorPoll::default()
        };
        let json = serde_json::to_string(&poll).unwrap();
        assert_eq!(serde_json::from_str::<EditorPoll>(&json).unwrap(), poll);
    }
}
