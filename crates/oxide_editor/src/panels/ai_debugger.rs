//! AI Debugger: the agents of the running game and, of the chosen one, what it knows of the
//! others and how, its blackboard, its state or behavior tree and the answers of its
//! queries; now, or up to twenty seconds ago (`docs/ai.md`). What it looks at is drawn in
//! the viewport too.

use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, tr_dyn, trf};
use crate::session::{Session, ShowItem};
use crate::ui;
use gpui::{AnyElement, Context, Entity, FocusHandle, Render, ScrollHandle, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use oxide_protocol::ai::{DebugAnswer, DebugAsk, DebugDetail, QueryResult};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(200);
/// What the game keeps (s).
const KEPT: f32 = 20.;

const SWITCHES: [(ShowItem, &str); 5] = [
    (ShowItem::AiSight, "Sight"),
    (ShowItem::AiMemory, "Memory"),
    (ShowItem::AiNoises, "Noises"),
    (ShowItem::AiQueries, "Queries"),
    (ShowItem::AiAll, "All Agents"),
];

pub struct AiDebuggerPanel {
    focus: FocusHandle,
    seen: DebugAnswer,
    chosen: Option<u64>,
    /// The selection the chosen agent was last taken from.
    followed: Option<u64>,
    /// How many seconds ago.
    ago: f32,
    time: Entity<SliderState>,
    in_flight: bool,
    last: Option<Instant>,
    agents_scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    _subscription: Subscription,
}

impl AiDebuggerPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        // To the right is now, as on a timeline.
        let time = cx.new(|_| SliderState::new().min(-KEPT).max(0.).step(0.2).default_value(0.));
        let subscription = cx.subscribe(&time, |this: &mut Self, _, event: &SliderEvent, cx| {
            let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
            this.ago = -value.start();
            this.last = None;
            cx.notify();
        });
        Self {
            focus: cx.focus_handle(),
            seen: DebugAnswer::default(),
            chosen: None,
            followed: None,
            ago: 0.,
            time,
            in_flight: false,
            last: None,
            agents_scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            _subscription: subscription,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let session = Session::global(cx).read(cx);
        // The agent selected in the level is the one to look at.
        let selected = session.selection.last().copied();
        if selected != self.followed {
            self.followed = selected;
            if let Some(selected) = selected.filter(|selected| self.seen.agents.iter().any(|agent| agent.entity == *selected)) {
                self.chosen = Some(selected);
                self.last = None;
            }
        }
        if !session.playing {
            self.seen = DebugAnswer::default();
            return;
        }
        if self.in_flight || self.last.is_some_and(|last| last.elapsed() < REFRESH) {
            return;
        }
        let Some(client) = session.client() else { return };
        let ask = DebugAsk { entity: self.chosen, ago: self.ago };
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let seen = cx.background_executor().spawn(async move { crate::control_ai::debug(&client, ask) }).await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                if let Ok(seen) = seen {
                    this.seen = seen;
                }
                cx.notify();
            })
            .ok();
            cx.background_executor().timer(REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    fn bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let session = Session::global(cx);
        let switches = SWITCHES.map(|(item, label)| {
            let (shown, session) = (session.read(cx).shows(item), session.clone());
            ui::icon_button(SharedString::from(format!("ai-{}", item.key())), item.icon(), Some(tr(label)), shown, move |_, _, cx| {
                session.update(cx, |session, cx| session.set_show(item, !shown, cx));
            })
            .tooltip(ui::tooltip(tr(item.tooltip())))
        });
        let when = if self.ago < 0.1 { tr("Now") } else { trf("{secs} s ago", &[("secs", &format!("{:.1}", self.ago))]).into() };
        let time = div()
            .id("ai-time")
            .flex()
            .flex_1()
            .min_w(px(160.))
            .items_center()
            .gap_2()
            .child(div().flex_1().child(Slider::new(&self.time)))
            .child(div().w(px(70.)).text_xs().text_color(rgb(if self.ago < 0.1 { ui::TEXT_DIM } else { ui::ACCENT })).child(when))
            .tooltip(ui::tooltip(tr("Goes back in time, up to 20 seconds: pause the game to look at a moment calmly")));
        div().flex().flex_none().flex_wrap().items_center().gap_1().px_2().py_1().bg(rgb(ui::HEADER_BG)).border_b_1().border_color(rgb(ui::BORDER)).children(switches).child(time)
    }

    fn agents(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<_> = self
            .seen
            .agents
            .iter()
            .map(|agent| {
                let (entity, is_chosen) = (agent.entity, self.chosen == Some(agent.entity));
                let doing = if agent.doing.is_empty() { "–".to_owned() } else { agent.doing.clone() };
                div()
                    .id(("ai-agent", entity))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(26.))
                    .border_b_1()
                    .border_color(rgb(ui::ROW_LINE))
                    .cursor_pointer()
                    .when(is_chosen, |this| this.bg(rgb(ui::SELECTED)))
                    .when(!is_chosen, |this| this.hover(|this| this.bg(rgb(ui::ROW_HOVER))))
                    .child(cell(110., agent.name.clone()).text_color(rgb(ui::TEXT)))
                    .child(cell(56., agent.team.clone()).when(is_chosen, |this| this.text_color(rgb(ui::TEXT))))
                    .child(cell(90., doing).when(is_chosen, |this| this.text_color(rgb(ui::TEXT))))
                    .child(cell(40., format!("{}/{}", agent.sees, agent.knows)).when(is_chosen, |this| this.text_color(rgb(ui::TEXT))).when(agent.sees > 0 && !is_chosen, |this| this.text_color(rgb(ui::ERROR))))
                    .tooltip(ui::tooltip(tr("Click to look at this agent. The last number: how many enemies it sees, and how many it knows of")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.chosen = Some(entity);
                        this.last = None;
                        Session::global(cx).update(cx, |session, cx| session.select(Some(entity), cx));
                        cx.notify();
                    }))
            })
            .collect();
        let cost = trf(
            "Senses {senses} ms, queries {queries} ms per frame",
            &[("senses", &format!("{:.2}", self.seen.senses_micros / 1000.)), ("queries", &format!("{:.2}", self.seen.query_micros / 1000.))],
        );
        div()
            .w(px(350.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(rgb(ui::BORDER))
            .child(ui::scroll_column("ai-agents", &self.agents_scroll, move |list| list.children(rows)))
            .child(div().flex_none().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(cost))
            .into_any_element()
    }

    fn detail(&self, detail: &DebugDetail) -> AnyElement {
        let mut column = div().flex().flex_col();
        if !detail.known.is_empty() {
            column = column.child(ui::section_title(tr("Knows")));
        }
        for known in &detail.known {
            let how: SharedString = match (known.in_sight, known.sure > 0., known.how.as_str()) {
                (true, false, _) => trf("noticing it, {percent}%", &[("percent", &format!("{:.0}", known.noticed * 100.))]).into(),
                (true, true, _) => tr("sees it"),
                (false, _, "Heard") => trf("heard {secs} s ago", &[("secs", &format!("{:.1}", known.age))]).into(),
                (false, _, "Told") => trf("told, {secs} s old", &[("secs", &format!("{:.1}", known.age))]).into(),
                _ => trf("seen {secs} s ago", &[("secs", &format!("{:.1}", known.age))]).into(),
            };
            let color = match (known.in_sight, known.sure > 0.) {
                (true, true) => ui::ERROR,
                (true, false) => ui::WARN,
                _ => ui::TEXT_DIM,
            };
            column = column.child(
                line()
                    .child(cell(120., known.name.clone()).text_color(rgb(ui::TEXT)))
                    .child(cell(60., tr_dyn(&known.attitude)))
                    .child(cell(120., how).text_color(rgb(color)))
                    // How much the place can be trusted.
                    .child(div().w(px(60.)).h(px(5.)).flex_none().rounded(px(2.)).bg(rgb(ui::INPUT_BG)).child(div().h_full().rounded(px(2.)).w(px(60. * known.sure.clamp(0., 1.))).bg(rgb(color))))
                    .child(cell(110., tr_dyn(&known.hidden_by))),
            );
        }
        if let Some((machine, state, secs)) = &detail.machine {
            column = column.child(ui::section_title(tr("State")));
            column = column.child(line().child(cell(200., state.clone()).text_color(rgb(ui::TEXT))).child(cell(160., trf("{machine}, for {secs} s", &[("machine", machine), ("secs", &format!("{secs:.1}"))]))));
        }
        if !detail.nodes.is_empty() {
            column = column.child(ui::section_title(trf("Behavior Tree: {name}", &[("name", &detail.tree)])));
            for node in &detail.nodes {
                let color = match node.status.as_str() {
                    "Running" => ui::ACCENT,
                    "Success" => 0x6fbf73,
                    "Failure" => ui::ERROR,
                    _ => ui::TEXT_DIM,
                };
                column = column.child(line().pl(px(8. + 14. * node.depth as f32)).child(div().size(px(7.)).flex_none().rounded_full().bg(rgb(color))).child(div().text_xs().whitespace_nowrap().text_color(rgb(color)).child(node.label.clone())));
            }
        }
        if !detail.queries.is_empty() {
            column = column.child(ui::section_title(tr("Queries")));
            for query in &detail.queries {
                column = column.child(query_line(query));
            }
        }
        if !detail.blackboard.is_empty() {
            column = column.child(ui::section_title(tr("Blackboard")));
            for (key, value) in &detail.blackboard {
                column = column.child(line().child(cell(150., key.clone())).child(cell(220., value.clone()).text_color(rgb(ui::TEXT))));
            }
        }
        column.into_any_element()
    }
}

