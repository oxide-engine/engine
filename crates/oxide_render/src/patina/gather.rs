//! Final gather with screen probes and composite (ch. 07 and ch. 01 §1.5),
//! simplified version: see `docs/patina.md`.
//!
//! Per view: a probe every 16×16 pixels, 64 rays each (nearby mesh SDFs, then
//! global SDF, then sky; light from the surface cache), SH L1, a spatial filter
//! between neighbouring probes, per-pixel interpolation and temporal
//! accumulation. The composite adds the irradiance × diffuse colour
//! to the scene after Bevy's direct light.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::main_opaque_pass_3d;
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::light::AmbientLight;
use bevy::pbr::deferred::deferred_lighting;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::camera::CameraMainTextureUsages;
use bevy::pbr::{DfgLut, MeshPipelineKey, ViewKeyCache, ViewSurfaceLight};
use bevy::pbr::deferred::{DeferredLightingLayout, DeferredLightingPipeline, prepare_deferred_lighting_pipelines};
use bevy::shader::ShaderDefVal;
use bevy::pbr::generate::RenderEnvironmentMap;
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_sized, texture_2d, texture_cube, texture_depth_2d, texture_storage_2d, uniform_buffer,
    uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_asset::RenderAssets;
use bevy::render::texture::{FallbackImage, GpuImage};
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::view::{ExtractedView, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};
use oxide_protocol::visualization::Visualization;

use super::body_shadows::ViewBodyShadows;
use super::core::units;
use super::lighting::PatinaLights;
use super::hardware_rt::{HardwareRtInUse, HardwareRtStatus};
use super::radiance_cache::{RadianceCache, RadianceCachePipelines};
use bevy::solari::scene::RaytracingSceneBindings;
use super::sdf_gpu::{SdfCullGrid, SdfGpu};
use super::settings::{Patina, PatinaQuality, PatinaSettings, ShortRangeOcclusion};
use crate::visualize::ActiveVisualization;

pub const PROBE_TILE: u32 = 16;
/// Roughness below which dedicated reflections are traced (`gi.Reflections.MaxRoughnessToTrace`).
pub const MAX_ROUGHNESS_TO_TRACE: f32 = 0.4;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuReflectionParams {
    counts: [u32; 4],
    values: [f32; 4],
    sky: [f32; 4],
    /// x: frames the history averages over at most; y: strength of the spatial
    /// filter (0 off).
    temporal: [f32; 4],
}

/// `WaterReflectionParams` in `water_reflections.wesl`: the reflection
/// parameters and the camera the water's depth was drawn with.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuWaterReflectionParams {
    counts: [u32; 4],
    values: [f32; 4],
    sky: [f32; 4],
    temporal: [f32; 4],
    environment_rotation: [f32; 4],
    previous_world_from_clip: [f32; 16],
    previous_viewport: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuGatherParams {
    size: [u32; 4],
    values: [f32; 4],
    sky: [f32; 4],
    /// x: strength of the spatial denoise (0 off).
    denoise: [f32; 4],
}

/// `OcclusionParams` in `short_range_occlusion.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuOcclusionParams {
    /// x: slices; y: steps on each side; z: frame.
    counts: [u32; 4],
    /// x: radius in metres at most; y: radius in pixels at most.
    values: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuCompositeParams {
    /// x: split screen; y: the view has the short-range occlusion; z: the gather has lit
    /// this view; w: the view has the shadow of the characters.
    flags: [u32; 4],
    /// x: pre-exposure; y: maximum roughness with traced reflections; z: intensity
    /// of the view's environment map (0: none).
    values: [f32; 4],
    /// Rotation of the view's environment map, world to cubemap (quaternion).
    environment_rotation: [f32; 4],
}

/// Resources of the final gather of a view.
#[derive(Component)]
pub struct GatherTextures {
    size: UVec2,
    probes: UVec2,
    probe_buffer: Buffer,
    /// SH of the probes as traced, then ping-pong with `sh_filtered` through
    /// the spatial filter passes.
    sh_buffer: Buffer,
    sh_filtered: Buffer,
    pub probe_radiance: (Texture, TextureView),
    history: [(Texture, TextureView); 2],
    /// Per pixel, frames accumulated in `history` and how much of the sky the
    /// surface sees (Rg32Float).
    history_frames: [(Texture, TextureView); 2],
    /// Spatial denoise of the history: after the horizontal pass, and the result.
    denoise_temp: (Texture, TextureView),
    denoised: (Texture, TextureView),
    /// Reflections: half-resolution rays and full-resolution history.
    reflection_rays: (Texture, TextureView),
    reflection_history: [(Texture, TextureView); 2],
    /// Per pixel, frames accumulated in `reflection_history`, the averaged hit
    /// distance of the rays and the share of them that hit something.
    reflection_frames: [(Texture, TextureView); 2],
    /// Spatial filter of the reflections: after the horizontal pass, and the result.
    reflection_denoise_temp: (Texture, TextureView),
    reflection_denoised: (Texture, TextureView),
    /// Short-range occlusion: per pixel, how much of the light from all around gets to it
    /// (`short_range_occlusion.wesl`).
    occlusion: (Texture, TextureView),
    /// The pass has written it (its pipeline is compiled and the view asks for it).
    occlusion_drawn: AtomicBool,
    /// The light from all around that each surface gets, which the composite leaves for the
    /// decals on it ([`ViewSurfaceLight`]).
    surface_light: (Texture, TextureView),
    frame: AtomicU32,
    /// Where the last frame left the light of the screen probes: 0 nowhere (Low quality traces
    /// none), 1 in `sh_buffer`, 2 in `sh_filtered`.
    probes_lit: AtomicU8,
}

impl GatherTextures {
    /// The indirect irradiance of this frame (after the gather).
    pub fn irradiance_view(&self) -> &TextureView {
        &self.denoised.1
    }

    pub fn probe_buffer(&self) -> &Buffer {
        &self.probe_buffer
    }

    /// The light of the screen probes after the spatial filter, if they were traced.
    pub(super) fn light_of_probes(&self) -> Option<&Buffer> {
        match self.probes_lit.load(Ordering::Relaxed) {
            0 => None,
            1 => Some(&self.sh_buffer),
            _ => Some(&self.sh_filtered),
        }
    }

    /// Screen probes per axis.
    pub(super) fn probes(&self) -> UVec2 {
        self.probes
    }

    /// The same for a view of this size.
    pub(super) fn probes_of(size: UVec2) -> UVec2 {
        UVec2::new(size.x.div_ceil(PROBE_TILE), size.y.div_ceil(PROBE_TILE))
    }

    /// How many times the gather has lit this view.
    pub(super) fn frame(&self) -> u32 {
        self.frame.load(Ordering::Relaxed)
    }

    /// The reflections of this frame (after the accumulation and the spatial filter).
    pub fn reflections_view(&self) -> &TextureView {
        &self.reflection_denoised.1
    }
}

/// The lit scene of the previous frame, for the screen trace of the
/// reflections: a copy of Bevy's main texture at the end of the main pass.
/// It also stands in for the frames that Bevy cannot light yet
/// ([`patina_scene_history`]).
#[derive(Component)]
pub struct SceneColorHistory {
    texture: Texture,
    view: TextureView,
    /// A frame has been copied (until then the screen trace is off).
    valid: AtomicBool,
    /// Where the camera was in that frame.
    taken_from: Mutex<GlobalTransform>,
}

