//! The Editor Preferences window (Edit › Editor Preferences…).
//!
//! It is not part of the dock or of the saved layout: it is a window of its own, like
//! another engine's, and if it is already open it is brought to the front. The sections are
//! listed on the left (with a search over every setting), the settings of the chosen
//! section on the right, each with its title and description. What the window shows
//! comes from [`catalog`], which the control API reads and writes too
//! (`preferences.list`, `.get`, `.set`, `.open`, `.reset`).

pub mod catalog;

use crate::actions;
use crate::i18n::{self, tr, trf};
use crate::settings::{self, Settings};
use crate::ui;
use crate::workspace::titlebar;
use anyhow::{Result, bail};
use catalog::{Found, Kind};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, Focusable as _, Global, IntoElement, Render, ScrollHandle, SharedString,
    Subscription, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_component::Root;
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::Value;
use std::collections::HashMap;

struct OpenPreferences {
    handle: WindowHandle<Root>,
    view: WeakEntity<PreferencesView>,
}

impl Global for OpenPreferences {}

pub fn open(cx: &mut App) {
    if let Err(err) = open_at(None, None, None, cx) {
        eprintln!("cannot open the preferences: {err:#}");
    }
}

/// Opens the window (or brings it forward) on a section; with `key`, on the
/// section of that setting, scrolled to it and highlighted; with `search`,
/// on the settings that match it.
pub fn open_at(section: Option<&str>, key: Option<&str>, search: Option<&str>, cx: &mut App) -> Result<()> {
    if let Some(key) = key
        && catalog::find(key).is_none()
    {
        bail!("unknown preference `{key}`: see preferences.list");
    }
    if let Some(section) = section
        && catalog::section(section).is_none()
    {
        bail!("unknown section `{section}`: one of {}", catalog::SECTIONS.iter().map(|section| section.id).collect::<Vec<_>>().join(", "));
    }
    let section = key.and_then(catalog::section_of).or(section).and_then(catalog::section).map(|section| section.id);
    let key = key.map(str::to_owned);
    let search = search.map(str::to_owned);
    let existing = cx.try_global::<OpenPreferences>().map(|open| (open.handle, open.view.clone()));
    if let Some((handle, view)) = existing
        && view.upgrade().is_some()
        && handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                let _ = view.update(cx, |view, cx| view.show(section, key.clone(), search.clone(), window, cx));
            })
            .is_ok()
    {
        return Ok(());
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(940.), px(660.)), cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(tr("Editor Preferences")),
            appears_transparent: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut created = None;
    let handle = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| PreferencesView::new(window, cx));
        view.update(cx, |view, cx| view.show(section, key.clone(), search.clone(), window, cx));
        created = Some(view.downgrade());
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    if let Some(view) = created {
        cx.set_global(OpenPreferences { handle, view });
    }
    Ok(())
}

