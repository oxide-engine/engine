//! Surface cache, main world side (ch. 03): desired resolution of
//! each card, allocation in the atlas and capture with orthographic cameras.
//!
//! Capture: each card is drawn with an orthographic camera along its axis,
//! which sees only the entity of the card. To isolate it, the entity gets for one frame
//! one extra `RenderLayers`, that of the capture camera. Lights stay on
//! layer 0, so the capture cameras do not compute shadows. The deferred G-buffer
//! of the camera is then copied into the atlas (`surface_cache_gpu`): so the
//! capture uses Bevy's materials (textures, emissive, normal map) without
//! shaders of its own.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bevy::asset::{RenderAssetUsages, UntypedAssetId};
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, ImageRenderTarget, RenderTarget, ScalingMode};
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::image::Image;
use bevy::light::NotShadowCaster;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::RenderApp;

use super::core::atlas::{self, AtlasRect, PageAllocator};
use super::core::cards::Card;
use super::core::views::{CardBox, CardPlace, SharedView};
use super::facet_fallback::FacetFallbackMeshes;
use super::sdf::{MeshSdfLibrary, SdfSceneSnapshot};
use super::settings::Patina;
use crate::facet::FacetMesh3d;
use crate::material_graph::GraphMaterialAsset;
use crate::materials::CustomMaterial;

/// Side of the atlas in texels: 16 × 16 pages of 128.
pub const ATLAS_SIZE: u32 = 2048;
/// Capture cameras: each one costs a whole view of CPU while it is on.
pub const CAPTURE_CAMERAS: usize = 16;
/// Cameras used while a card that counts has no capture yet, or has one to redo
/// (see [`capture_budget`]): a capture takes three frames, so with three one is
/// drawn in every frame.
const CAPTURE_CAMERAS_URGENT: usize = 3;
/// A card without a capture cannot wait when it wants at least this many texels:
/// it is large or near, and the light it gives is seen to be missing.
const URGENT_RESOLUTION: u32 = 32;
/// Up to this speed the camera counts as still, in m/s.
const STILL_SPEED: f32 = 0.5;
/// How long the objects of a material wait when it could not be drawn, because its shader
/// still compiles or its textures still load: first this long, then twice as long each
/// time.
const RETRY_AFTER: Duration = Duration::from_millis(100);
/// The longest of these waits.
const RETRY_AT_MOST: Duration = Duration::from_secs(1);
/// Pending cards beyond which all the cameras are used, while fewer than
/// `OPENING_CARDS` are captured: when a scene opens the indirect light is
/// missing until the cards are captured.
const CAPTURE_BACKLOG: usize = 64;
/// Captured cards below which a level counts as still opening.
const OPENING_CARDS: usize = 512;
/// Frames between two periodic recaptures, when no card needs one right away.
const REFRESH_INTERVAL: u64 = 8;
/// An edited material is drawn as it was while its new textures load: its cards are
/// captured right away, and again after these times.
const RECAPTURE_AFTER: [Duration; 2] = [Duration::from_millis(1500), Duration::from_secs(6)];
/// First render layer of the capture cameras, far from every layer someone looks
/// at. They were 24 to 39, and 31 is the layer of the editor's gizmos, which the
/// editor camera draws: whenever the camera of that layer photographed a tree, its
/// hidden coarse copy flashed in the viewport.
pub(crate) const CAPTURE_LAYER_BASE: usize = 128;

/// Marks the internal entities of Patina (capture cameras): the editor does not
/// show them and scenes do not save them.
#[derive(Component, Default, Clone, Copy)]
pub struct PatinaInternal;

/// Temporary fallback-mesh child spawned while capturing surface-cache cards of
/// a [`FacetMesh3d`] entity, so capture cameras draw the fallback mesh through
/// Bevy's deferred prepass instead of allocating Facet view buffers per capture
/// camera.
#[derive(Component, Default, Clone, Copy)]
pub(super) struct PatinaCardProxy;

/// A capture camera and the work it is doing in this frame.
#[derive(Component, Clone, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct CardCaptureCamera {
    pub index: usize,
    pub job: Option<CaptureJob>,
}

/// A card taken from a view.
#[derive(Clone, Copy, Debug)]
pub struct CapturedCard {
    pub card: u32,
    /// Where it goes in the atlas, and where it is in the picture.
    pub rect: AtlasRect,
    pub place: CardPlace,
}

#[derive(Clone, Debug)]
pub struct CaptureJob {
    pub entity: Entity,
    /// All the cards that look in this direction and fit in the picture ([`SharedView`]).
    pub cards: Vec<CapturedCard>,
    /// Axes of the cards in the world (x, y, normal), normalized.
    pub axes: [Vec3; 3],
    /// How deep the view is, in metres.
    pub depth: f32,
    /// The first frames prepare (render layer, visibility and render phases
    /// of the camera); the copy into the atlas happens when `ready` becomes true.
    pub ready: bool,
    /// Frames since the start: past the copy, they are those the report takes.
    pub waited: u8,
}

/// Frames to wait before the copy: Bevy's render phases update
/// one frame late with respect to visibility.
const CAPTURE_WAIT_FRAMES: u8 = 2;
/// Frames after the copy without a report, beyond which the capture counts as failed (the
/// report comes one or two frames later).
const REPORT_WAIT_FRAMES: u8 = 8;

/// What became of the captures, by camera: whether the picture was in the atlas (true) or
/// something in it could not be drawn yet, and the atlas was left alone (false). Written by
/// the render world, that alone knows, and read by [`update_surface_cache`].
#[derive(Resource, Clone, Default)]
pub struct CaptureReports(Arc<Mutex<HashMap<usize, bool>>>);

impl CaptureReports {
    pub fn write(&self, camera: usize, drawn: bool) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(camera, drawn);
    }

    fn take(&self, camera: usize) -> Option<bool> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&camera)
    }
}

/// A view being put together: the cards that will be taken from it.
struct Shot {
    entity: Entity,
    axes: [Vec3; 3],
    view: SharedView,
    /// The box of every card of the entity that looks in this direction.
    boxes: HashMap<u32, CardBox>,
    others: Vec<CardBox>,
    cards: Vec<(u32, AtlasRect)>,
}