#[derive(Resource)]
pub(crate) struct GatherPipelines {
    layout: BindGroupLayoutDescriptor,
    place: CachedComputePipelineId,
    trace: CachedComputePipelineId,
    /// Variants with ray queries (F7), if the GPU has the Solari features.
    trace_hw: Option<CachedComputePipelineId>,
    reflect_trace_hw: Option<CachedComputePipelineId>,
    /// Spatial filter between screen probes (one 3×3 pass).
    filter_probes: CachedComputePipelineId,
    integrate: CachedComputePipelineId,
    /// Gather as an irradiance field (Low quality).
    integrate_field: CachedComputePipelineId,
    /// Spatial denoise of the accumulated irradiance, one axis per pass.
    denoise: [CachedComputePipelineId; 2],
    reflect_layouts: [BindGroupLayoutDescriptor; 3],
    /// Reflections of the water (R08-03, `water_reflections.wesl`).
    water_layout: BindGroupLayoutDescriptor,
    water_trace: CachedComputePipelineId,
    water_trace_hw: Option<CachedComputePipelineId>,
    reflect_trace: CachedComputePipelineId,
    reflect_resolve: CachedComputePipelineId,
    /// Spatial filter of the rough reflections, one axis per pass.
    reflect_denoise: [CachedComputePipelineId; 2],
    /// Linear sampler of the view's environment map, and the black cubemap
    /// bound in its place when the view has none.
    environment_sampler: Sampler,
    no_environment: TextureView,
    /// Bound in place of the scene history when the view has none.
    no_history: TextureView,
    composite_layout: BindGroupLayoutDescriptor,
    composite_shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    occlusion_layout: BindGroupLayoutDescriptor,
    occlusion: CachedComputePipelineId,
}

#[derive(Resource, Default)]
pub(crate) struct CompositePipelines(bevy::platform::collections::HashMap<TextureFormat, CachedRenderPipelineId>);

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "shaders/gather.wesl");
    embedded_asset!(app, "shaders/composite.wesl");
    embedded_asset!(app, "shaders/reflections.wesl");
    embedded_asset!(app, "shaders/water_reflections.wesl");
    embedded_asset!(app, "shaders/short_range_occlusion.wesl");
    app.add_systems(PostUpdate, (no_ambient_on_patina_cameras, let_history_go_back));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<CompositePipelines>()
        .init_resource::<LightingWithoutEnvironment>()
        .add_systems(Render, prepare_gather.in_set(RenderSystems::PrepareResources))
        .add_systems(Render, light_without_environment.in_set(RenderSystems::Prepare).after(prepare_deferred_lighting_pipelines))
        .add_systems(
            Core3d,
            (
                patina_gather.after(Core3dSystems::Prepass).before(Core3dSystems::MainPass),
                patina_composite.after(deferred_lighting).before(main_opaque_pass_3d),
                patina_scene_history.after(Core3dSystems::MainPass).before(Core3dSystems::EarlyPostProcess),
            ),
        );
    add_start_up(render_app);
}

/// The pipelines, those with hardware rays included.
pub(super) fn add_start_up(render_app: &mut SubApp) {
    let init = init_gather.after(super::sdf_gpu::init_sdf_gpu).after(super::radiance_cache::init_radiance_cache);
    render_app.add_systems(RenderStartup, super::hardware_rt::after_the_scene(init));
}

/// Bevy's ambient light is constant: with Patina the indirect light comes
/// from the gather. A Patina camera without its own `AmbientLight` receives it at zero.
fn no_ambient_on_patina_cameras(mut commands: Commands, cameras: Query<Entity, (With<Patina>, Without<AmbientLight>)>) {
    for camera in &cameras {
        commands.entity(camera).insert(AmbientLight { brightness: 0.0, ..default() });
    }
}

/// Bevy's deferred lighting for the views with Patina, by the key of the view: the same
/// pipeline without the environment map.
#[derive(Resource, Default)]
pub(crate) struct LightingWithoutEnvironment(bevy::platform::collections::HashMap<MeshPipelineKey, CachedRenderPipelineId>);

/// On a view with Patina the light of the sky is Patina's: its rays bring it back where
/// nothing stops them, and the composite adds it with the rest of the indirect light. So
/// Bevy's deferred lighting must not add the environment map of the view as well, the same
/// on every surface: its pass runs with a variant of its pipeline that has no environment
/// map (the direct light, the shadows and the fog are unchanged). The materials Bevy draws
/// by itself after it (the translucent ones) keep the map, and so do the views without Patina.
/// The reflection probes of a level light those too, and not the opaque surfaces of a view
/// with Patina, whose reflections are Patina's.
///
/// After Bevy has chosen its own variant for the view, which this one replaces. The layout
/// is that of the key, map included: the bind groups of the view fit both.
fn light_without_environment(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    view_keys: Res<ViewKeyCache>,
    layout: Option<Res<DeferredLightingLayout>>,
    mut pipelines: ResMut<LightingWithoutEnvironment>,
    views: Query<(Entity, &ExtractedView), (With<Patina>, With<DeferredLightingPipeline>)>,
) {
    let Some(layout) = layout else { return };
    for (entity, view) in &views {
        let Some(key) = view_keys.get(&view.retained_view_entity) else { continue };
        if !key.contains(MeshPipelineKey::ENVIRONMENT_MAP) {
            continue;
        }
        let pipeline_id = *pipelines.0.entry(*key).or_insert_with(|| {
            let mut descriptor = layout.specialize(*key);
            descriptor.label = Some("deferred_lighting_pipeline_without_environment".into());
            without_environment(&mut descriptor.vertex.shader_defs);
            if let Some(fragment) = &mut descriptor.fragment {
                without_environment(&mut fragment.shader_defs);
            }
            pipeline_cache.queue_render_pipeline(descriptor)
        });
        commands.entity(entity).insert(DeferredLightingPipeline { pipeline_id });
    }
}

/// Takes the environment map out of what a shader of Bevy's lighting is compiled with.
fn without_environment(shader_defs: &mut Vec<ShaderDefVal>) {
    shader_defs.retain(|def| *def != ShaderDefVal::Bool("ENVIRONMENT_MAP".into(), true));
}

