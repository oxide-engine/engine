//! Volumetric clouds (`RenderSettings::clouds`).
//!
//! - **Layer**: between `bottom_altitude` and `bottom_altitude + thickness`, on
//!   spheres concentric with the Earth of the atmosphere (centre at −6360 km on Z):
//!   at the horizon the layer descends as in the real sky.
//! - **Shape**: a 3D texture of Perlin-Worley and Worley noise
//!   ([`crate::clouds_noise`]), generated on the CPU in a thread the first time
//!   a scene turns the clouds on. A large-scale slice of the noise serves as the
//!   coverage map; the shape is rounded at the bottom and thinned at the
//!   top; the details erode the edges.
//! - **Light**: the first sun, with the shadow of the clouds themselves (six samples
//!   towards the sun) and the two-lobe phase; multiple scattering as almost
//!   uniform light that penetrates more (`multiple_scattering`); the sky as
//!   uniform light of its color, as a fraction of the sun. No sun, dark
//!   clouds.
//! - **How it is drawn**: a full-screen pass after the light and before the
//!   height fog (which covers them if it is nearer), in a texture of its own.
//!   The starting point changes on every frame; `cloud_resolve.wesl` blends the
//!   frame with the reprojected history (temporal accumulation) and puts the
//!   result over the sky and the geometry farther than the clouds.
//!
//! - **Ground shadows**: every frame a 512² shadow map around the camera
//!   (20 km per side), seen from the sun, with the same density; after the
//!   deferred light `cloud_shadows.wesl` removes from the pixels the part of the sun that the
//!   clouds stop (an another engine "light function"). Deferred cameras only.
//!
//! The settings are resolved per camera in the extraction, like the height
//! fog.

