//! Video projectors and screens of the stage.
//!
//! Both show a texture from a [`StageSource`]: a test pattern (to line up a
//! projection), an image of the Content, or a camera of the level (an
//! internal camera renders it into a texture, so the original keeps
//! rendering where it was).
//!
//! - A [`Projector`] throws the texture on whatever surfaces are inside its
//!   frustum, with perspective, brightness falling with the distance and
//!   the angle: what is needed to prepare projection mapping away from the
//!   venue. It is drawn by [`ProjectorMaterial`] (`projector.wesl`) on the
//!   back faces of the frustum, reading the depth prepass that every 3D
//!   camera of the engine has.
//! - A [`Screen`] is a flat surface that glows with the texture: an LED wall
//!   or a monitor.

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::camera::RenderTarget;
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::mesh::{Indices, MeshVertexBufferLayoutRef, PrimitiveTopology};
use bevy::pbr::{MaterialPipeline, MaterialPipelineKey};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, CompareFunction, Extent3d, Face, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError, TextureDimension, TextureFormat, TextureUsages,
};
use bevy::shader::ShaderRef;
use bevy::transform::helper::TransformHelper;
use oxide_remote::EditorOnly;

use super::fixture::StageMeshes;
use super::{StageOverrides, StageRoot, part, spawn_root};

pub const SHADER_PATH: &str = "embedded://oxide_live/stage/projector.wesl";

/// What a projector or a screen shows.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum StageSource {
    /// A grid with colour bars, to line up a projection.
    #[default]
    TestPattern,
    /// `image`, a texture of the Content.
    Image,
    /// `camera`, the name of a camera of the level.
    Camera,
}

/// A video projector.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, Visibility, SourceLive)]
pub struct Projector {
    pub source: StageSource,
    /// Content path of the image (source `Image`).
    pub image: String,
    /// Name of the camera (source `Camera`).
    pub camera: String,
    /// Size of the texture rendered from a camera.
    pub resolution: UVec2,
    /// Horizontal throw angle in degrees.
    pub fov: f32,
    /// Width over height of the image.
    pub aspect: f32,
    /// Brightness of the image on a white wall facing the projector at
    /// `reference_distance` metres (1 = the image as it is).
    pub brightness: f32,
    pub reference_distance: f32,
    pub tint: Color,
    /// How far the light reaches, in metres.
    pub range: f32,
    /// Soft edge of the image, as a fraction of its size.
    pub edge: f32,
    pub enabled: bool,
}

impl Default for Projector {
    fn default() -> Self {
        Self {
            source: StageSource::TestPattern,
            image: String::new(),
            camera: String::new(),
            resolution: UVec2::new(640, 360),
            fov: 40.0,
            aspect: 16.0 / 9.0,
            brightness: 4.0,
            reference_distance: 8.0,
            tint: Color::WHITE,
            range: 40.0,
            edge: 0.01,
            enabled: true,
        }
    }
}

/// A surface that shows a texture (LED wall, monitor). It faces its +Z.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, Visibility, SourceLive)]
pub struct Screen {
    pub source: StageSource,
    pub image: String,
    pub camera: String,
    pub resolution: UVec2,
    /// Width and height in metres.
    pub size: Vec2,
    /// How bright the surface glows (1 = a bright monitor).
    pub brightness: f32,
    pub tint: Color,
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            source: StageSource::TestPattern,
            image: String::new(),
            camera: String::new(),
            resolution: UVec2::new(640, 360),
            size: Vec2::new(4.0, 2.25),
            brightness: 1.0,
            tint: Color::WHITE,
        }
    }
}

/// The texture a projector or screen shows now (not saved).
#[derive(Component, Default, Clone, Debug)]
pub struct SourceLive {
    pub image: Option<Handle<Image>>,
    pub error: Option<String>,
}

/// The internal camera that renders a camera of the level into a texture.
#[derive(Component)]
pub struct CaptureCamera {
    pub of: String,
}

struct Capture {
    image: Handle<Image>,
    camera: Entity,
    size: UVec2,
    used: bool,
}

/// Textures shared by the projectors and screens.
#[derive(Resource, Default)]
pub struct Sources {
    pattern: Option<Handle<Image>>,
    captures: HashMap<String, Capture>,
    shader: Option<Handle<Shader>>,
}

