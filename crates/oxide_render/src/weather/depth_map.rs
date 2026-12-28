//! The precipitation depth map: the scene seen **from where the rain comes**, so that
//! it does not rain under a roof.
//!
//! An orthographic camera above the viewer, tilted along the fall of the rain (the
//! wind slants it), draws the depth of the Bevy and Facet meshes of a square of
//! [`MAP_EXTENT`] metres into [`MAP_SIZE`]² texels; the depth is copied into a texture
//! that lives on ([`PrecipitationMapGpu`]) with the matrices that read it. The
//! particles (collision from above, the Ground Surface shape), the surface pass and
//! the far rain read it. Beyond the square everything counts as open sky.
//!
//! The camera snaps to its texel grid so the map does not shimmer, and renders only
//! when the viewer moved by a texel, when the fall turned, or every few frames for
//! what moves. It exists only while rain, snow or dust fall.

use bevy::asset::{RenderAssetUsages, embedded_asset, load_embedded_asset};
use bevy::camera::{ClearColorConfig, ImageRenderTarget, RenderTarget, ScalingMode};
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass, ViewPrepassTextures};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::binding_types::{texture_depth_2d, texture_storage_2d};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::ExtractedView;
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};

use super::{LevelWeather, ViewWeather, WeatherSystems, WeatherViewer};
use crate::settings::RenderInternal;

/// Side of the square the map covers, metres.
pub const MAP_EXTENT: f32 = 64.0;
/// Texels per side (12.5 cm per texel).
pub const MAP_SIZE: u32 = 512;
/// How high above the viewer the camera looks down from, metres.
pub const MAP_HEIGHT: f32 = 200.0;
/// Depth range of the camera, metres.
pub const MAP_DEPTH: f32 = 400.0;
/// Frames between two refreshes when nothing moved (for what moves in the scene).
pub const REFRESH_FRAMES: u32 = 6;
/// The steepest tilt of the fall from the vertical.
const MAX_TILT: f32 = 0.7;

/// The camera of the map.
#[derive(Component, Clone, Copy, Default, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct PrecipitationCapture;

/// Whether the map holds anything this frame (copied to the render world).
#[derive(Resource, Clone, Copy, Default, Debug, ExtractResource)]
#[extract_app(RenderApp)]
pub struct PrecipitationMapState {
    pub enabled: bool,
    /// Towards where the precipitation falls (unit vector).
    pub fall: Vec3,
    /// The centre of the square on the ground, snapped.
    pub center: Vec3,
    /// Where the viewer is.
    pub viewer: Vec3,
}

/// Where a point of the world is in the map: the matrix of the orthographic view
/// looking along `fall` from above `center` (the same one the GPU uses).
pub fn map_transform(center: Vec3, fall: Vec3) -> Transform {
    let fall = fall.try_normalize().unwrap_or(Vec3::NEG_Z);
    let eye = center - fall * MAP_HEIGHT;
    // Bevy's camera looks along its -Z: up for the picture is +X (forward of the world).
    let up = if fall.cross(Vec3::X).length_squared() > 1e-4 { Vec3::X } else { Vec3::Y };
    Transform::from_translation(eye).looking_to(fall, up)
}

/// The fall of the precipitation from the wind: drops fall at `speed` m/s while the
/// wind carries them sideways; the tilt is bounded.
pub fn fall_direction(wind: [f32; 2], speed: f32) -> Vec3 {
    let side = Vec2::from(wind) / speed.max(0.1);
    let side = if side.length() > MAX_TILT.tan() { side.normalize() * MAX_TILT.tan() } else { side };
    Vec3::new(side.x, side.y, -1.0).normalize()
}

/// Snaps `center` to the texel grid of the map seen along `fall`, so that a moving
/// camera does not make the edges of roofs shimmer.
pub fn snap_center(center: Vec3, fall: Vec3) -> Vec3 {
    let texel = MAP_EXTENT / MAP_SIZE as f32;
    let frame = map_transform(Vec3::ZERO, fall);
    let (right, up) = (frame.right().as_vec3(), frame.up().as_vec3());
    let snap = |axis: Vec3| (center.dot(axis) / texel).round() * texel;
    let along = fall.normalize();
    // Snap the two axes of the picture; along the fall a coarser step is enough
    // (it only shifts the depth range, which has room above and below).
    right * snap(right) + up * snap(up) + along * (center.dot(along) / 4.0).round() * 4.0
}

/// The persistent map and its uniform (render world).
#[derive(Resource)]
pub struct PrecipitationMapGpu {
    pub texture: Texture,
    pub view: TextureView,
    /// `OxwMap` of the shaders.
    pub uniform: Buffer,
}

