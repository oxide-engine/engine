//! Surface cache, lato mondo principale (cap. 03): risoluzione desiderata di
//! ogni card, allocazione nell'atlas e cattura con camere ortografiche.
//!
//! Cattura: ogni card si disegna con una camera ortografica lungo il suo asse,
//! che vede solo l'entità della card. Per isolarla, l'entità riceve per un frame
//! un `RenderLayers` in più, quello della camera di cattura. Le luci restano sul
//! layer 0, quindi le camere di cattura non calcolano ombre. Il G-buffer deferred
//! della camera viene poi copiato nell'atlas (`surface_cache_gpu`): così la
//! cattura usa i materiali di Bevy (texture, emissivo, normal map) senza
//! shader propri.

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, ImageRenderTarget, RenderTarget, ScalingMode};
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::image::Image;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::RenderApp;

use super::core::atlas::{self, AtlasRect, PageAllocator};
use super::core::cards::Card;
use super::sdf::{MeshSdfLibrary, SdfSceneSnapshot};
use super::settings::Patina;
use crate::material_graph::GraphMaterialAsset;
use crate::materials::CustomMaterial;

/// Lato dell'atlas in texel: 16 × 16 pagine da 128.
pub const ATLAS_SIZE: u32 = 2048;
/// Camere di cattura: ognuna costa una vista intera di CPU finché è accesa.
pub const CAPTURE_CAMERAS: usize = 16;
/// Camere usate quando le card da catturare sono poche: sparse nei frame, non si notano.
const CAPTURE_CAMERAS_STEADY: usize = 4;
/// Card in attesa oltre le quali si usano tutte le camere: all'apertura di una
/// scena la luce indiretta manca finché le card non sono catturate.
const CAPTURE_BACKLOG: usize = 64;
/// Frame fra due ricatture periodiche, quando nessuna card ne ha bisogno subito.
const REFRESH_INTERVAL: u64 = 8;
/// Primo layer di render delle camere di cattura.
const CAPTURE_LAYER_BASE: usize = 24;

/// Segna le entità interne di Patina (camere di cattura): l'editor non le
/// mostra e le scene non le salvano.
#[derive(Component, Default, Clone, Copy)]
pub struct PatinaInternal;

/// Una camera di cattura e il lavoro che sta facendo in questo frame.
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
    /// Assi della card nel mondo (x, y, normale), normalizzati.
    pub axes: [Vec3; 3],
    /// I primi frame preparano (layer di render, visibilità e fasi di render
    /// della camera); la copia nell'atlas avviene quando `ready` diventa vero.
    pub ready: bool,
    pub waited: u8,
}

/// Frame di attesa prima della copia: le fasi di render di Bevy si aggiornano
/// con un frame di ritardo rispetto alla visibilità.
const CAPTURE_WAIT_FRAMES: u8 = 2;

#[derive(Clone, Copy, Debug)]
pub struct CardState {
    pub rect: Option<AtlasRect>,
    /// Il contenuto dell'atlas è valido (cattura completata).
    pub captured: bool,
    /// Numero della cattura che l'ha scritta: le più vecchie si rifanno per prime.
    pub captured_at: u64,
}

/// Lo stato di tutte le card, copiato nel render world quando cambia.
#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct SurfaceCacheSnapshot {
    pub cards: HashMap<Entity, Vec<(Card, CardState)>>,
    pub revision: u64,
}

#[derive(Resource)]
pub struct SurfaceCache {
    allocator: PageAllocator,
    cards: HashMap<Entity, Vec<(Card, CardState)>>,
    /// Il layer di render originale delle entità in cattura, da rimettere quando
    /// nessuna camera di cattura le usa più.
    original_layers: HashMap<Entity, Option<RenderLayers>>,
    dirty: bool,
    revision: u64,
    frame: u64,
    pub captured_total: u64,
    log_timer: std::time::Instant,
}

