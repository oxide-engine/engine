//! L'anteprima dei materiali: le immagini le rende il gioco
//! (`oxide.material.preview`), qui si chiedono a intervalli e si mostrano.
//!
//! Una richiesta porta il grafo (o l'istanza) così com'è nell'editor, anche
//! non salvato, e l'orbita della camera; la risposta lo stato di compilazione
//! e, se sono cambiate, l'immagine della mesh e la griglia delle miniature
//! dei nodi. Finché la vista si disegna si richiede; quando non si vede più
//! ci si ferma, e il gioco smonta l'anteprima da sé.
//!
//! Da fermi si chiede ogni tanto; mentre si gira la vista o si cambia un
//! valore le richieste si susseguono senza pause, così l'immagine segue il mouse.

use crate::session::Session;
use crate::i18n::{tr, tr_dyn};
use crate::ui;
use gpui::prelude::*;
use gpui::{AnyElement, Context, RenderImage, SharedString, Window, div, px, rgb};
use oxide_protocol::material::{self as protocol, FrameData, MaterialStatus, PreviewNode, PreviewParams, PreviewReply};
use oxide_render::material_graph::core::NodeId;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Fra due richieste.
const INTERVAL: Duration = Duration::from_millis(110);
/// Lo stesso, mentre si fa un gesto: quanto basta a non chiedere due volte lo stesso frame.
const BUSY_INTERVAL: Duration = Duration::from_millis(8);
/// Le miniature si aggiornano più di rado: sono un'immagine grande.
const THUMBNAILS_INTERVAL: Duration = Duration::from_millis(400);
/// Dopo un gesto (orbita, valore cambiato) si chiede senza pause per questo tempo.
const BUSY_FOR: Duration = Duration::from_millis(500);
/// Se la vista non si disegna da questo tempo non si chiede più.
const VISIBLE_FOR: Duration = Duration::from_millis(1500);
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// La vista di partenza: gradi e metri.
const YAW: f32 = 35.;
const PITCH: f32 = 20.;
const DISTANCE: f32 = 2.4;

pub const MESHES: [(&str, &str); 4] = [("sphere", "Sphere"), ("cube", "Cube"), ("plane", "Plane"), ("cylinder", "Cylinder")];

/// Che cosa mostrare: lo dice chi ospita l'anteprima a ogni richiesta.
pub struct PreviewSource {
    pub session: String,
    pub graph: Option<String>,
    pub instance: Option<String>,
    /// Le uscite dei nodi di cui fare la miniatura.
    pub nodes: Vec<(NodeId, String)>,
}

pub trait PreviewHost: Sized + 'static {
    fn preview(&mut self) -> &mut Preview;
    fn preview_source(&mut self) -> PreviewSource;
}

pub struct Preview {
    pub mesh: &'static str,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub size: u32,
    /// Solo i colori, senza luce. Non dipende dalla vista del viewport.
    pub unlit: bool,
    pub image: Option<Arc<RenderImage>>,
    pub thumbnails: HashMap<NodeId, Arc<RenderImage>>,
    /// Lo stato del materiale secondo il gioco (errori dello shader compresi).
    pub status: Option<MaterialStatus>,
    /// `false` se il gioco non è collegato.
    pub connected: bool,
    pub error: Option<String>,
    /// Distingue le anteprime aperte (vedi [`Owner`]).
    id: u64,
    frame_serial: u64,
    /// L'immagine mostrata: una decodificata in ritardo non la sostituisce.
    shown_serial: u64,
    thumbnails_serial: u64,
    /// I nodi delle miniature che si hanno, e quando sono arrivate.
    thumbnails_of: Vec<(NodeId, String)>,
    thumbnails_at: Option<Instant>,
    in_flight: bool,
    last: Option<Instant>,
    last_render: Instant,
    looping: bool,
    /// Il giro di richieste in corso: un'attesa di un giro vecchio non conta.
    round: u64,
    /// L'ultimo gesto, e quello a cui l'immagine non ha ancora risposto.
    touched: Option<Instant>,
    waiting: Option<Instant>,
    /// Quanto ci ha messo l'immagine a seguire l'ultimo gesto.
    pub latency: Option<Duration>,
    /// Immagini arrivate da quando la vista è aperta.
    pub images: u64,
    /// Immagini sostituite, da togliere dalla GPU al prossimo disegno.
    stale: Vec<Arc<RenderImage>>,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            mesh: "sphere",
            yaw: YAW,
            pitch: PITCH,
            distance: DISTANCE,
            size: 320,
            unlit: false,
            image: None,
            thumbnails: HashMap::new(),
            status: None,
            connected: false,
            error: None,
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            frame_serial: 0,
            shown_serial: 0,
            thumbnails_serial: 0,
            thumbnails_of: Vec::new(),
            thumbnails_at: None,
            in_flight: false,
            last: None,
            last_render: Instant::now(),
            looping: false,
            round: 0,
            touched: None,
            waiting: None,
            latency: None,
            images: 0,
            stale: Vec::new(),
        }
    }
}

