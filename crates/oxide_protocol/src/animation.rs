//! Animazione: il formato delle macchine a stati (`.oxanim`, RON) e i metodi
//! BRP del gioco (`oxide_animation`). Vedi `docs/animation.md`.
//!
//! I tipi stanno qui, e non nel crate del runtime, perché il file `.oxanim` lo
//! leggono anche l'editor (Asset Editor, pannello Animation) e il database
//! degli asset (dipendenze dai glTF), che non linkano Bevy.
//!
//! ```ron
//! (
//!     model: "characters/mannequin/UAL1_Standard_RM.glb",
//!     root_bone: "root",
//!     parameters: [
//!         (name: "speed", default: Float(0.0)),
//!         (name: "jump", default: Trigger),
//!     ],
//!     clips: [
//!         (name: "idle", source: "characters/mannequin/UAL1_Standard_RM.glb#Idle_Loop"),
//!         (name: "walk", source: "characters/mannequin/UAL1_Standard_RM.glb#Walk_Loop",
//!          events: [(time: 0.1, name: "footstep", sound: "audio/step.wav")]),
//!     ],
//!     layers: [(
//!         name: "Base",
//!         default_state: "Locomotion",
//!         states: [
//!             (name: "Locomotion", motion: BlendSpace1D(param: "speed", points: [(0.0, "idle"), (1.0, "walk")])),
//!             (name: "Jump", motion: Clip("jump")),
//!         ],
//!         transitions: [
//!             (from: "Locomotion", to: "Jump", when: [(param: "jump", test: Triggered)], duration: 0.1),
//!             (from: "Jump", to: "Locomotion", exit_time: Some(0.9), duration: 0.25),
//!         ],
//!     )],
//! )
//! ```

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Estensione dei file delle macchine a stati.
pub const GRAPH_EXTENSION: &str = "oxanim";
/// Percorso del componente con cui un'entità usa una macchina a stati.
pub const ANIMATOR: &str = "oxide_animation::animator::Animator";
/// Lo stato `from` di una transizione che parte da qualunque stato.
pub const ANY_STATE: &str = "*";

pub mod methods {
    /// Nessun parametro. Risponde con [`super::AnimatorList`]: le entità
    /// animate dalla scena con stato corrente e parametri.
    pub const LIST: &str = "oxide.animation.list";
    /// Parametri: [`super::EntityRef`]. Risponde con [`super::AnimatorState`].
    pub const INSPECT: &str = "oxide.animation.inspect";
    /// Parametri: [`super::SetParam`]. Cambia un parametro di un'entità.
    pub const SET_PARAM: &str = "oxide.animation.set_param";
    /// Parametri: [`super::GraphRef`]. Risponde con [`super::GraphInfo`]:
    /// definizione, errori, clip risolte e ossa del modello.
    pub const GRAPH: &str = "oxide.animation.graph";
    /// Parametri: [`super::SaveGraph`]. Scrive la definizione nel Content
    /// (RON); il gioco la ricarica a caldo.
    pub const SAVE_GRAPH: &str = "oxide.animation.save_graph";
    /// Parametri: [`super::PreviewOpen`]. Prepara l'anteprima dell'Asset
    /// Editor: il modello in uno studio fuori dalla scena, ripreso da una
    /// camera che rende su un'immagine.
    pub const PREVIEW_OPEN: &str = "oxide.animation.preview.open";
    /// Parametri: [`super::PreviewControl`]. Clip, tempo, play/pausa, loop,
    /// parametri, inquadratura.
    pub const PREVIEW_SET: &str = "oxide.animation.preview.set";
    /// Nessun parametro. Risponde con [`super::PreviewFrame`]: lo stato
    /// dell'anteprima e dove leggere l'ultima immagine. Lo studio rende solo
    /// finché qualcuno chiama questo metodo.
    pub const PREVIEW_FRAME: &str = "oxide.animation.preview.frame";
    /// Nessun parametro. Toglie lo studio dell'anteprima.
    pub const PREVIEW_CLOSE: &str = "oxide.animation.preview.close";
}

// ---------------------------------------------------------------------------
// Il file `.oxanim`

