//! L'editor di un'istanza di materiale (`.oxmatinst`): il genitore e, per
//! ogni parametro del grafo in cima alla catena, la spunta "override" con il
//! valore. Senza spunta vale ciò che dice il genitore. L'anteprima e le mesh
//! della scena seguono le modifiche dal vivo; gli switch statici (⚑)
//! ricompilano lo shader.

use super::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use super::picker::{ColorPicker, PickerEvent};
use super::preview::{self, Preview, PreviewHost, PreviewSource};
use crate::actions;
use crate::i18n::{tr, tr_dyn, trf};
use crate::project::ProjectState;
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, App, Context, FocusHandle, Focusable, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, ScrollEvent, SharedString, Window, canvas, div, prelude::*, px, rgb};
use oxide_protocol::material as protocol;
use oxide_render::material_graph::core::graph::Parameter;
use oxide_render::material_graph::core::instance::{self as core_instance, InstanceError, parameter_value};
use oxide_render::material_graph::core::{MaterialGraph, MaterialInstance, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Parent,
    Override { name: String, index: usize },
}

/// Ciò che l'istanza eredita: il grafo in cima alla catena e i valori dei genitori.
#[derive(Clone, Debug, Default)]
pub struct Inherited {
    pub graph: String,
    pub chain: Vec<String>,
    pub parameters: Vec<Parameter>,
    /// I valori messi dalle istanze genitrici (non da questa).
    pub values: BTreeMap<String, Value>,
    pub error: Option<String>,
}

/// Risale la catena dei genitori di `instance` (che sta in `path`) leggendo dal Content.
pub fn inherit(path: &str, instance: &MaterialInstance, content: &Path) -> Inherited {
    let read = |file: &str| std::fs::read_to_string(content.join(file)).ok().and_then(|text| MaterialInstance::from_ron(&text).ok());
    let mut bare = instance.clone();
    bare.overrides.clear();
    let load = |file: &str| if file == path { Some(bare.clone()) } else { read(file) };
    let resolved = match core_instance::resolve(path, &load) {
        Ok(resolved) => resolved,
        Err(error) => {
            let text = match &error {
                InstanceError::NoParent => tr("Choose a parent material").to_string(),
                other => other.to_string(),
            };
            return Inherited { error: Some(text), ..Default::default() };
        }
    };
    let graph = std::fs::read_to_string(content.join(&resolved.graph)).map_err(|e| e.to_string()).and_then(|text| MaterialGraph::from_ron(&text).map_err(|e| e.to_string()));
    match graph {
        Ok(graph) => Inherited { parameters: graph.parameters(), graph: resolved.graph, chain: resolved.chain, values: resolved.overrides, error: None },
        Err(error) => Inherited { graph: resolved.graph.clone(), chain: resolved.chain, error: Some(format!("{}: {error}", resolved.graph)), ..Default::default() },
    }
}

pub struct InstanceEditor {
    /// Nasce con l'entità ([`Self::attach`]).
    focus: Option<FocusHandle>,
    pub path: String,
    file: PathBuf,
    content: PathBuf,
    pub instance: MaterialInstance,
    saved: MaterialInstance,
    inherited: Inherited,
    undo: Vec<MaterialInstance>,
    redo: Vec<MaterialInstance>,
    fields: Fields<Target>,
    preview: Preview,
    orbit: Option<gpui::Point<gpui::Pixels>>,
    /// Il color picker aperto e dove sta nella finestra.
    picker: Option<(gpui::Entity<ColorPicker>, gpui::Point<gpui::Pixels>, gpui::Subscription)>,
    live_sent: Option<MaterialInstance>,
    live_pending: bool,
    toast: Option<(SharedString, bool, Instant)>,
    window: Option<gpui::WindowId>,
}

impl InstanceEditor {
    pub fn open(path: &str, content: &Path) -> anyhow::Result<Self> {
        let file = content.join(path);
        let instance = MaterialInstance::from_ron(&std::fs::read_to_string(&file)?)?;
        Ok(Self::from_instance(path, file, content, instance))
    }