impl Preview {
    /// Trascinando sull'anteprima la camera orbita.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw = (self.yaw - dx * 0.5).rem_euclid(360.);
        self.pitch = (self.pitch + dy * 0.5).clamp(-85., 85.);
        self.touch();
    }

    /// Torna alla vista di partenza.
    pub fn reset_view(&mut self) {
        (self.yaw, self.pitch, self.distance) = (YAW, PITCH, DISTANCE);
        self.touch();
    }

    pub fn set_unlit(&mut self, unlit: bool) {
        if self.unlit != unlit {
            self.unlit = unlit;
            self.touch();
        }
    }

    /// Qualcosa è cambiato: l'immagine nuova serve subito.
    pub fn touch(&mut self) {
        let now = Instant::now();
        self.touched = Some(now);
        self.waiting.get_or_insert(now);
    }

    fn busy(&self) -> bool {
        self.touched.is_some_and(|at| at.elapsed() < BUSY_FOR)
    }

    pub fn zoom(&mut self, steps: f32) {
        self.distance = (self.distance * 1.1f32.powf(-steps)).clamp(1.0, 12.);
        self.touch();
    }

    /// La mesh è cambiata: l'immagine vecchia non vale più.
    pub fn set_mesh(&mut self, mesh: &'static str) {
        if self.mesh != mesh {
            self.mesh = mesh;
            self.touch();
        }
    }
}

/// L'immagine, o che cosa si sta aspettando.
pub fn picture(preview: &Preview, side: f32) -> AnyElement {
    let text = match &preview.image {
        Some(image) => return gpui::img(gpui::ImageSource::Render(image.clone())).size(px(side)).into_any_element(),
        None if preview.error.is_some() => tr("The preview did not answer. Trying again…"),
        None if preview.connected => tr("Rendering…"),
        None => tr("Waiting for the game to start…"),
    };
    div().p_4().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element()
}

/// I comandi sotto l'immagine: forma, luce e vista di partenza.
pub fn controls<H: PreviewHost + Render>(host: &mut H, cx: &mut Context<H>) -> impl IntoElement + use<H> {
    let (mesh, unlit) = (host.preview().mesh, host.preview().unlit);
    let mut shapes = div().flex().gap_1();
    for (key, label) in MESHES {
        shapes = shapes.child(ui::tool_button(
            SharedString::from(format!("preview-mesh-{key}")),
            tr_dyn(label),
            mesh == key,
            cx.listener(move |this, _, _, cx| {
                this.preview().set_mesh(key);
                cx.notify();
            }),
        ));
    }
    let light = |id: &'static str, icon: &'static str, label, wanted: bool, cx: &mut Context<H>| {
        ui::icon_button(id, icon, Some(label), unlit == wanted, cx.listener(move |this, _, _, cx| {
            this.preview().set_unlit(wanted);
            cx.notify();
        }))
    };
    let view = div()
        .flex()
        .gap_1()
        .child(light("preview-lit", "lit", tr("Lit"), false, cx))
        .child(light("preview-unlit", "unlit", tr("Unlit"), true, cx))
        .child(div().flex_1())
        .child(ui::icon_button("preview-reset", "restart", Some(tr("Reset View")), false, cx.listener(|this, _, _, cx| {
            this.preview().reset_view();
            cx.notify();
        })));
    div().flex().flex_col().gap_1().child(shapes).child(view)
}

