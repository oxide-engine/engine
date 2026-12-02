//! Azioni di input astratte, con binding rimappabili e contesti.
//!
//! Il gioco non legge tasti: legge **azioni** ("move", "jump", "pause")
//! dalla risorsa [`ActionState`]. Quali tasti, bottoni del mouse, assi e
//! bottoni del gamepad producono un'azione lo dice la risorsa [`InputMap`],
//! che è un dato: si definisce da codice, si cambia a runtime (rimappatura,
//! anche dall'inspector), si salva e si ricarica da file RON.
//!
//! - Un'azione è un **bottone** (premuto / appena premuto / rilasciato), un
//!   **asse 1D** o un **asse 2D**. Il valore è sempre un `Vec2`; i bottoni e
//!   gli assi 1D usano la x.
//! - Ogni azione appartiene a un **contesto** ("gameplay", "menu"). Un
//!   contesto si accende e si spegne ([`InputMap::set_context_active`]); i
//!   contesti attivi si leggono in ordine di priorità e un ingresso usato da un
//!   contesto più prioritario non arriva a quelli sotto (il menu di pausa
//!   "mangia" Invio prima del gameplay).
//! - [`InjectedInput`] somma valori dall'esterno: test, BRP, agenti.
//! - [`Rebinding`] ascolta il prossimo tasto premuto e lo assegna a
//!   un'azione; [`BindingsFile`] salva i binding in un thread di lavoro.
//!
//! Perché non `bevy_enhanced_input` o `leafwing-input-manager`: vedi
//! `docs/gameplay-framework.md`. In breve: i binding devono essere dati
//! `Reflect` e serializzabili (inspector, file, BRP), le due librerie
//! cambiano API a ogni versione e il costo per frame qui è un ciclo piatto
//! sui binding (pochi microsecondi anche con centinaia di azioni).

use std::collections::HashMap;
use std::path::PathBuf;

use bevy::input::InputSystems;
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll};
use bevy::prelude::*;
use bevy::tasks::IoTaskPool;
use serde::{Deserialize, Serialize};

/// Che tipo di valore produce un'azione.
#[derive(Reflect, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActionKind {
    /// Premuto o no (con `just_pressed`, `just_released`, durata).
    #[default]
    Button,
    /// Un valore in [-1, 1] (grilletti, timone).
    Axis1D,
    /// Un vettore di lunghezza ≤ 1 (movimento, mira).
    Axis2D,
}

/// Da dove viene un valore.
#[derive(Reflect, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum InputSource {
    Key(KeyCode),
    MouseButton(MouseButton),
    GamepadButton(GamepadButton),
    /// Un asse del gamepad, in [-1, 1].
    GamepadAxis(GamepadAxis),
    /// Asse 1D da due tasti.
    KeyAxis { negative: KeyCode, positive: KeyCode },
    /// Asse 2D da quattro tasti (y verso l'alto/avanti).
    Keys2D { up: KeyCode, down: KeyCode, left: KeyCode, right: KeyCode },
    LeftStick,
    RightStick,
    DPad,
    /// Movimento del mouse in questo frame, in pixel (y verso l'alto). Non
    /// viene limitato a 1.
    MouseMotion,
    /// Rotella in questo frame (righe o pixel).
    MouseWheel,
}

impl InputSource {
    /// WASD.
    pub const WASD: Self = Self::Keys2D { up: KeyCode::KeyW, down: KeyCode::KeyS, left: KeyCode::KeyA, right: KeyCode::KeyD };
    /// Le frecce.
    pub const ARROWS: Self =
        Self::Keys2D { up: KeyCode::ArrowUp, down: KeyCode::ArrowDown, left: KeyCode::ArrowLeft, right: KeyCode::ArrowRight };

    fn is_unbounded(&self) -> bool {
        matches!(self, Self::MouseMotion | Self::MouseWheel)
    }