impl Default for SurfaceCache {
    fn default() -> Self {
        Self {
            allocator: PageAllocator::new(ATLAS_SIZE),
            cards: HashMap::default(),
            original_layers: HashMap::default(),
            dirty: false,
            revision: 0,
            frame: 0,
            captured_total: 0,
            log_timer: std::time::Instant::now(),
        }
    }
}

impl SurfaceCache {
    pub fn pages_used(&self) -> usize {
        self.allocator.page_count() - self.allocator.free_page_count()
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
            // Prima della propagazione: la camera di cattura deve avere la
            // trasformazione giusta nel frame in cui disegna. Usa lo snapshot
            // della scena del frame prima (le istanze statiche non cambiano).
            (
                recapture_edited_materials::<StandardMaterial>.run_if(resource_exists::<Messages<AssetEvent<StandardMaterial>>>),
                recapture_edited_materials::<CustomMaterial>.run_if(resource_exists::<Messages<AssetEvent<CustomMaterial>>>),
                recapture_edited_materials::<GraphMaterialAsset>
                    .run_if(resource_exists::<Messages<AssetEvent<GraphMaterialAsset>>>),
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
            RenderLayers::layer(CAPTURE_LAYER_BASE + index),
            Msaa::Off,
            DepthPrepass,
            DeferredPrepass,
            Tonemapping::None,
            bevy::core_pipeline::tonemapping::DebandDither::Disabled,
        ));
    }
}

/// Le dimensioni di una card nel mondo: semi-estensioni lungo i suoi assi.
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

