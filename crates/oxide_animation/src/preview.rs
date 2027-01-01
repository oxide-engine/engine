//! Asset Editor preview: the animated model in a "studio" outside
//! the scene (below the level, on render layer 29 which only the preview
//! camera sees), shot onto an image as large as the panel that
//! comes back to the CPU (GPU readback) and goes to the editor in shared memory
//! (`oxide_protocol::shared_image`). `oxide.animation.preview.frame` says where.
//! If the editor stops asking for images the studio stops rendering.
//!
//! The studio is `EditorOnly` and the model nodes are `AssetPart`: no
//! Outliner, no saved scenes. It animates with real time: it is seen even with
//! the simulation paused.

use crate::animator::{Animator, AnimatorRuntime, preview_clip};
use crate::graph::ClipCursor;
use bevy::asset::RenderAssetUsages;
use bevy::camera::RenderTarget;
use bevy::camera::visibility::RenderLayers;
use bevy::gltf::GltfAssetLabel;
use bevy::prelude::*;
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::window::RequestRedraw;
use bevy::world_serialization::{WorldAssetRoot, WorldInstanceReady};
use oxide_axes::{UP, look_angles, look_direction};
use oxide_protocol::animation::{PreviewCamera, PreviewShow};
use oxide_protocol::shared_image::{SharedHand, SharedImageWriter, Shot, now};
use oxide_remote::{AssetPart, EditorOnly};
use std::f32::consts::PI;
use oxide_platform::time::{Duration, Instant};

/// The studio's render layer.
pub const PREVIEW_LAYER: usize = 29;
/// Far below the scene: no shadows or light of the level.
const STUDIO_ORIGIN: Vec3 = Vec3::new(0.0, 0.0, -5000.0);
/// Images per second sent to the editor, at most: those of a fast monitor.
const MAX_FPS: f64 = 144.0;
/// How many images can be on their way from the GPU: one takes two or three frames.
const READERS: usize = 4;
/// An image that has not come after this long will not.
const LOST: Duration = Duration::from_millis(500);
/// After how long without requests the studio stops rendering.
const WATCHED_FOR: Duration = Duration::from_millis(1500);

/// The preview camera (the runtime keeps it out of the scene's rendering
/// settings).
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
    /// Where motion matching has to go: see `AnimatorRuntime::steer`.
    pub steer: Option<[f32; 3]>,
    pub clip: Option<String>,
    pub looping: bool,
    pub playing: bool,
    pub frame: u64,
    pub error: Option<String>,
    pub show: PreviewShow,
    /// The highlighted bone.
    pub bone: Option<String>,
    /// The second asked for while the clip was still being prepared.
    pub seek_to: Option<f32>,
    /// What plays is a clip given by itself: another one takes its place with no new studio.
    pub of_file: bool,
    /// The character goes around, and the camera with it.
    pub travels: bool,
    /// What the camera looks at, on the ground.
    focus: Vec3,
    pub camera_of_frame: Option<PreviewCamera>,
    shared: Option<SharedImageWriter>,
    /// Where the editor puts the orbit while the user turns it.
    hand: Option<SharedHand>,
    /// The images asked of the GPU, and the one of them that the editor has.
    asked: u64,
    arrived: u64,
    /// To give a new name to each shared block.
    blocks: u32,
    last_readback: f64,
    last_request: Option<Instant>,
}

impl AnimPreview {
    /// The block with the latest image, if there is one. Whoever asks for it is
    /// looking at it: the studio keeps rendering.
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
            steer: None,
            clip: None,
            looping: true,
            playing: true,
            frame: 0,
            error: None,
            show: PreviewShow::default(),
            bone: None,
            seek_to: None,
            of_file: false,
            travels: false,
            focus: Vec3::ZERO,
            camera_of_frame: None,
            shared: None,
            hand: None,
            asked: 0,
            arrived: 0,
            blocks: 0,
            last_readback: 0.0,
            last_request: None,
        }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<AnimPreview>()
        // An image is asked for with the camera where this frame draws it from.
        .add_systems(Update, ((frame_camera, request_frames).chain(), follow_preview_settings, show_mesh))
        .add_observer(mark_preview_parts)
        .add_observer(receive_frame);
}

pub const DEFAULT_SIZE: UVec2 = UVec2::new(960, 600);