use bevy::asset::{RenderAssetUsages, embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::{main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::prepass::DeferredPrepass;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::ecs::schedule::{InternedSystemSet, NodeId, ScheduleGraph};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::pbr::{MeshPipelineKey, MeshPipelineSystems, MeshPipelineViewLayoutKey, MeshPipelineViewLayouts, MeshViewBindGroup, ViewKeyCache, main_transmissive_pass_3d};
use bevy::platform::collections::HashMap;
use bevy::math::DVec2;
use bevy::prelude::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{
    sampler, texture_2d, texture_3d, texture_depth_2d, texture_depth_2d_multisampled, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::sync_world::RenderEntity;
use bevy::render::texture::GpuImage;
use bevy::render::view::{ExtractedView, Msaa, RetainedViewEntity, ViewDepthStencilTexture, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::ShaderDefVal;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use bytemuck::{Pod, Zeroable};

use crate::clouds_noise;
use crate::settings::{CloudsSettings, ResolvedRenderSettings};

pub struct CloudsPlugin;

impl Plugin for CloudsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "clouds.wesl");
        embedded_asset!(app, "cloud_shadows.wesl");
        embedded_asset!(app, "cloud_resolve.wesl");
        app.init_resource::<CloudNoise>()
            .add_plugins(ExtractResourcePlugin::<CloudNoise>::default())
            .add_systems(PostUpdate, generate_noise);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<CloudPipelines>()
            .init_resource::<CloudShadowPipelines>()
            .init_resource::<CloudHistory>()
            .init_resource::<CloudDrift>()
            .add_systems(RenderStartup, init_clouds.after(MeshPipelineSystems))
            .add_systems(ExtractSchedule, extract_clouds)
            .add_systems(Render, (prepare_shadow_maps, prepare_cloud_textures).in_set(RenderSystems::PrepareResources))
            .add_systems(
                Core3d,
                cloud_shadows
                    .in_set(CloudShadowSystems)
                    .after(crate::patina::gather::patina_composite)
                    .after(bevy::pbr::deferred::deferred_lighting)
                    .before(main_opaque_pass_3d),
            );
    }

    fn finish(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        // Behind what is see-through: over the sky, before the glass, the
        // water and the translucent materials, which then show the clouds.
        let sky = render_app.world().resource::<Schedules>().get(Core3d).and_then(|schedule| sky_pass(schedule.graph()));
        if let Some(sky) = sky {
            render_app.add_systems(
                Core3d,
                clouds
                    .after(sky)
                    .after(main_opaque_pass_3d)
                    .after(crate::facet::render::main_pass::<false>)
                    .before(main_transmissive_pass_3d)
                    .before(main_transparent_pass_3d)
                    .in_set(Core3dSystems::MainPass),
            );
        } else {
            warn!("the sky pass of Bevy was not found: clouds do not show through glass and translucent materials");
            render_app.add_systems(
                Core3d,
                clouds
                    .after(Core3dSystems::MainPass)
                    .before(crate::height_fog::height_fog)
                    .before(Core3dSystems::EarlyPostProcess),
            );
        }
    }
}

/// The pass that draws the atmosphere. Bevy keeps it private, and orders it
/// only against the opaque and the transparent pass, outside the set of the
/// main pass: no other system is placed like that. (Found by its place and not
/// by its name, because names are not in the build.)
fn sky_pass(graph: &ScheduleGraph) -> Option<InternedSystemSet> {
    let set = |set: InternedSystemSet| graph.system_sets.get_key(set).map(NodeId::Set);
    let opaque = set(main_opaque_pass_3d.into_system_set().intern())?;
    let transparent = set(main_transparent_pass_3d.into_system_set().intern())?;
    let main_pass = set(Core3dSystems::MainPass.intern())?;
    let (order, members) = (graph.dependency().graph(), graph.hierarchy().graph());
    let mut found = graph.systems.iter().filter(|(key, ..)| {
        let system = NodeId::System(*key);
        order.contains_edge(opaque, system) && order.contains_edge(system, transparent) && !members.contains_edge(main_pass, system)
    });
    let (_, sky, _) = found.next()?;
    found.next().is_none().then(|| sky.default_system_sets().into_iter().next())?
}

/// The noise texture, when it is ready.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
struct CloudNoise {
    image: Option<Handle<Image>>,
}

/// The generation in progress.
#[derive(Default)]
struct NoiseTask(Option<Task<Vec<u8>>>);

/// The first time a scene wants the clouds, the noise is generated in a
/// thread (about a second); until it is there the clouds are not drawn.
fn generate_noise(
    mut noise: ResMut<CloudNoise>,
    mut task: Local<NoiseTask>,
    mut images: ResMut<Assets<Image>>,
    cameras: Query<&ResolvedRenderSettings>,
) {
    if noise.image.is_some() {
        return;
    }
    match task.0.as_mut() {
        None => {
            // The weather of a level sky, or a zone, can turn them on too.
            if cameras.iter().any(|resolved| resolved.settings.clouds.enabled) {
                #[cfg(not(target_arch = "wasm32"))]
                let made = {
                    let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).max(1));
                    async move { clouds_noise::generate(threads) }
                };
                #[cfg(target_arch = "wasm32")]
                let made = clouds_noise::generate_between_frames();
                task.0 = Some(AsyncComputeTaskPool::get().spawn(made));
            }
        }
        Some(running) => {
            if let Some(data) = block_on(future::poll_once(running)) {
                task.0 = None;
                noise.image = Some(images.add(noise_image(data)));
            }
        }
    }
}

fn noise_image(data: Vec<u8>) -> Image {
    let size = clouds_noise::SIZE as u32;
    let mut image = Image::new(
        Extent3d { width: size, height: size, depth_or_array_layers: size },
        TextureDimension::D3,
        data,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        address_mode_w: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        ..default()
    });
    image
}

/// The clouds of a view, in the shader's values.
#[derive(Component, Clone, Copy)]
pub(crate) struct ViewClouds(pub(crate) GpuClouds);

/// The pass that takes away the sun the clouds stop: what adds sun light goes before it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CloudShadowSystems;

/// `Clouds` in `clouds.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
pub(crate) struct GpuClouds {
    /// Color (albedo), w = density (extinction per metre).
    color: [f32; 4],
    /// Base height, thickness, coverage, maximum distance.
    layer: [f32; 4],
    /// 1 / size of the shapes, 1 / size of the details, strength of the details, samples.
    shape: [f32; 4],
    /// How far the wind has carried the clouds (x, y, metres: [`CloudDrift`]), sun
    /// intensity, strength of the multiple scattering.
    lighting: [f32; 4],
    /// Color of the sky for its intensity (as a fraction of the sun), w free.
    ambient: [f32; 4],
    /// Side of the shadow map in metres, strength of the ground shadows, zw free.
    pub(crate) shadow: [f32; 4],
}

