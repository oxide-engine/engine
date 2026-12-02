//! L'editor di un asset di animazione: un `.oxanim` (macchina a stati) o un
//! glTF con clip. Si apre come gli altri documenti degli asset (doppio click
//! nel Content Browser) e ha tre pannelli suoi:
//!
//! - **Preview**: il modello animato, reso dal gioco in uno studio fuori dalla
//!   scena (`oxide.animation.preview.*`) e mostrato qui come immagine; sotto,
//!   la timeline con play/pausa, loop, scrub e il tempo; trascinando
//!   sull'immagine si gira intorno al personaggio, la rotella avvicina.
//! - **Clips**: le clip (durata, loop, root motion, retarget); un click la
//!   suona da sola, "State Machine" torna alla macchina a stati. Per un glTF,
//!   "Create State Machine" scrive un `.oxanim` con una clip per stato.
//! - **State Machine**: parametri modificabili dal vivo, layer con lo stato
//!   corrente evidenziato, tabella degli stati e delle transizioni (niente
//!   editor a nodi), inspector dell'elemento scelto. I valori modificati
//!   diventano la bozza del documento, come per shader ed effetti: ● sulla
//!   scheda, Save / Revert, conferma alla chiusura. Save scrive il RON nel
//!   Content (i commenti del file non restano), il Content lo reimporta e il
//!   gioco lo ricarica a caldo.
//!
//! I tre pannelli condividono una [`AnimSession`] per asset. Lo studio del
//! gioco è uno solo: lo prende il documento disegnato per ultimo.

use super::animation::{ParamSliders, ParamTarget, dim, layer_view, params_view, section};
use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::session::Session;
use crate::ui;
use crate::workspace::Workspace;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Global, Image, ImageFormat, MouseButton, MouseMoveEvent,
    ObjectFit, Point, Render, ScrollEvent, SharedString, Subscription, Window, div, img, prelude::*, px, rgb,
};
use gpui_component::dock::{BasePanel, DockArea, DockLayout, PanelEvent, panel_handle, register_panel};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use oxide_protocol::animation::{
    AnimGraphDef, ClipDef, GraphInfo, LayerDef, Motion, PreviewFrame, StateDef, TransitionDef, methods,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const PREVIEW_NAME: &str = "oxide.anim_preview";
pub const CLIPS_NAME: &str = "oxide.anim_clips";
pub const GRAPH_NAME: &str = "oxide.anim_graph";

/// Immagini al secondo chieste al gioco.
const FRAME_INTERVAL: Duration = Duration::from_millis(60);
/// Ogni quanto si rilegge la definizione (clip, errori).
const INFO_INTERVAL: Duration = Duration::from_millis(1500);

thread_local! {
    static BUILDING: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// `true` se l'asset si apre con l'editor delle animazioni.
pub fn handles(path: &str, kind: oxide_project::AssetKind, cx: &App) -> bool {
    match kind {
        oxide_project::AssetKind::AnimGraph => true,
        oxide_project::AssetKind::Gltf => {
            ProjectState::global(cx).read(cx).current.as_ref().and_then(|open| open.record(path)).is_some_and(|r| !r.animations.is_empty())
        }
        _ => false,
    }
}

/// `true` se lo stato salvato di un dock contiene i nostri pannelli (il layout
/// degli editor di animazione non si ricorda: è sempre quello di default).
pub fn is_anim_layout(state: &Value) -> bool {
    let text = state.to_string();
    text.contains(PREVIEW_NAME) || text.contains(CLIPS_NAME) || text.contains(GRAPH_NAME)
}

pub fn register(cx: &mut App) {
    register_panel(cx, PREVIEW_NAME, |_, _, cx| {
        let path = BUILDING.with(|b| b.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AnimPreviewPanel::new(path, cx)))
    });
    register_panel(cx, CLIPS_NAME, |_, _, cx| {
        let path = BUILDING.with(|b| b.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AnimClipsPanel::new(path, cx)))
    });
    register_panel(cx, GRAPH_NAME, |_, _, cx| {
        let path = BUILDING.with(|b| b.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AnimGraphPanel::new(path, cx)))
    });
}