/// Uniform of [`ProjectorMaterial`] (see `projector.wesl`).
#[derive(Clone, Copy, Default, Debug, ShaderType)]
pub struct ProjectorUniform {
    pub clip_from_world: Mat4,
    pub position: Vec4,
    pub color: Vec4,
    pub params: Vec4,
}

/// The light of a projector on the stage.
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub struct ProjectorMaterial {
    #[uniform(0)]
    pub projector: ProjectorUniform,
    #[texture(1)]
    #[sampler(2)]
    pub image: Handle<Image>,
}

impl Material for ProjectorMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(SHADER_PATH.into())
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Add
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // Back faces only, whatever the depth: every pixel of the frustum's
        // footprint runs once, and the shader finds the surface itself.
        descriptor.primitive.cull_mode = Some(Face::Front);
        if let Some(depth) = descriptor.depth_stencil.as_mut() {
            depth.depth_compare = Some(CompareFunction::Always);
            depth.depth_write_enabled = Some(false);
        }
        Ok(())
    }
}

/// Keeps the projector shader loaded.
pub fn load_shader(server: Option<Res<AssetServer>>, sources: Option<ResMut<Sources>>) {
    if let (Some(server), Some(mut sources)) = (server, sources) {
        sources.shader = Some(server.load(SHADER_PATH));
    }
}

/// A test card: grid, border, centre cross and circle, colour bars.
pub fn test_pattern(width: u32, height: u32) -> Image {
    let (w, h) = (width.max(16), height.max(16));
    let mut data = vec![0u8; (w * h * 4) as usize];
    let center = Vec2::new(w as f32, h as f32) * 0.5;
    let radius = h as f32 * 0.36;
    let bars: [[u8; 3]; 7] = [[235, 235, 235], [235, 235, 16], [16, 235, 235], [16, 235, 16], [235, 16, 235], [235, 16, 16], [16, 16, 235]];
    for y in 0..h {
        for x in 0..w {
            let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            let mut color = [24u8, 24, 28];
            let grid = (w / 16).max(8);
            if x % grid == 0 || y % grid == 0 {
                color = [150, 150, 150];
            }
            let band = (y as f32 / h as f32 - 0.5).abs() < 0.09;
            if band && (p.x - center.x).abs() < w as f32 * 0.35 {
                let i = ((p.x - (center.x - w as f32 * 0.35)) / (w as f32 * 0.7) * 7.0) as usize;
                color = bars[i.min(6)];
            }
            if ((p - center).length() - radius).abs() < 1.5 || (p.x - center.x).abs() < 1.0 || (p.y - center.y).abs() < 1.0 {
                color = [255, 255, 255];
            }
            if x < 3 || y < 3 || x >= w - 3 || y >= h - 3 {
                color = [255, 255, 255];
            }
            // Corners: red top left, green top right, blue bottom left, yellow bottom right.
            let corner = (w / 10).max(8);
            if x < corner + 3 && y < corner + 3 && x >= 3 && y >= 3 {
                color = [235, 30, 30];
            } else if x >= w - corner - 3 && y < corner + 3 && x < w - 3 && y >= 3 {
                color = [30, 235, 30];
            } else if x < corner + 3 && y >= h - corner - 3 && x >= 3 && y < h - 3 {
                color = [30, 30, 235];
            } else if x >= w - corner - 3 && y >= h - corner - 3 && x < w - 3 && y < h - 3 {
                color = [235, 235, 30];
            }
            let i = ((y * w + x) * 4) as usize;
            data[i..i + 3].copy_from_slice(&color);
            data[i + 3] = 255;
        }
    }
    Image::new(Extent3d { width: w, height: h, depth_or_array_layers: 1 }, TextureDimension::D2, data, TextureFormat::Rgba8UnormSrgb, RenderAssetUsages::default())
}

/// The logical path of a Content texture: LDR images become KTX2 on import.
pub fn content_texture_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let path = path.trim_start_matches('/').to_owned();
    match path.rsplit_once('.') {
        Some((stem, ext)) if matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg") => format!("{stem}.ktx2"),
        _ => path,
    }
}

