//! Console Variables: tutte le console variables del gioco in una tabella
//! (nome, valore modificabile, da dove viene il valore), raggruppate per
//! prefisso, come la finestra delle Console Variables di Unreal. Un valore
//! cambiato qui vale per la sessione dell'editor; "Save" lo tiene su questa
//! macchina (`Saved/cvars.toml`), "Reset" lo toglie.

use gpui_component::scroll::ScrollableElement as _;
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::cvars::{CvarState, group_label, kind_label, source_label};
use crate::i18n::{tr, trf};
use crate::number_box;
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, Context, Entity, FocusHandle, Render, SharedString, Subscription, Window, WindowId, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use oxide_protocol::cvar::{CvarEntry, CvarKindInfo, CvarSourceName};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

/// Ogni quanto il pannello aperto chiede un elenco nuovo.
const REDRAW: Duration = Duration::from_millis(1000);

const NAME_WIDTH: f32 = 300.;
const VALUE_WIDTH: f32 = 220.;
const SOURCE_WIDTH: f32 = 110.;

pub struct ConsoleVariablesPanel {
    focus: FocusHandle,
    search: Option<(Entity<InputState>, Subscription)>,
    query: String,
    /// I gruppi chiusi a mano.
    collapsed: HashSet<String>,
    /// La variabile in modifica come testo (numeri e stringhe).
    editing: Option<(String, Entity<InputState>, Subscription)>,
    /// La finestra in cui sono state create le caselle di testo.
    inputs_window: Option<WindowId>,
    redraw_scheduled: bool,
}