/// RGBA (dal gioco) → immagine di GPUI (BGRA).
fn render_image(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Arc<RenderImage>> {
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(width, height, rgba)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

fn decode(frame: &FrameData) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = protocol::base64::decode(&frame.data)?;
    (bytes.len() == (frame.width * frame.height * 4) as usize).then_some((frame.width, frame.height, bytes))
}

/// Ritaglia le celle della griglia delle miniature, una per nodo.
fn split_thumbnails(width: u32, height: u32, data: &[u8], columns: u32, count: usize) -> Vec<(u32, Vec<u8>)> {
    if columns == 0 || count == 0 {
        return Vec::new();
    }
    let rows = (count as u32).div_ceil(columns);
    let cell = width / columns;
    if cell == 0 || rows * cell > height {
        return Vec::new();
    }
    (0..count as u32)
        .map(|index| {
            let (column, row) = (index % columns, index / columns);
            let mut bytes = Vec::with_capacity((cell * cell * 4) as usize);
            for y in 0..cell {
                let start = (((row * cell + y) * width + column * cell) * 4) as usize;
                bytes.extend_from_slice(&data[start..start + (cell * 4) as usize]);
            }
            (cell, bytes)
        })
        .collect()
}

/// L'anteprima che chiede immagini al gioco, che ha un solo studio: quella che
/// si vede, o fra due finestre quella attiva.
#[derive(Clone, Copy)]
struct Owner {
    preview: u64,
    window: gpui::WindowId,
    seen: Instant,
}

thread_local! {
    static OWNER: std::cell::Cell<Option<Owner>> = const { std::cell::Cell::new(None) };
}

impl Preview {
    fn owns_studio(&self) -> bool {
        OWNER.get().is_some_and(|owner| owner.preview == self.id)
    }

    /// Si vede: lo studio passa a lei, se un'altra finestra non lo sta usando.
    fn claim_studio(&mut self, window: &Window) {
        let here = window.window_handle().window_id();
        let free = OWNER.get().is_none_or(|owner| {
            owner.preview == self.id || owner.window == here || window.is_window_active() || owner.seen.elapsed() > VISIBLE_FOR
        });
        if free {
            if !self.owns_studio() {
                self.touch();
            }
            OWNER.set(Some(Owner { preview: self.id, window: here, seen: Instant::now() }));
        }
    }
}

struct Decoded {
    reply: PreviewReply,
    frame: Option<Arc<RenderImage>>,
    thumbnails: Vec<(u32, Vec<u8>)>,
}

/// Da chiamare a ogni disegno della vista che mostra l'anteprima: toglie
/// dalla GPU le immagini sostituite e tiene vivo il giro delle richieste.
pub fn tick<H: PreviewHost>(host: &mut H, window: &mut Window, cx: &mut Context<H>) {
    let preview = host.preview();
    preview.last_render = Instant::now();
    preview.claim_studio(window);
    for image in preview.stale.drain(..) {
        let _ = window.drop_image(image);
    }
    // Dopo un gesto non si aspetta la prossima richiesta: si comincia un giro nuovo.
    if !preview.looping || (preview.busy() && !preview.in_flight) {
        preview.looping = true;
        request(host, cx);
    }
}

fn request<H: PreviewHost>(host: &mut H, cx: &mut Context<H>) {
    if host.preview().last_render.elapsed() > VISIBLE_FOR {
        host.preview().looping = false;
        // Può anche aver risposto tardi il gioco (compilava uno shader): se la
        // vista si vede ancora, il disegno che segue fa ripartire il giro.
        cx.notify();
        return;
    }
    // Un disegno ogni tanto anche se non cambia nulla: dice che la vista si vede ancora.
    if host.preview().last_render.elapsed() > VISIBLE_FOR / 3 {
        cx.notify();
    }
    let preview = host.preview();
    preview.round += 1;
    let round = preview.round;
    let again = |cx: &mut Context<H>, after: Duration| {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |this, cx| {
                if this.preview().round == round {
                    request(this, cx);
                }
            });
        })
        .detach();
    };
    if host.preview().in_flight {
        return;
    }
    if !host.preview().owns_studio() {
        again(cx, VISIBLE_FOR / 5);
        return;
    }
    let preview = host.preview();
    let interval = if preview.busy() { BUSY_INTERVAL } else { INTERVAL };
    if let Some(wait) = preview.last.and_then(|last| interval.checked_sub(last.elapsed())).filter(|wait| !wait.is_zero()) {
        again(cx, wait);
        return;
    }
    let Some(client) = Session::global(cx).read(cx).client() else {
        let preview = host.preview();
        if preview.connected {
            preview.connected = false;
            preview.status = None;
            cx.notify();
        }
        again(cx, Duration::from_millis(600));
        return;
    };
    let source = host.preview_source();
    let preview = host.preview();
    preview.in_flight = true;
    preview.last = Some(Instant::now());
    let nodes = source.nodes.clone();
    let params = PreviewParams {
        session: source.session,
        graph: source.graph,
        instance: source.instance,
        material: None,
        mesh: preview.mesh.to_owned(),
        size: preview.size,
        yaw: preview.yaw,
        pitch: preview.pitch,
        distance: preview.distance,
        unlit: preview.unlit,
        nodes: source.nodes.iter().map(|(node, pin)| PreviewNode { node: node.0, pin: pin.clone() }).collect(),
        thumbnail_size: 96,
        have_frame: preview.frame_serial,
        have_thumbnails: if preview.thumbnails_of == nodes { preview.thumbnails_serial } else { 0 },
        skip_thumbnails: nodes.is_empty()
            || preview.thumbnails_of == nodes && preview.thumbnails_at.is_some_and(|at| at.elapsed() < THUMBNAILS_INTERVAL),
    };
    let count = nodes.len();
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move {
                let value = client.call(protocol::methods::PREVIEW, Some(serde_json::to_value(&params)?))?;
                Ok::<PreviewReply, anyhow::Error>(serde_json::from_value(value)?)
            })
            .await;
        // Mentre si gira la vista la prossima immagine si chiede subito, senza
        // aspettare di aver decodificato questa.
        let mut chained = false;
        if let Ok(reply) = &result
            && reply.thumbnails.is_none()
        {
            let serial = reply.frame.as_ref().map(|_| reply.frame_serial);
            let _ = this.update(cx, |this, cx| {
                let preview = this.preview();
                chained = preview.busy();
                if let Some(serial) = serial {
                    preview.frame_serial = serial;
                }
                if chained {
                    preview.in_flight = false;
                    request(this, cx);
                }
            });
        }
        let result = cx
            .background_executor()
            .spawn(async move {
                let reply = result?;
                // Decodifica e ritaglio fuori dal thread dell'interfaccia.
                let frame = reply.frame.as_ref().and_then(decode).and_then(|(width, height, data)| render_image(width, height, data));
                let thumbnails = match reply.thumbnails.as_ref().and_then(decode) {
                    Some((width, height, data)) => split_thumbnails(width, height, &data, reply.thumbnail_columns, count),
                    None => Vec::new(),
                };
                Ok::<Decoded, anyhow::Error>(Decoded { reply, frame, thumbnails })
            })
            .await;
        let _ = this.update(cx, |this, cx| {
            let preview = this.preview();
            if !chained {
                preview.in_flight = false;
            }
            match result {
                Ok(decoded) => {
                    preview.connected = true;
                    preview.error = None;
                    let mut changed = preview.status.as_ref() != Some(&decoded.reply.status);
                    preview.status = Some(decoded.reply.status);
                    if let Some(image) = decoded.frame
                        && decoded.reply.frame_serial > preview.shown_serial
                    {
                        preview.shown_serial = decoded.reply.frame_serial;
                        preview.frame_serial = preview.frame_serial.max(decoded.reply.frame_serial);
                        preview.images += 1;
                        preview.latency = preview.waiting.take().map(|at| at.elapsed()).or(preview.latency);
                        preview.stale.extend(preview.image.replace(image));
                        changed = true;
                    }
                    if !decoded.thumbnails.is_empty() {
                        preview.thumbnails_serial = decoded.reply.thumbnails_serial;
                        preview.thumbnails_at = Some(Instant::now());
                        preview.thumbnails_of = nodes.clone();
                        let old: Vec<_> = preview.thumbnails.drain().map(|(_, image)| image).collect();
                        preview.stale.extend(old);
                        for ((node, _), (cell, data)) in nodes.iter().zip(decoded.thumbnails) {
                            if let Some(image) = render_image(cell, cell, data) {
                                preview.thumbnails.insert(*node, image);
                            }
                        }
                        changed = true;
                    } else if count == 0 && !preview.thumbnails.is_empty() {
                        preview.thumbnails_serial = 0;
                        let old: Vec<_> = preview.thumbnails.drain().map(|(_, image)| image).collect();
                        preview.stale.extend(old);
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                }
                Err(error) => {
                    let text = format!("{error:#}");
                    if preview.error.as_deref() != Some(text.as_str()) {
                        preview.error = Some(text);
                        cx.notify();
                    }
                }
            }
            if !chained {
                request(this, cx);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_are_cut_from_the_grid() {
        // Griglia 2×2 di celle da 2 px: ogni cella ha il suo valore.
        let (width, height, cell) = (4u32, 4u32, 2u32);
        let mut data = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let value = (y / cell * 2 + x / cell) as u8 + 1;
                let offset = ((y * width + x) * 4) as usize;
                data[offset..offset + 4].copy_from_slice(&[value, value, value, 255]);
            }
        }
        let cells = split_thumbnails(width, height, &data, 2, 3);
        assert_eq!(cells.len(), 3);
        for (index, (size, bytes)) in cells.iter().enumerate() {
            assert_eq!(*size, 2);
            assert!(bytes.chunks(4).all(|pixel| pixel[0] == index as u8 + 1), "cella {index}");
        }
        assert!(split_thumbnails(width, height, &data, 0, 3).is_empty());
        assert!(split_thumbnails(width, 2, &data[..32], 2, 3).is_empty(), "griglia più corta di quanto serve");
    }

    #[test]
    fn frames_become_bgra_images() {
        let image = render_image(1, 1, vec![10, 20, 30, 255]).unwrap();
        assert_eq!(image.as_bytes(0), Some([30u8, 20, 10, 255].as_slice()));
        assert!(render_image(2, 2, vec![0; 4]).is_none());
        let mut preview = Preview::default();
        preview.orbit(720., -1000.);
        assert!((0.0..360.).contains(&preview.yaw));
        assert_eq!(preview.pitch, -85.);
        assert!(preview.busy());
        preview.zoom(3.);
        preview.reset_view();
        assert_eq!((preview.yaw, preview.pitch, preview.distance), (YAW, PITCH, DISTANCE));
    }
}
