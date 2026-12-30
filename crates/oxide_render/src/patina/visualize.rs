//! The Patina visualizers: a full-screen pass, after post-processing
//! and before upscaling, that replaces the image with the chosen buffer.
//!
//! It runs after tonemapping, so it writes linear values already in [0, 1] (debug
//! colours, not light). The name of the mode and the Overview tiles are drawn
//! by a UI label in the main world.

use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::upscaling::upscaling;
use bevy::core_pipeline::{FullscreenShader, prepass::ViewPrepassTextures};
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{texture_3d, 
    storage_buffer_read_only_sized, texture_2d, texture_depth_2d, uniform_buffer, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::view::{ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy::asset::{embedded_asset, load_embedded_asset};
use oxide_protocol::visualization::Visualization;

use super::gather::GatherTextures;
use super::sdf_gpu::{SdfCullGrid, SdfGpu};
use super::settings::Patina;
use super::hardware_rt::{HardwareRtInUse, HardwareRtStatus};
use super::translucency_volume::TranslucencyVolume;
use super::radiance_cache::{RadianceCache, RadianceCachePipelines};
use super::surface_cache::CardCaptureCamera;
use bevy::core_pipeline::prepass::DeferredPrepass;

/// Empty resources for the cameras without Patina.
struct VisualizeDummies {
    cull: BindGroup,
    texture: TextureView,
    buffer: Buffer,
    volume: TextureView,
}

impl VisualizeDummies {
    fn new(device: &bevy::render::renderer::RenderDevice, pipeline_cache: &PipelineCache, sdf: &SdfGpu) -> Self {
        let buffer = |label: &'static str, usage: BufferUsages, data: &[u8]| {
            device.create_buffer_with_data(&BufferInitDescriptor { label: Some(label), contents: data, usage })
        };
        // Cull grid of an empty cell: (1, 1, 1 slice, tile 64).
        let info = buffer("patina_visualize_dummy_cull_info", BufferUsages::UNIFORM, &[1u32, 1, 1, 64].map(u32::to_le_bytes).concat());
        let cells = buffer("patina_visualize_dummy_cull_cells", BufferUsages::STORAGE, &[0u8; 16]);
        let objects = buffer("patina_visualize_dummy_cull_objects", BufferUsages::STORAGE, &[0u8; 16]);
        let cull = device.create_bind_group(
            "patina_visualize_dummy_cull",
            &pipeline_cache.get_bind_group_layout(&sdf.cull_layout),
            &BindGroupEntries::sequential((info.as_entire_binding(), cells.as_entire_binding(), objects.as_entire_binding())),
        );
        let texture = device
            .create_texture(&TextureDescriptor {
                label: Some("patina_visualize_dummy_texture"),
                size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&TextureViewDescriptor::default());
        let probes = buffer("patina_visualize_dummy_probes", BufferUsages::STORAGE, &[0u8; 32]);
        let volume = device
            .create_texture(&TextureDescriptor {
                label: Some("patina_visualize_dummy_volume"),
                size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D3,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&TextureViewDescriptor::default());
        Self { cull, texture, buffer: probes, volume }
    }
}
use crate::settings::RenderInternal;
use crate::visualize::{spawn_labels, VisualizeLabel, ActiveVisualization, VisualizationRegistry, VisualizeOptions};

const GROUP_GBUFFER: &str = "Patina / G-Buffer";
const GROUP_SDF: &str = "Patina / Distance Fields";
const GROUP_CACHE: &str = "Patina / Surface Cache";
const GROUP_GATHER: &str = "Patina / Final Gather";
const GROUP_RADIANCE_CACHE: &str = "Patina / Radiance Cache";
const GROUP_REFLECTIONS: &str = "Patina / Reflections";
const GROUP_HARDWARE_RT: &str = "Patina / Hardware RT";
const GROUP_PATINA: &str = "Patina";

/// The modes this pass knows how to draw and their index in the shader.
fn shader_mode(mode: Visualization) -> Option<u32> {
    Some(match mode {
        Visualization::PatinaOverview => 0,
        Visualization::GBufferBaseColor => 1,
        Visualization::GBufferNormal => 2,
        Visualization::GBufferRoughness => 3,
        Visualization::GBufferMetallic => 4,
        Visualization::GBufferEmissive => 5,
        Visualization::GBufferDepth => 6,
        Visualization::MeshSdf => 7,
        Visualization::GlobalSdf => 8,
        Visualization::SdfCullGrid => 9,
        Visualization::CardPlacement => 10,
        Visualization::SurfaceCacheAlbedo => 11,
        Visualization::SurfaceCacheNormal => 12,
        Visualization::SurfaceCacheEmissive => 13,
        Visualization::SurfaceCacheDepth => 14,
        Visualization::SurfaceCacheCoverage => 15,
        Visualization::SurfaceCacheResolution => 16,
        Visualization::SurfaceCacheAtlas => 17,
        Visualization::SurfaceCacheDirect => 18,
        Visualization::SurfaceCacheIndirect => 19,
        Visualization::SurfaceCacheFinal => 20,
        Visualization::Scene => 21,
        Visualization::IndirectDiffuse => 22,
        Visualization::ScreenProbes => 23,
        Visualization::ScreenProbeRadiance => 24,
        Visualization::Reflections => 25,
        Visualization::ReflectionRays => 26,
        Visualization::RadianceCache => 27,
        Visualization::RadianceCacheAtlas => 28,
        Visualization::RtCompare => 29,
        Visualization::TranslucencyVolume => 30,
        _ => return None,
    })
}

/// The modes beyond the G-buffer read resources that exist only for Patina cameras.
fn needs_patina(mode: Visualization) -> bool {
    shader_mode(mode).is_some_and(|index| index == 0 || index >= 7)
}

/// The buffers of the Overview, row by row: five above the final image, five below.
const OVERVIEW_TILES: [(Visualization, &str); 10] = [
    (Visualization::IndirectDiffuse, "Indirect Diffuse"),
    (Visualization::ScreenProbes, "Screen Probes"),
    (Visualization::Reflections, "Reflections"),
    (Visualization::SurfaceCacheDirect, "Direct Lighting"),
    (Visualization::SurfaceCacheIndirect, "Indirect Lighting"),
    (Visualization::Scene, "Patina Scene"),
    (Visualization::GlobalSdf, "Global SDF"),
    (Visualization::MeshSdf, "Mesh SDF"),
    (Visualization::CardPlacement, "Card Placement"),
    (Visualization::SurfaceCacheCoverage, "Coverage"),
];

/// Tiles the shader can draw: the buffers and the final image.
const OVERVIEW_MAX_TILES: usize = OVERVIEW_TILES.len() + 1;

/// The tiles of the Overview: what each shows (`None` is the final image), its
/// label and where it goes (left, top, width, height as fractions of the view).
/// Every tile is the whole view scaled down by the same factor on both axes,
/// so it keeps the aspect ratio of the view.
fn overview_layout(show_final: bool) -> Vec<(Option<Visualization>, &'static str, Vec4)> {
    let mut tiles = Vec::with_capacity(OVERVIEW_MAX_TILES);
    if show_final {
        // A fifth of the view each: five above, five below, and the final
        // image at three fifths in the middle, as wide as the rows are.
        let scale = 0.2;
        tiles.push((None, "Final", Vec4::new(scale, scale, 1.0 - 2.0 * scale, 1.0 - 2.0 * scale)));
        for (index, (mode, label)) in OVERVIEW_TILES.iter().enumerate() {
            let top = if index < 5 { 0.0 } else { 1.0 - scale };
            tiles.push((Some(*mode), *label, Vec4::new((index % 5) as f32 * scale, top, scale, scale)));
        }
    } else {
        // Only the buffers: four per row at a quarter of the view, centred.
        let (scale, columns) = (0.25, 4);
        let rows = OVERVIEW_TILES.len().div_ceil(columns);
        let first_top = (1.0 - rows as f32 * scale) / 2.0;
        for (index, (mode, label)) in OVERVIEW_TILES.iter().enumerate() {
            let (column, row) = (index % columns, index / columns);
            let in_row = (OVERVIEW_TILES.len() - row * columns).min(columns);
            let first_left = (1.0 - in_row as f32 * scale) / 2.0;
            let corner = Vec2::new(first_left + column as f32 * scale, first_top + row as f32 * scale);
            tiles.push((Some(*mode), *label, corner.extend(scale).extend(scale)));
        }
    }
    tiles
}

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "shaders/visualize.wesl");
    app.init_resource::<VisualizationRegistry>();
    let mut registry = app.world_mut().resource_mut::<VisualizationRegistry>();
    registry.register(
        Visualization::PatinaOverview,
        GROUP_PATINA,
        "Overview",
        "Grid of the main Patina buffers, like the usual Lumen Overview",
    );
    for (mode, label, description) in [
        (Visualization::GBufferBaseColor, "Base Color", "Material base color from the deferred G-buffer"),
        (Visualization::GBufferNormal, "Normal", "World-space normal from the G-buffer, mapped to RGB"),
        (Visualization::GBufferRoughness, "Roughness", "Perceptual roughness from the G-buffer"),
        (Visualization::GBufferMetallic, "Metallic", "Metallic from the G-buffer"),
        (Visualization::GBufferEmissive, "Emissive", "Emissive radiance, compressed with x/(1+x)"),
        (Visualization::GBufferDepth, "Depth", "Linear view depth on a log scale (0.1 m to 1 km)"),
    ] {
        registry.register(mode, GROUP_GBUFFER, label, description);
    }
    for (mode, label, description) in [
        (Visualization::MeshSdf, "Mesh SDF", "Camera rays traced against the per-mesh distance fields only; hue per object"),
        (Visualization::GlobalSdf, "Global SDF", "Camera rays traced against the global distance field clipmaps; hue per clipmap"),
        (Visualization::SdfCullGrid, "SDF Cull Grid", "Objects per froxel of the mesh SDF cull grid at the visible depth (heatmap, 0 to 32)"),
    ] {
        registry.register(mode, GROUP_SDF, label, description);
    }
    for (mode, label, description) in [
        (Visualization::CardPlacement, "Card Placement", "Surface cache cards containing the visible point, tinted by direction, with card outlines"),
        (Visualization::SurfaceCacheAlbedo, "Albedo", "Proxy scene (mesh SDF rays) shaded with the cached diffuse albedo"),
        (Visualization::SurfaceCacheNormal, "Normal", "Proxy scene shaded with the cached normal"),
        (Visualization::SurfaceCacheEmissive, "Emissive", "Proxy scene shaded with the cached emissive"),
        (Visualization::SurfaceCacheDepth, "Depth", "Cached depth along the card axis (heatmap)"),
        (Visualization::SurfaceCacheCoverage, "Coverage", "Yellow: object without cards; pink: cards present but no valid sample"),
        (Visualization::SurfaceCacheResolution, "Resolution", "Texel size of the dominant card, 8 (blue) to 128 (red)"),
        (Visualization::SurfaceCacheAtlas, "Atlas", "The physical albedo atlas with its 128-texel page grid"),
        (Visualization::SurfaceCacheDirect, "Direct Lighting", "Direct light cached on the surfaces (shadows traced against the distance fields)"),
        (Visualization::SurfaceCacheIndirect, "Indirect Lighting", "Radiosity cached on the surfaces: light bounced from other surfaces and the sky"),
        (Visualization::SurfaceCacheFinal, "Final Lighting", "What GI rays see: (direct + indirect) x albedo + emissive"),
    ] {
        registry.register(mode, GROUP_CACHE, label, description);
    }
    for (mode, label, description) in [
        (Visualization::IndirectDiffuse, "Indirect Diffuse", "Indirect irradiance from the final gather, before it is multiplied by the albedo"),
        (Visualization::ScreenProbes, "Screen Probes", "Screen probe positions (one per 16x16 pixels): green valid, red invalid"),
        (Visualization::ScreenProbeRadiance, "Screen Probe Radiance", "The 8x8 traced radiance of every screen probe, as an atlas"),
    ] {
        registry.register(mode, GROUP_GATHER, label, description);
    }
    for (mode, label, description) in [
        (Visualization::RadianceCache, "Radiance Cache", "Radiance cache probes as spheres showing their filtered radiance; the scene behind is tinted by clipmap"),
        (Visualization::RadianceCacheAtlas, "Radiance Cache Atlas", "The final probe atlas (18x18 texels per probe with border); never-traced probes are dark red"),
    ] {
        registry.register(mode, GROUP_RADIANCE_CACHE, label, description);
    }
    registry.register(
        Visualization::TranslucencyVolume,
        GROUP_PATINA,
        "Translucency Volume",
        "Froxel volume of indirect light for fog and translucency: average radiance of the froxel at the visible depth",
    );
    registry.register(
        Visualization::RtCompare,
        GROUP_HARDWARE_RT,
        "SDF / Hardware RT",
        "Indirect diffuse with the left half traced against the distance fields and the right half with hardware ray queries",
    );
    for (mode, label, description) in [
        (Visualization::Reflections, "Reflections", "Traced reflections (pixels below the max roughness), before the specular BRDF"),
        (Visualization::ReflectionRays, "Reflection Rays", "Green: pixels with traced reflection rays; blue: rough specular from the final gather; mix in between"),
    ] {
        registry.register(mode, GROUP_REFLECTIONS, label, description);
    }
    registry.register(
        Visualization::PatinaCompare,
        GROUP_PATINA,
        "Compare (left off, right on)",
        "Split screen: the left half without Patina's indirect light, the right half with it",
    );
    registry.register(
        Visualization::Scene,
        GROUP_PATINA,
        "Patina Scene",
        "The proxy scene as GI rays see it: mesh distance fields shaded with the surface cache final lighting",
    );
    app.add_systems(Update, update_labels);

    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app
        .init_resource::<SpecializedRenderPipelines<VisualizePipeline>>()
        .add_systems(
            RenderStartup,
            init_pipeline.after(super::sdf_gpu::init_sdf_gpu).after(super::radiance_cache::init_radiance_cache),
        )
        .add_systems(Render, prepare_pipelines.in_set(RenderSystems::Prepare))
        // Before the UI pass: the labels and the game interface stay above the visualizer.
        .add_systems(Core3d, patina_visualize.after(Core3dSystems::PostProcess).before(bevy::ui_render::ui_pass).before(upscaling));
}

pub(super) fn finish(_app: &mut App) {}

/// `OverviewTile` of the shader.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuOverviewTile {
    rect: [f32; 4],
    /// x: shader mode; y: 1 for the final image.
    mode: [u32; 4],
}

