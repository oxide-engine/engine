//! Output Log: the output of the game process and the editor's messages.

use crate::i18n::{tr, trf};
use super::log_map::{self, Mark};
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::log::{Level, LogBuffer, LogEntry, Source};
use crate::packaging::Packaging;
use crate::session::Session;
use crate::settings::Settings;
use crate::ui;
use gpui::{
    AnyElement, App, Bounds, Context, DispatchPhase, Div, Entity, FocusHandle, ListHorizontalSizingBehavior, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, ScrollHandle, ScrollStrategy, ScrollEvent, UniformListScrollHandle, Window, canvas, div, point, prelude::*, px, rgb,
    uniform_list,
};
use gpui_component::dock::BasePanel;
use gpui::Focusable as _;
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::{ScrollableElement as _, ScrollbarHandle};
use std::cell::Cell;
use std::rc::Rc;

/// Which log is being viewed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogView {
    Editor,
    Package,
}

pub struct OutputLogPanel {
    view: LogView,
    packaging: Entity<Packaging>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    follow: bool,
    seen_revision: u64,
    show_editor: bool,
    min_level: Level,
    /// Automatic word wrap. Without it, long lines scroll horizontally.
    wrap: bool,
    wrap_scroll: ScrollHandle,
    /// Where the bar with the preview is.
    map_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Dragging the bar: at what height the visible part was grabbed.
    map_drag: Option<f32>,
    /// The console line at the bottom (console variables).
    console: Console,
}

/// The console line: commands `name`, `name value`, `name ?` on the
/// console variables (see `crate::cvars`).
#[derive(Default)]
struct Console {
    input: Option<(Entity<InputState>, Vec<gpui::Subscription>)>,
    /// The window in which the input box was created.
    window: Option<gpui::WindowId>,
    text: String,
    history: Vec<String>,
    /// The history line being shown (`None`: the one being typed).
    history_at: Option<usize>,
    /// The suggestion highlighted in the dropdown.
    highlight: usize,
    /// Esc closes the dropdown until something is typed again.
    dismissed: bool,
    /// The text set from here (history, completion): its `Change`
    /// does not count as typing.
    programmatic: Option<String>,
}

/// How many suggestions the dropdown shows.
const SUGGESTIONS: usize = 8;

/// With word wrap the lines have different heights and the uniform
/// list is not used: only the last lines are shown.
const WRAP_MAX_LINES: usize = 2000;