struct SourceRequest<'a> {
    source: StageSource,
    image: &'a str,
    camera: &'a str,
    resolution: UVec2,
}

/// `Update`: the texture of every projector and screen; internal cameras
/// follow the cameras they render and go away when nobody uses them.
#[allow(clippy::type_complexity)]
pub fn update_sources(
    mut commands: Commands,
    server: Res<AssetServer>,
    mut images: ResMut<Assets<Image>>,
    mut sources: ResMut<Sources>,
    mut projectors: Query<(&Projector, &mut SourceLive), Without<Screen>>,
    mut screens: Query<(&Screen, &mut SourceLive), Without<Projector>>,
    cameras: Query<(&Name, &GlobalTransform, &Projection), (With<Camera3d>, Without<EditorOnly>)>,
    mut captures: Query<(&mut Transform, &mut Projection), (With<CaptureCamera>, With<EditorOnly>)>,
) {
    for capture in sources.captures.values_mut() {
        capture.used = false;
    }
    let mut resolve = |request: SourceRequest, sources: &mut Sources, images: &mut Assets<Image>, commands: &mut Commands| -> Result<Handle<Image>, String> {
        match request.source {
            StageSource::TestPattern => Ok(sources.pattern.get_or_insert_with(|| images.add(test_pattern(640, 360))).clone()),
            StageSource::Image => {
                if request.image.trim().is_empty() {
                    return Err("choose an image".into());
                }
                let handle: Handle<Image> = server.load(content_texture_path(request.image));
                if let bevy::asset::LoadState::Failed(err) = server.load_state(&handle) {
                    return Err(format!("{}: {err}", request.image));
                }
                Ok(handle)
            }
            StageSource::Camera => {
                let name = request.camera.trim();
                if name.is_empty() {
                    return Err("choose a camera".into());
                }
                let Some((_, global, projection)) = cameras.iter().find(|(n, ..)| n.as_str() == name) else {
                    return Err(format!("no camera {name:?} in this level"));
                };
                let size = request.resolution.clamp(UVec2::splat(16), UVec2::splat(4096));
                let stale = sources.captures.get(name).is_some_and(|c| c.size != size);
                if stale && let Some(old) = sources.captures.remove(name) {
                    commands.entity(old.camera).try_despawn();
                }
                let capture = sources.captures.entry(name.to_owned()).or_insert_with(|| {
                    let image = images.add(Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None));
                    let camera = commands
                        .spawn((
                            Name::new(format!("Capture of {name}")),
                            // Rendered in the frame it is spawned: the passes that
                            // sample the depth (height fog, Facet) need it bindable
                            // now, and single-sampled like the game's cameras.
                            Camera3d {
                                depth_texture_usages: (TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING).into(),
                                ..default()
                            },
                            Msaa::Off,
                            Camera { order: -20, ..default() },
                            RenderTarget::Image(image.clone().into()),
                            global.compute_transform(),
                            projection.clone(),
                            CaptureCamera { of: name.to_owned() },
                            EditorOnly,
                        ))
                        .id();
                    Capture { image, camera, size, used: true }
                });
                capture.used = true;
                if let Ok((mut transform, mut own)) = captures.get_mut(capture.camera) {
                    *transform = global.compute_transform();
                    // Keep the field of view; the aspect follows the texture.
                    if let (Projection::Perspective(theirs), Projection::Perspective(mine)) = (projection, own.as_mut())
                        && mine.fov != theirs.fov
                    {
                        mine.fov = theirs.fov;
                    }
                }
                Ok(capture.image.clone())
            }
        }
    };
    for (projector, mut live) in &mut projectors {
        let request = SourceRequest { source: projector.source, image: &projector.image, camera: &projector.camera, resolution: projector.resolution };
        let result = resolve(request, &mut sources, &mut images, &mut commands);
        set_live(&mut live, result);
    }
    for (screen, mut live) in &mut screens {
        let request = SourceRequest { source: screen.source, image: &screen.image, camera: &screen.camera, resolution: screen.resolution };
        let result = resolve(request, &mut sources, &mut images, &mut commands);
        set_live(&mut live, result);
    }
    sources.captures.retain(|_, capture| {
        if !capture.used {
            commands.entity(capture.camera).try_despawn();
        }
        capture.used
    });
}

