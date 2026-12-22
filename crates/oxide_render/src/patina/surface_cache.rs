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

use std::time::{Duration, Instant};

use bevy::asset::RenderAssetUsages;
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
/// (see [`capture_budget`]).
const CAPTURE_CAMERAS_URGENT: usize = 4;
/// A card without a capture cannot wait when it wants at least this many texels:
/// it is large or near, and the light it gives is seen to be missing.
const URGENT_RESOLUTION: u32 = 32;
/// Up to this speed the camera counts as still, in m/s.
const STILL_SPEED: f32 = 0.5;
/// Pending cards beyond which all the cameras are used, while fewer than
/// `OPENING_CARDS` are captured: when a scene opens the indirect light is
/// missing until the cards are captured.
const CAPTURE_BACKLOG: usize = 64;
/// Captured cards below which a level counts as still opening.
const OPENING_CARDS: usize = 512;
/// Frames between two periodic recaptures, when no card needs one right away.
const REFRESH_INTERVAL: u64 = 8;
/// A capture with a material never drawn before comes out empty while its shader
/// compiles: after a new material or a new object the cards are captured again
/// after these times, without waiting for the slow round of all the cards.
const RECAPTURE_AFTER: [Duration; 2] = [Duration::from_millis(1500), Duration::from_secs(6)];
/// First render layer of the capture cameras, far from every layer someone looks
/// at. They were 24 to 39, and 31 is the layer of the editor's gizmos, which the
/// editor camera draws: whenever the camera of that layer photographed a tree, its
/// hidden coarse copy flashed in the viewport.
const CAPTURE_LAYER_BASE: usize = 128;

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

#[derive(Clone, Copy, Debug)]
pub struct CaptureJob {
    pub entity: Entity,
    pub card: u32,
    pub rect: AtlasRect,
    /// Axes of the card in the world (x, y, normal), normalized.
    pub axes: [Vec3; 3],
    /// The first frames prepare (render layer, visibility and render phases
    /// of the camera); the copy into the atlas happens when `ready` becomes true.
    pub ready: bool,
    pub waited: u8,
}

/// Frames to wait before the copy: Bevy's render phases update
/// one frame late with respect to visibility.
const CAPTURE_WAIT_FRAMES: u8 = 2;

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

