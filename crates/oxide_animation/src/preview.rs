//! Anteprima dell'Asset Editor: il modello animato in uno "studio" fuori
//! dalla scena (sotto il livello, sul render layer 29 che solo la camera
//! dell'anteprima vede), ripreso su un'immagine grande quanto il pannello che
//! torna sulla CPU (readback della GPU) e passa all'editor in memoria condivisa
//! (`oxide_protocol::shared_image`). `oxide.animation.preview.frame` dice dove.
//! Se l'editor smette di chiedere immagini lo studio non si rende più.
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
use bevy::world_serialization::{WorldAssetRoot, WorldInstanceReady};
use oxide_axes::{UP, look_angles, look_direction};
use oxide_protocol::animation::PreviewShow;
use oxide_protocol::shared_image::SharedImageWriter;
use oxide_remote::{AssetPart, EditorOnly};
use std::f32::consts::PI;
use std::time::{Duration, Instant};

/// Il render layer dello studio.
pub const PREVIEW_LAYER: usize = 29;
/// Far below the scene: no shadows or light of the level.
const STUDIO_ORIGIN: Vec3 = Vec3::new(0.0, 0.0, -5000.0);
/// Immagini al secondo inviate all'editor, al massimo.
const MAX_FPS: f64 = 30.0;
/// Dopo quanto tempo senza richieste lo studio smette di rendere.
const WATCHED_FOR: Duration = Duration::from_millis(1500);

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
    /// Degrees around the character (0: in front of it; positive: the camera
    /// moves to its own right), degrees above the horizon, metres.
    pub orbit: Vec3,
    pub in_place: bool,
    pub clip: Option<String>,
    pub looping: bool,
    pub playing: bool,
    pub frame: u64,
    pub error: Option<String>,
    pub show: PreviewShow,
    /// L'osso evidenziato.
    pub bone: Option<String>,
    shared: Option<SharedImageWriter>,
    /// Per dare un nome nuovo a ogni blocco condiviso.
    blocks: u32,
    last_readback: f64,
    last_request: Option<Instant>,
}

impl AnimPreview {
    /// Il blocco con l'ultima immagine, se ce n'è una. Chi lo chiede la sta
    /// guardando: lo studio continua a rendere.
    pub fn watch(&mut self) -> String {
        self.last_request = Some(Instant::now());
        self.shared.as_ref().filter(|_| self.frame > 0).map(|shared| shared.name().to_owned()).unwrap_or_default()
    }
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
            size: DEFAULT_SIZE,
            orbit: Vec3::new(30.0, 8.0, 3.4),
            in_place: true,
            clip: None,
            looping: true,
            playing: true,
            frame: 0,
            error: None,
            show: PreviewShow::default(),
            bone: None,
            shared: None,
            blocks: 0,
            last_readback: 0.0,
            last_request: None,
        }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<AnimPreview>()
        .add_systems(Update, (frame_camera, follow_preview_settings, show_mesh, request_frames))
        .add_observer(mark_preview_parts);
}

pub const DEFAULT_SIZE: UVec2 = UVec2::new(960, 600);

/// L'immagine su cui rende la camera e il blocco condiviso che la porta
/// all'editor, della dimensione chiesta.
fn new_target(world: &mut World, size: UVec2) -> Handle<Image> {
    let size = size.clamp(UVec2::splat(64), UVec2::splat(4096));
    // BGRA come la vuole l'interfaccia dell'editor: nessuna conversione.
    let mut image = Image::new_target_texture(size.x, size.y, TextureFormat::Bgra8UnormSrgb, None);
    image.asset_usage = RenderAssetUsages::default();
    // Il readback copia la texture in un buffer: serve COPY_SRC.
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let image = world.resource_mut::<Assets<Image>>().add(image);
    let mut preview = world.resource_mut::<AnimPreview>();
    preview.blocks += 1;
    let name = format!("Local\\OxideAnimPreview-{}-{}", std::process::id(), preview.blocks);
    match SharedImageWriter::new(&name, size.x, size.y) {
        Ok(shared) => preview.shared = Some(shared),
        Err(err) => error!("the preview image cannot be shared with the editor: {err}"),
    }
    preview.size = size;
    preview.frame = 0;
    preview.image = image.clone();
    image
}

/// Cambia la dimensione dell'immagine (il pannello è stato ridimensionato).
pub fn resize(world: &mut World, size: UVec2) {
    let preview = world.resource::<AnimPreview>();
    let Some(camera) = preview.camera else { return };
    if size == preview.size {
        return;
    }
    let image = new_target(world, size);
    if let Ok(mut camera) = world.get_entity_mut(camera) {
        camera.remove::<Readback>().insert(RenderTarget::Image(image.into()));
    }
}

