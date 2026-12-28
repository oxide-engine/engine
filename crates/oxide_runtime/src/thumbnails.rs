//! Asset thumbnails for the Content Browser (`oxide.thumbnail.render`).
//!
//! The editor sends a queue of jobs; the game does them two at a time, each in
//! a studio of its own (own render layer, far from the scene) that is torn down when
//! the job is done:
//!
//! - **material**: a sphere with the material, light and environment map as
//!   in the Materia Editor preview;
//! - **model**: the first scene of the glTF, framed whole;
//! - **actor**: all that can be seen of its objects, framed whole;
//! - **effect**: the effect let run to steady state with a clock of its own, then
//!   24 frames 1/12 of a second apart (a two-second
//!   animation that the editor plays under the mouse); the still thumbnail is the
//!   fullest frame.
//!
//! It is rendered at twice the resolution and reduced: soft edges without MSAA.
//! An image is good when there is something in it (not only the background) and it is equal
//! to the previous one, meaning shaders, textures and geometry have arrived; after
//! a few attempts the one that is there is taken. PNGs are written on a separate thread,
//! in the folder the editor indicates (only `thumbnails`).

use crate::studio::{self, ModelParts, StudioModelReady};
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{Hdr, RenderTarget};
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::light::{GeneratedEnvironmentMapLight, NotShadowCaster};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::remote::{BrpError, BrpResult};
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::render::view::Msaa;
use bevy::world_serialization::WorldAsset;
use oxide_protocol::thumbnail::{RenderParams, RenderReply, ThumbnailDone, ThumbnailJob, ThumbnailKind, frame_file, frames_dir};
use oxide_remote::{EditorOnly, parse_params};
use oxide_render::material_graph::preview::{PreviewCamera, environment_cubemap};
use oxide_render::material_graph::{GraphMaterial, GraphMaterials, MaterialState};
use oxide_render::settings::RenderInternal;
use oxide_render::splat::{GaussianSplat, SplatAsset, SplatHandles};
use oxide_render::vfx::{EffectClock, EffectSources, ParticleEffect};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use oxide_platform::time::{Duration, Instant};

/// Studios open at the same time: most of a thumbnail's time is spent
/// waiting (assets, shaders), so several run side by side.
const SLOTS: usize = 6;
/// The layer of the first studio; the others follow it. After the model
/// viewers (`model_preview`, 56–59).
const FIRST_LAYER: usize = 60;
/// Far from the scene (and from the other studios).
const ORIGIN: Vec3 = Vec3::new(0.0, 0.0, -7000.0);
/// It is rendered at this scale and reduced.
const SUPERSAMPLE: u32 = 2;
const BACKGROUND: Color = Color::srgb(0.085, 0.088, 0.098);
/// A job that does not finish within this time fails.
const TIMEOUT: Duration = Duration::from_secs(40);
/// Frames with the camera on before the first read.
const WARM_FRAMES: u32 = 4;
/// After this many different reads the last one is taken.
const MAX_CAPTURES: u32 = 8;
/// Frames per second of the effects animation (the editor shows it this way).
pub const EFFECT_FPS: f32 = 12.0;
/// Frames with the clock stopped before starting an effect: textures and shaders.
const EFFECT_PREPARE: u32 = 30;
/// Steps to steady state: a continuous effect starts already full.
const EFFECT_WARM_STEP: f32 = 1.0 / 30.0;
/// How long the effects of an actor run before its picture.
const ACTOR_EFFECTS: Duration = Duration::from_millis(2500);
/// Finished jobs remembered (the editor asks for them again until it sees them).
const REMEMBER: usize = 1024;
/// Degrees of the three-quarter view.
const YAW: f32 = 35.0;
const PITCH: f32 = 20.0;
const FOV_DEGREES: f32 = 30.0;

#[derive(Component)]
struct ThumbnailCamera;

/// The key and fill lights all studios share (see [`light_studios`]).
#[derive(Component)]
struct ThumbnailLight;

enum Stage {
    /// Files, shaders and scene are loading.
    Loading { since: u32 },
    /// The camera has been on for a few frames before reading.
    Warming(u32),
    /// An actor's effects run since then: fire and smoke are full before the picture.
    Playing(Instant),
    /// Images are read until they are stable.
    Capturing,
    /// Effect: clock stopped, then steady state, then the frames.
    Effect(EffectStage),
    /// The PNG is being written.
    Writing,
}

#[derive(Clone, Copy)]
enum EffectStage {
    Prepare(u32),
    Warm(u32),
    /// The frame being read; the clock step is already given.
    Frame,
}