/// Side in texels of the cloud shadow map (`SHADOW_MAP_SIZE` in the shaders).
const SHADOW_MAP_SIZE: u32 = 512;
/// Side in metres of the shadow map, centred on the camera.
const SHADOW_MAP_EXTENT: f32 = 20_000.0;

impl GpuClouds {
    fn from_settings(s: &CloudsSettings, drift: Vec2) -> Self {
        let color = s.color.to_linear();
        let sky = s.ambient_color.to_linear();
        let ambient = s.ambient_intensity.max(0.0);
        Self {
            color: [color.red, color.green, color.blue, s.density.max(0.0)],
            layer: [s.bottom_altitude, s.thickness.max(10.0), s.coverage.clamp(0.0, 1.0), s.distance.max(100.0)],
            shape: [
                1.0 / s.shape_size.max(10.0),
                1.0 / s.detail_size.max(1.0),
                s.detail_strength.clamp(0.0, 1.0),
                s.steps.clamp(8, 256) as f32,
            ],
            lighting: [drift.x, drift.y, s.sun_intensity.max(0.0), s.multiple_scattering.max(0.0)],
            ambient: [sky.red * ambient, sky.green * ambient, sky.blue * ambient, 0.0],
            shadow: [SHADOW_MAP_EXTENT, s.shadow_strength.clamp(0.0, 1.0), 0.0, 0.0],
        }
    }
}

/// How far the wind has carried the clouds, in metres: the way of every frame, added up.
/// `wind * time` would move the whole sky back as soon as a gust ends, by more the longer
/// the game has run. One for all the cameras, so the sky is the same from each of them.
#[derive(Resource, Default)]
struct CloudDrift(DVec2);

impl CloudDrift {
    fn advance(&mut self, clouds: &CloudsSettings, delta: f32) {
        let wind = clouds.wind_direction.normalize_or_zero() * clouds.wind_speed;
        self.0 += (wind * delta.max(0.0)).as_dvec2();
    }
}

fn extract_clouds(
    mut commands: Commands,
    mut drift: ResMut<CloudDrift>,
    clock: Extract<Option<Res<crate::material_graph::clock::MaterialClock>>>,
    cameras: Extract<Query<(RenderEntity, &Camera, Option<&ResolvedRenderSettings>), With<Camera3d>>>,
    scalability: Extract<Option<Res<crate::scalability::RenderScalability>>>,
) {
    // The wind of the camera one looks through; it blows also while the sky is clear.
    let viewer = cameras.iter().filter(|(_, camera, resolved)| camera.is_active && resolved.is_some()).max_by_key(|(_, camera, _)| camera.order);
    if let (Some(clock), Some((_, _, Some(resolved)))) = (clock.as_deref(), viewer) {
        drift.advance(&resolved.settings.clouds, clock.delta.as_secs_f32());
    }
    for (render_entity, camera, resolved) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        let wanted = resolved.map(|resolved| &resolved.settings).filter(|s| camera.is_active && s.clouds.enabled && s.clouds.density > 0.0 && s.clouds.coverage > 0.0);
        match wanted {
            Some(settings) => {
                // `r.clouds.*`: maximum steps and ground shadows.
                let clouds = match scalability.as_deref() {
                    Some(scalability) => scalability.clouds(&settings.clouds),
                    None => settings.clouds.clone(),
                };
                entity.insert(ViewClouds(GpuClouds::from_settings(&clouds, drift.0.as_vec2())));
            }
            None => {
                entity.remove::<ViewClouds>();
            }
        }
    }
}

#[derive(Resource)]
struct CloudShader {
    mesh_view_layouts: MeshPipelineViewLayouts,
    /// Group 1, without and with MSAA.
    layouts: [BindGroupLayoutDescriptor; 2],
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    /// Group 1 of `cloud_shadows.wesl`: parameters, map, sampler, scene.
    shadow_layout: BindGroupLayoutDescriptor,
    shadow_shader: Handle<Shader>,
    shadow_sampler: Sampler,
    /// Group 1 of `cloud_resolve.wesl`: parameters, new frame, history, sampler.
    resolve_layout: BindGroupLayoutDescriptor,
    resolve_shader: Handle<Shader>,
}