/// Clips a sinistra, Preview al centro, State Machine e Details a destra.
pub fn fill_area(area: &Entity<DockArea>, path: &str, details: Arc<dyn gpui_component::dock::BasePanelView>, window: &mut Window, cx: &mut App) {
    BUILDING.with(|b| *b.borrow_mut() = Some(path.to_owned()));
    let preview = panel_handle(cx.new(|cx| AnimPreviewPanel::new(path.to_owned(), cx)));
    let clips = panel_handle(cx.new(|cx| AnimClipsPanel::new(path.to_owned(), cx)));
    let graph = panel_handle(cx.new(|cx| AnimGraphPanel::new(path.to_owned(), cx)));
    let layout = DockLayout::h_split()
        .child(DockLayout::tabs().panel_view(clips, cx), Some(px(230.)))
        .child(DockLayout::tabs().panel_view(preview, cx), None)
        .child(DockLayout::tabs().panel_view(graph, cx).panel_view(details, cx).active_index(0), Some(px(420.)));
    area.update(cx, |area, cx| area.set_center(layout, window, cx));
    BUILDING.with(|b| *b.borrow_mut() = None);
}

/// La definizione in RON, come la scrive il gioco (`oxide_animation::asset::to_ron`).
fn to_ron(def: &AnimGraphDef) -> Result<String, String> {
    let config = ron::ser::PrettyConfig::new().indentor("    ".to_owned()).struct_names(false);
    let mut text = ron::ser::to_string_pretty(def, config).map_err(|err| err.to_string())?;
    text.push_str("\n");
    Ok(text)
}

fn log(level: crate::log::Level, text: String, cx: &mut App) {
    Session::global(cx).update(cx, |session, cx| {
        session.log.editor(level, text);
        cx.notify();
    });
}

// ---------------------------------------------------------------------------
// Sessione condivisa

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    State(usize, usize),
    Transition(usize, usize),
}

pub struct AnimSession {
    pub path: String,
    pub is_graph: bool,
    pub info: Option<GraphInfo>,
    pub frame: Option<PreviewFrame>,
    pub image: Option<Arc<Image>>,
    pub error: Option<String>,
    pub selected_layer: usize,
    pub selection: Option<Selection>,
    /// Definizione modificata e non ancora salvata.
    pub edited: Option<AnimGraphDef>,
    pub orbit: [f32; 3],
    frame_in_flight: bool,
    last_frame: Option<Instant>,
    info_in_flight: bool,
    last_info: Option<Instant>,
    opening: bool,
}

/// Le sessioni aperte e quale tiene lo studio del gioco.
#[derive(Default)]
struct AnimSessions {
    sessions: HashMap<String, Entity<AnimSession>>,
    /// L'asset dell'anteprima nel gioco e la porta BRP di quel gioco.
    owner: Option<(String, Option<u16>)>,
}

impl Global for AnimSessions {}

impl AnimSession {
    pub fn get(path: &str, cx: &mut App) -> Entity<AnimSession> {
        if !cx.has_global::<AnimSessions>() {
            cx.set_global(AnimSessions::default());
        }
        if let Some(session) = cx.global::<AnimSessions>().sessions.get(path) {
            return session.clone();
        }
        let is_graph = path.to_ascii_lowercase().ends_with(".oxanim");
        let owned = path.to_owned();
        let session = cx.new(|_| AnimSession {
            path: owned,
            is_graph,
            info: None,
            frame: None,
            image: None,
            error: None,
            selected_layer: 0,
            selection: None,
            edited: None,
            orbit: [30.0, 8.0, 3.4],
            frame_in_flight: false,
            last_frame: None,
            info_in_flight: false,
            last_info: None,
            opening: false,
        });
        cx.global_mut::<AnimSessions>().sessions.insert(path.to_owned(), session.clone());
        session
    }

    /// La definizione da mostrare: quella modificata o quella del gioco.
    pub fn def(&self) -> Option<&AnimGraphDef> {
        self.edited.as_ref().or(self.info.as_ref()?.graph.as_ref())
    }