    /// Un nome leggibile per la UI ("Space", "Gamepad South", "WASD").
    pub fn label(&self) -> String {
        fn key(code: &KeyCode) -> String {
            let text = format!("{code:?}");
            text.strip_prefix("Key").or_else(|| text.strip_prefix("Digit")).unwrap_or(&text).to_owned()
        }
        match self {
            Self::Key(code) => key(code),
            Self::MouseButton(button) => format!("Mouse {button:?}"),
            Self::GamepadButton(button) => format!("Gamepad {button:?}"),
            Self::GamepadAxis(axis) => format!("Gamepad {axis:?}"),
            Self::KeyAxis { negative, positive } => format!("{}/{}", key(negative), key(positive)),
            Self::Keys2D { up, down, left, right } => format!("{}{}{}{}", key(up), key(left), key(down), key(right)),
            Self::LeftStick => "Left Stick".into(),
            Self::RightStick => "Right Stick".into(),
            Self::DPad => "D-Pad".into(),
            Self::MouseMotion => "Mouse".into(),
            Self::MouseWheel => "Mouse Wheel".into(),
        }
    }
}

fn one() -> Vec2 {
    Vec2::ONE
}

/// Un ingresso legato a un'azione.
#[derive(Reflect, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Binding {
    pub source: InputSource,
    /// Moltiplica il valore, componente per componente. Con un tasto su
    /// un'azione 2D dice la direzione: `Vec2::Y` per "avanti".
    #[serde(default = "one")]
    pub scale: Vec2,
    /// Sotto questa intensità il valore conta come zero (levette).
    #[serde(default)]
    pub dead_zone: f32,
}

impl Binding {
    pub fn new(source: InputSource) -> Self {
        let dead_zone = match source {
            InputSource::LeftStick | InputSource::RightStick | InputSource::GamepadAxis(_) => 0.15,
            _ => 0.0,
        };
        Self { source, scale: Vec2::ONE, dead_zone }
    }

    pub fn key(code: KeyCode) -> Self {
        Self::new(InputSource::Key(code))
    }

    pub fn mouse(button: MouseButton) -> Self {
        Self::new(InputSource::MouseButton(button))
    }

    pub fn gamepad(button: GamepadButton) -> Self {
        Self::new(InputSource::GamepadButton(button))
    }

    pub fn with_scale(mut self, scale: Vec2) -> Self {
        self.scale = scale;
        self
    }

    pub fn with_dead_zone(mut self, dead_zone: f32) -> Self {
        self.dead_zone = dead_zone;
        self
    }
}

impl From<InputSource> for Binding {
    fn from(source: InputSource) -> Self {
        Self::new(source)
    }
}

impl From<KeyCode> for Binding {
    fn from(code: KeyCode) -> Self {
        Self::key(code)
    }
}

impl From<MouseButton> for Binding {
    fn from(button: MouseButton) -> Self {
        Self::mouse(button)
    }
}

impl From<GamepadButton> for Binding {
    fn from(button: GamepadButton) -> Self {
        Self::gamepad(button)
    }
}

/// Un'azione e i suoi binding.
#[derive(Reflect, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ActionDef {
    pub name: String,
    pub kind: ActionKind,
    /// Il contesto a cui appartiene.
    pub context: String,
    pub bindings: Vec<Binding>,
}

impl ActionDef {
    pub fn new(name: impl Into<String>, kind: ActionKind, context: impl Into<String>) -> Self {
        Self { name: name.into(), kind, context: context.into(), bindings: Vec::new() }
    }

    pub fn bind(mut self, binding: impl Into<Binding>) -> Self {
        self.bindings.push(binding.into());
        self
    }
}

/// Un gruppo di azioni che si accende e si spegne insieme.
#[derive(Reflect, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct InputContext {
    pub name: String,
    /// I contesti più prioritari leggono gli ingressi per primi.
    pub priority: i32,
    pub active: bool,
}

/// Contesti e azioni del gioco: tutto quello che serve per tradurre l'hardware
/// in azioni. È un dato modificabile a runtime.
#[derive(Resource, Reflect, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct InputMap {
    pub contexts: Vec<InputContext>,
    pub actions: Vec<ActionDef>,
}

impl InputMap {
    /// Aggiunge (o sostituisce) un contesto.
    pub fn add_context(&mut self, name: impl Into<String>, priority: i32, active: bool) -> &mut Self {
        let name = name.into();
        self.contexts.retain(|c| c.name != name);
        self.contexts.push(InputContext { name, priority, active });
        self
    }

    /// Aggiunge (o sostituisce) un'azione.
    pub fn add_action(&mut self, action: ActionDef) -> &mut Self {
        self.actions.retain(|a| a.name != action.name);
        self.actions.push(action);
        self
    }

    pub fn action(&self, name: &str) -> Option<&ActionDef> {
        self.actions.iter().find(|a| a.name == name)
    }

    pub fn action_mut(&mut self, name: &str) -> Option<&mut ActionDef> {
        self.actions.iter_mut().find(|a| a.name == name)
    }