/// The image the camera renders to and the shared block that carries it
/// to the editor, of the requested size.
fn new_target(world: &mut World, size: UVec2) -> Handle<Image> {
    let size = size.clamp(UVec2::splat(64), UVec2::splat(4096));
    // BGRA as the editor's interface wants it: no conversion.
    let mut image = Image::new_target_texture(size.x, size.y, TextureFormat::Bgra8UnormSrgb, None);
    image.asset_usage = RenderAssetUsages::default();
    // The readback copies the texture into a buffer: COPY_SRC is needed.
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let image = world.resource_mut::<Assets<Image>>().add(image);
    let mut preview = world.resource_mut::<AnimPreview>();
    preview.blocks += 1;
    let name = format!("Local\\OxideAnimPreview-{}-{}", oxide_platform::process_id(), preview.blocks);
    match SharedImageWriter::new(&name, size.x, size.y) {
        Ok(shared) => {
            preview.hand = SharedHand::new(shared.name()).ok();
            preview.shared = Some(shared);
        }
        Err(err) => error!("the preview image cannot be shared with the editor: {err}"),
    }
    preview.size = size;
    preview.frame = 0;
    preview.image = image.clone();
    image
}

/// Changes the image size (the panel was resized).
pub fn resize(world: &mut World, size: UVec2) {
    let preview = world.resource::<AnimPreview>();
    let Some(camera) = preview.camera else { return };
    if size == preview.size {
        return;
    }
    let image = new_target(world, size);
    if let Ok(mut camera) = world.get_entity_mut(camera) {
        camera.insert(RenderTarget::Image(image.into()));
    }
}

/// The ground of the studio.
#[derive(Component)]
struct PreviewGround;

/// Who goes somewhere needs more ground than who stays in the middle.
pub fn set_travels(world: &mut World, travels: bool) {
    world.resource_mut::<AnimPreview>().travels = travels;
    let scale = Vec3::splat(if travels { 15.0 } else { 1.0 });
    for mut ground in world.query_filtered::<&mut Transform, With<PreviewGround>>().iter_mut(world) {
        ground.scale = scale;
    }
}

/// Opens (or reopens) the studio with a graph or a model.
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
    world.spawn((Name::new("Preview Ground"), PreviewGround, Mesh3d(ground_mesh), MeshMaterial3d(ground_material), Transform::default(), layer.clone(), EditorOnly, ChildOf(root)));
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
            // The scene's rendering settings do not touch the studio.
            bevy::anti_alias::smaa::Smaa::default(),
            Camera { order: -20, clear_color: ClearColorConfig::Custom(Color::srgb(0.13, 0.135, 0.145)), ..default() },
            RenderTarget::Image(image.into()),
            Transform::default(),
            layer,
            AnimPreviewCamera,
            EditorOnly,
            ChildOf(root),
        ))
        .id();
    for _ in 0..READERS {
        world.spawn((Name::new("Preview Reader"), PreviewReader::default(), EditorOnly, ChildOf(root)));
    }
    let mut preview = world.resource_mut::<AnimPreview>();
    preview.open = true;
    preview.key = key;
    preview.model_path = model_path;
    preview.root = Some(root);
    preview.model = Some(model);
    preview.camera = Some(camera);
    preview.last_request = Some(Instant::now());
    preview.clip = None;
    preview.seek_to = None;
    preview.of_file = false;
    preview.travels = false;
    // What the one before asked for is not for this one.
    preview.in_place = true;
    preview.steer = None;
    preview.focus = Vec3::ZERO;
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
    preview.hand = None;
}

/// The scene nodes of the model go on the studio layer and stay
/// out of the Outliner and scenes.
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

/// Brings one image at a time from the GPU: the component that asks for it stays for a single
/// frame, and with one entity for each image in flight every frame can ask for its own.
#[derive(Component, Default)]
struct PreviewReader {
    /// Of the image on its way: its number, how it was taken and when it was asked for.
    waiting: Option<(u64, Shot, Instant)>,
}

