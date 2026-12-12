//! L'anteprima dell'effetto: la rende il gioco (`oxide.vfx.preview`) e arriva
//! in memoria condivisa. Finché il documento si vede si continua a chiedere;
//! quando non si vede più ci si ferma, e il gioco la smonta da sé.

use super::EffectEditor;
use crate::session::Session;
use gpui::{Context, RenderImage, Window};
use oxide_protocol::vfx::{PreviewParams, PreviewReply, methods};
use oxide_render::effect_model::EffectDef;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Fra due richieste: il gioco risponde comunque una volta per frame.
const INTERVAL: Duration = Duration::from_millis(14);
/// In pausa.
const IDLE_INTERVAL: Duration = Duration::from_millis(60);
const RETRY: Duration = Duration::from_millis(500);
/// Se il documento non si disegna da questo tempo non si chiede più.
const VISIBLE_FOR: Duration = Duration::from_millis(1500);
/// Mentre si trascina un bordo non si rifà l'immagine a ogni pixel.
const RESIZE_INTERVAL: Duration = Duration::from_millis(200);

pub const SPEEDS: [f32; 5] = [0.1, 0.25, 0.5, 1., 2.];
const YAW: f32 = 30.;
const PITCH: f32 = 14.;

pub struct Preview {
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub target: [f32; 3],
    pub paused: bool,
    pub speed: f32,
    pub looping: bool,
    pub floor: bool,
    restart: u32,
    pub image: Option<Arc<RenderImage>>,
    /// Immagini sostituite, da togliere dalla GPU al prossimo disegno.
    stale: Vec<Arc<RenderImage>>,
    pub alive: u32,
    pub time: f32,
    pub connected: bool,
    pub error: Option<String>,
    /// Immagini arrivate da quando il documento è aperto.
    pub images: u64,
    /// Pixel del pannello, e quelli dell'immagine chiesta.
    pub wanted: [u32; 2],
    size: [u32; 2],
    resized: Option<Instant>,
    known: (String, u64),
    last_render: Instant,
    looping_requests: bool,
}

impl Preview {
    pub fn new(model: &EffectDef) -> Self {
        let mut preview = Self {
            yaw: YAW,
            pitch: PITCH,
            distance: 4.,
            target: [0.; 3],
            paused: false,
            speed: 1.,
            looping: true,
            floor: true,
            restart: 0,
            image: None,
            stale: Vec::new(),
            alive: 0,
            time: 0.,
            connected: false,
            error: None,
            images: 0,
            wanted: [0; 2],
            size: [0; 2],
            resized: None,
            known: Default::default(),
            last_render: Instant::now(),
            looping_requests: false,
        };
        preview.reset_view(model);
        preview
    }

    /// L'effetto intero nell'immagine.
    pub fn reset_view(&mut self, model: &EffectDef) {
        let (center, radius) = model.bounds();
        (self.yaw, self.pitch) = (YAW, PITCH);
        self.target = center;
        self.distance = (radius * 2.9).clamp(0.6, 120.);
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw = (self.yaw - dx * 0.4).rem_euclid(360.);
        self.pitch = (self.pitch + dy * 0.4).clamp(-85., 85.);
    }

    /// Sposta il punto guardato seguendo il mouse.
    pub fn pan(&mut self, dx: f32, dy: f32) {
        let (yaw, pitch) = (self.yaw.to_radians(), self.pitch.to_radians());
        // The camera sits at (cos yaw, -sin yaw) around the point (`studio::orbit`).
        let right = [-yaw.sin(), -yaw.cos(), 0.];
        let up = [-yaw.cos() * pitch.sin(), yaw.sin() * pitch.sin(), pitch.cos()];
        // 40 gradi di campo su tutta l'altezza dell'immagine.
        let scale = 0.73 * self.distance / (self.size[1].max(200) as f32);
        for axis in 0..3 {
            self.target[axis] += (up[axis] * dy - right[axis] * dx) * scale;
        }
    }

    pub fn zoom(&mut self, steps: f32) {
        self.distance = (self.distance * 1.1f32.powf(-steps)).clamp(0.1, 300.);
    }

    pub fn restart(&mut self) {
        self.restart = self.restart.wrapping_add(1);
    }
}