/// `VisualizeParams` of the shader.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct VisualizeParams {
    mode: u32,
    tile_count: u32,
    _pad: [u32; 2],
    tiles: [GpuOverviewTile; OVERVIEW_MAX_TILES],
}

impl VisualizeParams {
    fn new(mode: u32, overview_final: bool) -> Self {
        let mut params = Self { mode, tile_count: 0, _pad: [0; 2], tiles: [GpuOverviewTile::default(); OVERVIEW_MAX_TILES] };
        if mode == 0 {
            let layout = overview_layout(overview_final);
            params.tile_count = layout.len() as u32;
            for (gpu, (tile_mode, _, rect)) in params.tiles.iter_mut().zip(layout) {
                gpu.rect = rect.to_array();
                gpu.mode = match tile_mode.and_then(shader_mode) {
                    Some(index) => [index, 0, 0, 0],
                    None => [0, 1, 0, 0],
                };
            }
        }
        params
    }
}

#[derive(Resource)]
struct VisualizePipeline {
    layout: BindGroupLayoutDescriptor,
    sdf_layouts: [BindGroupLayoutDescriptor; 4],
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

impl SpecializedRenderPipeline for VisualizePipeline {
    type Key = TextureFormat;

    fn specialize(&self, format: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("patina_visualize".into()),
            layout: vec![
                self.layout.clone(),
                self.sdf_layouts[0].clone(),
                self.sdf_layouts[1].clone(),
                self.sdf_layouts[2].clone(),
                self.sdf_layouts[3].clone(),
            ],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        }
    }
}