fn set_live(live: &mut SourceLive, result: Result<Handle<Image>, String>) {
    match result {
        Ok(image) => {
            if live.image.as_ref() != Some(&image) {
                live.image = Some(image);
            }
            if live.error.is_some() {
                live.error = None;
            }
        }
        Err(err) => {
            if live.error.as_ref() != Some(&err) {
                live.error = Some(err);
            }
        }
    }
}

/// The parts of a projector.
#[derive(Component)]
pub struct ProjectorRig {
    root: Entity,
    volume: Entity,
    material: Handle<ProjectorMaterial>,
    lens: Handle<StandardMaterial>,
    shape: (u32, u32, u32),
}

/// The parts of a screen.
#[derive(Component)]
pub struct ScreenRig {
    root: Entity,
    surface: Entity,
    frame: Entity,
    material: Handle<StandardMaterial>,
}

/// The frustum of a projector looking along -Z, as a closed mesh with
/// outward faces (the material draws the back ones).
pub fn frustum_mesh(fov_degrees: f32, aspect: f32, range: f32) -> Mesh {
    let near = 0.05f32;
    let far = range.max(near * 2.0);
    let tan_x = (fov_degrees.clamp(1.0, 170.0).to_radians() * 0.5).tan();
    let tan_y = tan_x / aspect.max(0.05);
    let corners = |z: f32| [Vec3::new(-tan_x * z, -tan_y * z, -z), Vec3::new(tan_x * z, -tan_y * z, -z), Vec3::new(tan_x * z, tan_y * z, -z), Vec3::new(-tan_x * z, tan_y * z, -z)];
    let (n, f) = (corners(near), corners(far));
    let faces: [[Vec3; 4]; 6] = [[n[0], n[1], n[2], n[3]], [f[0], f[3], f[2], f[1]], [n[0], f[0], f[1], n[1]], [n[1], f[1], f[2], n[2]], [n[2], f[2], f[3], n[3]], [n[3], f[3], f[0], n[0]]];
    let center = (n.iter().chain(f.iter()).copied().sum::<Vec3>()) / 8.0;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();
    for face in faces {
        let mut quad = face;
        let mut normal = (quad[1] - quad[0]).cross(quad[2] - quad[0]).normalize_or_zero();
        let face_center = quad.iter().copied().sum::<Vec3>() / 4.0;
        if normal.dot(face_center - center) < 0.0 {
            quad.reverse();
            normal = -normal;
        }
        let first = positions.len() as u32;
        for corner in quad {
            positions.push(corner.to_array());
            normals.push(normal.to_array());
        }
        indices.extend_from_slice(&[first, first + 1, first + 2, first, first + 2, first + 3]);
    }
    let uvs = vec![[0.0f32, 0.0]; positions.len()];
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

fn shape_key(projector: &Projector, fov: f32) -> (u32, u32, u32) {
    ((fov * 100.0) as u32, (projector.aspect * 1000.0) as u32, (projector.range * 10.0) as u32)
}

/// Makes the parts of projectors and screens that have none.
#[allow(clippy::too_many_arguments)]
pub fn spawn_rigs(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut projector_materials: ResMut<Assets<ProjectorMaterial>>,
    mut stage_meshes: ResMut<StageMeshes>,
    mut sources: ResMut<Sources>,
    mut images: ResMut<Assets<Image>>,
    projectors: Query<(Entity, &Projector, Option<&ProjectorRig>, Option<&Name>)>,
    screens: Query<(Entity, &Screen, Option<&ScreenRig>, Option<&Name>)>,
    roots: Query<(), With<StageRoot>>,
) {
    let set = stage_meshes.get(&mut meshes);
    let body = |materials: &mut Assets<StandardMaterial>| materials.add(StandardMaterial { base_color: Color::srgb(0.08, 0.08, 0.09), perceptual_roughness: 0.5, ..default() });
    for (entity, projector, rig, name) in &projectors {
        if rig.is_some_and(|rig| roots.contains(rig.root)) {
            continue;
        }
        let label = name.map(|n| n.as_str().to_owned()).unwrap_or_else(|| "Projector".into());
        let root = spawn_root(&mut commands, entity, &label);
        let body = body(&mut materials);
        commands.spawn((Mesh3d(set.box_body.clone()), MeshMaterial3d(body), Transform::from_xyz(0.0, 0.0, 0.12).with_scale(Vec3::new(0.46, 0.18, 0.4)), part(entity), ChildOf(root)));
        let lens = materials.add(StandardMaterial { base_color: Color::BLACK, emissive: LinearRgba::rgb(40.0, 40.0, 44.0), ..default() });
        commands.spawn((
            Mesh3d(set.lens.clone()),
            MeshMaterial3d(lens.clone()),
            Transform::from_xyz(0.12, 0.0, -0.085).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)).with_scale(Vec3::new(0.6, 1.0, 0.6)),
            part(entity),
            ChildOf(root),
        ));
        let pattern = sources.pattern.get_or_insert_with(|| images.add(test_pattern(640, 360))).clone();
        let material = projector_materials.add(ProjectorMaterial { projector: ProjectorUniform::default(), image: pattern });
        let shape = shape_key(projector, projector.fov);
        let volume = commands
            .spawn((
                Mesh3d(meshes.add(frustum_mesh(projector.fov, projector.aspect, projector.range))),
                MeshMaterial3d(material.clone()),
                Transform::default(),
                NotShadowCaster,
                NotShadowReceiver,
                bevy::camera::visibility::NoFrustumCulling,
                part(entity),
                ChildOf(root),
            ))
            .id();
        commands.entity(entity).insert(ProjectorRig { root, volume, material, lens, shape });
    }
    for (entity, screen, rig, name) in &screens {
        if rig.is_some_and(|rig| roots.contains(rig.root)) {
            continue;
        }
        let label = name.map(|n| n.as_str().to_owned()).unwrap_or_else(|| "Screen".into());
        let root = spawn_root(&mut commands, entity, &label);
        let frame_material = body(&mut materials);
        let size = screen.size.max(Vec2::splat(0.05));
        let frame = commands
            .spawn((Mesh3d(set.box_body.clone()), MeshMaterial3d(frame_material), Transform::from_xyz(0.0, 0.0, -0.035).with_scale(Vec3::new(size.x + 0.06, size.y + 0.06, 0.06)), part(entity), ChildOf(root)))
            .id();
        let material = materials.add(StandardMaterial { base_color: Color::BLACK, unlit: true, ..default() });
        let surface = commands
            .spawn((Mesh3d(set.quad.clone()), MeshMaterial3d(material.clone()), Transform::from_scale(size.extend(1.0)), NotShadowCaster, part(entity), ChildOf(root)))
            .id();
        commands.entity(entity).insert(ScreenRig { root, surface, frame, material });
    }
}

