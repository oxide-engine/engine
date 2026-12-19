//! Water (`docs/water.md`): every water body and Flow domain of the level in
//! one table, with what each costs, measured while it runs or estimated
//! from its area, against the frame budget. It is where Live water becomes
//! a choice made knowingly: the bar of each domain, the totals, the
//! warnings with their fix, and the buttons that act on them (Simulate,
//! Bake, the mode).

use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, Context, FocusHandle, Render, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use gpui_component::scroll::ScrollableElement as _;
use oxide_protocol::water::{FlowDomainRow, WaterBodyRow, WaterCost, methods};
use serde_json::json;
use std::time::{Duration, Instant};

/// How often the open panel asks again: the costs move while the water runs.
const REFRESH: Duration = Duration::from_millis(700);

const NAME_WIDTH: f32 = 180.;
const KIND_WIDTH: f32 = 90.;
const SIZE_WIDTH: f32 = 150.;
const COST_WIDTH: f32 = 220.;

pub struct WaterPanel {
    focus: FocusHandle,
    cost: Option<WaterCost>,
    in_flight: bool,
    asked: Option<Instant>,
    /// What the last action said went wrong.
    problem: Option<String>,
}

impl WaterPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self { focus: cx.focus_handle(), cost: None, in_flight: false, asked: None, problem: None }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.in_flight || self.asked.is_some_and(|asked| asked.elapsed() < REFRESH) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        self.in_flight = true;
        self.asked = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { Ok::<WaterCost, anyhow::Error>(serde_json::from_value(client.call(methods::COST, None)?)?) })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                if let Ok(cost) = result
                    && this.cost.as_ref() != Some(&cost)
                {
                    this.cost = Some(cost);
                    cx.notify();
                }
            })
            .ok();
            cx.background_executor().timer(REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// Runs a water method on the game; bake and mode go into the history.
    fn act(&mut self, method: &'static str, params: serde_json::Value, cx: &mut Context<Self>) {
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        self.problem = None;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(method, Some(params)) }).await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(value) => {
                        let edit = value.get("edit").cloned().and_then(|edit| serde_json::from_value::<oxide_protocol::ComponentEdit>(edit).ok());
                        if let Some(edit) = edit {
                            Session::global(cx).update(cx, |session, cx| {
                                session.record_component_edit(edit);
                                session.refresh_details(cx);
                                cx.notify();
                            });
                        }
                    }
                    Err(err) => this.problem = Some(err.to_string()),
                }
                // Ask again now: the row changed.
                this.asked = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn header(&self) -> AnyElement {
        div()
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
            .child(div().w(px(KIND_WIDTH)).flex_none().child(tr("Kind")))
            .child(div().w(px(SIZE_WIDTH)).flex_none().child(tr("Size")))
            .child(div().w(px(COST_WIDTH)).flex_none().child(tr("Cost per frame")))
            .child(div().flex_1().child(tr("Actions")))
            .into_any_element()
    }

    fn name_cell(&self, entity: u64, name: &str, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(SharedString::from(format!("water-name-{entity}")))
            .w(px(NAME_WIDTH))
            .flex_none()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_xs()
            .cursor_pointer()
            .hover(|this| this.text_color(rgb(ui::ACCENT)))
            .child(name.to_owned())
            .tooltip(ui::tooltip(tr("Select it in the level.")))
            .on_click(cx.listener(move |_, _, _, cx| Session::global(cx).update(cx, |session, cx| session.select(Some(entity), cx))))
            .into_any_element()
    }

    fn body_row(&self, body: &WaterBodyRow, budget: f32, cx: &mut Context<Self>) -> AnyElement {
        let size = if body.shape == "Ocean" {
            tr("Unbounded").to_string()
        } else if body.area >= 10_000.0 {
            trf("{area} ha", &[("area", &format!("{:.1}", body.area / 10_000.0))]).to_string()
        } else {
            trf("{area} m²", &[("area", &format!("{:.0}", body.area))]).to_string()
        };
        let waves = if body.wave_height > 0.01 {
            trf("Waves {height} m, every {period} s", &[("height", &format!("{:.1}", body.wave_height)), ("period", &format!("{:.1}", body.wave_period))]).to_string()
        } else {
            tr("Calm").to_string()
        };
        let entity = body.entity;
        let is_river = body.shape == "River";
        let mut row = div()
            .id(SharedString::from(format!("water-body-{}", body.entity)))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .min_h(px(30.))
            .border_b_1()
            .border_color(rgb(ui::ROW_LINE))
            .hover(|this| this.bg(rgb(ui::ROW_HOVER)))
            .child(self.name_cell(body.entity, &body.name, cx))
            .child(div().w(px(KIND_WIDTH)).flex_none().text_xs().child(tr(kind_label(&body.shape))))
            .child(div().w(px(SIZE_WIDTH)).flex_none().text_xs().child(size))
            .child(div().w(px(COST_WIDTH)).flex_none().child(cost_bar(SharedString::from(format!("water-cost-{}", body.entity)), body.gpu_ms, budget, false, tr("GPU"))))
            .child(div().flex_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(waves));
        if is_river {
            row = row.child(
                ui::tool_button(
                    SharedString::from(format!("water-propose-domain-{entity}")),
                    tr("Propose Domain"),
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.act(methods::PROPOSE_DOMAIN, json!({ "entity": entity }), cx);
                    }),
                )
                .tooltip(ui::tooltip(tr("Create a Flow domain sized along this river spline."))),
            );
        }
        row.into_any_element()
    }

    /// The wakes of floating bodies: one grid around the camera, on the CPU.
    fn wakes_row(&self, ms: f32, budget: f32) -> AnyElement {
        div()
            .id("water-wakes")
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .min_h(px(30.))
            .border_b_1()
            .border_color(rgb(ui::ROW_LINE))
            .child(div().w(px(NAME_WIDTH)).flex_none().text_sm().child(tr("Wakes")))
            .child(div().w(px(KIND_WIDTH)).flex_none().text_xs().child(tr("Around the camera")))
            .child(div().w(px(SIZE_WIDTH)).flex_none().text_xs().child(tr("64 × 64 m")))
            .child(div().w(px(COST_WIDTH)).flex_none().child(cost_bar(SharedString::from("water-cost-wakes"), ms, budget, true, tr("CPU"))))
            .child(div().flex_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Floating bodies push waves and white water; boats feel each other's wakes.")))
            .into_any_element()
    }

    fn domain_row(&self, domain: &FlowDomainRow, budget: f32, cx: &mut Context<Self>) -> AnyElement {
        let entity = domain.entity;
        let key = |suffix: &str| SharedString::from(format!("water-domain-{entity}-{suffix}"));
        let size = trf(
            "{x} × {y} m, {cells} cells",
            &[("x", &format!("{:.0}", domain.size[0])), ("y", &format!("{:.0}", domain.size[1])), ("cells", &cells_label(domain.cells))],
        );
        let mut modes = div().flex().gap_1().flex_none();
        for (mode, label, tip) in [
            ("Baked", "Baked", "Nothing runs: the baked water is shown, and it is the same for every player."),
            ("BakedLocal", "Baked + local", "The baked water, with the solver running around the camera only: splashes and wakes where you look."),
            ("Live", "Live", "The whole domain runs every frame: costs grow with its area."),
        ] {
            let active = domain.mode == mode;
            modes = modes.child(
                ui::tool_button(key(mode), tr(label), active, cx.listener(move |this, _, _, cx| {
                    this.act(methods::SET_MODE, json!({ "entity": entity, "mode": mode }), cx);
                }))
                .tooltip(ui::tooltip(tr(tip))),
            );
        }
        let simulating = domain.settling;
        let actions = div()
            .flex()
            .gap_1()
            .flex_none()
            .child(
                ui::tool_button(key("simulate"), if simulating { tr("Settling…") } else { tr("Simulate") }, simulating, cx.listener(move |this, _, _, cx| {
                    this.act(methods::SIMULATE, json!({ "entity": entity }), cx);
                }))
                .tooltip(ui::tooltip(tr("Run the water in the background until it settles, from what it is now."))),
            )
            .child(
                ui::tool_button(key("reset"), tr("From Dry"), false, cx.listener(move |this, _, _, cx| {
                    this.act(methods::SIMULATE, json!({ "entity": entity, "reset": true }), cx);
                }))
                .tooltip(ui::tooltip(tr("Read the ground again and fill the domain from dry: after moving rocks or the terrain."))),
            )
            .child(
                ui::tool_button(key("bake"), tr("Bake"), false, cx.listener(move |this, _, _, cx| {
                    this.act(methods::BAKE, json!({ "entity": entity }), cx);
                }))
                .tooltip(ui::tooltip(tr("Save the water as it is now in the project: Baked shows it at no cost."))),
            );
        let stats = trf(
            "{volume} m³ of water, {memory}",
            &[("volume", &format!("{:.0}", domain.volume)), ("memory", &memory_label(domain.memory))],
        );
        let mut row = div()
            .id(key("row"))
            .flex()
            .flex_col()
            .px_2()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(rgb(ui::ROW_LINE))
            .hover(|this| this.bg(rgb(ui::ROW_HOVER)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.name_cell(entity, &domain.name, cx))
                    .child(div().w(px(KIND_WIDTH)).flex_none().text_xs().child(tr("Flow Domain")))
                    .child(div().w(px(SIZE_WIDTH)).flex_none().text_xs().child(size))
                    .child(div().w(px(COST_WIDTH)).flex_none().child(cost_bar(key("cost"), domain.ms, budget, domain.measured, tr("CPU"))))
                    .child(modes)
                    .child(actions),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pl(px(NAME_WIDTH + 8.))
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(stats)
                    .when_some(domain.baked.clone(), |this, path| this.child(trf("Baked in {path}", &[("path", &path)]))),
            );
        for warning in &domain.warnings {
            row = row.child(
                div()
                    .flex()
                    .gap_1()
                    .pl(px(NAME_WIDTH + 8.))
                    .text_xs()
                    .text_color(rgb(ui::WARN))
                    .child("⚠")
                    .child(warning.clone()),
            );
        }
        row.into_any_element()
    }
}

