//! Particles: the particle effects of the scene and the editor of the chosen
//! effect, live (like the panel of a a particle editor emitter in another engine).
//!
//! - At the top the list of effects (name, `.oxfx` file or "inline", whether
//!   it emits); clicking picks one, which also becomes the selection.
//! - Below, the inspector pinned on the `ParticleEffect` component (file,
//!   playing, the definition as it is).
//! - Restart starts the effect again; Edit Effect opens its `.oxfx` in the
//!   Effect Editor, where the stack of modules is edited; Save as Asset
//!   writes an inline effect to `Content/effects/<name>.oxfx` and links it.

use gpui_component::scroll::ScrollableElement as _;
use super::{DetailsPanel, PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::log::Level;
use crate::session::Session;
use crate::ui;
use gpui::{Context, Entity, FocusHandle, Render, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use oxide_protocol::editing::EntityKind;
use oxide_protocol::vfx::{self as vfx_protocol, EffectRow};
use std::time::{Duration, Instant};

const STATE_REFRESH: Duration = Duration::from_millis(800);

pub struct ParticlesPanel {
    focus: FocusHandle,
    effects: Option<Vec<EffectRow>>,
    in_flight: bool,
    /// The last read did not arrive: the last valid state is shown.
    stale: bool,
    last: Option<Instant>,
    selected: Option<u64>,
    inspector: Entity<DetailsPanel>,
}

impl ParticlesPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let inspector = cx.new(|cx| {
            DetailsPanel::pinned(&[vfx_protocol::PARTICLE_EFFECT], tr("Select a particle effect in the list."), cx)
        });
        Self { focus: cx.focus_handle(), effects: None, in_flight: false, stale: false, last: None, selected: None, inspector }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.in_flight || self.last.is_some_and(|t| t.elapsed() < STATE_REFRESH) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else {
            self.effects = None;
            return;
        };
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let value = client.call(vfx_protocol::methods::STATE, None)?;
                    Ok::<Vec<EffectRow>, anyhow::Error>(serde_json::from_value(value)?)
                })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                // A failed read (slow game) does not erase what is on screen.
                match result {
                    Ok(value) => {
                        this.effects = Some(value);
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

    fn restart(&mut self, entity: u64, cx: &mut Context<Self>) {
        Session::global(cx).update(cx, |session, cx| {
            session.run_brp(
                "Restart Effect",
                cx,
                move |client| client.call(vfx_protocol::methods::RESTART, Some(serde_json::json!({ "entity": entity }))),
                |_, _, _| {},
            )
        });
    }

    fn save_as_asset(&mut self, entity: u64, cx: &mut Context<Self>) {
        Session::global(cx).update(cx, |session, cx| {
            session.run_brp(
                "Save Effect",
                cx,
                move |client| {
                    let request = serde_json::to_value(vfx_protocol::SaveEffect { entity, path: None })?;
                    Ok(serde_json::from_value::<vfx_protocol::SavedEffect>(client.call(vfx_protocol::methods::SAVE, Some(request))?)?)
                },
                |session, saved, cx| {
                    session.log.editor(Level::Info, trf("Effect saved to Content/{path}", &[("path", &saved.path)]));
                    cx.notify();
                },
            )
        });
        self.last = None;
    }
}

panel_presentation!(ParticlesPanel, PanelKind::Particles);

impl BasePanel for ParticlesPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Particles.name()
    }
}

impl Render for ParticlesPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let connected = Session::global(cx).read(cx).client().is_some();
        let effects = self.effects.clone().unwrap_or_default();
        // Follows the selection when it is an effect.
        if let Some(entity) = Session::global(cx).read(cx).selected
            && effects.iter().any(|e| e.entity == entity)
        {
            self.selected = Some(entity);
        }
        if self.selected.is_some_and(|e| !effects.iter().any(|row| row.entity == e)) {
            self.selected = None;
        }
        let pinned = self.selected;
        self.inspector.update(cx, |inspector, cx| inspector.set_pinned_entity(pinned, cx));

        let mut list = div().id("particles-list").flex().flex_col().max_h(px(200.)).overflow_y_scrollbar();
        for row in &effects {
            let id = row.entity;
            let active = self.selected == Some(id);
            let source: SharedString = if row.effect.is_empty() { tr("inline") } else { row.effect.clone().into() };
            list = list.child(
                div()
                    .id(SharedString::from(format!("effect-{id}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(24.))
                    .cursor_pointer()
                    .when(active, |this| this.bg(rgb(ui::ACCENT)))
                    .hover(|this| this.bg(rgb(0x2f3b4a)))
                    .child(crate::icons::icon("particles", 0xe0a03f, 13.))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_sm().child(row.name.clone()))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().whitespace_nowrap().child(source))
                    .child(crate::icons::icon(if row.playing { "play" } else { "stop" }, ui::TEXT_DIM, 11.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(id);
                        Session::global(cx).update(cx, |session, cx| session.select(Some(id), cx));
                        cx.notify();
                    })),
            );
        }
        if effects.is_empty() && connected {
            list = list.child(div().p_2().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No particle effects in the scene.")));
        }

        let selected_row = self.selected.and_then(|id| effects.iter().find(|row| row.entity == id).cloned());
        let mut toolbar = div().flex().flex_wrap().gap_1().px_2().py_1();
        toolbar = toolbar.child(ui::tool_button("particles-add", tr("+ Particle Effect"), false, |_, _, cx| {
            Session::global(cx).update(cx, |session, cx| session.create_entity(EntityKind::ParticleEffect, None, None, cx));
        }));
        if let Some(row) = &selected_row {
            let id = row.entity;
            toolbar = toolbar.child(ui::tool_button("particles-restart", tr("⟲ Restart"), false, {
                let this = cx.entity();
                move |_, _, cx| this.update(cx, |this, cx| this.restart(id, cx))
            }));
            if row.effect.is_empty() {
                toolbar = toolbar.child(
                    ui::tool_button("particles-save", tr("Save as Asset"), false, {
                        let this = cx.entity();
                        move |_, _, cx| this.update(cx, |this, cx| this.save_as_asset(id, cx))
                    })
                    .tooltip(ui::tooltip(tr("Write the effect to a file of the Content, to edit its modules in the Effect Editor"))),
                );
            } else {
                let path = row.effect.clone();
                toolbar = toolbar.child(
                    ui::icon_button("particles-edit", "particles", Some(tr("Edit Effect")), false, move |_, _, cx| {
                        let path = path.clone();
                        if let Some(workspace) = crate::workspace::Workspace::try_global(cx) {
                            workspace.update(cx, |workspace, cx| {
                                workspace.open_asset_document(path, cx);
                            });
                        }
                    })
                    .tooltip(ui::tooltip(tr("Open the effect in the Effect Editor: its stack of modules"))),
                );
            }
        }

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::Particles))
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