/// Una macchina a stati di animazione: clip, parametri e layer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AnimGraphDef {
    /// glTF del Content con il modello: scheletro di riferimento (maschere,
    /// retarget) e modello dell'anteprima.
    pub model: String,
    /// Nome dell'osso del root motion (di solito la radice dello scheletro).
    /// Vuoto: niente root motion; l'osso non viene toccato.
    pub root_bone: String,
    pub parameters: Vec<ParamDef>,
    pub clips: Vec<ClipDef>,
    /// In ordine: i layer dopo il primo si sovrappongono (`Override`) o si
    /// sommano (`Additive`) a quelli prima.
    pub layers: Vec<LayerDef>,
}

/// Un parametro con cui il gioco guida la macchina.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ParamDef {
    pub name: String,
    #[serde(default)]
    pub default: ParamValue,
}

/// Valore di un parametro. `Trigger` vale per un solo aggiornamento: lo
/// consuma la prima transizione che lo usa, altrimenti si spegne da solo.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum ParamValue {
    Float(f32),
    Bool(bool),
    Trigger,
}

impl Default for ParamValue {
    fn default() -> Self {
        Self::Float(0.0)
    }
}

impl ParamValue {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Float(_) => "float",
            Self::Bool(_) => "bool",
            Self::Trigger => "trigger",
        }
    }
}

/// Una clip usata dalla macchina, presa da un glTF del Content.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ClipDef {
    /// Nome con cui la usano stati e blend space.
    pub name: String,
    /// `percorso.glb#NomeAnimazione` (oppure `#3`, l'indice).
    pub source: String,
    pub looping: bool,
    /// Velocità di riproduzione (1 = quella del file).
    pub speed: f32,
    /// Il movimento dell'osso radice di questa clip muove l'entità (root
    /// motion). Senza, la clip resta sul posto.
    pub root_motion: bool,
    /// La clip viene da uno scheletro umanoide diverso da quello del modello:
    /// si converte (retarget) al caricamento.
    pub retarget: bool,
    /// Eventi (notify) a tempi della clip: passi, colpi, suoni.
    pub events: Vec<EventDef>,
}

impl Default for ClipDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            source: String::new(),
            looping: true,
            speed: 1.0,
            root_motion: false,
            retarget: false,
            events: Vec::new(),
        }
    }
}

impl ClipDef {
    /// (glTF, animazione) di `source`.
    pub fn source_parts(&self) -> Option<(&str, &str)> {
        let (file, clip) = self.source.rsplit_once('#')?;
        (!file.is_empty() && !clip.is_empty()).then_some((file, clip))
    }
}

/// Un evento a un tempo della clip.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EventDef {
    /// Secondi dall'inizio della clip.
    pub time: f32,
    pub name: String,
    /// Suono del Content da suonare nella posizione del personaggio (vuoto:
    /// nessuno). Il volume e il bus sono quelli di default (`SFX`).
    pub sound: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum LayerMode {
    /// Sostituisce la posa dei layer sotto (sulle ossa della maschera), con
    /// il peso del layer.
    #[default]
    Override,
    /// Somma la differenza fra la clip e la sua posa di riferimento.
    Additive,
}

/// Un layer: una macchina a stati che anima tutte le ossa o solo quelle
/// della maschera.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LayerDef {
    pub name: String,
    pub mode: LayerMode,
    pub weight: f32,
    /// Parametro che moltiplica il peso (`Float` fra 0 e 1, o `Bool`).
    pub weight_param: String,
    /// Secondi per seguire un cambio di peso (0 = subito).
    pub fade: f32,
    /// Ossa (con tutti i discendenti) animate dal layer; vuoto = tutte.
    pub mask: Vec<String>,
    /// Ossa (con i discendenti) tolte dalla maschera.
    pub mask_exclude: Vec<String>,
    /// Solo `Additive`: la posa di riferimento, clip e secondo. Vuota: il primo
    /// fotogramma di ogni clip.
    pub reference: Option<(String, f32)>,
    pub default_state: String,
    pub states: Vec<StateDef>,
    /// Valutate in ordine: scatta la prima le cui condizioni sono vere.
    pub transitions: Vec<TransitionDef>,
}