    /// Chiede immagini e definizione al gioco, al ritmo giusto. La chiama il
    /// `render` dei pannelli (solo i pannelli visibili si disegnano).
    pub fn tick(&mut self, cx: &mut Context<Self>) {
        // Bozza salvata o buttata altrove (chiusura del documento, control API).
        if self.edited.is_some() && !super::asset_document::is_dirty(&self.path) {
            self.edited = None;
        }
        let (client, port) = {
            let session = Session::global(cx).read(cx);
            (session.client(), session.brp_port())
        };
        let Some(client) = client else {
            self.error = Some(tr("The game is not running: the preview needs it.").to_string());
            return;
        };
        // Lo studio del gioco: lo prende questo documento (anche dopo un
        // riavvio del gioco, che cambia porta).
        let owner = cx.global::<AnimSessions>().owner.clone();
        if owner.as_ref().map(|(p, port_)| (p.as_str(), *port_)) != Some((self.path.as_str(), port)) && !self.opening {
            self.opening = true;
            let params = if self.is_graph { json!({ "graph": self.path }) } else { json!({ "model": self.path }) };
            let orbit = self.orbit;
            let path = self.path.clone();
            let client = client.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        client.call(methods::PREVIEW_OPEN, Some(params))?;
                        client.call(methods::PREVIEW_SET, Some(json!({ "orbit": orbit })))
                    })
                    .await;
                this.update(cx, |this, cx| {
                    this.opening = false;
                    match result {
                        Ok(_) => {
                            cx.global_mut::<AnimSessions>().owner = Some((path, port));
                            this.error = None;
                        }
                        Err(err) => {
                            this.error = Some(format!("{err:#}"));
                            // Riprova fra poco (il grafo può essere ancora in caricamento).
                            this.last_frame = Some(Instant::now() + Duration::from_millis(500));
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            return;
        }
        if !self.frame_in_flight && self.last_frame.is_none_or(|t| t.elapsed() >= FRAME_INTERVAL) {
            self.frame_in_flight = true;
            self.last_frame = Some(Instant::now());
            let client = client.clone();
            let known = self.frame.as_ref().map_or(0, |f| f.frame);
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let mut frame: PreviewFrame = serde_json::from_value(client.call(methods::PREVIEW_FRAME, None)?)?;
                        // L'immagine si decodifica solo se è nuova.
                        let image = if frame.frame != known && !frame.jpeg.is_empty() {
                            use base64::Engine;
                            let bytes = base64::engine::general_purpose::STANDARD.decode(frame.jpeg.as_bytes())?;
                            Some(Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes)))
                        } else {
                            None
                        };
                        frame.jpeg.clear();
                        Ok::<_, anyhow::Error>((frame, image))
                    })
                    .await;
                this.update(cx, |this, cx| {
                    this.frame_in_flight = false;
                    match result {
                        Ok((frame, image)) => {
                            if !frame.open {
                                // Il gioco è ripartito o lo studio è stato chiuso.
                                cx.global_mut::<AnimSessions>().owner = None;
                            }
                            if image.is_some() {
                                this.image = image;
                            }
                            this.error = frame.error.clone();
                            this.frame = Some(frame);
                        }
                        Err(err) => this.error = Some(format!("{err:#}")),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FRAME_INTERVAL).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
        if !self.info_in_flight && self.last_info.is_none_or(|t| t.elapsed() >= INFO_INTERVAL) {
            self.info_in_flight = true;
            self.last_info = Some(Instant::now());
            let path = self.path.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { Ok::<GraphInfo, anyhow::Error>(serde_json::from_value(client.call(methods::GRAPH, Some(json!({ "path": path })))?)?) })
                    .await;
                this.update(cx, |this, cx| {
                    this.info_in_flight = false;
                    if let Ok(info) = result {
                        // Prima del caricamento completo si richiede presto.
                        if !info.ready && info.errors.is_empty() {
                            this.last_info = Some(Instant::now() - INFO_INTERVAL + Duration::from_millis(300));
                        }
                        this.info = Some(info);
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// Manda un comando all'anteprima.
    pub fn send(&mut self, method: &'static str, params: Value, cx: &mut Context<Self>) {
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(method, Some(params)) }).await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}"));
                }
                this.last_frame = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set(&mut self, params: Value, cx: &mut Context<Self>) {
        self.send(methods::PREVIEW_SET, params, cx);
    }

    /// Salva la bozza nel file del Content, come per shader ed effetti: il
    /// Content la reimporta e il gioco la ricarica a caldo.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Err(err) = super::asset_document::save_draft(&self.path, cx) {
            self.error = Some(format!("{err:#}"));
        } else {
            self.edited = None;
            self.last_info = None;
        }
        Workspace::global(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Butta le modifiche non salvate.
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        super::asset_document::discard_draft(&self.path);
        self.edited = None;
        Workspace::global(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Modifica la definizione: la copia modificata diventa la bozza del
    /// documento (● sulla scheda, Save/Revert, conferma alla chiusura).
    pub fn edit(&mut self, change: impl FnOnce(&mut AnimGraphDef), cx: &mut Context<Self>) {
        if self.edited.is_none() {
            self.edited = self.info.as_ref().and_then(|i| i.graph.clone());
        }
        let Some(def) = self.edited.as_mut() else { return };
        change(def);
        match to_ron(def) {
            Ok(text) => super::asset_document::set_draft(&self.path, Some(text)),
            Err(err) => self.error = Some(err),
        }
        Workspace::global(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }
}

macro_rules! anim_panel {
    ($ty:ty, $name:expr, $title:expr) => {
        impl EventEmitter<PanelEvent> for $ty {}

        impl Focusable for $ty {
            fn focus_handle(&self, _: &App) -> FocusHandle {
                self.focus.clone()
            }
        }

        impl gpui_component::dock::Panel for $ty {
            fn tab_name(&self, _: &App) -> Option<SharedString> {
                Some(tr($title))
            }

            fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                tr($title)
            }

            fn inner_padding(&self, _: &App) -> bool {
                false
            }
        }

        impl BasePanel for $ty {
            fn panel_name(&self) -> &'static str {
                $name
            }

            fn closable(&self, _: &App) -> bool {
                false
            }
        }
    };
}

// ---------------------------------------------------------------------------
// Preview

pub struct AnimPreviewPanel {
    focus: FocusHandle,
    session: Entity<AnimSession>,
    timeline: Option<(Entity<SliderState>, f32, Subscription)>,
    scrubbing: bool,
    drag: Option<Point<gpui::Pixels>>,
    _observe: Subscription,
}

impl AnimPreviewPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let session = AnimSession::get(&path, cx);
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { focus: cx.focus_handle(), session, timeline: None, scrubbing: false, drag: None, _observe: observe }
    }