impl Shot {
    fn new(entity: Entity, card: u32, rect: AtlasRect, cards: &[(Card, CardState)], world_from_local: &Mat4) -> Self {
        let direction = cards[card as usize].0.direction;
        let (axes, _) = world_axes(&cards[card as usize].0, world_from_local);
        let boxes: HashMap<u32, CardBox> = cards
            .iter()
            .enumerate()
            .filter(|(_, (other, _))| other.direction == direction)
            .map(|(index, (other, _))| {
                let center = world_from_local.transform_point3(Vec3::from_array(other.center));
                let (_, half) = world_axes(other, world_from_local);
                (index as u32, CardBox { center: axes.map(|axis| center.dot(axis)), half: half.to_array() })
            })
            .collect();
        let others = boxes.values().copied().collect();
        Self { entity, axes, view: SharedView::new(boxes[&card], (rect.w, rect.h)), boxes, others, cards: vec![(card, rect)] }
    }

    /// Whether `card` can be taken from this view too: the view widens for it.
    fn fits(&mut self, card: u32, texels: (u32, u32)) -> bool {
        let Some(&own) = self.boxes.get(&card) else { return false };
        self.view.add(own, texels, atlas::PAGE_SIZE, &self.others)
    }

    fn add(&mut self, card: u32, rect: AtlasRect) {
        self.cards.push((card, rect));
    }