impl Default for LayerDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            mode: LayerMode::Override,
            weight: 1.0,
            weight_param: String::new(),
            fade: 0.2,
            mask: Vec::new(),
            mask_exclude: Vec::new(),
            reference: None,
            default_state: String::new(),
            states: Vec::new(),
            transitions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StateDef {
    pub name: String,
    pub motion: Motion,
    /// Velocità dello stato (moltiplica quella delle clip).
    pub speed: f32,
    /// Parametro `Float` che moltiplica la velocità (vuoto: nessuno).
    pub speed_param: String,
}

impl Default for StateDef {
    fn default() -> Self {
        Self { name: String::new(), motion: Motion::Clip(String::new()), speed: 1.0, speed_param: String::new() }
    }
}

/// Cosa suona uno stato.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Motion {
    Clip(String),
    /// Clip disposte su un asse: pesa le due vicine al valore del parametro.
    /// Le clip in loop restano in fase (stessa frazione del ciclo).
    BlendSpace1D { param: String, points: Vec<(f32, String)> },
    /// Clip su un piano: triangolazione di Delaunay e pesi baricentrici; fuori
    /// dal piano coperto vale il punto del bordo più vicino.
    BlendSpace2D { x: String, y: String, points: Vec<((f32, f32), String)> },
}

impl Motion {
    /// Le clip usate, in ordine.
    pub fn clips(&self) -> Vec<&str> {
        match self {
            Self::Clip(clip) => vec![clip.as_str()],
            Self::BlendSpace1D { points, .. } => points.iter().map(|(_, c)| c.as_str()).collect(),
            Self::BlendSpace2D { points, .. } => points.iter().map(|(_, c)| c.as_str()).collect(),
        }
    }