/// The control API of the preferences (`preferences.*`); `None` for other methods.
pub fn control(method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    use anyhow::Context as _;
    use oxide_protocol::editor_control::methods;
    use serde_json::json;
    let mut result = || -> Result<Value> {
        match method {
            methods::PREFERENCES_LIST => {
                use crate::preferences::catalog;
                let section = params.get("section").and_then(Value::as_str);
                if let Some(section) = section
                    && catalog::section(section).is_none()
                {
                    bail!("unknown section `{section}`");
                }
                let search = params.get("search").and_then(Value::as_str).unwrap_or_default();
                let sections: Vec<Value> = catalog::SECTIONS
                    .iter()
                    .map(|section| json!({ "id": section.id, "title": crate::i18n::tr(section.title).to_string(), "description": crate::i18n::tr(section.description).to_string() }))
                    .collect();
                let settings = catalog::keys()
                    .into_iter()
                    .filter(|key| section.is_none_or(|section| catalog::section_of(key) == Some(section)) && catalog::matches(key, search))
                    .map(|key| catalog::describe(&key, cx))
                    .collect::<Result<Vec<_>>>()?;
                Ok(json!({ "sections": sections, "settings": settings }))
            }
            methods::PREFERENCES_GET => {
                let key = params.get("key").and_then(Value::as_str).context("missing string parameter \"key\"")?;
                Ok(crate::preferences::catalog::describe(key, cx).with_context(|| format!("unknown preference `{key}`: see preferences.list"))?)
            }
            methods::PREFERENCES_SET => {
                let key = params.get("key").and_then(Value::as_str).context("missing string parameter \"key\"")?;
                let value = params.get("value").context("missing parameter \"value\" (null puts the default back)")?;
                crate::preferences::catalog::set(key, value, cx)?;
                Ok(crate::preferences::catalog::describe(key, cx)?)
            }
            methods::PREFERENCES_OPEN => {
                let text = |name: &str| params.get(name).and_then(Value::as_str);
                crate::preferences::open_at(text("section"), text("key"), text("search"), cx)?;
                Ok(crate::preferences::state(cx))
            }
            methods::PREFERENCES_RESET => {
                use crate::preferences::catalog;
                match params.get("section").and_then(Value::as_str) {
                    Some(section) => {
                        catalog::section(section).with_context(|| format!("unknown section `{section}`"))?;
                        for key in catalog::keys_in(section) {
                            catalog::reset(&key, cx)?;
                        }
                    }
                    None => {
                        crate::settings::update(cx, |settings| settings.reset_preferences());
                        crate::preferences::set_selection_style(oxide_protocol::editing::SelectionStyle::default(), cx);
                        crate::session::refresh_stats_overlay(cx);
                    }
                }
                Ok(json!({ "reset": params.get("section").cloned().unwrap_or(Value::String("all".into())) }))
            }            _ => unreachable!(),
        }
    };
    match method {
        methods::PREFERENCES_LIST | methods::PREFERENCES_GET | methods::PREFERENCES_SET | methods::PREFERENCES_OPEN | methods::PREFERENCES_RESET => Some(result()),
        _ => None,
    }
}

/// The window of the preferences, if it is open (for screenshots).
pub fn hwnd(cx: &mut App) -> Option<isize> {
    let handle = cx.try_global::<OpenPreferences>()?.handle;
    handle.update(cx, |_, window, _| crate::win32::hwnd_of(window)).ok().flatten()
}

/// What the window shows, for `preferences.open`.
pub fn state(cx: &App) -> Value {
    let Some(view) = cx.try_global::<OpenPreferences>().and_then(|open| open.view.upgrade()) else {
        return serde_json::json!({ "open": false });
    };
    let view = view.read(cx);
    serde_json::json!({
        "open": true,
        "section": view.section,
        "highlighted": view.highlight.as_ref().map(|(key, _)| key.clone()),
        "search": view.search.read(cx).value().to_string(),
    })
}

/// A page in the list on the left, here and in the Project Settings.
pub(crate) fn nav_row(id: SharedString, icon: &str, title: SharedString, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .h(px(30.))
        .px_2()
        .rounded(px(4.))
        .cursor_pointer()
        .text_sm()
        .border_l_2()
        .border_color(if active { rgb(ui::ACCENT) } else { rgb(0x1d1d1d) })
        .when(active, |this| this.bg(ui::with_alpha(ui::ACCENT, 0.18)).text_color(rgb(0xffffff)))
        .when(!active, |this| this.text_color(rgb(ui::TEXT)).hover(|style| style.bg(rgb(0x2c2c2c))))
        .child(crate::icons::icon(icon, if active { 0xffffff } else { ui::TEXT_DIM }, 14.))
        .child(title)
}

/// A setting: what it is on the left, its control on the right and, when it is not at its
/// default, the arrow that puts it back.
pub(crate) struct Card {
    pub id: String,
    pub badges: Vec<AnyElement>,
    pub title: SharedString,
    pub description: Option<SharedString>,
    /// Something to know about the value it has now.
    pub note: Option<String>,
    pub modified: bool,
    pub highlighted: bool,
    pub compact: bool,
}

