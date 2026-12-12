//! L'anteprima degli effetti di particelle per l'editor.
//!
//! Ogni documento aperto ha uno studio: l'effetto, un pavimento a griglia e una
//! camera che gli gira intorno, su un render layer solo suo. L'immagine è grande
//! quanto il pannello dell'editor e gli arriva in memoria condivisa. Senza
//! richieste per qualche secondo lo studio si smonta.

use super::{EffectClock, EffectCounter, EffectDef, EffectPictures, ParticleEffect, RestartEffect};
use crate::axes::{MeshFromYUpShape, UP, look, y_up};
use crate::material_graph::preview::PreviewCamera;
use crate::settings::RenderInternal;
use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{Hdr, RenderTarget};
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::image::{CompressedImageFormats, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor, ImageType};
use bevy::light::NotShadowCaster;
use bevy::math::Affine2;
use bevy::pbr::wireframe::NoWireframe;
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::storage::ShaderBuffer;
use bevy::render::view::Msaa;
use oxide_protocol::shared_image::SharedImageWriter;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Il layer del primo studio; gli altri lo seguono.
const FIRST_LAYER: usize = 40;
/// Senza richieste per questo tempo lo studio si smonta.
const IDLE_TIMEOUT: Duration = Duration::from_secs(3);
/// Immagini al secondo, al massimo.
const MAX_FPS: f32 = 60.0;
/// In pausa si disegna ancora per qualche frame dopo l'ultimo cambiamento.
const SETTLE_FRAMES: u32 = 30;
/// Un effetto finito aspetta un attimo prima di ricominciare.
const LOOP_GAP: f32 = 0.35;
const BACKGROUND: Color = Color::srgb(0.045, 0.047, 0.055);
/// The studio's light, for lit particles.
const PREVIEW_SUN_LUX: f32 = 2000.0;
const FLOOR_SIZE: f32 = 60.0;

/// Che cosa mostrare e da dove.
#[derive(Clone, PartialEq, Debug)]
pub struct PreviewView {
    pub definition: EffectDef,
    /// The files of the textures, by Content path: one just chosen is not
    /// imported yet.
    pub pictures: Vec<(String, PathBuf)>,
    pub size: UVec2,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub target: Vec3,
    pub paused: bool,
    pub speed: f32,
    pub looping: bool,
    pub floor: bool,
    pub restart: u32,
}

impl PreviewView {
    /// Where the camera is: at yaw 0 in front of the effect (+X), as in the
    /// preview of the materials.
    fn eye(&self) -> Transform {
        let yaw = self.yaw.to_radians();
        let pitch = self.pitch.clamp(-89.0, 89.0).to_radians();
        let direction = y_up::point(Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()));
        Transform::from_translation(self.target + direction * self.distance.clamp(0.05, 500.0)).looking_at(self.target, UP)
    }
}

/// Dove sono l'immagine e l'effetto adesso.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct PreviewState {
    pub shared: String,
    pub frame: u64,
    pub alive: u32,
    pub time: f32,
}

struct Preview {
    view: PreviewView,
    touched: Instant,
    layer: usize,
    settle: u32,
    last_read: f32,
    time: f32,
    state: PreviewState,
    shared: Option<SharedImageWriter>,
    studio: Option<Studio>,
}

struct Studio {
    root: Entity,
    effect: Entity,
    camera: Entity,
    floor: Entity,
    reader: Entity,
    counter: Entity,
    image: Handle<Image>,
    pictures: Vec<(String, PathBuf)>,
    size: UVec2,
    restart: u32,
}

#[derive(Resource, Default)]
pub struct EffectPreviews {
    previews: HashMap<String, Preview>,
    /// Blocchi condivisi creati: ognuno ha un nome nuovo.
    blocks: u32,
    /// Da smontare all'inizio del frame dopo: Bevy accoda comandi sulle camere.
    graveyard: Vec<Entity>,
    floor: Option<(Handle<Mesh>, Handle<StandardMaterial>)>,
}