    /// I parametri letti.
    pub fn params(&self) -> Vec<&str> {
        match self {
            Self::Clip(_) => Vec::new(),
            Self::BlendSpace1D { param, .. } => vec![param.as_str()],
            Self::BlendSpace2D { x, y, .. } => vec![x.as_str(), y.as_str()],
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Clip(_) => "clip",
            Self::BlendSpace1D { .. } => "blend_space_1d",
            Self::BlendSpace2D { .. } => "blend_space_2d",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TransitionDef {
    /// Stato di partenza, o [`ANY_STATE`].
    pub from: String,
    pub to: String,
    /// Tutte vere. Vuote con `exit_time`: si passa a fine stato.
    pub when: Vec<Condition>,
    /// Frazione del ciclo dello stato di partenza (0–1) prima della quale la
    /// transizione non scatta.
    pub exit_time: Option<f32>,
    /// Secondi di dissolvenza incrociata.
    pub duration: f32,
}

impl Default for TransitionDef {
    fn default() -> Self {
        Self { from: String::new(), to: String::new(), when: Vec::new(), exit_time: None, duration: 0.2 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Condition {
    pub param: String,
    pub test: Test,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum Test {
    IsTrue,
    IsFalse,
    Greater(f32),
    Less(f32),
    /// Un `Trigger` acceso in questo aggiornamento (lo consuma).
    Triggered,
}

impl AnimGraphDef {
    pub fn param(&self, name: &str) -> Option<&ParamDef> {
        self.parameters.iter().find(|p| p.name == name)
    }

    pub fn clip(&self, name: &str) -> Option<&ClipDef> {
        self.clips.iter().find(|c| c.name == name)
    }

    /// I glTF del Content usati (modello e sorgenti delle clip), senza doppioni.
    pub fn dependencies(&self) -> Vec<String> {
        let mut out = BTreeSet::new();
        if !self.model.is_empty() {
            out.insert(self.model.clone());
        }
        for clip in &self.clips {
            if let Some((file, _)) = clip.source_parts() {
                out.insert(file.to_owned());
            }
        }
        out.into_iter().collect()
    }

    /// Gli errori della definizione (nomi sbagliati, valori fuori posto). Una
    /// definizione con errori non si usa: resta quella di prima.
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let mut seen = BTreeSet::new();
        for param in &self.parameters {
            if param.name.is_empty() {
                errors.push("a parameter has no name".to_owned());
            } else if !seen.insert(param.name.as_str()) {
                errors.push(format!("parameter \"{}\" is defined twice", param.name));
            }
        }
        let mut clip_names = BTreeSet::new();
        for clip in &self.clips {
            if clip.name.is_empty() {
                errors.push("a clip has no name".to_owned());
            } else if !clip_names.insert(clip.name.as_str()) {
                errors.push(format!("clip \"{}\" is defined twice", clip.name));
            }
            if clip.source_parts().is_none() {
                errors.push(format!("clip \"{}\": source must be \"file.glb#Animation\", not \"{}\"", clip.name, clip.source));
            }
            if !(clip.speed.is_finite() && clip.speed > 0.0) {
                errors.push(format!("clip \"{}\": speed must be greater than 0", clip.name));
            }
            if clip.events.iter().any(|e| e.name.is_empty() || !e.time.is_finite() || e.time < 0.0) {
                errors.push(format!("clip \"{}\": every event needs a name and a time >= 0", clip.name));
            }
        }
        if self.layers.is_empty() {
            errors.push("the graph has no layers".to_owned());
        }
        if self.layers.len() > 32 {
            errors.push("at most 32 layers".to_owned());
        }
        let param_kind = |name: &str| self.param(name).map(|p| p.default);
        let mut layer_names = BTreeSet::new();
        for layer in &self.layers {
            let at = |what: String| format!("layer \"{}\": {what}", layer.name);
            if !layer_names.insert(layer.name.as_str()) {
                errors.push(at("the name is used twice".to_owned()));
            }
            if !layer.weight_param.is_empty() && matches!(param_kind(&layer.weight_param), None | Some(ParamValue::Trigger)) {
                errors.push(at(format!("weight_param \"{}\" is not a Float or Bool parameter", layer.weight_param)));
            }
            if let Some((clip, _)) = &layer.reference
                && !clip_names.contains(clip.as_str())
            {
                errors.push(at(format!("reference clip \"{clip}\" does not exist")));
            }
            let mut states = BTreeSet::new();
            for state in &layer.states {
                if !states.insert(state.name.as_str()) || state.name == ANY_STATE || state.name.is_empty() {
                    errors.push(at(format!("invalid or repeated state name \"{}\"", state.name)));
                }
                for clip in state.motion.clips() {
                    if !clip_names.contains(clip) {
                        errors.push(at(format!("state \"{}\" uses the unknown clip \"{clip}\"", state.name)));
                    }
                }
                for param in state.motion.params() {
                    if !matches!(param_kind(param), Some(ParamValue::Float(_))) {
                        errors.push(at(format!("state \"{}\" reads \"{param}\", which is not a Float parameter", state.name)));
                    }
                }
                if !state.speed_param.is_empty() && !matches!(param_kind(&state.speed_param), Some(ParamValue::Float(_))) {
                    errors.push(at(format!("state \"{}\": speed_param \"{}\" is not a Float parameter", state.name, state.speed_param)));
                }
                match &state.motion {
                    Motion::Clip(_) => {}
                    Motion::BlendSpace1D { points, .. } => {
                        if points.is_empty() {
                            errors.push(at(format!("state \"{}\": the blend space has no points", state.name)));
                        }
                    }
                    Motion::BlendSpace2D { points, .. } => {
                        if points.is_empty() {
                            errors.push(at(format!("state \"{}\": the blend space has no points", state.name)));
                        }
                    }
                }
            }
            if layer.states.is_empty() {
                errors.push(at("no states".to_owned()));
            } else if !states.contains(layer.default_state.as_str()) {
                errors.push(at(format!("default_state \"{}\" does not exist", layer.default_state)));
            }
            for transition in &layer.transitions {
                if transition.from != ANY_STATE && !states.contains(transition.from.as_str()) {
                    errors.push(at(format!("transition from the unknown state \"{}\"", transition.from)));
                }
                if !states.contains(transition.to.as_str()) {
                    errors.push(at(format!("transition to the unknown state \"{}\"", transition.to)));
                }
                if !(transition.duration.is_finite() && transition.duration >= 0.0) {
                    errors.push(at(format!("transition {} → {}: duration must be >= 0", transition.from, transition.to)));
                }
                if transition.when.is_empty() && transition.exit_time.is_none() {
                    errors.push(at(format!("transition {} → {} has neither conditions nor exit_time", transition.from, transition.to)));
                }
                for condition in &transition.when {
                    let kind = param_kind(&condition.param);
                    let ok = match (condition.test, kind) {
                        (_, None) => false,
                        (Test::Triggered, Some(ParamValue::Trigger)) => true,
                        (Test::IsTrue | Test::IsFalse, Some(ParamValue::Bool(_))) => true,
                        (Test::Greater(_) | Test::Less(_), Some(ParamValue::Float(_))) => true,
                        _ => false,
                    };
                    if !ok {
                        errors.push(at(format!(
                            "transition {} → {}: test {:?} does not fit parameter \"{}\"",
                            transition.from, transition.to, condition.test, condition.param
                        )));
                    }
                }
            }
        }
        errors
    }
}

/// Le stringhe tra virgolette che finiscono in `.glb`/`.gltf` (prima di un
/// eventuale `#`): le dipendenze di un `.oxanim` per chi non vuole leggere il
/// RON (il database degli asset).
pub fn scan_dependencies(text: &str) -> Vec<String> {
    let mut out = BTreeSet::new();
    for (index, part) in text.split('"').enumerate() {
        if index % 2 == 0 {
            continue;
        }
        let file = part.split('#').next().unwrap_or(part);
        let lower = file.to_ascii_lowercase();
        if lower.ends_with(".glb") || lower.ends_with(".gltf") {
            out.insert(file.to_owned());
        }
    }
    out.into_iter().collect()
}

// ---------------------------------------------------------------------------
// BRP

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityRef {
    pub entity: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphRef {
    /// Percorso del `.oxanim` nel Content.
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetParam {
    pub entity: u64,
    pub name: String,
    /// Numero per i `Float`, booleano per `Bool` e `Trigger` (true lo accende).
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveGraph {
    pub path: String,
    pub graph: AnimGraphDef,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnimatorList {
    pub animators: Vec<AnimatorRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnimatorRow {
    pub entity: u64,
    pub name: String,
    pub graph: String,
    /// Stato corrente di ogni layer.
    pub states: Vec<String>,
    pub error: Option<String>,
}

/// Lo stato di un'entità animata (pannello Animation, anteprima).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnimatorState {
    pub entity: u64,
    pub name: String,
    pub graph: String,
    /// Il grafo è pronto (definizione, modello e clip caricati).
    pub ready: bool,
    pub error: Option<String>,
    pub paused: bool,
    pub speed: f32,
    pub root_motion: String,
    pub params: Vec<ParamState>,
    pub layers: Vec<LayerState>,
    /// Ultimi eventi (notify), i più recenti in fondo.
    pub events: Vec<String>,
    /// Spostamento del root motion nell'ultimo aggiornamento (m/s, mondo).
    pub root_velocity: [f32; 3],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParamState {
    pub name: String,
    /// `float`, `bool`, `trigger`.
    pub kind: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayerState {
    pub name: String,
    pub mode: String,
    /// Peso effettivo (dopo parametro e dissolvenza).
    pub weight: f32,
    pub state: String,
    /// Secondi nello stato corrente.
    pub state_time: f32,
    /// Frazione del ciclo dello stato corrente.
    pub normalized_time: f32,
    /// Stati in dissolvenza (uscita), con il loro peso.
    pub fading: Vec<(String, f32)>,
    /// Le clip che contribuiscono: nome, peso, tempo, durata.
    pub clips: Vec<ClipState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClipState {
    pub clip: String,
    pub weight: f32,
    pub time: f32,
    pub duration: f32,
}

/// Risposta di [`methods::GRAPH`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphInfo {
    pub path: String,
    /// `None` se il file non si legge come RON.
    pub graph: Option<AnimGraphDef>,
    /// Errori di lettura, di validazione e di caricamento delle clip.
    pub errors: Vec<String>,
    pub ready: bool,
    pub clips: Vec<ClipInfo>,
    /// Le ossa del modello, in ordine di gerarchia (nome, indice del genitore).
    pub bones: Vec<(String, Option<usize>)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClipInfo {
    pub name: String,
    pub source: String,
    pub duration: f32,
    pub looping: bool,
    pub root_motion: bool,
    pub retargeted: bool,
    /// Distanza percorsa dall'osso radice in un ciclo (m), se c'è.
    pub root_distance: f32,
    pub events: Vec<EventDef>,
}

/// Parametri di [`methods::PREVIEW_OPEN`]: un `.oxanim`, oppure un glTF da
/// cui suonare le clip così come sono.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PreviewOpen {
    pub graph: Option<String>,
    pub model: Option<String>,
    /// Larghezza e altezza dell'immagine in pixel (default 960×600).
    pub size: Option<[u32; 2]>,
}

/// Parametri di [`methods::PREVIEW_SET`]; i campi assenti restano com'erano.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PreviewControl {
    /// Suona solo questa clip (scavalca la macchina a stati). Stringa vuota:
    /// torna alla macchina a stati.
    pub clip: Option<String>,
    pub playing: Option<bool>,
    pub looping: Option<bool>,
    /// Porta la clip a questo secondo (e la mette in pausa).
    pub time: Option<f32>,
    pub speed: Option<f32>,
    pub params: BTreeMap<String, serde_json::Value>,
    /// Inquadratura: gradi intorno al personaggio, gradi dall'orizzonte, metri.
    pub orbit: Option<[f32; 3]>,
    /// Il personaggio resta fermo nello studio anche con il root motion.
    pub in_place: Option<bool>,
    /// Ricomincia (macchina a stati dallo stato iniziale, clip da 0).
    pub restart: bool,
    /// Nuova dimensione dell'immagine in pixel.
    pub size: Option<[u32; 2]>,
    pub show: Option<PreviewShow>,
    /// L'osso da evidenziare. Stringa vuota: nessuno.
    pub bone: Option<String>,
}

/// Che cosa si vede nell'anteprima (menu Show).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PreviewShow {
    pub mesh: bool,
    pub skeleton: bool,
    pub bone_names: bool,
    /// Il percorso del root motion della clip.
    pub root_motion: bool,
}

impl Default for PreviewShow {
    fn default() -> Self {
        Self { mesh: true, skeleton: false, bone_names: false, root_motion: false }
    }
}

/// Risposta di [`methods::PREVIEW_FRAME`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PreviewFrame {
    pub open: bool,
    /// Numero dell'immagine: cambia solo quando ne arriva una nuova.
    pub frame: u64,
    pub width: u32,
    pub height: u32,
    /// Il blocco con l'immagine BGRA, da leggere con [`crate::shared_image::read`]
    /// (vuoto finché la prima non è pronta).
    pub shared: String,
    pub show: PreviewShow,
    pub bone: Option<String>,
    pub clip: Option<String>,
    pub playing: bool,
    pub looping: bool,
    pub time: f32,
    pub duration: f32,
    pub state: Option<AnimatorState>,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dipendenze_dal_testo() {
        let text = r#"(model: "a/b.glb", clips: [(name: "x", source: "c/d.gltf#Walk"), (name: "y", source: "a/b.glb#2")], foo: "e.png")"#;
        assert_eq!(scan_dependencies(text), vec!["a/b.glb".to_owned(), "c/d.gltf".to_owned()]);
    }

    #[test]
    fn validazione_trova_i_nomi_sbagliati() {
        let def = AnimGraphDef {
            model: "m.glb".into(),
            parameters: vec![ParamDef { name: "speed".into(), default: ParamValue::Float(0.0) }],
            clips: vec![ClipDef { name: "idle".into(), source: "m.glb#Idle".into(), ..Default::default() }],
            layers: vec![LayerDef {
                name: "Base".into(),
                default_state: "Idle".into(),
                states: vec![StateDef { name: "Idle".into(), motion: Motion::Clip("idle".into()), ..Default::default() }],
                transitions: vec![TransitionDef {
                    from: "Idle".into(),
                    to: "Run".into(),
                    when: vec![Condition { param: "speed".into(), test: Test::IsTrue }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let errors = def.validate();
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0].contains("unknown state \"Run\""));
        assert!(errors[1].contains("does not fit parameter \"speed\""));
    }
}
