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
//! Le immagini si leggono dalla GPU a ogni frame ([`PreviewFrame`], RGBA8
//! sRGB) e l'editor le chiede via BRP (`oxide.material.preview`). Senza
//! richieste per qualche secondo gli studi si smontano: a editor chiuso non
//! costano nulla.

use super::core::codegen::CELL_PARAM;
use super::runtime::{GraphMaterial, GraphMaterials};
use crate::settings::RenderInternal;
use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ImageRenderTarget, RenderTarget, ScalingMode};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::light::{GeneratedEnvironmentMapLight, NotShadowCaster};
use bevy::prelude::*;
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor, TextureViewDimension};
use bevy::render::view::Msaa;
use std::time::{Duration, Instant};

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
    /// Orbita della camera: gradi intorno all'asse Y e sopra l'orizzonte.
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    /// Il materiale delle miniature dei nodi e quante sono: ogni cella sceglie
    /// la sua con il parametro [`CELL_PARAM`].
    pub thumbnails: String,
    pub thumbnail_count: usize,
    /// Lato di una miniatura, in pixel.
    pub thumbnail_size: u32,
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
    /// Il numero dell'ultima immagine.
    serial: u64,
    /// Studi da smontare all'inizio del prossimo frame (vedi [`bury`]).
    graveyard: Vec<Entity>,
}

impl MaterialPreview {
    /// Chiede (o rinnova) l'anteprima. Va richiamata a intervalli: senza
    /// richieste l'anteprima si spegne.
    pub fn request(&mut self, request: PreviewRequest) {
        self.request = Some(request);
        self.touched = Some(Instant::now());
    }

    pub fn active(&self) -> bool {
        self.request.is_some()
    }
}

struct Studio {
    root: Entity,
    camera: Entity,
    subject: Entity,
    image: Handle<Image>,
    reader: Entity,
    size: u32,
    mesh: PreviewMesh,
}

struct Grid {
    root: Entity,
    image: Handle<Image>,
    reader: Entity,
    cells: Vec<Entity>,
    cell_size: u32,
    columns: u32,
    rows: u32,
}

/// Le camere dell'anteprima: non sono la camera dell'editor (niente Patina
/// né impostazioni di rendering della scena).
#[derive(Component, Default)]
pub struct PreviewCamera;

#[derive(Component)]
struct StudioReader;

#[derive(Component)]
struct GridReader;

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
            entity.despawn();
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
    mut subjects: Query<&mut GraphMaterial>,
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
        };
        let mesh = mesh.clone().with_generated_tangents().unwrap_or(mesh);
        let root = commands.spawn((Name::new("Material Preview"), RenderInternal, Transform::default(), Visibility::default())).id();
        let subject = commands
            .spawn((
                Name::new("Material Preview Mesh"),
                RenderInternal,
                Mesh3d(meshes.add(mesh)),
                GraphMaterial::new(request.material.clone()),
                NotShadowCaster,
                layer.clone(),
                ChildOf(root),
            ))
            .id();
        let camera = commands
            .spawn((
                Name::new("Material Preview Camera"),
                RenderInternal,
                PreviewCamera,
                Camera3d::default(),
                Camera { order: -90, clear_color: ClearColorConfig::Custom(Color::srgb(0.07, 0.07, 0.08)), ..default() },
                RenderTarget::Image(ImageRenderTarget::from(image.clone())),
                Msaa::Off,
                Tonemapping::TonyMcMapface,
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
            layer.clone(),
            ChildOf(camera),
        ));
        for (name, illuminance, direction) in [("Key", 6000.0, Vec3::new(-0.6, -0.8, -0.5)), ("Fill", 1500.0, Vec3::new(0.8, -0.2, 0.3))] {
            commands.spawn((
                Name::new(format!("Material Preview {name} Light")),
                RenderInternal,
                DirectionalLight { illuminance, shadow_maps_enabled: false, ..default() },
                Transform::default().looking_to(direction, Vec3::Y),
                layer.clone(),
                ChildOf(root),
            ));
        }
        let reader = commands.spawn((Name::new("Material Preview Readback"), RenderInternal, Readback::texture(image.clone()), StudioReader, ChildOf(root))).id();
        preview.studio = Some(Studio { root, camera, subject, image, reader, size, mesh: request.mesh });
    }
    if let Some(studio) = &preview.studio {
        let _ = (&studio.image, studio.reader);
        if let Ok(mut transform) = transforms.get_mut(studio.camera) {
            let yaw = request.yaw.to_radians();
            let pitch = request.pitch.clamp(-89.0, 89.0).to_radians();
            let distance = request.distance.clamp(0.8, 20.0);
            let eye = Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()) * distance;
            let wanted = Transform::from_translation(eye).looking_at(Vec3::ZERO, Vec3::Y);
            if *transform != wanted {
                *transform = wanted;
            }
        }
        if let Ok(mut subject) = subjects.get_mut(studio.subject)
            && subject.material != request.material
        {
            subject.material = request.material.clone();
        }
    }

    // ----- miniature dei nodi
    let count = request.thumbnail_count.min(MAX_THUMBNAILS);
    let cell_size = request.thumbnail_size.clamp(32, 256);
    let columns = (count as f32).sqrt().ceil().max(1.0) as u32;
    let rows = (count as u32).div_ceil(columns).max(1);
    let stale = preview.grid.as_ref().is_some_and(|g| g.cells.len() != count || g.cell_size != cell_size);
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
        let quad = meshes.add(Rectangle::new(1.0, 1.0));
        let mut cells = Vec::new();
        for index in 0..count {
            let column = (index as u32 % columns) as f32;
            let row = (index as u32 / columns) as f32;
            // La cella (0, 0) è in alto a sinistra nell'immagine.
            let position = Vec3::new(column - (columns as f32 - 1.0) * 0.5, (rows as f32 - 1.0) * 0.5 - row, 0.0);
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
                        layer.clone(),
                        ChildOf(root),
                    ))
                    .id(),
            );
        }
        commands.spawn((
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
            Transform::from_xyz(0.0, 0.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
            layer.clone(),
            ChildOf(root),
        ));
        let reader = commands.spawn((Name::new("Material Node Preview Readback"), RenderInternal, Readback::texture(image.clone()), GridReader, ChildOf(root))).id();
        preview.grid = Some(Grid { root, image, reader, cells, cell_size, columns, rows });
    }
    if let Some(grid) = &preview.grid {
        let _ = (&grid.image, grid.reader, grid.rows);
        preview.thumbnail_columns = grid.columns;
        for cell in &grid.cells {
            if let Ok(mut subject) = subjects.get_mut(*cell)
                && subject.material != request.thumbnails
            {
                subject.material = request.thumbnails.clone();
            }
        }
    }
}