/// `OxwMap` in the shaders (`types.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuPrecipitationMap {
    pub clip_from_world: [[f32; 4]; 4],
    pub world_from_clip: [[f32; 4]; 4],
    pub info: [f32; 4],
}

/// A 1×1 map with nothing in it, for the shaders when the weather has none.
pub fn empty_map(device: &RenderDevice) -> (TextureView, Buffer) {
    let map = PrecipitationMapGpu::empty(device);
    (map.view, map.uniform)
}

impl PrecipitationMapGpu {
    /// [`empty_map`], where there is no weather at all.
    pub(crate) fn empty(device: &RenderDevice) -> Self {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("precipitation_map_empty"),
        size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::R32Float,
        usage: TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let uniform = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("precipitation_map_empty_uniform"),
        contents: bytemuck::bytes_of(&GpuPrecipitationMap {
            clip_from_world: Mat4::IDENTITY.to_cols_array_2d(),
            world_from_clip: Mat4::IDENTITY.to_cols_array_2d(),
            info: [0.0; 4],
        }),
        usage: BufferUsages::UNIFORM,
    });
    Self { view: texture.create_view(&TextureViewDescriptor::default()), texture, uniform }
    }
}

#[derive(Resource)]
pub(super) struct DepthMapPipeline {
    layout: BindGroupLayoutDescriptor,
    pipeline: CachedComputePipelineId,
}

pub(crate) fn build(app: &mut App) {
    embedded_asset!(app, "depth_map.wesl");
    app.init_resource::<PrecipitationMapState>()
        .add_plugins((ExtractComponentPlugin::<PrecipitationCapture>::default(), ExtractResourcePlugin::<PrecipitationMapState>::default()))
        .add_systems(PostUpdate, update_capture.after(WeatherSystems::Resolve).before(TransformSystems::Propagate));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .add_systems(RenderStartup, init_map)
        .add_systems(Render, disable_map.in_set(RenderSystems::Prepare))
        .add_systems(Core3d, copy_depth.after(Core3dSystems::Prepass).before(Core3dSystems::MainPass));
}

/// The fall speed the map is tilted for: snow drifts more than rain.
fn fall_speed(weather: &LevelWeather) -> f32 {
    let v = weather.values;
    let total = (v.rain + v.snow + v.dust).max(1e-4);
    (v.rain * 8.0 + v.snow * 1.5 + v.dust * 1.0) / total
}

#[derive(Default)]
struct CaptureState {
    camera: Option<Entity>,
    center: Vec3,
    fall: Vec3,
    frames: u32,
}

/// Places the camera of the map, and turns it on only when it has to render.
fn update_capture(
    mut commands: Commands,
    weather: Res<ViewWeather>,
    viewer: Res<WeatherViewer>,
    mut state: ResMut<PrecipitationMapState>,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(&mut Camera, &mut Transform), With<PrecipitationCapture>>,
    mut capture: Local<CaptureState>,
) {
    let wanted = weather.active && weather.values.has_precipitation() && viewer.entity.is_some();
    let camera = capture.camera.filter(|e| cameras.contains(*e));
    if !wanted {
        if let Some(entity) = camera
            && let Ok((mut cam, _)) = cameras.get_mut(entity)
            && cam.is_active
        {
            cam.is_active = false;
        }
        if state.enabled {
            state.enabled = false;
        }
        return;
    }
    let Some(entity) = camera else {
        capture.camera = Some(spawn_camera(&mut commands, &mut images));
        capture.frames = 0;
        return;
    };
    let fall = fall_direction(weather.wind_now, fall_speed(&weather));
    let center = snap_center(viewer.position, fall);
    let texel = MAP_EXTENT / MAP_SIZE as f32;
    capture.frames += 1;
    let refresh = !state.enabled
        || center.distance(capture.center) >= texel * 0.5
        || fall.angle_between(capture.fall) > 0.03
        || capture.frames >= REFRESH_FRAMES;
    let Ok((mut cam, mut transform)) = cameras.get_mut(entity) else { return };
    if refresh {
        capture.frames = 0;
        capture.center = center;
        capture.fall = fall;
        *transform = map_transform(center, fall);
        *state = PrecipitationMapState { enabled: true, fall, center, viewer: viewer.position };
    }
    if cam.is_active != refresh {
        cam.is_active = refresh;
    }
}