    fn timeline(&mut self, duration: f32, time: f32, window: &mut Window, cx: &mut Context<Self>) -> Entity<SliderState> {
        let duration = duration.max(0.01);
        if self.timeline.as_ref().is_none_or(|(_, d, _)| (*d - duration).abs() > 1e-4) {
            let state = cx.new(|_| SliderState::new().min(0.0).max(duration).step(duration / 1000.0).default_value(time.clamp(0.0, duration)));
            let subscription = cx.subscribe(&state, |this, _, event: &SliderEvent, cx| {
                let (value, released) = match event {
                    SliderEvent::Change(v) => (v.start(), false),
                    SliderEvent::Release(v) => (v.start(), true),
                };
                this.scrubbing = !released;
                this.session.update(cx, |s, cx| s.set(json!({ "time": value }), cx));
            });
            self.timeline = Some((state, duration, subscription));
        }
        let state = self.timeline.as_ref().expect("creata sopra").0.clone();
        if !self.scrubbing && (state.read(cx).value().start() - time).abs() > duration / 2000.0 {
            state.update(cx, |s, cx| s.set_value(time.clamp(0.0, duration), window, cx));
        }
        state
    }
}

anim_panel!(AnimPreviewPanel, PREVIEW_NAME, "Preview");

impl Render for AnimPreviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.session.update(cx, |s, cx| s.tick(cx));
        let session = self.session.read(cx);
        let image = session.image.clone();
        let frame = session.frame.clone();
        let error = session.error.clone();
        let (playing, looping, time, duration, clip) =
            frame.as_ref().map(|f| (f.playing, f.looping, f.time, f.duration, f.clip.clone())).unwrap_or((true, true, 0.0, 0.0, None));
        let state_label = frame
            .as_ref()
            .and_then(|f| f.state.as_ref())
            .map(|s| s.layers.iter().map(|l| format!("{}: {}", l.name, l.state)).collect::<Vec<_>>().join(" · "))
            .unwrap_or_default();
        let picture: AnyElement = match image {
            Some(image) => img(image).size_full().object_fit(ObjectFit::Contain).into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(rgb(ui::TEXT_DIM))
                .child(error.clone().map(SharedString::from).unwrap_or_else(|| tr("Loading the preview…")))
                .into_any_element(),
        };
        let viewport = div()
            .id("anim-preview-image")
            .flex_1()
            .min_h(px(0.))
            .bg(rgb(0x202124))
            .child(picture)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, _| {
                    this.drag = Some(event.position);
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = None))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let Some(start) = this.drag else { return };
                if event.pressed_button != Some(MouseButton::Left) {
                    this.drag = None;
                    return;
                }
                let delta = event.position - start;
                this.drag = Some(event.position);
                this.session.update(cx, |s, cx| {
                    s.orbit[0] -= f32::from(delta.x) * 0.4;
                    s.orbit[1] = (s.orbit[1] + f32::from(delta.y) * 0.25).clamp(-30.0, 70.0);
                    let orbit = s.orbit;
                    s.set(json!({ "orbit": orbit }), cx);
                });
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let dy = f32::from(event.delta.pixel_delta(window.line_height()).y);
                this.session.update(cx, |s, cx| {
                    s.orbit[2] = (s.orbit[2] * (1.0 - dy * 0.002)).clamp(0.8, 12.0);
                    let orbit = s.orbit;
                    s.set(json!({ "orbit": orbit }), cx);
                });
            }));
        let slider = self.timeline(duration, time, window, cx);
        let session = self.session.clone();
        let play = {
            let session = session.clone();
            ui::tool_button("anim-play", if playing { tr("❚❚ Pause") } else { tr("▶ Play") }, playing, move |_, _, cx| {
                session.update(cx, |s, cx| s.set(json!({ "playing": !playing }), cx));
            })
        };
        let looping_button = {
            let session = session.clone();
            ui::tool_button("anim-loop", tr("⟲ Loop"), looping, move |_, _, cx| {
                session.update(cx, |s, cx| s.set(json!({ "looping": !looping }), cx));
            })
        };
        let restart = {
            let session = session.clone();
            ui::tool_button("anim-restart", tr("⏮ Restart"), false, move |_, _, cx| {
                session.update(cx, |s, cx| s.set(json!({ "restart": true, "playing": true }), cx));
            })
        };
        let toolbar = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .child(play)
            .child(restart)
            .child(looping_button)
            .child(div().w(px(110.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{time:.2} / {duration:.2} s")))
            .child(div().flex_1().child(Slider::new(&slider)))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x4fc3a1))
                    .child(clip.map(|c| SharedString::from(trf("Clip: {clip}", &[("clip", &c)]))).unwrap_or_else(|| tr("State machine"))),
            );
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::DARK_BG))
            .text_color(rgb(ui::TEXT))
            .child(viewport)
            .child(toolbar)
            .child(div().px_2().pb_1().bg(rgb(ui::HEADER_BG)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(state_label))
    }
}

