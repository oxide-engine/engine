//! Players: who plays in the match that Play started, how late what each one does arrives,
//! how much travels and how often a character had to be put right (`docs/multiplayer.md`).
//! Before Play it says how many will play and on what network.

use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::session::players::{MOST_PLAYERS, NETWORKS};
use crate::ui;
use gpui::{Context, FocusHandle, Render, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use gpui_component::scroll::ScrollableElement as _;
use oxide_protocol::net::{NetStatus, methods as net};
use std::time::{Duration, Instant};

const STATE_REFRESH: Duration = Duration::from_millis(500);

pub struct PlayersPanel {
    focus: FocusHandle,
    /// The match as the game of each player sees it, by the number of the window.
    seen: Vec<(u32, NetStatus)>,
    in_flight: bool,
    last: Option<Instant>,
}

impl PlayersPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self { focus: cx.focus_handle(), seen: Vec::new(), in_flight: false, last: None }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.in_flight || self.last.is_some_and(|last| last.elapsed() < STATE_REFRESH) {
            return;
        }
        let session = Session::global(cx).read(cx);
        let others = session.other_players();
        if others.is_empty() {
            self.seen.clear();
            return;
        }
        let games: Vec<_> = std::iter::once(1).chain(others).filter_map(|number| Some((number, session.client_of(number)?))).collect();
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let seen = cx
                .background_executor()
                .spawn(async move {
                    let ask = |client: &crate::brp::BrpClient| serde_json::from_value::<NetStatus>(client.call(net::NET_STATUS, None).ok()?).ok();
                    games.iter().filter_map(|(number, client)| Some((*number, ask(client)?))).collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                // A game that starts or is busy does not answer: what is shown stays.
                if !seen.is_empty() {
                    this.seen = seen;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STATE_REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }
}

panel_presentation!(PlayersPanel, PanelKind::Players);

impl BasePanel for PlayersPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Players.name()
    }
}

fn traffic(bytes: f64) -> String {
    format!("{:.1} kB/s", bytes / 1000.)
}

/// A row of choices, one of them lit.
fn choices(label: SharedString, buttons: impl IntoIterator<Item = gpui::AnyElement>) -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .child(div().w(px(70.)).text_sm().text_color(rgb(ui::LABEL)).child(label))
        .children(buttons)
}

const COLUMNS: [(&str, f32); 5] = [("Delay", 70.), ("Score", 60.), ("Put Right", 110.), ("Sent", 80.), ("Received", 80.)];

fn cell(width: f32, text: impl Into<SharedString>) -> gpui::Div {
    div().w(px(width)).flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text.into())
}

impl Render for PlayersPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let session = Session::global(cx);
        let (players, network, others) = {
            let session = session.read(cx);
            (session.play_players(), session.play_network(), session.other_players())
        };
        let in_match = !others.is_empty();

        let numbers = (1..=MOST_PLAYERS).map(|number| {
            let session = session.clone();
            ui::tool_button(SharedString::from(format!("players-{number}")), number.to_string(), number == players, move |_, _, cx| {
                session.update(cx, |session, cx| session.set_play_players(number, cx));
            })
            .into_any_element()
        });
        let networks = NETWORKS.iter().map(|kind| {
            let session = session.clone();
            ui::tool_button(SharedString::from(format!("network-{}", kind.id)), tr(kind.label), network == kind.slow, move |_, _, cx| {
                session.update(cx, |session, cx| session.set_play_network(kind.slow, cx));
            })
            .into_any_element()
        });
        let settings = div()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .py_1()
            .child(choices(tr("Players"), numbers.collect::<Vec<_>>()))
            .child(choices(tr("Network"), networks.collect::<Vec<_>>()));

        let host = self.seen.iter().find(|(number, _)| *number == 1).map(|(_, status)| status);
        let mut list = div().id("players-list").flex_1().min_h(px(0.)).flex().flex_col().overflow_y_scrollbar();
        if let Some(host) = host.filter(|_| in_match) {
            let mut titles = div().flex().items_center().gap_2().px_2().h(px(24.)).border_b_1().border_color(rgb(ui::ROW_LINE)).child(cell(22., ""));
            titles = titles.child(div().flex_1().min_w(px(80.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Name")));
            for (title, width) in COLUMNS {
                titles = titles.child(cell(width, tr(title)));
            }
            list = list.child(titles);
            for player in &host.players {
                // The game where this person sits.
                let theirs = self.seen.iter().find(|(_, status)| status.players.iter().any(|other| other.local && other.number == player.number)).map(|(_, status)| status);
                let delay = if player.local { "–".to_owned() } else { format!("{:.0} ms", player.ping_ms) };
                let put_right = match theirs {
                    Some(status) if !player.local => trf("{count} ({cm} cm)", &[("count", &status.corrections), ("cm", &format!("{:.1}", status.off * 100.))]),
                    _ => "–".into(),
                };
                let pawn = player.pawn;
                list = list.child(
                    div()
                        .id(SharedString::from(format!("player-{}", player.number)))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(26.))
                        .border_b_1()
                        .border_color(rgb(ui::ROW_LINE))
                        .hover(|style| style.bg(rgb(ui::ROW_HOVER)))
                        .child(cell(22., player.number.to_string()))
                        .child(div().flex_1().min_w(px(80.)).overflow_hidden().whitespace_nowrap().text_sm().child(player.name.clone()))
                        .child(cell(COLUMNS[0].1, delay))
                        .child(cell(COLUMNS[1].1, player.score.to_string()))
                        .child(cell(COLUMNS[2].1, put_right))
                        .child(cell(COLUMNS[3].1, theirs.map_or_else(|| "–".to_owned(), |status| traffic(status.sent))))
                        .child(cell(COLUMNS[4].1, theirs.map_or_else(|| "–".to_owned(), |status| traffic(status.received))))
                        .tooltip(ui::tooltip(tr("Click to select this player's character. Put Right: how many times the character had to be corrected, and by how much the last time")))
                        .when(pawn.is_some(), |row| {
                            row.cursor_pointer().on_click(cx.listener(move |_, _, _, cx| {
                                Session::global(cx).update(cx, |session, cx| session.select(pawn, cx));
                            }))
                        }),
                );
            }
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(trf("{count} objects are shared with the others", &[("count", &host.shared_objects)])),
            );
        } else {
            let text = if in_match {
                tr("The other players are starting…")
            } else if players > 1 {
                tr("Press Play: the others play in windows of their own, and are listed here.")
            } else {
                tr("Choose two or more players, then press Play to try the game with others.")
            };
            list = list.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text));
        }

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::Players))
            .child(settings)
            .child(list)
    }
}