fn receive_frame(image: On<ReadbackComplete>, mut readers: Query<&mut PreviewReader>, mut preview: ResMut<AnimPreview>) {
    let Ok(mut reader) = readers.get_mut(image.entity) else { return };
    let Some((number, shot, _)) = reader.waiting.take() else { return };
    let UVec2 { x: width, y: height } = preview.size;
    let stride = image.data.len() / height as usize;
    // The background is opaque: with alpha 0 the camera has not rendered yet (first frame
    // after opening or a resize) and the editor keeps the image it has.
    if !preview.open || number <= preview.arrived || image.data.get(3).is_none_or(|alpha| *alpha == 0) {
        return;
    }
    let frame = preview.frame + 1;
    // A read of the previous size does not fit: it is discarded.
    let fits = image.data.len() % height as usize == 0 && (stride == (width as usize * 4).next_multiple_of(256) || stride == width as usize * 4);
    if fits && preview.shared.as_mut().is_some_and(|shared| shared.write_shot(frame, width, height, stride, &image.data, shot)) {
        preview.frame = frame;
        preview.arrived = number;
        let [x, y, z, a, b, c, d, fov] = shot.camera;
        preview.camera_of_frame = Some(PreviewCamera { position: [x, y, z], rotation: [a, b, c, d], fov });
    }
}

/// Asks the GPU for the image of this frame and turns the camera off if the editor is not
/// looking.
fn request_frames(
    time: Res<Time<Real>>,
    mut preview: ResMut<AnimPreview>,
    mut cameras: Query<(&mut Camera, &Transform, &Projection), With<AnimPreviewCamera>>,
    mut readers: Query<(Entity, &mut PreviewReader, Has<Readback>)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    let Some(entity) = preview.camera else { return };
    let Ok((mut camera, transform, projection)) = cameras.get_mut(entity) else { return };
    let watched = preview.last_request.is_some_and(|last| last.elapsed() < WATCHED_FOR);
    if camera.is_active != watched {
        camera.is_active = watched;
    }
    for (reader, _, asking) in &readers {
        if asking {
            commands.entity(reader).remove::<Readback>();
        }
    }
    if watched {
        // The hand is in the editor: without the focus the game would go at 60.
        redraw.write(RequestRedraw);
    }
    let now_in_game = time.elapsed_secs_f64();
    if !watched || now_in_game - preview.last_readback < 0.9 / MAX_FPS {
        return;
    }
    let free = readers.iter_mut().find(|(_, reader, asking)| !asking && reader.waiting.is_none_or(|(_, _, since)| since.elapsed() > LOST));
    // All on their way: the GPU is behind, and one more would only make it later.
    let Some((reader, mut waiting, _)) = free else { return };
    preview.last_readback = now_in_game;
    preview.asked += 1;
    let fov = if let Projection::Perspective(lens) = projection { lens.fov } else { 0.0 };
    let (place, turn) = (transform.translation, transform.rotation);
    let shot = Shot { drawn_at: now(), camera: [place.x, place.y, place.z, turn.x, turn.y, turn.z, turn.w, fov] };
    waiting.waiting = Some((preview.asked, shot, Instant::now()));
    commands.entity(reader).insert(Readback::texture(preview.image.clone()));
}

/// "Show › Mesh": hides the model's meshes, not the bones.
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
fn orbit_transform(orbit: Vec3, ground: Vec3) -> Transform {
    let [yaw, pitch, distance] = orbit.to_array();
    let focus = ground + UP * 0.95;
    let from_focus = look_direction(look_angles(-yaw.to_radians(), pitch.to_radians()));
    Transform::from_translation(focus + from_focus * distance.max(0.5)).looking_at(focus, UP)
}

/// The camera orbits around the character, and goes with one that travels.
fn frame_camera(
    mut preview: ResMut<AnimPreview>,
    time: Res<Time<Real>>,
    mut cameras: Query<&mut Transform, With<AnimPreviewCamera>>,
    models: Query<&AnimatorRuntime, With<AnimPreviewModel>>,
    places: Query<&GlobalTransform>,
) {
    if let Some([yaw, pitch, distance, _]) = preview.hand.as_mut().and_then(SharedHand::take) {
        preview.orbit = Vec3::new(yaw, pitch, distance);
    }
    let Some(camera) = preview.camera else { return };
    if preview.travels
        && let Some(runtime) = preview.model.and_then(|model| models.get(model).ok())
        && let Some(compiled) = &runtime.compiled
        && let Some(hips) = crate::retarget::Humanoid::detect(&compiled.skeleton).hips
        && let Some(at) = runtime.bones.get(hips).copied().flatten().and_then(|bone| places.get(bone).ok())
    {
        let ground = (at.translation() - STUDIO_ORIGIN).with_z(0.0);
        // At once when it starts again from the beginning, smoothly otherwise.
        let far = ground.distance(preview.focus) > 1.5;
        let step = if far { 1.0 } else { 1.0 - (-8.0 * time.delta_secs()).exp() };
        preview.focus = preview.focus.lerp(ground, step);
    }
    let Ok(mut transform) = cameras.get_mut(camera) else { return };
    let wanted = orbit_transform(preview.orbit, preview.focus);
    if *transform != wanted {
        *transform = wanted;
    }
}