    pub fn set_context_active(&mut self, name: &str, active: bool) {
        for context in self.contexts.iter_mut().filter(|c| c.name == name) {
            context.active = active;
        }
    }

    pub fn is_context_active(&self, name: &str) -> bool {
        self.contexts.iter().any(|c| c.name == name && c.active)
    }

    /// Sostituisce il binding `slot` dell'azione (o lo aggiunge se `slot` è
    /// oltre la fine). Falso se l'azione non esiste.
    pub fn rebind(&mut self, action: &str, slot: usize, source: InputSource) -> bool {
        let Some(action) = self.action_mut(action) else {
            return false;
        };
        match action.bindings.get_mut(slot) {
            Some(binding) => binding.source = source,
            None => action.bindings.push(Binding::new(source)),
        }
        true
    }

    /// Solo i binding, per azione: è quello che si salva su file.
    pub fn bindings(&self) -> SavedBindings {
        SavedBindings {
            version: SavedBindings::VERSION,
            actions: self.actions.iter().map(|a| (a.name.clone(), a.bindings.clone())).collect(),
        }
    }

    /// Applica binding salvati alle azioni che esistono ancora; le altre
    /// restano con i loro default. Restituisce quante azioni ha cambiato.
    pub fn apply_bindings(&mut self, saved: &SavedBindings) -> usize {
        let mut changed = 0;
        for (name, bindings) in &saved.actions {
            if let Some(action) = self.action_mut(name) {
                action.bindings = bindings.clone();
                changed += 1;
            }
        }
        changed
    }
}

/// I binding scritti su file (RON), con la versione del formato.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedBindings {
    pub version: u32,
    pub actions: Vec<(String, Vec<Binding>)>,
}

impl SavedBindings {
    pub const VERSION: u32 = 1;

    pub fn to_ron(&self) -> Result<String, ron::Error> {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
    }

    pub fn from_ron(text: &str) -> Result<Self, String> {
        let saved: Self = ron::from_str(text).map_err(|err| err.to_string())?;
        if saved.version > Self::VERSION {
            return Err(format!("bindings version {} is newer than {}", saved.version, Self::VERSION));
        }
        Ok(saved)
    }
}

/// Lo stato di un'azione in questo frame.
#[derive(Reflect, Clone, Debug, Default, PartialEq)]
pub struct ActionValue {
    pub name: String,
    pub kind: ActionKind,
    /// Valore combinato dei binding (la x per bottoni e assi 1D).
    pub value: Vec2,
    pub pressed: bool,
    pub just_pressed: bool,
    pub just_released: bool,
    /// Da quanti secondi è premuta (0 se non lo è).
    pub held_secs: f32,
    /// Il suo contesto è attivo (o c'è input iniettato).
    pub active: bool,
}

/// Lo stato di tutte le azioni, aggiornato in `PreUpdate` dopo l'input di Bevy.
#[derive(Resource, Reflect, Clone, Debug, Default)]
#[reflect(Resource, Default)]
pub struct ActionState {
    pub actions: Vec<ActionValue>,
    #[reflect(ignore)]
    index: HashMap<String, usize>,
}

impl ActionState {
    pub fn get(&self, name: &str) -> Option<&ActionValue> {
        self.index.get(name).and_then(|&i| self.actions.get(i))
    }

    pub fn pressed(&self, name: &str) -> bool {
        self.get(name).is_some_and(|a| a.pressed)
    }

    pub fn just_pressed(&self, name: &str) -> bool {
        self.get(name).is_some_and(|a| a.just_pressed)
    }

    pub fn just_released(&self, name: &str) -> bool {
        self.get(name).is_some_and(|a| a.just_released)
    }

    /// Valore di un asse 1D (o di un bottone: 0 o 1).
    pub fn value(&self, name: &str) -> f32 {
        self.get(name).map_or(0.0, |a| a.value.x)
    }

    pub fn axis2d(&self, name: &str) -> Vec2 {
        self.get(name).map_or(Vec2::ZERO, |a| a.value)
    }

    /// Dimentica pressioni e valori: dopo un cambio di contesto, così un tasto
    /// tenuto premuto non "rimbalza" nel contesto nuovo.
    pub fn clear(&mut self) {
        for action in &mut self.actions {
            let name = std::mem::take(&mut action.name);
            *action = ActionValue { name, kind: action.kind, ..default() };
        }
    }
}

