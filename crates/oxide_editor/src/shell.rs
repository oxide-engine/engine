//! La finestra dell'editor: barra laterale con le entità e viewport di gioco.

use crate::brp::{BrpClient, EntityRow};
use crate::game_process::{GameProcess, default_game_executable};
use crate::viewport::ViewportSync;
use anyhow::{Context as _, Result};
use gpui::{Context, SharedString, Window, canvas, div, prelude::*, px, rgb};
use oxide_protocol::PROTOCOL_VERSION;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::Arc;
use std::time::Duration;

const NUDGE_STEP: f64 = 0.5;

struct Session {
    client: Arc<BrpClient>,
    viewport: ViewportSync,
    _game: GameProcess,
}

pub struct EditorShell {
    session: Option<Session>,
    status: SharedString,
    entities: Vec<EntityRow>,
    selected: Option<u64>,
}

impl EditorShell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut shell = Self {
            session: None,
            status: "Avvio del gioco…".into(),
            entities: Vec::new(),
            selected: None,
        };
        match start_session(window) {
            Ok(session) => {
                shell.session = Some(session);
                shell.connect(cx);
            }
            Err(err) => shell.status = format!("Errore: {err:#}").into(),
        }
        shell
    }

    fn client(&self) -> Option<Arc<BrpClient>> {
        self.session.as_ref().map(|session| session.client.clone())
    }

    /// Aspetta che il gioco risponda, controlla la versione del protocollo e
    /// carica le entità.
    fn connect(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client() else { return };
        cx.spawn(async move |this, cx| {
            let hello = loop {
                let client = client.clone();
                let attempt = cx.background_executor().spawn(async move { client.hello() }).await;
                match attempt {
                    Ok(hello) => break hello,
                    Err(_) => cx.background_executor().timer(Duration::from_millis(250)).await,
                }
            };
            this.update(cx, |this, cx| {
                if hello.protocol_version == PROTOCOL_VERSION {
                    this.status = "Connesso".into();
                    this.refresh(cx);
                } else {
                    this.status = format!(
                        "Protocollo incompatibile: editor {PROTOCOL_VERSION}, gioco {}",
                        hello.protocol_version
                    )
                    .into();
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.list_entities() }).await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(entities) => {
                        this.entities = entities;
                        this.status = "Connesso".into();
                    }
                    Err(err) => this.status = format!("Errore: {err:#}").into(),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn nudge_selected(&mut self, delta: f64, cx: &mut Context<Self>) {
        let Some(client) = self.client() else { return };
        let Some(row) = self.entities.iter().find(|row| Some(row.id) == self.selected) else {
            return;
        };
        let (entity, x) = (row.id, row.translation[0] + delta);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.set_translation_x(entity, x) })
                .await;
            this.update(cx, |this, cx| match result {
                Ok(()) => this.refresh(cx),
                Err(err) => {
                    this.status = format!("Errore: {err:#}").into();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn button(
        &self,
        id: &'static str,
        label: &'static str,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(0x3a3d46))
            .hover(|style| style.bg(rgb(0x4a4e5a)))
            .cursor_pointer()
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
    }
}

fn start_session(window: &Window) -> Result<Session> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|err| anyhow::anyhow!("handle della finestra non disponibile: {err}"))?;
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        anyhow::bail!("l'editor gira solo su Windows");
    };
    let executable = default_game_executable()?;
    let game = GameProcess::spawn(&executable, win32.hwnd.get()).context("avvio del gioco")?;
    let client = Arc::new(BrpClient::new(game.brp_port));
    Ok(Session {
        viewport: ViewportSync::new(client.clone()),
        client,
        _game: game,
    })
}

impl Render for EditorShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.entities.iter().map(|row| {
            let id = row.id;
            let selected = self.selected == Some(id);
            let [x, y, z] = row.translation;
            div()
                .id(("entity", id))
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .when(selected, |style| style.bg(rgb(0x2f5fa8)))
                .when(!selected, |style| style.hover(|style| style.bg(rgb(0x2c2e36))))
                .child(row.name.clone())
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x9a9ca8))
                        .child(format!("{x:.2}  {y:.2}  {z:.2}")),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(id);
                    cx.notify();
                }))
        });
        let rows: Vec<_> = rows.collect();

        let sidebar = div()
            .w(px(260.))
            .h_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(rgb(0x1f2026))
            .child(div().text_color(rgb(0x9a9ca8)).child(self.status.clone()))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(self.button("refresh", "Aggiorna", cx, |this, cx| this.refresh(cx)))
                    .child(self.button("nudge-minus", "X −", cx, |this, cx| {
                        this.nudge_selected(-NUDGE_STEP, cx)
                    }))
                    .child(self.button("nudge-plus", "X +", cx, |this, cx| {
                        this.nudge_selected(NUDGE_STEP, cx)
                    })),
            )
            .child(div().flex().flex_col().gap_1().children(rows));

        let viewport = self.session.as_ref().map(|session| session.viewport.clone());
        let viewport_panel = div().flex_1().h_full().bg(rgb(0x101014)).child(
            canvas(
                move |bounds, window, _cx| {
                    if let Some(viewport) = &viewport {
                        viewport.update(bounds, window.scale_factor());
                    }
                },
                |_, _, _, _| {},
            )
            .size_full(),
        );

        div()
            .size_full()
            .flex()
            .bg(rgb(0x17181c))
            .text_color(rgb(0xe2e3e8))
            .text_sm()
            .child(sidebar)
            .child(viewport_panel)
    }
}
