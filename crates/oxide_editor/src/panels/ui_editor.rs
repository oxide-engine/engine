//! Il UI Editor: il documento di un `.oxui` (doppio click nel Content
//! Browser) ha tre pannelli invece di Preview e Details:
//!
//! - **Hierarchy**: l'albero dei widget; aggiunge, toglie, riordina,
//!   annulla e ripete;
//! - **UI Preview**: il gioco dal vivo, con il documento in anteprima sopra
//!   tutto; lingua e risoluzione simulate; in modalità Pick un click sul
//!   gioco seleziona il widget;
//! - **Widget**: le proprietà del widget selezionato (tipo, parametri,
//!   classi, stile, binding, azioni) e del documento.
//!
//! Lo stato condiviso è in [`crate::ui_editor::UiEditorState`].

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, SharedString, Subscription,
    Window, canvas, div, prelude::*, px, rgb,
};
use gpui_component::button::Button;
use gpui_component::dock::{BasePanel, DockArea, DockLayout, PanelEvent, panel_handle, register_panel};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Selectable, Sizable};
use oxide_protocol::ui::{Binding, Style, UiAction, UiDocument, WidgetKind, format_widget_path};
use serde_json::Value;

use crate::i18n::tr;
use crate::session::Session;
use crate::ui;
use crate::ui_editor::{RESOLUTIONS, UiEditorState};
use crate::win32;
use crate::workspace::Workspace;

pub const HIERARCHY_NAME: &str = "oxide.ui_hierarchy";
pub const PREVIEW_NAME: &str = "oxide.ui_preview";
pub const WIDGET_NAME: &str = "oxide.ui_widget";