struct Slot {
    job: ThumbnailJob,
    root: Entity,
    camera: Entity,
    subject: Entity,
    scene: Option<Handle<WorldAsset>>,
    image: Handle<Image>,
    /// Side of the rendered image (before the reduction).
    side: u32,
    started: Instant,
    stage: Stage,
    /// The read in progress and whether it must be removed in this frame.
    reader: Option<Entity>,
    read_now: bool,
    captures: u32,
    last: Option<Vec<u8>>,
    frames: Vec<Vec<u8>>,
    /// A step of the effect clock to give in this frame.
    step: f32,
    /// Where the studio root is: the camera is its child.
    origin: Vec3,
    /// The image read is good: it gets written.
    stable: bool,
    /// Distance of the camera from what it looks at, while the framing is a guess: the
    /// first image tells where the subject is.
    refit: Option<f32>,
}

#[derive(Resource)]
pub struct ThumbnailStudio {
    queue: VecDeque<ThumbnailJob>,
    slots: Vec<Option<Slot>>,
    /// Finished jobs: key → error.
    finished: HashMap<String, Option<String>>,
    finished_order: VecDeque<String>,
    /// PNGs being written.
    writing: HashSet<String>,
    written: (Sender<(String, Option<String>)>, Mutex<Receiver<(String, Option<String>)>>),
    graveyard: Vec<Entity>,
    environment: Option<Handle<Image>>,
    sphere: Option<Handle<Mesh>>,
}

impl Default for ThumbnailStudio {
    fn default() -> Self {
        let (sender, receiver) = channel();
        Self {
            queue: VecDeque::new(),
            slots: (0..SLOTS).map(|_| None).collect(),
            finished: HashMap::default(),
            finished_order: VecDeque::new(),
            writing: HashSet::default(),
            written: (sender, Mutex::new(receiver)),
            graveyard: Vec::new(),
            environment: None,
            sphere: None,
        }
    }
}

impl ThumbnailStudio {
    fn busy(&self, key: &str) -> bool {
        self.writing.contains(key) || self.queue.iter().any(|job| job.key == key) || self.slots.iter().flatten().any(|slot| slot.job.key == key)
    }

    fn working(&self) -> usize {
        self.queue.len() + self.slots.iter().flatten().count()
    }

    fn finish(&mut self, key: String, error: Option<String>) {
        if let Some(error) = &error {
            warn!("thumbnail of {key} not made: {error}");
        }
        if self.finished.insert(key.clone(), error).is_none() {
            self.finished_order.push_back(key);
        }
        while self.finished_order.len() > REMEMBER {
            if let Some(old) = self.finished_order.pop_front() {
                self.finished.remove(&old);
            }
        }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<ThumbnailStudio>().add_observer(receive).add_systems(First, bury).add_systems(Update, (prepare, drive, light_studios).chain());
}

/// `oxide.thumbnail.render`: queues the new jobs and says which are finished.
pub fn render_method(In(params): In<Option<Value>>, mut studio: ResMut<ThumbnailStudio>) -> BrpResult {
    let request: RenderParams = parse_params(params)?;
    let mut finished = Vec::new();
    for job in request.jobs {
        if let Some(error) = studio.finished.get(&job.key) {
            finished.push(ThumbnailDone { key: job.key, error: error.clone() });
            continue;
        }
        if studio.busy(&job.key) {
            continue;
        }
        if let Err(error) = check_job(&job) {
            studio.finish(job.key.clone(), Some(error.clone()));
            finished.push(ThumbnailDone { key: job.key, error: Some(error) });
            continue;
        }
        studio.queue.push_back(job);
    }
    let reply = RenderReply { finished, working: studio.working() };
    serde_json::to_value(reply).map_err(BrpError::internal)
}

/// Only a PNG is written in the thumbnails folder.
fn check_job(job: &ThumbnailJob) -> Result<(), String> {
    let out = Path::new(&job.out);
    let png = out.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
    let folder = out.parent().and_then(Path::file_name).is_some_and(|name| name == "thumbnails");
    if !out.is_absolute() || !png || !folder {
        return Err(format!("{} is not a thumbnail file", job.out));
    }
    if job.path.trim().is_empty() {
        return Err("no asset".into());
    }
    Ok(())
}

fn bury(mut commands: Commands, mut studio: ResMut<ThumbnailStudio>) {
    for entity in std::mem::take(&mut studio.graveyard) {
        if let Ok(mut entity) = commands.get_entity(entity) {
            entity.try_despawn();
        }
    }
}

fn target_image(side: u32) -> Image {
    let mut image = Image::new_target_texture(side, side, TextureFormat::Rgba8UnormSrgb, None);
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    image
}

/// The materials sphere and the environment map, at the first job. A separate
/// system: `drive` reads the meshes (the bounds of the models).
fn prepare(mut studio: ResMut<ThumbnailStudio>, mut images: ResMut<Assets<Image>>, mut meshes: ResMut<Assets<Mesh>>) {
    if studio.queue.is_empty() || studio.sphere.is_some() {
        return;
    }
    studio.environment = Some(images.add(environment_cubemap()));
    let mesh = oxide_render::axes::MeshFromYUp::from_y_up(Sphere::new(0.5).mesh().uv(64, 32));
    studio.sphere = Some(meshes.add(mesh.clone().with_generated_tangents().unwrap_or(mesh)));
}

/// One pair of lights for every studio: their layers follow the studios
/// that light their subject (effects are not lit). One pair per studio would
/// pass Bevy's ten directional lights with a few studios open.
fn light_studios(mut commands: Commands, studio: Res<ThumbnailStudio>, mut lights: Query<&mut RenderLayers, With<ThumbnailLight>>) {
    let mut wanted = RenderLayers::none();
    for (index, slot) in studio.slots.iter().enumerate() {
        // Effects and splats carry their own light.
        if slot.as_ref().is_some_and(|slot| !matches!(slot.job.kind, ThumbnailKind::Effect | ThumbnailKind::Splat)) {
            wanted = wanted.with(FIRST_LAYER + index);
        }
    }
    if lights.is_empty() {
        if studio.slots.iter().all(Option::is_none) {
            return;
        }
        let root = commands.spawn((Name::new("Thumbnail Lights"), Transform::default(), Visibility::default(), RenderInternal, EditorOnly)).id();
        for light in studio::spawn_lights(&mut commands, root, wanted, false) {
            commands.entity(light).insert(ThumbnailLight);
        }
        return;
    }
    for mut layers in &mut lights {
        if *layers != wanted {
            *layers = wanted.clone();
        }
    }
}

#[allow(clippy::too_many_arguments)]
/// What an actor's thumbnail waits for: its models, and the materials of its shapes.
#[derive(SystemParam)]
struct ActorParts<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    failed: Query<'w, 's, &'static ActorFailed>,
    models: Query<'w, 's, Has<StudioModelReady>, With<crate::instances::AssetInstance>>,
    materials: Query<'w, 's, &'static GraphMaterial>,
    effects: Query<'w, 's, (&'static GlobalTransform, &'static ParticleEffect)>,
}