/// Valori sommati agli ingressi veri: pilotano il gioco da test, BRP o agenti.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct InjectedInput {
    /// Valori tenuti finché non si tolgono (nome dell'azione → valore).
    pub held: HashMap<String, Vec2>,
    /// Pressioni di un frame: l'azione risulta premuta per un frame e poi
    /// rilasciata.
    pub taps: Vec<String>,
}

impl InjectedInput {
    pub fn hold(&mut self, action: impl Into<String>, value: Vec2) {
        self.held.insert(action.into(), value);
    }

    pub fn release(&mut self, action: &str) {
        self.held.remove(action);
    }

    pub fn tap(&mut self, action: impl Into<String>) {
        self.taps.push(action.into());
    }
}

/// Rimappatura interattiva: con `target` impostato, il prossimo tasto,
/// bottone del mouse o del gamepad premuto diventa il binding `slot`
/// dell'azione. Esc annulla.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct Rebinding {
    pub target: Option<RebindTarget>,
}

#[derive(Reflect, Clone, Debug, PartialEq)]
pub struct RebindTarget {
    pub action: String,
    pub slot: usize,
}

impl Rebinding {
    pub fn start(&mut self, action: impl Into<String>, slot: usize) {
        self.target = Some(RebindTarget { action: action.into(), slot });
    }

    pub fn is_listening(&self) -> bool {
        self.target.is_some()
    }
}

/// Un binding è cambiato (rimappatura interattiva o da BRP).
#[derive(Message, Clone, Debug, PartialEq)]
pub struct BindingChanged {
    pub action: String,
    pub slot: usize,
    pub source: InputSource,
}

/// Dove salvare i binding. Se c'è, all'avvio i binding salvati sostituiscono
/// i default e ogni rimappatura li riscrive (in un thread di IO).
#[derive(Resource, Clone, Debug)]
pub struct BindingsFile(pub PathBuf);

/// Aggiornamento delle azioni, in `PreUpdate` dopo l'input di Bevy.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct InputActionSystems;

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<InputMap>()
        .init_resource::<ActionState>()
        .init_resource::<InjectedInput>()
        .init_resource::<Rebinding>()
        .add_message::<BindingChanged>()
        .configure_sets(PreUpdate, InputActionSystems.after(InputSystems))
        .add_systems(PostStartup, load_bindings)
        .add_systems(
            PreUpdate,
            (listen_for_rebind, update_actions, save_bindings_on_change).chain().in_set(InputActionSystems),
        );
}

/// Comodità per dichiarare contesti e azioni mentre si costruisce l'app.
pub trait InputAppExt {
    fn add_input_context(&mut self, name: impl Into<String>, priority: i32, active: bool) -> &mut Self;
    fn add_input_action(&mut self, action: ActionDef) -> &mut Self;
}

impl InputAppExt for App {
    fn add_input_context(&mut self, name: impl Into<String>, priority: i32, active: bool) -> &mut Self {
        self.world_mut().get_resource_or_init::<InputMap>().add_context(name, priority, active);
        self
    }

    fn add_input_action(&mut self, action: ActionDef) -> &mut Self {
        self.world_mut().get_resource_or_init::<InputMap>().add_action(action);
        self
    }
}

/// Lo stato dell'hardware in questo frame, letto una volta per tutte le azioni.
pub struct RawInput<'a> {
    pub keys: Option<&'a ButtonInput<KeyCode>>,
    pub mouse: Option<&'a ButtonInput<MouseButton>>,
    pub motion: Vec2,
    pub wheel: Vec2,
    pub gamepads: Vec<&'a Gamepad>,
}