thread_local! {
    /// Il documento che si sta costruendo (come in `asset_document`).
    static BUILDING: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn building() -> String {
    BUILDING.with(|b| b.borrow().clone()).unwrap_or_default()
}

pub fn register(cx: &mut App) {
    register_panel(cx, HIERARCHY_NAME, |_, _, cx| panel_handle(cx.new(|cx| UiHierarchyPanel::new(building(), cx))));
    register_panel(cx, PREVIEW_NAME, |_, _, cx| panel_handle(cx.new(|cx| UiPreviewPanel::new(building(), cx))));
    register_panel(cx, WIDGET_NAME, |_, _, cx| panel_handle(cx.new(|cx| UiWidgetPanel::new(building(), cx))));
}

/// Il dock del documento di un `.oxui`: Hierarchy, anteprima, proprietà (o
/// il layout ricordato per i documenti della UI).
pub fn fill_area(area: &Entity<DockArea>, path: &str, window: &mut Window, cx: &mut App) {
    UiEditorState::open(path, cx);
    let saved = crate::settings::Settings::global(cx)
        .document_layouts
        .get(crate::project::kind_key(oxide_project::AssetKind::Ui))
        .and_then(|value| serde_json::from_value::<gpui_component::dock::DockAreaState>(value.clone()).ok());
    BUILDING.with(|b| *b.borrow_mut() = Some(path.to_owned()));
    let loaded = saved.is_some_and(|state| area.update(cx, |area, cx| area.load(state, window, cx)).is_ok());
    if !loaded {
        let hierarchy = panel_handle(cx.new(|cx| UiHierarchyPanel::new(path.to_owned(), cx)));
        let preview = panel_handle(cx.new(|cx| UiPreviewPanel::new(path.to_owned(), cx)));
        let widget = panel_handle(cx.new(|cx| UiWidgetPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::h_split()
            .child(DockLayout::tabs().panel_view(hierarchy, cx), Some(px(280.)))
            .child(DockLayout::tabs().panel_view(preview, cx), Some(px(820.)))
            .child(DockLayout::tabs().panel_view(widget, cx), Some(px(400.)));
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
    }
    BUILDING.with(|b| *b.borrow_mut() = None);
}

macro_rules! ui_panel {
    ($ty:ty, $title:expr) => {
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
    };
}

fn glyph(kind: &WidgetKind) -> &'static str {
    match kind {
        WidgetKind::Panel => "▭",
        WidgetKind::Text { .. } => "T",
        WidgetKind::Image { .. } => "▦",
        WidgetKind::Button { .. } => "⏺",
        WidgetKind::Toggle { .. } => "☑",
        WidgetKind::Slider { .. } => "⊸",
        WidgetKind::ProgressBar { .. } => "▬",
        WidgetKind::TextField { .. } => "⌶",
        WidgetKind::List { .. } => "☰",
        WidgetKind::Dropdown { .. } => "▾",
        WidgetKind::Tabs { .. } => "⊟",
        WidgetKind::Window { .. } => "❐",
        WidgetKind::KeyBinding { .. } => "⌨",
    }
}

/// Testo breve che descrive il widget nell'albero.
fn summary(kind: &WidgetKind) -> String {
    match kind {
        WidgetKind::Text { text } | WidgetKind::Button { text } | WidgetKind::Toggle { text } => text.clone(),
        WidgetKind::Image { image, .. } => image.clone(),
        WidgetKind::List { source, .. } if !source.is_empty() => source.clone(),
        WidgetKind::Window { title, .. } => title.clone(),
        WidgetKind::KeyBinding { action, .. } => action.clone(),
        WidgetKind::Dropdown { source, .. } if !source.is_empty() => source.clone(),
        _ => String::new(),
    }
}

fn report(result: Result<(), String>, cx: &mut App) {
    if let Err(err) = result {
        Session::global(cx).update(cx, |session, cx| {
            session.log.editor(crate::log::Level::Warn, format!("UI Editor: {err}"));
            cx.notify();
        });
    }
}

// ---- Hierarchy --------------------------------------------------------------

pub struct UiHierarchyPanel {
    focus: FocusHandle,
    state: Entity<UiEditorState>,
}

impl UiHierarchyPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let state = UiEditorState::open(&path, cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { focus: cx.focus_handle(), state }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let state = self.state.clone();
        let read = self.state.read(cx);
        let (can_undo, can_redo, has_selection, dirty) = (read.can_undo(), read.can_redo(), !read.selected.is_empty(), read.is_dirty());
        let add_state = state.clone();
        let add = Button::new("ui-add").label(tr("+ Add ▾")).xsmall().dropdown_menu(move |mut menu, _, _| {
            for kind in WidgetKind::all() {
                let state = add_state.clone();
                let label = format!("{}  {}", glyph(&kind), kind.class());
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    let kind = kind.clone();
                    let result = state.update(cx, |state, cx| state.add_widget(kind, cx));
                    report(result, cx);
                }));
            }
            menu
        });
        let button = |id: &'static str, label: &'static str, enabled: bool, run: fn(&mut UiEditorState, &mut Context<UiEditorState>) -> Result<(), String>| {
            let state = state.clone();
            ui::tool_button(id, tr(label), false, move |_, _, cx| {
                if enabled {
                    let result = state.update(cx, run);
                    report(result, cx);
                }
            })
            .when(!enabled, |b| b.opacity(0.4))
        };
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(add)
            .child(button("ui-remove", "Remove", has_selection, |s, cx| s.remove_selected(cx)))
            .child(button("ui-up", "↑", has_selection, |s, cx| s.move_selected(-1, cx)))
            .child(button("ui-down", "↓", has_selection, |s, cx| s.move_selected(1, cx)))
            .child(button("ui-undo", "Undo", can_undo, |s, cx| s.undo(cx)))
            .child(button("ui-redo", "Redo", can_redo, |s, cx| s.redo(cx)))
            .child(button("ui-save", "Save", dirty, |s, cx| s.save(cx)))
            .child(button("ui-revert", "Revert", dirty, |s, cx| s.revert(cx)))
    }
}

ui_panel!(UiHierarchyPanel, "Hierarchy");

