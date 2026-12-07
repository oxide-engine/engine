//! Profiler: tempi di CPU e GPU, memoria e conteggi del gioco, letti dal
//! pannello Profiler dell'editor, dalla CLI e dall'overlay delle statistiche
//! nel viewport. Vedi `docs/profiler.md`.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Nessun parametro. Risponde con [`super::ProfilerSnapshot`]: l'ultimo
    /// stato (medie su mezzo secondo e massimi).
    pub const SNAPSHOT: &str = "oxide.profiler.snapshot";
    /// Parametri: [`super::HistoryRequest`]. Risponde con
    /// [`super::FrameHistory`]: i frame registrati dopo `since`.
    pub const HISTORY: &str = "oxide.profiler.history";
    /// Parametri: [`super::CaptureRequest`]. Avvia la cattura dei prossimi N
    /// frame, completi di tempi per gruppo e per passata.
    pub const CAPTURE: &str = "oxide.profiler.capture";
    /// Nessun parametro. Risponde con [`super::CaptureState`].
    pub const CAPTURE_RESULT: &str = "oxide.profiler.capture_result";
    /// Parametri: [`super::SetOverlay`]. Mostra o nasconde l'overlay delle
    /// statistiche nel viewport.
    pub const OVERLAY: &str = "oxide.profiler.overlay";
}

/// L'overlay delle statistiche nel viewport, come `stat unit` / `stat gpu`
/// di Unreal.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum OverlayMode {
    #[default]
    Off,
    /// Solo FPS e tempo del frame: come `stat fps`. Non serve il profiler.
    Fps,
    /// Frame, CPU del gioco, CPU del render, GPU: come `stat unit`.
    Unit,
    /// Le passate GPU più costose: come `stat gpu`.
    Gpu,
}

impl OverlayMode {
    pub const ALL: [OverlayMode; 4] = [Self::Off, Self::Fps, Self::Unit, Self::Gpu];

    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Fps => "fps",
            Self::Unit => "unit",
            Self::Gpu => "gpu",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key().eq_ignore_ascii_case(key))
    }
}

/// Un tempo misurato: media sull'ultimo mezzo secondo e massimo.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Timing {
    pub name: String,
    /// Millisecondi, media.
    pub ms: f64,
    /// Millisecondi, il frame peggiore della finestra.
    pub max_ms: f64,
}

/// Una passata GPU (span dei diagnostici di render di Bevy).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PassTiming {
    /// Il percorso dello span (`facet`, `patina_final_gather`,
    /// `main_opaque_pass_3d`…); gli span annidati hanno `/`.
    pub name: String,
    /// Tempo sulla GPU, se la GPU ha le timestamp query.
    pub gpu_ms: Option<f64>,
    /// Tempo per registrare i comandi sulla CPU.
    pub cpu_ms: Option<f64>,
}

/// Memoria del processo e della GPU.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MemoryStats {
    /// Memoria del processo (working set), byte.
    pub process_bytes: Option<u64>,
    /// Memoria privata del processo (commit), byte.
    pub process_private_bytes: Option<u64>,
    /// VRAM allocata da wgpu (somma delle allocazioni), se il backend la riporta.
    pub vram_allocated: Option<u64>,
    /// VRAM riservata (blocchi interi, anche la parte libera).
    pub vram_reserved: Option<u64>,
    /// VRAM per gruppo (Facet, Patina, VFX, texture, mesh, altro), dalle
    /// etichette delle allocazioni; vuoto se il backend non le riporta.
    pub vram_groups: Vec<MemoryGroup>,
    /// Texture caricate (immagini degli asset) e la loro stima in byte.
    pub textures: u32,
    pub texture_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MemoryGroup {
    pub name: String,
    pub bytes: u64,
    pub allocations: u32,
}

/// Conteggi della scena e del renderer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Counts {
    /// Entità del mondo (comprese quelle interne).
    pub entities: u64,
    /// Mesh disegnate da Bevy (entità con `Mesh3d`).
    pub meshes: u64,
    /// Mesh di Facet (virtual geometry).
    pub facet_meshes: u64,
    /// Cluster che Facet ha rasterizzato nell'ultimo frame letto (software +
    /// hardware, le due passate).
    pub facet_clusters: Option<u64>,
    pub lights: u64,
    pub shadow_casting_lights: u64,
    /// Emitter di particelle.
    pub particle_effects: u64,
    pub cameras: u64,
}