/// The clouds and the composition with the history, per view and scene format.
#[derive(Resource, Default)]
struct CloudPipelines(HashMap<(MeshPipelineViewLayoutKey, TextureFormat), (CachedRenderPipelineId, CachedRenderPipelineId)>);

/// The format of the cloud frame and of their history (premultiplied color, coverage).
const CLOUD_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// How much of the history is left on each frame.
const HISTORY_WEIGHT: f32 = 0.9;

/// The new cloud frame and the two histories (one is read, the other is written).
#[derive(Component)]
struct ViewCloudTextures {
    current: CachedTexture,
    history: [CachedTexture; 2],
}

/// For each view: where the camera looked in the previous frame and which history is good.
#[derive(Resource, Default)]
struct CloudHistory(HashMap<RetainedViewEntity, HistoryState>);

#[derive(Clone, Copy)]
struct HistoryState {
    clip_from_world: Mat4,
    size: UVec2,
    /// The history to read: 0 or 1.
    read: usize,
    /// The last frame in which the view drew the clouds.
    frame: u64,
}

/// `CloudHistory` in `cloud_resolve.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuCloudHistory {
    previous_clip_from_world: [f32; 16],
    params: [f32; 4],
}

fn prepare_cloud_textures(
    mut commands: Commands,
    views: Query<(Entity, &ExtractedView), With<ViewClouds>>,
    mut texture_cache: ResMut<TextureCache>,
    device: Res<RenderDevice>,
) {
    for (entity, view) in &views {
        let size = Extent3d { width: view.viewport.z.max(1), height: view.viewport.w.max(1), depth_or_array_layers: 1 };
        let mut texture = |label: &'static str| {
            texture_cache.get(
                &device,
                TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: CLOUD_FORMAT,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
            )
        };
        let current = texture("clouds_current");
        let history = [texture("clouds_history_0"), texture("clouds_history_1")];
        commands.entity(entity).insert(ViewCloudTextures { current, history });
    }
}

fn init_clouds(
    mut commands: Commands,
    mesh_view_layouts: Res<MeshPipelineViewLayouts>,
    fullscreen: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
    device: Res<RenderDevice>,
) {
    let layout = |label: &'static str, multisampled: bool| {
        BindGroupLayoutDescriptor::new(
            label,
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    uniform_buffer_sized(false, None),
                    if multisampled { texture_depth_2d_multisampled() } else { texture_depth_2d() },
                    texture_3d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                ),
            ),
        )
    };
    commands.insert_resource(CloudShader {
        mesh_view_layouts: mesh_view_layouts.clone(),
        layouts: [layout("clouds", false), layout("clouds_msaa", true)],
        shader: load_embedded_asset!(asset_server.as_ref(), "clouds.wesl"),
        fullscreen: fullscreen.clone(),
        shadow_layout: BindGroupLayoutDescriptor::new(
            "cloud_shadows",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    uniform_buffer_sized(false, None),
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_depth_2d(),
                ),
            ),
        ),
        shadow_shader: load_embedded_asset!(asset_server.as_ref(), "cloud_shadows.wesl"),
        resolve_layout: BindGroupLayoutDescriptor::new(
            "cloud_resolve",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    uniform_buffer_sized(false, None),
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                ),
            ),
        ),
        resolve_shader: load_embedded_asset!(asset_server.as_ref(), "cloud_resolve.wesl"),
        shadow_sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("cloud_shadow_map"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
    });
}

