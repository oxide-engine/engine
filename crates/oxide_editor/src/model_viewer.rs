//! Il visualizzatore dei glTF nel documento dell'asset: il gioco rende il
//! modello da solo (`oxide.model.preview`) e l'immagine arriva in memoria
//! condivisa. Trascinare col sinistro gira intorno al modello, col destro (o
//! col centrale, o con Shift) lo sposta, la rotella avvicina; un doppio click
//! torna alla vista di partenza.
//!
//! Finché il documento si vede si chiede a intervalli; quando non si vede più
//! ci si ferma, e il gioco smonta lo studio da sé.

use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, CursorStyle, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels, Point, RenderImage, ScrollEvent, SharedString,
    Window, canvas, div, img, px, rgb,
};
use oxide_protocol::thumbnail::{ModelPreviewParams, ModelPreviewReply, methods};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Fra due richieste mentre la vista cambia, e da ferma.
const BUSY_INTERVAL: Duration = Duration::from_millis(14);
const INTERVAL: Duration = Duration::from_millis(120);
/// Dopo un gesto si chiede senza pause per questo tempo.
const BUSY_FOR: Duration = Duration::from_millis(600);
const RETRY: Duration = Duration::from_millis(500);
/// Se il documento non si disegna da questo tempo non si chiede più.
const VISIBLE_FOR: Duration = Duration::from_millis(1500);
/// Mentre si trascina un bordo non si rifà l'immagine a ogni pixel.
const RESIZE_INTERVAL: Duration = Duration::from_millis(200);
const YAW: f32 = 35.;
const PITCH: f32 = 20.;
/// Il campo visivo verticale dello studio, in gradi (come nel gioco).
const FOV: f32 = 30.;

#[derive(Clone, Copy)]
enum Drag {
    Orbit(Point<Pixels>),
    Pan(Point<Pixels>),
}

pub struct ModelViewer {
    path: String,
    pub yaw: f32,
    pub pitch: f32,
    /// Multiplo della distanza che inquadra tutto il modello.
    pub zoom: f32,
    /// Spostamento del punto guardato, in raggi del modello.
    pub pan: [f32; 3],
    pub floor: bool,
    reload: u32,
    image: Option<Arc<RenderImage>>,
    /// Immagini sostituite, da togliere dalla GPU al prossimo disegno.
    stale: Vec<Arc<RenderImage>>,
    pub info: ModelPreviewReply,
    connected: bool,
    error: Option<String>,
    /// Pixel del pannello, e quelli dell'immagine chiesta.
    wanted: [u32; 2],
    size: [u32; 2],
    resized: Option<Instant>,
    known: (String, u64),
    last_render: Instant,
    busy_until: Instant,
    asking: bool,
    drag: Option<Drag>,
}

/// Chi ospita il visualizzatore (il pannello Preview del documento).
pub trait ModelViewerHost: Sized + 'static {
    fn viewer(&mut self) -> &mut ModelViewer;
}

impl ModelViewer {
    pub fn new(path: String) -> Self {
        Self {
            path,
            yaw: YAW,
            pitch: PITCH,
            zoom: 1.,
            pan: [0.; 3],
            floor: true,
            reload: 0,
            image: None,
            stale: Vec::new(),
            info: ModelPreviewReply::default(),
            connected: false,
            error: None,
            wanted: [0; 2],
            size: [0; 2],
            resized: None,
            known: Default::default(),
            last_render: Instant::now(),
            busy_until: Instant::now(),
            asking: false,
            drag: None,
        }
    }

    pub fn reset_view(&mut self) {
        (self.yaw, self.pitch, self.zoom, self.pan) = (YAW, PITCH, 1., [0.; 3]);
        self.touch();
    }

    /// Ricarica il modello (dopo un reimport).
    pub fn reload(&mut self) {
        self.reload += 1;
        self.touch();
    }

    fn touch(&mut self) {
        self.busy_until = Instant::now() + BUSY_FOR;
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw = (self.yaw - dx * 0.4).rem_euclid(360.);
        self.pitch = (self.pitch + dy * 0.4).clamp(-89., 89.);
        self.touch();
    }

