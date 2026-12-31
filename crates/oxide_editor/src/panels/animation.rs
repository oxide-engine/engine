//! Animation panel: the animation of the entity selected in the game, live
//!: `.oxanim` graph, current state of
//! each state machine with the weight and the states fading out, contributing clips
//! (weight and time), editable parameters, latest events (notify), root
//! motion speed. With no animated selection it lists the animated entities.
//!
//! The drawing functions for state machines and parameters are also used by the editor of
//! the animation documents (`anim_document.rs`).

use gpui_component::scroll::ScrollableElement as _;
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, App, Context, Entity, FocusHandle, Render, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use oxide_protocol::animation::{AnimatorList, AnimatorState, GraphInfo, MachineState, Motion, NodeKind, ParamState, methods};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(120);
/// Between two sends of the same slider.
const SEND_INTERVAL: Duration = Duration::from_millis(40);

/// The sliders of the `Float` parameters, one per name: they are created at the first
/// request, follow the game's value except while being dragged.
#[derive(Default)]
pub struct ParamSliders {
    sliders: HashMap<String, ParamSlider>,
}

struct ParamSlider {
    state: Entity<SliderState>,
    max: f32,
    dragging: bool,
    last_sent: Option<Instant>,
    _subscription: Subscription,
}

/// Who owns the sliders: it receives the values moved by the user.
pub trait ParamTarget: Sized + 'static {
    fn sliders(&mut self) -> &mut ParamSliders;
    fn send_param(&mut self, name: &str, value: Value, cx: &mut Context<Self>);

    /// The point of a `Target` is from the character (in the preview), not in the world.
    fn points_from_character(&self, _: &App) -> bool {
        false
    }
}

impl ParamSliders {
    pub fn slider<T: ParamTarget>(owner: &mut T, name: &str, max: f32, value: f32, window: &mut Window, cx: &mut Context<T>) -> Entity<SliderState> {
        let max = max.max(0.1);
        let stale = owner.sliders().sliders.get(name).is_some_and(|s| (s.max - max).abs() > 1e-3);
        if stale {
            owner.sliders().sliders.remove(name);
        }
        if !owner.sliders().sliders.contains_key(name) {
            let state = cx.new(|_| SliderState::new().min(0.0).max(max).step(max / 200.0).default_value(value.clamp(0.0, max)));
            let owned = name.to_owned();
            let subscription = cx.subscribe(&state, move |this: &mut T, _, event: &SliderEvent, cx| {
                let (value, released) = match event {
                    SliderEvent::Change(value) => (value.start(), false),
                    SliderEvent::Release(value) => (value.start(), true),
                };
                let Some(slider) = this.sliders().sliders.get_mut(&owned) else { return };
                slider.dragging = !released;
                if !released && slider.last_sent.is_some_and(|t| t.elapsed() < SEND_INTERVAL) {
                    return;
                }
                slider.last_sent = Some(Instant::now());
                this.send_param(&owned, json!(value), cx);
            });
            owner.sliders().sliders.insert(name.to_owned(), ParamSlider { state, max, dragging: false, last_sent: None, _subscription: subscription });
        }
        let slider = owner.sliders().sliders.get(name).expect("created above");
        if !slider.dragging {
            let state = slider.state.clone();
            if (state.read(cx).value().start() - value).abs() > max / 400.0 {
                state.update(cx, |state, cx| state.set_value(value.clamp(0.0, max), window, cx));
            }
        }
        slider.state.clone()
    }
}