fn kind_label(shape: &str) -> &'static str {
    match shape {
        "Ocean" => "Ocean",
        "Lake" => "Lake",
        "River" => "River",
        _ => "Water",
    }
}

fn cells_label(cells: u64) -> String {
    if cells >= 1_000_000 {
        format!("{:.1} M", cells as f64 / 1e6)
    } else if cells >= 1000 {
        format!("{:.0} k", cells as f64 / 1e3)
    } else {
        cells.to_string()
    }
}

fn memory_label(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64)
    }
}

/// A bar of the frame budget: green under a tenth, yellow under a quarter,
/// red above. `measured` false: an estimate, said in the text.
fn cost_bar(id: SharedString, ms: f32, budget: f32, measured: bool, unit: SharedString) -> AnyElement {
    let share = if budget > 0.0 { (ms / budget).clamp(0.0, 1.0) } else { 0.0 };
    let color = if share < 0.1 {
        ui::OK
    } else if share < 0.25 {
        ui::WARN
    } else {
        ui::ERROR
    };
    let text = if measured {
        format!("{ms:.2} ms {unit}")
    } else {
        format!("~{ms:.2} ms {unit}")
    };
    let tip = if measured {
        trf("Measured while it runs: {share}% of a {budget} ms frame.", &[("share", &format!("{:.0}", share * 100.0)), ("budget", &format!("{budget:.1}"))])
    } else {
        trf("Estimated from its size: {share}% of a {budget} ms frame.", &[("share", &format!("{:.0}", share * 100.0)), ("budget", &format!("{budget:.1}"))])
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(90.))
                .h(px(6.))
                .rounded(px(3.))
                .bg(rgb(0x1a1a1a))
                .child(div().h_full().rounded(px(3.)).w(px(90. * share.max(0.02))).bg(rgb(color))),
        )
        .child(div().text_xs().font_family(crate::settings::MONO_FONT).child(text))
        .tooltip(ui::tooltip(tip))
        .into_any_element()
}