impl EffectPreviews {
    /// Aggiorna (o apre) l'anteprima di un documento.
    pub fn request(&mut self, session: &str, mut view: PreviewView) -> PreviewState {
        view.size = view.size.clamp(UVec2::splat(64), UVec2::splat(2560));
        view.speed = if view.speed.is_finite() { view.speed.clamp(0.0, 8.0) } else { 1.0 };
        if !self.previews.contains_key(session) {
            let used: Vec<usize> = self.previews.values().map(|preview| preview.layer).collect();
            let layer = (FIRST_LAYER..).find(|layer| !used.contains(layer)).unwrap_or(FIRST_LAYER);
            let preview = Preview {
                view: view.clone(),
                touched: Instant::now(),
                layer,
                settle: SETTLE_FRAMES,
                last_read: 0.0,
                time: 0.0,
                state: PreviewState::default(),
                shared: None,
                studio: None,
            };
            self.previews.insert(session.to_owned(), preview);
        }
        let preview = self.previews.get_mut(session).expect("appena inserito");
        preview.touched = Instant::now();
        if preview.view != view {
            preview.view = view;
            preview.settle = SETTLE_FRAMES;
        }
        PreviewState { time: preview.time, ..preview.state.clone() }
    }
}

pub(super) fn build(app: &mut App) {
    app.init_resource::<EffectPreviews>().add_observer(receive).add_systems(First, bury).add_systems(Update, drive);
}

