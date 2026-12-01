//! La sessione di editing: il processo di gioco, il collegamento BRP e lo
//! stato condiviso fra i pannelli (entità, selezione, componenti della
//! selezione, log, annulla/ripeti).
//!
//! È un'entità GPUI globale; i pannelli la osservano e si ridisegnano quando
//! cambia. Ogni chiamata BRP gira sul background executor: il thread
//! dell'interfaccia non aspetta mai la rete.

use crate::i18n::{tr, trf};
use crate::brp::{self, BrpClient, EntityComponents, EntityRow};
use crate::game_process::{GameProcess, OutputLine, default_game_executable};
use crate::log::{Level, LogBuffer};
use crate::reflect::Schema;
use crate::undo::{Edit, UndoLog, Write};
use crate::viewport::ViewportSync;
use anyhow::Result;
use gpui::{App, AppContext as _, Context, Entity, Global, SharedString};
use oxide_protocol::{EditorPoll, GizmoMode, PROTOCOL_VERSION, TransformData};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum GameState {
    NotStarted,
    Starting,
    Connected,
    /// Il gioco risponde ma parla un'altra versione del protocollo.
    Incompatible(u32),
    /// Il processo è terminato da solo.
    Exited(String),
    Failed(String),
}

impl GameState {
    pub fn label(&self) -> SharedString {
        match self {
            Self::NotStarted => tr("Game not started"),
            Self::Starting => tr("Starting game…"),
            Self::Connected => tr("Connected"),
            Self::Incompatible(version) => {
                trf("Incompatible protocol: editor {editor}, game {game}", &[("editor", &PROTOCOL_VERSION), ("game", version)]).into()
            }
            Self::Exited(reason) => trf("Game exited: {reason}", &[("reason", reason)]).into(),
            Self::Failed(reason) => trf("Error: {reason}", &[("reason", reason)]).into(),
        }
    }

    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }

    /// Stato da evidenziare (gioco caduto o non raggiungibile).
    pub fn is_problem(&self) -> bool {
        matches!(self, Self::Incompatible(_) | Self::Exited(_) | Self::Failed(_))
    }
}

/// I componenti dell'entità selezionata, come li ha letti l'ultima richiesta.
pub struct Details {
    pub entity: u64,
    pub components: EntityComponents,
}

pub struct Session {
    executable: Option<PathBuf>,
    main_hwnd: isize,
    pub state: GameState,
    game: Option<GameProcess>,
    client: Option<Arc<BrpClient>>,
    /// Cresce a ogni avvio: i task di un processo precedente si fermano da soli.
    generation: u64,
    output: Option<Receiver<OutputLine>>,
    pub log: LogBuffer,
    pub entities: Vec<EntityRow>,
    pub selected: Option<u64>,
    pub details: Option<Details>,
    pub schema: Arc<Schema>,
    pub undo: UndoLog,
    pub paused: bool,
    pub gizmo_mode: GizmoMode,
    pub viewport: ViewportSync,
    pub scene_path: Option<PathBuf>,
    /// Revisioni lette dall'ultimo poll del runtime.
    runtime_selection_revision: u64,
    world_revision: Option<u64>,
    poll_in_flight: bool,
    details_in_flight: bool,
    last_details: Instant,
    /// Errori BRP consecutivi: oltre una soglia si ritenta il collegamento.
    failures: u32,
}

struct GlobalSession(Entity<Session>);

impl Global for GlobalSession {}

const TICK: Duration = Duration::from_millis(100);
const DETAILS_REFRESH: Duration = Duration::from_millis(400);

impl Session {
    pub fn init(cx: &mut App) -> Entity<Session> {
        let executable = default_game_executable();
        let session = cx.new(|cx| {
            let mut session = Self {
                executable: executable.as_ref().ok().cloned(),
                main_hwnd: 0,
                state: GameState::NotStarted,
                game: None,
                client: None,
                generation: 0,
                output: None,
                log: LogBuffer::default(),
                entities: Vec::new(),
                selected: None,
                details: None,
                schema: Arc::new(Schema::default()),
                undo: UndoLog::default(),
                paused: true,
                gizmo_mode: GizmoMode::Translate,
                viewport: ViewportSync::new(),
                scene_path: None,
                runtime_selection_revision: 0,
                world_revision: None,
                poll_in_flight: false,
                details_in_flight: false,
                last_details: Instant::now(),
                failures: 0,
            };
            if let Err(err) = &executable {
                session.state = GameState::Failed(format!("{err:#}"));
            }
            session.start_ticking(cx);
            session
        });
        cx.set_global(GlobalSession(session.clone()));
        session
    }