panel_presentation!(WaterPanel, PanelKind::Water);

impl BasePanel for WaterPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Water.name()
    }
}

impl Render for WaterPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let connected = Session::global(cx).read(cx).client().is_some();
        let cost = self.cost.clone();
        let budget = cost.as_ref().map_or(16.7, |c| c.budget_ms);

        let totals = cost.as_ref().map(|cost| {
            let share = |ms: f32| format!("{:.0}", (ms / cost.budget_ms.max(0.001) * 100.0).min(999.0));
            trf(
                "CPU {cpu} ms ({cpu_share}%) · GPU about {gpu} ms ({gpu_share}%) · {memory} · frame {budget} ms",
                &[
                    ("cpu", &format!("{:.2}", cost.cpu_ms)),
                    ("cpu_share", &share(cost.cpu_ms)),
                    ("gpu", &format!("{:.2}", cost.gpu_ms)),
                    ("gpu_share", &share(cost.gpu_ms)),
                    ("memory", &memory_label(cost.memory)),
                    ("budget", &format!("{:.1}", cost.budget_ms)),
                ],
            )
        });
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
            .child(crate::icons::icon("water-ocean", oxide_protocol::icon_colors::WATER, 14.))
            .child(div().text_xs().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("Water in this level")))
            .child(div().flex_1())
            .when_some(totals, |this, totals| this.child(div().text_xs().text_color(rgb(ui::LABEL)).child(totals)));

        let mut list = div().id("water-list").flex_1().min_h(px(0.)).overflow_y_scrollbar().flex().flex_col();
        let mut empty = None;
        match &cost {
            _ if !connected => empty = Some(tr("Open a level to see its water.")),
            None => empty = Some(tr("Loading…")),
            Some(cost) if cost.bodies.is_empty() && cost.domains.is_empty() => {
                empty = Some(tr("No water in this level yet: Add › Ocean, Lake, River or Flow Domain."));
            }
            Some(cost) => {
                if !cost.bodies.is_empty() {
                    list = list.child(section(tr("Surfaces"), tr("Waves drawn on the GPU: the cost is about the same at any size.")));
                    for body in &cost.bodies {
                        list = list.child(self.body_row(body, budget, cx));
                    }
                    list = list.child(self.wakes_row(cost.wakes_ms, budget));
                }
                if !cost.domains.is_empty() {
                    list = list.child(section(tr("Flow domains"), tr("Real water, simulated cell by cell: Live costs grow with the area, Baked costs nothing.")));
                    for domain in &cost.domains {
                        list = list.child(self.domain_row(domain, budget, cx));
                    }
                }
            }
        }

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::Water))
            .child(toolbar)
            .when_some(self.problem.clone(), |this, problem| this.child(div().px_2().py_1().text_xs().text_color(rgb(ui::ERROR)).child(problem)))
            .child(self.header())
            .when_some(empty, |this, text| this.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text)))
            .child(list)
    }
}

fn section(title: SharedString, note: SharedString) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .h(px(24.))
        .bg(rgb(ui::SECTION_BG))
        .border_b_1()
        .border_color(rgb(ui::BORDER))
        .text_xs()
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
        .child(div().text_color(rgb(ui::TEXT_DIM)).child(note))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_well() {
        assert_eq!(cells_label(512), "512");
        assert_eq!(cells_label(65_536), "66 k");
        assert_eq!(cells_label(2_097_152), "2.1 M");
        assert_eq!(memory_label(20 << 20), "20.0 MB");
    }
}