    /// Sposta il punto guardato seguendo il mouse.
    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        let (yaw, pitch) = (self.yaw.to_radians(), self.pitch.to_radians());
        // The camera sits at (cos yaw, -sin yaw) around the point (`studio::orbit`).
        let right = [-yaw.sin(), -yaw.cos(), 0.];
        let up = [-yaw.cos() * pitch.sin(), yaw.sin() * pitch.sin(), pitch.cos()];
        // Raggi per pixel alla distanza della camera (vedi `studio::fit_distance` nel gioco).
        let half = (FOV * 0.5).to_radians();
        let scale = 2. * half.tan() * (1.04 / half.sin()) * self.zoom / (self.size[1].max(200) as f32);
        for axis in 0..3 {
            self.pan[axis] += (up[axis] * dy - right[axis] * dx) * scale;
        }
        self.touch();
    }

    pub fn zoom_by(&mut self, steps: f32) {
        self.zoom = (self.zoom * 1.12f32.powf(-steps)).clamp(0.05, 20.);
        self.touch();
    }
}

/// Il visualizzatore, grande quanto il pannello.
pub fn view<T: ModelViewerHost>(host: &mut T, window: &mut Window, cx: &mut Context<T>) -> AnyElement {
    tick(host, window, cx);
    let viewer = host.viewer();
    let picture: AnyElement = match &viewer.image {
        Some(image) => img(image.clone()).size_full().object_fit(ObjectFit::Contain).when(!viewer.connected, |i| i.opacity(0.4)).into_any_element(),
        None => {
            let text = match &viewer.error {
                Some(error) => SharedString::from(error.clone()),
                None if Session::global(cx).read(cx).client().is_none() => tr("The preview appears as soon as the game is ready"),
                None => tr("Loading the model…"),
            };
            div().size_full().flex().items_center().justify_center().p_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element()
        }
    };
    let info = &viewer.info;
    let facts = (info.radius > 0.).then(|| {
        let [x, y, z] = info.size;
        let size = format!("{} × {} × {} m", meters(x), meters(y), meters(z));
        let counts = trf(
            "{meshes} meshes · {triangles} triangles · {materials} materials",
            &[("meshes", &info.meshes), ("triangles", &thousands(info.triangles)), ("materials", &info.materials)],
        );
        div()
            .absolute()
            .left(px(8.))
            .bottom(px(6.))
            .flex()
            .flex_col()
            .text_xs()
            .text_color(rgb(ui::TEXT_DIM))
            .child(size)
            .child(counts)
    });
    let floor = viewer.floor;
    let me = cx.entity().downgrade();
    let toolbar = div()
        .absolute()
        .top(px(6.))
        .left(px(6.))
        .flex()
        .gap_1()
        .child(
            ui::icon_button("model-floor", "snap-grid", Some(tr("Floor")), floor, cx.listener(|this: &mut T, _, _, cx| {
                let viewer = this.viewer();
                viewer.floor = !viewer.floor;
                viewer.touch();
                cx.notify();
            }))
            .tooltip(ui::tooltip(tr("Show the floor under the model"))),
        )
        .child(
            ui::tool_button("model-reset", tr("Reset View"), false, cx.listener(|this: &mut T, _, _, cx| {
                this.viewer().reset_view();
                cx.notify();
            }))
            .tooltip(ui::tooltip(tr("Frame the whole model"))),
        );
    div()
        .id("model-viewer")
        .size_full()
        .relative()
        .overflow_hidden()
        .bg(rgb(0x202125))
        .cursor(if viewer.drag.is_some() { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
        .child(
            // Quanti pixel fisici ha il pannello: l'immagine si rende così.
            canvas(
                move |bounds, window, cx| {
                    let scale = window.scale_factor();
                    let side = |length: Pixels| ((f32::from(length) * scale / 8.).floor() as u32 * 8).max(64);
                    let wanted = [side(bounds.size.width), side(bounds.size.height)];
                    let _ = me.update(cx, |this, _| this.viewer().wanted = wanted);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .child(picture)
        .children(facts)
        .child(toolbar)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this: &mut T, event: &MouseDownEvent, _, cx| {
                let viewer = this.viewer();
                if event.click_count >= 2 {
                    viewer.reset_view();
                    cx.notify();
                    return;
                }
                viewer.drag = Some(if event.modifiers.shift { Drag::Pan(event.position) } else { Drag::Orbit(event.position) });
            }),
        )
        .on_mouse_down(MouseButton::Right, cx.listener(|this: &mut T, event: &MouseDownEvent, _, _| this.viewer().drag = Some(Drag::Pan(event.position))))
        .on_mouse_down(MouseButton::Middle, cx.listener(|this: &mut T, event: &MouseDownEvent, _, _| this.viewer().drag = Some(Drag::Pan(event.position))))
        .on_mouse_move(cx.listener(|this: &mut T, event: &MouseMoveEvent, _, cx| {
            let viewer = this.viewer();
            let Some(drag) = viewer.drag else { return };
            if event.pressed_button.is_none() {
                viewer.drag = None;
                cx.notify();
                return;
            }
            let (from, orbit) = match drag {
                Drag::Orbit(from) => (from, true),
                Drag::Pan(from) => (from, false),
            };
            let (dx, dy) = (f32::from(event.position.x - from.x), f32::from(event.position.y - from.y));
            if orbit {
                viewer.orbit(dx, dy);
                viewer.drag = Some(Drag::Orbit(event.position));
            } else {
                viewer.pan_by(dx, dy);
                viewer.drag = Some(Drag::Pan(event.position));
            }
            cx.notify();
        }))
        .on_mouse_up(MouseButton::Left, cx.listener(|this: &mut T, _, _, cx| {
            this.viewer().drag = None;
            cx.notify();
        }))
        .on_mouse_up(MouseButton::Right, cx.listener(|this: &mut T, _, _, _| this.viewer().drag = None))
        .on_mouse_up(MouseButton::Middle, cx.listener(|this: &mut T, _, _, _| this.viewer().drag = None))
        .on_scroll(cx.listener(|this: &mut T, event: &ScrollEvent, _, cx| {
            this.viewer().zoom_by(f32::from(event.delta.pixel_delta(px(20.)).y) / 40.);
            cx.notify();
        }))
        .into_any_element()
}

/// Metri leggibili: tre cifre significative.
fn meters(value: f32) -> String {
    let value = value.abs();
    if value >= 100. {
        format!("{value:.0}")
    } else if value >= 10. {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    }
}

/// `1234567` → `1,234,567`.
fn thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A ogni disegno: via le immagini vecchie e, se non c'è già, il giro delle richieste.
fn tick<T: ModelViewerHost>(host: &mut T, window: &mut Window, cx: &mut Context<T>) {
    let viewer = host.viewer();
    viewer.last_render = Instant::now();
    for image in viewer.stale.drain(..) {
        let _ = window.drop_image(image);
    }
    if viewer.asking {
        return;
    }
    viewer.asking = true;
    cx.spawn(async move |this, cx| {
        loop {
            let Ok(step) = this.update(cx, |host: &mut T, cx| next(host, cx)) else { return };
            let wait = match step {
                Step::Stop => return,
                Step::Wait(wait) => wait,
                Step::Ask(client, params, known) => {
                    let asked = Instant::now();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let reply: ModelPreviewReply = serde_json::from_value(client.call(methods::MODEL_PREVIEW, Some(serde_json::to_value(&params)?))?)?;
                            // Si copia solo un'immagine nuova; una che si sta riscrivendo si salta.
                            let image = if !reply.shared.is_empty() && known != (reply.shared.clone(), reply.frame) {
                                oxide_protocol::shared_image::read(&reply.shared).ok().flatten().and_then(|shared| {
                                    let pixels = image::RgbaImage::from_raw(shared.width, shared.height, shared.data)?;
                                    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
                                })
                            } else {
                                None
                            };
                            Ok::<_, anyhow::Error>((reply, image))
                        })
                        .await;
                    let Ok(interval) = this.update(cx, |host: &mut T, cx| receive(host.viewer(), result, cx)) else { return };
                    interval.saturating_sub(asked.elapsed())
                }
            };
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
        }
    })
    .detach();
}

enum Step {
    Stop,
    Wait(Duration),
    Ask(Arc<crate::brp::BrpClient>, ModelPreviewParams, (String, u64)),
}

fn next<T: ModelViewerHost>(host: &mut T, cx: &mut Context<T>) -> Step {
    let path = host.viewer().path.clone();
    let shown = crate::workspace::Workspace::global(cx).read(cx).shows_asset(&path);
    let viewer = host.viewer();
    // Passati a un'altra scheda ci si ferma: si riparte al prossimo disegno.
    if !shown || viewer.last_render.elapsed() > VISIBLE_FOR {
        viewer.asking = false;
        if shown {
            cx.notify();
        }
        return Step::Stop;
    }
    // Un disegno ogni tanto: dice che il documento si vede ancora.
    if viewer.last_render.elapsed() > VISIBLE_FOR / 3 {
        cx.notify();
    }
    let Some(client) = Session::global(cx).read(cx).client() else {
        if viewer.connected {
            viewer.connected = false;
            cx.notify();
        }
        return Step::Wait(RETRY);
    };
    if viewer.wanted[0] == 0 {
        return Step::Wait(INTERVAL);
    }
    if viewer.size != viewer.wanted && viewer.resized.is_none_or(|at| at.elapsed() > RESIZE_INTERVAL) {
        viewer.size = viewer.wanted;
        viewer.resized = Some(Instant::now());
        viewer.touch();
    }
    let params = ModelPreviewParams {
        session: viewer.path.clone(),
        path: viewer.path.clone(),
        size: viewer.size,
        yaw: viewer.yaw,
        pitch: viewer.pitch,
        zoom: viewer.zoom,
        pan: viewer.pan,
        floor: viewer.floor,
        reload: viewer.reload,
    };
    Step::Ask(client, params, viewer.known.clone())
}

/// Quanto aspettare prima della prossima richiesta.
fn receive<T: ModelViewerHost>(viewer: &mut ModelViewer, result: anyhow::Result<(ModelPreviewReply, Option<Arc<RenderImage>>)>, cx: &mut Context<T>) -> Duration {
    match result {
        Ok((reply, image)) => {
            let changed = image.is_some() || !viewer.connected || viewer.error != reply.error || viewer.info.radius != reply.radius;
            viewer.connected = true;
            viewer.error = reply.error.clone();
            if let Some(image) = image {
                viewer.known = (reply.shared.clone(), reply.frame);
                viewer.stale.extend(viewer.image.replace(image));
            }
            viewer.info = reply;
            if changed {
                cx.notify();
            }
            if Instant::now() < viewer.busy_until || viewer.info.loading { BUSY_INTERVAL } else { INTERVAL }
        }
        Err(error) => {
            let text = format!("{error:#}");
            if viewer.error.as_deref() != Some(text.as_str()) {
                viewer.error = Some(text);
                cx.notify();
            }
            RETRY
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(12), "12");
        assert_eq!(meters(0.456), "0.46");
        assert_eq!(meters(12.34), "12.3");
        assert_eq!(meters(250.), "250");
    }

    #[test]
    fn the_view_moves_and_comes_back() {
        let mut viewer = ModelViewer::new("a.glb".into());
        viewer.size = [800, 600];
        viewer.orbit(100., 1000.);
        assert_eq!(viewer.pitch, 89.);
        viewer.zoom_by(3.);
        assert!(viewer.zoom < 1.);
        // From the horizon, dragging down raises the point looked at.
        (viewer.yaw, viewer.pitch) = (0., 0.);
        viewer.pan_by(0., 10.);
        assert!(viewer.pan[2] > 0. && viewer.pan[1] == 0.);
        viewer.reset_view();
        assert_eq!((viewer.yaw, viewer.pitch, viewer.zoom, viewer.pan), (YAW, PITCH, 1., [0.; 3]));
    }
}