    pub fn global(cx: &App) -> Entity<Session> {
        cx.global::<GlobalSession>().0.clone()
    }

    fn start_ticking(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Avvia il gioco agganciandolo alla finestra principale dell'editor.
    pub fn start(&mut self, main_hwnd: isize, cx: &mut Context<Self>) {
        self.main_hwnd = main_hwnd;
        self.restart(cx);
    }

    pub fn restart(&mut self, cx: &mut Context<Self>) {
        let Some(executable) = self.executable.clone() else {
            return;
        };
        // Il vecchio processo (se c'è) muore qui: `Drop` lo termina.
        self.game = None;
        self.client = None;
        self.viewport.set_client(None);
        self.generation += 1;
        self.entities.clear();
        self.details = None;
        self.selected = None;
        self.undo.clear();
        self.world_revision = None;
        self.runtime_selection_revision = 0;
        self.poll_in_flight = false;
        self.details_in_flight = false;
        self.failures = 0;

        let (sender, receiver) = mpsc::channel();
        match GameProcess::spawn(&executable, self.main_hwnd, sender) {
            Ok(game) => {
                self.log.editor(Level::Info, trf("Starting {path} (BRP port {port})", &[("path", &executable.display()), ("port", &game.brp_port)]));
                let client = Arc::new(BrpClient::new(game.brp_port));
                // Il viewport può già dire al gioco dove mettersi: il thread
                // ritenta finché il gioco non risponde.
                self.viewport.set_client(Some(client.clone()));
                self.client = Some(client);
                self.output = Some(receiver);
                self.game = Some(game);
                self.state = GameState::Starting;
                self.connect(cx);
            }
            Err(err) => {
                self.state = GameState::Failed(format!("{err:#}"));
                self.log.editor(Level::Error, format!("{err:#}"));
            }
        }
        cx.notify();
    }

    /// Aspetta che il gioco risponda, controlla la versione del protocollo,
    /// poi legge schema ed entità.
    fn connect(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        let generation = self.generation;
        self.state = GameState::Starting;
        cx.spawn(async move |this, cx| {
            let hello = loop {
                let attempt = {
                    let client = client.clone();
                    cx.background_executor().spawn(async move { client.hello() }).await
                };
                let alive = this
                    .update(cx, |this, _| this.generation == generation && this.game.is_some())
                    .unwrap_or(false);
                if !alive {
                    return;
                }
                match attempt {
                    Ok(hello) => break hello,
                    Err(_) => cx.background_executor().timer(Duration::from_millis(250)).await,
                }
            };
            let compatible = hello.protocol_version == PROTOCOL_VERSION;
            let schema = if compatible {
                let client = client.clone();
                Some(cx.background_executor().spawn(async move { client.registry_schema() }).await)
            } else {
                None
            };
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if !compatible {
                    this.state = GameState::Incompatible(hello.protocol_version);
                    this.log.editor(Level::Error, this.state.label().to_string());
                    cx.notify();
                    return;
                }
                match schema {
                    Some(Ok(schema)) => this.schema = Arc::new(Schema::from_registry(schema)),
                    Some(Err(err)) => this.log.editor(Level::Warn, format!("Schema di reflection non disponibile: {err:#}")),
                    None => {}
                }
                this.state = GameState::Connected;
                this.failures = 0;
                this.log.editor(Level::Info, tr("Connected to the game").to_string());
                // Il runtime parte con la simulazione in pausa.
                this.paused = true;
                this.refresh_entities(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(output) = &self.output {
            while let Ok(line) = output.try_recv() {
                self.log.push_game_line(line.stream, &line.text);
                changed = true;
            }
        }
        if let Some(game) = &mut self.game
            && let Some(status) = game.exit_status()
        {
            let reason = match status.code() {
                Some(0) => tr("exited normally").to_string(),
                Some(code) => trf("exit code {code}", &[("code", &format!("{code:#x}"))]),
                None => tr("terminated").to_string(),
            };
            self.log.editor(Level::Error, trf("The game exited ({reason}). Use \"Restart Game\" to start it again.", &[("reason", &reason)]));
            self.state = GameState::Exited(reason);
            // Il mondo che si vedeva non esiste più.
            self.entities.clear();
            self.selected = None;
            self.details = None;
            self.undo.clear();
            self.game = None;
            self.client = None;
            self.viewport.set_client(None);
            changed = true;
        }
        if self.state.is_connected() {
            self.poll(cx);
            if self.last_details.elapsed() >= DETAILS_REFRESH {
                self.refresh_details(cx);
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Chiede al runtime cosa è successo nel viewport (selezione, gizmo).
    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.poll_in_flight {
            return;
        }
        let Some(client) = self.client.clone() else { return };
        self.poll_in_flight = true;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.poll() }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.poll_in_flight = false;
                match result {
                    Ok(poll) => {
                        this.failures = 0;
                        this.apply_poll(poll, cx);
                    }
                    Err(err) => this.note_failure(err, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn note_failure(&mut self, err: anyhow::Error, cx: &mut Context<Self>) {
        self.failures += 1;
        // Qualche errore isolato è normale (il gioco è occupato); tanti di
        // fila vogliono dire che il collegamento è perso: si ritenta.
        if self.failures == 10 && self.game.is_some() {
            self.log.editor(Level::Warn, trf("Connection lost ({error}), reconnecting…", &[("error", &format!("{err:#}"))]));
            self.connect(cx);
            cx.notify();
        }
    }

    fn apply_poll(&mut self, poll: EditorPoll, cx: &mut Context<Self>) {
        let mut changed = false;
        if poll.selection_revision != self.runtime_selection_revision {
            self.runtime_selection_revision = poll.selection_revision;
            if self.selected != poll.selected {
                self.selected = poll.selected;
                self.details = None;
                self.refresh_details(cx);
                changed = true;
            }
        }
        for edit in poll.transform_edits {
            self.undo.record(Edit {
                label: "Gizmo transform".into(),
                entity: edit.entity,
                component: brp::TRANSFORM.into(),
                path: String::new(),
                before: transform_json(&edit.before),
                after: transform_json(&edit.after),
            });
            changed = true;
        }
        if self.world_revision != Some(poll.world_revision) {
            self.world_revision = Some(poll.world_revision);
            self.refresh_entities(cx);
        }
        if self.gizmo_mode != poll.gizmo_mode || self.paused != poll.paused {
            self.gizmo_mode = poll.gizmo_mode;
            self.paused = poll.paused;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub fn refresh_entities(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.list_entities() }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(entities) => {
                        this.entities = entities;
                        if let Some(selected) = this.selected
                            && !this.entities.iter().any(|row| row.id == selected)
                        {
                            this.selected = None;
                            this.details = None;
                        }
                        cx.notify();
                    }
                    Err(err) => this.log.editor(Level::Warn, trf("Reading entities failed: {error}", &[("error", &format!("{err:#}"))])),
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn refresh_details(&mut self, cx: &mut Context<Self>) {
        self.last_details = Instant::now();
        let (Some(client), Some(entity)) = (self.client.clone(), self.selected) else {
            if self.details.take().is_some() {
                cx.notify();
            }
            return;
        };
        if self.details_in_flight {
            return;
        }
        self.details_in_flight = true;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.entity_components(entity) }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.details_in_flight = false;
                // La selezione può essere cambiata mentre la richiesta era in volo.
                if this.selected != Some(entity) {
                    this.refresh_details(cx);
                    return;
                }
                match result {
                    Ok(components) => {
                        this.details = Some(Details { entity, components });
                        cx.notify();
                    }
                    Err(err) => this.note_failure(err, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Selezione decisa nell'editor (outliner), comunicata anche al runtime
    /// perché disegni il gizmo.
    pub fn select(&mut self, entity: Option<u64>, cx: &mut Context<Self>) {
        if self.selected == entity {
            return;
        }
        self.selected = entity;
        self.details = None;
        self.refresh_details(cx);
        self.run_brp("Selection", cx, move |client| client.select(entity), |_, _, _| {});
        cx.notify();
    }

    /// Esegue una chiamata BRP in background e, se riesce, `then` sul thread UI.
    fn run_brp<R: Send + 'static>(
        &mut self,
        what: &'static str,
        cx: &mut Context<Self>,
        call: impl FnOnce(&BrpClient) -> Result<R> + Send + 'static,
        then: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
    ) {
        let Some(client) = self.client.clone() else {
            self.log.editor(Level::Warn, trf("{what}: the game is not connected", &[("what", &tr(what))]));
            cx.notify();
            return;
        };
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { call(&client) }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(value) => then(this, value, cx),
                    Err(err) => {
                        this.log.editor(Level::Error, format!("{}: {err:#}", tr(what)));
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Modifica di un campo dall'inspector: la scrive nel gioco e, se riesce,
    /// la registra per l'annulla.
    pub fn edit_field(&mut self, edit: Edit, cx: &mut Context<Self>) {
        let (entity, component, path, value) = (edit.entity, edit.component.clone(), edit.path.clone(), edit.after.clone());
        self.run_brp(
            "Edit",
            cx,
            move |client| client.write_field(entity, &component, &path, value),
            move |this, (), cx| {
                this.undo.record(edit);
                this.refresh_details(cx);
                cx.notify();
            },
        );
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some((label, write)) = self.undo.undo() {
            self.apply_history(trf("Undo: {label}", &[("label", &label)]), write, cx);
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if let Some((label, write)) = self.undo.redo() {
            self.apply_history(trf("Redo: {label}", &[("label", &label)]), write, cx);
        }
    }

    fn apply_history(&mut self, label: String, write: Write, cx: &mut Context<Self>) {
        self.log.editor(Level::Info, label);
        self.run_brp(
            "Undo/Redo",
            cx,
            move |client| client.write_field(write.entity, &write.component, &write.path, write.value),
            |this, (), cx| {
                this.refresh_details(cx);
                cx.notify();
            },
        );
        cx.notify();
    }

    pub fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
        self.run_brp("Simulation", cx, move |client| client.set_paused(paused), |_, _, _| {});
        cx.notify();
    }

    pub fn set_gizmo_mode(&mut self, mode: GizmoMode, cx: &mut Context<Self>) {
        self.gizmo_mode = mode;
        self.run_brp("Gizmo", cx, move |client| client.set_gizmo_mode(mode), |_, _, _| {});
        cx.notify();
    }

    pub fn save_scene(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let text = path.to_string_lossy().into_owned();
        self.run_brp(
            "Saving the scene",
            cx,
            move |client| client.save_scene(&text),
            move |this, saved, cx| {
                this.log.editor(Level::Info, trf("Scene saved to {path} ({count} entities)", &[("path", &path.display()), ("count", &saved.entities)]));
                if !saved.skipped_components.is_empty() {
                    this.log.editor(
                        Level::Warn,
                        trf("Components that cannot be serialized were not saved: {names}", &[("names", &saved.skipped_components.join(", "))]),
                    );
                }
                this.scene_path = Some(path);
                cx.notify();
            },
        );
    }

    pub fn load_scene(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let text = path.to_string_lossy().into_owned();
        self.run_brp(
            "Loading the scene",
            cx,
            move |client| client.load_scene(&text),
            move |this, loaded, cx| {
                this.log.editor(Level::Info, trf("Scene loaded from {path} ({count} entities)", &[("path", &path.display()), ("count", &loaded.entities)]));
                this.scene_path = Some(path);
                // Le entità di prima non esistono più.
                this.undo.clear();
                this.selected = None;
                this.details = None;
                this.refresh_entities(cx);
                cx.notify();
            },
        );
    }

    pub fn clear_log(&mut self, cx: &mut Context<Self>) {
        self.log.clear();
        cx.notify();
    }

    /// Il client BRP del gioco attuale, se il processo è partito.
    pub fn client(&self) -> Option<Arc<BrpClient>> {
        self.client.clone()
    }

    pub fn brp_port(&self) -> Option<u16> {
        self.game.as_ref().map(|game| game.brp_port)
    }

    pub fn display_name(&self, entity: u64) -> String {
        self.entities
            .iter()
            .find(|row| row.id == entity)
            .and_then(|row| row.name.clone())
            .unwrap_or_else(|| brp::entity_label(entity))
    }
}

fn transform_json(transform: &TransformData) -> Value {
    json!({
        "translation": transform.translation,
        "rotation": transform.rotation,
        "scale": transform.scale,
    })
}