    pub fn from_instance(path: &str, file: PathBuf, content: &Path, instance: MaterialInstance) -> Self {
        let inherited = inherit(path, &instance, content);
        Self {
            focus: None,
            path: path.to_owned(),
            file,
            content: content.to_path_buf(),
            saved: instance.clone(),
            instance,
            inherited,
            undo: Vec::new(),
            redo: Vec::new(),
            fields: Fields::default(),
            preview: Preview::default(),
            orbit: None,
            picker: None,
            live_sent: None,
            live_pending: false,
            toast: None,
            window: None,
        }
    }

    /// Completa l'editor dentro la sua entità: fuoco e ricarica dopo i reimport.
    pub fn attach(mut self, cx: &mut Context<Self>) -> Self {
        self.focus = Some(cx.focus_handle());
        let project = ProjectState::global(cx);
        cx.observe(&project, |this, _, cx| {
            this.refresh();
            cx.notify();
        })
        .detach();
        self
    }

    fn refresh(&mut self) {
        self.inherited = inherit(&self.path, &self.instance, &self.content);
    }

    pub fn is_dirty(&self) -> bool {
        self.instance != self.saved
    }

    /// Ciò che arriva dai genitori (grafo, catena, parametri).
    pub fn inherited(&self) -> &Inherited {
        &self.inherited
    }

    fn toast(&mut self, text: impl Into<SharedString>, error: bool, cx: &mut Context<Self>) {
        self.toast = Some((text.into(), error, Instant::now()));
        cx.notify();
    }

    fn checkpoint(&mut self) {
        self.undo.push(self.instance.clone());
        self.redo.clear();
    }

