//! Anteprima dell'Asset Editor: il modello animato in uno "studio" fuori
//! dalla scena (sotto il livello, sul render layer 29 che solo la camera
//! dell'anteprima vede), ripreso su un'immagine che torna sulla CPU (readback
//! della GPU), compressa in JPEG in un thread di lavoro e data all'editor con
//! `oxide.animation.preview.frame`.
//!
//! Lo studio è `EditorOnly` e i nodi del modello sono `AssetPart`: niente
//! Outliner, niente scene salvate. Anima con il tempo reale: si vede anche con
//! la simulazione in pausa.

use crate::animator::{Animator, AnimatorRuntime, preview_clip};
use crate::machine::ClipCursor;
use bevy::asset::RenderAssetUsages;
use bevy::camera::RenderTarget;
use bevy::camera::visibility::RenderLayers;
use bevy::gltf::GltfAssetLabel;
use bevy::prelude::*;
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use bevy::world_serialization::{WorldAssetRoot, WorldInstanceReady};
use oxide_remote::{AssetPart, EditorOnly};
use std::sync::Arc;

/// Il render layer dello studio.
pub const PREVIEW_LAYER: usize = 29;
/// Lontano dalla scena: niente ombre o luce del livello.
const STUDIO_ORIGIN: Vec3 = Vec3::new(0.0, -5000.0, 0.0);
/// Immagini al secondo inviate all'editor, al massimo.
const MAX_FPS: f64 = 24.0;

/// La camera dell'anteprima (il runtime la tiene fuori dalle impostazioni di
/// rendering della scena).
#[derive(Component)]
pub struct AnimPreviewCamera;

#[derive(Component)]
pub struct AnimPreviewModel;

#[derive(Resource)]
pub struct AnimPreview {
    pub open: bool,
    pub key: String,
    pub model_path: String,
    pub root: Option<Entity>,
    pub model: Option<Entity>,
    pub camera: Option<Entity>,
    pub image: Handle<Image>,
    pub size: UVec2,
    /// Gradi intorno al personaggio, gradi sull'orizzonte, metri.
    pub orbit: Vec3,
    pub in_place: bool,
    pub clip: Option<String>,
    pub looping: bool,
    pub playing: bool,
    pub frame: u64,
    pub jpeg: Arc<String>,
    pub error: Option<String>,
    raw: Option<Vec<u8>>,
    last_encode: f64,
    task: Option<Task<Option<String>>>,
}

impl Default for AnimPreview {
    fn default() -> Self {
        Self {
            open: false,
            key: String::new(),
            model_path: String::new(),
            root: None,
            model: None,
            camera: None,
            image: Handle::default(),
            size: UVec2::new(640, 400),
            orbit: Vec3::new(30.0, 8.0, 3.4),
            in_place: true,
            clip: None,
            looping: true,
            playing: true,
            frame: 0,
            jpeg: Arc::new(String::new()),
            error: None,
            raw: None,
            last_encode: 0.0,
            task: None,
        }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<AnimPreview>()
        .add_systems(Update, (frame_camera, follow_preview_settings, encode_frames))
        .add_observer(mark_preview_parts);
}

/// Apre (o riapre) lo studio con un grafo o un modello.
pub fn open(world: &mut World, key: String, model_path: String, size: UVec2) {
    close(world);
    let size = UVec2::new(size.x.clamp(64, 2048).div_ceil(64) * 64, size.y.clamp(64, 2048));
    let image = {
        let mut image = Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None);
        image.asset_usage = RenderAssetUsages::default();
        // Il readback copia la texture in un buffer: serve COPY_SRC.
        image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
        world.resource_mut::<Assets<Image>>().add(image)
    };
    let scene = world.resource::<AssetServer>().load(GltfAssetLabel::Scene(0).from_asset(model_path.clone()));
    let layer = RenderLayers::layer(PREVIEW_LAYER);
    let (ground_mesh, ground_material) = {
        let mesh = world.resource_mut::<Assets<Mesh>>().add(Plane3d::default().mesh().size(8.0, 8.0));
        let material = world.resource_mut::<Assets<StandardMaterial>>().add(StandardMaterial {
            base_color: Color::srgb(0.32, 0.33, 0.35),
            perceptual_roughness: 0.9,
            ..default()
        });
        (mesh, material)
    };
    let root = world.spawn((Name::new("Animation Preview"), Transform::from_translation(STUDIO_ORIGIN), Visibility::default(), EditorOnly)).id();
    let model = world
        .spawn((
            Name::new("Preview Model"),
            Transform::default(),
            Visibility::default(),
            WorldAssetRoot(scene),
            Animator::new(key.clone()),
            AnimPreviewModel,
            EditorOnly,
            ChildOf(root),
        ))
        .id();
    world.spawn((Name::new("Preview Ground"), Mesh3d(ground_mesh), MeshMaterial3d(ground_material), Transform::default(), layer.clone(), EditorOnly, ChildOf(root)));
    world.spawn((
        Name::new("Preview Key Light"),
        DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_rotation(Quat::from_euler(EulerRot::YXZ, 0.6, -0.9, 0.0)),
        layer.clone(),
        EditorOnly,
        ChildOf(root),
    ));
    world.spawn((
        Name::new("Preview Fill Light"),
        PointLight { intensity: 250_000.0, range: 20.0, shadow_maps_enabled: false, ..default() },
        Transform::from_xyz(-2.5, 2.5, 2.5),
        layer.clone(),
        EditorOnly,
        ChildOf(root),
    ));
    let camera = world
        .spawn((
            Name::new("Preview Camera"),
            Camera3d::default(),
            Camera { order: -20, clear_color: ClearColorConfig::Custom(Color::srgb(0.13, 0.135, 0.145)), ..default() },
            RenderTarget::Image(image.clone().into()),
            Transform::default(),
            layer,
            AnimPreviewCamera,
            EditorOnly,
            Readback::texture(image.clone()),
            ChildOf(root),
        ))
        .observe(receive_frame)
        .id();
    let mut preview = world.resource_mut::<AnimPreview>();
    preview.open = true;
    preview.key = key;
    preview.model_path = model_path;
    preview.root = Some(root);
    preview.model = Some(model);
    preview.camera = Some(camera);
    preview.image = image;
    preview.size = size;
    preview.frame = 0;
    preview.jpeg = Arc::new(String::new());
    preview.raw = None;
    preview.task = None;
    preview.clip = None;
    preview.playing = true;
    preview.error = None;
}

