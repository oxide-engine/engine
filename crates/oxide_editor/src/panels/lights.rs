//! Lights: tutte le luci della scena in un elenco (tipo, intensità, colore,
//! ombre, quale fa da sole del cielo), come l'Environment Light Mixer di
//! another engine. Cliccando una luce la si seleziona e se ne modificano i valori qui
//! sotto (inspector fissato sui componenti della luce); i valori si salvano
//! con la scena.

use gpui_component::scroll::ScrollableElement as _;
use super::{DetailsPanel, PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::tr;
use crate::session::Session;
use crate::ui;
use gpui::{Context, Entity, FocusHandle, Render, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use oxide_protocol::editing::EntityKind;
use oxide_protocol::render::{self as render_protocol, LightKind, RenderState};
use std::time::{Duration, Instant};

const STATE_REFRESH: Duration = Duration::from_millis(800);

/// I componenti di una luce che si modificano qui.
const LIGHT_COMPONENTS: &[&str] = &[
    render_protocol::DIRECTIONAL_LIGHT,
    render_protocol::POINT_LIGHT,
    render_protocol::SPOT_LIGHT,
    "bevy_light::cascade::CascadeShadowConfig",
];

pub struct LightsPanel {
    focus: FocusHandle,
    state: Option<RenderState>,
    in_flight: bool,
    /// L'ultima lettura non è arrivata: si mostra l'ultimo stato valido.
    stale: bool,
    last: Option<Instant>,
    selected: Option<u64>,
    inspector: Entity<DetailsPanel>,
}

impl LightsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let inspector = cx.new(|cx| DetailsPanel::pinned(LIGHT_COMPONENTS, tr("Select a light in the list."), cx));
        Self { focus: cx.focus_handle(), state: None, in_flight: false, stale: false, last: None, selected: None, inspector }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.in_flight || self.last.is_some_and(|t| t.elapsed() < STATE_REFRESH) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else {
            self.state = None;
            return;
        };
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let value = client.call(render_protocol::methods::STATE, None)?;
                    Ok::<RenderState, anyhow::Error>(serde_json::from_value(value)?)
                })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                // Una lettura fallita (gioco lento) non cancella quello che si vede.
                match result {
                    Ok(value) => {
                        this.state = Some(value);
                        this.stale = false;
                    }
                    Err(_) => this.stale = true,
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

panel_presentation!(LightsPanel, PanelKind::Lights);

impl BasePanel for LightsPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Lights.name()
    }
}

fn kind_label(kind: LightKind) -> SharedString {
    match kind {
        LightKind::Directional => tr("Directional"),
        LightKind::Point => tr("Point"),
        LightKind::Spot => tr("Spot"),
    }
}

fn unit(kind: LightKind) -> &'static str {
    match kind {
        LightKind::Directional => "lx",
        LightKind::Point | LightKind::Spot => "lm",
    }
}

impl Render for LightsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let connected = Session::global(cx).read(cx).client().is_some();
        // La luce scelta resta finché esiste; senza scelta si segue la selezione.
        let selected_entity = Session::global(cx).read(cx).selected;
        let lights = self.state.as_ref().map(|s| s.lights.clone()).unwrap_or_default();
        if let Some(entity) = selected_entity
            && lights.iter().any(|l| l.entity == entity)
        {
            self.selected = Some(entity);
        }
        if self.selected.is_some_and(|e| !lights.iter().any(|l| l.entity == e)) {
            self.selected = None;
        }
        let pinned = self.selected;
        self.inspector.update(cx, |inspector, cx| inspector.set_pinned_entity(pinned, cx));

        let mut list = div().id("lights-list").flex().flex_col().max_h(px(260.)).overflow_y_scrollbar();
        for light in &lights {
            let id = light.entity;
            let [r, g, b] = light.color;
            let swatch = ((r.clamp(0.0, 1.0) * 255.0) as u32) << 16 | ((g.clamp(0.0, 1.0) * 255.0) as u32) << 8 | (b.clamp(0.0, 1.0) * 255.0) as u32;
            let active = self.selected == Some(id);
            list = list.child(
                div()
                    .id(SharedString::from(format!("light-{id}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(24.))
                    .cursor_pointer()
                    .when(active, |this| this.bg(rgb(ui::ACCENT)))
                    .hover(|this| this.bg(rgb(0x2f3b4a)))
                    .child(div().size(px(12.)).rounded(px(2.)).border_1().border_color(rgb(0x4a4a4a)).bg(rgb(swatch)))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_sm().child(light.name.clone()))
                    .when(light.sun, |this| this.child(div().text_xs().text_color(rgb(ui::WARN)).child(tr("Sun"))))
                    .child(div().w(px(80.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(kind_label(light.kind)))
                    .child(
                        div()
                            .w(px(90.))
                            .text_xs()
                            .text_color(rgb(ui::TEXT_DIM))
                            .child(format!("{:.0} {}", light.intensity, unit(light.kind))),
                    )
                    .child(div().w(px(18.)).text_xs().child(if light.shadows { "◐" } else { "" }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(id);
                        Session::global(cx).update(cx, |session, cx| session.select(Some(id), cx));
                        cx.notify();
                    })),
            );
        }
        if lights.is_empty() && connected {
            list = list.child(div().p_2().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No lights in the scene.")));
        }

        let mut toolbar = div().flex().flex_wrap().gap_1().px_2().py_1();
        for (kind, label) in [
            (EntityKind::DirectionalLight, tr("+ Directional")),
            (EntityKind::PointLight, tr("+ Point")),
            (EntityKind::SpotLight, tr("+ Spot")),
        ] {
            toolbar = toolbar.child(ui::tool_button(SharedString::from(format!("lights-add-{}", kind.key())), label, false, move |_, _, cx| {
                Session::global(cx).update(cx, |session, cx| session.create_entity(kind, None, cx));
            }));
        }

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::Lights))
            .when(self.stale, |this| this.child(super::stale_badge()))
            .child(div().bg(rgb(ui::HEADER_BG)).border_b_1().border_color(rgb(ui::BORDER)).child(toolbar))
            .when(!connected, |this| {
                this.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Loading level…")))
            })
            .when(connected, |this| {
                this.child(list).child(
                    div().flex_1().min_h(px(0.)).border_t_1().border_color(rgb(ui::BORDER)).child(self.inspector.clone()),
                )
            })
    }
}