/// The sensible maximum for the slider of a parameter: the farthest point of the
/// blend spaces that read it (with some margin), 1 for a weight, otherwise 10.
pub fn param_max(info: Option<&GraphInfo>, name: &str) -> f32 {
    let mut max: f32 = 0.0;
    let mut space = |motion: &Motion| {
        let farthest = |values: &mut dyn Iterator<Item = f32>| values.map(f32::abs).fold(0.0, f32::max) * 1.15;
        match motion {
            Motion::BlendSpace1D { param, points } if param == name => max = max.max(farthest(&mut points.iter().map(|p| p.0))),
            Motion::BlendSpace2D { x, y, points } => {
                if x == name {
                    max = max.max(farthest(&mut points.iter().map(|p| p.0.0)));
                }
                if y == name {
                    max = max.max(farthest(&mut points.iter().map(|p| p.0.1)));
                }
            }
            _ => {}
        }
    };
    let mut weighs = false;
    if let Some(graph) = info.and_then(|i| i.graph.as_ref()) {
        graph.for_each_graph(|_, graph| {
            for node in &graph.nodes {
                match &node.node {
                    NodeKind::Play(play) => space(&play.motion),
                    NodeKind::StateMachine(machine) => machine.states.iter().for_each(|state| space(&state.motion)),
                    other => weighs |= other.params().iter().any(|param| param == name),
                }
            }
        });
    }
    match (max > 0.0, weighs) {
        (true, _) => max,
        (false, true) => 1.0,
        (false, false) => 10.0,
    }
}

/// The parameters with their controls: sliders for `Float`, a switch for
/// `Bool`, "Fire" for `Trigger`.
pub fn params_view<T: ParamTarget>(owner: &mut T, params: &[ParamState], info: Option<&GraphInfo>, window: &mut Window, cx: &mut Context<T>) -> AnyElement {
    if params.is_empty() {
        return dim(tr("No parameters.")).into_any_element();
    }
    let mut rows = div().flex().flex_col().gap_1();
    for (index, param) in params.iter().enumerate() {
        let name = param.name.clone();
        let label = div().w(px(110.)).flex_shrink_0().text_xs().overflow_hidden().text_ellipsis().child(name.clone());
        let control: AnyElement = match param.kind.as_str() {
            "float" => {
                let value = param.value.as_f64().unwrap_or(0.0) as f32;
                let slider = ParamSliders::slider(owner, &name, param_max(info, &name), value, window, cx);
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Slider::new(&slider)))
                    .child(div().w(px(44.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{value:.2}")))
                    .into_any_element()
            }
            "bool" => {
                let on = param.value.as_bool().unwrap_or(false);
                ui::tool_button(("anim-param-bool", index), if on { tr("On") } else { tr("Off") }, on, cx.listener(move |this, _, _, cx| {
                    this.send_param(&name, json!(!on), cx);
                }))
                .into_any_element()
            }
            "target" if owner.points_from_character(cx) => {
                // In the preview: a point around the character, to try the graph.
                let now = param.value.as_array().and_then(|p| Some([p.first()?.as_f64()?, p.get(1)?.as_f64()?]));
                let places = [(tr("Off"), None), (tr("Left"), Some([2.0, -2.0, 1.6])), (tr("Front"), Some([2.0, 0.0, 1.6])), (tr("Right"), Some([2.0, 2.0, 1.6]))];
                let mut choices = div().flex().flex_wrap().gap_1();
                for (place, (label, point)) in places.into_iter().enumerate() {
                    let name = name.clone();
                    let on = match (point, now) {
                        (None, None) => param.value.is_null(),
                        (Some([x, y, _]), Some(now)) => (now[0] - x).abs() + (now[1] - y).abs() < 0.01,
                        _ => false,
                    };
                    let value = point.map_or(Value::Null, |point: [f64; 3]| json!(point));
                    choices = choices.child(ui::tool_button(("anim-param-target", index * 8 + place), label, on, cx.listener(move |this, _, _, cx| this.send_param(&name, value.clone(), cx))));
                }
                choices.into_any_element()
            }
            "target" => {
                let told = match &param.value {
                    Value::Null => tr("Nothing").to_string(),
                    Value::Array(p) => p.iter().filter_map(Value::as_f64).map(|v| format!("{v:.2}")).collect::<Vec<_>>().join(", "),
                    _ => tr("An object").to_string(),
                };
                div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(told).into_any_element()
            }
            _ => ui::tool_button(("anim-param-trigger", index), tr("Fire"), false, cx.listener(move |this, _, _, cx| {
                this.send_param(&name, json!(true), cx);
            }))
            .into_any_element(),
        };
        rows = rows.child(div().flex().items_center().gap_2().child(label).child(control));
    }
    rows.into_any_element()
}

fn bar(fraction: f32, color: u32) -> impl IntoElement {
    div()
        .w(px(60.))
        .h(px(6.))
        .flex_shrink_0()
        .rounded(px(2.))
        .bg(rgb(0x1a1a1a))
        .child(div().h_full().rounded(px(2.)).bg(rgb(color)).w(px(60.0 * fraction.clamp(0.0, 1.0))))
}

/// A state machine: current state highlighted, outgoing states, clips with weight and time.
pub fn machine_view(machine: &MachineState) -> impl IntoElement {
    let header = div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().text_sm().child(machine.path.clone()))
        .child(div().flex_1())
        .child(bar(machine.weight, ui::ACCENT))
        .child(div().w(px(36.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{:.0}%", machine.weight * 100.0)));
    let current = div()
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py(px(2.))
        .rounded(px(3.))
        .bg(rgb(0x1d3d5e))
        .border_1()
        .border_color(rgb(ui::ACCENT))
        .child(div().text_sm().text_color(rgb(0xffffff)).child(format!("● {}", machine.state)))
        .child(div().flex_1())
        .child(div().text_xs().text_color(rgb(0xb8cfe6)).child(format!("{:.2} s · {:.0}%", machine.state_time, machine.normalized_time * 100.0)));
    let fading = machine.fading.iter().map(|(name, weight)| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .text_xs()
            .text_color(rgb(ui::TEXT_DIM))
            .child(format!("↘ {name}"))
            .child(div().flex_1())
            .child(bar(*weight, 0x6a6a6a))
    });
    let clips = machine.clips.iter().map(|clip| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .pl_4()
            .text_xs()
            .child(div().flex_1().overflow_hidden().text_ellipsis().child(clip.clip.clone()))
            .child(bar(clip.weight, ui::OK))
            .child(div().w(px(90.)).text_color(rgb(ui::TEXT_DIM)).child(format!("{:.2} / {:.2} s", clip.time, clip.duration)))
    });
    div().flex().flex_col().gap_1().p_2().border_b_1().border_color(rgb(ui::BORDER)).child(header).child(current).children(fading).children(clips)
}

pub fn section(title: SharedString) -> impl IntoElement {
    div().px_2().pt_2().pb_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(title)
}

pub fn dim(text: SharedString) -> impl IntoElement {
    div().p_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text)
}

