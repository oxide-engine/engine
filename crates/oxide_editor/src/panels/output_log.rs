//! Output Log: l'output del processo di gioco e i messaggi dell'editor.

use crate::i18n::{tr, trf};
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::log::{Level, LogBuffer, LogEntry, Source};
use crate::packaging::Packaging;
use crate::session::Session;
use crate::ui;
use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, ListHorizontalSizingBehavior, ScrollHandle, ScrollStrategy, UniformListScrollHandle, Window, div,
    prelude::*, px, rgb, uniform_list,
};
use gpui_component::dock::BasePanel;

/// Quale log si guarda.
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
    /// A capo automatico. Senza, le righe lunghe scorrono in orizzontale.
    wrap: bool,
    wrap_scroll: ScrollHandle,
}

/// Con il ritorno a capo le righe hanno altezze diverse e non si usa la
/// lista uniforme: si mostrano solo le ultime righe.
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
        }
    }

    /// Mostra l'Output Log, dov'è, sul log chiesto.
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

    /// Indici delle righe visibili con i filtri correnti.
    fn visible_rows(&self, cx: &Context<Self>) -> Vec<usize> {
        let log = self.log(cx);
        (0..log.len())
            .filter(|index| {
                let entry = log.get(*index).expect("indice valido");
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

/// Una riga del log; quelle di separazione vanno da un bordo all'altro.
fn line(entry: &LogEntry, view: LogView) -> Div {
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
            // Più lunga di qualunque finestra: il resto lo taglia l'elenco.
            .child(rule().flex_none().w(px(6000.)));
    }
    let prefix = if entry.source == Source::Editor && view == LogView::Editor { "[Editor] " } else { "" };
    row.child(format!("{prefix}{}", entry.text))
}

impl OutputLogPanel {
    /// Righe su una riga sola: la lista è larga quanto la riga più lunga e
    /// scorre in orizzontale (Shift+rotellina o trackpad).
    fn scrolling_list(&self, rows: Vec<usize>, cx: &mut Context<Self>) -> AnyElement {
        let count = rows.len();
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
                    .map(|(offset, entry)| line(&entry, this.view).id(("log-line", offset)).h(gpui::rems(1.15)).whitespace_nowrap())
                    .collect::<Vec<_>>()
            }),
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(widest)
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h(px(0.))
        .into_any_element()
    }

    /// Righe a capo: altezze diverse, quindi un elenco normale delle ultime righe.
    fn wrapped_list(&self, rows: &[usize], cx: &mut Context<Self>) -> AnyElement {
        let log = self.log(cx);
        let skip = rows.len().saturating_sub(WRAP_MAX_LINES);
        let lines = rows[skip..].iter().filter_map(|index| log.get(*index)).map(|entry| line(entry, self.view).py(px(1.)));
        div()
            .id("output-log-wrapped")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.wrap_scroll)
            .children(lines)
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        // Chi guarda l'Output Log ha visto gli avvisi e gli errori arrivati
        // fin qui: il pulsante della barra di stato smette di segnalarli.
        if self.view == LogView::Editor {
            let counts = session.read(cx).log.problem_counts();
            crate::workspace::OutputDrawer::global(cx).update(cx, |drawer, _| drawer.mark_seen(counts));
        }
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
                        // Sta lavorando adesso.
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
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("{count} lines", &[("count", &count)])))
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
            .child(list)
    }
}