fn spawn_camera(commands: &mut Commands, images: &mut Assets<Image>) -> Entity {
    // The picture of the camera is not used: only its depth prepass.
    let mut image = Image::new_fill(
        Extent3d { width: MAP_SIZE, height: MAP_SIZE, depth_or_array_layers: 1 },
        TextureDimension::D2,
        &[0, 0, 0, 0],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST | TextureUsages::RENDER_ATTACHMENT;
    let target = images.add(image);
    commands
        .spawn((
            Name::new("Precipitation Depth Map"),
            RenderInternal,
            PrecipitationCapture,
            (Camera3d::default(), crate::axes::Unmirrored),
            Camera { is_active: false, order: -60, clear_color: ClearColorConfig::Custom(Color::NONE), ..default() },
            RenderTarget::Image(ImageRenderTarget::from(target)),
            Projection::Orthographic(OrthographicProjection {
                near: 0.0,
                far: MAP_DEPTH,
                scaling_mode: ScalingMode::Fixed { width: MAP_EXTENT, height: MAP_EXTENT },
                ..OrthographicProjection::default_3d()
            }),
            Msaa::Off,
            DepthPrepass,
            DeferredPrepass,
            Tonemapping::None,
            DebandDither::Disabled,
        ))
        .id()
}

fn init_map(mut commands: Commands, device: Res<RenderDevice>, pipeline_cache: Res<PipelineCache>, asset_server: Res<AssetServer>) {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("precipitation_map"),
        size: Extent3d { width: MAP_SIZE, height: MAP_SIZE, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::R32Float,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor::default());
    let uniform = device.create_buffer(&BufferDescriptor {
        label: Some("precipitation_map_uniform"),
        size: size_of::<GpuPrecipitationMap>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let layout = BindGroupLayoutDescriptor::new(
        "precipitation_map_copy",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (texture_depth_2d(), texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly)),
        ),
    );
    let pipeline = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("precipitation_map_copy".into()),
        layout: vec![layout.clone()],
        shader: load_embedded_asset!(asset_server.as_ref(), "depth_map.wesl"),
        entry_point: Some("copy_depth".into()),
        ..default()
    });
    commands.insert_resource(PrecipitationMapGpu { texture, view, uniform });
    commands.insert_resource(DepthMapPipeline { layout, pipeline });
}

/// Without precipitation the map says so (the shaders treat everything as open).
fn disable_map(state: Option<Res<PrecipitationMapState>>, map: Option<Res<PrecipitationMapGpu>>, queue: Res<RenderQueue>) {
    let (Some(state), Some(map)) = (state, map) else { return };
    if !state.enabled {
        let empty = GpuPrecipitationMap { clip_from_world: Mat4::IDENTITY.to_cols_array_2d(), world_from_clip: Mat4::IDENTITY.to_cols_array_2d(), info: [0.0; 4] };
        queue.write_buffer(&map.uniform, 0, bytemuck::bytes_of(&empty));
    }
}