impl ConsoleVariablesPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let state = CvarState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            search: None,
            query: String::new(),
            collapsed: HashSet::new(),
            editing: None,
            inputs_window: None,
            redraw_scheduled: false,
        }
    }

    fn ensure_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let window_id = window.window_handle().window_id();
        if self.inputs_window != Some(window_id) {
            self.inputs_window = Some(window_id);
            self.search = None;
            self.editing = None;
        }
        if self.search.is_none() {
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_placeholder(tr("Search variables…"), window, cx);
                input
            });
            let subscription = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = input.read(cx).value().trim().to_ascii_lowercase();
                    cx.notify();
                }
            });
            self.search = Some((input, subscription));
        }
        self.search.as_ref().map(|(input, _)| input.clone()).expect("created above")
    }

    /// Apre il valore alla scrittura: Invio o un click fuori lo confermano.
    fn start_editing(&mut self, entry: &CvarEntry, window: &mut Window, cx: &mut Context<Self>) {
        let name = entry.name.clone();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(entry.value.clone().unwrap_or_default(), window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
            input
        });
        let subscription = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                && let Some((name, ..)) = this.editing.take()
            {
                let text = input.read(cx).value().trim().to_owned();
                let unchanged = CvarState::global(cx).read(cx).find(&name).and_then(|e| e.value.clone()).as_deref() == Some(text.as_str());
                if !text.is_empty() && !unchanged {
                    cx.defer(move |cx| CvarState::set(name, text, false, cx));
                }
                cx.notify();
            }
        });
        self.editing = Some((name, input, subscription));
        cx.notify();
    }

    /// Finché il pannello si disegna, l'elenco si rilegge da solo.
    fn keep_fresh(&mut self, cx: &mut Context<Self>) {
        CvarState::global(cx).update(cx, |state, cx| state.refresh(false, cx));
        if self.redraw_scheduled {
            return;
        }
        self.redraw_scheduled = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REDRAW).await;
            this.update(cx, |this, cx| {
                this.redraw_scheduled = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn value_cell(&self, entry: &CvarEntry, cx: &mut Context<Self>) -> AnyElement {
        let name = entry.name.clone();
        let key = |suffix: &str| SharedString::from(format!("cvar-{}-{suffix}", entry.name));
        let read_only = entry.flags.iter().any(|flag| flag == "read_only");
        let value = entry.value.clone().unwrap_or_else(|| "?".into());
        if read_only {
            return number_box::read_only(value);
        }
        match &entry.kind {
            CvarKindInfo::Bool => {
                let on = matches!(value.as_str(), "1" | "true");
                ui::checkbox(key("check"), on)
                    .on_click(move |_, _, cx| CvarState::set(name.clone(), if on { "0" } else { "1" }.into(), false, cx))
                    .into_any_element()
            }
            CvarKindInfo::Enum { variants } => {
                use gpui_component::button::Button;
                use gpui_component::menu::{DropdownMenu, PopupMenuItem};
                let variants = variants.clone();
                let button = Button::new(key("choice"))
                    .label(format!("{value} ▾"))
                    .xsmall()
                    .dropdown_menu(move |mut menu, _, _| {
                        for variant in &variants {
                            let (name, chosen) = (name.clone(), variant.clone());
                            menu = menu.item(
                                PopupMenuItem::new(variant.clone())
                                    .checked(*variant == value)
                                    .on_click(move |_, _, cx| CvarState::set(name.clone(), chosen.clone(), false, cx)),
                            );
                        }
                        menu
                    });
                div().flex().child(button).into_any_element()
            }
            CvarKindInfo::Int { .. } | CvarKindInfo::Float { .. } | CvarKindInfo::String => {
                if let Some((editing, input, _)) = &self.editing
                    && *editing == entry.name
                {
                    let input = input.clone();
                    return div()
                        .w_full()
                        .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                            if event.keystroke.key == "escape" {
                                this.editing = None;
                                cx.notify();
                            }
                        }))
                        .child(Input::new(&input).xsmall())
                        .into_any_element();
                }
                let entry = entry.clone();
                div()
                    .id(key("value"))
                    .w_full()
                    .h(px(number_box::FIELD_HEIGHT))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(number_box::FIELD_RADIUS))
                    .border_1()
                    .border_color(rgb(number_box::BORDER))
                    .bg(rgb(ui::INPUT_BG))
                    .hover(|this| this.border_color(rgb(0x5e5e5e)))
                    .cursor_text()
                    .text_xs()
                    .font_family(crate::settings::MONO_FONT)
                    .child(value)
                    .on_click(cx.listener(move |this, _, window, cx| this.start_editing(&entry, window, cx)))
                    .tooltip(ui::tooltip(tr("Click to type a new value.")))
                    .into_any_element()
            }
        }
    }

    fn row(&self, entry: &CvarEntry, cx: &mut Context<Self>) -> AnyElement {
        let name = entry.name.clone();
        let key = |suffix: &str| SharedString::from(format!("cvar-{}-{suffix}", entry.name));
        let mut tooltip = if entry.help.is_empty() { tr("No description.").to_string() } else { entry.help.clone() };
        tooltip.push_str("\n\n");
        tooltip.push_str(&trf("Type: {kind}. Default: {default}.", &[("kind", &kind_label(entry)), ("default", &entry.default)]));
        let session_value = matches!(entry.source, CvarSourceName::Runtime | CvarSourceName::CommandLine);
        let saved = entry.source == CvarSourceName::User;
        let changed = entry.source != CvarSourceName::Default;
        let source_color = match entry.source {
            CvarSourceName::Default => ui::TEXT_DIM,
            CvarSourceName::Runtime | CvarSourceName::CommandLine => ui::ACCENT,
            _ => ui::LABEL,
        };
        let mut actions = div().flex().gap_1().flex_none();
        if session_value {
            let (name, value) = (name.clone(), entry.value.clone().unwrap_or_default());
            actions = actions.child(
                ui::tool_button(key("save"), tr("Save to Project"), false, move |_, _, cx| CvarState::set(name.clone(), value.clone(), true, cx))
                    .tooltip(ui::tooltip(tr("Keep this value for this project on this machine."))),
            );
        }
        if session_value || saved {
            let name = name.clone();
            actions = actions.child(
                ui::tool_button(key("reset"), tr("Reset"), false, move |_, _, cx| CvarState::reset(name.clone(), saved, cx))
                    .tooltip(ui::tooltip(tr("Go back to the value of the project or the default."))),
            );
        }
        div()
            .id(key("row"))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .min_h(px(28.))
            .border_b_1()
            .border_color(rgb(ui::ROW_LINE))
            .hover(|this| this.bg(rgb(ui::ROW_HOVER)))
            .child(
                div()
                    .id(key("name"))
                    .w(px(NAME_WIDTH))
                    .flex_none()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_family(crate::settings::MONO_FONT)
                    .when(changed, |this| this.font_weight(gpui::FontWeight::BOLD))
                    .child(entry.name.clone())
                    .tooltip(ui::tooltip(tooltip)),
            )
            .child(div().w(px(VALUE_WIDTH)).flex_none().child(self.value_cell(entry, cx)))
            .child(
                div()
                    .w(px(SOURCE_WIDTH))
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(source_color))
                    .child(source_label(entry.source)),
            )
            .when(entry.pending_restart, |this| {
                this.child(
                    div()
                        .id(key("restart"))
                        .text_xs()
                        .text_color(rgb(ui::WARN))
                        .child(tr("Restart needed"))
                        .tooltip(ui::tooltip(tr("The new value applies the next time the game starts."))),
                )
            })
            .child(div().flex_1())
            .child(actions)
            .into_any_element()
    }
}