/// The actor could not be read.
#[derive(Component)]
struct ActorFailed(String);

impl ActorParts<'_, '_> {
    fn are_ready(&self, subject: Entity, graph: Option<&GraphMaterials>) -> bool {
        self.children.iter_descendants(subject).all(|part| {
            let material = |material: &GraphMaterial| {
                graph.and_then(|graph| graph.status(&material.material)).is_some_and(|status| status.state != MaterialState::Pending)
            };
            self.models.get(part).unwrap_or(true) && self.materials.get(part).map_or(true, material)
        })
    }

    fn has_effects(&self, subject: Entity) -> bool {
        self.children.iter_descendants(subject).any(|part| self.effects.contains(part))
    }

    /// Where the effects are, for an actor with nothing else to see. As tight as the
    /// picture of an effect: the farthest particles are few and faint.
    fn effects_info(&self, subject: Entity) -> Option<studio::ModelInfo> {
        const TIGHT: f32 = 0.37;
        let mut info = studio::ModelInfo { min: Vec3::INFINITY, max: Vec3::NEG_INFINITY, ..default() };
        for (place, effect) in self.children.iter_descendants(subject).filter_map(|part| self.effects.get(part).ok()) {
            let (center, radius) = effect.definition.bounds();
            let half = radius * TIGHT * place.compute_transform().scale.abs().max_element();
            let center = place.transform_point(Vec3::from_array(center));
            info.min = info.min.min(center - half);
            info.max = info.max.max(center + half);
        }
        info.min.is_finite().then_some(info)
    }
}