fn linear(color: Color) -> Vec3 {
    let c = color.to_linear();
    Vec3::new(c.red, c.green, c.blue)
}

/// Updates the light of the projectors: texture, frustum, brightness.
pub fn apply_projectors(
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ProjectorMaterial>>,
    mut standard: ResMut<Assets<StandardMaterial>>,
    mut projectors: Query<(Entity, &Projector, &SourceLive, Option<&StageOverrides>, &mut ProjectorRig)>,
    mut volumes: Query<&mut Mesh3d>,
    helper: TransformHelper,
) {
    for (entity, projector, live, overrides, mut rig) in &mut projectors {
        let brightness = overrides.and_then(|o| o.scalar("brightness")).unwrap_or(projector.brightness).max(0.0);
        let fov = overrides.and_then(|o| o.scalar("fov")).unwrap_or(projector.fov).clamp(1.0, 170.0);
        let tint = overrides.and_then(|o| o.rgb("color")).map(Vec3::from_array).unwrap_or_else(|| linear(projector.tint));
        let enabled = overrides.and_then(|o| o.scalar("enabled")).map_or(projector.enabled, |v| v > 0.5);
        let shape = shape_key(projector, fov);
        if shape != rig.shape
            && let Ok(mut mesh) = volumes.get_mut(rig.volume)
        {
            mesh.0 = meshes.add(frustum_mesh(fov, projector.aspect, projector.range));
            rig.shape = shape;
        }
        let Ok(global) = helper.compute_global_transform(entity) else { continue };
        let aspect = projector.aspect.max(0.05);
        let fov_y = 2.0 * ((fov.to_radians() * 0.5).tan() / aspect).atan();
        let view = global.to_matrix().inverse();
        // Reverse-Z infinite perspective, like Bevy's cameras (only x, y and
        // w are used by the shader).
        let f = 1.0 / (fov_y * 0.5).tan();
        let projection = Mat4::from_cols(Vec4::new(f / aspect, 0.0, 0.0, 0.0), Vec4::new(0.0, f, 0.0, 0.0), Vec4::new(0.0, 0.0, 0.0, -1.0), Vec4::new(0.0, 0.0, 0.05, 0.0));
        let clip_from_world = projection * view;
        let on = enabled && live.image.is_some() && brightness > 0.0;
        if let Some(mut material) = materials.get_mut(&rig.material) {
            material.projector = ProjectorUniform {
                clip_from_world,
                position: global.translation().extend(projector.range.max(0.1)),
                color: (tint * brightness).extend(projector.reference_distance.max(0.1)),
                params: Vec4::new(projector.edge.clamp(0.0, 0.5), if on { 1.0 } else { 0.0 }, 0.0, 0.0),
            };
            if let Some(image) = &live.image
                && material.image != *image
            {
                material.image = image.clone();
            }
        }
        if let Some(mut lens) = standard.get_mut(&rig.lens) {
            let glow = if on { brightness * 60.0 } else { 0.0 };
            lens.emissive = LinearRgba::rgb(tint.x * glow, tint.y * glow, tint.z * glow);
        }
    }
}