    /// Una modifica con il suo passo di annulla.
    pub fn edit(&mut self, change: impl FnOnce(&mut MaterialInstance)) {
        let before = self.instance.clone();
        change(&mut self.instance);
        if self.instance != before {
            self.undo.push(before);
            self.redo.clear();
            self.refresh();
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.instance, previous));
        self.refresh();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.instance, next));
        self.refresh();
        true
    }

    /// Il valore in vigore di un parametro: l'override, o ciò che arriva dai genitori.
    pub fn effective(&self, parameter: &Parameter) -> Value {
        let inherited = parameter_value(&parameter.default, &self.inherited.values, &parameter.name);
        parameter_value(&inherited, &self.instance.overrides, &parameter.name)
    }

    /// Accende o spegne l'override di un parametro.
    pub fn toggle_override(&mut self, name: &str) {
        let Some(parameter) = self.inherited.parameters.iter().find(|p| p.name == name).cloned() else { return };
        let value = self.effective(&parameter);
        self.edit(|instance| {
            if instance.overrides.remove(&parameter.name).is_none() {
                instance.overrides.insert(parameter.name.clone(), value);
            }
        });
    }

    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        match std::fs::write(&self.file, self.instance.to_ron()) {
            Ok(()) => {
                self.saved = self.instance.clone();
                super::set_dirty(&self.path, false, cx);
                self.toast(tr("Saved"), false, cx);
                let path = self.path.clone();
                ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx));
                true
            }
            Err(error) => {
                self.toast(trf("Cannot save: {error}", &[("error", &error)]), true, cx);
                false
            }
        }
    }

    pub fn revert(&mut self, cx: &mut Context<Self>) {
        let saved = self.saved.clone();
        self.edit(|instance| *instance = saved);
        cx.notify();
    }

    fn push_live(&mut self, cx: &mut Context<Self>) {
        if self.live_pending || self.live_sent.as_ref() == Some(&self.instance) || self.inherited.error.is_some() {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        let wanted = self.instance.clone();
        let request = protocol::SetLive { path: self.path.clone(), graph: None, instance: Some(wanted.to_ron()) };
        self.live_pending = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.call(protocol::methods::SET_LIVE, Some(serde_json::to_value(&request)?)).map(|_| ()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.live_pending = false;
                if result.is_ok() {
                    this.live_sent = Some(wanted);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Chiuso il documento: il gioco torna al file.
    pub fn release_live(&mut self, cx: &mut App) {
        if self.live_sent.take().is_none() {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        let request = protocol::SetLive { path: self.path.clone(), graph: None, instance: None };
        cx.background_executor()
            .spawn(async move {
                if let Ok(params) = serde_json::to_value(&request) {
                    let _ = client.call(protocol::methods::SET_LIVE, Some(params));
                }
            })
            .detach();
    }

    fn row(label: impl Into<SharedString>, editor: AnyElement) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(3.))
            .child(div().w(px(150.)).flex_none().text_xs().overflow_hidden().whitespace_nowrap().child(label.into()))
            .child(editor)
    }

    fn parameter_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let parameters = self.inherited.parameters.clone();
        if parameters.is_empty() {
            return div().p_3().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("The parent material exposes no parameters.")).into_any_element();
        }
        let mut groups: Vec<String> = Vec::new();
        for parameter in &parameters {
            if !groups.contains(&parameter.group) {
                groups.push(parameter.group.clone());
            }
        }
        groups.sort();
        let mut has_static = false;
        let mut body = div().flex().flex_col();
        for group in groups {
            body = body.child(
                div().px_3().py_1().bg(rgb(0x2a2a2a)).border_b_1().border_color(rgb(ui::BORDER)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(if group.is_empty() {
                    tr("Parameters")
                } else {
                    SharedString::from(group.clone())
                }),
            );
            for parameter in parameters.iter().filter(|p| p.group == group) {
                let overridden = self.instance.overrides.contains_key(&parameter.name);
                let value = self.effective(parameter);
                let name = parameter.name.clone();
                let toggle_name = name.clone();
                let check = div()
                    .id(SharedString::from(format!("inst-check-{name}")))
                    .w(px(16.))
                    .h(px(16.))
                    .flex_none()
                    .rounded(px(3.))
                    .border_1()
                    .border_color(rgb(if overridden { ui::ACCENT } else { 0x555555 }))
                    .bg(rgb(if overridden { 0x1d3d5e } else { ui::INPUT_BG }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .cursor_pointer()
                    .child(if overridden { "✓" } else { "" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_override(&toggle_name);
                        cx.notify();
                    }));
                // Senza override il valore del genitore si vede ma non si modifica.
                let editor: AnyElement = if !overridden {
                    div().flex_1().text_xs().text_color(rgb(0x6f6f6f)).child(super::editor::short_value(&value)).into_any_element()
                } else {
                    let options = NumberOptions { min: parameter.min.map(f64::from), max: parameter.max.map(f64::from), ..Default::default() };
                    let target_name = name.clone();
                    let key = format!("override|{name}");
                    match fields::value_numbers(self, &key, &value, options, move |index| Target::Override { name: target_name.clone(), index }, window, cx) {
                        Some(numbers) => numbers,
                        None => match &value {
                            Value::Bool(on) => {
                                let (on, target) = (*on, Target::Override { name: name.clone(), index: 0 });
                                ui::tool_button(
                                    SharedString::from(format!("inst-bool-{name}")),
                                    if on { tr("✓ On") } else { tr("Off") },
                                    on,
                                    cx.listener(move |this, _, window, cx| this.apply_field(&target, FieldEdit::Number(if on { 0. } else { 1. }), false, window, cx)),
                                )
                                .into_any_element()
                            }
                            Value::Texture(path) | Value::Text(path) => {
                                fields::text_field(self, &key, path, "textures/name.png", Target::Override { name: name.clone(), index: 0 }, window, cx)
                            }
                            _ => div().into_any_element(),
                        },
                    }
                };
                has_static |= parameter.is_static;
                let label = if parameter.is_static { format!("{name} ⚑") } else { name.clone() };
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py(px(3.))
                        .child(check)
                        .child(div().w(px(150.)).flex_none().text_xs().overflow_hidden().whitespace_nowrap().text_color(rgb(if overridden { ui::TEXT } else { ui::TEXT_DIM })).child(label))
                        .child(editor),
                );
            }
        }
        body.child(div().p_3().text_xs().text_color(rgb(ui::TEXT_DIM)).child(if has_static {
            tr("Tick a parameter to override it. Changing one marked ⚑ recompiles the material for this instance.")
        } else {
            tr("Tick a parameter to override it.")
        }))
            .into_any_element()
    }
}

impl FieldHost for InstanceEditor {
    type Target = Target;

    fn fields(&mut self) -> &mut Fields<Target> {
        &mut self.fields
    }

    fn begin_scrub(&mut self, _: &Target, _: &mut Context<Self>) {
        self.checkpoint();
    }

    fn open_color(&mut self, target: &Target, value: &Value, at: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(rgba), Target::Override { name, .. }) = (fields::as_rgba(value), target.clone()) else { return };
        let picker = cx.new(|cx| ColorPicker::new(rgba, !matches!(value, Value::Vec3(_)), cx));
        picker.read(cx).focus_handle(cx).focus(window, cx);
        let like = value.clone();
        let subscription = cx.subscribe(&picker, move |this, _, event: &PickerEvent, cx| {
            match event {
                PickerEvent::Begin => this.checkpoint(),
                PickerEvent::Change(rgba) => {
                    this.instance.overrides.insert(name.clone(), fields::with_rgba(&like, *rgba));
                }
                // Un trascinamento tornato al punto di partenza non lascia un passo di annulla.
                PickerEvent::End if this.undo.last() == Some(&this.instance) => {
                    this.undo.pop();
                }
                PickerEvent::End => {}
                PickerEvent::Close => this.picker = None,
            }
            cx.notify();
        });
        self.picker = Some((picker, at, subscription));
        cx.notify();
    }

    fn apply_field(&mut self, target: &Target, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        let scrubbing = self.fields.scrubbing() || live;
        match target {
            Target::Parent => {
                if let FieldEdit::Text(text) = edit {
                    let parent = text.trim().replace('\\', "/");
                    self.edit(|instance| instance.parent = parent);
                }
            }
            Target::Override { name, index } => {
                let Some(parameter) = self.inherited.parameters.iter().find(|p| p.name == *name).cloned() else { return };
                let before = self.effective(&parameter);
                let after = match (&before, edit) {
                    (Value::Bool(_), FieldEdit::Number(x)) => Value::Bool(x > 0.5),
                    (Value::Texture(_), FieldEdit::Text(text)) => Value::Texture(text.replace('\\', "/")),
                    (_, FieldEdit::Number(x)) => fields::with_component(&before, *index, x),
                    (_, FieldEdit::Text(_)) => return,
                };
                if scrubbing {
                    // Il passo di annulla è già stato preso all'inizio del trascinamento.
                    self.instance.overrides.insert(name.clone(), after);
                } else {
                    let name = name.clone();
                    self.edit(|instance| {
                        instance.overrides.insert(name, after);
                    });
                }
            }
        }
        cx.notify();
    }
}