#[allow(clippy::too_many_arguments)]
fn drive(
    mut commands: Commands,
    mut studio: ResMut<ThumbnailStudio>,
    mut images: ResMut<Assets<Image>>,
    server: Res<AssetServer>,
    assets: Option<Res<crate::assets::ProjectAssets>>,
    graph: Option<Res<GraphMaterials>>,
    sources: Res<EffectSources>,
    effects: Query<&ParticleEffect>,
    mut clocks: Query<&mut EffectClock>,
    mut cameras: Query<(&mut Camera, &mut Transform), With<ThumbnailCamera>>,
    ready: Query<(), With<StudioModelReady>>,
    parts: ModelParts,
    actors: ActorParts,
    splats: (Res<SplatHandles>, Res<Assets<SplatAsset>>),
) {
    let studio = studio.as_mut();
    // PNGs written.
    let written: Vec<_> = studio.written.1.lock().map(|receiver| receiver.try_iter().collect()).unwrap_or_default();
    for (key, error) in written {
        studio.writing.remove(&key);
        studio.finish(key, error);
    }
    if studio.queue.is_empty() && studio.slots.iter().all(Option::is_none) {
        return;
    }
    let (Some(environment), Some(sphere)) = (studio.environment.clone(), studio.sphere.clone()) else { return };

    for index in 0..SLOTS {
        // ----- a new job in the free studio
        if studio.slots[index].is_none()
            && let Some(job) = studio.queue.pop_front()
        {
            let imported = match job.kind {
                ThumbnailKind::Model => Some(job.path.clone()),
                ThumbnailKind::Splat => Some(oxide_render::splat::runtime_path(&job.path)),
                _ => None,
            };
            if let Some(imported) = imported
                && assets.as_ref().is_some_and(|assets| !assets.contains(&imported))
            {
                studio.finish(job.key, Some(format!("{} is not imported yet", job.path)));
                continue;
            }
            let slot = open(&mut commands, &mut images, &server, assets.as_deref(), job, index, environment.clone(), sphere.clone());
            studio.slots[index] = Some(slot);
            continue;
        }
        let Some(slot) = studio.slots[index].as_mut() else { continue };

        // The read of the previous frame started: remove the component.
        if slot.read_now {
            slot.read_now = false;
            if let Some(reader) = slot.reader {
                commands.entity(reader).remove::<Readback>();
            }
        }
        if slot.started.elapsed() > TIMEOUT {
            let key = slot.job.key.clone();
            let root = slot.root;
            studio.graveyard.push(root);
            studio.slots[index] = None;
            studio.finish(key, Some("timed out".into()));
            continue;
        }
        let Some(slot) = studio.slots[index].as_mut() else { continue };
        let mut active = true;
        let mut failed = None;
        match &mut slot.stage {
            Stage::Loading { since } => {
                *since += 1;
                active = false;
                match slot.job.kind {
                    ThumbnailKind::Material => {
                        match graph.as_ref().and_then(|graph| graph.status(&slot.job.path)).map(|status| &status.state) {
                            // Even with an error: the thumbnail shows the error material.
                            Some(MaterialState::Ready | MaterialState::Failed) => slot.stage = Stage::Warming(WARM_FRAMES),
                            _ => {}
                        }
                    }
                    ThumbnailKind::Model => {
                        let scene = slot.scene.clone().expect("a model has its scene");
                        if server.load_state(&scene).is_failed() {
                            failed = Some("the glTF cannot be loaded".to_owned());
                        } else if ready.contains(slot.subject) && server.is_loaded_with_dependencies(&scene) {
                            // Boxes are computed at the end of the frame: wait a little.
                            active = true;
                            if *since > 3 {
                                match parts.info(slot.subject) {
                                    Some(info) => {
                                        frame_model(&mut cameras, slot.camera, slot.origin, info);
                                        slot.stage = Stage::Warming(WARM_FRAMES);
                                    }
                                    None if *since > 120 => failed = Some("the glTF has no meshes".to_owned()),
                                    None => {}
                                }
                            }
                        } else {
                            *since = 0;
                        }
                    }
                    ThumbnailKind::Actor => {
                        if let Ok(ActorFailed(error)) = actors.failed.get(slot.subject) {
                            failed = Some(error.clone());
                        } else if !actors.are_ready(slot.subject, graph.as_deref()) {
                            *since = 0;
                        } else if *since > 5 {
                            active = true;
                            let model = parts.info(slot.subject);
                            match model.or_else(|| actors.effects_info(slot.subject)) {
                                Some(info) => {
                                    slot.refit = model.is_none().then(|| studio::fit_distance(info.radius(), FOV_DEGREES.to_radians()));
                                    frame_model(&mut cameras, slot.camera, slot.origin, info);
                                    slot.stage = if actors.has_effects(slot.subject) { Stage::Playing(Instant::now()) } else { Stage::Warming(WARM_FRAMES) };
                                }
                                // Only sounds, scripts, volumes: it has its icon.
                                None if *since > 60 => failed = Some("there is nothing to see in it".to_owned()),
                                None => {}
                            }
                        }
                    }
                    ThumbnailKind::Splat => {
                        let (handles, splat_assets) = &splats;
                        match handles.0.get(&slot.subject) {
                            Some((_, handle)) if server.load_state(handle).is_failed() => {
                                failed = Some("the splat cannot be loaded".to_owned());
                            }
                            Some((_, handle)) => {
                                if let Some(asset) = splat_assets.get(handle) {
                                    // The bulk of the cloud, without the floaters.
                                    let (min, max) = asset.core_bounds();
                                    let center = (min + max) * 0.5;
                                    let radius = ((max - min).length() * 0.5).max(0.05);
                                    if let Ok((_, mut transform)) = cameras.get_mut(slot.camera) {
                                        *transform = studio::orbit(center, YAW, PITCH, studio::fit_distance(radius, FOV_DEGREES.to_radians()));
                                    }
                                    // A few more frames: the upload and the pipelines.
                                    slot.stage = Stage::Warming(WARM_FRAMES * 3);
                                }
                            }
                            None => {}
                        }
                    }
                    ThumbnailKind::Effect => {
                        let loaded = sources.0.get(&slot.subject).and_then(|source| {
                            if server.load_state(&source.handle).is_failed() {
                                return Some(Err(()));
                            }
                            source.from_file.as_ref().map(Ok)
                        });
                        match loaded {
                            Some(Err(())) => failed = Some("the effect cannot be loaded".to_owned()),
                            Some(Ok(definition)) => {
                                // Framing as in the Effect Editor, a bit tighter.
                                let (center, radius) = definition.bounds();
                                let distance = (radius * 2.5).clamp(0.5, 120.0);
                                if let Ok((_, mut transform)) = cameras.get_mut(slot.camera) {
                                    *transform = studio::orbit(Vec3::from_array(center), 30.0, 14.0, distance);
                                }
                                slot.stage = Stage::Effect(EffectStage::Prepare(EFFECT_PREPARE));
                            }
                            None => {}
                        }
                    }
                }
            }
            // The material is being read again (its file changed a moment ago):
            // the sphere still has the previous one.
            Stage::Warming(_)
                if slot.job.kind == ThumbnailKind::Material
                    && graph.as_ref().and_then(|graph| graph.status(&slot.job.path)).is_none_or(|status| status.state == MaterialState::Pending) =>
            {
                slot.stage = Stage::Loading { since: 0 };
            }
            Stage::Warming(frames) => {
                *frames = frames.saturating_sub(1);
                if *frames == 0 {
                    slot.stage = Stage::Capturing;
                }
            }
            Stage::Playing(since) => {
                if since.elapsed() > ACTOR_EFFECTS {
                    slot.stage = Stage::Capturing;
                }
            }
            Stage::Capturing if slot.refit.is_some() && slot.last.is_some() => {
                let (distance, image) = (slot.refit.take().unwrap_or_default(), slot.last.take().unwrap_or_default());
                if let (Some(area), Ok((_, mut transform))) = (covered(&image, slot.side / SUPERSAMPLE), cameras.get_mut(slot.camera)) {
                    *transform = refit(&transform, distance, area);
                }
                (slot.captures, slot.stable) = (0, false);
                slot.stage = Stage::Warming(WARM_FRAMES);
            }
            Stage::Capturing => {
                if slot.reader.is_none() {
                    read(&mut commands, slot);
                }
            }
            Stage::Effect(stage) => {
                slot.step = 0.0;
                match *stage {
                    EffectStage::Prepare(frames) => {
                        *stage = if frames > 1 {
                            EffectStage::Prepare(frames - 1)
                        } else {
                            let definition = effects.get(slot.subject).map(|effect| effect.definition.clone()).unwrap_or_default();
                            // A continuous effect starts already full; a burst from the beginning.
                            let warm = match oxide_render::vfx::preview::one_shot_length(&definition) {
                                Some(_) => 0,
                                None => (definition.lifetime()[1].clamp(0.0, 3.0) / EFFECT_WARM_STEP) as u32,
                            };
                            EffectStage::Warm(warm)
                        };
                    }
                    EffectStage::Warm(0) => {
                        *stage = EffectStage::Frame;
                        slot.step = 1.0 / EFFECT_FPS;
                        read(&mut commands, slot);
                    }
                    EffectStage::Warm(steps) => {
                        *stage = EffectStage::Warm(steps - 1);
                        slot.step = EFFECT_WARM_STEP;
                    }
                    EffectStage::Frame => {
                        // The frame arrived (see `receive`): the next one.
                        if slot.reader.is_none() {
                            if slot.frames.len() as u32 >= slot.job.frames.max(1) {
                                active = false;
                                slot.stage = Stage::Writing;
                                write(&mut studio.writing, &studio.written.0, slot);
                            } else {
                                slot.step = 1.0 / EFFECT_FPS;
                                read(&mut commands, slot);
                            }
                        }
                    }
                }
            }
            Stage::Writing => active = false,
        }
        let Some(slot) = studio.slots[index].as_mut() else { continue };
        if let Ok(mut clock) = clocks.get_mut(slot.subject) {
            *clock = EffectClock { dt: slot.step, elapsed: clock.elapsed + slot.step };
        }
        if let Ok((mut camera, _)) = cameras.get_mut(slot.camera)
            && camera.is_active != active
        {
            camera.is_active = active;
        }
        // A stable image (see `receive`): it gets written.
        if matches!(slot.stage, Stage::Capturing) && slot.stable {
            slot.stage = Stage::Writing;
            write(&mut studio.writing, &studio.written.0, slot);
        }
        if let Some(error) = failed {
            let key = slot.job.key.clone();
            studio.graveyard.push(slot.root);
            studio.slots[index] = None;
            studio.finish(key, Some(error));
            continue;
        }
        // The studio of a PNG being written is no longer needed.
        if matches!(slot.stage, Stage::Writing) {
            studio.graveyard.push(slot.root);
            studio.slots[index] = None;
        }
    }
}