/// The clouds in their frame, then blended with the history and put over the scene.
#[allow(clippy::too_many_arguments)]
fn clouds(
    // Not over the costs of Shader Complexity: they are in the picture by now.
    view: ViewQuery<
        (
            &ViewTarget,
            &ViewDepthStencilTexture,
            &ExtractedView,
            &MeshViewBindGroup,
            &Msaa,
            &ViewClouds,
            &ViewCloudTextures,
        ),
        Without<crate::shader_complexity::ComplexityTexture>,
    >,
    shader: Option<Res<CloudShader>>,
    noise: Option<Res<CloudNoise>>,
    images: Res<RenderAssets<GpuImage>>,
    mut pipelines: ResMut<CloudPipelines>,
    mut history: ResMut<CloudHistory>,
    pipeline_cache: Res<PipelineCache>,
    view_keys: Res<ViewKeyCache>,
    frame: Res<bevy::diagnostic::FrameCount>,
    mut ctx: RenderContext,
) {
    let (target, depth, extracted, view_bind_group, msaa, clouds, textures) = view.into_inner();
    let Some(shader) = shader else { return };
    let Some(noise) = noise.as_ref().and_then(|n| n.image.as_ref()).and_then(|handle| images.get(handle)) else { return };
    let Some(mesh_key) = view_keys.get(&extracted.retained_view_entity) else { return };
    let view_key = MeshPipelineViewLayoutKey::from(*mesh_key);
    let multisampled = *msaa != Msaa::Off;
    let format = target.main_texture_format();
    let (march_id, resolve_id) = *pipelines.0.entry((view_key, format)).or_insert_with(|| {
        let mut defs: Vec<ShaderDefVal> = vec!["SHADOW_FILTER_METHOD_HARDWARE_2X2".into()];
        if multisampled {
            defs.push("MULTISAMPLED".into());
        }
        // With Bevy's atmosphere the sun on the clouds goes through its transmittance.
        if view_key.contains(MeshPipelineViewLayoutKey::ATMOSPHERE) {
            defs.push("ATMOSPHERE".into());
        }
        let view_layout = shader.mesh_view_layouts.get_view_layout(view_key);
        let march = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("clouds".into()),
            layout: vec![view_layout.main_layout.clone(), shader.layouts[usize::from(multisampled)].clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.shader.clone(),
                shader_defs: defs,
                // `clouds.wesl` also has `shadow_map`.
                entry_point: Some("fragment".into()),
                targets: vec![Some(ColorTargetState { format: CLOUD_FORMAT, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        });
        let resolve = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("cloud_resolve".into()),
            layout: vec![view_layout.main_layout.clone(), shader.resolve_layout.clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.resolve_shader.clone(),
                targets: vec![
                    // The new history.
                    Some(ColorTargetState { format: CLOUD_FORMAT, blend: None, write_mask: ColorWrites::ALL }),
                    // Over the scene: premultiplied color, alpha = how much the clouds cover.
                    Some(ColorTargetState {
                        format,
                        blend: Some(BlendState {
                            color: BlendComponent {
                                src_factor: BlendFactor::One,
                                dst_factor: BlendFactor::OneMinusSrcAlpha,
                                operation: BlendOperation::Add,
                            },
                            alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                        }),
                        write_mask: ColorWrites::ALL,
                    }),
                ],
                ..default()
            }),
            ..default()
        });
        (march, resolve)
    });
    let (Some(march_pipeline), Some(resolve_pipeline)) = (pipeline_cache.get_render_pipeline(march_id), pipeline_cache.get_render_pipeline(resolve_id)) else {
        return;
    };
    let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else { return };

    // The history is good if the view drew the clouds in the previous frame too,
    // at the same size.
    let clip_from_world =
        extracted.clip_from_world.unwrap_or_else(|| extracted.clip_from_view * extracted.world_from_view.to_matrix().inverse());
    let size = extracted.viewport.zw();
    let now = u64::from(frame.0);
    let previous = history.0.get(&extracted.retained_view_entity).copied();
    let valid = previous.filter(|p| p.size == size && p.frame + 1 == now);
    let read = previous.map_or(0, |p| p.read);
    history.0.insert(extracted.retained_view_entity, HistoryState { clip_from_world, size, read: 1 - read, frame: now });
    let history_params = GpuCloudHistory {
        previous_clip_from_world: valid.map_or(clip_from_world, |p| p.clip_from_world).to_cols_array(),
        params: [if valid.is_some() { HISTORY_WEIGHT } else { 0.0 }, 0.0, 0.0, 0.0],
    };

    let device = ctx.render_device().clone();
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("clouds_params"),
        contents: bytemuck::bytes_of(&clouds.0),
        usage: BufferUsages::UNIFORM,
    });
    let bind_group = device.create_bind_group(
        "clouds",
        &pipeline_cache.get_bind_group_layout(&shader.layouts[usize::from(multisampled)]),
        &BindGroupEntries::sequential((params.as_entire_binding(), depth_view, &noise.texture_view, &noise.sampler)),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "clouds");
    {
        let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("clouds"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &textures.current.default_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(LinearRgba::NONE.into()), store: StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(march_pipeline);
        pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    let history_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("cloud_history_params"),
        contents: bytemuck::bytes_of(&history_params),
        usage: BufferUsages::UNIFORM,
    });
    let resolve_bind_group = device.create_bind_group(
        "cloud_resolve",
        &pipeline_cache.get_bind_group_layout(&shader.resolve_layout),
        &BindGroupEntries::sequential((
            history_buffer.as_entire_binding(),
            &textures.current.default_view,
            &textures.history[read].default_view,
            &shader.shadow_sampler,
        )),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("cloud_resolve"),
        color_attachments: &[
            Some(RenderPassColorAttachment {
                view: &textures.history[1 - read].default_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(LinearRgba::NONE.into()), store: StoreOp::Store },
            }),
            Some(RenderPassColorAttachment {
                view: target.main_texture_view(),
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Load, store: StoreOp::Store },
            }),
        ],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(resolve_pipeline);
    pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
    pass.set_bind_group(1, &resolve_bind_group, &[]);
    pass.draw(0..3, 0..1);
    drop(pass);
    span.end(ctx.command_encoder());
}