impl RawInput<'_> {
    fn key(&self, code: KeyCode) -> f32 {
        self.keys.is_some_and(|k| k.pressed(code)) as u8 as f32
    }

    /// Valore grezzo di una sorgente.
    pub fn read(&self, source: &InputSource) -> Vec2 {
        match *source {
            InputSource::Key(code) => Vec2::new(self.key(code), 0.0),
            InputSource::MouseButton(button) => Vec2::new(self.mouse.is_some_and(|m| m.pressed(button)) as u8 as f32, 0.0),
            InputSource::GamepadButton(button) => {
                let value = self.gamepads.iter().map(|g| g.get(button).unwrap_or(0.0)).fold(0.0, f32::max);
                Vec2::new(value, 0.0)
            }
            InputSource::GamepadAxis(axis) => {
                let value = self.gamepads.iter().map(|g| g.get(axis).unwrap_or(0.0)).fold(0.0, |a: f32, b| if b.abs() > a.abs() { b } else { a });
                Vec2::new(value, 0.0)
            }
            InputSource::KeyAxis { negative, positive } => Vec2::new(self.key(positive) - self.key(negative), 0.0),
            InputSource::Keys2D { up, down, left, right } => {
                Vec2::new(self.key(right) - self.key(left), self.key(up) - self.key(down))
            }
            InputSource::LeftStick => self.strongest(|g| g.left_stick()),
            InputSource::RightStick => self.strongest(|g| g.right_stick()),
            InputSource::DPad => self.strongest(|g| g.dpad()),
            InputSource::MouseMotion => Vec2::new(self.motion.x, -self.motion.y),
            InputSource::MouseWheel => self.wheel,
        }
    }

    fn strongest(&self, read: impl Fn(&Gamepad) -> Vec2) -> Vec2 {
        self.gamepads.iter().map(|g| read(g)).fold(Vec2::ZERO, |a, b| if b.length_squared() > a.length_squared() { b } else { a })
    }
}

/// Un bottone conta come premuto da questa intensità in su.
const PRESS_THRESHOLD: f32 = 0.5;

/// Il cuore dell'input: calcola i valori di tutte le azioni. Funzione pura
/// sullo stato dell'hardware, quindi testabile senza finestra.
pub fn evaluate(map: &InputMap, raw: &RawInput, injected: &InjectedInput, state: &mut ActionState, dt: f32) {
    // Ricostruisce l'indice se le azioni sono cambiate.
    if state.actions.len() != map.actions.len()
        || state.actions.iter().zip(&map.actions).any(|(s, a)| s.name != a.name || s.kind != a.kind)
    {
        let old: HashMap<String, ActionValue> = state.actions.drain(..).map(|a| (a.name.clone(), a)).collect();
        state.actions = map
            .actions
            .iter()
            .map(|a| {
                // Un'azione nuova conta come già attiva: al primo frame un
                // tasto premuto scatta normalmente.
                let mut value = old.get(&a.name).cloned().unwrap_or(ActionValue { active: true, ..default() });
                value.name = a.name.clone();
                value.kind = a.kind;
                value
            })
            .collect();
        state.index = state.actions.iter().enumerate().map(|(i, a)| (a.name.clone(), i)).collect();
    }

    // Contesti attivi in ordine di priorità (decrescente).
    let mut contexts: Vec<&InputContext> = map.contexts.iter().filter(|c| c.active).collect();
    contexts.sort_by_key(|c| std::cmp::Reverse(c.priority));
    // Gli ingressi già usati da un contesto più prioritario.
    let mut consumed: Vec<InputSource> = Vec::new();
    let mut values = vec![Vec2::ZERO; map.actions.len()];
    let mut live = vec![false; map.actions.len()];
    // Azioni con un ingresso premuto ma preso da un contesto più prioritario.
    let mut blocked = vec![false; map.actions.len()];
    for context in contexts {
        let mut used_here: Vec<InputSource> = Vec::new();
        for (i, action) in map.actions.iter().enumerate().filter(|(_, a)| a.context == context.name) {
            live[i] = true;
            let mut sum = Vec2::ZERO;
            let mut unbounded = false;
            for binding in &action.bindings {
                if consumed.contains(&binding.source) {
                    blocked[i] |= raw.read(&binding.source).length() > binding.dead_zone;
                    continue;
                }
                let raw_value = raw.read(&binding.source);
                if raw_value.length() <= binding.dead_zone {
                    continue;
                }
                sum += raw_value * binding.scale;
                unbounded |= binding.source.is_unbounded();
                used_here.push(binding.source);
            }
            values[i] = if unbounded { sum } else { sum.clamp_length_max(1.0) };
        }
        consumed.extend(used_here);
    }
    // L'input iniettato vale anche per contesti spenti: lo vuole chi pilota.
    for (i, action) in map.actions.iter().enumerate() {
        if let Some(value) = injected.held.get(&action.name) {
            values[i] += *value;
            live[i] = true;
        }
        if injected.taps.iter().any(|t| *t == action.name) {
            values[i] += Vec2::X;
            live[i] = true;
        }
    }

    for (i, action) in map.actions.iter().enumerate() {
        let entry = &mut state.actions[i];
        let value = match action.kind {
            ActionKind::Button => Vec2::new(values[i].x.abs().max(values[i].y.abs()), 0.0),
            ActionKind::Axis1D => Vec2::new(values[i].x, 0.0),
            ActionKind::Axis2D => values[i],
        };
        let pressed = live[i] && value.length() >= PRESS_THRESHOLD;
        // Un'azione appena attivata (cambio di contesto) con il tasto già giù
        // non "scatta": il tasto che ha aperto il menu non deve anche
        // premere il primo bottone del menu.
        let available = live[i] && !blocked[i];
        let newly_active = available && !entry.active;
        entry.active = available;
        entry.just_pressed = pressed && !entry.pressed && !newly_active;
        entry.just_released = !pressed && entry.pressed;
        entry.held_secs = if pressed { entry.held_secs + dt } else { 0.0 };
        entry.pressed = pressed;
        entry.value = value;
    }
}