// ---------------------------------------------------------------------------
// Clips

pub struct AnimClipsPanel {
    focus: FocusHandle,
    session: Entity<AnimSession>,
    _observe: Subscription,
}

impl AnimClipsPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let session = AnimSession::get(&path, cx);
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { focus: cx.focus_handle(), session, _observe: observe }
    }
}

anim_panel!(AnimClipsPanel, CLIPS_NAME, "Clips");

/// Una macchina a stati di partenza per un glTF: una clip per stato.
fn starter_graph(model: &str, info: &GraphInfo) -> AnimGraphDef {
    let clips: Vec<ClipDef> = info.clips.iter().map(|c| ClipDef { name: c.name.clone(), source: c.source.clone(), ..Default::default() }).collect();
    let states: Vec<StateDef> = clips.iter().map(|c| StateDef { name: c.name.clone(), motion: Motion::Clip(c.name.clone()), ..Default::default() }).collect();
    AnimGraphDef {
        model: model.to_owned(),
        root_bone: String::new(),
        parameters: Vec::new(),
        layers: vec![LayerDef { name: "Base".into(), default_state: states.first().map(|s| s.name.clone()).unwrap_or_default(), states, ..Default::default() }],
        clips,
    }
}

impl Render for AnimClipsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.session.update(cx, |s, cx| s.tick(cx));
        let session = self.session.read(cx);
        let current = session.frame.as_ref().and_then(|f| f.clip.clone());
        let info = session.info.clone();
        let is_graph = session.is_graph;
        let path = session.path.clone();
        let mut list = div().flex().flex_col();
        if is_graph {
            let s = self.session.clone();
            let active = current.is_none();
            list = list.child(
                div()
                    .id("anim-clip-machine")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(4.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(rgb(0x1d3d5e)))
                    .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                    .child(crate::icons::icon("animation", 0x4fc3a1, 13.))
                    .child(div().text_sm().child(tr("State Machine")))
                    .on_click(move |_, _, cx| s.update(cx, |s, cx| s.set(json!({ "clip": "", "playing": true }), cx))),
            );
        }
        match &info {
            None => list = list.child(dim(tr("Loading…"))),
            Some(info) => {
                if info.clips.is_empty() && !info.ready {
                    list = list.child(dim(tr("Loading…")));
                }
                for (index, clip) in info.clips.iter().enumerate() {
                    let active = current.as_deref() == Some(clip.name.as_str());
                    let name = clip.name.clone();
                    let s = self.session.clone();
                    let mut flags = Vec::new();
                    if clip.looping {
                        flags.push("loop".to_owned());
                    }
                    if clip.root_motion {
                        flags.push(format!("root motion {:.2} m", clip.root_distance));
                    }
                    if clip.retargeted {
                        flags.push("retarget".to_owned());
                    }
                    if !clip.events.is_empty() {
                        flags.push(format!("{} events", clip.events.len()));
                    }
                    list = list.child(
                        div()
                            .id(("anim-clip", index))
                            .flex()
                            .flex_col()
                            .px_2()
                            .py(px(3.))
                            .cursor_pointer()
                            .when(active, |d| d.bg(rgb(0x1d3d5e)))
                            .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().flex_1().text_sm().overflow_hidden().text_ellipsis().child(clip.name.clone()))
                                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{:.2} s", clip.duration))),
                            )
                            .when(!flags.is_empty(), |d| d.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(flags.join(" · "))))
                            .on_click(move |_, _, cx| s.update(cx, |s, cx| s.set(json!({ "clip": name, "playing": true, "time": serde_json::Value::Null }), cx))),
                    );
                }
                for err in &info.errors {
                    list = list.child(div().p_2().text_xs().text_color(rgb(ui::ERROR)).child(err.clone()));
                }
                if !is_graph && info.ready {
                    let info = info.clone();
                    let model = path.clone();
                    list = list.child(div().p_2().child(ui::tool_button("anim-create-graph", tr("+ Create State Machine"), false, move |_, _, cx| {
                        let target = format!("{}.oxanim", model.rsplit_once('.').map_or(model.as_str(), |(stem, _)| stem));
                        let def = starter_graph(&model, &info);
                        let Some(client) = Session::global(cx).read(cx).client() else { return };
                        let target_for_open = target.clone();
                        cx.spawn(async move |cx| {
                            let result = cx
                                .background_executor()
                                .spawn(async move { client.call(methods::SAVE_GRAPH, Some(json!({ "path": target, "graph": def }))) })
                                .await;
                            let _ = cx.update(|cx| match result {
                                Ok(_) => log(crate::log::Level::Info, trf("Animation graph created: Content/{path}", &[("path", &target_for_open)]).to_string(), cx),
                                Err(err) => log(crate::log::Level::Error, format!("{err:#}"), cx),
                            });
                        })
                        .detach();
                    })));
                }
            }
        }
        div()
            .track_focus(&self.focus)
            .id("anim-clips")
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(list)
    }
}