/// Builds the studio of a job.
#[allow(clippy::too_many_arguments)]
fn open(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    server: &AssetServer,
    assets: Option<&crate::assets::ProjectAssets>,
    job: ThumbnailJob,
    index: usize,
    environment: Handle<Image>,
    sphere: Handle<Mesh>,
) -> Slot {
    let layer = FIRST_LAYER + index;
    let side = job.size.clamp(16, 512) * SUPERSAMPLE;
    let image = images.add(target_image(side));
    let origin = ORIGIN + Vec3::X * 1000.0 * index as f32;
    let root = commands.spawn((Name::new("Thumbnail Studio"), Transform::from_translation(origin), Visibility::default(), RenderInternal, EditorOnly)).id();
    let render_layers = studio::layers(layer);
    let mut scene = None;
    let subject = match job.kind {
        ThumbnailKind::Material => commands
            .spawn((
                Name::new("Thumbnail Material"),
                Mesh3d(sphere),
                GraphMaterial::new(job.path.clone()),
                Transform::default(),
                NotShadowCaster,
                render_layers.clone(),
                RenderInternal,
                EditorOnly,
                ChildOf(root),
            ))
            .id(),
        ThumbnailKind::Effect => commands
            .spawn((
                Name::new("Thumbnail Effect"),
                ParticleEffect { effect: job.path.clone(), ..default() },
                EffectClock::default(),
                Transform::default(),
                render_layers.clone(),
                RenderInternal,
                EditorOnly,
                ChildOf(root),
            ))
            .id(),
        ThumbnailKind::Model => {
            let (entity, handle) = studio::spawn_model(commands, server, assets, root, &job.path, layer, false);
            scene = Some(handle);
            entity
        }
        ThumbnailKind::Actor => {
            let subject = commands.spawn((Name::new("Thumbnail Actor"), Transform::default(), Visibility::default(), RenderInternal, EditorOnly, ChildOf(root))).id();
            let actor = job.path.clone();
            commands.queue(move |world: &mut World| {
                if let Err(error) = crate::actors::window::show(world, &actor, subject, layer)
                    && let Ok(mut subject) = world.get_entity_mut(subject)
                {
                    subject.insert(ActorFailed(error));
                }
            });
            subject
        }
        ThumbnailKind::Splat => commands
            .spawn((
                Name::new("Thumbnail Splat"),
                GaussianSplat { splat: job.path.clone(), ..default() },
                Transform::default(),
                render_layers.clone(),
                RenderInternal,
                EditorOnly,
                ChildOf(root),
            ))
            .id(),
    };
    let fov = FOV_DEGREES.to_radians();
    let eye = match job.kind {
        // The sphere (radius 0.5) fills the image.
        ThumbnailKind::Material => studio::orbit(Vec3::ZERO, YAW, PITCH, studio::fit_distance(0.5, fov) * 0.97),
        _ => studio::orbit(Vec3::ZERO, YAW, PITCH, 4.0),
    };
    let mut camera = commands.spawn((
        (Name::new("Thumbnail Camera"), ThumbnailCamera, PreviewCamera, RenderInternal, EditorOnly, Camera3d::default()),
        Camera { order: -95, clear_color: ClearColorConfig::Custom(BACKGROUND), is_active: false, ..default() },
        RenderTarget::Image(image.clone().into()),
        Msaa::Off,
        Tonemapping::TonyMcMapface,
        Projection::Perspective(PerspectiveProjection { fov, aspect_ratio: 1.0, near: 0.02, ..default() }),
        eye,
        render_layers,
        ChildOf(root),
    ));
    match job.kind {
        // Soft particles read the depth.
        ThumbnailKind::Effect => {
            camera.insert((Hdr, DepthPrepass));
        }
        ThumbnailKind::Actor => {
            camera.insert((Hdr, DepthPrepass, GeneratedEnvironmentMapLight { environment_map: environment, intensity: 600.0, ..default() }));
        }
        _ => {
            camera.insert(GeneratedEnvironmentMapLight { environment_map: environment, intensity: 600.0, ..default() });
        }
    }
    let camera = camera.id();
    let stage = Stage::Loading { since: 0 };
    Slot {
        job,
        root,
        camera,
        subject,
        scene,
        image,
        side,
        started: Instant::now(),
        stage,
        reader: None,
        read_now: false,
        captures: 0,
        last: None,
        frames: Vec::new(),
        step: 0.0,
        origin,
        stable: false,
        refit: None,
    }
}

