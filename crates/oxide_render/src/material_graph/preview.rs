//! Material preview for the editor, rendered by the game.
//!
//! Two small internal "studios", on render layers of their own, invisible to the cameras
//! of the game and of the editor:
//!
//! - **material**: a mesh (sphere, cube, plane, cylinder) with the material being
//!   previewed, two lights, a gradient environment map and a checkered
//!   backdrop (to see transparency), shot by an orbiting camera;
//! - **node thumbnails**: a grid of squares, one per node, each with
//!   the "node preview" material (the node's output as unlit
//!   color), shot by an orthographic camera into a single image.
//! The studio is laid out as a photographer would (right, up, towards the
//! camera) and carried into the world with [`y_up::point`]: with no yaw the
//! camera faces the front of the mesh (+X).
//!
//! The images are read from the GPU on every frame ([`PreviewFrame`], RGBA8
//! sRGB) and the editor asks for them via BRP (`oxide.material.preview`). With no
//! requests for a few seconds the studios are dismantled: with the editor closed they
//! cost nothing.

use super::core::codegen::CELL_PARAM;
use super::runtime::{GraphMaterial, GraphMaterials};
use crate::axes::{MeshFromYUp, MeshFromYUpShape, UP, cube_direction_back, look, y_up};
use crate::settings::RenderInternal;
use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ImageRenderTarget, RenderTarget, ScalingMode};
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::{GeneratedEnvironmentMapLight, NotShadowCaster};
use bevy::pbr::wireframe::NoWireframe;
use bevy::pbr::{ScreenSpaceTransmission, ScreenSpaceTransmissionQuality};
use bevy::mesh::VertexAttributeValues;
use bevy::prelude::*;
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor, TextureViewDimension};
use bevy::render::view::Msaa;
use bevy::window::WindowRef;
use oxide_platform::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// When still, every how many frames the preview is redrawn anyway (textures and
/// shaders that finish loading).
const IDLE_FRAMES: u32 = 48;
/// And for how many frames in a row.
const IDLE_BURST: u32 = 6;
/// Where every shader has somebody waiting for it: how many frames the studio is empty at
/// first. The light of its surroundings comes with the second or the third, and a material
/// drawn before then would be compiled without it too, for nothing.
const UNSEEN_FRAMES: u32 = 4;
/// How many frames to let pass after a material change before reading
/// the image: the first ones may still show the previous one.
const WARM_FRAMES: u32 = 3;

/// Render layer of the material studio.
pub const PREVIEW_LAYER: usize = 30;
/// Render layer of the node thumbnail grid.
pub const THUMBNAIL_LAYER: usize = 29;
/// Prefix of the "live" paths used by the previews (they are not files).
pub const PREVIEW_PREFIX: &str = "@preview/";
/// With no requests for this time the studios are dismantled.
const IDLE_TIMEOUT: Duration = Duration::from_secs(4);
/// Thumbnails at most (one shader for all of them, one cell of the image each).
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

/// What the editor wants to see.
#[derive(Clone, PartialEq, Debug)]
pub struct PreviewRequest {
    /// The material (Content path or live key) on the mesh.
    pub material: String,
    pub mesh: PreviewMesh,
    /// Side of the image, in pixels.
    pub size: u32,
    /// Orbit of the camera, in degrees: around the vertical axis (0 in front of
    /// the mesh, positive towards the right of the picture) and above the horizon.
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    /// Unlit: the colors reach the image as they are.
    pub unlit: bool,
    /// The material of the node thumbnails and how many there are: each cell picks
    /// its own with the [`CELL_PARAM`] parameter.
    pub thumbnails: String,
    pub thumbnail_count: usize,
    /// Side of a thumbnail, in pixels.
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

/// An image read from the GPU: RGBA8 sRGB, rows without padding.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// Changes with every image different from the previous one, even if the game restarts.
    pub serial: u64,
}