    fn job(self) -> CaptureJob {
        // The camera has the right of an object that is not mirrored: x = y × z.
        let mirrored = self.axes[0].dot(self.axes[1].cross(self.axes[2])) < 0.0;
        let cards = self.cards.iter().map(|&(card, rect)| {
            let place = self.view.place(&self.boxes[&card]);
            CapturedCard { card, rect, place: if mirrored { place.mirrored() } else { place } }
        });
        CaptureJob {
            entity: self.entity,
            cards: cards.collect(),
            axes: self.axes,
            depth: self.view.space().1[2],
            ready: false,
            waited: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CardState {
    pub rect: Option<AtlasRect>,
    /// The rectangle at the new resolution while it is being captured: until
    /// then the card keeps `rect`, so it does not vanish from the rays (and the
    /// reflections) for a few frames every time the camera moves.
    pub pending: Option<AtlasRect>,
    /// The contents of `rect` are valid (capture completed).
    pub captured: bool,
    /// Number of the capture that wrote it: the oldest ones are redone first.
    pub captured_at: u64,
}

/// The state of all the cards, copied into the render world when it changes.
#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct SurfaceCacheSnapshot {
    pub cards: HashMap<Entity, Vec<(Card, CardState)>>,
    pub revision: u64,
}

/// How many cameras can be at work, and how many can start in this frame.
///
/// While a level opens, all of them. Then never more than one starts in a frame: a view
/// is drawn once in the three frames it takes, and four together made one frame in
/// three last four milliseconds more than the others.
///
/// Each one is a whole view: a quarter of the commands of the frame, and its
/// share of culling, lights and bind groups. In a wood there is always a card that
/// would like more texels (every tree that comes nearer), and four cameras never
/// stopped: five views drawn for one seen. A card that has light already, only
/// coarser, waits for one camera: always when the camera is still, once in
/// [`REFRESH_INTERVAL`] frames while it moves, when nobody could tell.
fn capture_budget(opening: bool, urgent: bool, still: bool, frame: u64) -> (usize, usize) {
    if opening {
        (CAPTURE_CAMERAS, CAPTURE_CAMERAS)
    } else if urgent {
        (CAPTURE_CAMERAS_URGENT, 1)
    } else {
        (1, usize::from(still || frame.is_multiple_of(REFRESH_INTERVAL)))
    }
}

/// The size to ask for a card that has a capture of `current` texels: it grows as
/// soon as it can, and shrinks only when it is four times too large. A capture
/// that is too sharp costs its texels, a smaller one costs a view.
fn settled_size(current: (u32, u32), wanted: Option<(u32, u32)>) -> Option<(u32, u32)> {
    let side = |size: (u32, u32)| size.0.max(size.1);
    match wanted {
        Some(wanted) if side(wanted) < side(current) && side(wanted) * 4 > side(current) => Some(current),
        wanted => wanted,
    }
}

#[derive(Resource)]
pub struct SurfaceCache {
    allocator: PageAllocator,
    /// Per-entity `(mesh_id, cards)` so a mesh switch on an existing entity
    /// (for instance `Mesh3d` → `FacetMesh3d` fallback) invalidates old cards.
    cards: HashMap<Entity, (AssetId<Mesh>, Vec<(Card, CardState)>)>,
    /// The original render layer of the entities being captured, to restore when
    /// no capture camera uses them any more.
    original_layers: HashMap<Entity, Option<RenderLayers>>,
    /// Temporary fallback capture proxies for `FacetMesh3d` entities currently
    /// being captured.
    card_proxies: HashMap<Entity, Entity>,
    /// When to capture an entity again: see [`RECAPTURE_AFTER`].
    again: HashMap<Entity, Vec<Instant>>,
    /// What could not be drawn yet: when to try again, and how long that wait is.
    resting: HashMap<Look, (Instant, Duration)>,
    dirty: bool,
    revision: u64,
    frame: u64,
    pub captured_total: u64,
    /// Where the viewer was, and when, to tell whether it moves.
    viewer: Option<(Vec3, Instant)>,
    log_timer: Instant,
}

impl Default for SurfaceCache {
    fn default() -> Self {
        Self {
            allocator: PageAllocator::new(ATLAS_SIZE),
            cards: HashMap::default(),
            original_layers: HashMap::default(),
            card_proxies: HashMap::default(),
            again: HashMap::default(),
            resting: HashMap::default(),
            dirty: false,
            revision: 0,
            frame: 0,
            captured_total: 0,
            viewer: None,
            log_timer: Instant::now(),
        }
    }
}

impl SurfaceCache {
    pub fn pages_used(&self) -> usize {
        self.allocator.page_count() - self.allocator.free_page_count()
    }

    /// Whether what looks like this waits before it is captured again.
    fn rests(&self, look: Look, now: Instant) -> bool {
        self.resting.get(&look).is_some_and(|(until, _)| *until > now)
    }

    /// A capture of what looks like this could not be drawn.
    fn not_drawn(&mut self, look: Look, now: Instant) {
        let wait = match self.resting.get(&look) {
            // Another capture that had started together with the one that failed first.
            Some((until, _)) if *until > now => return,
            Some((_, wait)) => (*wait * 2).min(RETRY_AT_MOST),
            None => RETRY_AFTER,
        };
        self.resting.insert(look, (now + wait, wait));
    }

    /// The rectangle a card is to be captured into, `None` when there is nothing to
    /// capture: what the card no longer wants is freed, and what it wants more is
    /// allocated when a camera is there for it (`start`).
    fn rect_for(&mut self, entity: Entity, card: u32, wanted: Option<(u32, u32)>, start: bool) -> Option<AtlasRect> {
        let (_, state) = self.cards.get_mut(&entity)?.1.get_mut(card as usize)?;
        let current = state.rect.map(|r| (r.w, r.h));
        if state.pending.is_some_and(|p| Some((p.w, p.h)) != wanted || wanted == current)
            && let Some(rect) = state.pending.take()
        {
            self.allocator.free(rect);
        }
        if wanted != current {
            match wanted {
                None => {
                    if let Some(rect) = state.rect.take() {
                        self.allocator.free(rect);
                    }
                    state.captured = false;
                    self.dirty = true;
                }
                Some(_) if !start => return None,
                // Nothing valid to keep: the old rectangle goes now.
                Some((w, h)) if !state.captured => {
                    if let Some(rect) = state.rect.take() {
                        self.allocator.free(rect);
                    }
                    self.dirty = true;
                    state.rect = self.allocator.allocate(w, h);
                }
                Some((w, h)) => {
                    if state.pending.is_none() {
                        state.pending = self.allocator.allocate(w, h);
                    }
                }
            }
        }
        let target = match (state.pending, state.rect, state.captured) {
            (Some(rect), ..) => Some(rect),
            (None, Some(rect), false) => Some(rect),
            _ => None,
        };
        target.filter(|_| start)
    }

    /// The captures of a job are in the atlas.
    fn captured(&mut self, job: &CaptureJob) {
        let Some((_, states)) = self.cards.get_mut(&job.entity) else { return };
        for taken in &job.cards {
            let Some((_, state)) = states.get_mut(taken.card as usize) else { continue };
            if state.pending == Some(taken.rect) {
                // The new resolution is ready: it takes the place of the old one.
                if let Some(old) = state.rect.replace(taken.rect) {
                    self.allocator.free(old);
                }
                state.pending = None;
                self.dirty = true;
            } else if state.rect == Some(taken.rect) {
                // A recapture rewrites the same texels: the cards on the GPU do not
                // change, and rebuilding the table every frame cost 1 ms of CPU.
                self.dirty |= !state.captured;
            } else {
                continue;
            }
            state.captured = true;
            self.captured_total += 1;
            state.captured_at = self.captured_total;
        }
    }

    /// Captures the cards of `entity` first, and again a little later.
    fn recapture(&mut self, entity: Entity, now: Instant) {
        let Some((_, states)) = self.cards.get_mut(&entity) else { return };
        for (_, state) in states {
            state.captured_at = 0;
        }
        self.again.insert(entity, RECAPTURE_AFTER.map(|wait| now + wait).to_vec());
    }

    /// Puts the cards whose time has come in front of the queue.
    fn recapture_due(&mut self, now: Instant) {
        let cards = &mut self.cards;
        self.again.retain(|entity, times| {
            let Some((_, states)) = cards.get_mut(entity) else { return false };
            let waiting = times.len();
            times.retain(|time| *time > now);
            if times.len() < waiting {
                for (_, state) in states {
                    state.captured_at = 0;
                }
            }
            !times.is_empty()
        });
    }
}

pub(super) fn build(app: &mut App) {
    app.init_resource::<SurfaceCache>()
        .init_resource::<SurfaceCacheSnapshot>()
        .add_plugins(ExtractComponentPlugin::<CardCaptureCamera>::default())
        .add_plugins(bevy::render::extract_resource::ExtractResourcePlugin::<SurfaceCacheSnapshot>::default())
        .add_systems(Startup, spawn_capture_cameras)
        .add_systems(
            PostUpdate,
            // Before propagation: the capture camera must have the right
            // transform in the frame it draws in. It uses the snapshot
            // of the scene of the previous frame (static instances do not change).
            (
                recapture_edited_materials::<StandardMaterial>.run_if(resource_exists::<Messages<AssetEvent<StandardMaterial>>>),
                recapture_edited_materials::<CustomMaterial>.run_if(resource_exists::<Messages<AssetEvent<CustomMaterial>>>),
                recapture_edited_materials::<GraphMaterialAsset>
                    .run_if(resource_exists::<Messages<AssetEvent<GraphMaterialAsset>>>),
                recapture_after_shader_complexity,
                update_surface_cache,
            )
                .chain()
                .before(TransformSystems::Propagate),
        );
}

fn spawn_capture_cameras(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    for index in 0..CAPTURE_CAMERAS {
        let mut image = Image::new_fill(
            Extent3d { width: atlas::PAGE_SIZE, height: atlas::PAGE_SIZE, depth_or_array_layers: 1 },
            TextureDimension::D2,
            &[0, 0, 0, 0],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        );
        image.texture_descriptor.usage =
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST | TextureUsages::RENDER_ATTACHMENT;
        let target = images.add(image);
        commands.spawn((
            Name::new(format!("Patina Card Capture {index}")),
            PatinaInternal,
            CardCaptureCamera { index, job: None },
            // The x axis of a card is the right of Bevy's picture (`cards.rs`).
            (Camera3d::default(), crate::axes::Unmirrored),
            Camera {
                is_active: false,
                order: -100 - index as isize,
                clear_color: ClearColorConfig::Custom(Color::NONE),
                ..default()
            },
            RenderTarget::Image(ImageRenderTarget::from(target)),
            Projection::Orthographic(OrthographicProjection {
                near: 0.0,
                far: 1.0,
                scaling_mode: ScalingMode::Fixed { width: 1.0, height: 1.0 },
                ..OrthographicProjection::default_3d()
            }),
            // `RenderLayers::layer` stops at layer 63.
            RenderLayers::none().with(CAPTURE_LAYER_BASE + index),
            Msaa::Off,
            DepthPrepass,
            DeferredPrepass,
            Tonemapping::None,
            bevy::core_pipeline::tonemapping::DebandDither::Disabled,
        ));
    }
}

/// The dimensions of a card in the world: half-extents along its axes.
fn world_axes(card: &Card, world_from_local: &Mat4) -> ([Vec3; 3], Vec3) {
    let axes = card.axes();
    let mut out = [Vec3::ZERO; 3];
    let mut extent = Vec3::ZERO;
    for i in 0..3 {
        let w = world_from_local.transform_vector3(Vec3::from_array(axes[i]));
        let len = w.length().max(1e-6);
        out[i] = w / len;
        extent[i] = card.extent[i] * len;
    }
    (out, extent)
}

/// Whether the Shader Complexity view is on: the meshes are drawn with the
/// colours of their cost, so the cards are not captured meanwhile.
fn shader_complexity_on(active: Option<&crate::visualize::ActiveVisualization>) -> bool {
    active.is_some_and(|active| active.0 == Some(oxide_protocol::visualization::Visualization::ShaderComplexity))
}

/// When the Shader Complexity view is left, the cards captured while it was
/// coming on (the captures already in flight) are recaptured first.
fn recapture_after_shader_complexity(
    active: Option<Res<crate::visualize::ActiveVisualization>>,
    mut was_on: Local<bool>,
    mut cache: ResMut<SurfaceCache>,
) {
    let on = shader_complexity_on(active.as_deref());
    if *was_on && !on {
        for (_, states) in cache.cards.values_mut() {
            for (_, state) in states {
                state.captured_at = 0;
            }
        }
    }
    *was_on = on;
}

/// A material that was modified or changed: the cards of its entities are recaptured right away.
fn recapture_edited_materials<M: Material>(
    mut events: MessageReader<AssetEvent<M>>,
    entities: Query<(Entity, &MeshMaterial3d<M>)>,
    swapped: Query<Entity, Changed<MeshMaterial3d<M>>>,
    mut cache: ResMut<SurfaceCache>,
) {
    let edited: HashSet<AssetId<M>> =
        events.read().filter_map(|event| if let AssetEvent::Modified { id } = event { Some(*id) } else { None }).collect();
    let edited = entities.iter().filter(|(_, m)| !edited.is_empty() && edited.contains(&m.id())).map(|(entity, _)| entity);
    let now = Instant::now();
    for entity in edited.chain(&swapped) {
        cache.recapture(entity, now);
    }
}

/// What an entity that can be captured has.
type CaptureTarget = (
    Option<&'static mut RenderLayers>,
    Has<Mesh3d>,
    Option<&'static FacetMesh3d>,
    Option<&'static MeshMaterial3d<StandardMaterial>>,
    Option<&'static MeshMaterial3d<GraphMaterialAsset>>,
    Option<&'static MeshMaterial3d<CustomMaterial>>,
);

/// What is tried again when it could not be drawn: a material, for all the objects that
/// have it, or one object, when its material is of a plugin (the ground of a terrain).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Look {
    Material(UntypedAssetId),
    Object(Entity),
}

fn look_of(targets: &Query<CaptureTarget, Without<CardCaptureCamera>>, entity: Entity) -> Look {
    let of = targets.get(entity).ok().and_then(|(_, _, _, standard, graph, custom)| {
        standard.map(|m| m.id().untyped()).or(graph.map(|m| m.id().untyped())).or(custom.map(|m| m.id().untyped()))
    });
    of.map_or(Look::Object(entity), Look::Material)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_surface_cache(
    mut cache: ResMut<SurfaceCache>,
    mut snapshot: ResMut<SurfaceCacheSnapshot>,
    scene: Res<SdfSceneSnapshot>,
    library: Res<MeshSdfLibrary>,
    fallbacks: Res<FacetFallbackMeshes>,
    patina_cameras: Query<(&Camera, &GlobalTransform), (With<Patina>, Without<CardCaptureCamera>)>,
    mut capture_cameras: Query<(&mut CardCaptureCamera, &mut Camera, &mut Transform, &mut Projection)>,
    mut targets: Query<CaptureTarget, Without<CardCaptureCamera>>,
    mut commands: Commands,
    active: Option<Res<crate::visualize::ActiveVisualization>>,
    reports: Res<CaptureReports>,
) {
    let cache = cache.as_mut();
    let now = Instant::now();
    // 1. The captures the render world has copied are valid; the ones just prepared
    //    move on to the copy. Then the layers go back as they were.
    let mut busy = 0;
    for (mut capture, mut camera, _, _) in &mut capture_cameras {
        if let Some(job) = capture.job.as_mut()
            && !job.ready
        {
            job.waited += 1;
            job.ready = job.waited >= CAPTURE_WAIT_FRAMES;
            busy += 1;
            continue;
        }
        camera.is_active = false;
        let index = capture.index;
        let Some(job) = capture.job.as_mut() else { continue };
        job.waited += 1;
        let drawn = match reports.take(index) {
            Some(drawn) => drawn,
            None if job.waited > CAPTURE_WAIT_FRAMES + REPORT_WAIT_FRAMES => false,
            None => continue,
        };
        let look = look_of(&targets, job.entity);
        if drawn {
            cache.captured(job);
            cache.resting.remove(&look);
        } else {
            cache.not_drawn(look, now);
        }
        capture.job = None;
    }
    // No Patina camera, or the Shader Complexity view (the meshes would be
    // captured with its colours): no new captures.
    let camera = viewer_position(patina_cameras.iter()).filter(|_| !shader_complexity_on(active.as_deref()));
    let Some(camera) = camera else {
        apply_capture_layers(cache, &capture_cameras, &mut targets, &fallbacks, &mut commands);
        return;
    };

    // 2. Cards of the instances: new, gone, desired resolution.
    let alive: HashMap<Entity, usize> = scene.instances.iter().enumerate().map(|(i, inst)| (inst.entity, i)).collect();
    let gone: Vec<Entity> = cache.cards.keys().filter(|e| !alive.contains_key(*e)).copied().collect();
    for entity in gone {
        if let Some((_, states)) = cache.cards.remove(&entity) {
            for (_, state) in states {
                for rect in [state.rect, state.pending].into_iter().flatten() {
                    cache.allocator.free(rect);
                }
            }
        }
        cache.dirty = true;
    }
    cache.resting.retain(|look, _| !matches!(look, Look::Object(entity) if !alive.contains_key(entity)));
    cache.recapture_due(now);
    let still = cache.viewer.replace((camera, now)).is_none_or(|(was, at)| {
        let seconds = now.saturating_duration_since(at).as_secs_f32();
        camera.distance(was) <= STILL_SPEED * seconds.max(1e-3)
    });
    // (priority, entity, card, wanted size, it cannot wait)
    let mut requests: Vec<(f32, Entity, u32, Option<(u32, u32)>, bool)> = Vec::new();
    let mut resting: HashSet<Entity> = HashSet::default();
    for instance in &scene.instances {
        let Some(data) = library.get(instance.mesh) else { continue };
        let mesh_changed = cache.cards.get(&instance.entity).is_some_and(|(mesh_id, _)| *mesh_id != instance.mesh);
        if mesh_changed {
            if let Some((_, old_states)) = cache.cards.remove(&instance.entity) {
                for (_, state) in old_states {
                    for rect in [state.rect, state.pending].into_iter().flatten() {
                        cache.allocator.free(rect);
                    }
                }
            }
            cache.dirty = true;
        }
        let rests = !cache.resting.is_empty() && cache.rests(look_of(&targets, instance.entity), now);
        if rests {
            resting.insert(instance.entity);
        }
        let (_, states) = cache.cards.entry(instance.entity).or_insert_with(|| {
            let cards = data
                .cards()
                .map(|card| (*card, CardState { rect: None, pending: None, captured: false, captured_at: 0 }))
                .collect();
            (instance.mesh, cards)
        });
        for (index, (card, state)) in states.iter().enumerate() {
            let (axes, extent) = world_axes(card, &instance.world_from_local);
            let center = instance.world_from_local.transform_point3(Vec3::from_array(card.center));
            // Distance from the card box (0 inside).
            let local = camera - center;
            let outside = Vec3::new(
                (local.dot(axes[0]).abs() - extent.x).max(0.0),
                (local.dot(axes[1]).abs() - extent.y).max(0.0),
                (local.dot(axes[2]).abs() - extent.z).max(0.0),
            );
            let distance = outside.length();
            let wanted = atlas::desired_resolution([extent.x, extent.y], distance, atlas::PAGE_SIZE);
            let current = state.rect.map(|r| (r.w, r.h));
            let pending = state.pending.map(|r| (r.w, r.h));
            let wanted = match current {
                Some(current) if state.captured => settled_size(current, wanted),
                _ => wanted,
            };
            if rests && wanted.is_some() {
                continue;
            }
            if wanted != current || pending.is_some() || (wanted.is_some() && !state.captured) {
                // First those that matter most for the light: large and near.
                let priority = distance * distance / (extent.x * extent.y).max(1e-4);
                let urgent = !state.captured && wanted.is_some_and(|(w, h)| w.max(h) >= URGENT_RESOLUTION);
                requests.push((priority, instance.entity, index as u32, wanted, urgent));
            }
        }
    }

    // 3. Requests in priority order: first free, then allocate and capture within the budget.
    requests.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut in_flight: HashSet<(Entity, u32)> = capture_cameras
        .iter()
        .filter_map(|(c, ..)| c.job.as_ref())
        .flat_map(|job| job.cards.iter().map(|taken| (job.entity, taken.card)))
        .collect();
    // All the cameras only while the scene has next to nothing captured (a level
    // that opens). Walking through a wood keeps more than `CAPTURE_BACKLOG` cards
    // waiting all the time (every tree that comes near wants larger ones): with
    // sixteen more views each frame the game ran at half its speed for as long as
    // one walked, for a light that is already there at a coarser size. In a flight
    // over a wood few cards are captured too, but what is seen is on its way out.
    let taken = || cache.cards.values().flat_map(|(_, states)| states).filter(|(_, state)| state.captured);
    let captured = taken().count();
    let opening = still && requests.len() > CAPTURE_BACKLOG && captured < OPENING_CARDS;
    // The captures of a changed material (3b).
    let to_redo = cache
        .cards
        .iter()
        .any(|(entity, (_, states))| !resting.contains(entity) && states.iter().any(|(_, state)| state.captured && state.captured_at == 0));
    let urgent = to_redo || requests.iter().any(|request| request.4);
    cache.frame = cache.frame.wrapping_add(1);
    let (cameras, starts) = capture_budget(opening, urgent, still, cache.frame);
    let idle = capture_cameras.iter().filter(|(capture, ..)| capture.job.is_none()).count();
    let mut free = cameras.saturating_sub(busy).min(starts).min(idle);
    let mut shots: Vec<Shot> = Vec::new();
    for (index, &(_, entity, card, wanted, _)) in requests.iter().enumerate() {
        // A capture in flight writes into its rectangle: that one is not freed yet.
        if in_flight.contains(&(entity, card)) {
            continue;
        }
        let Some(rect) = cache.rect_for(entity, card, wanted, free > 0) else { continue };
        let Some(instance) = alive.get(&entity).map(|&i| &scene.instances[i]) else { continue };
        free -= 1;
        in_flight.insert((entity, card));
        let mut shot = Shot::new(entity, card, rect, &cache.cards[&entity].1, &instance.world_from_local);
        // The other cards that wait and can be taken from the same picture.
        for &(_, _, other, wanted, _) in requests[index + 1..].iter().filter(|request| request.1 == entity) {
            let Some(size) = wanted.filter(|_| !in_flight.contains(&(entity, other))) else { continue };
            if shot.fits(other, size)
                && let Some(rect) = cache.rect_for(entity, other, wanted, true)
            {
                in_flight.insert((entity, other));
                shot.add(other, rect);
            }
        }
        shots.push(shot);
    }

    // 3b. Recapture (R03-20) of the card captured longest ago, with those that fit in its
    //     picture. It costs a whole view of CPU, so every frame only while needed: the
    //     cards with a changed material. The others every `REFRESH_INTERVAL` frames.
    if free > 0 {
        let oldest = cache
            .cards
            .iter()
            .filter(|(entity, _)| !resting.contains(*entity))
            .flat_map(|(entity, (_, states))| states.iter().enumerate().map(move |(i, (_, state))| (*entity, i as u32, state)))
            .filter(|(.., state)| state.captured)
            .filter_map(|(entity, card, state)| state.rect.map(|rect| (state.captured_at, entity, card, rect)))
            .filter(|(_, entity, card, _)| !in_flight.contains(&(*entity, *card)))
            .min_by_key(|(at, ..)| *at);
        if let Some((at, entity, card, rect)) = oldest
            && (at == 0 || cache.frame.is_multiple_of(REFRESH_INTERVAL))
            && let Some(instance) = alive.get(&entity).map(|&i| &scene.instances[i])
        {
            let states = &cache.cards[&entity].1;
            let mut shot = Shot::new(entity, card, rect, states, &instance.world_from_local);
            for (other, (_, state)) in states.iter().enumerate() {
                let other = other as u32;
                if let Some(rect) = state.rect.filter(|_| state.captured && other != card)
                    && !in_flight.contains(&(entity, other))
                    && shot.fits(other, (rect.w, rect.h))
                {
                    shot.add(other, rect);
                }
            }
            shots.push(shot);
        }
    }

    // 4. The capture cameras for this frame.
    let mut shots = shots.into_iter();
    for (mut capture, mut camera, mut transform, mut projection) in &mut capture_cameras {
        if capture.job.is_some() {
            continue;
        }
        let Some(shot) = shots.next() else { continue };
        let (front, size) = shot.view.space();
        let axes = shot.axes;
        // Eye in front of the cards, looking towards the inside of the mesh (−normal).
        *transform = Transform::from_translation(axes[0] * front[0] + axes[1] * front[1] + axes[2] * front[2])
            .looking_to(-axes[2], axes[1]);
        if let Projection::Orthographic(ortho) = projection.as_mut() {
            ortho.near = 0.0;
            ortho.far = size[2];
            ortho.scaling_mode = ScalingMode::Fixed { width: size[0], height: size[1] };
        }
        // No viewport: the camera draws the whole 128×128 image and the copy
        // resamples into the card rectangles. With a partial viewport the
        // screenshots of the Bevy 0.20 window stop arriving.
        camera.is_active = true;
        trace!("patina: capturing {} cards of {:?}: front {front:?}, size {size:?}, axes {axes:?}", shot.cards.len(), shot.entity);
        capture.job = Some(shot.job());
    }
    apply_capture_layers(cache, &capture_cameras, &mut targets, &fallbacks, &mut commands);

    if cache.log_timer.elapsed().as_secs_f32() > 2.0 {
        cache.log_timer = Instant::now();
        let cards: usize = cache.cards.values().map(|(_, v)| v.len()).sum();
        let captured: usize = cache.cards.values().flat_map(|(_, v)| v.iter()).filter(|(_, s)| s.captured).count();
        debug!(
            "patina surface cache: {cards} cards, {captured} captured, {} waiting, {} not drawn yet, {} of {} pages, {} captures in total",
            requests.len(),
            cache.resting.len(),
            cache.pages_used(),
            cache.allocator.page_count(),
            cache.captured_total
        );
    }
    if cache.dirty {
        cache.dirty = false;
        cache.revision += 1;
        snapshot.cards = cache.cards.iter().map(|(&entity, (_, states))| (entity, states.clone())).collect();
        snapshot.revision = cache.revision;
    }
}

/// The render layers of the entities being captured, decided once per frame: the
/// original layer plus those of the cameras capturing them (in preparation or in
/// copy). Entities that no camera uses any more go back to the original layer.
///
/// For `FacetMesh3d` entities (without `Mesh3d`), a temporary [`PatinaCardProxy`]
/// child carrying the cached fallback `Mesh3d` and the entity's material is
/// placed on the capture layers instead, avoiding per-capture Facet view buffers.
#[allow(clippy::type_complexity)]
fn apply_capture_layers(
    cache: &mut SurfaceCache,
    capture_cameras: &Query<(&mut CardCaptureCamera, &mut Camera, &mut Transform, &mut Projection)>,
    targets: &mut Query<CaptureTarget, Without<CardCaptureCamera>>,
    fallbacks: &FacetFallbackMeshes,
    commands: &mut Commands,
) {
    let mut active: HashMap<Entity, Vec<usize>> = HashMap::default();
    for (capture, ..) in capture_cameras.iter() {
        if let Some(job) = &capture.job {
            active.entry(job.entity).or_default().push(CAPTURE_LAYER_BASE + capture.index);
        }
    }
    let finished: Vec<Entity> = cache.original_layers.keys().filter(|e| !active.contains_key(*e)).copied().collect();
    for entity in finished {
        let original = cache.original_layers.remove(&entity).flatten();
        if targets.get(entity).is_err() {
            continue;
        }
        match original {
            Some(original) => {
                commands.entity(entity).try_insert(original);
            }
            None => {
                commands.entity(entity).try_remove::<RenderLayers>();
            }
        }
    }
    let finished_proxies: Vec<Entity> = cache.card_proxies.keys().filter(|e| !active.contains_key(*e)).copied().collect();
    for entity in finished_proxies {
        if let Some(proxy) = cache.card_proxies.remove(&entity) {
            commands.entity(proxy).try_despawn();
        }
    }
    for (entity, extra) in active {
        let Ok((current, has_mesh, facet, standard, graph, custom)) = targets.get(entity) else {
            if let Some(proxy) = cache.card_proxies.remove(&entity) {
                commands.entity(proxy).try_despawn();
            }
            continue;
        };
        if !has_mesh && let Some(facet) = facet {
            // If this entity just switched from Mesh3d to FacetMesh3d mid-capture,
            // restore any previous layer override on the entity itself.
            if let Some(original) = cache.original_layers.remove(&entity) {
                match original {
                    Some(original) => {
                        commands.entity(entity).try_insert(original);
                    }
                    None => {
                        commands.entity(entity).try_remove::<RenderLayers>();
                    }
                }
            }
            let Some(fallback) = fallbacks.get(facet.asset.id(), facet.mesh) else { continue };
            let mut capture_layers = RenderLayers::none();
            for layer in extra {
                capture_layers = capture_layers.with(layer);
            }
            let proxy = match cache.card_proxies.get(&entity).copied() {
                Some(proxy) => {
                    commands.entity(proxy).try_insert((Mesh3d(fallback.clone()), capture_layers));
                    proxy
                }
                None => {
                    let proxy = commands
                        .spawn((
                            Name::new("Patina Card Proxy"),
                            PatinaInternal,
                            PatinaCardProxy,
                            crate::settings::RenderInternal,
                            NotShadowCaster,
                            Mesh3d(fallback.clone()),
                            capture_layers,
                            Transform::IDENTITY,
                            Visibility::Inherited,
                            ChildOf(entity),
                        ))
                        .id();
                    cache.card_proxies.insert(entity, proxy);
                    proxy
                }
            };
            if let Some(material) = graph {
                commands
                    .entity(proxy)
                    .try_remove::<(MeshMaterial3d<StandardMaterial>, MeshMaterial3d<CustomMaterial>)>()
                    .try_insert(material.clone());
            } else if let Some(material) = custom {
                commands
                    .entity(proxy)
                    .try_remove::<(MeshMaterial3d<StandardMaterial>, MeshMaterial3d<GraphMaterialAsset>)>()
                    .try_insert(material.clone());
            } else if let Some(material) = standard {
                commands
                    .entity(proxy)
                    .try_remove::<(MeshMaterial3d<GraphMaterialAsset>, MeshMaterial3d<CustomMaterial>)>()
                    .try_insert(material.clone());
            }
            continue;
        }
        // Regular Mesh3d entity: remove any stale card proxy if it switched back from Facet.
        if let Some(proxy) = cache.card_proxies.remove(&entity) {
            commands.entity(proxy).try_despawn();
        }
        let original = cache.original_layers.entry(entity).or_insert_with(|| current.cloned()).clone();
        let mut wanted = original.unwrap_or_default();
        for layer in extra {
            wanted = wanted.with(layer);
        }
        commands.entity(entity).try_insert(wanted);
    }
}

/// Where the scene is seen from: the active camera with the highest order. In the
/// editor the level's camera has Patina too but is off, and the cards and the
/// foliage must follow the camera of the viewport. `None` without Patina cameras;
/// with all of them off, the first one.
pub(super) fn viewer_position<'a>(cameras: impl Iterator<Item = (&'a Camera, &'a GlobalTransform)>) -> Option<Vec3> {
    cameras.max_by_key(|(camera, _)| (camera.is_active, camera.order)).map(|(_, transform)| transform.translation())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the capture cameras photograph is hidden from everyone else. The layers
    /// of the engine (the editor's gizmos on 31, previews, thumbnails, outputs) are
    /// all in the first 64.
    #[test]
    fn capture_layers_are_nobody_elses() {
        let taken = RenderLayers::from_layers(&(0..64).collect::<Vec<_>>());
        for index in 0..CAPTURE_CAMERAS {
            assert!(!taken.intersects(&RenderLayers::none().with(CAPTURE_LAYER_BASE + index)), "camera {index}");
        }
    }

    #[test]
    fn a_card_that_has_light_waits_for_one_camera() {
        let average = |urgent, still| (0..80).map(|frame| capture_budget(false, urgent, still, frame).1).sum::<usize>() as f32 / 80.0;
        assert_eq!(capture_budget(true, false, false, 3), (CAPTURE_CAMERAS, CAPTURE_CAMERAS));
        assert_eq!(average(true, false), 1.0);
        assert_eq!(average(false, true), 1.0);
        assert_eq!(average(false, false), 1.0 / REFRESH_INTERVAL as f32);
    }

    #[test]
    fn one_view_takes_the_cards_of_a_piece_of_terrain() {
        let mut cache = SurfaceCache::default();
        let entity = Entity::from_raw_u32(1).unwrap();
        let state = CardState { rect: None, pending: None, captured: false, captured_at: 0 };
        // 16 tiles of 4 m that look up, and one that looks aside.
        let mut cards: Vec<(Card, CardState)> = (0..16)
            .map(|i| (Card { center: [(i % 4) as f32 * 4.0, (i / 4) as f32 * 4.0, 0.0], extent: [2.0, 2.0, 0.5], direction: 5 }, state))
            .collect();
        cards.push((Card { center: [0.0; 3], extent: [2.0, 0.5, 2.0], direction: 1 }, state));
        cache.cards.insert(entity, (AssetId::default(), cards));
        let wanted = Some((8, 8));
        assert_eq!(cache.rect_for(entity, 0, wanted, false), None, "no camera, no rectangle");
        let rect = cache.rect_for(entity, 0, wanted, true).unwrap();
        let world = Mat4::from_translation(Vec3::new(100.0, 20.0, 5.0));
        let mut shot = Shot::new(entity, 0, rect, &cache.cards[&entity].1, &world);
        for card in 1..17 {
            if shot.fits(card, (8, 8)) {
                let rect = cache.rect_for(entity, card, wanted, true).unwrap();
                shot.add(card, rect);
            }
        }
        let job = shot.job();
        assert_eq!(job.cards.len(), 16, "not the one that looks aside");
        assert!(job.cards.iter().all(|taken| taken.place.size == [0.25; 2]));
        let mirrored = world * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        let place = Shot::new(entity, 0, rect, &cache.cards[&entity].1, &mirrored).job().cards[0].place;
        assert_eq!((place.corner[0], place.size[0]), (1.0, -1.0));
        cache.captured(&job);
        assert!(cache.cards[&entity].1[..16].iter().all(|(_, state)| state.captured));
        assert!(!cache.cards[&entity].1[16].1.captured);
        assert_eq!(cache.captured_total, 16);
        // The same size again: nothing to do.
        assert_eq!(cache.rect_for(entity, 0, wanted, true), None);
    }

    #[test]
    fn a_material_that_cannot_be_drawn_yet_is_tried_again_less_and_less_often() {
        let mut cache = SurfaceCache::default();
        let (start, bark) = (Instant::now(), Look::Material(AssetId::<StandardMaterial>::default().untyped()));
        assert!(!cache.rests(bark, start));
        // Sixteen captures that started together count as one.
        (0..16).for_each(|_| cache.not_drawn(bark, start));
        assert!(cache.rests(bark, start + RETRY_AFTER / 2) && !cache.rests(bark, start + RETRY_AFTER));
        let mut now = start;
        for _ in 0..10 {
            now = cache.resting[&bark].0;
            cache.not_drawn(bark, now);
        }
        assert_eq!(cache.resting[&bark], (now + RETRY_AT_MOST, RETRY_AT_MOST));
    }

    /// A capture camera whose picture has just been drawn, for the first card of `entity`.
    fn drawn_capture(app: &mut App) -> (Entity, Entity) {
        app.init_resource::<SurfaceCache>()
            .init_resource::<SurfaceCacheSnapshot>()
            .init_resource::<SdfSceneSnapshot>()
            .init_resource::<MeshSdfLibrary>()
            .init_resource::<FacetFallbackMeshes>()
            .init_resource::<CaptureReports>()
            .add_systems(Update, update_surface_cache);
        let entity = app.world_mut().spawn_empty().id();
        let card = Card { center: [0.0; 3], extent: [1.0; 3], direction: 0 };
        let mut cache = app.world_mut().resource_mut::<SurfaceCache>();
        let rect = cache.allocator.allocate(8, 8).unwrap();
        let state = CardState { rect: Some(rect), pending: None, captured: false, captured_at: 0 };
        cache.cards.insert(entity, (AssetId::default(), vec![(card, state)]));
        let mut job = Shot::new(entity, 0, rect, &cache.cards[&entity].1, &Mat4::IDENTITY).job();
        (job.ready, job.waited) = (true, CAPTURE_WAIT_FRAMES);
        let camera = (
            CardCaptureCamera { index: 3, job: Some(job) },
            Camera::default(),
            Transform::IDENTITY,
            Projection::Orthographic(OrthographicProjection::default_3d()),
        );
        (entity, app.world_mut().spawn(camera).id())
    }

    #[test]
    fn a_capture_counts_only_when_everything_in_it_was_drawn() {
        for report in [Some(true), Some(false), None] {
            let mut app = App::new();
            let (entity, camera) = drawn_capture(&mut app);
            let state = |app: &App| {
                let captured = app.world().resource::<SurfaceCache>().cards[&entity].1[0].1.captured;
                (captured, app.world().get::<CardCaptureCamera>(camera).unwrap().job.is_none())
            };
            app.update();
            assert_eq!(state(&app), (false, false), "nobody knows yet");
            assert!(!app.world().get::<Camera>(camera).unwrap().is_active);
            if let Some(drawn) = report {
                app.world().resource::<CaptureReports>().write(3, drawn);
                app.update();
            } else {
                (0..REPORT_WAIT_FRAMES).for_each(|_| app.update());
            }
            assert_eq!(state(&app), (report == Some(true), true), "{report:?}");
            assert_eq!(app.world().resource::<SurfaceCache>().resting.is_empty(), report == Some(true));
        }
    }

    #[test]
    fn a_card_does_not_go_back_and_forth_between_two_sizes() {
        assert_eq!(settled_size((32, 16), Some((64, 32))), Some((64, 32)));
        assert_eq!(settled_size((64, 32), Some((32, 16))), Some((64, 32)));
        assert_eq!(settled_size((64, 32), Some((16, 8))), Some((16, 8)));
        assert_eq!(settled_size((64, 32), None), None);
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(recapture_after_shader_complexity).initialize(&mut World::new());
        IntoSystem::into_system(update_surface_cache).initialize(&mut World::new());
    }

    #[test]
    fn the_viewer_is_the_active_camera() {
        let level = (Camera { is_active: false, order: 5, ..default() }, GlobalTransform::from_xyz(1.0, 0.0, 0.0));
        let editor = (Camera::default(), GlobalTransform::from_xyz(2.0, 0.0, 0.0));
        let at = |cameras: &[&(Camera, GlobalTransform)]| viewer_position(cameras.iter().map(|c| (&c.0, &c.1)));
        assert_eq!(at(&[&level, &editor]), Some(Vec3::X * 2.0));
        assert_eq!(at(&[&editor, &level]), Some(Vec3::X * 2.0));
        assert_eq!(at(&[&level]), Some(Vec3::X));
        assert_eq!(at(&[]), None);
    }

    #[test]
    fn a_changed_material_is_captured_again_after_its_shader_is_ready() {
        let mut cache = SurfaceCache::default();
        let entity = Entity::from_raw_u32(1).unwrap();
        let card = Card { center: [0.0; 3], extent: [1.0; 3], direction: 0 };
        let state = CardState { rect: None, pending: None, captured: true, captured_at: 7 };
        cache.cards.insert(entity, (AssetId::default(), vec![(card, state)]));
        let at = |cache: &SurfaceCache| cache.cards[&entity].1[0].1.captured_at;
        let done = |cache: &mut SurfaceCache| cache.cards.get_mut(&entity).unwrap().1[0].1.captured_at = 8;
        let start = Instant::now();
        cache.recapture(entity, start);
        assert_eq!(at(&cache), 0);
        done(&mut cache);
        cache.recapture_due(start + Duration::from_millis(100));
        assert_eq!(at(&cache), 8, "too early");
        for wait in RECAPTURE_AFTER {
            cache.recapture_due(start + wait);
            assert_eq!(at(&cache), 0);
            done(&mut cache);
        }
        assert!(cache.again.is_empty());
    }
}