pub fn close(world: &mut World) {
    let root = world.resource_mut::<AnimPreview>().root.take();
    if let Some(root) = root
        && let Ok(entity) = world.get_entity_mut(root)
    {
        entity.despawn();
    }
    let mut preview = world.resource_mut::<AnimPreview>();
    preview.open = false;
    preview.model = None;
    preview.camera = None;
    preview.raw = None;
    preview.task = None;
}

/// I nodi della scena del modello vanno sul layer dello studio e restano
/// fuori da Outliner e scene.
fn mark_preview_parts(
    ready: On<WorldInstanceReady>,
    models: Query<(), With<AnimPreviewModel>>,
    children: Query<&Children>,
    mut commands: Commands,
) {
    let model = ready.entity;
    if models.get(model).is_err() {
        return;
    }
    for part in children.iter_descendants(model) {
        commands.entity(part).insert((AssetPart { instance: model }, RenderLayers::layer(PREVIEW_LAYER)));
    }
}

fn receive_frame(frame: On<ReadbackComplete>, mut preview: ResMut<AnimPreview>) {
    if preview.open {
        preview.raw = Some(frame.data.clone());
    }
}

/// La camera gira intorno al personaggio (che resta sul posto).
fn frame_camera(preview: Res<AnimPreview>, mut cameras: Query<&mut Transform, With<AnimPreviewCamera>>) {
    let Some(camera) = preview.camera else { return };
    let Ok(mut transform) = cameras.get_mut(camera) else { return };
    let [yaw, pitch, distance] = preview.orbit.to_array();
    let focus = Vec3::new(0.0, 0.95, 0.0);
    let dir = Quat::from_euler(EulerRot::YXZ, yaw.to_radians(), -pitch.to_radians(), 0.0) * Vec3::Z;
    let wanted = Transform::from_translation(focus + dir * distance.max(0.5)).looking_at(focus, Vec3::Y);
    if *transform != wanted {
        *transform = wanted;
    }
}

/// Tempo reale, sul posto, clip singola, pausa: dallo stato dell'anteprima.
fn follow_preview_settings(preview: Res<AnimPreview>, mut models: Query<(&mut Animator, &mut AnimatorRuntime), With<AnimPreviewModel>>) {
    for (mut animator, mut runtime) in &mut models {
        runtime.real_time = true;
        runtime.in_place = preview.in_place;
        if animator.paused == preview.playing {
            animator.paused = !preview.playing;
        }
        if runtime.compiled.is_none() {
            continue;
        }
        let wanted = preview.clip.as_deref();
        let current = runtime.machine.preview.map(|(c, _)| runtime.compiled.as_ref().map(|g| g.clips[c].name.clone()).unwrap_or_default());
        if current.as_deref() != wanted {
            preview_clip(&mut runtime, wanted);
        }
        // Una clip in anteprima senza loop si ferma alla fine (o riparte).
        if let (Some((index, cursor)), Some(compiled)) = (runtime.machine.preview, runtime.compiled.clone()) {
            let duration = compiled.clips[index].duration;
            if preview.looping && !compiled.machine.clips[index].looping && cursor.time >= duration && preview.playing {
                runtime.machine.preview = Some((index, ClipCursor::default()));
            }
        }
    }
}

/// Comprime l'ultima immagine in JPEG su un thread di lavoro.
fn encode_frames(time: Res<Time<Real>>, mut preview: ResMut<AnimPreview>) {
    if let Some(task) = preview.task.as_mut()
        && let Some(result) = block_on(poll_once(task))
    {
        preview.task = None;
        if let Some(jpeg) = result {
            preview.jpeg = Arc::new(jpeg);
            preview.frame += 1;
        }
    }
    if !preview.open || preview.task.is_some() {
        return;
    }
    let now = time.elapsed_secs_f64();
    if now - preview.last_encode < 1.0 / MAX_FPS {
        return;
    }
    let Some(raw) = preview.raw.take() else { return };
    preview.last_encode = now;
    let size = preview.size;
    preview.task = Some(AsyncComputeTaskPool::get().spawn(async move { encode_jpeg(&raw, size.x, size.y) }));
}

/// RGBA (righe eventualmente allineate) → JPEG in base64.
pub fn encode_jpeg(raw: &[u8], width: u32, height: u32) -> Option<String> {
    use base64::Engine;
    let row = width as usize * 4;
    let stride = if height > 0 { raw.len() / height as usize } else { 0 };
    if stride < row {
        return None;
    }
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for y in 0..height as usize {
        let line = &raw[y * stride..y * stride + row];
        for px in line.chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
        }
    }
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
    encoder.encode(&rgb, width, height, image::ExtendedColorType::Rgb8).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(out))
}