/// Updates the screens: texture, size, brightness.
pub fn apply_screens(
    mut materials: ResMut<Assets<StandardMaterial>>,
    screens: Query<(&Screen, &SourceLive, Option<&StageOverrides>, &ScreenRig)>,
    mut transforms: Query<&mut Transform, Without<Screen>>,
) {
    for (screen, live, overrides, rig) in &screens {
        let brightness = overrides.and_then(|o| o.scalar("brightness")).unwrap_or(screen.brightness).max(0.0);
        let tint = overrides.and_then(|o| o.rgb("color")).map(Vec3::from_array).unwrap_or_else(|| linear(screen.tint));
        let size = screen.size.max(Vec2::splat(0.05));
        if let Ok(mut surface) = transforms.get_mut(rig.surface) {
            let scale = size.extend(1.0);
            if surface.scale != scale {
                surface.scale = scale;
            }
        }
        if let Ok(mut frame) = transforms.get_mut(rig.frame) {
            let scale = Vec3::new(size.x + 0.06, size.y + 0.06, 0.06);
            if frame.scale != scale {
                frame.scale = scale;
            }
        }
        if let Some(mut material) = materials.get_mut(&rig.material) {
            // Unlit: the texture times this colour is what reaches the screen,
            // outside the camera's exposure (like a monitor in a photo set to
            // the room). `brightness` 1 shows the image as it is; above 1 it
            // blooms.
            let k = brightness;
            material.base_color = Color::linear_rgb(tint.x * k, tint.y * k, tint.z * k);
            if material.base_color_texture != live.image {
                material.base_color_texture = live.image.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frustum_faces_point_out() {
        let mesh = frustum_mesh(40.0, 16.0 / 9.0, 10.0);
        assert_eq!(mesh.count_vertices(), 24);
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(normals)) = mesh.attribute(Mesh::ATTRIBUTE_NORMAL) else { panic!() };
        // The far cap faces away from the projector (-Z).
        assert!(normals.iter().any(|n| n[2] < -0.99));
        assert!(normals.iter().any(|n| n[2] > 0.99));
    }

    #[test]
    fn test_pattern_has_marked_corners() {
        let image = test_pattern(320, 180);
        let data = image.data.as_ref().unwrap();
        let pixel = |x: u32, y: u32| {
            let i = ((y * 320 + x) * 4) as usize;
            [data[i], data[i + 1], data[i + 2]]
        };
        assert_eq!(pixel(10, 10), [235, 30, 30]);
        assert_eq!(pixel(310, 170), [235, 235, 30]);
        assert_eq!(content_texture_path("stage\\poster.png"), "stage/poster.ktx2");
    }
}