impl BasePanel for UiHierarchyPanel {
    fn panel_name(&self) -> &'static str {
        HIERARCHY_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for UiHierarchyPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = self.toolbar(cx);
        let state = self.state.read(cx);
        let rows: Vec<AnyElement> = state
            .document
            .flatten()
            .into_iter()
            .enumerate()
            .map(|(index, (path, widget))| {
                let selected = path == state.selected;
                let depth = path.len();
                let name = if widget.id.is_empty() { widget.kind.class().to_owned() } else { widget.id.clone() };
                let detail = summary(&widget.kind);
                let target = self.state.clone();
                div()
                    .id(("ui-row", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl(px(8. + depth as f32 * 14.))
                    .pr_2()
                    .py(px(2.))
                    .text_sm()
                    .cursor_pointer()
                    .when(selected, |row| row.bg(rgb(ui::SELECTED)))
                    .when(!selected, |row| row.hover(|row| row.bg(rgb(ui::ROW_HOVER))))
                    .child(div().w(px(14.)).text_color(rgb(0x4fc1c9)).child(glyph(&widget.kind)))
                    .child(div().child(name))
                    .when(!widget.id.is_empty(), |row| row.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(widget.kind.class())))
                    .when(!detail.is_empty(), |row| {
                        row.child(div().flex_1().min_w(px(0.)).text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(detail))
                    })
                    .on_click(move |_, _, cx| target.update(cx, |state, cx| state.select(path.clone(), cx)))
                    .into_any_element()
            })
            .collect();
        let error = state.load_error.clone().or_else(|| state.error.clone());
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(toolbar)
            .when_some(error, |this, error| {
                this.child(div().px_2().py_1().text_xs().text_color(rgb(ui::ERROR)).child(error))
            })
            .child(div().id("ui-tree").flex_1().min_h(px(0.)).overflow_y_scroll().py_1().children(rows))
    }
}

// ---- Preview ------------------------------------------------------------------

pub struct UiPreviewPanel {
    focus: FocusHandle,
    state: Entity<UiEditorState>,
    active: bool,
}

impl UiPreviewPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let state = UiEditorState::open(&path, cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        // Passando a un'altra scheda l'interfaccia non resta sopra il gioco.
        // Al ritorno la rimette `render`.
        if let Some(workspace) = Workspace::try_global(cx) {
            cx.observe(&workspace, move |this, workspace, cx| {
                if !workspace.read(cx).shows_asset(&path) {
                    this.state.update(cx, |state, cx| state.set_previewing(false, cx));
                }
            })
            .detach();
        }
        Self { focus: cx.focus_handle(), state, active: true }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let read = self.state.read(cx);
        let mut languages = vec![(None, tr("Game language"))];
        languages.extend(read.languages.iter().map(|code| (Some(code.clone()), SharedString::from(code.to_uppercase()))));
        let current_language = read.language.clone();
        let resolution = read.resolution;
        let select_mode = read.select_mode;
        let resolution_label = RESOLUTIONS.iter().find(|(r, _)| *r == resolution).map_or("Custom", |(_, l)| *l);
        let state = self.state.clone();
        let res_state = state.clone();
        let resolutions = Button::new("ui-resolution")
            .label(SharedString::from(format!("{} ▾", tr(resolution_label))))
            .xsmall()
            .dropdown_menu(move |mut menu, _, _| {
                for (value, label) in RESOLUTIONS {
                    let state = res_state.clone();
                    let value = *value;
                    menu = menu.item(
                        PopupMenuItem::new(tr(label))
                            .checked(value == resolution)
                            .on_click(move |_, _, cx| state.update(cx, |state, cx| state.set_resolution(value, cx))),
                    );
                }
                menu
            });
        let pick_state = state.clone();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .children(languages.into_iter().enumerate().map(|(index, (code, label))| {
                let state = state.clone();
                let active = code == current_language;
                ui::tool_button(("ui-lang", index), label, active, move |_, _, cx| {
                    let code = code.clone();
                    state.update(cx, |state, cx| state.set_language(code, cx));
                })
            }))
            .child(div().w(px(8.)))
            .child(resolutions)
            .child(
                Button::new("ui-pick")
                    .label(tr("Pick"))
                    .xsmall()
                    .selected(select_mode)
                    .on_click(move |_, _, cx| pick_state.update(cx, |state, cx| state.set_select_mode(!select_mode, cx)))
                    .tooltip(tr("Click a widget in the game to select it")),
            )
    }
}

ui_panel!(UiPreviewPanel, "UI Preview");