fn update_actions(
    map: Res<InputMap>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    motion: Option<Res<AccumulatedMouseMotion>>,
    wheel: Option<Res<AccumulatedMouseScroll>>,
    gamepads: Query<&Gamepad>,
    time: Res<Time<Real>>,
    rebinding: Res<Rebinding>,
    mut injected: ResMut<InjectedInput>,
    mut state: ResMut<ActionState>,
) {
    let raw = RawInput {
        // Durante una rimappatura il tasto premuto non deve anche agire.
        keys: keys.as_deref().filter(|_| !rebinding.is_listening()),
        mouse: mouse.as_deref().filter(|_| !rebinding.is_listening()),
        motion: motion.map_or(Vec2::ZERO, |m| m.delta),
        wheel: wheel.map_or(Vec2::ZERO, |w| w.delta),
        gamepads: if rebinding.is_listening() { Vec::new() } else { gamepads.iter().collect() },
    };
    evaluate(&map, &raw, &injected, &mut state, time.delta_secs());
    if !injected.taps.is_empty() {
        injected.taps.clear();
    }
}

fn listen_for_rebind(
    mut rebinding: ResMut<Rebinding>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    gamepads: Query<&Gamepad>,
    mut map: ResMut<InputMap>,
    mut changed: MessageWriter<BindingChanged>,
) {
    let Some(target) = rebinding.target.clone() else {
        return;
    };
    let mut source = None;
    if let Some(keys) = &keys {
        if keys.just_pressed(KeyCode::Escape) {
            rebinding.target = None;
            return;
        }
        source = keys.get_just_pressed().next().map(|k| InputSource::Key(*k));
    }
    if source.is_none() {
        source = mouse.as_ref().and_then(|m| m.get_just_pressed().next()).map(|b| InputSource::MouseButton(*b));
    }
    if source.is_none() {
        source = gamepads.iter().find_map(|g| g.get_just_pressed().next().copied()).map(InputSource::GamepadButton);
    }
    let Some(source) = source else {
        return;
    };
    rebinding.target = None;
    if map.rebind(&target.action, target.slot, source) {
        info!("input: \"{}\" slot {} → {}", target.action, target.slot, source.label());
        changed.write(BindingChanged { action: target.action, slot: target.slot, source });
    }
}

fn load_bindings(file: Option<Res<BindingsFile>>, mut map: ResMut<InputMap>) {
    let Some(file) = file else {
        return;
    };
    // Lettura sincrona: il file è minuscolo e i binding devono valere dal
    // primo frame. La scrittura invece va nel thread di IO.
    let Ok(text) = std::fs::read_to_string(&file.0) else {
        return;
    };
    match SavedBindings::from_ron(&text) {
        Ok(saved) => {
            let changed = map.apply_bindings(&saved);
            info!("input: {changed} azioni con i binding di {}", file.0.display());
        }
        Err(err) => warn!("input: {} ignorato: {err}", file.0.display()),
    }
}

fn save_bindings_on_change(file: Option<Res<BindingsFile>>, map: Res<InputMap>, mut changed: MessageReader<BindingChanged>) {
    if changed.read().count() == 0 {
        return;
    }
    if let Some(file) = file {
        save_bindings(&map, file.0.clone());
    }
}