/// Frames the whole model, three-quarter view. The bounds are in the world, the
/// camera is a child of the studio root (in `origin`).
fn frame_model(cameras: &mut Query<(&mut Camera, &mut Transform), With<ThumbnailCamera>>, camera: Entity, origin: Vec3, info: studio::ModelInfo) {
    let Ok((_, mut transform)) = cameras.get_mut(camera) else { return };
    let distance = studio::fit_distance(info.radius(), FOV_DEGREES.to_radians());
    *transform = studio::orbit(info.center() - origin, YAW, PITCH, distance);
}

/// Reads the image of this frame.
fn read(commands: &mut Commands, slot: &mut Slot) {
    let reader = commands.spawn((Name::new("Thumbnail Readback"), Readback::texture(slot.image.clone()), RenderInternal, EditorOnly, ChildOf(slot.root))).id();
    slot.reader = Some(reader);
    slot.read_now = true;
}

fn receive(event: On<ReadbackComplete>, mut studio: ResMut<ThumbnailStudio>) {
    let studio = studio.as_mut();
    let Some(slot) = studio.slots.iter_mut().flatten().find(|slot| slot.reader == Some(event.entity)) else { return };
    studio.graveyard.push(event.entity);
    slot.reader = None;
    let Some(pixels) = studio::unpad(&event.data, slot.side, slot.side) else { return };
    let small = downsample(&pixels, slot.side, SUPERSAMPLE);
    match slot.stage {
        Stage::Effect(EffectStage::Frame) => slot.frames.push(small),
        Stage::Capturing => {
            if is_uniform(&small) {
                // Only the background: the subject is not drawn yet.
                return;
            }
            slot.captures += 1;
            let stable = slot.last.as_ref() == Some(&small);
            slot.last = Some(small);
            slot.stable = stable || slot.captures >= MAX_CAPTURES;
        }
        _ => {}
    }
}