/// I tempi dei gruppi di sistemi e delle passate, con memoria e conteggi.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProfilerSnapshot {
    /// Numero dell'ultimo frame registrato.
    pub frame: u64,
    pub fps: Option<f64>,
    /// Millisecondi, media.
    pub frame_ms: Option<f64>,
    /// Tempo di CPU del gioco per schedule (First, PreUpdate, Update,
    /// PostUpdate…), nell'ordine in cui girano.
    pub cpu_main: Vec<Timing>,
    /// Tempo di CPU del mondo di render per fase (prepare, queue, render…).
    pub cpu_render: Vec<Timing>,
    /// Passate GPU, dalla più costosa.
    pub gpu: Vec<PassTiming>,
    /// Somma delle passate GPU di primo livello, ms.
    pub gpu_total_ms: Option<f64>,
    /// La GPU supporta le timestamp query: senza, `gpu_ms` resta vuoto.
    pub gpu_timestamps: bool,
    pub memory: MemoryStats,
    pub counts: Counts,
    pub overlay: OverlayMode,
    /// Il gioco è compilato con Tracy (feature `oxide_runtime/tracy`).
    pub tracy: bool,
}

/// Un frame della storia: abbastanza per il grafico del pannello.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct FrameSample {
    pub frame: u64,
    /// Durata del frame, ms.
    pub frame_ms: f32,
    /// CPU del gioco (le schedule del mondo principale), ms.
    pub game_ms: f32,
    /// CPU del mondo di render, ms.
    pub render_ms: f32,
    /// GPU (somma delle passate), ms; 0 se non misurata.
    pub gpu_ms: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct HistoryRequest {
    /// Solo i frame con numero maggiore di questo (0 = tutta la storia).
    #[serde(default)]
    pub since: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct FrameHistory {
    pub frames: Vec<FrameSample>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CaptureRequest {
    pub frames: u32,
}

/// Un frame catturato: la storia più i tempi per gruppo e per passata.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct CapturedFrame {
    pub sample: FrameSample,
    /// Nomi in [`CaptureState::cpu_columns`], stesso ordine.
    pub cpu: Vec<f32>,
    /// Nomi in [`CaptureState::gpu_columns`], stesso ordine; NaN se la
    /// passata non c'era in quel frame.
    pub gpu: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct CaptureState {
    /// Frame chiesti (0 = nessuna cattura).
    pub requested: u32,
    pub frames: Vec<CapturedFrame>,
    pub cpu_columns: Vec<String>,
    pub gpu_columns: Vec<String>,
}

impl CaptureState {
    pub fn done(&self) -> bool {
        self.requested > 0 && self.frames.len() >= self.requested as usize
    }

    /// La cattura in CSV: una riga per frame, una colonna per tempo (ms).
    pub fn to_csv(&self) -> String {
        let mut out = String::from("frame,frame_ms,game_cpu_ms,render_cpu_ms,gpu_ms");
        for name in &self.cpu_columns {
            out.push_str(&format!(",cpu:{}", csv_field(name)));
        }
        for name in &self.gpu_columns {
            out.push_str(&format!(",gpu:{}", csv_field(name)));
        }
        out.push('\n');
        for frame in &self.frames {
            let s = frame.sample;
            out.push_str(&format!("{},{:.4},{:.4},{:.4},{:.4}", s.frame, s.frame_ms, s.game_ms, s.render_ms, s.gpu_ms));
            for value in frame.cpu.iter().chain(&frame.gpu) {
                if value.is_finite() {
                    out.push_str(&format!(",{value:.4}"));
                } else {
                    out.push(',');
                }
            }
            out.push('\n');
        }
        out
    }
}

fn csv_field(name: &str) -> String {
    if name.contains([',', '"', '\n']) { format!("\"{}\"", name.replace('"', "\"\"")) } else { name.to_owned() }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct SetOverlay {
    pub mode: OverlayMode,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_to_csv_has_one_row_per_frame() {
        let state = CaptureState {
            requested: 2,
            cpu_columns: vec!["Update".into()],
            gpu_columns: vec!["facet".into(), "a,b".into()],
            frames: vec![
                CapturedFrame {
                    sample: FrameSample { frame: 7, frame_ms: 16.5, game_ms: 2.0, render_ms: 3.0, gpu_ms: 8.0 },
                    cpu: vec![1.5],
                    gpu: vec![4.0, f32::NAN],
                },
                CapturedFrame { sample: FrameSample { frame: 8, ..Default::default() }, cpu: vec![1.0], gpu: vec![3.0, 1.0] },
            ],
        };
        assert!(state.done());
        let csv = state.to_csv();
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "frame,frame_ms,game_cpu_ms,render_cpu_ms,gpu_ms,cpu:Update,gpu:facet,gpu:\"a,b\"");
        assert_eq!(lines[1], "7,16.5000,2.0000,3.0000,8.0000,1.5000,4.0000,");
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn overlay_mode_keys_round_trip() {
        for mode in OverlayMode::ALL {
            assert_eq!(OverlayMode::parse(mode.key()), Some(mode));
        }
        assert_eq!(serde_json::to_value(OverlayMode::Gpu).unwrap(), serde_json::json!("gpu"));
    }
}
