//! Anteprima dei materiali per l'editor, renderizzata dal gioco.
//!
//! Due piccoli "studi" interni, su render layer loro, invisibili alle camere
//! del gioco e dell'editor:
//!
//! - **materiale**: una mesh (sfera, cubo, piano, cilindro) con il materiale in
//!   anteprima, due luci, una mappa d'ambiente a gradiente e un fondale a
//!   scacchi (per vedere le trasparenze), ripresa da una camera orbitale;
//! - **miniature dei nodi**: una griglia di quadrati, uno per nodo, ognuno con
//!   il materiale "anteprima del nodo" (l'uscita del nodo come colore senza
//!   luce), ripresa da una camera ortografica in un'unica immagine.
//!
//! The studio is laid out as a photographer would (right, up, towards the
//! camera) and carried into the world with [`y_up::point`]: with no yaw the
//! camera faces the front of the mesh (+X).
//!
//! Le immagini si leggono dalla GPU a ogni frame ([`PreviewFrame`], RGBA8
//! sRGB) e l'editor le chiede via BRP (`oxide.material.preview`). Senza
//! richieste per qualche secondo gli studi si smontano: a editor chiuso non
//! costano nulla.

use super::core::codegen::CELL_PARAM;
use super::runtime::{GraphMaterial, GraphMaterials};
use crate::axes::{MeshFromYUp, MeshFromYUpShape, UP, cube_direction_back, look, y_up};
use crate::settings::RenderInternal;
use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ImageRenderTarget, RenderTarget, ScalingMode};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::light::{GeneratedEnvironmentMapLight, NotShadowCaster};
use bevy::pbr::wireframe::NoWireframe;
use bevy::prelude::*;
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor, TextureViewDimension};
use bevy::render::view::Msaa;
use std::time::{Duration, Instant};

/// Da ferma, ogni quanti frame l'anteprima si ridisegna comunque (texture e
/// shader che finiscono di caricarsi).
const IDLE_FRAMES: u32 = 48;
/// E per quanti frame di fila.
const IDLE_BURST: u32 = 6;
/// Quanti frame lasciar passare dopo un cambio di materiale prima di leggere
/// l'immagine: i primi possono ancora mostrare quello di prima.
const WARM_FRAMES: u32 = 3;

/// Render layer dello studio del materiale.
pub const PREVIEW_LAYER: usize = 30;
/// Render layer della griglia delle miniature dei nodi.
pub const THUMBNAIL_LAYER: usize = 29;
/// Prefisso dei percorsi "dal vivo" usati dalle anteprime (non sono file).
pub const PREVIEW_PREFIX: &str = "@preview/";
/// Senza richieste per questo tempo gli studi si smontano.
const IDLE_TIMEOUT: Duration = Duration::from_secs(4);
/// Miniature al più (uno shader solo per tutte, una cella dell'immagine ciascuna).
pub const MAX_THUMBNAILS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PreviewMesh {
    #[default]
    Sphere,
    Cube,
    Plane,
    Cylinder,
}

impl PreviewMesh {
    pub fn from_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "cube" => Self::Cube,
            "plane" => Self::Plane,
            "cylinder" => Self::Cylinder,
            _ => Self::Sphere,
        }
    }
}

/// Che cosa l'editor vuole vedere.
#[derive(Clone, PartialEq, Debug)]
pub struct PreviewRequest {
    /// Il materiale (percorso del Content o chiave dal vivo) sulla mesh.
    pub material: String,
    pub mesh: PreviewMesh,
    /// Lato dell'immagine, in pixel.
    pub size: u32,
    /// Orbit of the camera, in degrees: around the vertical axis (0 in front of
    /// the mesh, positive towards the right of the picture) and above the horizon.
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    /// Senza luce: i colori arrivano all'immagine così come sono.
    pub unlit: bool,
    /// Il materiale delle miniature dei nodi e quante sono: ogni cella sceglie
    /// la sua con il parametro [`CELL_PARAM`].
    pub thumbnails: String,
    pub thumbnail_count: usize,
    /// Lato di una miniatura, in pixel.
    pub thumbnail_size: u32,
}

