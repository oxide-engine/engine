//! The material preview: the game renders the images
//! (`oxide.material.preview`), here they are requested at intervals and shown.
//!
//! A request carries the graph (or the instance) as it is in the editor, even
//! unsaved, and the camera orbit; the reply carries the compile status and,
//! if they changed, the mesh image and the grid of node thumbnails. While the
//! view is drawn it keeps requesting; when it is no longer seen it stops,
//! and the game tears the preview down by itself.
//!
//! At rest it asks now and then; while the view is turned or a value is
//! changed the requests follow one another without pauses, so the image
//! follows the mouse.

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

/// Between two requests.
const INTERVAL: Duration = Duration::from_millis(110);
/// The same, during a gesture: just enough not to ask for the same frame twice.
const BUSY_INTERVAL: Duration = Duration::from_millis(8);
/// Thumbnails update less often: they are a big image.
const THUMBNAILS_INTERVAL: Duration = Duration::from_millis(400);
/// After a gesture (orbit, changed value) it asks without pauses for this long.
const BUSY_FOR: Duration = Duration::from_millis(500);
/// If the view has not been drawn for this long it stops asking.
const VISIBLE_FOR: Duration = Duration::from_millis(1500);
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The starting view: degrees and metres.
const YAW: f32 = 35.;
const PITCH: f32 = 20.;
const DISTANCE: f32 = 2.4;

pub const MESHES: [(&str, &str); 4] = [("sphere", "Sphere"), ("cube", "Cube"), ("plane", "Plane"), ("cylinder", "Cylinder")];

/// What to show: the host of the preview says it on every request.
pub struct PreviewSource {
    pub session: String,
    pub graph: Option<String>,
    pub instance: Option<String>,
    /// The outputs of the nodes to make a thumbnail of.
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
    /// Colours only, no light. Does not depend on the viewport view.
    pub unlit: bool,
    pub image: Option<Arc<RenderImage>>,
    pub thumbnails: HashMap<NodeId, Arc<RenderImage>>,
    /// The material status according to the game (shader errors included).
    pub status: Option<MaterialStatus>,
    /// Triangles of the preview mesh, with the subdivision of the material.
    pub triangles: Option<u64>,
    /// `false` if the game is not connected.
    pub connected: bool,
    pub error: Option<String>,
    /// Tells the open previews apart (see [`Owner`]).
    id: u64,
    frame_serial: u64,
    /// The image shown: one decoded late does not replace it.
    shown_serial: u64,
    thumbnails_serial: u64,
    /// The nodes of the thumbnails we have, and when they arrived.
    thumbnails_of: Vec<(NodeId, String)>,
    thumbnails_at: Option<Instant>,
    in_flight: bool,
    last: Option<Instant>,
    last_render: Instant,
    looping: bool,
    /// The current round of requests: a wait from an old round does not count.
    round: u64,
    /// The last gesture, and the one the image has not answered yet.
    touched: Option<Instant>,
    waiting: Option<Instant>,
    /// How long the image took to follow the last gesture.
    pub latency: Option<Duration>,
    /// Images received since the view was opened.
    pub images: u64,
    /// Replaced images, to be dropped from the GPU at the next draw.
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
            triangles: None,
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
    /// Dragging on the preview orbits the camera.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw = (self.yaw - dx * 0.5).rem_euclid(360.);
        self.pitch = (self.pitch + dy * 0.5).clamp(-85., 85.);
        self.touch();
    }

    /// Goes back to the starting view.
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

    /// Something changed: the new image is needed right away.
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

    /// The mesh changed: the old image is no longer valid.
    pub fn set_mesh(&mut self, mesh: &'static str) {
        if self.mesh != mesh {
            self.mesh = mesh;
            self.touch();
        }
    }
}

/// The image, or what is being waited for.
pub fn picture(preview: &Preview, side: f32) -> AnyElement {
    let text = match &preview.image {
        Some(image) => return gpui::img(gpui::ImageSource::Render(image.clone())).size(px(side)).into_any_element(),
        None if preview.error.is_some() => tr("The preview did not answer. Trying again…"),
        None if preview.connected => tr("Rendering…"),
        None => tr("Waiting for the game to start…"),
    };
    div().p_4().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element()
}