impl BasePanel for UiPreviewPanel {
    fn panel_name(&self) -> &'static str {
        PREVIEW_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }

    fn set_active(&mut self, active: bool, _window: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        if !active {
            Session::global(cx).read(cx).viewport.hide();
            self.state.update(cx, |state, cx| state.set_previewing(false, cx));
        }
        cx.notify();
    }

    fn on_removed(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        Session::global(cx).read(cx).viewport.hide();
        self.state.update(cx, |state, cx| state.set_previewing(false, cx));
    }
}

impl Render for UiPreviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Session::global(cx);
        let connected = session.read(cx).state.is_connected();
        let window_id = window.window_handle().window_id();
        let blocked = Workspace::viewport_hidden(window_id, cx);
        // Il pannello si disegna: l'anteprima va mostrata.
        if self.active && connected && !self.state.read(cx).previewing {
            let state = self.state.clone();
            cx.defer(move |cx| state.update(cx, |state, cx| state.set_previewing(true, cx)));
        }
        let placeholder: SharedString = if !connected {
            session.read(cx).status().0
        } else if blocked {
            tr("Preview paused while the editor shows something on top")
        } else {
            "".into()
        };
        let viewport = session.read(cx).viewport.clone();
        let active = self.active;
        let toolbar = self.toolbar(cx);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::DARK_BG))
            .text_color(rgb(ui::TEXT_DIM))
            .child(toolbar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .child(placeholder)
                    .child(
                        canvas(
                            move |bounds, window, cx| {
                                let Some(hwnd) = win32::hwnd_of(window) else { return };
                                let window_id = window.window_handle().window_id();
                                let visible = active && connected && !cx.has_active_drag() && !Workspace::viewport_hidden(window_id, cx);
                                Workspace::track_viewport(bounds, window, cx);
                                let clip = crate::workspace::OutputDrawer::cover_top(window, cx).filter(|top| *top < bounds.bottom());
                                viewport.update(hwnd, bounds, window.scale_factor(), visible, clip);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    ),
            )
    }
}

// ---- Widget (proprietà) -------------------------------------------------------

/// Come si mostra e si legge un campo.
#[derive(Clone, Copy, PartialEq)]
enum Field {
    /// Testo; vuoto toglie il campo se `optional`.
    Text { optional: bool },
    Number { optional: bool },
    /// Nome di una variante (`Row`, `Center`...); vuoto toglie.
    Variant,
    /// Lista di testi separati da virgole.
    List,
    /// JSON (parametri composti).
    Json,
    /// RON del tipo indicato.
    Ron(RonType),
}

#[derive(Clone, Copy, PartialEq)]
enum RonType {
    Bindings,
    Actions,
    Style,
    Styles,
}

fn ron_text(kind: RonType, value: &Value) -> String {
    let compact = |text: Result<String, ron::Error>| text.unwrap_or_default();
    let options = ron::Options::default().with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME);
    match kind {
        RonType::Bindings => serde_json::from_value::<Vec<Binding>>(value.clone()).ok().map(|v| compact(options.to_string(&v))),
        RonType::Actions => serde_json::from_value::<Vec<UiAction>>(value.clone()).ok().map(|v| compact(options.to_string(&v))),
        RonType::Style => serde_json::from_value::<Option<Style>>(value.clone()).ok().flatten().map(|v| compact(options.to_string(&v))),
        RonType::Styles => serde_json::from_value::<std::collections::BTreeMap<String, Style>>(value.clone()).ok().map(|v| compact(options.to_string(&v))),
    }
    .filter(|text| text != "[]" && text != "{}" && text != "()")
    .unwrap_or_default()
}

fn ron_value(kind: RonType, text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    let options = ron::Options::default().with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME);
    let to_json = |v: Result<Value, serde_json::Error>| v.map_err(|err| err.to_string());
    match kind {
        RonType::Bindings => to_json(serde_json::to_value(options.from_str::<Vec<Binding>>(text).map_err(|err| err.to_string())?)),
        RonType::Actions => to_json(serde_json::to_value(options.from_str::<Vec<UiAction>>(text).map_err(|err| err.to_string())?)),
        RonType::Style => to_json(serde_json::to_value(options.from_str::<Style>(text).map_err(|err| err.to_string())?)),
        RonType::Styles => {
            to_json(serde_json::to_value(options.from_str::<std::collections::BTreeMap<String, Style>>(text).map_err(|err| err.to_string())?))
        }
    }
}