impl Card {
    pub(crate) fn draw(self, control: AnyElement, reset: impl Fn(&mut App) + 'static) -> gpui::Stateful<gpui::Div> {
        let reset = div()
            .id(SharedString::from(format!("{}-reset", self.id)))
            .flex()
            .items_center()
            .justify_center()
            .size(px(22.))
            .rounded(px(3.))
            .cursor_pointer()
            .hover(|this| this.bg(rgb(0x3d3d3d)))
            .child(crate::icons::icon("reset-default", crate::panels::details::RESET_COLOR, 12.))
            .tooltip(ui::tooltip(tr("Reset to Default")))
            .on_click(move |_, _, cx| reset(cx));
        div()
            .id(SharedString::from(self.id))
            .relative()
            .flex()
            .items_center()
            .gap_4()
            .px_4()
            .py(px(if self.compact { 6. } else { 12. }))
            .rounded(px(6.))
            .bg(rgb(if self.highlighted { 0x2c3440 } else { 0x2a2a2a }))
            .border_1()
            .border_color(rgb(if self.highlighted { ui::ACCENT } else { 0x333333 }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children(self.badges)
                            .child(div().text_sm().font_weight(gpui::FontWeight::MEDIUM).child(self.title))
                            .when(self.modified, |this| this.child(div().size(px(6.)).rounded_full().bg(rgb(crate::panels::details::RESET_COLOR)))),
                    )
                    .children(self.description.map(|description| div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(description)))
                    .children(self.note.map(|note| div().text_xs().text_color(rgb(0xe0a526)).child(note))),
            )
            .child(div().flex_shrink_0().flex().items_center().gap_2().child(control))
            .child(div().w(px(22.)).flex_shrink_0().when(self.modified, |this| this.child(reset)))
    }
}

struct PreferencesView {
    /// The section shown on the right (when the search is empty).
    section: &'static str,
    search: Entity<InputState>,
    _search_changes: Subscription,
    scroll: ScrollHandle,
    /// The setting asked for by `preferences.open`, and the serial of its flash.
    highlight: Option<(String, u64)>,
    serial: u64,
    /// A box per command, created at the first draw.
    shortcuts: HashMap<&'static str, (Entity<InputState>, Subscription)>,
}