pub struct AnimationPanel {
    focus: FocusHandle,
    list: Option<AnimatorList>,
    state: Option<AnimatorState>,
    info: Option<GraphInfo>,
    error: Option<String>,
    in_flight: bool,
    last: Option<Instant>,
    sliders: ParamSliders,
}

impl ParamTarget for AnimationPanel {
    fn sliders(&mut self) -> &mut ParamSliders {
        &mut self.sliders
    }

    fn send_param(&mut self, name: &str, value: Value, cx: &mut Context<Self>) {
        let Some(entity) = self.state.as_ref().map(|s| s.entity) else { return };
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        let params = json!({ "entity": entity, "name": name, "value": value });
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(methods::SET_PARAM, Some(params)) }).await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}"));
                }
                this.last = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl AnimationPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self { focus: cx.focus_handle(), list: None, state: None, info: None, error: None, in_flight: false, last: None, sliders: ParamSliders::default() }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.in_flight || self.last.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        let session = Session::global(cx).read(cx);
        let Some(client) = session.client() else {
            self.list = None;
            self.state = None;
            return;
        };
        let selected = session.selection.first().copied();
        let graph = self.state.as_ref().map(|s| s.graph.clone()).filter(|g| self.info.as_ref().is_none_or(|i| i.path != *g || !i.ready));
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let list: AnimatorList = serde_json::from_value(client.call(methods::LIST, None)?)?;
                    let state = match selected.filter(|e| list.animators.iter().any(|a| a.entity == *e)) {
                        Some(entity) => Some(serde_json::from_value::<AnimatorState>(client.call(methods::INSPECT, Some(json!({ "entity": entity })))?)?),
                        None => None,
                    };
                    let info = match graph {
                        Some(path) => Some(serde_json::from_value::<GraphInfo>(client.call(methods::GRAPH, Some(json!({ "path": path })))?)?),
                        None => None,
                    };
                    Ok::<_, anyhow::Error>((list, state, info))
                })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                match result {
                    Ok((list, state, info)) => {
                        this.list = Some(list);
                        this.state = state;
                        if info.is_some() {
                            this.info = info;
                        }
                        this.error = None;
                    }
                    Err(err) => this.error = Some(format!("{err:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }
}

panel_presentation!(AnimationPanel, PanelKind::Animation);

impl BasePanel for AnimationPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Animation.name()
    }
}

