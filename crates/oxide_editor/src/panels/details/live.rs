//! "Live Bindings" in Details: the fields of the selected entity that a Live
//! patch drives, with the value of this frame (`docs/live.md`: "a field
//! driven by a signal shows it, with an icon and the live value").
//!
//! The rows come from the game (`oxide.live.entity`), read back to back, at
//! the game's rate, while the entity is shown and has bindings.

use super::DetailsPanel;
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px, rgb};
use oxide_protocol::live::{EntityBinding, EntityBindings, methods};
use serde_json::json;
use std::time::{Duration, Instant};

/// While the entity has bindings: the next reading leaves as soon as the
/// last one arrives.
const FAST: Duration = Duration::ZERO;
/// To notice bindings that appear (a patch saved, Play started).
const SLOW: Duration = Duration::from_millis(1000);

#[derive(Default)]
pub struct LiveBindings {
    entity: Option<u64>,
    rows: Vec<EntityBinding>,
    in_flight: bool,
    last: Option<Instant>,
    /// The game has no Live module: stop asking.
    unavailable: bool,
    game: Option<u64>,
}

impl LiveBindings {
    /// Asks the game when it is time, for `entity`.
    pub fn poll(panel: &mut DetailsPanel, entity: u64, cx: &mut Context<DetailsPanel>) {
        let session = Session::global(cx).read(cx);
        let game = session.generation();
        let live = &mut panel.live;
        if live.game != Some(game) {
            *live = LiveBindings { game: Some(game), ..Default::default() };
        }
        if live.entity != Some(entity) {
            live.entity = Some(entity);
            live.rows.clear();
            live.last = None;
        }
        let every = if live.rows.is_empty() { SLOW } else { FAST };
        if live.unavailable || live.in_flight || live.last.is_some_and(|t| t.elapsed() < every) {
            return;
        }
        let Some(client) = session.client() else { return };
        live.in_flight = true;
        live.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(methods::ENTITY, Some(json!({ "entity": entity }))) }).await;
            this.update(cx, |this, cx| {
                let live = &mut this.live;
                live.in_flight = false;
                match result {
                    Ok(value) => {
                        if let Ok(reply) = serde_json::from_value::<EntityBindings>(value)
                            && live.entity == Some(reply.entity)
                        {
                            live.rows = reply.bindings;
                        }
                    }
                    Err(err) => {
                        let message = format!("{err:#}");
                        if message.contains("not found") || message.contains("Method") {
                            live.unavailable = true;
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        // The reply redraws the panel, which asks again; the slow pace needs
        // a timer.
        if !every.is_zero() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(every).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
    }

    /// The section, if a patch drives the entity.
    pub fn section(&self) -> Option<AnyElement> {
        if self.rows.is_empty() {
            return None;
        }
        let mut section = div().flex().flex_col().pb_1().border_b_1().border_color(rgb(ui::BORDER)).child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .h(px(24.))
                .bg(rgb(ui::SECTION_BG))
                .text_sm()
                .child(crate::icons::icon("live", 0x4fc3f7, 13.))
                .child(tr("Live Bindings")),
        );
        for (i, row) in self.rows.iter().enumerate() {
            let value = match row.value.as_slice() {
                [x] => format!("{x:.3}"),
                many => many.iter().map(|v| format!("{v:.2}")).collect::<Vec<_>>().join(", "),
            };
            let tip = trf("{target} in patch {patch}", &[("target", &row.target), ("patch", &row.patch)]);
            section = section.child(
                div()
                    .id(SharedString::from(format!("live-binding-{i}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(20.))
                    .text_xs()
                    .hover(|style| style.bg(rgb(ui::ROW_HOVER)))
                    .child(div().w(px(8.)).h(px(8.)).rounded(px(4.)).bg(rgb(if row.active { ui::OK } else { 0x555555 })))
                    .child(div().w(px(150.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(row.field.clone()))
                    .child(div().flex_1().text_color(rgb(if row.active { ui::TEXT } else { ui::TEXT_DIM })).child(value))
                    .child(div().text_color(rgb(ui::TEXT_DIM)).child(row.patch.clone()))
                    .tooltip(ui::tooltip(if row.active { tip } else { format!("{tip} — {}", tr("moves during Play")) })),
            );
        }
        Some(section.into_any_element())
    }
}