/// Un materiale modificato o cambiato: le card delle sue entità si ricatturano subito.
fn recapture_edited_materials<M: Material>(
    mut events: MessageReader<AssetEvent<M>>,
    entities: Query<(Entity, &MeshMaterial3d<M>)>,
    swapped: Query<Entity, Changed<MeshMaterial3d<M>>>,
    mut cache: ResMut<SurfaceCache>,
) {
    let edited: HashSet<AssetId<M>> =
        events.read().filter_map(|event| if let AssetEvent::Modified { id } = event { Some(*id) } else { None }).collect();
    let edited = entities.iter().filter(|(_, m)| !edited.is_empty() && edited.contains(&m.id())).map(|(entity, _)| entity);
    for entity in edited.chain(&swapped) {
        for (_, state) in cache.cards.get_mut(&entity).into_iter().flatten() {
            state.captured_at = 0;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn update_surface_cache(
    mut cache: ResMut<SurfaceCache>,
    mut snapshot: ResMut<SurfaceCacheSnapshot>,
    scene: Res<SdfSceneSnapshot>,
    library: Res<MeshSdfLibrary>,
    patina_cameras: Query<&GlobalTransform, (With<Patina>, Without<CardCaptureCamera>)>,
    mut capture_cameras: Query<(&mut CardCaptureCamera, &mut Camera, &mut Transform, &mut Projection)>,
    mut layers: Query<Option<&mut RenderLayers>, Without<CardCaptureCamera>>,
    mut commands: Commands,
) {
    let cache = cache.as_mut();
    // 1. Le catture copiate nel frame scorso sono valide; quelle appena preparate
    //    passano alla copia. Poi i layer tornano com'erano.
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
            if let Some(states) = cache.cards.get_mut(&job.entity)
                && let Some((_, state)) = states.get_mut(job.card as usize)
                && state.rect == Some(job.rect)
            {
                // Una ricattura riscrive gli stessi texel: le card sulla GPU non
                // cambiano, e rifare la tabella a ogni frame costava 1 ms di CPU.
                cache.dirty |= !state.captured;
                state.captured = true;
                cache.captured_total += 1;
                state.captured_at = cache.captured_total;
            }
        }
        camera.is_active = false;
    }
    let Some(camera) = patina_cameras.iter().next().map(GlobalTransform::translation) else {
        apply_capture_layers(cache, &capture_cameras, &mut layers, &mut commands);
        return;
    };

    // 2. Card delle istanze: nuove, sparite, risoluzione desiderata.
    let alive: HashMap<Entity, usize> = scene.instances.iter().enumerate().map(|(i, inst)| (inst.entity, i)).collect();
    let gone: Vec<Entity> = cache.cards.keys().filter(|e| !alive.contains_key(*e)).copied().collect();
    for entity in gone {
        for (_, state) in cache.cards.remove(&entity).unwrap_or_default() {
            if let Some(rect) = state.rect {
                cache.allocator.free(rect);
            }
        }
        cache.dirty = true;
    }
    // (priorità, entità, card, dimensioni volute)
    let mut requests: Vec<(f32, Entity, u32, Option<(u32, u32)>)> = Vec::new();
    for instance in &scene.instances {
        let Some(data) = library.get(instance.mesh) else { continue };
        let states = cache.cards.entry(instance.entity).or_insert_with(|| {
            data.cards().map(|card| (*card, CardState { rect: None, captured: false, captured_at: 0 })).collect()
        });
        for (index, (card, state)) in states.iter().enumerate() {
            let (axes, extent) = world_axes(card, &instance.world_from_local);
            let center = instance.world_from_local.transform_point3(Vec3::from_array(card.center));
            // Distanza dal box della card (0 dentro).
            let local = camera - center;
            let outside = Vec3::new(
                (local.dot(axes[0]).abs() - extent.x).max(0.0),
                (local.dot(axes[1]).abs() - extent.y).max(0.0),
                (local.dot(axes[2]).abs() - extent.z).max(0.0),
            );
            let distance = outside.length();
            let wanted = atlas::desired_resolution([extent.x, extent.y], distance, atlas::PAGE_SIZE);
            let current = state.rect.map(|r| (r.w, r.h));
            if wanted != current || (wanted.is_some() && !state.captured) {
                // Prima quelle che contano di più per la luce: grandi e vicine.
                let priority = distance * distance / (extent.x * extent.y).max(1e-4);
                requests.push((priority, instance.entity, index as u32, wanted));
            }
        }
    }

    // 3. Richieste in ordine di priorità: prima libera, poi alloca e cattura entro il budget.
    requests.sort_by(|a, b| a.0.total_cmp(&b.0));
    let in_flight: Vec<(Entity, u32)> =
        capture_cameras.iter().filter_map(|(c, ..)| c.job.map(|job| (job.entity, job.card))).collect();
    let cameras = if requests.len() > CAPTURE_BACKLOG { CAPTURE_CAMERAS } else { CAPTURE_CAMERAS_STEADY };
    let mut free_cameras: Vec<usize> = (0..cameras).filter(|i| !busy.contains(i)).collect();
    let mut jobs: Vec<CaptureJob> = Vec::new();
    for (_, entity, card, wanted) in requests {
        let Some(states) = cache.cards.get_mut(&entity) else { continue };
        let (card_data, state) = &mut states[card as usize];
        let current = state.rect.map(|r| (r.w, r.h));
        if wanted != current {
            if wanted.is_some() && free_cameras.is_empty() {
                continue;
            }
            if let Some(rect) = state.rect.take() {
                cache.allocator.free(rect);
            }
            state.captured = false;
            cache.dirty = true;
            if let Some((w, h)) = wanted {
                state.rect = cache.allocator.allocate(w, h);
            }
        }
        let (Some(rect), false) = (state.rect, state.captured) else { continue };
        if free_cameras.is_empty() || in_flight.contains(&(entity, card)) {
            continue;
        }
        let Some(instance) = alive.get(&entity).map(|&i| &scene.instances[i]) else { continue };
        let (axes, _) = world_axes(card_data, &instance.world_from_local);
        free_cameras.pop();
        jobs.push(CaptureJob { entity, card, rect, axes, ready: false, waited: 0 });
    }

    // 3b. Ricattura (R03-20) della card catturata da più tempo. Costa una vista
    //     intera di CPU, quindi ogni frame solo finché serve: le card del primo
    //     giro (quando le pipeline di cattura non erano ancora compilate) e quelle
    //     col materiale cambiato. Le altre ogni `REFRESH_INTERVAL` frame.
    cache.frame = cache.frame.wrapping_add(1);
    if !free_cameras.is_empty() {
        let mut captured = 0u64;
        let oldest = cache
            .cards
            .iter()
            .flat_map(|(entity, states)| states.iter().enumerate().map(move |(i, (_, state))| (*entity, i as u32, state)))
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
            let (axes, _) = world_axes(&cache.cards[&entity][card as usize].0, &instance.world_from_local);
            jobs.push(CaptureJob { entity, card, rect, axes, ready: false, waited: 0 });
        }
    }

    // 4. Le camere di cattura per questo frame.
    let mut jobs = jobs.into_iter();
    for (mut capture, mut camera, mut transform, mut projection) in &mut capture_cameras {
        if capture.job.is_some() {
            continue;
        }
        let Some(job) = jobs.next() else { continue };
        let Some(instance) = alive.get(&job.entity).map(|&i| &scene.instances[i]) else { continue };
        let card = cache.cards[&job.entity][job.card as usize].0;
        let (axes, extent) = world_axes(&card, &instance.world_from_local);
        let center = instance.world_from_local.transform_point3(Vec3::from_array(card.center));
        // Occhio davanti alla card, sguardo verso l'interno della mesh (−normale).
        *transform = Transform::from_translation(center + axes[2] * extent.z)
            .looking_to(-axes[2], axes[1]);
        if let Projection::Orthographic(ortho) = projection.as_mut() {
            ortho.near = 0.0;
            ortho.far = 2.0 * extent.z;
            ortho.scaling_mode = ScalingMode::Fixed { width: 2.0 * extent.x, height: 2.0 * extent.y };
        }
        // Niente viewport: la camera disegna tutta l'immagine 128×128 e la copia
        // ricampiona nel rettangolo della card. Con un viewport parziale gli
        // screenshot della finestra di Bevy 0.20 smettono di arrivare.
        camera.is_active = true;
        trace!(
            "patina: cattura card {} di {:?}: centro {center}, estensione {extent}, assi {axes:?}, {}×{}",
            job.card,
            job.entity,
            job.rect.w,
            job.rect.h
        );
        capture.job = Some(job);
    }
    apply_capture_layers(cache, &capture_cameras, &mut layers, &mut commands);

    if cache.log_timer.elapsed().as_secs_f32() > 2.0 {
        cache.log_timer = std::time::Instant::now();
        let cards: usize = cache.cards.values().map(Vec::len).sum();
        let captured: usize = cache.cards.values().flatten().filter(|(_, s)| s.captured).count();
        debug!(
            "patina surface cache: {cards} card, {captured} catturate, {} pagine su {}, {} catture totali",
            cache.pages_used(),
            cache.allocator.page_count(),
            cache.captured_total
        );
    }
    if cache.dirty {
        cache.dirty = false;
        cache.revision += 1;
        snapshot.cards = cache.cards.clone();
        snapshot.revision = cache.revision;
    }
}

/// I layer di render delle entità in cattura, decisi una volta per frame: il
/// layer originale più quelli delle camere che le stanno catturando (in
/// preparazione o in copia). Le entità che nessuna camera usa più tornano al
/// layer originale.
fn apply_capture_layers(
    cache: &mut SurfaceCache,
    capture_cameras: &Query<(&mut CardCaptureCamera, &mut Camera, &mut Transform, &mut Projection)>,
    layers: &mut Query<Option<&mut RenderLayers>, Without<CardCaptureCamera>>,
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
        if layers.get(entity).is_err() {
            continue;
        }
        match original {
            Some(original) => {
                commands.entity(entity).insert(original);
            }
            None => {
                commands.entity(entity).remove::<RenderLayers>();
            }
        }
    }
    for (entity, extra) in active {
        let Ok(current) = layers.get(entity) else { continue };
        let original = cache.original_layers.entry(entity).or_insert_with(|| current.cloned()).clone();
        let mut wanted = original.unwrap_or_default();
        for layer in extra {
            wanted = wanted.with(layer);
        }
        commands.entity(entity).insert(wanted);
    }
}