/// Le immagini lette dalla GPU: via il padding delle righe (multipli di 256 byte).
fn collect_frame(
    event: On<ReadbackComplete>,
    studio_readers: Query<(), With<StudioReader>>,
    grid_readers: Query<(), With<GridReader>>,
    images: Res<Assets<Image>>,
    mut preview: ResMut<MaterialPreview>,
) {
    let preview = preview.as_mut();
    let (image, slot) = if studio_readers.contains(event.entity) {
        (preview.studio.as_ref().map(|s| s.image.clone()), &mut preview.frame)
    } else if grid_readers.contains(event.entity) {
        (preview.grid.as_ref().map(|g| g.image.clone()), &mut preview.thumbnails)
    } else {
        return;
    };
    let Some(size) = image.and_then(|handle| images.get(&handle).map(|image| image.size())) else { return };
    let (width, height) = (size.x as usize, size.y as usize);
    let padded = (width * 4).div_ceil(256) * 256;
    if event.data.len() < padded * (height - 1) + width * 4 {
        return;
    }
    let mut data = Vec::with_capacity(width * height * 4);
    for row in 0..height {
        data.extend_from_slice(&event.data[row * padded..row * padded + width * 4]);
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

/// Una mappa d'ambiente a gradiente (cielo chiaro, orizzonte, suolo scuro):
/// dà riflessi e luce diffusa all'anteprima senza un file.
fn environment_cubemap() -> Image {
    const SIZE: usize = 32;
    let mut data = Vec::with_capacity(SIZE * SIZE * 6 * 8);
    for face in 0..6 {
        for j in 0..SIZE {
            for i in 0..SIZE {
                let u = 2.0 * (i as f32 + 0.5) / SIZE as f32 - 1.0;
                let v = 2.0 * (j as f32 + 0.5) / SIZE as f32 - 1.0;
                let direction = match face {
                    0 => Vec3::new(1.0, -v, -u),
                    1 => Vec3::new(-1.0, -v, u),
                    2 => Vec3::new(u, 1.0, v),
                    3 => Vec3::new(u, -1.0, -v),
                    4 => Vec3::new(u, -v, 1.0),
                    _ => Vec3::new(-u, -v, -1.0),
                }
                .normalize();
                let sky = Vec3::new(0.55, 0.7, 1.0).lerp(Vec3::new(1.0, 1.0, 1.0), (1.0 - direction.y).clamp(0.0, 1.0).powi(3));
                let ground = Vec3::new(0.18, 0.16, 0.14);
                let blend = (direction.y * 6.0 + 0.5).clamp(0.0, 1.0);
                // Una "finestra" luminosa in alto: dà un riflesso leggibile ai metalli.
                let window = (direction.dot(Vec3::new(-0.5, 0.75, 0.45).normalize()) - 0.9).max(0.0) * 60.0;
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
    fn half_floats() {
        assert_eq!(f32_to_f16(0.0), 0);
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(0.5), 0x3800);
        assert_eq!(f32_to_f16(2.0), 0x4000);
        assert_eq!(f32_to_f16(-3.0), 0);
        assert_eq!(f32_to_f16(1.0e9), 0x7bff);
    }

    #[test]
    fn environment_is_a_cubemap() {
        let image = environment_cubemap();
        assert_eq!(image.texture_descriptor.size.depth_or_array_layers, 6);
        assert_eq!(image.data.as_ref().map(Vec::len), Some(32 * 32 * 6 * 8));
    }
}
