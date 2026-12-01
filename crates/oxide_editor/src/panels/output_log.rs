//! Output Log: l'output del processo di gioco e i messaggi dell'editor.

use crate::i18n::{tr, trf};
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::log::{Level, Source};
use crate::session::Session;
use crate::ui;
use gpui::{
    Context, FocusHandle, ScrollStrategy, UniformListScrollHandle, Window, div, prelude::*, px, rgb, uniform_list,
};
use gpui_component::dock::BasePanel;

pub struct OutputLogPanel {
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    follow: bool,
    seen_revision: u64,
    show_editor: bool,
    min_level: Level,
}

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
        Self {
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            follow: true,
            seen_revision: 0,
            show_editor: true,
            min_level: Level::Info,
        }
    }

    /// Indici delle righe visibili con i filtri correnti.
    fn visible_rows(&self, cx: &Context<Self>) -> Vec<usize> {
        let session = Session::global(cx);
        let log = &session.read(cx).log;
        (0..log.len())
            .filter(|index| {
                let entry = log.get(*index).expect("indice valido");
                entry.level >= self.min_level && (self.show_editor || entry.source == Source::Game)
            })
            .collect()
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
            self.scroll.scroll_to_item(count - 1, ScrollStrategy::Bottom);
        }
        let session = Session::global(cx);
        // Chi guarda l'Output Log ha visto gli avvisi e gli errori arrivati
        // fin qui: il pulsante della barra di stato smette di segnalarli.
        let counts = session.read(cx).log.problem_counts();
        crate::workspace::OutputDrawer::global(cx).update(cx, |drawer, _| drawer.mark_seen(counts));

        let filter = |id: &'static str, label: &'static str, level: Level, current: Level| {
            ui::tool_button(id, tr(label), current == level, {
                let this = cx.entity();
                move |_, _, cx| this.update(cx, |this, cx| {
                    this.min_level = level;
                    cx.notify();
                })
            })
        };

        let list = uniform_list(
            "output-log",
            count,
            cx.processor(move |_this, range: std::ops::Range<usize>, _window, cx| {
                let session = Session::global(cx);
                let log = &session.read(cx).log;
                range
                    .filter_map(|visible| rows.get(visible).and_then(|index| log.get(*index)).cloned())
                    .enumerate()
                    .map(|(offset, entry)| {
                        let color = match entry.level {
                            Level::Error => ui::ERROR,
                            Level::Warn => ui::WARN,
                            Level::Trace | Level::Debug => ui::TEXT_DIM,
                            Level::Info => ui::TEXT,
                        };
                        let prefix = match entry.source {
                            Source::Editor => "[Editor] ",
                            Source::Game => "",
                        };
                        div()
                            .id(("log-line", offset))
                            .px_2()
                            .h(gpui::rems(1.15))
                            .text_xs()
                            .font_family(crate::settings::MONO_FONT)
                            .text_color(rgb(color))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(format!("{prefix}{}", entry.text))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h(px(0.));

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
                    .child(filter("log-all", "All", Level::Trace, self.min_level))
                    .child(filter("log-info", "Info+", Level::Info, self.min_level))
                    .child(filter("log-warn", "Warnings+", Level::Warn, self.min_level))
                    .child(filter("log-error", "Errors", Level::Error, self.min_level))
                    .child(div().w(px(8.)))
                    .child(ui::tool_button("log-editor", tr("Editor messages"), self.show_editor, {
                        let this = cx.entity();
                        move |_, _, cx| this.update(cx, |this, cx| {
                            this.show_editor = !this.show_editor;
                            cx.notify();
                        })
                    }))
                    .child(ui::tool_button("log-follow", tr("Follow"), self.follow, {
                        let this = cx.entity();
                        move |_, _, cx| this.update(cx, |this, cx| {
                            this.follow = !this.follow;
                            cx.notify();
                        })
                    }))
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("{count} lines", &[("count", &count)])))
                    .child(ui::tool_button("log-clear", tr("Clear"), false, move |_, _, cx| {
                        session.update(cx, |session, cx| session.clear_log(cx));
                    })),
            )
            .child(list)
    }
}