/// After the prepass of the map's camera: its depth into the map, with its matrices.
pub(super) fn copy_depth(
    view: ViewQuery<(&PrecipitationCapture, &ViewPrepassTextures, &ExtractedView)>,
    map: Option<Res<PrecipitationMapGpu>>,
    pipeline: Option<Res<DepthMapPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    queue: Res<RenderQueue>,
    mut ctx: RenderContext,
) {
    let (_, prepass, extracted) = view.into_inner();
    let (Some(map), Some(pipeline)) = (map, pipeline) else { return };
    let Some(compute) = pipeline_cache.get_compute_pipeline(pipeline.pipeline) else { return };
    let Some(depth) = prepass.depth_only_view() else { return };
    let clip_from_world = extracted.clip_from_view * extracted.world_from_view.to_matrix().inverse();
    let uniform = GpuPrecipitationMap {
        clip_from_world: clip_from_world.to_cols_array_2d(),
        world_from_clip: clip_from_world.inverse().to_cols_array_2d(),
        info: [1.0, MAP_DEPTH, MAP_EXTENT, MAP_SIZE as f32],
    };
    queue.write_buffer(&map.uniform, 0, bytemuck::bytes_of(&uniform));
    let device = ctx.render_device().clone();
    let group = device.create_bind_group(
        "precipitation_map_copy",
        &pipeline_cache.get_bind_group_layout(&pipeline.layout),
        &BindGroupEntries::sequential((depth, &map.view)),
    );
    let mut pass = ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("precipitation_map_copy"), timestamp_writes: None });
    pass.set_pipeline(compute);
    pass.set_bind_group(0, &group, &[]);
    pass.dispatch_workgroups(MAP_SIZE.div_ceil(8), MAP_SIZE.div_ceil(8), 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(update_capture).initialize(&mut World::new());
        IntoSystem::into_system(disable_map).initialize(&mut World::new());
        IntoSystem::into_system(copy_depth).initialize(&mut World::new());
        IntoSystem::into_system(init_map).initialize(&mut World::new());
    }

    /// The orthographic view of the map, as Bevy builds it.
    fn clip_from_world(center: Vec3, fall: Vec3) -> Mat4 {
        let projection = OrthographicProjection {
            near: 0.0,
            far: MAP_DEPTH,
            scaling_mode: ScalingMode::Fixed { width: MAP_EXTENT, height: MAP_EXTENT },
            ..OrthographicProjection::default_3d()
        };
        let mut projection = projection;
        bevy::camera::CameraProjection::update(&mut projection, MAP_SIZE as f32, MAP_SIZE as f32);
        let clip_from_view = bevy::camera::CameraProjection::get_clip_from_view(&projection);
        clip_from_view * map_transform(center, fall).to_matrix().inverse()
    }

    fn ndc(m: Mat4, p: Vec3) -> Vec3 {
        m.project_point3(p)
    }

    #[test]
    fn a_point_under_a_roof_is_farther_than_the_roof_and_one_beside_it_is_not_covered() {
        let fall = fall_direction([0.0, 0.0], 8.0);
        assert!(fall.distance(Vec3::NEG_Z) < 1e-5);
        let m = clip_from_world(Vec3::ZERO, fall);
        // A roof 3 m up over the origin, the ground at 0.
        let roof = ndc(m, Vec3::new(0.0, 0.0, 3.0));
        let under = ndc(m, Vec3::new(0.0, 0.0, 1.0));
        // Same texel, the roof nearer to the camera (reverse-Z: bigger).
        assert!((roof.x - under.x).abs() < 1e-5 && (roof.y - under.y).abs() < 1e-5);
        assert!(roof.z > under.z);
        // The view is square, MAP_EXTENT wide, centred.
        let edge = ndc(m, Vec3::new(MAP_EXTENT / 2.0, 0.0, 0.0));
        assert!((edge.x.abs().max(edge.y.abs()) - 1.0).abs() < 1e-4, "{edge}");
        let beside = ndc(m, Vec3::new(10.0, 0.0, 1.0));
        assert!((beside.x - roof.x).abs() > 0.1 || (beside.y - roof.y).abs() > 0.1);
    }

    #[test]
    fn the_wind_tilts_the_map_so_the_windward_side_gets_wet() {
        let calm = fall_direction([0.0, 0.0], 8.0);
        let windy = fall_direction([8.0, 0.0], 8.0);
        assert!(windy.x > 0.5 && windy.z < 0.0);
        // The tilt is bounded.
        let storm = fall_direction([100.0, 0.0], 1.0);
        assert!(storm.angle_between(calm) <= MAX_TILT + 1e-4);
        // A point at the foot of a wall facing the wind is reached along the fall:
        // its texel is where the drop that hits it came from.
        let m = clip_from_world(Vec3::ZERO, windy);
        let foot = ndc(m, Vec3::new(5.0, 0.0, 0.0));
        let above = ndc(m, Vec3::new(5.0, 0.0, 0.0) - windy * 3.0);
        assert!((foot.x - above.x).abs() < 1e-4 && (foot.y - above.y).abs() < 1e-4);
    }

    #[test]
    fn the_copy_shader_passes_naga() {
        // No imports: the WESL is plain WGSL (a reserved word such as `target` fails here).
        let source = include_str!("depth_map.wesl");
        let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap();
    }

    #[test]
    fn snapping_keeps_the_map_on_its_texel_grid() {
        let fall = fall_direction([3.0, 1.0], 8.0);
        let texel = MAP_EXTENT / MAP_SIZE as f32;
        let a = snap_center(Vec3::new(10.03, 4.51, 1.0), fall);
        let b = snap_center(Vec3::new(10.04, 4.52, 1.0), fall);
        assert_eq!(a, b, "a small move does not move the map");
        let m = clip_from_world(a, fall);
        let n = clip_from_world(snap_center(Vec3::new(10.03 + texel * 3.0, 4.51, 1.0), fall), fall);
        // A point of the world moves by whole texels between the two maps.
        let p = Vec3::new(7.0, 2.0, 0.0);
        let shift = (ndc(m, p).truncate() - ndc(n, p).truncate()) * 0.5 * MAP_SIZE as f32;
        assert!((shift.x - shift.x.round()).abs() < 1e-2 && (shift.y - shift.y.round()).abs() < 1e-2, "{shift}");
    }
}