impl PreferencesView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_placeholder(tr("Search settings…"), window, cx);
            input
        });
        let subscription = cx.subscribe(&search, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.highlight = None;
                view.scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        Self {
            section: catalog::SECTIONS[0].id,
            search,
            _search_changes: subscription,
            scroll: ScrollHandle::new(),
            highlight: None,
            serial: 0,
            shortcuts: HashMap::new(),
        }
    }

    fn search_text(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    /// The keys shown on the right, in order.
    fn visible_keys(&self, cx: &App) -> Vec<String> {
        let search = self.search_text(cx);
        if search.is_empty() {
            catalog::keys_in(self.section)
        } else {
            catalog::keys().into_iter().filter(|key| catalog::matches(key, &search)).collect()
        }
    }

    fn show(&mut self, section: Option<&'static str>, key: Option<String>, search: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let search = search.unwrap_or_default();
        if search != self.search_text(cx) || key.is_some() {
            self.search.update(cx, |input, cx| input.set_value(search.clone(), window, cx));
        }
        if let Some(section) = section {
            self.section = section;
        }
        self.highlight = None;
        self.scroll.scroll_to_item(0);
        if let Some(key) = key {
            self.serial += 1;
            if let Some(index) = self.visible_keys(cx).iter().position(|visible| *visible == key) {
                // Child 0 is the header of the page.
                self.scroll.scroll_to_item(index + 1);
            }
            self.highlight = Some((key, self.serial));
        }
        cx.notify();
    }

    fn select_section(&mut self, section: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |input, cx| input.set_value("", window, cx));
        self.section = section;
        self.highlight = None;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn render_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = !self.search_text(cx).is_empty();
        let mut list = div().flex().flex_col().gap(px(2.)).px_2();
        for section in catalog::SECTIONS {
            let active = !searching && self.section == section.id;
            let id = section.id;
            list = list.child(
                nav_row(SharedString::from(format!("preferences-section-{id}")), section.icon, tr(section.title), active)
                    .on_click(cx.listener(move |view, _, window, cx| view.select_section(id, window, cx))),
            );
        }
        div()
            .w(px(220.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_2()
            .py_3()
            .bg(rgb(0x1d1d1d))
            .border_r_1()
            .border_color(rgb(ui::BORDER))
            .child(
                div()
                    .px_2()
                    .child(Input::new(&self.search).small().prefix(crate::icons::icon("search", ui::TEXT_DIM, 13.)).cleanable(true)),
            )
            .child(list)
    }

    fn render_header(&self, cx: &App) -> AnyElement {
        let search = self.search_text(cx);
        let (title, description) = if search.is_empty() {
            let section = catalog::section(self.section).unwrap_or(&catalog::SECTIONS[0]);
            (tr(section.title).to_string(), tr(section.description).to_string())
        } else {
            (trf("Results for “{search}”", &[("search", &search)]), tr("Settings of every section that match the search.").to_string())
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pb_2()
            .child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).text_color(rgb(0xffffff)).child(title))
            .child(div().text_sm().text_color(rgb(ui::TEXT_DIM)).child(description))
            .into_any_element()
    }

    fn render_setting(&mut self, key: &str, searching: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(found) = catalog::find(key) else { return div().into_any_element() };
        let value = catalog::get(key, cx).unwrap_or(Value::Null);
        let default = catalog::default_value(key).unwrap_or(Value::Null);
        let modified = key != "startup.project_files" && value != default;
        let highlighted = self.highlight.as_ref().filter(|(highlighted, _)| highlighted == key).map(|(_, serial)| *serial);
        let (title, description, kind, category) = match found {
            Found::Setting(setting) => (setting.title, Some(setting.description), setting.kind, None),
            Found::Shortcut(command) => (command.label, None, Kind::Shortcut, Some(command.category)),
        };
        let note = (key == "build.configuration").then(|| build_note(cx)).flatten();
        let section_label = searching.then(|| catalog::section_of(key).and_then(catalog::section)).flatten().map(|section| tr(section.title));
        let control = self.control(key, kind, &value, window, cx);
        let owned_key = key.to_owned();
        let reset = move |cx: &mut App| {
            if let Err(err) = catalog::reset(&owned_key, cx) {
                crate::toasts::Toast::error(tr("Cannot reset the setting")).text(format!("{err:#}")).show(cx);
            }
        };
        let mut badges = Vec::new();
        badges.extend(section_label.map(|label| div().px_1().rounded(px(3.)).bg(rgb(0x383838)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(label).into_any_element()));
        badges.extend(category.map(|category| div().w(px(84.)).flex_shrink_0().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(category)).into_any_element()));
        Card {
            id: format!("preference-{key}"),
            badges,
            title: tr(title),
            description: description.map(tr),
            note,
            modified,
            highlighted: highlighted.is_some(),
            compact: kind == Kind::Shortcut,
        }
        .draw(control, reset)
        .children(highlighted.map(|serial| ui::flash("preferences-highlight", serial)))
        .into_any_element()
    }

    /// The control of a setting, by kind.
    fn control(&mut self, key: &str, kind: Kind, value: &Value, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let apply = |key: &str, value: Value| {
            let key = key.to_owned();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                if let Err(err) = catalog::set(&key, &value, cx) {
                    crate::toasts::Toast::error(tr("Cannot change the setting")).text(format!("{err:#}")).show(cx);
                }
            }
        };
        let segmented = |options: Vec<(Value, SharedString)>| {
            let mut row = div().flex().gap_1();
            for (index, (option, label)) in options.into_iter().enumerate() {
                row = row.child(ui::tool_button(SharedString::from(format!("{key}-{index}")), label, *value == option, apply(key, option)).px_3().py_1());
            }
            row.into_any_element()
        };
        match kind {
            Kind::Toggle => segmented(vec![(Value::Bool(true), tr("On")), (Value::Bool(false), tr("Off"))]),
            Kind::Choice(options) => {
                let fonts = key == "appearance.font";
                let mut row = div().flex().gap_1();
                for (option, label) in options {
                    let button = ui::tool_button(SharedString::from(format!("{key}-{option}")), tr(label), value.as_str() == Some(option), apply(key, Value::from(*option))).px_3().py_1();
                    row = row.child(if fonts { button.font_family(*label) } else { button });
                }
                row.into_any_element()
            }
            Kind::Range { min, max, step, unit } => {
                let current = value.as_f64().unwrap_or(min as f64) as f32;
                let count = ((max - min) / step).round() as usize + 1;
                if count <= 5 {
                    let options = (0..count).map(|index| min + index as f32 * step).map(|number| (serde_json::json!(number), SharedString::from(format!("{number}")))).collect();
                    return div().flex().items_center().gap_2().child(segmented(options)).child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(unit)).into_any_element();
                }
                let stepper = |id: &str, label: &'static str, target: f32, enabled: bool| {
                    ui::tool_button(SharedString::from(format!("{key}-{id}")), label, false, apply(key, serde_json::json!(target)))
                        .px_2()
                        .when(!enabled, |this| this.opacity(0.4))
                };
                let mut bar = div().flex().gap(px(2.));
                for index in 0..count {
                    let number = min + index as f32 * step;
                    bar = bar.child(
                        div()
                            .id(SharedString::from(format!("{key}-bar-{index}")))
                            .w(px(12.))
                            .h(px(18.))
                            .rounded(px(2.))
                            .cursor_pointer()
                            .bg(rgb(if number <= current { ui::ACCENT } else { 0x3a3a3a }))
                            .tooltip(ui::tooltip(format!("{number} {unit}")))
                            .on_click(apply(key, serde_json::json!(number))),
                    );
                }
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(stepper("less", "−", (current - step).max(min), current > min))
                    .child(div().w(px(44.)).text_center().text_sm().child(format!("{current} {unit}")))
                    .child(stepper("more", "+", (current + step).min(max), current < max))
                    .child(bar)
                    .into_any_element()
            }
            Kind::Color => selection_colors(cx).into_any_element(),
            Kind::Language => segmented(i18n::LANGUAGES.iter().map(|language| (Value::from(language.code), SharedString::from(language.name))).collect()),
            Kind::Action => match catalog::project_files_state() {
                "this_editor" => div().text_sm().text_color(rgb(ui::OK)).child(tr("This editor")).into_any_element(),
                state => div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(if state == "other" { tr("Another editor") } else { tr("Nothing") }))
                    .child(ui::tool_button("project-files-use", tr("Use This Editor"), false, apply(key, Value::from("this_editor"))).px_3().py_1())
                    .into_any_element(),
            },
            Kind::Shortcut => self.shortcut_box(key, window, cx),
        }
    }

    /// The box of a command's shortcut: Enter saves (GPUI syntax:
    /// `ctrl-shift-d`, `f2`), an empty box removes the shortcut.
    fn shortcut_box(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(Found::Shortcut(command)) = catalog::find(key) else { return div().into_any_element() };
        let current = actions::keystroke_for(command, cx).unwrap_or_default();
        let input = match self.shortcuts.get(command.id) {
            Some((input, _)) => {
                let input = input.clone();
                let focused = input.focus_handle(cx).is_focused(window);
                if !focused && input.read(cx).value().as_ref() != current {
                    input.update(cx, |input, cx| input.set_value(current.clone(), window, cx));
                }
                input
            }
            None => {
                let input = cx.new(|cx| {
                    let mut input = InputState::new(window, cx);
                    input.set_value(current.clone(), window, cx);
                    input
                });
                let key = key.to_owned();
                let subscription = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let text = input.read(cx).value().trim().to_lowercase();
                        if let Err(err) = catalog::set(&key, &Value::from(text), cx) {
                            crate::toasts::Toast::error(tr("Cannot change the shortcut")).text(format!("{err:#}")).show(cx);
                        }
                    }
                });
                self.shortcuts.insert(command.id, (input.clone(), subscription));
                input
            }
        };
        div().w(px(180.)).child(Input::new(&input).xsmall()).into_any_element()
    }
}