/// How many cameras can capture in this frame.
///
/// Each one is a whole view: a quarter of the commands of the frame, and its
/// share of culling, lights and bind groups. In a wood there is always a card that
/// would like more texels (every tree that comes nearer), and four cameras never
/// stopped: five views drawn for one seen. A card that has light already, only
/// coarser, waits for one camera: always when the camera is still, once in
/// [`REFRESH_INTERVAL`] frames while it moves, when nobody could tell.
fn capture_budget(opening: bool, urgent: bool, still: bool, frame: u64) -> usize {
    if opening {
        CAPTURE_CAMERAS
    } else if urgent {
        CAPTURE_CAMERAS_URGENT
    } else {
        usize::from(still || frame.is_multiple_of(REFRESH_INTERVAL))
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

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_surface_cache(
    mut cache: ResMut<SurfaceCache>,
    mut snapshot: ResMut<SurfaceCacheSnapshot>,
    scene: Res<SdfSceneSnapshot>,
    library: Res<MeshSdfLibrary>,
    fallbacks: Res<FacetFallbackMeshes>,
    patina_cameras: Query<(&Camera, &GlobalTransform), (With<Patina>, Without<CardCaptureCamera>)>,
    mut capture_cameras: Query<(&mut CardCaptureCamera, &mut Camera, &mut Transform, &mut Projection)>,
    mut targets: Query<
        (
            Option<&mut RenderLayers>,
            Has<Mesh3d>,
            Option<&FacetMesh3d>,
            Option<&MeshMaterial3d<StandardMaterial>>,
            Option<&MeshMaterial3d<GraphMaterialAsset>>,
            Option<&MeshMaterial3d<CustomMaterial>>,
        ),
        Without<CardCaptureCamera>,
    >,
    mut commands: Commands,
    active: Option<Res<crate::visualize::ActiveVisualization>>,
) {
    let cache = cache.as_mut();
    // 1. The captures copied in the previous frame are valid; the ones just prepared
    //    move on to the copy. Then the layers go back as they were.
    let mut busy = Vec::new();
    for (mut capture, mut camera, _, _) in &mut capture_cameras {
        if let Some(job) = capture.job.as_mut()
            && !job.ready
        {
            job.waited += 1;
            job.ready = job.waited >= CAPTURE_WAIT_FRAMES;
            busy.push(capture.index);
            continue;
        }
        if let Some(job) = capture.job.take() {
            if let Some((_, states)) = cache.cards.get_mut(&job.entity)
                && let Some((_, state)) = states.get_mut(job.card as usize)
                && state.pending == Some(job.rect)
            {
                // The new resolution is ready: it takes the place of the old one.
                if let Some(old) = state.rect.replace(job.rect) {
                    cache.allocator.free(old);
                }
                state.pending = None;
                cache.dirty = true;
                state.captured = true;
                cache.captured_total += 1;
                state.captured_at = cache.captured_total;
            } else if let Some((_, states)) = cache.cards.get_mut(&job.entity)
                && let Some((_, state)) = states.get_mut(job.card as usize)
                && state.rect == Some(job.rect)
            {
                // A recapture rewrites the same texels: the cards on the GPU do not
                // change, and rebuilding the table every frame cost 1 ms of CPU.
                cache.dirty |= !state.captured;
                state.captured = true;
                cache.captured_total += 1;
                state.captured_at = cache.captured_total;
            }
        }
        camera.is_active = false;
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
    // (priority, entity, card, wanted size, it cannot wait)
    // While a level opens every card is captured twice anyway (3b).
    let now = Instant::now();
    let settled = cache.captured_total as usize > 2 * cache.cards.values().map(|(_, states)| states.len()).sum::<usize>();
    cache.recapture_due(now);
    let still = cache.viewer.replace((camera, now)).is_none_or(|(was, at)| {
        let seconds = now.saturating_duration_since(at).as_secs_f32();
        camera.distance(was) <= STILL_SPEED * seconds.max(1e-3)
    });
    let mut requests: Vec<(f32, Entity, u32, Option<(u32, u32)>, bool)> = Vec::new();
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
        if settled && !cache.cards.contains_key(&instance.entity) {
            cache.again.insert(instance.entity, RECAPTURE_AFTER.map(|wait| now + wait).to_vec());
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
    let in_flight: Vec<(Entity, u32)> =
        capture_cameras.iter().filter_map(|(c, ..)| c.job.map(|job| (job.entity, job.card))).collect();
    // All the cameras only while the scene has next to nothing captured (a level
    // that opens). Walking through a wood keeps more than `CAPTURE_BACKLOG` cards
    // waiting all the time (every tree that comes near wants larger ones): with
    // sixteen more views each frame the game ran at half its speed for as long as
    // one walked, for a light that is already there at a coarser size. In a flight
    // over a wood few cards are captured too, but what is seen is on its way out.
    let taken = || cache.cards.values().flat_map(|(_, states)| states).filter(|(_, state)| state.captured);
    let captured = taken().count();
    let opening = still && requests.len() > CAPTURE_BACKLOG && captured < OPENING_CARDS;
    // The captures of the first round (3b) and those of a changed material.
    let to_redo = taken().any(|(_, state)| state.captured_at <= captured as u64);
    let urgent = to_redo || requests.iter().any(|request| request.4);
    cache.frame = cache.frame.wrapping_add(1);
    let cameras = capture_budget(opening, urgent, still, cache.frame);
    let mut free_cameras: Vec<usize> = (0..cameras).filter(|i| !busy.contains(i)).collect();
    let mut jobs: Vec<CaptureJob> = Vec::new();
    for (_, entity, card, wanted, _) in requests {
        let Some((_, states)) = cache.cards.get_mut(&entity) else { continue };
        let (card_data, state) = &mut states[card as usize];
        let current = state.rect.map(|r| (r.w, r.h));
        // A capture in flight writes into its rectangle: that one is not freed yet.
        if in_flight.contains(&(entity, card)) {
            continue;
        }
        if state.pending.is_some_and(|p| Some((p.w, p.h)) != wanted || wanted == current)
            && let Some(rect) = state.pending.take()
        {
            cache.allocator.free(rect);
        }
        if wanted != current {
            match wanted {
                None => {
                    if let Some(rect) = state.rect.take() {
                        cache.allocator.free(rect);
                    }
                    state.captured = false;
                    cache.dirty = true;
                }
                Some(_) if free_cameras.is_empty() => continue,
                // Nothing valid to keep: the old rectangle goes now.
                Some((w, h)) if !state.captured => {
                    if let Some(rect) = state.rect.take() {
                        cache.allocator.free(rect);
                    }
                    cache.dirty = true;
                    state.rect = cache.allocator.allocate(w, h);
                }
                Some((w, h)) => {
                    if state.pending.is_none() {
                        state.pending = cache.allocator.allocate(w, h);
                    }
                }
            }
        }
        let target = match (state.pending, state.rect, state.captured) {
            (Some(rect), ..) => rect,
            (None, Some(rect), false) => rect,
            _ => continue,
        };
        if free_cameras.is_empty() {
            continue;
        }
        let Some(instance) = alive.get(&entity).map(|&i| &scene.instances[i]) else { continue };
        let (axes, _) = world_axes(card_data, &instance.world_from_local);
        free_cameras.pop();
        jobs.push(CaptureJob { entity, card, rect: target, axes, ready: false, waited: 0 });
    }

    // 3b. Recapture (R03-20) of the card captured longest ago. It costs a whole view
    //     of CPU, so every frame only while needed: the cards of the first
    //     round (when the capture pipelines were not yet compiled) and those
    //     with a changed material. The others every `REFRESH_INTERVAL` frames.
    if !free_cameras.is_empty() {
        let mut captured = 0u64;
        let oldest = cache
            .cards
            .iter()
            .flat_map(|(entity, (_, states))| states.iter().enumerate().map(move |(i, (_, state))| (*entity, i as u32, state)))
            .filter(|(.., state)| state.captured)
            .inspect(|_| captured += 1)
            .filter_map(|(entity, card, state)| state.rect.map(|rect| (state.captured_at, entity, card, rect)))
            .filter(|(_, entity, card, _)| {
                !in_flight.contains(&(*entity, *card)) && !jobs.iter().any(|j| j.entity == *entity && j.card == *card)
            })
            .min_by_key(|(at, ..)| *at);
        if let Some((at, entity, card, rect)) = oldest
            && (at <= captured || cache.frame % REFRESH_INTERVAL == 0)
            && let Some(instance) = alive.get(&entity).map(|&i| &scene.instances[i])
        {
            let (axes, _) = world_axes(&cache.cards[&entity].1[card as usize].0, &instance.world_from_local);
            jobs.push(CaptureJob { entity, card, rect, axes, ready: false, waited: 0 });
        }
    }

    // 4. The capture cameras for this frame.
    let mut jobs = jobs.into_iter();
    for (mut capture, mut camera, mut transform, mut projection) in &mut capture_cameras {
        if capture.job.is_some() {
            continue;
        }
        let Some(job) = jobs.next() else { continue };
        let Some(instance) = alive.get(&job.entity).map(|&i| &scene.instances[i]) else { continue };
        let card = cache.cards[&job.entity].1[job.card as usize].0;
        let (axes, extent) = world_axes(&card, &instance.world_from_local);
        let center = instance.world_from_local.transform_point3(Vec3::from_array(card.center));
        // Eye in front of the card, looking towards the inside of the mesh (−normal).
        *transform = Transform::from_translation(center + axes[2] * extent.z)
            .looking_to(-axes[2], axes[1]);
        if let Projection::Orthographic(ortho) = projection.as_mut() {
            ortho.near = 0.0;
            ortho.far = 2.0 * extent.z;
            ortho.scaling_mode = ScalingMode::Fixed { width: 2.0 * extent.x, height: 2.0 * extent.y };
        }
        // No viewport: the camera draws the whole 128×128 image and the copy
        // resamples into the card rectangle. With a partial viewport the
        // screenshots of the Bevy 0.20 window stop arriving.
        camera.is_active = true;
        trace!(
            "patina: capturing card {} of {:?}: center {center}, extent {extent}, axes {axes:?}, {}×{}",
            job.card,
            job.entity,
            job.rect.w,
            job.rect.h
        );
        capture.job = Some(job);
    }
    apply_capture_layers(cache, &capture_cameras, &mut targets, &fallbacks, &mut commands);

    if cache.log_timer.elapsed().as_secs_f32() > 2.0 {
        cache.log_timer = Instant::now();
        let cards: usize = cache.cards.values().map(|(_, v)| v.len()).sum();
        let captured: usize = cache.cards.values().flat_map(|(_, v)| v.iter()).filter(|(_, s)| s.captured).count();
        debug!(
            "patina surface cache: {cards} cards, {captured} captured, {} of {} pages, {} captures in total",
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
    targets: &mut Query<
        (
            Option<&mut RenderLayers>,
            Has<Mesh3d>,
            Option<&FacetMesh3d>,
            Option<&MeshMaterial3d<StandardMaterial>>,
            Option<&MeshMaterial3d<GraphMaterialAsset>>,
            Option<&MeshMaterial3d<CustomMaterial>>,
        ),
        Without<CardCaptureCamera>,
    >,
    fallbacks: &FacetFallbackMeshes,
    commands: &mut Commands,
) {
    let mut active: HashMap<Entity, Vec<usize>> = HashMap::default();
    for (capture, ..) in capture_cameras.iter() {
        if let Some(job) = capture.job {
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
        let average = |urgent, still| (0..80).map(|frame| capture_budget(false, urgent, still, frame)).sum::<usize>() as f32 / 80.0;
        assert_eq!(capture_budget(true, false, false, 3), CAPTURE_CAMERAS);
        assert_eq!(average(true, false), CAPTURE_CAMERAS_URGENT as f32);
        assert_eq!(average(false, true), 1.0);
        assert_eq!(average(false, false), 1.0 / REFRESH_INTERVAL as f32);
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