/// Real time, in place, single clip, pause: from the preview state.
fn follow_preview_settings(mut preview: ResMut<AnimPreview>, mut models: Query<(&mut Animator, &mut AnimatorRuntime), With<AnimPreviewModel>>) {
    for (mut animator, mut runtime) in &mut models {
        runtime.real_time = true;
        runtime.in_place = preview.in_place;
        runtime.steer = Some(preview.steer.unwrap_or_default());
        if animator.paused == preview.playing {
            animator.paused = !preview.playing;
        }
        if runtime.compiled.is_none() || runtime.key != animator.graph {
            continue;
        }
        if let Some(time) = preview.bypass_change_detection().seek_to.take() {
            crate::brp::seek(&mut runtime, time);
        }
        let wanted = preview.clip.as_deref();
        let current = runtime.state.preview.map(|(c, _)| runtime.compiled.as_ref().map(|g| g.clips[c].name.clone()).unwrap_or_default());
        if current.as_deref() != wanted {
            preview_clip(&mut runtime, wanted);
        }
        // A clip in preview without loop stops at the end (or restarts).
        if let (Some((index, cursor)), Some(compiled)) = (runtime.state.preview, runtime.compiled.clone()) {
            let duration = compiled.clips[index].duration;
            if preview.looping && !compiled.program.clips[index].looping && cursor.time >= duration && preview.playing {
                runtime.state.preview = Some((index, ClipCursor::default()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use oxide_axes::{LEFT, RIGHT, look_right};

    #[test]
    fn the_systems_start() {
        let mut world = World::new();
        IntoSystem::into_system(frame_camera).initialize(&mut world);
        IntoSystem::into_system(request_frames).initialize(&mut world);
        IntoSystem::into_system(follow_preview_settings).initialize(&mut world);
        IntoSystem::into_system(show_mesh).initialize(&mut world);
    }

    /// Every frame asks for its image with a reader of its own, until all of them wait.
    #[test]
    fn an_image_for_every_frame() {
        let mut world = World::new();
        world.init_resource::<Time<Real>>();
        world.init_resource::<Messages<RequestRedraw>>();
        let camera = world.spawn((Camera::default(), Transform::from_xyz(1.0, 2.0, 3.0), Projection::default(), AnimPreviewCamera)).id();
        for _ in 0..READERS {
            world.spawn(PreviewReader::default());
        }
        world.insert_resource(AnimPreview { open: true, camera: Some(camera), last_request: Some(Instant::now()), ..default() });
        let mut asked = Vec::new();
        for _ in 0..READERS + 2 {
            world.resource_mut::<Time<Real>>().advance_by(Duration::from_millis(7));
            world.run_system_once(request_frames).unwrap();
            asked.push(world.query_filtered::<&PreviewReader, With<Readback>>().iter(&world).map(|reader| reader.waiting.unwrap().0).collect::<Vec<_>>());
        }
        assert_eq!(asked, [vec![1], vec![2], vec![3], vec![4], vec![], vec![]], "one at a time, and none when all are on their way");
        let (_, shot, _) = world.query::<&PreviewReader>().iter(&world).find_map(|reader| reader.waiting).unwrap();
        assert_eq!(shot.camera[..3], [1.0, 2.0, 3.0]);
    }

    /// The studio opens in front of the character (+X); a positive orbit
    /// moves the camera to the right of its picture, which is the left side of
    /// a character seen from the front.
    #[test]
    fn the_orbit_goes_around_the_front() {
        let front = orbit_transform(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO);
        assert!(front.translation.abs_diff_eq(Vec3::new(3.0, 0.0, 0.95), 1e-5), "{front:?}");
        assert!(look_right(front.rotation).abs_diff_eq(LEFT, 1e-5));
        let side = orbit_transform(Vec3::new(90.0, 0.0, 3.0), Vec3::ZERO);
        assert!((side.translation - UP * 0.95).abs_diff_eq(LEFT * 3.0, 1e-5), "{side:?}");
        assert!(look_direction(side.rotation).abs_diff_eq(RIGHT, 1e-5));
        assert!(orbit_transform(Vec3::new(30.0, 8.0, 3.4), Vec3::ZERO).translation.z > 0.95 + 0.4);
    }
}