impl PreviewRequest {
    /// Where the camera of the studio is.
    fn eye(&self) -> Transform {
        let yaw = self.yaw.to_radians();
        let pitch = self.pitch.clamp(-89.0, 89.0).to_radians();
        let direction = y_up::point(Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()));
        Transform::from_translation(direction * self.distance.clamp(0.8, 20.0)).looking_at(Vec3::ZERO, UP)
    }
}

/// Un'immagine letta dalla GPU: RGBA8 sRGB, righe senza padding.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// Cambia a ogni immagine diversa dalla precedente, anche se il gioco riparte.
    pub serial: u64,
}

#[derive(Resource, Default)]
pub struct MaterialPreview {
    request: Option<PreviewRequest>,
    touched: Option<Instant>,
    /// L'ultima immagine dello studio del materiale.
    pub frame: Option<PreviewFrame>,
    /// L'ultima immagine della griglia delle miniature.
    pub thumbnails: Option<PreviewFrame>,
    /// Colonne della griglia delle miniature.
    pub thumbnail_columns: u32,
    studio: Option<Studio>,
    grid: Option<Grid>,
    environment: Option<Handle<Image>>,
    backdrop: Option<Handle<StandardMaterial>>,
    /// Che cosa mostrano gli studi (richiesta e generazione dei materiali) e
    /// per quanti frame vanno ancora ridisegnati.
    drawn: Option<(PreviewRequest, u64)>,
    studio_fresh: u32,
    grid_fresh: u32,
    frames: u32,
    /// Il numero dell'ultima immagine.
    serial: u64,
    /// Studi da smontare all'inizio del prossimo frame (vedi [`bury`]).
    graveyard: Vec<Entity>,
}

impl MaterialPreview {
    /// Chiede (o rinnova) l'anteprima. Va richiamata a intervalli: senza
    /// richieste l'anteprima si spegne.
    pub fn request(&mut self, request: PreviewRequest) {
        // Un'immagine vale solo per il materiale con cui è stata resa.
        if self.request.as_ref().is_none_or(|old| old.material != request.material) {
            self.frame = None;
        }
        if self.request.as_ref().is_none_or(|old| old.thumbnails != request.thumbnails) {
            self.thumbnails = None;
        }
        self.request = Some(request);
        self.touched = Some(Instant::now());
    }

    /// La camera dello studio e dove deve stare. Le richieste arrivano a fine
    /// frame: chi le riceve la sposta subito, così l'immagine di questo frame è
    /// già quella giusta.
    pub fn camera(&self) -> Option<(Entity, GlobalTransform)> {
        Some((self.studio.as_ref()?.camera, GlobalTransform::from(self.request.as_ref()?.eye())))
    }

    pub fn active(&self) -> bool {
        self.request.is_some()
    }
}

struct Studio {
    root: Entity,
    camera: Entity,
    subject: Entity,
    material: String,
    image: Handle<Image>,
    reader: Reader,
    size: u32,
    mesh: PreviewMesh,
    shape: Handle<Mesh>,
    unlit: bool,
}

/// Con la luce l'immagine è quella del gioco; senza, il colore del materiale
/// arriva intatto, uguale al campione nel nodo.
fn tonemapping(unlit: bool) -> Tonemapping {
    if unlit { Tonemapping::None } else { Tonemapping::TonyMcMapface }
}

/// Chi rilegge un'immagine dalla GPU. A ogni cambio di materiale se ne fa uno
/// nuovo: le letture ancora in volo sono di quello vecchio e non contano.
struct Reader {
    entity: Entity,
    reading: bool,
    warm: u32,
}

impl Reader {
    fn spawn(commands: &mut Commands, root: Entity) -> Self {
        let entity = commands.spawn((Name::new("Material Preview Readback"), RenderInternal, ChildOf(root))).id();
        Self { entity, reading: false, warm: WARM_FRAMES }
    }
}

struct Grid {
    root: Entity,
    camera: Entity,
    material: String,
    image: Handle<Image>,
    reader: Reader,
    cells: Vec<Entity>,
    cell_size: u32,
    columns: u32,
    rows: u32,
}

