//! Render Settings: le impostazioni di rendering della scena o di una camera
//! (post-processing, esposizione, cielo, nebbia), come il Post Process Volume
//! e il World Settings di Unreal.
//!
//! - In alto si sceglie dove: "Scene" (l'entità "Render Settings" senza camera,
//!   valida per tutte le camere) o una camera del gioco (impostazioni sue).
//! - Il corpo è un inspector fissato sul componente `RenderSettings` di
//!   quell'entità: le modifiche passano dallo stesso percorso del Details
//!   (BRP, annulla) e si salvano con la scena.
//! - Sotto, le entità del renderer da aggiungere (volume di nebbia, reflection
//!   probe, decal) e il bake delle probe.
//!
//! Lo stato (camere, impostazioni globali, probe) arriva da `oxide.render.state`.

use super::{DetailsPanel, PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::log::Level;
use crate::session::Session;
use crate::ui;
use gpui::{Context, Entity, FocusHandle, Render, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use oxide_protocol::editing::EntityKind;
use oxide_protocol::render::{self as render_protocol, RenderState};
use std::time::{Duration, Instant};

/// Ogni quanto si rilegge lo stato del rendering.
const STATE_REFRESH: Duration = Duration::from_millis(800);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Scene,
    Camera(u64),
}

pub struct RenderSettingsPanel {
    focus: FocusHandle,
    target: Target,
    state: Option<RenderState>,
    in_flight: bool,
    /// L'ultima lettura non è arrivata: si mostra l'ultimo stato valido.
    stale: bool,
    last: Option<Instant>,
    inspector: Entity<DetailsPanel>,
}

impl RenderSettingsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let inspector = cx.new(|cx| {
            DetailsPanel::pinned(
                &[render_protocol::RENDER_SETTINGS],
                tr("No Render Settings here yet: create them with the button above."),
                cx,
            )
        });
        Self { focus: cx.focus_handle(), target: Target::Scene, state: None, in_flight: false, stale: false, last: None, inspector }
    }

    /// Rilegge `oxide.render.state` quando è il momento.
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

    /// L'entità che porta le impostazioni del bersaglio scelto.
    fn settings_entity(&self) -> Option<u64> {
        let state = self.state.as_ref()?;
        match self.target {
            Target::Scene => state.global_settings,
            Target::Camera(camera) => state.cameras.iter().find(|c| c.entity == camera && c.own_settings).map(|c| c.entity),
        }
    }

    fn create_settings(&mut self, cx: &mut Context<Self>) {
        let target = self.target;
        Session::global(cx).update(cx, |session, cx| match target {
            Target::Scene => session.create_entity(EntityKind::RenderSettings, None, cx),
            Target::Camera(camera) => session.add_component(camera, render_protocol::RENDER_SETTINGS.to_owned(), cx),
        });
        self.last = None;
    }

    fn bake(&mut self, probe: u64, cx: &mut Context<Self>) {
        Session::global(cx).update(cx, |session, cx| {
            session.run_brp(
                "Bake Probe",
                cx,
                move |client| {
                    let value = client.call(
                        render_protocol::methods::BAKE_PROBE,
                        Some(serde_json::to_value(render_protocol::BakeProbe { entity: probe })?),
                    )?;
                    Ok(serde_json::from_value::<render_protocol::BakeStarted>(value)?)
                },
                |session, started, cx| {
                    session.log.editor(Level::Info, trf("Baking reflection probe into Content/{path}", &[("path", &started.cubemap)]));
                    cx.notify();
                },
            )
        });
    }
}

panel_presentation!(RenderSettingsPanel, PanelKind::RenderSettings);

impl BasePanel for RenderSettingsPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::RenderSettings.name()
    }
}