fn style_field(name: &str) -> Field {
    match name {
        "display" | "direction" | "justify" | "align" | "align_self" | "position" | "overflow" | "text_align" => Field::Variant,
        "grow" | "shrink" | "font_size" | "z" => Field::Number { optional: true },
        "wrap" => Field::Json,
        _ => Field::Text { optional: true },
    }
}

fn display(field: Field, value: &Value) -> String {
    match (field, value) {
        (_, Value::Null) => String::new(),
        (Field::Text { .. } | Field::Variant, Value::String(text)) => text.clone(),
        (Field::Number { .. }, Value::Number(n)) => n.to_string(),
        (Field::List, Value::Array(items)) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
        (Field::Ron(kind), value) => ron_text(kind, value),
        (_, value) => value.to_string(),
    }
}

fn parse(field: Field, text: &str) -> Result<Value, String> {
    let text = text.trim();
    match field {
        Field::Text { optional } | Field::Number { optional } if text.is_empty() && optional => Ok(Value::Null),
        Field::Text { .. } => Ok(Value::String(text.to_owned())),
        Field::Number { .. } => text.replace(',', ".").parse::<f64>().map(|n| serde_json::json!(n)).map_err(|_| format!("{text:?} is not a number")),
        Field::Variant if text.is_empty() => Ok(Value::Null),
        Field::Variant => Ok(Value::String(text.to_owned())),
        Field::List => Ok(Value::Array(text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| Value::String(s.to_owned())).collect())),
        Field::Json if text.is_empty() => Ok(Value::Null),
        Field::Json => serde_json::from_str(text).map_err(|err| err.to_string()),
        Field::Ron(kind) => ron_value(kind, text),
    }
}

/// Dove va il campo: nel widget selezionato o nel documento.
#[derive(Clone, PartialEq)]
enum Target {
    Widget(String),
    Document(&'static str),
}

/// I campi che indicano un asset.
fn asset_kinds(target: &Target) -> Option<Vec<oxide_project::AssetKind>> {
    use oxide_project::AssetKind;
    match target {
        Target::Document("theme") => Some(vec![AssetKind::UiTheme]),
        Target::Widget(field) if field == "kind.image" => Some(vec![AssetKind::Texture, AssetKind::HdrTexture]),
        _ => None,
    }
}

pub struct UiWidgetPanel {
    focus: FocusHandle,
    state: Entity<UiEditorState>,
    inputs: HashMap<String, (Entity<InputState>, Subscription)>,
    specs: HashMap<String, (Target, Field)>,
}

impl UiWidgetPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let state = UiEditorState::open(&path, cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { focus: cx.focus_handle(), state, inputs: HashMap::new(), specs: HashMap::new() }
    }

    fn current(&self, target: &Target, cx: &App) -> Value {
        let state = self.state.read(cx);
        match target {
            Target::Widget(field) => state.document.get_field(&state.selected, field).unwrap_or(Value::Null),
            Target::Document(field) => document_field(&state.document, field),
        }
    }