/// Scrive i binding in un thread di IO (scrittura atomica: file temporaneo e
/// rinomina).
pub fn save_bindings(map: &InputMap, path: PathBuf) {
    let saved = map.bindings();
    IoTaskPool::get()
        .spawn(async move {
            let result = saved
                .to_ron()
                .map_err(|err| err.to_string())
                .and_then(|text| crate::save::write_atomic(&path, text.as_bytes()).map_err(|err| err.to_string()));
            match result {
                Ok(()) => info!("input: binding salvati in {}", path.display()),
                Err(err) => error!("input: impossibile salvare {}: {err}", path.display()),
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> InputMap {
        let mut map = InputMap::default();
        map.add_context("gameplay", 0, true).add_context("menu", 10, false);
        map.add_action(
            ActionDef::new("move", ActionKind::Axis2D, "gameplay")
                .bind(InputSource::WASD)
                .bind(Binding::key(KeyCode::ArrowUp).with_scale(Vec2::Y))
                .bind(InputSource::LeftStick),
        )
        .add_action(ActionDef::new("jump", ActionKind::Button, "gameplay").bind(KeyCode::Space).bind(GamepadButton::South))
        .add_action(ActionDef::new("confirm", ActionKind::Button, "menu").bind(KeyCode::Space));
        map
    }

    fn raw(keys: &ButtonInput<KeyCode>) -> RawInput<'_> {
        RawInput { keys: Some(keys), mouse: None, motion: Vec2::ZERO, wheel: Vec2::ZERO, gamepads: Vec::new() }
    }

    #[test]
    fn buttons_and_axes() {
        let map = map();
        let mut state = ActionState::default();
        let mut keys = ButtonInput::<KeyCode>::default();
        keys.press(KeyCode::KeyD);
        keys.press(KeyCode::KeyW);
        keys.press(KeyCode::Space);
        evaluate(&map, &raw(&keys), &InjectedInput::default(), &mut state, 0.1);
        let movement = state.axis2d("move");
        assert!((movement - Vec2::new(1.0, 1.0).normalize()).length() < 1e-5, "{movement}");
        assert!(state.just_pressed("jump") && state.pressed("jump"));

        evaluate(&map, &raw(&keys), &InjectedInput::default(), &mut state, 0.1);
        assert!(state.pressed("jump") && !state.just_pressed("jump"));
        assert!((state.get("jump").unwrap().held_secs - 0.2).abs() < 1e-5);

        keys.release(KeyCode::Space);
        evaluate(&map, &raw(&keys), &InjectedInput::default(), &mut state, 0.1);
        assert!(state.just_released("jump") && !state.pressed("jump"));
    }

    #[test]
    fn higher_context_consumes_shared_keys() {
        let mut map = map();
        let mut keys = ButtonInput::<KeyCode>::default();
        keys.press(KeyCode::Space);
        let mut state = ActionState::default();
        evaluate(&map, &raw(&keys), &InjectedInput::default(), &mut state, 0.0);
        assert!(state.pressed("jump") && !state.pressed("confirm"), "menu spento");

        map.set_context_active("menu", true);
        let mut state = ActionState::default();
        evaluate(&map, &raw(&keys), &InjectedInput::default(), &mut state, 0.0);
        assert!(state.pressed("confirm") && !state.pressed("jump"), "il menu mangia Space");
        assert!(state.just_pressed("confirm"), "stato nuovo: nessun cambio di contesto");

        // Il menu si chiude con Space tenuto: "jump" torna attivo ma non scatta.
        map.set_context_active("menu", false);
        evaluate(&map, &raw(&keys), &InjectedInput::default(), &mut state, 0.0);
        assert!(state.pressed("jump") && !state.just_pressed("jump"));
    }

    #[test]
    fn injected_input_and_rebinding_round_trip() {
        let mut map = map();
        let keys = ButtonInput::<KeyCode>::default();
        let mut injected = InjectedInput::default();
        injected.hold("move", Vec2::new(-1.0, 0.0));
        injected.tap("jump");
        let mut state = ActionState::default();
        evaluate(&map, &raw(&keys), &injected, &mut state, 0.0);
        assert_eq!(state.axis2d("move"), Vec2::new(-1.0, 0.0));
        assert!(state.just_pressed("jump"));

        assert!(map.rebind("jump", 0, InputSource::Key(KeyCode::KeyJ)));
        let text = map.bindings().to_ron().unwrap();
        let mut fresh = self::map();
        assert_eq!(fresh.apply_bindings(&SavedBindings::from_ron(&text).unwrap()), 3);
        assert_eq!(fresh.action("jump").unwrap().bindings[0].source, InputSource::Key(KeyCode::KeyJ));
    }
}