/// Writes the PNGs on a separate thread.
fn write(writing: &mut HashSet<String>, done: &Sender<(String, Option<String>)>, slot: &mut Slot) {
    let job = slot.job.clone();
    let size = slot.side / SUPERSAMPLE;
    let frames = std::mem::take(&mut slot.frames);
    let still = slot.last.take();
    writing.insert(job.key.clone());
    let done = done.clone();
    std::thread::spawn(move || {
        let result = write_files(&job, size, still, frames).err().map(|error| format!("{error:#}"));
        let _ = done.send((job.key, result));
    });
}

fn write_files(job: &ThumbnailJob, size: u32, still: Option<Vec<u8>>, frames: Vec<Vec<u8>>) -> std::io::Result<()> {
    let out = PathBuf::from(&job.out);
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let poster = if frames.is_empty() {
        still.ok_or_else(|| std::io::Error::other("no image"))?
    } else {
        let dir = frames_dir(&out);
        std::fs::create_dir_all(&dir)?;
        for (index, frame) in frames.iter().enumerate() {
            write_png(&frame_file(&dir, index as u32), size, frame)?;
        }
        frames.iter().max_by_key(|frame| coverage(frame)).cloned().unwrap_or_default()
    };
    // The thumbnail file last: when it is there, everything is there.
    write_png(&out, size, &poster)
}