impl OutputLogPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |this, session, cx| {
            let revision = session.read(cx).log.revision();
            if revision != this.seen_revision {
                this.seen_revision = revision;
                cx.notify();
            }
        })
        .detach();
        let packaging = Packaging::global(cx);
        cx.observe(&packaging, |_, _, cx| cx.notify()).detach();
        Self {
            view: LogView::Editor,
            packaging,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            follow: true,
            seen_revision: 0,
            show_editor: true,
            min_level: Level::Info,
            wrap: false,
            wrap_scroll: ScrollHandle::new(),
            map_bounds: Rc::default(),
            map_drag: None,
            console: Console::default(),
        }
    }

    fn ensure_console(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let window_id = window.window_handle().window_id();
        if self.console.window != Some(window_id) {
            self.console.window = Some(window_id);
            self.console.input = None;
        }
        if let Some((input, _)) = &self.console.input {
            return input.clone();
        }
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_placeholder(tr("Console: type a command or a variable name (help lists the commands)"), window, cx);
            input
        });
        let typed = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                if this.console.programmatic.take().as_deref() != Some(text.as_str()) {
                    this.console.history_at = None;
                    this.console.highlight = 0;
                    this.console.dismissed = false;
                    crate::cvars::CvarState::global(cx).update(cx, |state, cx| state.refresh(false, cx));
                }
                this.console.text = text;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.console_enter(window, cx),
            _ => {}
        });
        // Arrows, Tab and Esc before the input box, which would use them itself.
        let panel = cx.entity().downgrade();
        let watched = input.downgrade();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(input) = watched.upgrade() else { return };
            if !input.focus_handle(cx).is_focused(window) {
                return;
            }
            let modifiers = event.keystroke.modifiers;
            if modifiers.control || modifiers.alt || modifiers.platform {
                return;
            }
            let key = event.keystroke.key.clone();
            if !matches!(key.as_str(), "up" | "down" | "tab" | "escape") {
                return;
            }
            let handled = panel.update(cx, |this, cx| this.console_key(&key, window, cx)).unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        self.console.input = Some((input.clone(), vec![typed, keys]));
        input
    }

    /// The suggestions for the line as it is now.
    fn suggestions(&self, cx: &App) -> Vec<crate::cvars::Suggestion> {
        if self.console.dismissed {
            return Vec::new();
        }
        let Some(state) = crate::cvars::CvarState::try_global(cx) else {
            return Vec::new();
        };
        let state = state.read(cx);
        crate::cvars::completions(&state.entries, &state.commands, &self.console.text, SUGGESTIONS)
    }

    fn set_console_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((input, _)) = &self.console.input else { return };
        self.console.programmatic = Some(text.clone());
        self.console.text = text.clone();
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    fn complete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.console.dismissed = false;
        self.console.highlight = 0;
        self.set_console_text(format!("{name} "), window, cx);
    }

    /// Arrows, Tab, Esc in the console line. `true` if the key is handled here.
    fn console_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let suggestions = self.suggestions(cx);
        if !suggestions.is_empty() {
            let count = suggestions.len();
            match key {
                "tab" => {
                    let name = suggestions[self.console.highlight.min(count - 1)].name.clone();
                    self.complete(&name, window, cx);
                }
                "down" => self.console.highlight = (self.console.highlight + 1) % count,
                "up" => self.console.highlight = (self.console.highlight + count - 1) % count,
                "escape" => self.console.dismissed = true,
                _ => return false,
            }
            cx.notify();
            return true;
        }
        let history = &self.console.history;
        match key {
            "up" if !history.is_empty() => {
                let at = self.console.history_at.map_or(history.len() - 1, |at| at.saturating_sub(1));
                self.console.history_at = Some(at);
                let text = history[at].clone();
                self.set_console_text(text, window, cx);
                true
            }
            "down" if self.console.history_at.is_some() => {
                let next = self.console.history_at.map(|at| at + 1).filter(|at| *at < history.len());
                self.console.history_at = next;
                let text = next.map(|at| history[at].clone()).unwrap_or_default();
                self.set_console_text(text, window, cx);
                true
            }
            _ => false,
        }
    }

    /// Enter: completes the name if the dropdown is open, otherwise runs.
    fn console_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let suggestions = self.suggestions(cx);
        if let Some(entry) = suggestions.get(self.console.highlight.min(suggestions.len().saturating_sub(1))) {
            let name = entry.name.clone();
            self.complete(&name, window, cx);
            return;
        }
        let line = self.console.text.trim().to_owned();
        if line.is_empty() {
            return;
        }
        if self.console.history.last() != Some(&line) {
            self.console.history.push(line.clone());
        }
        self.console.history_at = None;
        self.follow = true;
        self.set_console_text(String::new(), window, cx);
        cx.defer(move |cx| crate::cvars::run(&line, cx));
    }

    /// The console line with the suggestions dropdown above it.
    fn console_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let input = self.ensure_console(window, cx);
        let focused = input.focus_handle(cx).is_focused(window);
        let suggestions = if focused { self.suggestions(cx) } else { Vec::new() };
        let highlight = self.console.highlight.min(suggestions.len().saturating_sub(1));
        let mut popup = div()
            .absolute()
            .bottom(px(30.))
            .left(px(22.))
            .w(px(900.))
            .flex()
            .flex_col()
            .py_1()
            .bg(rgb(ui::PANEL_BG))
            .border_1()
            .border_color(rgb(0x3c3c3c))
            .rounded(px(4.))
            .shadow_lg();
        for (index, entry) in suggestions.iter().enumerate() {
            let name = entry.name.clone();
            let value = entry.detail.clone();
            let kind = if entry.command { tr("Command") } else { tr("Variable") };
            let kind_color = if entry.command { ui::ACCENT } else { ui::TEXT_DIM };
            popup = popup.child(
                div()
                    .id(("console-suggestion", index))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .h(px(22.))
                    .cursor_pointer()
                    .when(index == highlight, |this| this.bg(rgb(ui::SELECTED)))
                    .hover(|this| this.bg(rgb(ui::ROW_HOVER)))
                    .child(div().w(px(58.)).flex_none().text_xs().text_color(rgb(kind_color)).child(kind))
                    .child(div().w(px(260.)).flex_none().text_xs().font_family(crate::settings::MONO_FONT).child(name.clone()))
                    .child(div().w(px(150.)).flex_none().text_xs().text_color(rgb(ui::LABEL)).overflow_hidden().whitespace_nowrap().child(value))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_xs().text_color(rgb(ui::TEXT_DIM)).child(entry.help.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.complete(&name, window, cx))),
            );
        }
        div()
            .relative()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_t_1()
            .border_color(rgb(ui::BORDER))
            .child(div().text_xs().font_family(crate::settings::MONO_FONT).text_color(rgb(ui::ACCENT)).child(">"))
            .child(div().flex_1().child(Input::new(&input).xsmall()))
            .when(!suggestions.is_empty(), |this| this.child(popup))
            .into_any_element()
    }

    /// Shows the Output Log, wherever it is, on the requested log.
    pub fn reveal(view: LogView, cx: &mut App) {
        let panel = cx.global::<super::Panels>().output_log.clone();
        panel.update(cx, |this, cx| {
            this.view = view;
            this.follow = true;
            cx.notify();
        });
        crate::workspace::OutputDrawer::reveal(cx);
    }

    fn log<'a>(&self, cx: &'a App) -> &'a LogBuffer {
        match self.view {
            LogView::Editor => &Session::global(cx).read(cx).log,
            LogView::Package => &self.packaging.read(cx).log,
        }
    }

    /// Indices of the rows visible with the current filters.
    fn visible_rows(&self, cx: &Context<Self>) -> Vec<usize> {
        let log = self.log(cx);
        (0..log.len())
            .filter(|index| {
                let entry = log.get(*index).expect("valid index");
                entry.source == Source::Divider || (entry.level >= self.min_level && (self.show_editor || self.view == LogView::Package || entry.source == Source::Game))
            })
            .collect()
    }
}