    /// La casella di un campo; il testo segue il documento finché non ci si scrive.
    fn input(&mut self, key: &str, target: Target, field: Field, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let text = display(field, &self.current(&target, cx));
        self.specs.insert(key.to_owned(), (target, field));
        if let Some((input, _)) = self.inputs.get(key) {
            let input = input.clone();
            if !input.focus_handle(cx).is_focused(window) && input.read(cx).value().as_ref() != text {
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            }
            return input;
        }
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(text, window, cx);
            state
        });
        let commit_key = key.to_owned();
        let subscription = cx.subscribe_in(&input, window, move |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit(&commit_key, cx);
            }
        });
        self.inputs.insert(key.to_owned(), (input.clone(), subscription));
        input
    }

    fn commit(&mut self, key: &str, cx: &mut Context<Self>) {
        let (Some((input, _)), Some((target, field))) = (self.inputs.get(key), self.specs.get(key).cloned()) else { return };
        let text = input.read(cx).value().to_string();
        if text.trim() == display(field, &self.current(&target, cx)).trim() {
            return;
        }
        let value = match parse(field, &text) {
            Ok(value) => value,
            Err(err) => {
                report(Err(err), cx);
                cx.notify();
                return;
            }
        };
        self.apply(target, value, cx);
    }

    fn apply(&mut self, target: Target, value: Value, cx: &mut Context<Self>) {
        let result = self.state.update(cx, |state, cx| {
            let selected = state.selected.clone();
            state.edit(
                move |doc| match &target {
                    Target::Widget(field) => doc.set_field(&selected, field, value).map(|_| None),
                    Target::Document(field) => set_document_field(doc, field, value).map(|_| None),
                },
                cx,
            )
        });
        report(result, cx);
        cx.notify();
    }

    fn row(&mut self, label: &str, key: &str, target: Target, field: Field, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let editor = match asset_kinds(&target) {
            Some(kinds) => {
                let current = self.current(&target, cx).as_str().unwrap_or_default().to_owned();
                let panel = cx.entity().downgrade();
                let pick = move |path: String, _: &mut Window, cx: &mut App| {
                    let value = if path.is_empty() && field == (Field::Text { optional: true }) { Value::Null } else { Value::String(path) };
                    let _ = panel.update(cx, |this, cx| this.apply(target.clone(), value, cx));
                };
                crate::asset_picker::field(format!("{}|{key}", cx.entity_id()), &current, kinds, pick, cx)
            }
            None => Input::new(&self.input(key, target, field, window, cx)).xsmall().into_any_element(),
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(2.))
            .child(div().w(px(110.)).flex_shrink_0().text_xs().text_color(rgb(ui::TEXT_DIM)).child(label.to_owned()))
            .child(div().flex_1().min_w(px(0.)).flex().child(editor))
            .into_any_element()
    }

    fn toggle(&self, label: &str, field: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let on = self.current(&Target::Widget(field.to_owned()), cx).as_bool().unwrap_or(false);
        let state = self.state.clone();
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(2.))
            .child(div().w(px(110.)).flex_shrink_0().text_xs().text_color(rgb(ui::TEXT_DIM)).child(label.to_owned()))
            .child(ui::tool_button(SharedString::from(format!("ui-toggle-{field}")), if on { tr("On") } else { tr("Off") }, on, move |_, _, cx| {
                let result = state.update(cx, |state, cx| {
                    let selected = state.selected.clone();
                    state.edit(move |doc| doc.set_field(&selected, field, Value::Bool(!on)).map(|_| None), cx)
                });
                report(result, cx);
            }))
            .into_any_element()
    }
}

fn header(text: &str) -> AnyElement {
    div()
        .px_3()
        .pt_3()
        .pb_1()
        .text_xs()
        .text_color(rgb(ui::ACCENT))
        .child(text.to_owned())
        .into_any_element()
}

fn document_field(doc: &UiDocument, field: &str) -> Value {
    let json = serde_json::to_value(doc).unwrap_or(Value::Null);
    json.get(field).cloned().unwrap_or(Value::Null)
}

fn set_document_field(doc: &mut UiDocument, field: &str, value: Value) -> Result<(), String> {
    let mut json = serde_json::to_value(&*doc).map_err(|err| err.to_string())?;
    let object = json.as_object_mut().ok_or("document")?;
    if value.is_null() {
        object.remove(field);
    } else {
        object.insert(field.to_owned(), value);
    }
    *doc = serde_json::from_value(json).map_err(|err| format!("{field}: {err}"))?;
    Ok(())
}

ui_panel!(UiWidgetPanel, "Widget");