impl Render for RenderSettingsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let connected = Session::global(cx).read(cx).client().is_some();
        let entity = self.settings_entity();
        self.inspector.update(cx, |inspector, cx| inspector.set_pinned_entity(entity, cx));

        // Bersagli: la scena e le camere del gioco.
        let mut targets = div().flex().flex_wrap().gap_1().px_2().py_1();
        targets = targets.child(ui::tool_button("rs-target-scene", tr("Scene"), self.target == Target::Scene, {
            let this = cx.entity();
            move |_, _, cx| this.update(cx, |this, cx| {
                this.target = Target::Scene;
                cx.notify();
            })
        }));
        if let Some(state) = &self.state {
            for camera in &state.cameras {
                let id = camera.entity;
                let label = if camera.own_settings { format!("{} ●", camera.name) } else { camera.name.clone() };
                targets = targets.child(ui::tool_button(
                    SharedString::from(format!("rs-target-{id}")),
                    label,
                    self.target == Target::Camera(id),
                    {
                        let this = cx.entity();
                        move |_, _, cx| this.update(cx, |this, cx| {
                            this.target = Target::Camera(id);
                            cx.notify();
                        })
                    },
                ));
            }
        }

        let hint: SharedString = match (self.target, entity) {
            (_, Some(_)) => match self.target {
                Target::Scene => tr("Scene settings: every 3D camera without its own uses these."),
                Target::Camera(_) => tr("This camera's own settings (they override the scene ones)."),
            },
            (Target::Scene, None) => tr("The scene has no Render Settings: cameras keep the game's setup."),
            (Target::Camera(_), None) => tr("This camera uses the scene settings."),
        };
        let create_label = match self.target {
            Target::Scene => tr("+ Create Scene Settings"),
            Target::Camera(_) => tr("+ Override on This Camera"),
        };

        let mut toolbar = div().flex().flex_wrap().gap_1().px_2().py_1().border_t_1().border_color(rgb(ui::BORDER));
        for (kind, label) in [
            (EntityKind::FogVolume, tr("+ Fog Volume")),
            (EntityKind::ReflectionProbe, tr("+ Reflection Probe")),
            (EntityKind::Decal, tr("+ Decal")),
        ] {
            toolbar = toolbar.child(ui::tool_button(SharedString::from(format!("rs-add-{}", kind.key())), label, false, move |_, _, cx| {
                Session::global(cx).update(cx, |session, cx| session.create_entity(kind, None, cx));
            }));
        }

        // Le probe, con il bake.
        let mut probes = div().flex().flex_col().px_2().pb_2();
        if let Some(state) = &self.state {
            for probe in &state.probes {
                let id = probe.entity;
                let baking = state.last_bake.entity == Some(id) && !state.last_bake.finished;
                probes = probes.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .py(px(2.))
                        .child(div().flex_1().text_sm().child(probe.name.clone()))
                        .child(ui::tool_button(
                            SharedString::from(format!("rs-bake-{id}")),
                            if baking { tr("Baking…") } else { tr("Bake") },
                            baking,
                            {
                                let this = cx.entity();
                                move |_, _, cx| this.update(cx, |this, cx| this.bake(id, cx))
                            },
                        )),
                );
            }
            if let Some(error) = &state.last_bake.error {
                probes = probes.child(div().text_xs().text_color(rgb(ui::ERROR)).child(error.clone()));
            }
        }

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::RenderSettings))
            .when(self.stale, |this| this.child(super::stale_badge()))
            .child(div().bg(rgb(ui::HEADER_BG)).border_b_1().border_color(rgb(ui::BORDER)).child(targets))
            .when(!connected, |this| {
                this.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Loading level…")))
            })
            .when(connected, |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .child(div().flex_1().min_w(px(0.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(hint))
                        .when(entity.is_none(), |this| {
                            this.child(ui::tool_button("rs-create", create_label, false, {
                                let this = cx.entity();
                                move |_, _, cx| this.update(cx, |this, cx| this.create_settings(cx))
                            }))
                        }),
                )
                .child(div().flex_1().min_h(px(0.)).child(self.inspector.clone()))
                .child(toolbar)
                .child(probes)
            })
    }
}