fn line_color(level: Level) -> u32 {
    match level {
        Level::Error => ui::ERROR,
        Level::Warn => ui::WARN,
        Level::Trace | Level::Debug => ui::TEXT_DIM,
        Level::Info => ui::TEXT,
    }
}

/// The time of a line, quieter than anything else in it.
const TIME_COLOR: u32 = 0x666666;

/// One log line; divider lines run from edge to edge.
fn line(entry: &LogEntry, view: LogView, timestamps: bool) -> Div {
    let row = div().px_2().text_xs().font_family(crate::settings::MONO_FONT).text_color(rgb(line_color(entry.level)));
    if entry.source == Source::Divider {
        let color = if entry.level == Level::Info { ui::ACCENT } else { line_color(entry.level) };
        let rule = || div().h(px(1.)).bg(rgb(color));
        return row
            .flex()
            .items_center()
            .gap_2()
            .whitespace_nowrap()
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(rgb(0xffffff))
            .bg(ui::with_alpha(color, 0.22))
            .child(rule().w(px(24.)))
            .child(entry.text.clone())
            // Longer than any window: the list clips the rest.
            .child(rule().flex_none().w(px(6000.)));
    }
    let prefix = if entry.source == Source::Editor && view == LogView::Editor { "[Editor] " } else { "" };
    // The time of day: the date is in the log file.
    let time = entry.time.split_once(' ').map_or("", |(_, time)| time);
    if !timestamps || time.is_empty() {
        return row.child(format!("{prefix}{}", entry.text));
    }
    let quiet = gpui::HighlightStyle { color: Some(rgb(TIME_COLOR).into()), ..Default::default() };
    // One text, so that a wrapped line goes on under its time.
    row.child(gpui::StyledText::new(format!("{time}  {prefix}{}", entry.text)).with_highlights([(0..time.len(), quiet)]))
}

impl OutputLogPanel {
    fn scrollbar(&self) -> Rc<dyn ScrollbarHandle> {
        if self.wrap { Rc::new(self.wrap_scroll.clone()) } else { Rc::new(self.scroll.clone()) }
    }

    /// Scrolling up stops following new lines, going back to the bottom
    /// resumes it.
    fn follow_if_at_bottom(&mut self, cx: &mut Context<Self>) {
        let (view, content, scrolled) = log_map::measure(&*self.scrollbar());
        self.follow = scrolled + view >= content - 4.;
        cx.notify();
    }