#[derive(Resource, Default)]
pub struct MaterialPreview {
    request: Option<PreviewRequest>,
    touched: Option<Instant>,
    /// The last image of the material studio.
    pub frame: Option<PreviewFrame>,
    /// The last image of the thumbnail grid.
    pub thumbnails: Option<PreviewFrame>,
    /// Columns of the thumbnail grid.
    pub thumbnail_columns: u32,
    /// The studio is drawn in the window and not in an image to read back: a page that
    /// only shows a material. To set before the first request.
    pub on_screen: bool,
    /// There is no game around, only this ([`super::MaterialStudioPlugin`]), and here is the
    /// backdrop to use.
    pub(super) alone: Option<Handle<super::studio::Checkers>>,
    /// With `on_screen`: out of sight, nothing is drawn and everything is kept.
    pub still: bool,
    studio: Option<Studio>,
    grid: Option<Grid>,
    environment: Option<Handle<Image>>,
    backdrop: Option<Handle<StandardMaterial>>,
    /// What the studios show (request and generation of the materials) and
    /// for how many frames they still need redrawing.
    drawn: Option<(PreviewRequest, u64)>,
    studio_fresh: u32,
    grid_fresh: u32,
    frames: u32,
    /// The number of the last image.
    serial: u64,
    /// Studios to dismantle at the start of the next frame (see [`bury`]).
    graveyard: Vec<Entity>,
}

impl MaterialPreview {
    /// The material asked for last.
    pub fn material(&self) -> Option<&str> {
        self.request.as_ref().map(|request| request.material.as_str())
    }

    /// Asks for (or renews) the preview. It must be called again at intervals: with no
    /// requests the preview turns off.
    pub fn request(&mut self, request: PreviewRequest) {
        // An image is valid only for the material it was rendered with.
        if self.request.as_ref().is_none_or(|old| old.material != request.material) {
            self.frame = None;
        }
        if self.request.as_ref().is_none_or(|old| old.thumbnails != request.thumbnails) {
            self.thumbnails = None;
        }
        self.request = Some(request);
        self.touched = Some(Instant::now());
    }

    /// The studio camera and where it must be. The requests arrive at the end of the
    /// frame: whoever receives them moves it right away, so the image of this frame is
    /// already the right one.
    pub fn camera(&self) -> Option<(Entity, GlobalTransform)> {
        Some((self.studio.as_ref()?.camera, GlobalTransform::from(self.request.as_ref()?.eye())))
    }

    /// The mesh with the material of the studio.
    pub fn subject(&self) -> Option<Entity> {
        self.studio.as_ref().map(|studio| studio.subject)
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
    /// Frames drawn before the subject is shown ([`UNSEEN_FRAMES`]).
    unseen: u32,
}

/// With the light the image is the game's; without it, the color of the material
/// arrives intact, equal to the sample in the node.
fn tonemapping(unlit: bool) -> Tonemapping {
    if unlit { Tonemapping::None } else { Tonemapping::TonyMcMapface }
}

/// Whoever reads an image back from the GPU. On every material change a new one
/// is made: the reads still in flight are of the old one and do not count.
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

/// The preview cameras: they are not the editor camera (no Patina
/// or scene rendering settings).
#[derive(Component, Default)]
pub struct PreviewCamera;

pub(super) fn build(app: &mut App) {
    app.init_resource::<MaterialPreview>()
        .init_resource::<super::preview_desk::PreviewSessions>()
        .add_observer(collect_frame)
        .add_systems(First, bury)
        .add_systems(PostUpdate, update_preview.before(super::runtime::MaterialGraphSystems));
}

/// Dismantles the studios set aside. At the start of the frame, not when it is decided:
/// Bevy queues commands on the cameras (the deferred components) in the same
/// frame, and on an entity that is already gone they panic.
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
    clock: Option<Res<super::clock::MaterialClock>>,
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
    let request = preview.request.clone().expect("checked above");