/// The cloud shadow map of a deferred view (R16F, how much of the
/// sun light passes), regenerated on every frame.
#[derive(Component)]
pub(crate) struct ViewCloudShadowMap(pub(crate) CachedTexture);

/// The pipelines of the map and of the subtraction, per view and scene format.
#[derive(Resource, Default)]
struct CloudShadowPipelines(HashMap<(MeshPipelineViewLayoutKey, TextureFormat, &'static str), (CachedRenderPipelineId, CachedRenderPipelineId)>);

/// Only deferred views with clouds and shadows on have the map.
fn prepare_shadow_maps(
    mut commands: Commands,
    views: Query<(Entity, Option<&ViewClouds>, Has<DeferredPrepass>, Has<ViewCloudShadowMap>), With<ExtractedView>>,
    mut texture_cache: ResMut<TextureCache>,
    device: Res<RenderDevice>,
) {
    for (entity, clouds, deferred, has_map) in &views {
        let wanted = deferred && clouds.is_some_and(|c| c.0.shadow[1] > 0.0);
        if !wanted {
            if has_map {
                commands.entity(entity).remove::<ViewCloudShadowMap>();
            }
            continue;
        }
        let texture = texture_cache.get(
            &device,
            TextureDescriptor {
                label: Some("cloud_shadow_map"),
                size: Extent3d { width: SHADOW_MAP_SIZE, height: SHADOW_MAP_SIZE, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R16Float,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );
        commands.entity(entity).insert(ViewCloudShadowMap(texture));
    }
}

/// The filter of the sun's shadows in the deferred light of the view. The sun is taken
/// away with the same one: with another, a line stays along the edge of every shadow.
fn shadow_filter(key: MeshPipelineKey) -> &'static str {
    match key.intersection(MeshPipelineKey::SHADOW_FILTER_METHOD_RESERVED_BITS) {
        MeshPipelineKey::SHADOW_FILTER_METHOD_HARDWARE_2X2 => "SHADOW_FILTER_METHOD_HARDWARE_2X2",
        MeshPipelineKey::SHADOW_FILTER_METHOD_TEMPORAL => "SHADOW_FILTER_METHOD_TEMPORAL",
        _ => "SHADOW_FILTER_METHOD_GAUSSIAN",
    }
}

/// The shadow map seen from the sun, then the subtraction of the sun covered by the
/// lit scene (before the forward meshes, which have their own light).
#[allow(clippy::too_many_arguments)]
fn cloud_shadows(
    view: ViewQuery<(
        &ViewTarget,
        &ViewDepthStencilTexture,
        &ExtractedView,
        &MeshViewBindGroup,
        &ViewClouds,
        &ViewCloudShadowMap,
    )>,
    shader: Option<Res<CloudShader>>,
    noise: Option<Res<CloudNoise>>,
    images: Res<RenderAssets<GpuImage>>,
    mut pipelines: ResMut<CloudShadowPipelines>,
    pipeline_cache: Res<PipelineCache>,
    view_keys: Res<ViewKeyCache>,
    mut ctx: RenderContext,
) {
    let (target, depth, extracted, view_bind_group, clouds, map) = view.into_inner();
    let Some(shader) = shader else { return };
    let Some(noise) = noise.as_ref().and_then(|n| n.image.as_ref()).and_then(|handle| images.get(handle)) else { return };
    let Some(mesh_key) = view_keys.get(&extracted.retained_view_entity) else { return };
    let view_key = MeshPipelineViewLayoutKey::from(*mesh_key);
    // The G-buffer is needed to recompute the sun; without MSAA (deferred).
    if !view_key.contains(MeshPipelineViewLayoutKey::DEFERRED_PREPASS) || view_key.contains(MeshPipelineViewLayoutKey::MULTISAMPLED) {
        return;
    }
    let format = target.main_texture_format();
    let filter = shadow_filter(*mesh_key);
    let (map_id, apply_id) = *pipelines.0.entry((view_key, format, filter)).or_insert_with(|| {
        // `DFG_LUT` (a default feature of Bevy) as in Bevy's deferred light: without the
        // table the glancing highlight of a low sun comes out stronger than the one to take
        // away, and what is left is the blue of the sky.
        let mut defs: Vec<ShaderDefVal> = vec![filter.into(), "DEFERRED_PREPASS".into(), "DFG_LUT".into()];
        for (key, def) in [
            (MeshPipelineViewLayoutKey::ATMOSPHERE, "ATMOSPHERE"),
            // The contact shadows, with the same noise.
            (MeshPipelineViewLayoutKey::DEPTH_PREPASS, "DEPTH_PREPASS"),
            (MeshPipelineViewLayoutKey::CONTACT_SHADOWS, "CONTACT_SHADOWS"),
            (MeshPipelineViewLayoutKey::STBN, "BLUE_NOISE_TEXTURE"),
        ] {
            if view_key.contains(key) {
                defs.push(def.into());
            }
        }
        let view_layout = shader.mesh_view_layouts.get_view_layout(view_key);
        let fullscreen = shader.fullscreen.to_vertex_state();
        let pass = |label: &'static str, layout: BindGroupLayoutDescriptor, shader: Handle<Shader>, entry: &'static str, format: TextureFormat| {
            pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some(label.into()),
                layout: vec![view_layout.main_layout.clone(), layout],
                vertex: fullscreen.clone(),
                fragment: Some(FragmentState {
                    shader,
                    shader_defs: defs.clone(),
                    entry_point: Some(entry.into()),
                    targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                    ..default()
                }),
                ..default()
            })
        };
        let map = pass("cloud_shadow_map", shader.layouts[0].clone(), shader.shader.clone(), "shadow_map", TextureFormat::R16Float);
        let apply = pass("cloud_shadows", shader.shadow_layout.clone(), shader.shadow_shader.clone(), "fragment", format);
        (map, apply)
    });
    let (Some(map_pipeline), Some(apply_pipeline)) = (pipeline_cache.get_render_pipeline(map_id), pipeline_cache.get_render_pipeline(apply_id)) else {
        return;
    };
    let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else { return };
    let device = ctx.render_device().clone();
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("cloud_shadows_params"),
        contents: bytemuck::bytes_of(&clouds.0),
        usage: BufferUsages::UNIFORM,
    });

    // 1. The map: same group 1 as the clouds.
    let map_bind_group = device.create_bind_group(
        "cloud_shadow_map",
        &pipeline_cache.get_bind_group_layout(&shader.layouts[0]),
        &BindGroupEntries::sequential((params.as_entire_binding(), depth_view, &noise.texture_view, &noise.sampler)),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "cloud_shadows");
    {
        let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("cloud_shadow_map"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &map.0.default_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(LinearRgba::WHITE.into()), store: StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(map_pipeline);
        pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
        pass.set_bind_group(1, &map_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    // 2. The scene minus the covered sun: the scene is read and a new one is written.
    let post = target.post_process_write();
    let apply_bind_group = device.create_bind_group(
        "cloud_shadows",
        &pipeline_cache.get_bind_group_layout(&shader.shadow_layout),
        &BindGroupEntries::sequential((
            params.as_entire_binding(),
            &map.0.default_view,
            &shader.shadow_sampler,
            post.source,
            depth_view,
        )),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("cloud_shadows"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations { load: LoadOp::Load, store: StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(apply_pipeline);
    pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
    pass.set_bind_group(1, &apply_bind_group, &[]);
    pass.draw(0..3, 0..1);
    drop(pass);
    span.end(ctx.command_encoder());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sun_is_taken_away_with_the_filter_it_was_drawn_with() {
        assert_eq!(shadow_filter(MeshPipelineKey::SHADOW_FILTER_METHOD_GAUSSIAN), "SHADOW_FILTER_METHOD_GAUSSIAN");
        assert_eq!(shadow_filter(MeshPipelineKey::SHADOW_FILTER_METHOD_TEMPORAL), "SHADOW_FILTER_METHOD_TEMPORAL");
        assert_eq!(shadow_filter(MeshPipelineKey::SHADOW_FILTER_METHOD_HARDWARE_2X2), "SHADOW_FILTER_METHOD_HARDWARE_2X2");
    }

    #[test]
    fn the_sky_pass_is_the_one_outside_the_main_set() {
        fn sky() {}
        fn luts() {}
        fn facet() {}
        // The order of Bevy's plugins, with one pass of ours in the set.
        let mut schedule = Schedule::new(Core3d);
        schedule.add_systems((main_opaque_pass_3d, main_transparent_pass_3d).chain().in_set(Core3dSystems::MainPass));
        schedule.add_systems(main_transmissive_pass_3d.after(main_opaque_pass_3d).before(main_transparent_pass_3d).in_set(Core3dSystems::MainPass));
        schedule.add_systems(facet.after(main_opaque_pass_3d).before(main_transparent_pass_3d).in_set(Core3dSystems::MainPass));
        schedule.add_systems(luts.before(Core3dSystems::MainPass));
        assert!(sky_pass(schedule.graph()).is_none());
        schedule.add_systems(sky.after(main_opaque_pass_3d).before(main_transparent_pass_3d));
        assert_eq!(sky_pass(schedule.graph()), Some(sky.into_system_set().intern()));
    }

    #[test]
    fn shader_values_stay_in_range() {
        let settings = CloudsSettings {
            coverage: 3.0,
            thickness: 0.0,
            shape_size: 0.0,
            steps: 10_000,
            wind_direction: Vec2::ZERO,
            ..default()
        };
        let gpu = GpuClouds::from_settings(&settings, Vec2::ZERO);
        assert_eq!(gpu.layer[2], 1.0);
        assert!(gpu.layer[1] >= 10.0);
        assert!(gpu.shape[0].is_finite());
        assert_eq!(gpu.shape[3], 256.0);
        assert_eq!(gpu.lighting[0], 0.0);
        assert_eq!(std::mem::size_of::<GpuClouds>(), 96);
    }

    #[test]
    fn the_clouds_never_go_back_when_a_gust_ends() {
        let mut drift = CloudDrift::default();
        let mut last = 0.0;
        for frame in 0..36_000 {
            let gust = 8.0 + 5.0 * (frame as f32 * 0.01).sin();
            drift.advance(&CloudsSettings { wind_direction: Vec2::X, wind_speed: gust, ..default() }, 1.0 / 60.0);
            assert!(drift.0.x > last, "back at frame {frame}");
            last = drift.0.x;
        }
        // Ten minutes at 8 m/s.
        assert!((last - 4800.0).abs() < 20.0, "{last}");
    }

    #[test]
    fn systems_have_compatible_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        let mut system = IntoSystem::into_system(extract_clouds);
        system.initialize(&mut world);
        let mut world = World::new();
        let mut system = IntoSystem::into_system(generate_noise);
        system.initialize(&mut world);
        let mut world = World::new();
        let mut system = IntoSystem::into_system(prepare_shadow_maps);
        system.initialize(&mut world);
        let mut world = World::new();
        let mut system = IntoSystem::into_system(prepare_cloud_textures);
        system.initialize(&mut world);
    }
}