    fn wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let up = event.delta.pixel_delta(px(16.)).y > px(0.);
        if up && !event.modifiers.shift {
            self.follow = false;
            cx.notify();
        } else if !self.follow {
            // After the list has moved.
            cx.defer_in(window, |this, _, cx| this.follow_if_at_bottom(cx));
        }
    }

    fn map_press(&mut self, event: &MouseDownEvent, count: usize, cx: &mut Context<Self>) {
        let bounds = self.map_bounds.get();
        let (view, content, scrolled) = log_map::measure(&*self.scrollbar());
        let y = f32::from(event.position.y - bounds.top());
        let Some(thumb) = log_map::thumb(count, f32::from(bounds.size.height), view, content, scrolled) else { return };
        let inside = y >= thumb.top && y <= thumb.top + thumb.height;
        // A click outside brings the centre of the visible part there.
        self.map_drag = Some(if inside { y - thumb.top } else { thumb.height / 2. });
        self.map_move(event.position.y, count, cx);
    }

    fn map_move(&mut self, y: Pixels, count: usize, cx: &mut Context<Self>) {
        let Some(grab) = self.map_drag else { return };
        let bounds = self.map_bounds.get();
        let handle = self.scrollbar();
        let (view, content, _) = log_map::measure(&*handle);
        let top = f32::from(y - bounds.top()) - grab;
        let scroll = log_map::scroll_for(top, count, f32::from(bounds.size.height), view, content);
        handle.set_offset(point(handle.offset().x, px(-scroll)));
        self.follow_if_at_bottom(cx);
    }

    fn map_release(&mut self, cx: &mut Context<Self>) {
        self.map_drag = None;
        cx.notify();
    }

    /// The scrollbar with the log preview.
    fn map(&self, rows: &[usize], cx: &mut Context<Self>) -> AnyElement {
        let log = self.log(cx);
        let skip = if self.wrap { rows.len().saturating_sub(WRAP_MAX_LINES) } else { 0 };
        let marks: Vec<Mark> = rows[skip..]
            .iter()
            .filter_map(|index| log.get(*index))
            .map(|entry| Mark { level: entry.level, length: entry.text.len() as u32, divider: entry.source == Source::Divider })
            .collect();
        let count = marks.len();
        let (handle, bounds, dragging, panel) = (self.scrollbar(), self.map_bounds.clone(), self.map_drag.is_some(), cx.entity().downgrade());
        div()
            .id("log-map")
            .w(px(log_map::WIDTH))
            .h_full()
            .flex_none()
            .border_l_1()
            .border_color(rgb(ui::BORDER))
            .cursor_default()
            .child(
                canvas(
                    move |area, _, _| bounds.set(area),
                    move |area, _, window, _| {
                        log_map::paint(area, &marks, &*handle, dragging, window);
                        if !dragging {
                            return;
                        }
                        // While dragging, the mouse is followed over the whole window.
                        let moved = panel.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = moved.update(cx, |this, cx| match event.pressed_button {
                                    Some(MouseButton::Left) => this.map_move(event.position.y, count, cx),
                                    // A quick click ends before listening begins.
                                    _ => this.map_release(cx),
                                });
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                                let _ = panel.update(cx, |this, cx| this.map_release(cx));
                            }
                        });
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.map_press(event, count, cx);
                }),
            )
            .into_any_element()
    }

    /// Single-line rows: the list is as wide as the longest line and
    /// scrolls horizontally (Shift+wheel or trackpad).
    fn scrolling_list(&self, rows: Vec<usize>, cx: &mut Context<Self>) -> AnyElement {
        let count = rows.len();
        let timestamps = Settings::global(cx).log_timestamps;
        let widest = {
            let log = self.log(cx);
            rows.iter()
                .enumerate()
                .max_by_key(|(_, index)| log.get(**index).map_or(0, |entry| entry.text.chars().count()))
                .map(|(visible, _)| visible)
        };
        uniform_list(
            "output-log",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let log = this.log(cx);
                range
                    .filter_map(|visible| rows.get(visible).and_then(|index| log.get(*index)).cloned())
                    .enumerate()
                    .map(|(offset, entry)| line(&entry, this.view, timestamps).id(("log-line", offset)).h(gpui::rems(1.15)).whitespace_nowrap())
                    .collect::<Vec<_>>()
            }),
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(widest)
        .track_scroll(&self.scroll)
        .size_full()
        .into_any_element()
    }

    /// Wrapped rows: different heights, so a normal list of the last lines.
    fn wrapped_list(&self, rows: &[usize], cx: &mut Context<Self>) -> AnyElement {
        let timestamps = Settings::global(cx).log_timestamps;
        let log = self.log(cx);
        let skip = rows.len().saturating_sub(WRAP_MAX_LINES);
        let lines = rows[skip..].iter().filter_map(|index| log.get(*index)).map(|entry| line(entry, self.view, timestamps).py(px(1.)));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(ui::scroll_column("output-log-wrapped", &self.wrap_scroll, |this| this.children(lines)))
            .into_any_element()
    }
}

panel_presentation!(OutputLogPanel, PanelKind::OutputLog);

impl BasePanel for OutputLogPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::OutputLog.name()
    }
}