impl Render for PreferencesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Settings::global(cx).clone();
        window.set_rem_size(px(current.rem_size()));
        let searching = !self.search_text(cx).is_empty();
        let keys = self.visible_keys(cx);
        let mut cards: Vec<AnyElement> = vec![self.render_header(cx)];
        for key in &keys {
            cards.push(self.render_setting(key, searching, window, cx));
        }
        if keys.is_empty() {
            cards.push(div().py_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No setting matches the search.")).into_any_element());
        }
        let section = self.section;
        let section_title = catalog::section(section).map(|section| tr(section.title)).unwrap_or_default();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(settings::ui_font(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(titlebar::ROW_HEIGHT))
                    .bg(rgb(0x151515))
                    .child(div().pl_3().text_sm().child(tr("Editor Preferences")))
                    .child(titlebar::drag_area("preferences-drag"))
                    .child(titlebar::window_controls(window)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(self.render_nav(cx))
                    .child(div().flex_1().min_w(px(0.)).flex().flex_col().child(ui::scroll_column("preferences-settings", &self.scroll, |column| {
                        column.px_5().py_4().flex().flex_col().gap_2().children(cards)
                    }))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .child(div().flex_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Changes apply at once and are saved for the next time.")))
                    .when(!searching, |this| {
                        this.child(
                            ui::tool_button("preferences-reset-section", trf("Reset {section}", &[("section", &section_title)]), false, move |_, _, cx| {
                                for key in catalog::keys_in(section) {
                                    let _ = catalog::reset(&key, cx);
                                }
                            })
                            .px_3()
                            .py_1(),
                        )
                    })
                    .child(
                        ui::tool_button("preferences-reset", tr("Reset All to Defaults"), false, |_, _, cx| {
                            settings::update(cx, |settings| settings.reset_preferences());
                            set_selection_style(oxide_protocol::editing::SelectionStyle::default(), cx);
                            crate::session::refresh_stats_overlay(cx);
                        })
                        .px_3()
                        .py_1(),
                    ),
            )
    }
}

/// When the project fixes the build configuration, the preference is not used.
fn build_note(cx: &App) -> Option<String> {
    match crate::session::Session::wanted_build_config(cx) {
        (config, "project") => Some(trf("This project always uses {config}: its project file fixes it", &[("config", &tr(config.label()))])),
        _ => None,
    }
}

/// The colours offered for the selection outline (sRGB): the usual orange first.
pub const SELECTION_COLORS: [(&str, [f32; 3]); 6] = [
    ("Orange", [1.0, 0.56, 0.12]),
    ("Yellow", [1.0, 0.86, 0.1]),
    ("Cyan", [0.2, 0.85, 1.0]),
    ("Green", [0.35, 0.95, 0.35]),
    ("Magenta", [1.0, 0.35, 0.85]),
    ("White", [0.95, 0.95, 0.95]),
];

/// Changes the selection outline in the preferences and in the viewport.
pub fn set_selection_style(style: oxide_protocol::editing::SelectionStyle, cx: &mut App) {
    let style = style.sanitized();
    match crate::workspace::Workspace::try_global(cx) {
        Some(_) => crate::session::Session::global(cx).update(cx, |session, cx| session.set_selection_style(style, cx)),
        None => settings::update(cx, |settings| settings.selection_style = style),
    }
}

/// A swatch per colour of [`SELECTION_COLORS`], the current one framed.
fn selection_colors(cx: &App) -> impl IntoElement {
    let current = Settings::global(cx).selection_style;
    let mut swatches = div().flex().gap_1();
    for (name, color) in SELECTION_COLORS {
        let chosen = current.color.iter().zip(color).all(|(a, b)| (a - b).abs() < 1e-3);
        let rgb_value = color.iter().fold(0u32, |value, channel| (value << 8) | (channel * 255.0).round() as u32);
        swatches = swatches.child(
            div()
                .id(SharedString::from(format!("selection-color-{name}")))
                .size(px(20.))
                .rounded_sm()
                .bg(rgb(rgb_value))
                .border_2()
                .border_color(if chosen { rgb(0xffffff) } else { rgb(ui::BORDER) })
                .cursor_pointer()
                .tooltip(ui::tooltip(tr(name)))
                .on_click(move |_, _, cx| {
                    let style = oxide_protocol::editing::SelectionStyle { color, ..Settings::global(cx).selection_style };
                    set_selection_style(style, cx);
                }),
        );
    }
    swatches
}




/// Turns Tracy on or off: the game is recompiled (the first time it recompiles
/// Bevy with the `trace_tracy` feature).
pub fn set_tracy(enabled: bool, cx: &mut App) {
    if Settings::global(cx).game_tracy == enabled {
        return;
    }
    settings::update(cx, |settings| settings.game_tracy = enabled);
    if crate::workspace::Workspace::try_global(cx).is_some() {
        crate::session::Session::global(cx).update(cx, |session, cx| session.compile(cx));
    }
}



/// Debug / Development / Release: how the editor compiles the game. Changing it
/// recompiles and restarts the game, unless the project fixes it.
pub fn set_build_configuration(config: oxide_project::BuildConfiguration, cx: &mut App) {
    if Settings::global(cx).game_build == config {
        return;
    }
    settings::update(cx, |settings| settings.game_build = config);
    let (_, source) = crate::session::Session::wanted_build_config(cx);
    if source == "preferences" && crate::workspace::Workspace::try_global(cx).is_some() {
        crate::session::Session::global(cx).update(cx, |session, cx| session.compile(cx));
    }
}