/// Le camere dell'anteprima: non sono la camera dell'editor (niente Patina
/// né impostazioni di rendering della scena).
#[derive(Component, Default)]
pub struct PreviewCamera;

pub(super) fn build(app: &mut App) {
    app.init_resource::<MaterialPreview>()
        .add_observer(collect_frame)
        .add_systems(First, bury)
        .add_systems(PostUpdate, update_preview.before(super::runtime::MaterialGraphSystems));
}

/// Smonta gli studi messi da parte. All'inizio del frame, non quando si decide:
/// Bevy accoda comandi sulle camere (i componenti del deferred) nello stesso
/// frame, e su un'entità già sparita vanno in panico.
fn bury(mut commands: Commands, mut preview: ResMut<MaterialPreview>) {
    for root in std::mem::take(&mut preview.graveyard) {
        if let Ok(mut entity) = commands.get_entity(root) {
            entity.try_despawn();
        }
    }
}

fn target_image(width: u32, height: u32) -> Image {
    let mut image = Image::new_fill(
        Extent3d { width, height, depth_or_array_layers: 1 },
        TextureDimension::D2,
        &[0, 0, 0, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.texture_descriptor.usage = TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING;
    image
}

#[allow(clippy::too_many_arguments)]
fn update_preview(
    mut commands: Commands,
    mut preview: ResMut<MaterialPreview>,
    mut materials_state: ResMut<GraphMaterials>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut standard: ResMut<Assets<StandardMaterial>>,
    mut transforms: Query<&mut Transform>,
    mut cameras: Query<&mut Camera, With<PreviewCamera>>,
    time: Option<Res<Time<Virtual>>>,
) {
    let preview = preview.as_mut();
    let expired = preview.touched.is_none_or(|at| at.elapsed() > IDLE_TIMEOUT);
    if preview.request.is_none() || expired {
        if preview.request.take().is_some() || preview.studio.is_some() || preview.grid.is_some() {
            for root in preview.studio.take().map(|s| s.root).into_iter().chain(preview.grid.take().map(|g| g.root)) {
                preview.graveyard.push(root);
            }
            preview.frame = None;
            preview.thumbnails = None;
            materials_state.clear_previews();
        }
        return;
    }
    let request = preview.request.clone().expect("controllato sopra");

    // ----- studio del materiale
    let size = request.size.clamp(64, 1024).next_multiple_of(64);
    if preview.studio.as_ref().is_some_and(|s| s.size != size || s.mesh != request.mesh) {
        if let Some(studio) = preview.studio.take() {
            preview.graveyard.push(studio.root);
        }
        preview.frame = None;
    }
    if preview.studio.is_none() {
        let environment = preview.environment.get_or_insert_with(|| images.add(environment_cubemap())).clone();
        let backdrop = preview
            .backdrop
            .get_or_insert_with(|| {
                standard.add(StandardMaterial { base_color_texture: Some(images.add(checker_image())), unlit: true, ..default() })
            })
            .clone();
        let image = images.add(target_image(size, size));
        let layer = RenderLayers::layer(PREVIEW_LAYER);
        let mesh = match request.mesh {
            PreviewMesh::Sphere => Sphere::new(0.5).mesh().uv(64, 32),
            PreviewMesh::Cube => Cuboid::new(0.8, 0.8, 0.8).mesh().build(),
            PreviewMesh::Plane => Plane3d::new(Vec3::Y, Vec2::splat(0.6)).mesh().subdivisions(16).build(),
            PreviewMesh::Cylinder => Cylinder::new(0.4, 0.9).mesh().resolution(48).build(),
        }
        .from_y_up();
        let mesh = mesh.clone().with_generated_tangents().unwrap_or(mesh);
        let root = commands.spawn((Name::new("Material Preview"), RenderInternal, Transform::default(), Visibility::default())).id();
        let mesh = meshes.add(mesh);
        let subject = spawn_subject(&mut commands, root, mesh.clone(), &request.material);
        let camera = commands
            .spawn((
                Name::new("Material Preview Camera"),
                RenderInternal,
                PreviewCamera,
                Camera3d::default(),
                Camera { order: -90, clear_color: ClearColorConfig::Custom(Color::srgb(0.07, 0.07, 0.08)), ..default() },
                RenderTarget::Image(ImageRenderTarget::from(image.clone())),
                Msaa::Off,
                tonemapping(request.unlit),
                Projection::Perspective(PerspectiveProjection { fov: 30f32.to_radians(), aspect_ratio: 1.0, near: 0.05, ..default() }),
                GeneratedEnvironmentMapLight { environment_map: environment, intensity: 600.0, ..default() },
                layer.clone(),
                ChildOf(root),
            ))
            .id();
        // Fondale a scacchi dietro il soggetto, figlio della camera.
        commands.spawn((
            Name::new("Material Preview Backdrop"),
            RenderInternal,
            Mesh3d(meshes.add(Rectangle::new(8.0, 8.0))),
            MeshMaterial3d(backdrop),
            Transform::from_xyz(0.0, 0.0, -9.0),
            NotShadowCaster,
            NoWireframe,
            layer.clone(),
            ChildOf(camera),
        ));
        // Where the lights go, in the frame of the studio: the key from the
        // right, above and in front of the mesh.
        for (name, illuminance, direction) in [("Key", 6000.0, Vec3::new(-0.6, -0.8, -0.5)), ("Fill", 1500.0, Vec3::new(0.8, -0.2, 0.3))] {
            commands.spawn((
                Name::new(format!("Material Preview {name} Light")),
                RenderInternal,
                DirectionalLight { illuminance, shadow_maps_enabled: false, ..default() },
                Transform::from_rotation(look(y_up::point(direction))),
                layer.clone(),
                ChildOf(root),
            ));
        }
        let reader = Reader::spawn(&mut commands, root);
        let material = request.material.clone();
        preview.studio = Some(Studio { root, camera, subject, material, image, reader, size, mesh: request.mesh, shape: mesh, unlit: request.unlit });
    }
    if let Some(studio) = &mut preview.studio {
        if studio.unlit != request.unlit {
            studio.unlit = request.unlit;
            commands.entity(studio.camera).insert(tonemapping(request.unlit));
        }
        if let Ok(mut transform) = transforms.get_mut(studio.camera) {
            let wanted = request.eye();
            if *transform != wanted {
                *transform = wanted;
            }
        }
        if studio.material != request.material {
            // Una mesh nuova: quella vecchia terrebbe il suo materiale finché
            // l'altro non è pronto.
            preview.graveyard.extend([studio.subject, studio.reader.entity]);
            studio.material = request.material.clone();
            studio.subject = spawn_subject(&mut commands, studio.root, studio.shape.clone(), &request.material);
            studio.reader = Reader::spawn(&mut commands, studio.root);
            preview.frame = None;
        }
    }

    // ----- miniature dei nodi
    let count = request.thumbnail_count.min(MAX_THUMBNAILS);
    let cell_size = request.thumbnail_size.clamp(32, 256);
    let columns = (count as f32).sqrt().ceil().max(1.0) as u32;
    let rows = (count as u32).div_ceil(columns).max(1);
    let stale = preview.grid.as_ref().is_some_and(|g| g.cells.len() != count || g.cell_size != cell_size || g.material != request.thumbnails);
    if stale || (count == 0 && preview.grid.is_some()) {
        if let Some(grid) = preview.grid.take() {
            preview.graveyard.push(grid.root);
        }
        preview.thumbnails = None;
    }
    if preview.grid.is_none() && count > 0 {
        let image = images.add(target_image(columns * cell_size, rows * cell_size));
        let layer = RenderLayers::layer(THUMBNAIL_LAYER);
        let root = commands.spawn((Name::new("Material Node Previews"), RenderInternal, Transform::default(), Visibility::default())).id();
        let quad = meshes.add(Rectangle::new(1.0, 1.0).z_up());
        let mut cells = Vec::new();
        for index in 0..count {
            let column = (index as u32 % columns) as f32;
            let row = (index as u32 / columns) as f32;
            // The cell (0, 0) is at the top left of the picture.
            let position = y_up::point(Vec3::new(column - (columns as f32 - 1.0) * 0.5, (rows as f32 - 1.0) * 0.5 - row, 0.0));
            let mut material = GraphMaterial::new(request.thumbnails.clone());
            material.set(CELL_PARAM, Vec4::splat(index as f32));
            cells.push(
                commands
                    .spawn((
                        Name::new("Material Node Preview"),
                        RenderInternal,
                        Mesh3d(quad.clone()),
                        material,
                        Transform::from_translation(position),
                        NotShadowCaster,
                        NoWireframe,
                        layer.clone(),
                        ChildOf(root),
                    ))
                    .id(),
            );
        }
        let camera = commands.spawn((
            Name::new("Material Node Preview Camera"),
            RenderInternal,
            PreviewCamera,
            Camera3d::default(),
            Camera { order: -91, clear_color: ClearColorConfig::Custom(Color::BLACK), ..default() },
            RenderTarget::Image(ImageRenderTarget::from(image.clone())),
            Msaa::Off,
            Tonemapping::None,
            DebandDither::Disabled,
            Projection::Orthographic(OrthographicProjection {
                scaling_mode: ScalingMode::Fixed { width: columns as f32, height: rows as f32 },
                near: 0.1,
                far: 20.0,
                ..OrthographicProjection::default_3d()
            }),
            Transform::from_xyz(5.0, 0.0, 0.0).looking_at(Vec3::ZERO, UP),
            layer.clone(),
            ChildOf(root),
        )).id();
        let reader = Reader::spawn(&mut commands, root);
        preview.grid = Some(Grid { root, camera, material: request.thumbnails.clone(), image, reader, cells, cell_size, columns, rows });
    }
    if let Some(grid) = &preview.grid {
        let _ = grid.rows;
        preview.thumbnail_columns = grid.columns;
    }

    // ----- quando disegnare
    let generation = materials_state.generation();
    let (same_view, same_materials, same_nodes) = match &preview.drawn {
        Some((drawn, seen)) => (
            *drawn == request,
            *seen == generation,
            drawn.thumbnails == request.thumbnails && drawn.thumbnail_count == request.thumbnail_count && drawn.thumbnail_size == request.thumbnail_size,
        ),
        None => (false, false, false),
    };
    if !same_view || !same_materials {
        // Chi sta girando la vista la girerà ancora: la camera resta accesa.
        preview.studio_fresh = 20;
        preview.drawn = Some((request.clone(), generation));
    }
    if !same_nodes || !same_materials {
        preview.grid_fresh = IDLE_BURST;
    }
    preview.frames = preview.frames.wrapping_add(1);
    // Fuori da Play il tempo è fermo, e con lui anche i materiali animati.
    let animated = !time.is_some_and(|time| time.is_paused()) && materials_state.status(&request.material).is_some_and(|status| status.animated);
    let studio_now = preview.studio_fresh > 0 || animated || preview.frames % IDLE_FRAMES < IDLE_BURST;
    // Le miniature non nello stesso frame dello studio, quando sono ferme.
    let grid_now = preview.grid_fresh > 0 || (preview.frames + IDLE_FRAMES / 2) % IDLE_FRAMES < IDLE_BURST;
    preview.studio_fresh = preview.studio_fresh.saturating_sub(1);
    preview.grid_fresh = preview.grid_fresh.saturating_sub(1);
    if let Some(studio) = &mut preview.studio {
        wake(&mut commands, &mut cameras, studio.camera, &mut studio.reader, &studio.image, studio_now);
    }
    if let Some(grid) = &mut preview.grid {
        wake(&mut commands, &mut cameras, grid.camera, &mut grid.reader, &grid.image, grid_now);
    }
}

fn spawn_subject(commands: &mut Commands, root: Entity, mesh: Handle<Mesh>, material: &str) -> Entity {
    commands
        .spawn((
            Name::new("Material Preview Mesh"),
            RenderInternal,
            Mesh3d(mesh),
            GraphMaterial::new(material.to_owned()),
            NotShadowCaster,
            NoWireframe,
            RenderLayers::layer(PREVIEW_LAYER),
            ChildOf(root),
        ))
        .id()
}

/// Disegna (e rilegge) uno studio solo nei frame in cui serve.
fn wake(commands: &mut Commands, cameras: &mut Query<&mut Camera, With<PreviewCamera>>, camera: Entity, reader: &mut Reader, image: &Handle<Image>, on: bool) {
    // Nel frame in cui nasce la camera non c'è ancora: è già accesa.
    if let Ok(mut camera) = cameras.get_mut(camera)
        && camera.is_active != on
    {
        camera.is_active = on;
    }
    let reading = on && reader.warm == 0;
    if on {
        reader.warm = reader.warm.saturating_sub(1);
    }
    if reading == reader.reading {
        return;
    }
    reader.reading = reading;
    if reading {
        commands.entity(reader.entity).insert(Readback::texture(image.clone()));
    } else {
        commands.entity(reader.entity).remove::<Readback>();
    }
}

/// Un'immagine con dentro nulla, nemmeno il fondale: tutta del colore di sfondo
/// (scuro, appena più blu che rosso), che nessun materiale lascia da solo.
fn is_blank(data: &[u8]) -> bool {
    let Some(first) = data.first_chunk::<4>() else { return true };
    first[0] < 32 && first[2] > first[0] && data.chunks_exact(4).all(|pixel| pixel == first)
}

/// Le immagini lette dalla GPU: via il padding delle righe (multipli di 256 byte).
fn collect_frame(
    event: On<ReadbackComplete>,
    images: Res<Assets<Image>>,
    mut preview: ResMut<MaterialPreview>,
) {
    let preview = preview.as_mut();
    // La richiesta può essere già di un altro materiale, e lo studio non ancora.
    let Some(request) = &preview.request else { return };
    let studio = preview.studio.as_ref().filter(|s| s.reader.entity == event.entity && s.material == request.material);
    let grid = preview.grid.as_ref().filter(|g| g.reader.entity == event.entity && g.material == request.thumbnails);
    let (image, slot) = match (studio, grid) {
        (Some(studio), _) => (studio.image.clone(), &mut preview.frame),
        (_, Some(grid)) => (grid.image.clone(), &mut preview.thumbnails),
        _ => return,
    };
    let Some(size) = images.get(&image).map(|image| image.size()) else { return };
    let (width, height) = (size.x as usize, size.y as usize);
    let padded = (width * 4).div_ceil(256) * 256;
    if event.data.len() < padded * (height - 1) + width * 4 {
        return;
    }
    let mut data = Vec::with_capacity(width * height * 4);
    for row in 0..height {
        data.extend_from_slice(&event.data[row * padded..row * padded + width * 4]);
    }
    // Solo il colore di sfondo: il gioco sta ancora preparando i suoi shader.
    if studio.is_some() && is_blank(&data) {
        return;
    }
    // Un'immagine uguale a quella di prima non è nuova: l'editor non la riscarica.
    if slot.as_ref().is_some_and(|frame| frame.data == data) {
        return;
    }
    // Da un numero che cresce anche se il gioco riparte.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64);
    preview.serial = now.max(preview.serial + 1);
    *slot = Some(PreviewFrame { width: width as u32, height: height as u32, data, serial: preview.serial });
}

/// An environment map with a gradient (bright sky, horizon, dark ground): it
/// gives the preview reflections and diffuse light without a file. Up is +Z.
pub fn environment_cubemap() -> Image {
    const SIZE: usize = 32;
    let mut data = Vec::with_capacity(SIZE * SIZE * 6 * 8);
    for face in 0..6 {
        for j in 0..SIZE {
            for i in 0..SIZE {
                let u = 2.0 * (i as f32 + 0.5) / SIZE as f32 - 1.0;
                let v = 2.0 * (j as f32 + 0.5) / SIZE as f32 - 1.0;
                let direction = cube_direction_back(match face {
                    0 => Vec3::new(1.0, -v, -u),
                    1 => Vec3::new(-1.0, -v, u),
                    2 => Vec3::new(u, 1.0, v),
                    3 => Vec3::new(u, -1.0, -v),
                    4 => Vec3::new(u, -v, 1.0),
                    _ => Vec3::new(-u, -v, -1.0),
                })
                .normalize();
                let sky = Vec3::new(0.55, 0.7, 1.0).lerp(Vec3::new(1.0, 1.0, 1.0), (1.0 - direction.z).clamp(0.0, 1.0).powi(3));
                let ground = Vec3::new(0.18, 0.16, 0.14);
                let blend = (direction.z * 6.0 + 0.5).clamp(0.0, 1.0);
                // A bright "window" high up, behind the mesh: metals get a
                // reflection that reads.
                let window = (direction.dot(Vec3::new(-0.45, 0.5, 0.75).normalize()) - 0.9).max(0.0) * 60.0;
                let color = ground.lerp(sky, blend) + Vec3::splat(window);
                for channel in [color.x, color.y, color.z, 1.0] {
                    data.extend_from_slice(&f32_to_f16(channel).to_le_bytes());
                }
            }
        }
    }
    let mut image = Image::new(
        Extent3d { width: SIZE as u32, height: SIZE as u32, depth_or_array_layers: 6 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_view_descriptor = Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..default() });
    image
}

/// `f32` → half float (valori finiti e non negativi piccoli: basta per i colori).
fn f32_to_f16(value: f32) -> u16 {
    let bits = value.max(0.0).min(65504.0).to_bits();
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = bits & 0x007f_ffff;
    if exponent <= 0 {
        // Sotto il minimo normale dei half: zero (il denormale non serve qui).
        0
    } else if exponent >= 31 {
        0x7bff
    } else {
        ((exponent as u16) << 10) | (mantissa >> 13) as u16
    }
}

fn checker_image() -> Image {
    const SIZE: usize = 64;
    let mut data = Vec::with_capacity(SIZE * SIZE * 4);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let light = ((x / 4) + (y / 4)) % 2 == 0;
            let value = if light { 46 } else { 30 };
            data.extend_from_slice(&[value, value, value + 2, 255]);
        }
    }
    Image::new(
        Extent3d { width: SIZE as u32, height: SIZE as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_empty_background_is_blank() {
        assert!(is_blank(&[17, 17, 19, 255].repeat(16)));
        // Un materiale nero che riempie l'immagine è un'immagine vera.
        assert!(!is_blank(&[0, 0, 0, 255].repeat(16)));
        let mut drawn = [17, 17, 19, 255].repeat(16);
        drawn[20] = 90;
        assert!(!is_blank(&drawn));
    }

    #[test]
    fn half_floats() {
        assert_eq!(f32_to_f16(0.0), 0);
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(0.5), 0x3800);
        assert_eq!(f32_to_f16(2.0), 0x4000);
        assert_eq!(f32_to_f16(-3.0), 0);
        assert_eq!(f32_to_f16(1.0e9), 0x7bff);
    }

    /// Yaw goes to the right of the picture, pitch up; the top stays up.
    #[test]
    fn the_orbit_starts_in_front_of_the_mesh() {
        let request = |yaw: f32, pitch: f32| PreviewRequest {
            material: String::new(),
            mesh: PreviewMesh::Sphere,
            size: 64,
            yaw,
            pitch,
            distance: 3.0,
            unlit: false,
            thumbnails: String::new(),
            thumbnail_count: 0,
            thumbnail_size: 32,
        };
        let front = request(0.0, 0.0).eye();
        assert!(front.translation.abs_diff_eq(crate::axes::FORWARD * 3.0, 1e-5));
        let right = crate::axes::look_right(front.rotation);
        assert!(request(30.0, 0.0).eye().translation.dot(right) > 0.0);
        assert!(request(0.0, 30.0).eye().translation.z > 0.0);
    }

    #[test]
    fn environment_is_a_cubemap() {
        let image = environment_cubemap();
        assert_eq!(image.texture_descriptor.size.depth_or_array_layers, 6);
        assert_eq!(image.data.as_ref().map(Vec::len), Some(32 * 32 * 6 * 8));
    }
}