fn init_pipeline(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    sdf: Res<SdfGpu>,
    fullscreen: Res<FullscreenShader>,
    radiance_cache: Res<RadianceCachePipelines>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "patina_visualize_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<ViewUniform>(true),
                texture_2d(TextureSampleType::Uint),
                texture_depth_2d(),
                texture_2d(TextureSampleType::Float { filterable: false }),
                uniform_buffer_sized(false, None),
                // Final gather: irradiance, probe radiance, probes.
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                storage_buffer_read_only_sized(false, None),
                texture_2d(TextureSampleType::Float { filterable: false }),
                // Volume for translucents and fog (F8).
                texture_3d(TextureSampleType::Float { filterable: false }),
            ),
        ),
    );
    commands.insert_resource(VisualizePipeline {
        layout,
        sdf_layouts: [
            sdf.scene_layout.clone(),
            sdf.global_layout.clone(),
            sdf.cull_layout.clone(),
            radiance_cache.lookup_layout.clone(),
        ],
        shader: load_embedded_asset!(asset_server.as_ref(), "shaders/visualize.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

#[derive(Component)]
struct VisualizePipelineId(CachedRenderPipelineId);

fn prepare_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<VisualizePipeline>>,
    pipeline: Option<Res<VisualizePipeline>>,
    active: Res<ActiveVisualization>,
    views: Query<(Entity, &ViewTarget, Has<Patina>), (With<DeferredPrepass>, Without<CardCaptureCamera>, Without<RenderInternal>)>,
) {
    let Some(pipeline) = pipeline else { return };
    for (entity, target, patina) in &views {
        // The G-buffer is visualized on every deferred camera; the rest only with Patina.
        let wanted = active.0.filter(|mode| shader_mode(*mode).is_some() && (patina || !needs_patina(*mode)));
        if wanted.is_none() {
            commands.entity(entity).remove::<VisualizePipelineId>();
            continue;
        }
        let id = pipelines.specialize(&pipeline_cache, &pipeline, target.main_texture_format());
        commands.entity(entity).insert(VisualizePipelineId(id));
    }
}

fn patina_visualize(
    view: ViewQuery<(
        &ViewTarget,
        &ViewPrepassTextures,
        &ViewUniformOffset,
        &VisualizePipelineId,
        Option<&SdfCullGrid>,
        Option<&GatherTextures>,
        Option<&RadianceCache>,
        Option<&TranslucencyVolume>,
    )>,
    pipeline: Option<Res<VisualizePipeline>>,
    radiance_cache: Option<ResMut<RadianceCachePipelines>>,
    mut dummies: Local<Option<VisualizeDummies>>,
    sdf: Res<SdfGpu>,
    pipeline_cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    active: Res<ActiveVisualization>,
    options: Option<Res<VisualizeOptions>>,
    mut ctx: RenderContext,
) {
    let (target, prepass, view_offset, pipeline_id, cull, gather, cache, volume) = view.into_inner();
    let Some(mut radiance_cache) = radiance_cache else { return };
    let (Some(scene), Some(global)) = (&sdf.scene_bind_group, &sdf.global_bind_group) else {
        return;
    };
    // Cameras without Patina (only the G-buffer modes): placeholders for the cull grid
    // and the gather, which the shader does not read in those modes.
    let device_for_dummies = ctx.render_device().clone();
    let dummies = dummies.get_or_insert_with(|| VisualizeDummies::new(&device_for_dummies, &pipeline_cache, &sdf));
    let cull_group = cull.map(|c| &c.bind_group).unwrap_or(&dummies.cull);
    let (irradiance, probe_radiance, probes, reflections) = match gather {
        Some(g) => (g.irradiance_view(), &g.probe_radiance.1, g.probe_buffer(), g.reflections_view()),
        None => (&dummies.texture, &dummies.texture, &dummies.buffer, &dummies.texture),
    };
    let (Some(pipeline), Some(mode)) = (pipeline, active.0.and_then(shader_mode)) else {
        return;
    };
    let Some(render_pipeline) = pipeline_cache.get_render_pipeline(pipeline_id.0) else {
        return;
    };
    let (Some(view_binding), Some(gbuffer), Some(depth)) =
        (view_uniforms.uniforms.binding(), prepass.deferred_view(), prepass.depth_only_view())
    else {
        return;
    };

    let device = ctx.render_device().clone();
    let lookup = match cache {
        Some(cache) => radiance_cache.lookup_bind_group(&device, &pipeline_cache, cache),
        None => radiance_cache.dummy_lookup(&device, &pipeline_cache).clone(),
    };
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("patina_visualize_params"),
        contents: bytemuck::bytes_of(&VisualizeParams::new(mode, options.as_ref().is_none_or(|o| o.overview_final))),
        usage: BufferUsages::UNIFORM,
    });
    let post_process = target.post_process_write();
    let bind_group = device.create_bind_group(
        "patina_visualize_bind_group",
        &pipeline_cache.get_bind_group_layout(&pipeline.layout),
        &BindGroupEntries::sequential((
            view_binding,
            gbuffer,
            depth,
            post_process.source,
            params.as_entire_binding(),
            irradiance,
            probe_radiance,
            probes.as_entire_binding(),
            reflections,
            volume.map(|v| v.ambient_view()).unwrap_or(&dummies.volume),
        )),
    );

    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("patina_visualize"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post_process.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations::default(),
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(0, &bind_group, &[view_offset.offset]);
    pass.set_bind_group(1, scene, &[]);
    pass.set_bind_group(2, global, &[]);
    pass.set_bind_group(3, cull_group, &[]);
    pass.set_bind_group(4, &lookup, &[]);
    pass.draw(0..3, 0..1);
}

/// The labels of the Patina modes: the name of the mode (the tiles of the
/// Overview) or, when Patina is off in the level, a notice that says so in
/// place of a picture that would only be the normal one.
fn update_labels(
    mut commands: Commands,
    active: Res<ActiveVisualization>,
    registry: Res<VisualizationRegistry>,
    labels: Query<(Entity, &VisualizeLabel)>,
    patina_cameras: Query<(), With<Patina>>,
    hardware: Res<HardwareRtStatus>,
    in_use: Res<HardwareRtInUse>,
    options: Res<VisualizeOptions>,
    mut shown: Local<Option<(Visualization, &'static str, bool, bool)>>,
) {
    let current = active.0.filter(|mode| shader_mode(*mode).is_some());
    // `rt_compare` says whether hardware ray tracing is missing or is preparing the meshes.
    let note = match current {
        Some(Visualization::RtCompare) if !hardware.supported => " (hardware RT not supported by this GPU)",
        Some(Visualization::RtCompare) if hardware.meshes == 0 => " (preparing ray tracing meshes)",
        Some(Visualization::RtCompare) if in_use.is_off() => " (hardware RT has not started: both halves use the distance fields)",
        _ => "",
    };
    let off = current.is_some_and(needs_patina) && patina_cameras.is_empty();
    let key = current.map(|mode| (mode, note, off, options.overview_final));
    if *shown == key {
        return;
    }
    *shown = key;
    let Some(mode) = current else {
        spawn_labels(&mut commands, GROUP_PATINA, &labels, None, &[], None);
        return;
    };
    let title = registry.modes().iter().find(|info| info.id == mode).map(|info| format!("{} / {}{note}", info.group, info.label));
    // The Overview: each label at the corner of its tile.
    let tiles: Vec<(&str, Vec2)> = if mode == Visualization::PatinaOverview {
        overview_layout(options.overview_final).into_iter().map(|(_, label, rect)| (label, rect.truncate().truncate())).collect()
    } else {
        Vec::new()
    };
    spawn_labels(&mut commands, GROUP_PATINA, &labels, title, &tiles, off.then_some(PATINA_OFF));
}

/// What the Patina modes show when no camera uses Patina.
pub(crate) const PATINA_OFF: &str =
    "Patina is off in this level: nothing to show here.\nTurn it on in Render Settings, Global Illumination: Patina.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_system_has_no_access_conflicts() {
        IntoSystem::into_system(update_labels).initialize(&mut World::new());
    }

    #[test]
    fn overview_tiles_fit_the_view_without_overlapping() {
        for show_final in [true, false] {
            let tiles = overview_layout(show_final);
            assert!(tiles.len() <= OVERVIEW_MAX_TILES);
            assert_eq!(tiles.iter().any(|(mode, _, _)| mode.is_none()), show_final);
            for (index, (mode, label, rect)) in tiles.iter().enumerate() {
                // Same scale on both axes: the tile keeps the aspect ratio of the view.
                assert_eq!(rect.z, rect.w, "{label}");
                assert!(rect.x >= 0.0 && rect.y >= 0.0 && rect.x + rect.z <= 1.0 + 1e-6 && rect.y + rect.w <= 1.0 + 1e-6, "{label}");
                assert!(mode.is_none_or(|mode| shader_mode(mode).is_some()), "{label}");
                for (_, other, b) in &tiles[index + 1..] {
                    let apart = rect.x + rect.z <= b.x + 1e-6 || b.x + b.z <= rect.x + 1e-6 || rect.y + rect.w <= b.y + 1e-6 || b.y + b.w <= rect.y + 1e-6;
                    assert!(apart, "{label} overlaps {other}");
                }
            }
        }
        // The final image sits in the middle.
        let (_, _, center) = overview_layout(true)[0];
        assert!((center.x + center.z / 2.0 - 0.5).abs() < 1e-6 && (center.y + center.w / 2.0 - 0.5).abs() < 1e-6);
    }

    #[test]
    fn overview_needs_patina_and_the_g_buffer_does_not() {

        assert!(needs_patina(Visualization::PatinaOverview));
        assert!(!needs_patina(Visualization::GBufferBaseColor));
    }
}