    // ----- material studio
    let size = request.size.clamp(64, 1024).next_multiple_of(64);
    if preview.studio.as_ref().is_some_and(|s| s.size != size || s.mesh != request.mesh) {
        if let Some(studio) = preview.studio.take() {
            preview.graveyard.push(studio.root);
        }
        preview.frame = None;
    }
    if preview.studio.is_none() {
        let environment = preview.environment.get_or_insert_with(|| images.add(environment_cubemap())).clone();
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
                ScreenSpaceTransmission { steps: 2, quality: ScreenSpaceTransmissionQuality::Medium },
                Camera { order: -90, clear_color: ClearColorConfig::Custom(Color::srgb(0.07, 0.07, 0.08)), ..default() },
                RenderTarget::Image(ImageRenderTarget::from(image.clone())),
                // From the first frame: added a moment later, the glass would be drawn
                // once without the depth it looks for behind itself.
                (Msaa::Off, DepthPrepass),
                tonemapping(request.unlit),
                Projection::Perspective(PerspectiveProjection { fov: 30f32.to_radians(), aspect_ratio: 1.0, near: 0.05, ..default() }),
                GeneratedEnvironmentMapLight { environment_map: environment, intensity: 600.0, ..default() },
                layer.clone(),
                ChildOf(root),
            ))
            .id();
        if preview.on_screen {
            // The window is the picture, and the page around it the backdrop.
            commands.entity(camera).insert(RenderTarget::Window(WindowRef::Primary));
        }
        if preview.alone.is_none() {
            commands.entity(camera).insert(DeferredPrepass);
        }
        // Checkered backdrop behind the subject, child of the camera.
        let mut backdrop = commands.spawn((
            Name::new("Material Preview Backdrop"),
            RenderInternal,
            Mesh3d(meshes.add(backdrop_mesh(if preview.on_screen { 4.0 } else { 1.0 }))),
            Transform::from_xyz(0.0, 0.0, -9.0),
            NotShadowCaster,
            NoWireframe,
            layer.clone(),
            ChildOf(camera),
        ));
        match &preview.alone {
            Some(checkers) => backdrop.insert(MeshMaterial3d(checkers.clone())),
            None => {
                let checkers = preview.backdrop.get_or_insert_with(|| {
                    standard.add(StandardMaterial { base_color_texture: Some(images.add(checker_image())), unlit: true, ..default() })
                });
                backdrop.insert(MeshMaterial3d(checkers.clone()))
            }
        };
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
        preview.studio = Some(Studio { root, camera, subject, material, image, reader, size, mesh: request.mesh, shape: mesh, unlit: request.unlit, unseen: 0 });
    }
    if let Some(studio) = &mut preview.studio {
        if preview.alone.is_some() && studio.unseen <= UNSEEN_FRAMES {
            let seen = if studio.unseen < UNSEEN_FRAMES { Visibility::Hidden } else { Visibility::Inherited };
            commands.entity(studio.subject).insert(seen);
            studio.unseen += 1;
        }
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
            // A new mesh: the old one would keep its material until
            // the other is ready.
            preview.graveyard.extend([studio.subject, studio.reader.entity]);
            studio.material = request.material.clone();
            studio.subject = spawn_subject(&mut commands, studio.root, studio.shape.clone(), &request.material);
            studio.unseen = studio.unseen.min(UNSEEN_FRAMES);
            studio.reader = Reader::spawn(&mut commands, studio.root);
            preview.frame = None;
        }
    }

    // ----- node thumbnails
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
            (Msaa::Off, DepthPrepass),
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
        if preview.alone.is_none() {
            commands.entity(camera).insert(DeferredPrepass);
        }
        let reader = Reader::spawn(&mut commands, root);
        preview.grid = Some(Grid { root, camera, material: request.thumbnails.clone(), image, reader, cells, cell_size, columns, rows });
    }
    if let Some(grid) = &preview.grid {
        let _ = grid.rows;
        preview.thumbnail_columns = grid.columns;
    }

    // ----- when to draw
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
        // Whoever is turning the view will turn it again: the camera stays on.
        preview.studio_fresh = 20;
        preview.drawn = Some((request.clone(), generation));
    }
    if !same_nodes || !same_materials {
        preview.grid_fresh = IDLE_BURST;
    }
    // A browser compiles a shader in a second or more. Until then there is a hole in the
    // picture: who asked keeps the one before, and has the new one as soon as it is there.
    let compiling = |path: &str| {
        preview.alone.is_some() && !materials_state.is_drawn(path) && materials_state.status(path).is_some_and(|status| status.state == super::MaterialState::Ready)
    };
    let (studio_waits, grid_waits) = (compiling(&request.material), compiling(&request.thumbnails));
    if studio_waits {
        preview.studio_fresh = preview.studio_fresh.max(IDLE_BURST);
    }
    if grid_waits {
        preview.grid_fresh = preview.grid_fresh.max(IDLE_BURST);
    }
    preview.frames = preview.frames.wrapping_add(1);
    // Animated materials move while the material clock runs (always, inside the editor).
    let animated = clock.is_some_and(|clock| clock.running()) && materials_state.status(&request.material).is_some_and(|status| status.animated);
    let studio_now = if preview.on_screen { !preview.still } else { preview.studio_fresh > 0 || animated || preview.frames % IDLE_FRAMES < IDLE_BURST };
    // The thumbnails not in the same frame as the studio, when still.
    let grid_now = preview.grid_fresh > 0 || (preview.frames + IDLE_FRAMES / 2) % IDLE_FRAMES < IDLE_BURST;
    preview.studio_fresh = preview.studio_fresh.saturating_sub(1);
    preview.grid_fresh = preview.grid_fresh.saturating_sub(1);
    if let Some(studio) = &mut preview.studio {
        if preview.on_screen || studio_waits {
            // Nobody reads it back, or not yet.
            studio.reader.warm = WARM_FRAMES;
        }
        wake(&mut commands, &mut cameras, studio.camera, &mut studio.reader, &studio.image, studio_now);
    }
    if let Some(grid) = &mut preview.grid {
        if grid_waits {
            grid.reader.warm = WARM_FRAMES;
        }
        wake(&mut commands, &mut cameras, grid.camera, &mut grid.reader, &grid.image, grid_now);
    }
}