/// The last lit scene can be copied back into the picture of a Patina camera.
fn let_history_go_back(mut cameras: Query<&mut CameraMainTextureUsages, With<Patina>>) {
    for mut usages in &mut cameras {
        if !usages.0.contains(TextureUsages::COPY_DST) {
            usages.0 |= TextureUsages::COPY_DST;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn init_gather(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    pipeline_cache: Res<PipelineCache>,
    fullscreen: Res<FullscreenShader>,
    sdf: Res<SdfGpu>,
    radiance_cache: Res<RadianceCachePipelines>,
    raytracing: Option<Res<RaytracingSceneBindings>>,
    device: Res<RenderDevice>,
    queue: Res<bevy::render::renderer::RenderQueue>,
) {
    let rt_layout = raytracing.as_ref().map(|r| r.bind_group_layout.clone());
    let layout = BindGroupLayoutDescriptor::new(
        "patina_gather",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer::<ViewUniform>(true),
                uniform_buffer_sized(false, None),
                texture_depth_2d(),
                texture_2d(TextureSampleType::Uint),
                texture_2d(TextureSampleType::Float { filterable: false }),
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
                texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                storage_buffer_sized(false, None),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_storage_2d(TextureFormat::Rg32Float, StorageTextureAccess::WriteOnly),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
            ),
        ),
    );
    let shader = load_embedded_asset!(asset_server.as_ref(), "shaders/gather.wesl");
    let pipeline_with = |entry: &'static str, rt: Option<&BindGroupLayoutDescriptor>| {
        let mut layouts = vec![
            layout.clone(),
            sdf.scene_layout.clone(),
            sdf.global_layout.clone(),
            sdf.cull_layout.clone(),
            radiance_cache.lookup_layout.clone(),
        ];
        let mut shader_defs = Vec::new();
        if let Some(rt) = rt {
            layouts.push(rt.clone());
            shader_defs.push("HARDWARE_RT".into());
        }
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("patina_gather_{entry}{}", if rt.is_some() { "_hw" } else { "" }).into()),
            layout: layouts,
            shader: shader.clone(),
            shader_defs,
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let pipeline = |entry: &'static str| pipeline_with(entry, None);
    let trace_hw = rt_layout.as_ref().map(|rt| pipeline_with("trace", Some(rt)));
    let reflect_common = || {
        (
            uniform_buffer::<ViewUniform>(true),
            uniform_buffer_sized(false, None),
            texture_depth_2d(),
            texture_2d(TextureSampleType::Uint),
            texture_2d(TextureSampleType::Float { filterable: false }),
        )
    };
    let reflect_trace_layout = BindGroupLayoutDescriptor::new(
        "patina_reflections_trace",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            {
                let c = reflect_common();
                (
                    c.0,
                    c.1,
                    c.2,
                    c.3,
                    c.4,
                    texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                    texture_2d(TextureSampleType::Float { filterable: false }),
                )
            },
        ),
    );
    let reflect_resolve_layout = BindGroupLayoutDescriptor::new(
        "patina_reflections_resolve",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            {
                let c = reflect_common();
                (
                    c.0,
                    c.1,
                    c.2,
                    c.3,
                    c.4,
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                )
            },
        ),
    );
    let reflect_denoise_layout = BindGroupLayoutDescriptor::new(
        "patina_reflections_denoise",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            {
                let c = reflect_common();
                (
                    c.0,
                    c.1,
                    c.2,
                    c.3,
                    c.4,
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                )
            },
        ),
    );
    let reflections_shader = load_embedded_asset!(asset_server.as_ref(), "shaders/reflections.wesl");
    let reflect_pipeline = |layout: &BindGroupLayoutDescriptor,
                            entry: &'static str,
                            def: &'static str,
                            scene: bool,
                            rt: Option<&BindGroupLayoutDescriptor>| {
        let mut layouts = vec![layout.clone()];
        let mut shader_defs = vec![def.into()];
        if scene {
            layouts.extend([sdf.scene_layout.clone(), sdf.global_layout.clone(), sdf.cull_layout.clone()]);
        }
        if let Some(rt) = rt {
            layouts.extend([radiance_cache.lookup_layout.clone(), rt.clone()]);
            shader_defs.push("HARDWARE_RT".into());
        }
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("patina_reflections_{entry}").into()),
            layout: layouts,
            shader: reflections_shader.clone(),
            shader_defs,
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let reflect_trace = reflect_pipeline(&reflect_trace_layout, "trace", "PASS_TRACE", true, None);
    let reflect_trace_hw =
        rt_layout.as_ref().map(|rt| reflect_pipeline(&reflect_trace_layout, "trace", "PASS_TRACE", true, Some(rt)));
    let reflect_resolve = reflect_pipeline(&reflect_resolve_layout, "resolve", "PASS_RESOLVE", false, None);
    let reflect_denoise = [
        reflect_pipeline(&reflect_denoise_layout, "denoise_horizontal", "PASS_DENOISE", false, None),
        reflect_pipeline(&reflect_denoise_layout, "denoise_vertical", "PASS_DENOISE", false, None),
    ];
    // The water's reflections: its depth in, what its rays add out.
    let water_layout = BindGroupLayoutDescriptor::new(
        "patina_water_reflections",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer::<ViewUniform>(true),
                uniform_buffer_sized(false, None),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                sampler(SamplerBindingType::Filtering),
                texture_cube(TextureSampleType::Float { filterable: true }),
            ),
        ),
    );
    let water_shader = load_embedded_asset!(asset_server.as_ref(), "shaders/water_reflections.wesl");
    let water_pipeline = |rt: Option<&BindGroupLayoutDescriptor>| {
        let mut layouts = vec![water_layout.clone(), sdf.scene_layout.clone(), sdf.global_layout.clone(), sdf.cull_layout.clone()];
        let mut shader_defs = Vec::new();
        if let Some(rt) = rt {
            layouts.extend([radiance_cache.lookup_layout.clone(), rt.clone()]);
            shader_defs.push("HARDWARE_RT".into());
        }
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("patina_water_reflections{}", if rt.is_some() { "_hw" } else { "" }).into()),
            layout: layouts,
            shader: water_shader.clone(),
            shader_defs,
            entry_point: Some("water_trace".into()),
            ..default()
        })
    };
    let water_trace = water_pipeline(None);
    let water_trace_hw = rt_layout.as_ref().map(|rt| water_pipeline(Some(rt)));
    let composite_layout = BindGroupLayoutDescriptor::new(
        "patina_composite",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<ViewUniform>(true),
                uniform_buffer_sized(false, None),
                texture_2d(TextureSampleType::Uint),
                texture_depth_2d(),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                // Frames and open sky of the gather; the view's environment map as Bevy
                // filters it (irradiance, radiance).
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_cube(TextureSampleType::Float { filterable: true }),
                texture_cube(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                // Bevy's table of the reflectance.
                texture_2d(TextureSampleType::Float { filterable: true }),
                // Short-range occlusion.
                texture_2d(TextureSampleType::Float { filterable: false }),
                // The light of the surfaces, for the decals on them.
                texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                // The shadow of the characters.
                texture_2d(TextureSampleType::Float { filterable: false }),
            ),
        ),
    );
    let occlusion_layout = BindGroupLayoutDescriptor::new(
        "patina_short_range_occlusion",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer::<ViewUniform>(true),
                uniform_buffer_sized(false, None),
                texture_depth_2d(),
                texture_2d(TextureSampleType::Uint),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
            ),
        ),
    );
    let occlusion = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("patina_short_range_occlusion".into()),
        layout: vec![occlusion_layout.clone()],
        shader: load_embedded_asset!(asset_server.as_ref(), "shaders/short_range_occlusion.wesl"),
        entry_point: Some("occlusion".into()),
        ..default()
    });
    let environment_sampler = device.create_sampler(&SamplerDescriptor {
        label: Some("patina_environment_sampler"),
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        ..default()
    });
    let no_environment = device
        .create_texture_with_data(
            &queue,
            &TextureDescriptor {
                label: Some("patina_no_environment"),
                size: Extent3d { width: 1, height: 1, depth_or_array_layers: 6 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            bevy::render::render_resource::TextureDataOrder::default(),
            &[0; 8 * 6],
        )
        .create_view(&TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..default() });
    let no_history = storage_texture(&device, "patina_no_scene_history", UVec2::ONE).1;
    commands.insert_resource(GatherPipelines {
        environment_sampler,
        no_environment,
        no_history,
        reflect_layouts: [reflect_trace_layout, reflect_resolve_layout, reflect_denoise_layout],
        water_layout,
        water_trace,
        water_trace_hw,
        reflect_denoise,
        reflect_trace,
        reflect_trace_hw,
        trace_hw,
        reflect_resolve,
        place: pipeline("place"),
        trace: pipeline("trace"),
        filter_probes: pipeline("filter_probes"),
        integrate: pipeline("integrate"),
        integrate_field: pipeline("integrate_field"),
        denoise: [pipeline("denoise_horizontal"), pipeline("denoise_vertical")],
        layout,
        composite_layout,
        composite_shader: load_embedded_asset!(asset_server.as_ref(), "shaders/composite.wesl"),
        fullscreen: fullscreen.clone(),
        occlusion_layout,
        occlusion,
    });
}