panel_presentation!(ConsoleVariablesPanel, PanelKind::ConsoleVariables);

impl BasePanel for ConsoleVariablesPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::ConsoleVariables.name()
    }
}

impl Render for ConsoleVariablesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keep_fresh(cx);
        let search = self.ensure_search(window, cx);
        let connected = Session::global(cx).read(cx).client().is_some();
        let state = CvarState::global(cx);
        let (entries, stale) = {
            let state = state.read(cx);
            (state.entries.clone(), state.stale)
        };
        let query = self.query.clone();
        let found: Vec<&CvarEntry> = entries
            .iter()
            .filter(|entry| query.is_empty() || entry.name.contains(&query) || entry.help.to_ascii_lowercase().contains(&query))
            .collect();
        let mut groups: BTreeMap<String, Vec<&CvarEntry>> = BTreeMap::new();
        for entry in &found {
            let prefix = entry.name.split('.').next().unwrap_or_default().to_owned();
            groups.entry(prefix).or_default().push(entry);
        }
        // La qualità in cima, con `sg.overall` per primo.
        if let Some(scalability) = groups.get_mut("sg") {
            scalability.sort_by_key(|entry| (entry.name != "sg.overall", entry.name.clone()));
        }
        let ordered = groups.iter().filter(|(prefix, _)| *prefix == "sg").chain(groups.iter().filter(|(prefix, _)| *prefix != "sg"));
        let session_values: Vec<(String, String)> = entries
            .iter()
            .filter(|entry| entry.source == CvarSourceName::Runtime)
            .map(|entry| (entry.name.clone(), entry.value.clone().unwrap_or_default()))
            .collect();

        let toolbar = div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(34.))
            .flex_none()
            .px_2()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(div().w(px(260.)).child(Input::new(&search).xsmall()))
            .child(div().flex_1())
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("{count} variables", &[("count", &found.len())])))
            .when(!session_values.is_empty(), |this| {
                this.child(
                    ui::tool_button("cvar-save-all", tr("Save Session Values to Project"), false, move |_, _, cx| {
                        for (name, value) in &session_values {
                            CvarState::set(name.clone(), value.clone(), true, cx);
                        }
                    })
                    .tooltip(ui::tooltip(tr("Keep every value changed in this session for this project on this machine."))),
                )
            });

        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(22.))
            .text_xs()
            .text_color(rgb(ui::TEXT_DIM))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(div().w(px(NAME_WIDTH)).flex_none().child(tr("Name")))
            .child(div().w(px(VALUE_WIDTH)).flex_none().child(tr("Value")))
            .child(div().w(px(SOURCE_WIDTH)).flex_none().child(tr("Set by")));

        let mut list = div().id("cvar-list").flex_1().min_h(px(0.)).overflow_y_scrollbar().flex().flex_col();
        for (prefix, members) in ordered {
            // Con una ricerca i gruppi stanno aperti.
            let folded = query.is_empty() && self.collapsed.contains(prefix);
            let fold = prefix.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("cvar-group-{prefix}")))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .h(px(24.))
                    .bg(rgb(ui::SECTION_BG))
                    .border_b_1()
                    .border_color(rgb(ui::BORDER))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(if folded { "▸" } else { "▾" })
                    .child(group_label(prefix))
                    .child(div().text_color(rgb(ui::TEXT_DIM)).child(format!("({})", members.len())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&fold) {
                            this.collapsed.insert(fold.clone());
                        }
                        cx.notify();
                    })),
            );
            if !folded {
                for entry in members {
                    list = list.child(self.row(entry, cx));
                }
            }
        }
        let empty = if !connected {
            Some(tr("Start the game to see its console variables."))
        } else if entries.is_empty() {
            Some(tr("Loading…"))
        } else if found.is_empty() {
            Some(tr("No variables match the search."))
        } else {
            None
        };

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::ConsoleVariables))
            .child(toolbar)
            .when(stale, |this| this.child(super::stale_badge()))
            .child(header)
            .when_some(empty, |this, text| this.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text)))
            .child(list)
    }
}
