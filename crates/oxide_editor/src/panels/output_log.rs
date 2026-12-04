//! Output Log: l'output del processo di gioco e i messaggi dell'editor.

use crate::i18n::{tr, trf};
use super::log_map::{self, Mark};
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::log::{Level, LogBuffer, LogEntry, Source};
use crate::packaging::Packaging;
use crate::session::Session;
use crate::ui;
use gpui::{
    AnyElement, App, Bounds, Context, DispatchPhase, Div, Entity, FocusHandle, ListHorizontalSizingBehavior, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, ScrollHandle, ScrollStrategy, ScrollEvent, UniformListScrollHandle, Window, canvas, div, point, prelude::*, px, rgb,
    uniform_list,
};
use gpui_component::dock::BasePanel;
use gpui_component::scroll::{ScrollableElement as _, ScrollbarHandle};
use std::cell::Cell;
use std::rc::Rc;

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
    /// Dove sta la barra con l'anteprima.
    map_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Trascinamento della barra: a che altezza è stata presa la parte in vista.
    map_drag: Option<f32>,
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
            map_bounds: Rc::default(),
            map_drag: None,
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
    fn scrollbar(&self) -> Rc<dyn ScrollbarHandle> {
        if self.wrap { Rc::new(self.wrap_scroll.clone()) } else { Rc::new(self.scroll.clone()) }
    }

    /// Scorrere in su ferma l'inseguimento delle righe nuove, tornare in fondo
    /// lo riprende.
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
            // Dopo che l'elenco si è mosso.
            cx.defer_in(window, |this, _, cx| this.follow_if_at_bottom(cx));
        }
    }

    fn map_press(&mut self, event: &MouseDownEvent, count: usize, cx: &mut Context<Self>) {
        let bounds = self.map_bounds.get();
        let (view, content, scrolled) = log_map::measure(&*self.scrollbar());
        let y = f32::from(event.position.y - bounds.top());
        let Some(thumb) = log_map::thumb(count, f32::from(bounds.size.height), view, content, scrolled) else { return };
        let inside = y >= thumb.top && y <= thumb.top + thumb.height;
        // Un click fuori porta lì il centro della parte in vista.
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

    /// La barra di scorrimento con l'anteprima del log.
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
                        // Durante il trascinamento il mouse si segue in tutta la finestra.
                        let moved = panel.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = moved.update(cx, |this, cx| match event.pressed_button {
                                    Some(MouseButton::Left) => this.map_move(event.position.y, count, cx),
                                    // Un click veloce finisce prima che si cominci ad ascoltare.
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
        .size_full()
        .into_any_element()
    }

    /// Righe a capo: altezze diverse, quindi un elenco normale delle ultime righe.
    fn wrapped_list(&self, rows: &[usize], cx: &mut Context<Self>) -> AnyElement {
        let log = self.log(cx);
        let skip = rows.len().saturating_sub(WRAP_MAX_LINES);
        let lines = rows[skip..].iter().filter_map(|index| log.get(*index)).map(|entry| line(entry, self.view).py(px(1.)));
        div()
            .id("output-log-wrapped")
            .size_full()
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
                            // La barra orizzontale sta sotto le righe, non sopra l'ultima.
                            .when(!self.wrap, |this| this.pb(px(14.)))
                            .child(list)
                            .when(!self.wrap, |this| this.horizontal_scrollbar(&self.scroll)),
                    )
                    .child(map),
            )
    }
}