pub(super) fn storage_texture(device: &RenderDevice, label: &'static str, size: UVec2) -> (Texture, TextureView) {
    storage_texture_with(device, label, size, TextureFormat::Rgba16Float)
}

pub(super) fn storage_texture_with(
    device: &RenderDevice,
    label: &'static str,
    size: UVec2,
    format: TextureFormat,
) -> (Texture, TextureView) {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d { width: size.x.max(1), height: size.y.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor::default());
    (texture, view)
}

fn prepare_gather(
    mut commands: Commands,
    device: Res<RenderDevice>,
    views: Query<(Entity, &ExtractedCamera, Option<&GatherTextures>), With<Patina>>,
    targets: Query<(Entity, &ViewTarget, Option<&SceneColorHistory>), With<Patina>>,
    left: Query<Entity, (With<ViewSurfaceLight>, Without<Patina>)>,
) {
    // A view that Patina lights no more has Bevy's light again, decals included.
    for entity in &left {
        commands.entity(entity).remove::<(ViewSurfaceLight, GatherTextures)>();
    }
    for (entity, target, existing) in &targets {
        let source = target.main_texture();
        if existing.is_some_and(|h| h.texture.size() == source.size() && h.texture.format() == source.format()) {
            continue;
        }
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("patina_scene_history"),
            size: source.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: source.format(),
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        commands.entity(entity).insert(SceneColorHistory { texture, view, valid: AtomicBool::new(false), taken_from: default() });
    }
    for (entity, camera, existing) in &views {
        let Some(size) = camera.physical_viewport_size else { continue };
        if existing.is_some_and(|g| g.size == size) {
            continue;
        }
        let probes = GatherTextures::probes_of(size);
        let count = (probes.x * probes.y) as u64;
        let buffer = |label: &'static str, bytes: u64| {
            device.create_buffer(&BufferDescriptor { label: Some(label), size: bytes, usage: BufferUsages::STORAGE, mapped_at_creation: false })
        };
        let surface_light = storage_texture(&device, "patina_surface_light", size);
        commands.entity(entity).insert(ViewSurfaceLight(surface_light.1.clone()));
        commands.entity(entity).insert(GatherTextures {
            size,
            probes,
            probe_buffer: buffer("patina_screen_probes", count * 32),
            // Four vec4 per probe: SH L1 of r, g, b and of the open sky.
            sh_buffer: buffer("patina_screen_probe_sh", count * 64),
            sh_filtered: buffer("patina_screen_probe_sh_filtered", count * 64),
            probe_radiance: storage_texture(&device, "patina_screen_probe_radiance", probes * 8),
            history: [
                storage_texture(&device, "patina_gather_history_a", size),
                storage_texture(&device, "patina_gather_history_b", size),
            ],
            history_frames: [
                storage_texture_with(&device, "patina_gather_frames_a", size, TextureFormat::Rg32Float),
                storage_texture_with(&device, "patina_gather_frames_b", size, TextureFormat::Rg32Float),
            ],
            denoise_temp: storage_texture(&device, "patina_gather_denoise_temp", size),
            denoised: storage_texture(&device, "patina_gather_denoised", size),
            reflection_rays: storage_texture(&device, "patina_reflection_rays", (size + UVec2::ONE) / 2),
            reflection_history: [
                storage_texture(&device, "patina_reflection_history_a", size),
                storage_texture(&device, "patina_reflection_history_b", size),
            ],
            reflection_frames: [
                storage_texture(&device, "patina_reflection_frames_a", size),
                storage_texture(&device, "patina_reflection_frames_b", size),
            ],
            reflection_denoise_temp: storage_texture(&device, "patina_reflection_denoise_temp", size),
            reflection_denoised: storage_texture(&device, "patina_reflection_denoised", size),
            occlusion: storage_texture_with(&device, "patina_short_range_occlusion", size, TextureFormat::R32Float),
            occlusion_drawn: AtomicBool::new(false),
            surface_light,
            frame: AtomicU32::new(0),
            probes_lit: AtomicU8::new(0),
        });
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn patina_gather(
    view: ViewQuery<(
        &ViewPrepassTextures,
        &ViewUniformOffset,
        &GatherTextures,
        &SdfCullGrid,
        Option<&RadianceCache>,
        &Patina,
        Option<&RenderEnvironmentMap>,
        Option<&SceneColorHistory>,
        Has<crate::water::scene::WaterSceneSource>,
        &ExtractedView,
        Option<&ShortRangeOcclusion>,
    )>,
    pipelines: Option<Res<GatherPipelines>>,
    radiance_cache: Option<ResMut<RadianceCachePipelines>>,
    pipeline_cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    sdf: Res<SdfGpu>,
    lights: Option<Res<PatinaLights>>,
    settings: Option<Res<PatinaSettings>>,
    (hardware, in_use): (Option<Res<HardwareRtStatus>>, Option<Res<HardwareRtInUse>>),
    raytracing: Option<Res<RaytracingSceneBindings>>,
    active: Res<ActiveVisualization>,
    water: (
        Option<Res<crate::water::WaterScene>>,
        Option<Res<crate::water::scene::WaterReflectionsTraced>>,
        Option<Res<crate::water::scene::WaterDepthPart>>,
        Res<RenderAssets<GpuImage>>,
    ),
    mut ctx: RenderContext,
) {
    let (prepass, view_offset, gather, cull, cache, patina, environment, history, water_view, extracted, occlusion) = view.into_inner();
    let quality = patina.quality;
    let (Some(pipelines), Some(mut radiance_cache)) = (pipelines, radiance_cache) else { return };
    let integrate_id = if quality == PatinaQuality::Low { pipelines.integrate_field } else { pipelines.integrate };
    let (Some(place), Some(trace), Some(filter_probes), Some(integrate), Some(denoise_h), Some(denoise_v)) = (
        pipeline_cache.get_compute_pipeline(pipelines.place),
        pipeline_cache.get_compute_pipeline(pipelines.trace),
        pipeline_cache.get_compute_pipeline(pipelines.filter_probes),
        pipeline_cache.get_compute_pipeline(integrate_id),
        pipeline_cache.get_compute_pipeline(pipelines.denoise[0]),
        pipeline_cache.get_compute_pipeline(pipelines.denoise[1]),
    ) else {
        return;
    };
    let (Some(view_binding), Some(depth), Some(gbuffer), Some(motion)) = (
        view_uniforms.uniforms.binding(),
        prepass.depth_only_view(),
        prepass.deferred_view(),
        prepass.motion_vectors_view(),
    ) else {
        return;
    };
    let (Some(scene), Some(global)) = (&sdf.scene_bind_group, &sdf.global_bind_group) else { return };
    let frame = gather.frame.fetch_add(1, Ordering::Relaxed) + 1;
    // Hardware ray tracing (F7): one decision for the whole view; the TLAS of
    // this frame and the pipeline variant are needed.
    let rt_group = raytracing.as_ref().and_then(|r| r.bind_group.as_ref());
    let trace_hw = pipelines.trace_hw.and_then(|id| pipeline_cache.get_compute_pipeline(id));
    let rt_mode = match (rt_group, trace_hw) {
        (Some(_), Some(_)) => hardware.as_ref().map(|h| h.mode(settings.as_deref(), active.0)).unwrap_or(0),
        _ => 0,
    };
    if let Some(in_use) = in_use {
        in_use.drew(rt_mode != 0);
    }
    let pre_exposure = settings.as_ref().map(|s| s.cached_lighting_pre_exposure()).unwrap_or(1.0 / 16.0);
    let trace_scale = settings.as_ref().map(|s| s.trace_distance_scale).unwrap_or(1.0);
    let filter_passes = settings.as_ref().map(|s| s.screen_probe_spatial_filter_passes).unwrap_or(3).min(8);
    let max_frames = settings.as_ref().map(|s| s.screen_probe_max_frames_accumulated).unwrap_or(20.0).clamp(1.0, 64.0);
    let denoise = settings.as_ref().map(|s| s.screen_probe_denoise).unwrap_or(2.0).clamp(0.0, 4.0);
    let reflection_max_frames =
        settings.as_ref().map(|s| s.reflections_max_frames_accumulated).unwrap_or(32.0).clamp(1.0, 64.0);
    let reflection_denoise = settings.as_ref().map(|s| s.reflections_denoise).unwrap_or(1.0).clamp(0.0, 4.0);
    let params = GpuGatherParams {
        size: [gather.probes.x, gather.probes.y, frame, rt_mode],
        // Medium and Low: no mesh SDFs, global SDF only (R01-29 c).
        values: [
            pre_exposure,
            if quality >= PatinaQuality::High { units::MESH_SDF_TRACE_DISTANCE } else { 0.0 },
            100.0 * trace_scale,
            max_frames,
        ],
        sky: lights.map(|l| l.sky).unwrap_or_default(),
        denoise: [denoise, 0.0, 0.0, 0.0],
    };
    let device = ctx.render_device().clone();
    let params_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("patina_gather_params"),
        contents: bytemuck::bytes_of(&params),
        usage: BufferUsages::UNIFORM,
    });
    // Reads the history at index (frame % 2), writes the other.
    let (read, write) = (frame as usize % 2, (frame as usize + 1) % 2);
    // `sh` is what the passes read as `probe_sh`, `sh_out` what a filter pass writes.
    // `history` / `frames` are (read, written) by the accumulation; the denoise
    // passes read what it wrote. `denoise` is (read, written) by a denoise pass.
    let group_with = |sh: &Buffer, sh_out: &Buffer, history: (usize, usize), denoise: (&TextureView, &TextureView)| {
        device.create_bind_group(
            "patina_gather",
            &pipeline_cache.get_bind_group_layout(&pipelines.layout),
            &BindGroupEntries::sequential((
                view_binding.clone(),
                params_buffer.as_entire_binding(),
                depth,
                gbuffer,
                motion,
                gather.probe_buffer.as_entire_binding(),
                sh.as_entire_binding(),
                &gather.probe_radiance.1,
                &gather.history[history.0].1,
                &gather.history[history.1].1,
                sh_out.as_entire_binding(),
                &gather.history_frames[history.0].1,
                &gather.history_frames[history.1].1,
                denoise.0,
                denoise.1,
            )),
        )
    };
    let group = |sh: &Buffer, sh_out: &Buffer| group_with(sh, sh_out, (read, write), (&gather.denoise_temp.1, &gather.denoised.1));
    // The trace writes `sh_buffer`; the filter passes alternate between the two
    // buffers. Low has no screen probe rays, so nothing to filter.
    let filter_passes = if quality == PatinaQuality::Low { 0 } else { filter_passes };
    let bind_group = group(&gather.sh_buffer, &gather.sh_filtered);
    let swapped_group = (filter_passes > 0).then(|| group(&gather.sh_filtered, &gather.sh_buffer));
    let filter_group = |pass: u32| if pass % 2 == 0 { &bind_group } else { swapped_group.as_ref().expect("filter passes > 0") };
    // After an odd number of passes the result is in `sh_filtered`.
    let integrate_group = if filter_passes % 2 == 1 { filter_group(1) } else { &bind_group };
    let probes_lit = if quality == PatinaQuality::Low { 0 } else { 1 + (filter_passes % 2) as u8 };
    gather.probes_lit.store(probes_lit, Ordering::Relaxed);
    let size = gather.size;
    // Radiance cache: the update between placement and the trace of the screen probes,
    // the lookup (group 4) in the trace.
    let screen_probe_count = gather.probes.x * gather.probes.y;
    let update = cache.and_then(|cache| {
        radiance_cache
            .prepare_update(&device, &pipeline_cache, cache, &gather.probe_buffer, screen_probe_count)
            .map(|update| (cache, update))
    });
    let lookup = match cache {
        Some(cache) => radiance_cache.lookup_bind_group(&device, &pipeline_cache, cache),
        None => radiance_cache.dummy_lookup(&device, &pipeline_cache).clone(),
    };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let bind_all = |pass: &mut ComputePass| {
        pass.set_bind_group(0, &bind_group, &[view_offset.offset]);
        pass.set_bind_group(1, scene, &[]);
        pass.set_bind_group(2, global, &[]);
        pass.set_bind_group(3, &cull.bind_group, &[]);
        pass.set_bind_group(4, &lookup, &[]);
    };
    {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("patina_screen_probe_place"), timestamp_writes: None });
        pass.set_pipeline(place);
        bind_all(&mut pass);
        pass.dispatch_workgroups(gather.probes.x.div_ceil(8), gather.probes.y.div_ceil(8), 1);
    }
    if let Some((cache, update)) = &update {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("patina_radiance_cache"), timestamp_writes: None });
        let span = diagnostics.pass_span(&mut pass, "patina_radiance_cache");
        // The cache probes with ray queries only in full hardware mode.
        let hardware = (rt_mode == 1).then(|| (&cull.bind_group, &lookup, rt_group.expect("rt_mode > 0")));
        radiance_cache.record_update(&mut pass, &pipeline_cache, update, cache, scene, global, hardware);
        span.end(&mut pass);
    }
    let mut pass = ctx
        .command_encoder()
        .begin_compute_pass(&ComputePassDescriptor { label: Some("patina_final_gather"), timestamp_writes: None });
    let span = diagnostics.pass_span(&mut pass, "patina_final_gather");
    bind_all(&mut pass);
    // Low: no screen probe rays, the irradiance comes from the cache.
    if quality != PatinaQuality::Low {
        match (rt_mode, trace_hw, rt_group) {
            (1 | 2, Some(trace_hw), Some(rt)) => {
                pass.set_pipeline(trace_hw);
                pass.set_bind_group(5, rt, &[]);
            }
            _ => pass.set_pipeline(trace),
        }
        pass.dispatch_workgroups(gather.probes.x, gather.probes.y, 1);
        pass.set_pipeline(filter_probes);
        for filter_pass in 0..filter_passes {
            pass.set_bind_group(0, filter_group(filter_pass), &[view_offset.offset]);
            pass.dispatch_workgroups(gather.probes.x.div_ceil(8), gather.probes.y.div_ceil(8), 1);
        }
        pass.set_bind_group(0, integrate_group, &[view_offset.offset]);
    }
    pass.set_pipeline(integrate);
    pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
    // Denoise: the horizontal pass reads the history just written (and its
    // frames), the vertical one the horizontal result.
    let denoise_h_group = group_with(&gather.sh_buffer, &gather.sh_filtered, (write, read), (&gather.denoised.1, &gather.denoise_temp.1));
    let denoise_v_group = group_with(&gather.sh_buffer, &gather.sh_filtered, (write, read), (&gather.denoise_temp.1, &gather.denoised.1));
    pass.set_pipeline(denoise_h);
    pass.set_bind_group(0, &denoise_h_group, &[view_offset.offset]);
    pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
    pass.set_pipeline(denoise_v);
    pass.set_bind_group(0, &denoise_v_group, &[view_offset.offset]);
    pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
    span.end(&mut pass);
    drop(pass);

    // Short-range occlusion: what the probes are too far apart to see.
    let occlusion = occlusion.zip(pipeline_cache.get_compute_pipeline(pipelines.occlusion));
    gather.occlusion_drawn.store(occlusion.is_some(), Ordering::Relaxed);
    if let Some((occlusion, pipeline)) = occlusion {
        let occlusion_params = GpuOcclusionParams {
            counts: [occlusion.slices.clamp(1, 8), occlusion.steps.clamp(1, 16), frame, 0],
            values: [occlusion.radius.max(0.0), PROBE_TILE as f32, 0.0, 0.0],
        };
        let occlusion_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("patina_short_range_occlusion_params"),
            contents: bytemuck::bytes_of(&occlusion_params),
            usage: BufferUsages::UNIFORM,
        });
        let occlusion_group = device.create_bind_group(
            "patina_short_range_occlusion",
            &pipeline_cache.get_bind_group_layout(&pipelines.occlusion_layout),
            &BindGroupEntries::sequential((view_binding.clone(), occlusion_buffer.as_entire_binding(), depth, gbuffer, &gather.occlusion.1)),
        );
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("patina_short_range_occlusion"), timestamp_writes: None });
        let span = diagnostics.pass_span(&mut pass, "patina_short_range_occlusion");
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &occlusion_group, &[view_offset.offset]);
        pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
        span.end(&mut pass);
    }

    // The water's reflections (R08-03): from Medium (the global SDF), with
    // the SDF meshes from High, in hardware where the view traces in hardware.
    if water_view && quality >= PatinaQuality::Medium {
        let (water_scene, water_traced, water_part, images) = &water;
        let get = |handle: &Option<Handle<Image>>| handle.as_ref().and_then(|h| images.get(h));
        if let (Some(water_scene), Some(traced)) = (water_scene, water_traced)
            && let (Some(depth_image), Some(out)) = (get(&water_scene.water_depth), get(&water_scene.reflection))
            && let Some(previous) = water_part.as_ref().and_then(|part| part.0)
            && let Some(now) = crate::water::scene::part(extracted.viewport, out.size_2d())
            && water_scene.limits.traced_reflections
        {
            let water_hw = pipelines.water_trace_hw.and_then(|id| pipeline_cache.get_compute_pipeline(id));
            let water_rt_mode = if water_hw.is_some() { rt_mode } else { 0 };
            let pipeline = match (water_rt_mode, water_hw, rt_group) {
                (1 | 2, Some(pipeline), Some(_)) => Some(pipeline),
                _ => pipeline_cache.get_compute_pipeline(pipelines.water_trace),
            };
            if let Some(pipeline) = pipeline {
                // What the water's rays hit has the light of the sky from the surface cache
                // by now: its shader adds that of the environment map with intensity zero.
                let (irradiance_view, environment_intensity, environment_rotation) = match environment {
                    Some(env) => (&env.diffuse_map.texture_view, 0.0, env.rotation.inverse()),
                    None => (&pipelines.no_environment, 0.0, Quat::IDENTITY),
                };
                let water_params = GpuWaterReflectionParams {
                    counts: [frame, water_rt_mode, environment.is_some() as u32, 0],
                    values: [
                        pre_exposure,
                        if quality >= PatinaQuality::High { units::MESH_SDF_TRACE_DISTANCE } else { 0.0 },
                        100.0 * trace_scale,
                        0.0,
                    ],
                    sky: params.sky,
                    temporal: [0.0, 0.0, environment_intensity, 0.0],
                    environment_rotation: environment_rotation.into(),
                    previous_world_from_clip: water_scene.previous_world_from_clip.to_cols_array(),
                    previous_viewport: previous.as_vec4().to_array(),
                };
                let water_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
                    label: Some("patina_water_reflection_params"),
                    contents: bytemuck::bytes_of(&water_params),
                    usage: BufferUsages::UNIFORM,
                });
                let water_group = device.create_bind_group(
                    "patina_water_reflections",
                    &pipeline_cache.get_bind_group_layout(&pipelines.water_layout),
                    &BindGroupEntries::sequential((
                        view_binding.clone(),
                        water_buffer.as_entire_binding(),
                        &depth_image.texture_view,
                        &out.texture_view,
                        &pipelines.environment_sampler,
                        irradiance_view,
                    )),
                );
                let mut pass = ctx
                    .command_encoder()
                    .begin_compute_pass(&ComputePassDescriptor { label: Some("patina_water_reflections"), timestamp_writes: None });
                let span = diagnostics.pass_span(&mut pass, "patina_water_reflections");
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &water_group, &[view_offset.offset]);
                pass.set_bind_group(1, scene, &[]);
                pass.set_bind_group(2, global, &[]);
                pass.set_bind_group(3, &cull.bind_group, &[]);
                if let (1 | 2, Some(rt)) = (water_rt_mode, rt_group) {
                    pass.set_bind_group(4, &lookup, &[]);
                    pass.set_bind_group(5, rt, &[]);
                }
                pass.dispatch_workgroups(now.z.div_ceil(8), now.w.div_ceil(8), 1);
                span.end(&mut pass);
                traced.0.store(true, Ordering::Relaxed);
            }
        }
    }

    // Reflections: half-resolution rays, then reconstruction and accumulation.
    // From Medium down no rays: the composite uses the rough specular.
    if quality < PatinaQuality::High {
        return;
    }
    let (Some(reflect_trace), Some(reflect_resolve), Some(denoise_h), Some(denoise_v)) = (
        pipeline_cache.get_compute_pipeline(pipelines.reflect_trace),
        pipeline_cache.get_compute_pipeline(pipelines.reflect_resolve),
        pipeline_cache.get_compute_pipeline(pipelines.reflect_denoise[0]),
        pipeline_cache.get_compute_pipeline(pipelines.reflect_denoise[1]),
    ) else {
        return;
    };
    let reflect_trace_hw = pipelines.reflect_trace_hw.and_then(|id| pipeline_cache.get_compute_pipeline(id));
    let reflect_rt_mode = if reflect_trace_hw.is_some() { rt_mode } else { 0 };
    let history_view = history.filter(|h| h.valid.load(Ordering::Relaxed)).map(|h| &h.view);
    let reflection_params = GpuReflectionParams {
        counts: [frame, reflect_rt_mode, 0, history_view.is_some() as u32],
        values: [pre_exposure, units::MESH_SDF_TRACE_DISTANCE, 100.0 * trace_scale, MAX_ROUGHNESS_TO_TRACE],
        sky: params.sky,
        temporal: [reflection_max_frames, reflection_denoise, 0.0, 0.0],
    };
    let reflection_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("patina_reflection_params"),
        contents: bytemuck::bytes_of(&reflection_params),
        usage: BufferUsages::UNIFORM,
    });
    let view_binding = view_uniforms.uniforms.binding().expect("checked above");
    let trace_group = device.create_bind_group(
        "patina_reflections_trace",
        &pipeline_cache.get_bind_group_layout(&pipelines.reflect_layouts[0]),
        &BindGroupEntries::sequential((
            view_binding.clone(),
            reflection_buffer.as_entire_binding(),
            depth,
            gbuffer,
            motion,
            &gather.reflection_rays.1,
            history_view.unwrap_or(&pipelines.no_history),
        )),
    );
    let (read, write) =
        (&gather.reflection_history[frame as usize % 2].1, &gather.reflection_history[(frame as usize + 1) % 2].1);
    let resolve_group = device.create_bind_group(
        "patina_reflections_resolve",
        &pipeline_cache.get_bind_group_layout(&pipelines.reflect_layouts[1]),
        &BindGroupEntries::sequential((
            view_binding.clone(),
            reflection_buffer.as_entire_binding(),
            depth,
            gbuffer,
            motion,
            &gather.reflection_rays.1,
            read,
            write,
            &gather.reflection_frames[frame as usize % 2].1,
            &gather.reflection_frames[(frame as usize + 1) % 2].1,
        )),
    );
    // Spatial filter: horizontal from the new history, vertical into the result.
    let frames_now = &gather.reflection_frames[(frame as usize + 1) % 2].1;
    let denoise_group = |label: &'static str, input: &TextureView, output: &TextureView| {
        device.create_bind_group(
            label,
            &pipeline_cache.get_bind_group_layout(&pipelines.reflect_layouts[2]),
            &BindGroupEntries::sequential((
                view_binding.clone(),
                reflection_buffer.as_entire_binding(),
                depth,
                gbuffer,
                motion,
                input,
                frames_now,
                output,
            )),
        )
    };
    let denoise_h_group = denoise_group("patina_reflections_denoise_h", write, &gather.reflection_denoise_temp.1);
    let denoise_v_group =
        denoise_group("patina_reflections_denoise_v", &gather.reflection_denoise_temp.1, &gather.reflection_denoised.1);
    let half = (size + UVec2::ONE) / 2;
    let mut pass = ctx
        .command_encoder()
        .begin_compute_pass(&ComputePassDescriptor { label: Some("patina_reflections"), timestamp_writes: None });
    let span = diagnostics.pass_span(&mut pass, "patina_reflections");
    pass.set_bind_group(0, &trace_group, &[view_offset.offset]);
    pass.set_bind_group(1, scene, &[]);
    pass.set_bind_group(2, global, &[]);
    pass.set_bind_group(3, &cull.bind_group, &[]);
    match (reflect_rt_mode, reflect_trace_hw, rt_group) {
        (1 | 2, Some(pipeline), Some(rt)) => {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(4, &lookup, &[]);
            pass.set_bind_group(5, rt, &[]);
        }
        _ => pass.set_pipeline(reflect_trace),
    }
    pass.dispatch_workgroups(half.x.div_ceil(8), half.y.div_ceil(8), 1);
    pass.set_pipeline(reflect_resolve);
    pass.set_bind_group(0, &resolve_group, &[view_offset.offset]);
    pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
    pass.set_pipeline(denoise_h);
    pass.set_bind_group(0, &denoise_h_group, &[view_offset.offset]);
    pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
    pass.set_pipeline(denoise_v);
    pass.set_bind_group(0, &denoise_v_group, &[view_offset.offset]);
    pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
    span.end(&mut pass);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn patina_composite(
    view: ViewQuery<(
        &ViewTarget,
        &ViewPrepassTextures,
        &ViewUniformOffset,
        &GatherTextures,
        &Patina,
        Option<&RenderEnvironmentMap>,
        &ExtractedView,
        Has<ShortRangeOcclusion>,
        Option<&ViewBodyShadows>,
    )>,
    pipelines: Option<Res<GatherPipelines>>,
    mut composite_pipelines: ResMut<CompositePipelines>,
    pipeline_cache: Res<PipelineCache>,
    view_keys: Res<ViewKeyCache>,
    view_uniforms: Res<ViewUniforms>,
    active: Res<ActiveVisualization>,
    settings: Option<Res<PatinaSettings>>,
    reflectance_table: Res<DfgLut>,
    images: Res<RenderAssets<GpuImage>>,
    fallback: Res<FallbackImage>,
    mut ctx: RenderContext,
) {
    let (target, prepass, view_offset, gather, patina, environment, extracted, occlusion, bodies) = view.into_inner();
    let bodies = bodies.and_then(ViewBodyShadows::drawn);
    // The map of a view whose environment lighting was turned off stays on it: the key
    // of the view says whether Bevy would light with one (as for `scene_sky`).
    let environment = environment
        .filter(|_| view_keys.get(&extracted.retained_view_entity).is_some_and(|key| key.contains(MeshPipelineKey::ENVIRONMENT_MAP)));
    // Without reflection rays (Medium, Low) the specular is all rough.
    let max_roughness = if patina.quality >= PatinaQuality::High { MAX_ROUGHNESS_TO_TRACE } else { 0.0 };
    let Some(pipelines) = pipelines else { return };
    let format = target.main_texture_format();
    let id = *composite_pipelines.0.entry(format).or_insert_with(|| {
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("patina_composite".into()),
            layout: vec![pipelines.composite_layout.clone()],
            vertex: pipelines.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: pipelines.composite_shader.clone(),
                targets: vec![Some(ColorTargetState {
                    format,
                    // Additive: the indirect light adds to the direct light.
                    blend: Some(BlendState {
                        color: BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                        alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        })
    });
    let Some(render_pipeline) = pipeline_cache.get_render_pipeline(id) else { return };
    let (Some(view_binding), Some(depth), Some(gbuffer)) =
        (view_uniforms.uniforms.binding(), prepass.depth_only_view(), prepass.deferred_view())
    else {
        return;
    };
    let pre_exposure = settings.as_ref().map(|s| s.cached_lighting_pre_exposure()).unwrap_or(1.0 / 16.0);
    let compare = active.0 == Some(Visualization::PatinaCompare);
    let table = images.get(&reflectance_table.texture);
    // Until the gather has lit the view once (its pipelines compile, the scene is not on
    // the GPU yet) the composite stands in with the open sky of the view's environment map.
    let lit = gather.frame.load(Ordering::Relaxed) > 0;
    let sky_intensity = environment.filter(|_| table.is_some()).map(|env| env.intensity).unwrap_or(0.0);
    let params = GpuCompositeParams {
        flags: [compare as u32, (occlusion && gather.occlusion_drawn.load(Ordering::Relaxed)) as u32, lit as u32, bodies.is_some() as u32],
        values: [pre_exposure, max_roughness, sky_intensity, patina.sky_leaking.clamp(0.0, 1.0)],
        environment_rotation: environment.map(|env| env.rotation.inverse()).unwrap_or(Quat::IDENTITY).into(),
    };
    // The gather of this frame wrote the history at this index (see `patina_gather`).
    let written = (gather.frame.load(Ordering::Relaxed) as usize + 1) % 2;
    let device = ctx.render_device().clone();
    let params_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("patina_composite_params"),
        contents: bytemuck::bytes_of(&params),
        usage: BufferUsages::UNIFORM,
    });
    let bind_group = device.create_bind_group(
        "patina_composite",
        &pipeline_cache.get_bind_group_layout(&pipelines.composite_layout),
        &BindGroupEntries::sequential((
            view_binding,
            params_buffer.as_entire_binding(),
            gbuffer,
            depth,
            gather.irradiance_view(),
            gather.reflections_view(),
            &gather.history_frames[written].1,
            // The filtered maps: `environment_map` is the sky itself, sharp, and what Bevy lights with is not.
            environment.map(|env| &env.diffuse_map.texture_view).unwrap_or(&pipelines.no_environment),
            environment.map(|env| &env.specular_map.texture_view).unwrap_or(&pipelines.no_environment),
            &pipelines.environment_sampler,
            table.map(|table| &table.texture_view).unwrap_or(&fallback.d2.texture_view),
            &gather.occlusion.1,
            &gather.surface_light.1,
            bodies.unwrap_or(&fallback.d2.texture_view),
        )),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("patina_composite"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let span = diagnostics.pass_span(&mut pass, "patina_composite");
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(0, &bind_group, &[view_offset.offset]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
}

/// Copies the lit scene for the next frame's screen trace (see `SceneColorHistory`).
///
/// The other way round while Bevy's lighting compiles (from one second to more than seven, the first
/// time that a setting asks for another variant of it): the surfaces would be flat grey, so
/// the last lit scene stays in their place. Only while the camera stands still: a picture
/// that does not follow it would look like a game that hangs.
pub(crate) fn patina_scene_history(
    view: ViewQuery<(&ViewTarget, &ExtractedView, &SceneColorHistory, &Patina, Option<&DeferredLightingPipeline>)>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, camera, history, patina, lighting) = view.into_inner();
    // Without reflection rays (Medium, Low) nobody reads it, and what it holds gets old.
    if patina.quality < PatinaQuality::High {
        history.valid.store(false, Ordering::Relaxed);
        return;
    }
    let source = target.main_texture();
    if source.size() != history.texture.size() || source.format() != history.texture.format() {
        return;
    }
    // Not for a shader with an error, which would leave the picture still for ever.
    let compiling = lighting.is_some_and(|lighting| {
        matches!(pipeline_cache.get_render_pipeline_state(lighting.pipeline_id), CachedPipelineState::Queued | CachedPipelineState::Creating(_))
    });
    if compiling {
        let still = *history.taken_from.lock().unwrap() == camera.world_from_view;
        if still && history.valid.load(Ordering::Relaxed) && source.usage().contains(TextureUsages::COPY_DST) {
            ctx.command_encoder().copy_texture_to_texture(history.texture.as_image_copy(), source.as_image_copy(), source.size());
        }
        return;
    }
    ctx.command_encoder().copy_texture_to_texture(source.as_image_copy(), history.texture.as_image_copy(), source.size());
    *history.taken_from.lock().unwrap() = camera.world_from_view;
    history.valid.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_history_systems_initialize_without_conflicts() {
        IntoSystem::into_system(prepare_gather).initialize(&mut World::new());
        IntoSystem::into_system(patina_scene_history).initialize(&mut World::new());
        IntoSystem::into_system(patina_composite).initialize(&mut World::new());
        IntoSystem::into_system(let_history_go_back).initialize(&mut World::new());
        IntoSystem::into_system(light_without_environment).initialize(&mut World::new());
    }

    /// The lighting of a view with Patina is Bevy's without its environment map, and with
    /// everything else it was compiled with.
    #[test]
    fn the_lighting_of_a_patina_view_has_no_environment_map() {
        let mut shader_defs: Vec<ShaderDefVal> = vec!["DEFERRED_PREPASS".into(), "ENVIRONMENT_MAP".into(), "ATMOSPHERE".into()];
        without_environment(&mut shader_defs);
        assert_eq!(shader_defs, vec!["DEFERRED_PREPASS".into(), "ATMOSPHERE".into()] as Vec<ShaderDefVal>);
    }

    /// The gather, the radiance cache and the surface cache read the sky where a ray leaves
    /// the scene, and nothing adds the environment map on top of what they hit: it is in
    /// the cache.
    #[test]
    fn every_ray_of_diffuse_light_reads_the_sky() {
        for (name, source, rays) in [
            ("gather", include_str!("shaders/gather.wesl"), 2),
            ("radiance_cache", include_str!("shaders/radiance_cache.wesl"), 1),
            ("lighting", include_str!("shaders/lighting.wesl"), 1),
            ("reflections", include_str!("shaders/reflections.wesl"), 1),
        ] {
            let misses = source.lines().filter(|line| line.contains("sky_light(dir, ") && !line.contains("light_of_hit")).count();
            assert_eq!(misses, rays, "{name}: a ray that nothing stops");
            assert!(!source.contains("params.sky.rgb"), "{name}: the ambient light is part of `sky_light`");
            assert!(!source.contains("environment_irradiance"), "{name}: the cache has the sky");
        }
    }

    /// What goes into an average over the frames passes from `storable`, and so does the light
    /// of every ray before it is added to the others: a texel that is not a number would stay
    /// there, and spread (#237).
    #[test]
    fn nothing_that_is_not_a_number_enters_a_history() {
        let gather = include_str!("shaders/gather.wesl");
        let reflections = include_str!("shaders/reflections.wesl");
        let radiance_cache = include_str!("shaders/radiance_cache.wesl");
        let lighting = include_str!("shaders/lighting.wesl");
        let volume = include_str!("shaders/translucency_volume.wesl");
        for (name, source, kept) in [
            ("gather", gather, &["history_out", "frames_out"][..]),
            ("reflections", reflections, &["history_out", "frames_out"]),
            ("radiance_cache", radiance_cache, &["filtered_out"]),
            ("lighting", lighting, &["direct_out", "final_out"]),
            ("translucency_volume", volume, &[]),
        ] {
            for texture in kept {
                let writes: Vec<&str> = source.lines().filter(|line| line.contains(&format!("textureStore({texture}, "))).collect();
                assert!(writes.iter().any(|line| line.contains("storable(")), "{name}: {texture}");
                for write in writes {
                    assert!(write.contains("storable(") || write.contains("vec4(0.0))"), "{name}: {write}");
                }
            }
            let rays = source.matches("let peak = ").count();
            let guarded = source.matches("storable(vec4(radiance, 0.0)).rgb;").count()
                + source.matches("storable(trace_radiance(").count()
                + source.matches("storable(vec4(froxel_ray(").count();
            assert_eq!((rays, guarded), (1, 1), "{name}: a ray whose light is limited");
            assert!(!source.contains("radiance == radiance"), "{name}: a compiler may take it for true");
            // The parser of WESL is stricter than the one of naga.
            if let Err(error) = wgsl_parse::parse_str(source) {
                panic!("{name}: {error}");
            }
        }
    }

    /// The function itself is a shader, and does this.
    #[test]
    fn what_is_stored_is_a_number_a_half_float_holds() {
        let scene = include_str!("shaders/sdf_scene.wesl").replace("\r\n", "\n");
        let from = scene.find("fn storable(").unwrap();
        let function = &scene[from..from + scene[from..].find("\n}\n").unwrap() + 3];
        let module = naga::front::wgsl::parse_str(function).unwrap_or_else(|error| panic!("{}", error.emit_to_string(function)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
        let upscale = include_str!("../temporal_upscale.wesl");
        for test in ["& vec4(0x7FFFFFFFu)) <= vec4(0x7F800000u)", "vec4(65000.0)"] {
            assert!(function.contains(test), "{test}");
            assert!(upscale.contains(&test.replace("vec4", "vec3")), "{test}");
        }
        let storable = |value: f32| if value.to_bits() & 0x7FFF_FFFF <= 0x7F80_0000 { value.clamp(0.0, 65000.0) } else { 0.0 };
        for nothing in [f32::NAN, -f32::NAN, f32::NEG_INFINITY, -1.0, -0.0, 0.0] {
            assert_eq!(storable(nothing), 0.0, "{nothing}");
        }
        assert_eq!((storable(f32::INFINITY), storable(1e9), storable(3.5)), (65000.0, 65000.0, 3.5));
        // The largest half float is 65504: what is stored never rounds to infinity.
        assert!(storable(f32::MAX) < 65504.0);
    }
}