impl PreviewHost for InstanceEditor {
    fn preview(&mut self) -> &mut Preview {
        &mut self.preview
    }

    fn preview_source(&mut self) -> PreviewSource {
        PreviewSource { session: self.path.clone(), graph: None, instance: Some(self.instance.to_ron()), nodes: Vec::new() }
    }
}

impl Focusable for InstanceEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.focus.clone().unwrap_or_else(|| cx.focus_handle())
    }
}

impl Render for InstanceEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // In un'altra finestra (documento staccato) le caselle di testo si rifanno.
        let window_id = window.window_handle().window_id();
        if self.window != Some(window_id) {
            self.window = Some(window_id);
            self.fields = Fields::default();
        }
        preview::tick(self, window, cx);
        self.push_live(cx);
        super::set_dirty(&self.path, self.is_dirty(), cx);

        let dirty = self.is_dirty();
        let toast = self.toast.as_ref().filter(|(_, _, at)| at.elapsed() < Duration::from_secs(5)).map(|(text, error, _)| (text.clone(), *error));
        let parent = self.instance.parent.clone();
        let parent_field = fields::text_field(self, "parent", &parent, "materials/name.oxmat", Target::Parent, window, cx);
        // I materiali del progetto, per scegliere il genitore con un click.
        let candidates: Vec<String> = {
            let state = ProjectState::global(cx).read(cx);
            state.current.as_ref().map_or_else(Vec::new, |open| {
                open.db
                    .assets
                    .values()
                    .filter(|record| matches!(record.kind, oxide_project::AssetKind::Material | oxide_project::AssetKind::MaterialInstance))
                    .filter(|record| record.path != self.path && record.path != parent)
                    .map(|record| record.path.clone())
                    .collect()
            })
        };
        let mut parents = div().flex().flex_wrap().gap_1().px_3().pb_2();
        for (index, path) in candidates.into_iter().take(12).enumerate() {
            let label = crate::project::file_name(&path).to_owned();
            parents = parents.child(ui::tool_button(
                ("inst-parent", index),
                label,
                false,
                cx.listener(move |this, _, window, cx| this.apply_field(&Target::Parent, FieldEdit::Text(path.clone()), false, window, cx)),
            ));
        }
        let rows = self.parameter_rows(window, cx);
        let side = 300.;
        let picture: AnyElement = match (&self.preview.image, self.preview.connected) {
            (Some(image), _) => gpui::img(gpui::ImageSource::Render(image.clone())).size(px(side)).into_any_element(),
            (None, false) => div().p_4().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Loading…")).into_any_element(),
            (None, true) => div().p_4().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Rendering…")).into_any_element(),
        };
        let mut meshes = div().flex().gap_1();
        for (key, label) in preview::MESHES {
            meshes = meshes.child(ui::tool_button(
                SharedString::from(format!("inst-mesh-{key}")),
                tr_dyn(label),
                self.preview.mesh == key,
                cx.listener(move |this, _, _, cx| {
                    this.preview.set_mesh(key);
                    cx.notify();
                }),
            ));
        }
        let game_error = self.preview.status.as_ref().filter(|status| status.state == protocol::MaterialState::Failed).and_then(|status| status.error.clone());
        let problem = self.inherited.error.clone().or(game_error);
        let chain = (self.inherited.chain.len() > 1).then(|| self.inherited.chain[1..].join("  →  "));
        let orbiting = self.orbit.is_some();
        let scrubbing = self.fields.scrubbing();

        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        div()
            .track_focus(&focus)
            .key_context("MaterialInstance")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| {
                this.undo();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| {
                this.redo();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::SaveScene, _, cx| {
                this.save(cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .bg(rgb(ui::HEADER_BG))
                    .border_b_1()
                    .border_color(rgb(ui::BORDER))
                    .child(ui::tool_button("inst-save", if dirty { tr("● Save") } else { tr("Save") }, dirty, cx.listener(|this, _, _, cx| {
                        this.save(cx);
                    })))
                    .child(ui::tool_button("inst-revert", tr("Revert"), false, cx.listener(|this, _, _, cx| this.revert(cx))).when(!dirty, |b| b.opacity(0.45)))
                    .child(
                        ui::tool_button("inst-undo", tr("↶ Undo"), false, cx.listener(|this, _, _, cx| {
                            this.undo();
                            cx.notify();
                        }))
                        .when(self.undo.is_empty(), |b| b.opacity(0.45)),
                    )
                    .child(
                        ui::tool_button("inst-redo", tr("↷ Redo"), false, cx.listener(|this, _, _, cx| {
                            this.redo();
                            cx.notify();
                        }))
                        .when(self.redo.is_empty(), |b| b.opacity(0.45)),
                    )
                    .child(ui::tool_button("inst-apply", tr("Apply to Selection"), false, cx.listener(|this, _, _, cx| {
                        let selection = Session::global(cx).read(cx).selection.clone();
                        if selection.is_empty() {
                            this.toast(tr("Select a mesh in the level first"), true, cx);
                            return;
                        }
                        let path = this.path.clone();
                        Session::global(cx).update(cx, |session, cx| selection.into_iter().for_each(|entity| session.assign_material(entity, path.clone(), cx)));
                    })))
                    .child(div().flex_1())
                    .children(toast.map(|(text, error)| div().text_xs().text_color(rgb(if error { ui::ERROR } else { ui::OK })).child(text))),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(
                        div()
                            .w(px(side + 24.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_3()
                            .border_r_1()
                            .border_color(rgb(ui::BORDER))
                            .child(
                                div()
                                    .id("inst-preview")
                                    .size(px(side))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(rgb(0x111111))
                                    .rounded(px(4.))
                                    .overflow_hidden()
                                    .cursor(gpui::CursorStyle::OpenHand)
                                    .child(picture)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                            this.orbit = Some(event.position);
                                            cx.notify();
                                        }),
                                    )
                                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                                        this.preview.zoom(f32::from(event.delta.pixel_delta(px(20.)).y) / 40.);
                                        cx.notify();
                                    })),
                            )
                            .child(meshes),
                    )
                    .child(
                        div()
                            .id("inst-body")
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_y_scroll()
                            .child(div().px_3().py_1().bg(rgb(0x2a2a2a)).border_b_1().border_color(rgb(ui::BORDER)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Parent")))
                            .child(Self::row(tr("Parent Material"), parent_field))
                            .child(parents)
                            .children(chain.map(|chain| div().px_3().pb_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("Inherits from: {chain}", &[("chain", &chain)]))))
                            .children(problem.map(|error| div().mx_3().mb_2().px_2().py_1().rounded(px(3.)).bg(ui::with_alpha(ui::ERROR, 0.15)).text_xs().text_color(rgb(ui::ERROR)).child(error)))
                            .child(rows),
                    ),
            )
            .children(self.picker.as_ref().map(|(picker, at, _)| super::editor::picker_overlay(picker.clone(), *at)))
            .when(orbiting, |root| {
                let editor = cx.entity().downgrade();
                root.child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, window, _| {
                            let moved = editor.clone();
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    let _ = moved.update(cx, |this, cx| {
                                        if let Some(last) = this.orbit.replace(event.position) {
                                            this.preview.orbit(f32::from(event.position.x - last.x), f32::from(event.position.y - last.y));
                                            cx.notify();
                                        }
                                    });
                                }
                            });
                            let released = editor.clone();
                            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    let _ = released.update(cx, |this, cx| {
                                        this.orbit = None;
                                        cx.notify();
                                    });
                                }
                            });
                        },
                    )
                    .absolute()
                    .size_0(),
                )
            })
            .when(scrubbing, |root| root.child(fields::scrub_listeners(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::material_graph::core::examples;

    fn content_with_examples() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxide-matinst-{}-{:?}", std::process::id(), std::thread::current().id()));
        for file in examples::files() {
            let target = dir.join(&file.path);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, file.text).unwrap();
        }
        dir
    }

    #[test]
    fn overrides_inherit_through_the_chain() {
        let content = content_with_examples();
        // Un'istanza di un'istanza: eredita il Tint del muschio, cambia la ruvidità.
        let mut child = MaterialInstance::new("materials/stone_mossy.oxmatinst");
        child.overrides.insert("Roughness".into(), Value::Float(0.2));
        let path = "materials/wet.oxmatinst";
        let mut editor = InstanceEditor::from_instance(path, content.join(path), &content, child);
        assert_eq!(editor.inherited.graph, "materials/stone.oxmat");
        assert_eq!(editor.inherited.chain.len(), 3);
        assert!(editor.inherited.error.is_none());
        let find = |editor: &InstanceEditor, name: &str| editor.inherited.parameters.iter().find(|p| p.name == name).cloned().unwrap();
        assert_eq!(editor.effective(&find(&editor, "Roughness")), Value::Float(0.2));
        assert_eq!(editor.effective(&find(&editor, "Tint")), Value::Color([0.5, 0.72, 0.38, 1.0]), "dal genitore");
        assert_eq!(editor.effective(&find(&editor, "Normal Strength")), Value::Float(1.0), "dal grafo");

        // Accendere un override parte dal valore ereditato; spegnerlo lo toglie.
        editor.toggle_override("Tint");
        assert_eq!(editor.instance.overrides.get("Tint"), Some(&Value::Color([0.5, 0.72, 0.38, 1.0])));
        assert!(editor.is_dirty());
        editor.toggle_override("Tint");
        assert!(!editor.instance.overrides.contains_key("Tint") && !editor.is_dirty());
        assert!(editor.undo() && editor.instance.overrides.contains_key("Tint"));
        assert!(editor.redo() && !editor.instance.overrides.contains_key("Tint"));

        // Un genitore che non c'è, e un ciclo.
        editor.edit(|instance| instance.parent = "materials/nope.oxmat".into());
        assert!(editor.inherited.error.is_some());
        editor.edit(|instance| instance.parent = path.into());
        assert!(editor.inherited.error.as_deref().is_some_and(|e| e.contains("loop")), "{:?}", editor.inherited.error);
        std::fs::remove_dir_all(&content).unwrap();
    }
}