/// Da chiamare a ogni disegno del documento.
pub fn tick(editor: &mut EffectEditor, window: &mut Window, cx: &mut Context<EffectEditor>) {
    let preview = &mut editor.preview;
    preview.last_render = Instant::now();
    for image in preview.stale.drain(..) {
        let _ = window.drop_image(image);
    }
    if preview.looping_requests {
        return;
    }
    preview.looping_requests = true;
    cx.spawn(async move |this, cx| {
        loop {
            let Ok(step) = this.update(cx, next) else { return };
            let wait = match step {
                Step::Stop => return,
                Step::Wait(wait) => wait,
                Step::Ask(client, params, known) => {
                    let asked = Instant::now();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let reply: PreviewReply = serde_json::from_value(client.call(methods::PREVIEW, Some(serde_json::to_value(&params)?))?)?;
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
                    let Ok(interval) = this.update(cx, |editor, cx| receive(editor, result, cx)) else { return };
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
    Ask(Arc<crate::brp::BrpClient>, PreviewParams, (String, u64)),
}

fn next(editor: &mut EffectEditor, cx: &mut Context<EffectEditor>) -> Step {
    let shown = crate::workspace::Workspace::global(cx).read(cx).shows_asset(&editor.doc.path);
    let effect = editor.doc.model().to_ron();
    let session = editor.doc.path.clone();
    let preview = &mut editor.preview;
    // Passati a un'altra scheda ci si ferma: si riparte al prossimo disegno.
    if !shown || preview.last_render.elapsed() > VISIBLE_FOR {
        preview.looping_requests = false;
        // Può essere stata una risposta lenta: se si vede ancora, si riparte.
        if shown {
            cx.notify();
        }
        return Step::Stop;
    }
    // Un disegno ogni tanto anche in pausa: dice che il documento si vede ancora.
    if preview.last_render.elapsed() > VISIBLE_FOR / 3 {
        cx.notify();
    }
    let Some(client) = Session::global(cx).read(cx).client() else {
        if preview.connected {
            preview.connected = false;
            cx.notify();
        }
        return Step::Wait(RETRY);
    };
    if preview.wanted[0] == 0 {
        return Step::Wait(INTERVAL);
    }
    if preview.size != preview.wanted && preview.resized.is_none_or(|at| at.elapsed() > RESIZE_INTERVAL) {
        preview.size = preview.wanted;
        preview.resized = Some(Instant::now());
    }
    let params = PreviewParams {
        session,
        effect,
        size: preview.size,
        yaw: preview.yaw,
        pitch: preview.pitch,
        distance: preview.distance,
        target: preview.target,
        paused: preview.paused,
        speed: preview.speed,
        looping: preview.looping,
        floor: preview.floor,
        restart: preview.restart,
    };
    Step::Ask(client, params, preview.known.clone())
}

/// Quanto aspettare prima della prossima richiesta.
fn receive(editor: &mut EffectEditor, result: anyhow::Result<(PreviewReply, Option<Arc<RenderImage>>)>, cx: &mut Context<EffectEditor>) -> Duration {
    let preview = &mut editor.preview;
    match result {
        Ok((reply, image)) => {
            let changed = image.is_some() || !preview.connected || preview.error.is_some() || preview.alive != reply.alive;
            preview.connected = true;
            preview.error = None;
            (preview.alive, preview.time) = (reply.alive, reply.time);
            if let Some(image) = image {
                preview.known = (reply.shared, reply.frame);
                preview.images += 1;
                preview.stale.extend(preview.image.replace(image));
            }
            if changed {
                cx.notify();
            }
            if preview.paused { IDLE_INTERVAL } else { INTERVAL }
        }
        Err(error) => {
            let text = format!("{error:#}");
            if preview.error.as_deref() != Some(text.as_str()) {
                preview.error = Some(text);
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
    fn the_view_frames_the_effect() {
        use oxide_render::material_graph::core::Value;
        let mut small = EffectDef::default();
        small.set("velocity.speed", &Value::Vec2([0.5; 2]));
        small.set("lifetime", &Value::Vec2([0.5; 2]));
        let mut large = EffectDef::default();
        large.set("velocity.speed", &Value::Vec2([20.; 2]));
        let mut preview = Preview::new(&small);
        let near = preview.distance;
        preview.reset_view(&large);
        assert!(preview.distance > near * 5.);
        preview.orbit(800., 900.);
        assert!((0.0..360.).contains(&preview.yaw) && preview.pitch == 85.);
        // From the horizon, dragging down raises the point looked at.
        (preview.yaw, preview.pitch) = (0., 0.);
        let before = preview.target;
        preview.pan(0., 10.);
        assert!(preview.target[2] > before[2] && preview.target[1] == before[1]);
    }
}