// ---------------------------------------------------------------------------
// State Machine

pub struct AnimGraphPanel {
    focus: FocusHandle,
    session: Entity<AnimSession>,
    sliders: ParamSliders,
    _observe: Subscription,
}

impl ParamTarget for AnimGraphPanel {
    fn sliders(&mut self) -> &mut ParamSliders {
        &mut self.sliders
    }

    fn send_param(&mut self, name: &str, value: Value, cx: &mut Context<Self>) {
        let mut params = serde_json::Map::new();
        params.insert(name.to_owned(), value);
        self.session.update(cx, |s, cx| s.set(json!({ "params": params }), cx));
    }
}

impl AnimGraphPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let session = AnimSession::get(&path, cx);
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { focus: cx.focus_handle(), session, sliders: ParamSliders::default(), _observe: observe }
    }

    fn edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut AnimGraphDef)) {
        self.session.update(cx, |s, cx| s.edit(change, cx));
    }
}

anim_panel!(AnimGraphPanel, GRAPH_NAME, "State Machine");

fn motion_label(motion: &Motion) -> String {
    match motion {
        Motion::Clip(c) => c.clone(),
        Motion::BlendSpace1D { param, points } => format!("1D({param}): {}", points.iter().map(|(x, c)| format!("{c}@{x}")).collect::<Vec<_>>().join(", ")),
        Motion::BlendSpace2D { x, y, points } => format!("2D({x}, {y}): {} clips", points.len()),
    }
}

fn transition_label(t: &TransitionDef) -> String {
    let mut parts: Vec<String> = t.when.iter().map(|c| format!("{} {:?}", c.param, c.test)).collect();
    if let Some(e) = t.exit_time {
        parts.push(format!("exit ≥ {:.0}%", e * 100.0));
    }
    parts.join(" & ")
}

/// Un campo numerico con − e +.
fn stepper(id: &'static str, value: f32, step: f32, on_change: impl Fn(f32, &mut App) + Clone + 'static) -> impl IntoElement {
    let minus = on_change.clone();
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(ui::tool_button((id, 0usize), "−", false, move |_, _, cx| minus((value - step).max(0.0), cx)))
        .child(div().w(px(56.)).text_xs().text_center().child(format!("{value:.2}")))
        .child(ui::tool_button((id, 1usize), "+", false, move |_, _, cx| on_change(value + step, cx)))
}