impl Render for OutputLogPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let console = (self.view == LogView::Editor).then(|| self.console_bar(window, cx));
        let rows = self.visible_rows(cx);
        let count = rows.len();
        if self.follow && count > 0 {
            if self.wrap {
                self.wrap_scroll.scroll_to_bottom();
            } else {
                self.scroll.scroll_to_item(count - 1, ScrollStrategy::Bottom);
            }
        }
        let session = Session::global(cx);
        // Whoever looks at the Output Log has seen the warnings and errors
        // that arrived so far: the status bar button stops flagging them.
        if self.view == LogView::Editor {
            let counts = session.read(cx).log.problem_counts();
            crate::workspace::OutputDrawer::global(cx).update(cx, |drawer, _| drawer.mark_seen(counts));
        }
        let map = self.map(&rows, cx);
        let list: AnyElement = if self.wrap { self.wrapped_list(&rows, cx) } else { self.scrolling_list(rows, cx) };
        let packaging = self.packaging.read(cx).running();
        let view = |id: &'static str, label: &'static str, view: LogView| {
            ui::tool_button(id, tr(label), self.view == view, {
                let this = cx.entity();
                move |_, _, cx| this.update(cx, |this, cx| {
                    this.view = view;
                    cx.notify();
                })
            })
        };

        let filter = |id: &'static str, label: &'static str, level: Level, current: Level| {
            ui::tool_button(id, tr(label), current == level, {
                let this = cx.entity();
                move |_, _, cx| this.update(cx, |this, cx| {
                    this.min_level = level;
                    cx.notify();
                })
            })
        };

        div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::DARK_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::OutputLog))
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
                    .child(view("log-view-editor", "Editor", LogView::Editor))
                    .child(view("log-view-package", "Package", LogView::Package).when(packaging, |this| {
                        // It is working right now.
                        this.flex().items_center().gap_1().child(div().size(px(6.)).rounded_full().bg(rgb(ui::WARN)))
                    }))
                    .child(div().w(px(1.)).h(px(16.)).mx_1().bg(rgb(ui::BORDER)))
                    .child(filter("log-all", "All", Level::Trace, self.min_level))
                    .child(filter("log-info", "Info+", Level::Info, self.min_level))
                    .child(filter("log-warn", "Warnings+", Level::Warn, self.min_level))
                    .child(filter("log-error", "Errors", Level::Error, self.min_level))
                    .child(div().w(px(8.)))
                    .children((self.view == LogView::Editor).then(|| ui::tool_button("log-editor", tr("Editor messages"), self.show_editor, {
                        let this = cx.entity();
                        move |_, _, cx| this.update(cx, |this, cx| {
                            this.show_editor = !this.show_editor;
                            cx.notify();
                        })
                    })))
                    .child(ui::tool_button("log-follow", tr("Follow"), self.follow, {
                        let this = cx.entity();
                        move |_, _, cx| this.update(cx, |this, cx| {
                            this.follow = !this.follow;
                            cx.notify();
                        })
                    }))
                    .child(ui::tool_button("log-wrap", tr("Word Wrap"), self.wrap, {
                        let this = cx.entity();
                        move |_, _, cx| this.update(cx, |this, cx| {
                            this.wrap = !this.wrap;
                            cx.notify();
                        })
                    }))
                    .child(
                        ui::tool_button("log-timestamps", tr("Timestamps"), Settings::global(cx).log_timestamps, |_, _, cx| {
                            crate::settings::update(cx, |settings| settings.log_timestamps = !settings.log_timestamps);
                            cx.refresh_windows();
                        })
                        .tooltip(ui::tooltip(tr("Show the time of each line"))),
                    )
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("{count} lines", &[("count", &count)])))
                    .child(
                        ui::icon_button("log-folder", "logs-folder", None, false, |_, _, cx| crate::log_files::open_folder(cx))
                            .h(px(22.))
                            .tooltip(ui::tooltip(tr("Open Logs Folder: the log of this session and of the last ones, as files"))),
                    )
                    .child(ui::tool_button("log-clear", tr("Clear"), false, {
                        let this = cx.entity();
                        move |_, _, cx| match this.read(cx).view {
                            LogView::Editor => session.update(cx, |session, cx| session.clear_log(cx)),
                            LogView::Package => this.read(cx).packaging.clone().update(cx, |packaging, cx| {
                                packaging.log.clear();
                                cx.notify();
                            }),
                        }
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .on_scroll(cx.listener(Self::wheel))
                            // The horizontal bar sits below the rows, not over the last one.
                            .when(!self.wrap, |this| this.pb(px(14.)))
                            .child(list)
                            .when(!self.wrap, |this| this.horizontal_scrollbar(&self.scroll)),
                    )
                    .child(map),
            )
            .children(console)
    }
}