fn write_png(file: &Path, size: u32, rgba: &[u8]) -> std::io::Result<()> {
    let tmp = file.with_extension("tmp");
    {
        let writer = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        let mut encoder = png::Encoder::new(writer, size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
        writer.write_image_data(rgba).map_err(std::io::Error::other)?;
    }
    std::fs::rename(&tmp, file)
}

/// Average of `factor`×`factor` blocks (RGBA8).
fn downsample(pixels: &[u8], side: u32, factor: u32) -> Vec<u8> {
    let (side, factor) = (side as usize, factor.max(1) as usize);
    let small = side / factor;
    let mut out = Vec::with_capacity(small * small * 4);
    for y in 0..small {
        for x in 0..small {
            let mut sum = [0u32; 4];
            for dy in 0..factor {
                for dx in 0..factor {
                    let at = ((y * factor + dy) * side + x * factor + dx) * 4;
                    for (channel, total) in sum.iter_mut().enumerate() {
                        *total += u32::from(pixels[at + channel]);
                    }
                }
            }
            let count = (factor * factor) as u32;
            out.extend(sum.iter().map(|total| ((total + count / 2) / count) as u8));
        }
    }
    out
}

/// All pixels equal: there is only the background.
fn is_uniform(rgba: &[u8]) -> bool {
    let Some(first) = rgba.first_chunk::<4>() else { return true };
    rgba.chunks_exact(4).all(|pixel| pixel == first)
}

/// Where the subject is in an image, from -1 to 1 rightwards and upwards: the box of what
/// shows well, without the few faintest pixels at its edges.
fn covered(rgba: &[u8], side: u32) -> Option<(Vec2, Vec2)> {
    let background = rgba.first_chunk::<4>()?;
    let shows = |pixel: &[u8]| pixel.iter().zip(background).any(|(a, b)| a.abs_diff(*b) > 40);
    let (mut columns, mut rows) = (vec![0u32; side as usize], vec![0u32; side as usize]);
    for (at, _) in rgba.chunks_exact(4).enumerate().filter(|(_, pixel)| shows(pixel)) {
        columns[at % side as usize] += 1;
        rows[at / side as usize] += 1;
    }
    let range = |counts: &[u32]| {
        let edge = counts.iter().sum::<u32>() / 100;
        let past_edge = || {
            let mut sum = 0;
            move |count: &u32| {
                sum += count;
                sum > edge
            }
        };
        let (low, high) = (counts.iter().position(past_edge())?, counts.len() - counts.iter().rev().position(past_edge())?);
        Some((low as f32 / side as f32 * 2.0 - 1.0, high as f32 / side as f32 * 2.0 - 1.0))
    };
    let ((left, right), (top, bottom)) = (range(&columns)?, range(&rows)?);
    Some((Vec2::new(left, -bottom), Vec2::new(right, -top)))
}

/// The camera moved so that this area of its picture fills it.
fn refit(camera: &Transform, distance: f32, (min, max): (Vec2, Vec2)) -> Transform {
    const FILL: f32 = 0.85;
    let half = distance * (FOV_DEGREES.to_radians() * 0.5).tan();
    let center = (min + max) * 0.5 * half;
    let closer = ((max - min).max_element() * 0.5 / FILL).clamp(0.05, 1.5);
    let look = oxide_render::axes::look_direction(camera.rotation);
    let aside = oxide_render::axes::look_right(camera.rotation) * center.x + camera.up() * center.y;
    camera.with_translation(camera.translation + aside + look * distance * (1.0 - closer))
}

/// How many pixels are not the background (the one in the top left corner).
fn coverage(rgba: &[u8]) -> usize {
    let Some(first) = rgba.first_chunk::<4>() else { return 0 };
    rgba.chunks_exact(4).filter(|pixel| pixel.iter().zip(first).any(|(a, b)| a.abs_diff(*b) > 6)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// System parameters do not trample each other (in a game it would be a panic at startup).
    #[test]
    fn systems_have_disjoint_access() {
        let mut world = World::new();
        let mut prepare = IntoSystem::into_system(prepare);
        prepare.initialize(&mut world);
        let mut drive = IntoSystem::into_system(drive);
        drive.initialize(&mut world);
        let mut light = IntoSystem::into_system(light_studios);
        light.initialize(&mut world);
    }

    #[test]
    fn every_studio_has_render_layers() {
        // `RenderLayers::layer` panics past layer 63.
        for index in 0..SLOTS {
            assert!(studio::layers(FIRST_LAYER + index).intersects(&studio::layers(FIRST_LAYER + index)));
        }
    }

    fn job(out: &str) -> ThumbnailJob {
        ThumbnailJob { key: "k".into(), kind: ThumbnailKind::Material, path: "m.oxmat".into(), out: out.into(), size: 128, frames: 0 }
    }

    #[test]
    fn only_png_files_in_the_thumbnail_folder() {
        assert!(check_job(&job("C:/p/.oxide/thumbnails/k.png")).is_ok());
        assert!(check_job(&job("C:/p/.oxide/thumbnails/k.exe")).is_err());
        assert!(check_job(&job("C:/Windows/k.png")).is_err());
        assert!(check_job(&job("thumbnails/k.png")).is_err());
    }

    #[test]
    fn downsampling_averages_blocks() {
        let mut pixels = vec![0u8; 4 * 4 * 4];
        for pixel in pixels.chunks_exact_mut(4).take(2) {
            pixel.copy_from_slice(&[200, 100, 0, 255]);
        }
        let small = downsample(&pixels, 4, 2);
        assert_eq!(small.len(), 2 * 2 * 4);
        assert_eq!(&small[..4], &[100, 50, 0, 128]);
    }

    #[test]
    fn the_camera_goes_where_the_subject_is() {
        // 8 x 8, with a bright square in the lower right quarter.
        let image: Vec<u8> = (0..64).flat_map(|at| if at % 8 >= 4 && at / 8 >= 4 { [200, 200, 200, 255] } else { [10, 10, 12, 255] }).collect();
        let area = covered(&image, 8).unwrap();
        assert_eq!(area, (Vec2::new(0.0, -1.0), Vec2::new(1.0, 0.0)));
        assert_eq!(covered(&[10, 10, 12, 255].repeat(64), 8), None);
        // Looking along +X, the right of the picture is +Y.
        let camera = Transform::from_xyz(-10.0, 0.0, 0.0).looking_at(Vec3::ZERO, oxide_render::axes::UP);
        let moved = refit(&camera, 10.0, area).translation;
        assert!(moved.x > -10.0 && moved.x < 0.0 && moved.y > 0.0 && moved.z < 0.0, "{moved}");
    }

    #[test]
    fn the_fullest_frame_is_the_poster() {
        let empty = [10u8, 10, 12, 255].repeat(4);
        let mut full = empty.clone();
        full[4..8].copy_from_slice(&[250, 120, 30, 255]);
        full[8..12].copy_from_slice(&[250, 120, 30, 255]);
        assert!(is_uniform(&empty) && !is_uniform(&full));
        assert_eq!((coverage(&empty), coverage(&full)), (0, 2));
    }

    #[test]
    fn writes_the_frames_then_the_poster() {
        let dir = std::env::temp_dir().join(format!("oxide-thumbnails-{}", std::process::id())).join("thumbnails");
        let out = dir.join("fx.png");
        let mut job = job(out.to_str().unwrap());
        job.frames = 2;
        let frame = [40u8, 40, 40, 255].repeat(4);
        write_files(&job, 2, None, vec![frame.clone(), frame]).unwrap();
        assert!(out.is_file() && frame_file(&frames_dir(&out), 1).is_file());
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