/// The estimated cost of the material's pixel shader, under the preview: the
/// number of the viewport's Shader Complexity view, with its colour.
pub fn cost_line(status: Option<&MaterialStatus>) -> Option<AnyElement> {
    let cost = status?.cost?;
    let [r, g, b] = oxide_render::shader_cost::cost_color(cost.fraction).map(|linear| {
        let srgb = if linear <= 0.0031308 { linear * 12.92 } else { 1.055 * linear.powf(1.0 / 2.4) - 0.055 };
        (srgb.clamp(0.0, 1.0) * 255.0).round() as u32
    });
    let title = crate::i18n::trf("Shader cost: {cost}", &[("cost", &format!("{:.0}", cost.total))]);
    let detail = crate::i18n::trf(
        "{instructions} instructions, {samples} texture samples",
        &[
            ("instructions", &format!("{:.0}", cost.instructions)),
            ("samples", &format!("{:.0}", cost.texture_samples)),
        ],
    );
    Some(
        div()
            .id("mat-shader-cost")
            .px_2()
            .pb_1()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(rgb(ui::TEXT_DIM))
            .child(div().flex_none().size(px(10.)).rounded(px(2.)).bg(rgb((r << 16) | (g << 8) | b)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(div().text_color(rgb(ui::TEXT)).child(title))
                    .child(div().truncate().child(detail)),
            )
            .tooltip(ui::tooltip(tr(
                "An estimate counted on the compiled shader: texture samples weigh more than arithmetic, loops count their steps, and lit materials pay the lighting. Use it to compare materials; Visualize > Shader Complexity shows it in the viewport.",
            )))
            .into_any_element(),
    )
}

/// The controls under the image: shape, light and starting view.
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

/// RGBA (from the game) → GPUI image (BGRA).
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

/// Cuts out the cells of the thumbnail grid, one per node.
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

/// The preview that requests images from the game, which has a single
/// studio: the one that is visible, or between two windows the active one.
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

    /// It is visible: the studio passes to it, if another window is not using it.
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

/// To be called on every draw of the view that shows the preview: it drops
/// the replaced images from the GPU and keeps the round of requests alive.
pub fn tick<H: PreviewHost>(host: &mut H, window: &mut Window, cx: &mut Context<H>) {
    let preview = host.preview();
    preview.last_render = Instant::now();
    preview.claim_studio(window);
    for image in preview.stale.drain(..) {
        let _ = window.drop_image(image);
    }
    // After a gesture we do not wait for the next request: a new round starts.
    if !preview.looping || (preview.busy() && !preview.in_flight) {
        preview.looping = true;
        request(host, cx);
    }
}

fn request<H: PreviewHost>(host: &mut H, cx: &mut Context<H>) {
    if host.preview().last_render.elapsed() > VISIBLE_FOR {
        host.preview().looping = false;
        // The game may also have answered late (it was compiling a shader): if
        // the view is still visible, the draw that follows restarts the round.
        cx.notify();
        return;
    }
    // A draw now and then even if nothing changes: it says the view is still visible.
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
        // While the view is turned, the next image is requested right away,
        // without waiting to have decoded this one.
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
                // Decoding and cutting outside the UI thread.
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
                    let mut changed = preview.status.as_ref() != Some(&decoded.reply.status) || preview.triangles != decoded.reply.triangles;
                    preview.status = Some(decoded.reply.status);
                    preview.triangles = decoded.reply.triangles;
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
        // 2×2 grid of 2 px cells: each cell has its own value.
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
            assert!(bytes.chunks(4).all(|pixel| pixel[0] == index as u8 + 1), "cell {index}");
        }
        assert!(split_thumbnails(width, height, &data, 0, 3).is_empty());
        assert!(split_thumbnails(width, 2, &data[..32], 2, 3).is_empty(), "grid shorter than needed");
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
