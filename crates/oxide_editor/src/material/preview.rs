//! L'anteprima dei materiali: le immagini le rende il gioco
//! (`oxide.material.preview`), qui si chiedono a intervalli e si mostrano.
//!
//! Una richiesta porta il grafo (o l'istanza) così com'è nell'editor, anche
//! non salvato, e l'orbita della camera; la risposta lo stato di compilazione
//! e, se sono cambiate, l'immagine della mesh e la griglia delle miniature
//! dei nodi. Finché la vista si disegna si richiede; quando non si vede più
//! ci si ferma, e il gioco smonta l'anteprima da sé.

use crate::session::Session;
use gpui::{Context, RenderImage, Window};
use oxide_protocol::material::{self as protocol, FrameData, MaterialStatus, PreviewNode, PreviewParams, PreviewReply};
use oxide_render::material_graph::core::NodeId;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Fra due richieste.
const INTERVAL: Duration = Duration::from_millis(110);
/// Le miniature si aggiornano più di rado: sono un'immagine grande.
const THUMBNAILS_INTERVAL: Duration = Duration::from_millis(400);
/// Se la vista non si disegna da questo tempo non si chiede più.
const VISIBLE_FOR: Duration = Duration::from_millis(1500);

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
    pub image: Option<Arc<RenderImage>>,
    pub thumbnails: HashMap<NodeId, Arc<RenderImage>>,
    /// Lo stato del materiale secondo il gioco (errori dello shader compresi).
    pub status: Option<MaterialStatus>,
    /// `false` se il gioco non è collegato.
    pub connected: bool,
    pub error: Option<String>,
    frame_serial: u64,
    thumbnails_serial: u64,
    /// I nodi delle miniature che si hanno, e quando sono arrivate.
    thumbnails_of: Vec<(NodeId, String)>,
    thumbnails_at: Option<Instant>,
    in_flight: bool,
    last: Option<Instant>,
    last_render: Instant,
    looping: bool,
    /// Immagini sostituite, da togliere dalla GPU al prossimo disegno.
    stale: Vec<Arc<RenderImage>>,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            mesh: "sphere",
            yaw: 35.,
            pitch: 20.,
            distance: 2.4,
            size: 320,
            image: None,
            thumbnails: HashMap::new(),
            status: None,
            connected: false,
            error: None,
            frame_serial: 0,
            thumbnails_serial: 0,
            thumbnails_of: Vec::new(),
            thumbnails_at: None,
            in_flight: false,
            last: None,
            last_render: Instant::now(),
            looping: false,
            stale: Vec::new(),
        }
    }
}

impl Preview {
    /// Trascinando sull'anteprima la camera orbita.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw = (self.yaw - dx * 0.5).rem_euclid(360.);
        self.pitch = (self.pitch + dy * 0.5).clamp(-85., 85.);
    }

    pub fn zoom(&mut self, steps: f32) {
        self.distance = (self.distance * 1.1f32.powf(-steps)).clamp(1.0, 12.);
    }

    /// La mesh è cambiata: l'immagine vecchia non vale più.
    pub fn set_mesh(&mut self, mesh: &'static str) {
        if self.mesh != mesh {
            self.mesh = mesh;
            self.frame_serial = 0;
        }
    }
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

struct Decoded {
    reply: PreviewReply,
    frame: Option<(u32, u32, Vec<u8>)>,
    thumbnails: Vec<(u32, Vec<u8>)>,
}

/// Da chiamare a ogni disegno della vista che mostra l'anteprima: toglie
/// dalla GPU le immagini sostituite e tiene vivo il giro delle richieste.
pub fn tick<H: PreviewHost>(host: &mut H, window: &mut Window, cx: &mut Context<H>) {
    let preview = host.preview();
    preview.last_render = Instant::now();
    for image in preview.stale.drain(..) {
        let _ = window.drop_image(image);
    }
    if !preview.looping {
        preview.looping = true;
        request(host, cx);
    }
}

fn request<H: PreviewHost>(host: &mut H, cx: &mut Context<H>) {
    if host.preview().last_render.elapsed() > VISIBLE_FOR {
        host.preview().looping = false;
        return;
    }
    // Un disegno ogni tanto anche se non cambia nulla: dice che la vista si vede ancora.
    if host.preview().last_render.elapsed() > VISIBLE_FOR / 3 {
        cx.notify();
    }
    let again = |cx: &mut Context<H>, after: Duration| {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |this, cx| request(this, cx));
        })
        .detach();
    };
    if host.preview().in_flight {
        return;
    }
    if let Some(wait) = host.preview().last.and_then(|last| INTERVAL.checked_sub(last.elapsed())) {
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
                let reply: PreviewReply = serde_json::from_value(value)?;
                // Decodifica e ritaglio fuori dal thread dell'interfaccia.
                let frame = reply.frame.as_ref().and_then(decode);
                let thumbnails = match reply.thumbnails.as_ref().and_then(decode) {
                    Some((width, height, data)) => split_thumbnails(width, height, &data, reply.thumbnail_columns, count),
                    None => Vec::new(),
                };
                Ok::<Decoded, anyhow::Error>(Decoded { reply, frame, thumbnails })
            })
            .await;
        let _ = this.update(cx, |this, cx| {
            let preview = this.preview();
            preview.in_flight = false;
            match result {
                Ok(decoded) => {
                    preview.connected = true;
                    preview.error = None;
                    let mut changed = preview.status.as_ref() != Some(&decoded.reply.status);
                    preview.status = Some(decoded.reply.status);
                    if let Some((width, height, data)) = decoded.frame
                        && let Some(image) = render_image(width, height, data)
                    {
                        preview.frame_serial = decoded.reply.frame_serial;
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
            request(this, cx);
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
    }
}