fn query_line(query: &QueryResult) -> impl IntoElement {
    let good = query.candidates.iter().filter(|candidate| candidate.score.is_some()).count();
    let best = query.picked.and_then(|index| query.candidates.get(index as usize)).and_then(|candidate| candidate.score);
    let told = match best {
        _ if !query.problem.is_empty() => query.problem.clone(),
        Some(best) => trf("{best} is the best, {good} of {count} good", &[("best", &format!("{best:.2}")), ("good", &good), ("count", &query.candidates.len())]),
        None => trf("none of {count} is good", &[("count", &query.candidates.len())]),
    };
    let color = if best.is_some() { ui::TEXT } else { ui::ERROR };
    let cost = trf("{ms} ms in {frames} frames", &[("ms", &format!("{:.2}", query.micros as f32 / 1000.)), ("frames", &query.frames)]);
    line().child(cell(150., crate::project::file_name(&query.query).to_owned()).text_color(rgb(ui::TEXT))).child(cell(200., told).text_color(rgb(color))).child(cell(130., cost))
}

fn line() -> gpui::Div {
    div().flex().items_center().gap_2().px_2().h(px(22.)).border_b_1().border_color(rgb(ui::ROW_LINE))
}

fn cell(width: f32, text: impl Into<SharedString>) -> gpui::Div {
    div().w(px(width)).flex_none().overflow_hidden().whitespace_nowrap().text_ellipsis().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text.into())
}

panel_presentation!(AiDebuggerPanel, PanelKind::AiDebugger);

impl BasePanel for AiDebuggerPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::AiDebugger.name()
    }
}

impl Render for AiDebuggerPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let playing = Session::global(cx).read(cx).playing;
        let quiet = |text: SharedString| div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element();
        let content = if !playing {
            quiet(tr("Press Play to see what the characters of the game know, decide and look for."))
        } else if self.seen.agents.is_empty() {
            quiet(tr("Nobody in this level has AI Senses, a behavior tree, a state machine or queries."))
        } else {
            let detail = match &self.seen.chosen {
                Some(detail) => self.detail(detail),
                None => quiet(tr("Choose an agent on the left, or select it in the level.")),
            };
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .child(self.agents(cx))
                .child(div().flex_1().min_w(px(0.)).h_full().flex().flex_col().child(ui::scroll_column("ai-detail", &self.detail_scroll, move |column| column.child(detail))))
                .into_any_element()
        };
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::AiDebugger))
            .child(self.bar(cx))
            .child(content)
    }
}