/// The checkers behind the subject, 8 m high and `aspect` times as wide: a window can be
/// much wider than an image of the preview.
fn backdrop_mesh(aspect: f32) -> Mesh {
    let mut mesh = Rectangle::new(8.0 * aspect, 8.0).mesh().build();
    if let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0) {
        for uv in uvs {
            uv[0] *= aspect;
        }
    }
    mesh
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

/// Draws (and reads back) a studio only in the frames in which it is needed.
fn wake(commands: &mut Commands, cameras: &mut Query<&mut Camera, With<PreviewCamera>>, camera: Entity, reader: &mut Reader, image: &Handle<Image>, on: bool) {
    // In the frame in which the camera is born it is not there yet: it is already on.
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

/// An image with nothing in it, not even the backdrop: all of the background color
/// (dark, slightly more blue than red), which no material leaves on its own.
fn is_blank(data: &[u8]) -> bool {
    let Some(first) = data.first_chunk::<4>() else { return true };
    first[0] < 32 && first[2] > first[0] && data.chunks_exact(4).all(|pixel| pixel == first)
}

/// The images read from the GPU: without the row padding (multiples of 256 bytes).
fn collect_frame(
    event: On<ReadbackComplete>,
    images: Res<Assets<Image>>,
    mut preview: ResMut<MaterialPreview>,
) {
    let preview = preview.as_mut();
    // The request may already be for another material, and the studio not yet.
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
    // Only the background color: the game is still preparing its shaders.
    if studio.is_some() && is_blank(&data) {
        return;
    }
    // An image equal to the previous one is not new: the editor does not download it again.
    if slot.as_ref().is_some_and(|frame| frame.data == data) {
        return;
    }
    // From a number that grows even if the game restarts.
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64);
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

/// `f32` → half float (finite, small non-negative values: enough for colors).
fn f32_to_f16(value: f32) -> u16 {
    let bits = value.max(0.0).min(65504.0).to_bits();
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = bits & 0x007f_ffff;
    if exponent <= 0 {
        // Below the normal minimum of the halves: zero (the denormal is not needed here).
        0
    } else if exponent >= 31 {
        0x7bff
    } else {
        ((exponent as u16) << 10) | (mantissa >> 13) as u16
    }
}

/// It repeats: the backdrop of a wide window shows it more than once.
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
    let mut image = Image::new(
        Extent3d { width: SIZE as u32, height: SIZE as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor { address_mode_u: ImageAddressMode::Repeat, ..default() });
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_empty_background_is_blank() {
        assert!(is_blank(&[17, 17, 19, 255].repeat(16)));
        // A black material that fills the image is a real image.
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