/// Apre (o riapre) lo studio con un grafo o un modello.
pub fn open(world: &mut World, key: String, model_path: String, size: UVec2) {
    close(world);
    let image = new_target(world, size);
    let scene = world.resource::<AssetServer>().load(GltfAssetLabel::Scene(0).from_asset(model_path.clone()));
    let layer = RenderLayers::layer(PREVIEW_LAYER);
    let (ground_mesh, ground_material) = {
        let mesh = world.resource_mut::<Assets<Mesh>>().add(Plane3d::new(UP, Vec2::splat(4.0)));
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
        // From above, in front of the character and to its left.
        Transform::from_rotation(look_angles(PI - 0.6, -0.9)),
        layer.clone(),
        EditorOnly,
        ChildOf(root),
    ));
    world.spawn((
        Name::new("Preview Fill Light"),
        PointLight { intensity: 250_000.0, range: 20.0, shadow_maps_enabled: false, ..default() },
        Transform::from_xyz(2.5, 2.5, 2.5),
        layer.clone(),
        EditorOnly,
        ChildOf(root),
    ));
    let camera = world
        .spawn((
            Name::new("Preview Camera"),
            Camera3d::default(),
            // Le impostazioni di rendering della scena non toccano lo studio.
            bevy::anti_alias::smaa::Smaa::default(),
            Camera { order: -20, clear_color: ClearColorConfig::Custom(Color::srgb(0.13, 0.135, 0.145)), ..default() },
            RenderTarget::Image(image.into()),
            Transform::default(),
            layer,
            AnimPreviewCamera,
            EditorOnly,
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
    preview.last_request = Some(Instant::now());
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
    preview.shared = None;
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
    let UVec2 { x: width, y: height } = preview.size;
    let stride = frame.data.len() / height as usize;
    // Lo sfondo è opaco: con alpha 0 la camera non ha ancora reso (primo frame
    // dopo l'apertura o un ridimensionamento) e l'editor tiene l'immagine che ha.
    if !preview.open || frame.data.get(3).is_none_or(|alpha| *alpha == 0) {
        return;
    }
    let number = preview.frame + 1;
    // Una lettura della dimensione di prima non ci sta: si scarta.
    let fits = frame.data.len() % height as usize == 0 && (stride == (width as usize * 4).next_multiple_of(256) || stride == width as usize * 4);
    if fits && preview.shared.as_mut().is_some_and(|shared| shared.write(number, width, height, stride, &frame.data)) {
        preview.frame = number;
    }
}

/// Chiede alla GPU un'immagine ogni tanto (il componente resta per un solo
/// frame) e spegne la camera se l'editor non guarda.
fn request_frames(
    time: Res<Time<Real>>,
    mut preview: ResMut<AnimPreview>,
    mut cameras: Query<(&mut Camera, Has<Readback>), With<AnimPreviewCamera>>,
    mut commands: Commands,
) {
    let Some(entity) = preview.camera else { return };
    let Ok((mut camera, reading)) = cameras.get_mut(entity) else { return };
    let watched = preview.last_request.is_some_and(|last| last.elapsed() < WATCHED_FOR);
    if camera.is_active != watched {
        camera.is_active = watched;
    }
    let now = time.elapsed_secs_f64();
    if reading {
        commands.entity(entity).remove::<Readback>();
    } else if watched && now - preview.last_readback >= 0.9 / MAX_FPS {
        preview.last_readback = now;
        commands.entity(entity).insert(Readback::texture(preview.image.clone()));
    }
}

/// "Show › Mesh": nasconde le mesh del modello, non le ossa.
fn show_mesh(preview: Res<AnimPreview>, mut meshes: Query<(&AssetPart, &mut Visibility), With<Mesh3d>>) {
    let Some(model) = preview.model else { return };
    let wanted = if preview.show.mesh { Visibility::Inherited } else { Visibility::Hidden };
    for (part, mut visibility) in &mut meshes {
        if part.instance == model {
            visibility.set_if_neq(wanted);
        }
    }
}

/// Where the camera stands for an orbit (see [`AnimPreview::orbit`]).
fn orbit_transform(orbit: Vec3) -> Transform {
    let [yaw, pitch, distance] = orbit.to_array();
    let focus = UP * 0.95;
    let from_focus = look_direction(look_angles(-yaw.to_radians(), pitch.to_radians()));
    Transform::from_translation(focus + from_focus * distance.max(0.5)).looking_at(focus, UP)
}

/// La camera gira intorno al personaggio (che resta sul posto).
fn frame_camera(preview: Res<AnimPreview>, mut cameras: Query<&mut Transform, With<AnimPreviewCamera>>) {
    let Some(camera) = preview.camera else { return };
    let Ok(mut transform) = cameras.get_mut(camera) else { return };
    let wanted = orbit_transform(preview.orbit);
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

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_axes::{LEFT, RIGHT, look_right};

    /// The studio opens in front of the character (+X); a positive orbit
    /// moves the camera to the right of its picture, which is the left side of
    /// a character seen from the front.
    #[test]
    fn the_orbit_goes_around_the_front() {
        let front = orbit_transform(Vec3::new(0.0, 0.0, 3.0));
        assert!(front.translation.abs_diff_eq(Vec3::new(3.0, 0.0, 0.95), 1e-5), "{front:?}");
        assert!(look_right(front.rotation).abs_diff_eq(LEFT, 1e-5));
        let side = orbit_transform(Vec3::new(90.0, 0.0, 3.0));
        assert!((side.translation - UP * 0.95).abs_diff_eq(LEFT * 3.0, 1e-5), "{side:?}");
        assert!(look_direction(side.rotation).abs_diff_eq(RIGHT, 1e-5));
        assert!(orbit_transform(Vec3::new(30.0, 8.0, 3.4)).translation.z > 0.95 + 0.4);
    }
}