impl Render for AnimationPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let mut body = div().flex().flex_col();
        if Session::global(cx).read(cx).client().is_none() {
            body = body.child(dim(tr("Loading level…")));
        } else if let Some(state) = self.state.clone() {
            let graph = state.graph.clone();
            let status: AnyElement = match (&state.error, state.ready) {
                (Some(err), _) => div().text_xs().text_color(rgb(ui::ERROR)).child(err.clone()).into_any_element(),
                (None, true) => div().text_xs().text_color(rgb(ui::OK)).child(tr("Ready")).into_any_element(),
                (None, false) => div().text_xs().text_color(rgb(ui::WARN)).child(tr("Loading…")).into_any_element(),
            };
            body = body
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .border_b_1()
                        .border_color(rgb(ui::BORDER))
                        .child(div().flex().items_center().gap_2().child(crate::icons::icon("animation", 0x4fc3a1, 16.)).child(div().text_sm().child(state.name.clone())))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().text_ellipsis().child(graph.clone()))
                                .child(ui::tool_button("anim-open-graph", tr("Open"), false, move |_, _, cx| {
                                    let path = graph.clone();
                                    crate::workspace::Workspace::global(cx).update(cx, |workspace, cx| {
                                        workspace.open_asset_document(path, cx);
                                    });
                                })),
                        )
                        .child(status)
                        .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf(
                            "Root motion: {mode} · {speed} m/s",
                            &[("mode", &state.root_motion), ("speed", &format!("{:.2}", glam_len(state.root_velocity)))],
                        ))),
                )
                .child(section(tr("Parameters")))
                .child(div().px_2().child({
                    let info = self.info.clone();
                    params_view(self, &state.params, info.as_ref(), window, cx)
                }))
                .child(section(tr("State Machines")))
                .children(state.machines.iter().map(machine_view))
                .when(!state.curves.is_empty(), |body| {
                    body.child(section(tr("Curves"))).children(state.curves.iter().map(|(name, value)| {
                        div().flex().items_center().gap_2().px_2().text_xs().child(div().flex_1().child(name.clone())).child(bar(*value, ui::OK)).child(div().w(px(44.)).child(format!("{value:.2}")))
                    }))
                })
                .child(section(tr("Recent events")))
                .child(
                    div()
                        .px_2()
                        .pb_2()
                        .text_xs()
                        .font_family(crate::settings::MONO_FONT)
                        .text_color(rgb(ui::TEXT_DIM))
                        .children(state.events.iter().rev().take(10).map(|e| div().child(e.clone()))),
                );
        } else {
            body = body.child(dim(tr("Select an animated entity (one with an Animator) in the Outliner, or pick one here:")));
            let rows = self.list.as_ref().map(|l| l.animators.clone()).unwrap_or_default();
            if rows.is_empty() {
                body = body.child(dim(tr("No animated entities in the scene.")));
            }
            for (index, row) in rows.into_iter().enumerate() {
                let entity = row.entity;
                body = body.child(
                    div()
                        .id(("anim-row", index))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py(px(3.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(ui::ROW_HOVER)))
                        .child(crate::icons::icon("animation", 0x4fc3a1, 13.))
                        .child(div().text_sm().child(row.name.clone()))
                        .child(div().flex_1().text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().text_ellipsis().child(row.states.join(" · ")))
                        .when_some(row.error.clone(), |d, _| d.child(div().text_xs().text_color(rgb(ui::ERROR)).child("!")))
                        .on_click(move |_, _, cx| {
                            Session::global(cx).update(cx, |session, cx| session.set_selection(vec![entity], cx));
                        }),
                );
            }
        }
        if let Some(err) = &self.error {
            body = body.child(div().p_2().text_xs().text_color(rgb(ui::ERROR)).child(err.clone()));
        }
        div()
            .track_focus(&self.focus)
            .id("animation-panel")
            .size_full()
            .overflow_y_scrollbar()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::Animation))
            .child(body)
    }
}

fn glam_len(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}