impl Render for AnimGraphPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.session.update(cx, |s, cx| s.tick(cx));
        let session = self.session.read(cx);
        let def = session.def().cloned();
        let info = session.info.clone();
        let state = session.frame.as_ref().and_then(|f| f.state.clone());
        let dirty = super::asset_document::is_dirty(&session.path);
        let selection = session.selection;
        let selected_layer = session.selected_layer;
        let is_graph = session.is_graph;
        let mut body = div().flex().flex_col();
        let Some(def) = def else {
            return div().track_focus(&self.focus).size_full().bg(rgb(ui::PANEL_BG)).child(dim(tr("Loading…"))).into_any_element();
        };
        // Salvataggio.
        if is_graph {
            let save = self.session.clone();
            let revert = self.session.clone();
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .bg(rgb(ui::HEADER_BG))
                    .child(ui::tool_button("anim-save", tr("Save"), dirty, move |_, _, cx| save.update(cx, |s, cx| s.save(cx))).when(!dirty, |d| d.opacity(0.5)))
                    .child(ui::tool_button("anim-revert", tr("Revert"), false, move |_, _, cx| revert.update(cx, |s, cx| s.revert(cx))).when(!dirty, |d| d.opacity(0.5)))
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(rgb(if dirty { ui::WARN } else { ui::TEXT_DIM })).child(if dirty { tr("● Unsaved changes") } else { tr("Saved") })),
            );
        }
        if let Some(info) = &info {
            for err in &info.errors {
                body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::ERROR)).child(err.clone()));
            }
        }
        // Parametri dal vivo.
        if let Some(state) = &state {
            body = body.child(section(tr("Parameters (live)"))).child(div().px_2().child(params_view(self, &state.params, info.as_ref(), window, cx)));
        }
        // Layer.
        let mut tabs = div().flex().gap_1().px_2().pt_2();
        for (li, layer) in def.layers.iter().enumerate() {
            let s = self.session.clone();
            let weight = state.as_ref().and_then(|st| st.layers.get(li)).map_or(0.0, |l| l.weight);
            tabs = tabs.child(
                ui::tool_button(("anim-layer", li), format!("{} {:.0}%", layer.name, weight * 100.0), li == selected_layer, move |_, _, cx| {
                    s.update(cx, |s, cx| {
                        s.selected_layer = li;
                        s.selection = None;
                        cx.notify();
                    })
                }),
            );
        }
        body = body.child(section(tr("Layers"))).child(tabs);
        let Some(layer) = def.layers.get(selected_layer).cloned() else {
            return div().track_focus(&self.focus).size_full().bg(rgb(ui::PANEL_BG)).child(body).into_any_element();
        };
        let live = state.as_ref().and_then(|st| st.layers.get(selected_layer)).cloned();
        if let Some(live) = &live {
            body = body.child(layer_view(live));
        }
        body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!(
            "{} · weight {:.2}{}{}",
            match layer.mode {
                oxide_protocol::animation::LayerMode::Override => "Override",
                oxide_protocol::animation::LayerMode::Additive => "Additive",
            },
            layer.weight,
            if layer.weight_param.is_empty() { String::new() } else { format!(" × {}", layer.weight_param) },
            if layer.mask.is_empty() { String::new() } else { format!(" · mask: {}", layer.mask.join(", ")) },
        )));
        // Stati.
        body = body.child(section(tr("States")));
        for (si, st) in layer.states.iter().enumerate() {
            let current = live.as_ref().is_some_and(|l| l.state == st.name);
            let fading = live.as_ref().and_then(|l| l.fading.iter().find(|(n, _)| *n == st.name).map(|(_, w)| *w));
            let selected = selection == Some(Selection::State(selected_layer, si));
            let s = self.session.clone();
            let layer_index = selected_layer;
            body = body.child(
                div()
                    .id(("anim-state", si))
                    .flex()
                    .items_center()
                    .gap_2()
                    .mx_2()
                    .px_2()
                    .py(px(3.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgb(if selected { 0xffffff } else if current { ui::ACCENT } else { 0x2c2c2c }))
                    .bg(rgb(if current { 0x1d3d5e } else { 0x2a2a2a }))
                    .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                    .child(div().w(px(12.)).text_color(rgb(if current { ui::OK } else { ui::TEXT_DIM })).child(if current { "●" } else if st.name == layer.default_state { "◦" } else { "" }))
                    .child(div().w(px(110.)).text_sm().overflow_hidden().text_ellipsis().child(st.name.clone()))
                    .child(div().flex_1().text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().text_ellipsis().child(motion_label(&st.motion)))
                    .when_some(fading, |d, w| d.child(div().text_xs().text_color(rgb(ui::WARN)).child(format!("↘ {:.0}%", w * 100.0))))
                    .on_click(move |_, _, cx| {
                        s.update(cx, |s, cx| {
                            s.selection = Some(Selection::State(layer_index, si));
                            cx.notify();
                        })
                    }),
            );
        }
        // Transizioni.
        body = body.child(section(tr("Transitions")));
        for (ti, t) in layer.transitions.iter().enumerate() {
            let selected = selection == Some(Selection::Transition(selected_layer, ti));
            let s = self.session.clone();
            let layer_index = selected_layer;
            body = body.child(
                div()
                    .id(("anim-transition", ti))
                    .flex()
                    .items_center()
                    .gap_2()
                    .mx_2()
                    .px_2()
                    .py(px(2.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgb(if selected { 0xffffff } else { 0x2c2c2c }))
                    .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                    .child(div().w(px(170.)).text_xs().overflow_hidden().text_ellipsis().child(format!("{} → {}", t.from, t.to)))
                    .child(div().flex_1().text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().text_ellipsis().child(transition_label(t)))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{:.2} s", t.duration)))
                    .on_click(move |_, _, cx| {
                        s.update(cx, |s, cx| {
                            s.selection = Some(Selection::Transition(layer_index, ti));
                            cx.notify();
                        })
                    }),
            );
        }
        // Inspector.
        body = body.child(section(tr("Inspector")));
        let entity = cx.entity();
        match selection {
            Some(Selection::State(li, si)) if li == selected_layer => {
                if let Some(st) = layer.states.get(si) {
                    let e = entity.clone();
                    body = body
                        .child(div().px_2().text_sm().child(st.name.clone()))
                        .child(div().px_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(motion_label(&st.motion)))
                        .child(div().flex().items_center().gap_2().px_2().py_1().child(div().w(px(110.)).text_xs().child(tr("Speed"))).child(stepper(
                            "anim-state-speed",
                            st.speed,
                            0.05,
                            move |v, cx| e.update(cx, |this, cx| this.edit(cx, |def| def.layers[li].states[si].speed = v)),
                        )));
                    for clip_name in st.motion.clips() {
                        if let Some(ci) = def.clips.iter().position(|c| c.name == clip_name) {
                            let clip = &def.clips[ci];
                            let (e1, e2, e3) = (entity.clone(), entity.clone(), entity.clone());
                            let looping = clip.looping;
                            let root_motion = clip.root_motion;
                            body = body.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .px_2()
                                    .py_1()
                                    .border_t_1()
                                    .border_color(rgb(ui::BORDER))
                                    .child(div().w(px(110.)).text_xs().overflow_hidden().text_ellipsis().child(clip.name.clone()))
                                    .child(ui::tool_button(("anim-clip-loop", ci), tr("Loop"), looping, move |_, _, cx| {
                                        e1.update(cx, |this, cx| this.edit(cx, |def| def.clips[ci].looping = !looping))
                                    }))
                                    .child(ui::tool_button(("anim-clip-rm", ci), tr("Root motion"), root_motion, move |_, _, cx| {
                                        e2.update(cx, |this, cx| this.edit(cx, |def| def.clips[ci].root_motion = !root_motion))
                                    }))
                                    .child(stepper("anim-clip-speed", clip.speed, 0.05, move |v, cx| {
                                        e3.update(cx, |this, cx| this.edit(cx, |def| def.clips[ci].speed = v.max(0.05)))
                                    })),
                            );
                        }
                    }
                }
            }
            Some(Selection::Transition(li, ti)) if li == selected_layer => {
                if let Some(t) = layer.transitions.get(ti) {
                    let (e1, e2, e3) = (entity.clone(), entity.clone(), entity.clone());
                    let exit = t.exit_time;
                    body = body
                        .child(div().px_2().text_sm().child(format!("{} → {}", t.from, t.to)))
                        .child(div().px_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(transition_label(t)))
                        .child(div().flex().items_center().gap_2().px_2().py_1().child(div().w(px(110.)).text_xs().child(tr("Blend time (s)"))).child(stepper(
                            "anim-tr-duration",
                            t.duration,
                            0.05,
                            move |v, cx| e1.update(cx, |this, cx| this.edit(cx, |def| def.layers[li].transitions[ti].duration = v)),
                        )))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_2()
                                .py_1()
                                .child(div().w(px(110.)).text_xs().child(tr("Exit time")))
                                .child(ui::tool_button("anim-tr-exit", if exit.is_some() { tr("On") } else { tr("Off") }, exit.is_some(), move |_, _, cx| {
                                    e2.update(cx, |this, cx| this.edit(cx, |def| def.layers[li].transitions[ti].exit_time = if exit.is_some() { None } else { Some(0.9) }))
                                }))
                                .when_some(exit, |d, value| {
                                    d.child(stepper("anim-tr-exit-value", value, 0.05, move |v, cx| {
                                        e3.update(cx, |this, cx| this.edit(cx, |def| def.layers[li].transitions[ti].exit_time = Some(v.min(1.0))))
                                    }))
                                }),
                        );
                }
            }
            _ => body = body.child(dim(tr("Select a state or a transition to edit it."))),
        }
        div()
            .track_focus(&self.focus)
            .id("anim-graph")
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(body.pb_4())
            .into_any_element()
    }
}