impl BasePanel for UiWidgetPanel {
    fn panel_name(&self) -> &'static str {
        WIDGET_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for UiWidgetPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (widget, selected) = {
            let state = self.state.read(cx);
            (state.selected_widget().cloned(), state.selected.clone())
        };
        let mut body: Vec<AnyElement> = Vec::new();
        if let Some(widget) = widget {
            body.push(header(&format!("{}  {}  ({})", glyph(&widget.kind), widget.kind.class(), format_widget_path(&selected))));
            body.push(self.row("id", "id", Target::Widget("id".into()), Field::Text { optional: false }, window, cx));
            // Tipo: si cambia dal menu.
            let state = self.state.clone();
            let kind_menu = Button::new("ui-kind").label(SharedString::from(format!("{} ▾", widget.kind.class()))).xsmall().dropdown_menu(
                move |mut menu, _, _| {
                    for kind in WidgetKind::all() {
                        let state = state.clone();
                        let class = kind.class();
                        menu = menu.item(PopupMenuItem::new(class).on_click(move |_, _, cx| {
                            let result = state.update(cx, |state, cx| {
                                let selected = state.selected.clone();
                                state.edit(move |doc| doc.set_field(&selected, "kind", Value::String(class.into())).map(|_| None), cx)
                            });
                            report(result, cx);
                        }));
                    }
                    menu
                },
            );
            body.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(2.))
                    .child(div().w(px(110.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("type")))
                    .child(kind_menu)
                    .into_any_element(),
            );
            // Parametri del tipo.
            let params = serde_json::to_value(&widget.kind)
                .ok()
                .and_then(|v| v.as_object().and_then(|o| o.values().next().cloned()))
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            for (name, value) in params {
                let field = match value {
                    Value::String(_) => Field::Text { optional: false },
                    Value::Number(_) => Field::Number { optional: false },
                    _ => Field::Json,
                };
                let key = format!("kind.{name}");
                body.push(self.row(&name, &key, Target::Widget(key.clone()), field, window, cx));
            }
            body.push(self.row("class", "class", Target::Widget("class".into()), Field::List, window, cx));
            body.push(self.toggle("focus", "focus", cx));
            body.push(header(&tr("Data and actions")));
            body.push(self.row("bind", "bind", Target::Widget("bind".into()), Field::Ron(RonType::Bindings), window, cx));
            body.push(self.row("on_click", "on_click", Target::Widget("on_click".into()), Field::Ron(RonType::Actions), window, cx));
            body.push(self.row("on_change", "on_change", Target::Widget("on_change".into()), Field::Ron(RonType::Actions), window, cx));
            body.push(header(&tr("Style (inline, over the classes)")));
            for name in Style::field_names() {
                let key = format!("style.{name}");
                body.push(self.row(name, &key, Target::Widget(key.clone()), style_field(name), window, cx));
            }
            body.push(header(&tr("State styles")));
            for name in ["hover", "pressed", "focus", "disabled", "checked"] {
                let key = format!("style.{name}");
                body.push(self.row(name, &key, Target::Widget(key.clone()), Field::Ron(RonType::Style), window, cx));
            }
        } else {
            body.push(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Select a widget in the Hierarchy or pick it in the preview.")).into_any_element());
        }
        body.push(header(&tr("Document")));
        body.push(self.row("theme", "doc.theme", Target::Document("theme"), Field::Text { optional: true }, window, cx));
        body.push(self.row("on_open", "doc.on_open", Target::Document("on_open"), Field::Ron(RonType::Actions), window, cx));
        body.push(self.row("on_back", "doc.on_back", Target::Document("on_back"), Field::Ron(RonType::Actions), window, cx));
        body.push(self.row("styles", "doc.styles", Target::Document("styles"), Field::Ron(RonType::Styles), window, cx));
        div()
            .track_focus(&self.focus)
            .id("ui-widget-panel")
            .size_full()
            .overflow_y_scroll()
            .pb_3()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .children(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_round_trip_through_text() {
        let actions = serde_json::json!(["Resume", {"Open": "ui/x.oxui"}]);
        let text = display(Field::Ron(RonType::Actions), &actions);
        assert_eq!(text, "[Resume,Open(\"ui/x.oxui\")]");
        assert_eq!(parse(Field::Ron(RonType::Actions), &text).unwrap(), actions);
        assert_eq!(parse(Field::Ron(RonType::Actions), "").unwrap(), Value::Null);
        assert_eq!(parse(Field::List, "a, b,").unwrap(), serde_json::json!(["a", "b"]));
        assert_eq!(parse(Field::Text { optional: true }, " ").unwrap(), Value::Null);
        assert_eq!(parse(Field::Number { optional: false }, "1,5").unwrap(), serde_json::json!(1.5));
        assert!(parse(Field::Number { optional: false }, "x").is_err());
        let style = parse(Field::Ron(RonType::Style), "(background: \"#fff\")").unwrap();
        assert_eq!(style, serde_json::json!({"background": "#fff"}));
    }
}