fn bury(mut commands: Commands, mut previews: ResMut<EffectPreviews>) {
    if previews.graveyard.is_empty() {
        return;
    }
    for entity in std::mem::take(&mut previews.graveyard) {
        if let Ok(mut entity) = commands.get_entity(entity) {
            entity.try_despawn();
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn drive(
    mut commands: Commands,
    mut previews: ResMut<EffectPreviews>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
    mut effects: Query<(&mut ParticleEffect, &mut EffectClock)>,
    mut cameras: Query<(&mut Camera, &mut Transform, &mut DistanceFog), With<PreviewCamera>>,
    mut visibility: Query<&mut Visibility>,
    time: Res<Time<Real>>,
) {
    if previews.previews.is_empty() {
        return;
    }
    let previews = previews.as_mut();
    let floor = previews
        .floor
        .get_or_insert_with(|| {
            let texture = images.add(grid_image());
            let material = StandardMaterial {
                base_color: Color::srgb(0.3, 0.305, 0.32),
                perceptual_roughness: 1.0,
                reflectance: 0.0,
                emissive: LinearRgba::rgb(0.22, 0.23, 0.26),
                emissive_texture: Some(texture),
                uv_transform: Affine2::from_scale(Vec2::splat(FLOOR_SIZE)),
                ..default()
            };
            (meshes.add(Plane3d::default().mesh().size(FLOOR_SIZE, FLOOR_SIZE).z_up()), materials.add(material))
        })
        .clone();
    let graveyard = &mut previews.graveyard;
    previews.previews.retain(|_, preview| {
        let open = preview.touched.elapsed() < IDLE_TIMEOUT;
        if !open {
            graveyard.extend(preview.studio.take().map(|studio| studio.root));
        }
        open
    });

    for preview in previews.previews.values_mut() {
        let view = preview.view.clone();
        let layer = RenderLayers::layer(preview.layer);
        // Loading a level clears the world: the studio is made again.
        if preview.studio.as_ref().is_some_and(|studio| cameras.get(studio.camera).is_err()) {
            graveyard.extend(preview.studio.take().map(|studio| studio.root));
        }
        if preview.studio.is_none() {
            let root = commands.spawn((Name::new("Effect Preview"), RenderInternal, Transform::default(), Visibility::default())).id();
            let count = buffers.add(ShaderBuffer::new(vec![0u32], RenderAssetUsages::default()));
            let effect = commands
                .spawn((
                    Name::new("Preview Effect"),
                    RenderInternal,
                    ParticleEffect { definition: view.definition.clone(), ..default() },
                    EffectClock::default(),
                    EffectCounter(count.clone()),
                    layer.clone(),
                    ChildOf(root),
                ))
                .id();
            let counter = commands.spawn((Name::new("Preview Particle Count"), RenderInternal, Readback::buffer(count), ChildOf(root))).id();
            let floor = commands
                .spawn((
                    Name::new("Preview Floor"),
                    RenderInternal,
                    Mesh3d(floor.0.clone()),
                    MeshMaterial3d(floor.1.clone()),
                    NotShadowCaster,
                    NoWireframe,
                    layer.clone(),
                    ChildOf(root),
                ))
                .id();
            // A key light for lit particles (on the studio's layer only).
            commands.spawn((
                Name::new("Preview Light"),
                RenderInternal,
                DirectionalLight { illuminance: PREVIEW_SUN_LUX, shadow_maps_enabled: false, ..default() },
                // From above, over the right shoulder of who looks at yaw 0.
                Transform::from_rotation(look(y_up::point(Vec3::new(-0.6, -0.7, -0.4)))),
                layer.clone(),
                ChildOf(root),
            ));
            let image = images.add(target_image(view.size));
            let camera = commands
                .spawn((
                    (Name::new("Effect Preview Camera"), RenderInternal, PreviewCamera, Camera3d::default()),
                    Camera { order: -80, clear_color: ClearColorConfig::Custom(BACKGROUND), ..default() },
                    RenderTarget::Image(image.clone().into()),
                    Msaa::Off,
                    Hdr,
                    // Serve alle soft particles.
                    DepthPrepass,
                    Tonemapping::TonyMcMapface,
                    Projection::Perspective(PerspectiveProjection { fov: 40f32.to_radians(), near: 0.02, ..default() }),
                    // Il pavimento sfuma nello sfondo.
                    DistanceFog { color: BACKGROUND, falloff: FogFalloff::Linear { start: 8.0, end: 24.0 }, ..default() },
                    view.eye(),
                    layer,
                    ChildOf(root),
                ))
                .id();
            let reader = commands.spawn((Name::new("Effect Preview Readback"), RenderInternal, ChildOf(root))).id();
            preview.studio = Some(Studio { root, effect, camera, floor, reader, counter, image, pictures: Vec::new(), size: view.size, restart: view.restart });
            share(preview, &mut previews.blocks);
        }
        let Some(studio) = &mut preview.studio else { continue };
        if studio.size != view.size {
            studio.size = view.size;
            studio.image = images.add(target_image(view.size));
            commands.entity(studio.camera).try_insert(RenderTarget::Image(studio.image.clone().into()));
            // Le letture in volo sono della dimensione di prima.
            graveyard.push(studio.reader);
            studio.reader = commands.spawn((Name::new("Effect Preview Readback"), RenderInternal, ChildOf(studio.root))).id();
            share(preview, &mut previews.blocks);
        }
        let Some(studio) = &mut preview.studio else { continue };

        // ----- l'effetto
        if studio.pictures != view.pictures {
            studio.pictures = view.pictures.clone();
            let pictures = view
                .pictures
                .iter()
                .filter_map(|(path, file)| Some((path.clone(), images.add(read_picture(file)?))))
                .collect();
            commands.entity(studio.effect).try_insert(EffectPictures(pictures));
        }
        let dt = if view.paused { 0.0 } else { time.delta_secs().min(0.1) * view.speed };
        preview.time += dt;
        let ended = one_shot_length(&view.definition).is_some_and(|length| preview.time > length + LOOP_GAP);
        if studio.restart != view.restart || (ended && view.looping) {
            studio.restart = view.restart;
            preview.time = 0.0;
            preview.settle = SETTLE_FRAMES;
            commands.entity(studio.effect).try_insert(RestartEffect);
        }
        if let Ok((mut effect, mut clock)) = effects.get_mut(studio.effect) {
            if effect.definition != view.definition {
                effect.definition = view.definition.clone();
            }
            *clock = EffectClock { dt, elapsed: clock.elapsed + dt };
        }
        if let Ok(mut shown) = visibility.get_mut(studio.floor) {
            shown.set_if_neq(if view.floor { Visibility::Inherited } else { Visibility::Hidden });
        }

        // ----- la camera e la lettura dell'immagine
        let drawing = !view.paused || preview.settle > 0;
        preview.settle = preview.settle.saturating_sub(1);
        if let Ok((mut camera, mut transform, mut fog)) = cameras.get_mut(studio.camera) {
            if camera.is_active != drawing {
                camera.is_active = drawing;
            }
            transform.set_if_neq(view.eye());
            // Il pavimento si vede anche attorno a un effetto grande.
            let reach = view.distance.max(3.0);
            fog.falloff = FogFalloff::Linear { start: reach * 1.6, end: reach * 5.0 };
        }
        let now = time.elapsed_secs();
        let read = drawing && now - preview.last_read >= 0.9 / MAX_FPS;
        if read {
            preview.last_read = now;
            commands.entity(studio.reader).try_insert(Readback::texture(studio.image.clone()));
        } else {
            commands.entity(studio.reader).try_remove::<Readback>();
        }
    }
}

/// Un blocco condiviso nuovo, grande quanto l'immagine.
fn share(preview: &mut Preview, blocks: &mut u32) {
    *blocks += 1;
    let name = format!("Local\\OxideEffectPreview-{}-{}", std::process::id(), blocks);
    let size = preview.view.size;
    match SharedImageWriter::new(&name, size.x, size.y) {
        Ok(shared) => preview.shared = Some(shared),
        Err(err) => error!("the effect preview cannot be shared with the editor: {err}"),
    }
}

/// How long an effect that ends by itself lasts: bursts that fire once only.
pub fn one_shot_length(def: &EffectDef) -> Option<f32> {
    let once = def.spawn_rate() <= 0.0 && def.bursts().iter().all(|(count, interval)| *interval <= 0.0 || *count == 0);
    once.then(|| def.lifetime().into_iter().fold(0.0, f32::max))
}

fn receive(event: On<ReadbackComplete>, mut previews: ResMut<EffectPreviews>) {
    let previews = previews.as_mut();
    for preview in previews.previews.values_mut() {
        let Some(studio) = &preview.studio else { continue };
        if studio.counter == event.entity {
            if let Some(count) = event.data.first_chunk::<4>() {
                preview.state.alive = u32::from_le_bytes(*count);
            }
            return;
        }
        if studio.reader != event.entity {
            continue;
        }
        let UVec2 { x: width, y: height } = studio.size;
        let stride = (width as usize * 4).next_multiple_of(256);
        // Lo sfondo è opaco: con alpha 0 la camera non ha ancora disegnato.
        if event.data.get(3).is_none_or(|alpha| *alpha == 0) {
            return;
        }
        let frame = preview.state.frame + 1;
        if let Some(shared) = &mut preview.shared
            && shared.write(frame, width, height, stride, &event.data)
        {
            // Il nome di un blocco si dice solo quando dentro c'è un'immagine.
            if preview.state.shared != shared.name() {
                preview.state.shared = shared.name().to_owned();
            }
            preview.state.frame = frame;
        }
        return;
    }
}

fn target_image(size: UVec2) -> Image {
    // BGRA come la vuole l'interfaccia dell'editor: nessuna conversione.
    let mut image = Image::new_target_texture(size.x, size.y, TextureFormat::Bgra8UnormSrgb, None);
    image.asset_usage = RenderAssetUsages::default();
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    image
}

/// Un'immagine com'è su disco. Le altre (HDR, KTX2) passano dall'import.
fn read_picture(file: &Path) -> Option<Image> {
    let extension = file.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(extension.as_str(), "png" | "jpg" | "jpeg") {
        return None;
    }
    let bytes = std::fs::read(file).ok()?;
    Image::from_buffer(&bytes, ImageType::Extension(&extension), CompressedImageFormats::NONE, true, ImageSampler::linear(), RenderAssetUsages::RENDER_WORLD).ok()
}

/// Una cella della griglia del pavimento (un metro), con i mip: da lontano le
/// linee non sfarfallano.
fn grid_image() -> Image {
    const SIZE: usize = 128;
    let mut level: Vec<f32> = (0..SIZE * SIZE)
        .map(|i| {
            let edge = |x: usize| x.min(SIZE - 1 - x);
            if edge(i % SIZE).min(edge(i / SIZE)) < 1 { 0.30 } else { 0.0 }
        })
        .collect();
    let mut data = Vec::new();
    let mut side = SIZE;
    let mut mips = 0;
    loop {
        for value in &level {
            let byte = (value * 255.0).round() as u8;
            data.extend_from_slice(&[byte, byte, byte, 255]);
        }
        mips += 1;
        if side == 1 {
            break;
        }
        let half = side / 2;
        level = (0..half * half)
            .map(|i| {
                let (x, y) = (i % half * 2, i / half * 2);
                (level[y * side + x] + level[y * side + x + 1] + level[(y + 1) * side + x] + level[(y + 1) * side + x + 1]) * 0.25
            })
            .collect();
        side = half;
    }
    let mut image = Image::new_uninit(
        Extent3d { width: SIZE as u32, height: SIZE as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.mip_level_count = mips;
    image.data = Some(data);
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 8,
        ..default()
    });
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_initialize() {
        IntoSystem::into_system(bury).initialize(&mut World::new());
        IntoSystem::into_system(drive).initialize(&mut World::new());
    }

    fn view() -> PreviewView {
        PreviewView {
            definition: EffectDef::default(),
            size: UVec2::new(640, 9),
            yaw: 0.0,
            pitch: 0.0,
            distance: 2.0,
            target: UP,
            paused: false,
            speed: f32::NAN,
            looping: true,
            floor: true,
            pictures: Vec::new(),
            restart: 0,
        }
    }

    #[test]
    fn every_document_has_its_own_layer() {
        let mut previews = EffectPreviews::default();
        previews.request("a", view());
        previews.request("b", view());
        previews.request("a", view());
        assert_eq!((previews.previews["a"].layer, previews.previews["b"].layer), (FIRST_LAYER, FIRST_LAYER + 1));
        previews.previews.remove("a");
        previews.request("c", view());
        assert_eq!(previews.previews["c"].layer, FIRST_LAYER);
        let view = &previews.previews["c"].view;
        assert_eq!((view.size, view.speed), (UVec2::new(640, 64), 1.0));
        assert!((view.eye().translation - Vec3::new(2.0, 0.0, 1.0)).length() < 1e-4);
    }

    #[test]
    fn only_a_single_burst_ends() {
        use crate::material_graph::core::Value;
        let mut def = EffectDef::default();
        assert_eq!(one_shot_length(&def), None);
        assert!(def.set("spawn_rate", &Value::Float(0.0)));
        def.add_module("spawn_burst", None);
        assert_eq!(one_shot_length(&def), Some(2.0));
        assert!(def.set("spawn_burst.interval", &Value::Float(1.0)));
        assert_eq!(one_shot_length(&def), None);
    }

    #[test]
    fn the_grid_has_all_its_mips() {
        let image = grid_image();
        assert_eq!(image.texture_descriptor.mip_level_count, 8);
        assert_eq!(image.data.map(|data| data.len()), Some((0..8).map(|mip| (128usize >> mip).pow(2) * 4).sum()));
    }
}
