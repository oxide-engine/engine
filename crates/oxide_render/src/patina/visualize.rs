//! I visualizer di Patina: una passata a schermo intero, dopo il post-processing
//! e prima dell'upscaling, che sostituisce l'immagine con il buffer scelto.
//!
//! Gira dopo il tonemapping, quindi scrive valori lineari già in [0, 1] (colori di
//! debug, non luce). Il nome del modo e delle tile della Overview li disegna
//! un'etichetta UI nel mondo principale.

use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::upscaling::upscaling;
use bevy::core_pipeline::{FullscreenShader, prepass::ViewPrepassTextures};
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{texture_3d, 
    storage_buffer_read_only_sized, texture_2d, texture_depth_2d, uniform_buffer,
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
use super::hardware_rt::HardwareRtStatus;
use super::translucency_volume::TranslucencyVolume;
use super::radiance_cache::{RadianceCache, RadianceCachePipelines};
use super::surface_cache::CardCaptureCamera;
use bevy::core_pipeline::prepass::DeferredPrepass;

/// Risorse vuote per le camere senza Patina.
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
        // Cull grid di una cella vuota: (1, 1, 1 slice, tile 64).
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
use crate::visualize::{ActiveVisualization, VisualizationRegistry};

const GROUP_GBUFFER: &str = "Patina / G-Buffer";
const GROUP_SDF: &str = "Patina / Distance Fields";
const GROUP_CACHE: &str = "Patina / Surface Cache";
const GROUP_GATHER: &str = "Patina / Final Gather";
const GROUP_RADIANCE_CACHE: &str = "Patina / Radiance Cache";
const GROUP_REFLECTIONS: &str = "Patina / Reflections";
const GROUP_HARDWARE_RT: &str = "Patina / Hardware RT";
const GROUP_PATINA: &str = "Patina";

/// I modi che questa passata sa disegnare e il loro indice nello shader.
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

/// I modi oltre il G-buffer leggono risorse che esistono solo per le camere Patina.
fn needs_patina(mode: Visualization) -> bool {
    shader_mode(mode).is_some_and(|index| index == 0 || index >= 7)
}

/// Le etichette delle tile della Overview, riga per riga (3 × 2).
const OVERVIEW_TILES: [&str; 6] = ["Final", "Indirect Diffuse", "Screen Probes", "Global SDF", "Card Placement", "Patina Scene"];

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
        // Prima del pass UI: le etichette e l'interfaccia del gioco restano sopra il visualizer.
        .add_systems(Core3d, patina_visualize.after(Core3dSystems::PostProcess).before(bevy::ui_render::ui_pass).before(upscaling));
}

pub(super) fn finish(_app: &mut App) {}

#[derive(Clone, Copy, ShaderType)]
struct VisualizeParams {
    mode: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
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
                uniform_buffer::<VisualizeParams>(false),
                // Final gather: irradianza, radianza dei probe, probe.
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                storage_buffer_read_only_sized(false, None),
                texture_2d(TextureSampleType::Float { filterable: false }),
                // Volume per traslucidi e nebbia (F8).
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
        // Il G-buffer si visualizza su ogni camera deferred; il resto solo con Patina.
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
    mut ctx: RenderContext,
) {
    let (target, prepass, view_offset, pipeline_id, cull, gather, cache, volume) = view.into_inner();
    let Some(mut radiance_cache) = radiance_cache else { return };
    let (Some(scene), Some(global)) = (&sdf.scene_bind_group, &sdf.global_bind_group) else {
        return;
    };
    // Camere senza Patina (solo i modi del G-buffer): segnaposti per il cull grid
    // e il gather, che lo shader non legge in quei modi.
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
        // `VisualizeParams`: quattro u32.
        contents: &[mode, 0u32, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(),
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

/// Etichetta in sovrimpressione con il nome del visualizer (e delle tile
/// della Overview).
#[derive(Component)]
struct VisualizeLabel;

fn update_labels(
    mut commands: Commands,
    active: Res<ActiveVisualization>,
    registry: Res<VisualizationRegistry>,
    labels: Query<Entity, With<VisualizeLabel>>,
    patina_cameras: Query<(), With<Patina>>,
    hardware: Res<HardwareRtStatus>,
    mut shown: Local<Option<(Visualization, &'static str)>>,
) {
    let current = active.0.filter(|mode| shader_mode(*mode).is_some());
    // `rt_compare` dice se il ray tracing hardware non c'è o sta preparando le mesh.
    let note = match current {
        Some(Visualization::RtCompare) if !hardware.supported => " (hardware RT not supported by this GPU)",
        Some(Visualization::RtCompare) if hardware.pending > 0 || hardware.meshes == 0 => " (preparing ray tracing meshes)",
        _ => "",
    };
    let key = current.map(|mode| (mode, note));
    if *shown == key {
        return;
    }
    *shown = key;
    for entity in &labels {
        commands.entity(entity).despawn();
    }
    let Some(mode) = current else { return };
    let label = |text: String, left: f32, top: f32| {
        (
            VisualizeLabel,
            Name::new("Patina Visualizer Label"),
            Text::new(text),
            TextFont { font_size: FontSize::Px(14.0), ..default() },
            TextColor(Color::WHITE),
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Percent(left),
                top: Val::Percent(top),
                margin: UiRect::all(Val::Px(6.0)),
                padding: UiRect::axes(Val::Px(4.0), Val::Px(1.0)),
                ..default()
            },
        )
    };
    if mode == Visualization::PatinaOverview {
        for (index, name) in OVERVIEW_TILES.iter().enumerate() {
            let (column, row) = (index % 3, index / 3);
            commands.spawn(label((*name).to_owned(), column as f32 * 100.0 / 3.0, row as f32 * 50.0));
        }
    } else if let Some(info) = registry.modes().iter().find(|info| info.id == mode) {
        // Solo caratteri ASCII: il font del gioco può non avere i simboli.
        let mut text = format!("{} / {}", info.group, info.label);
        if needs_patina(mode) && patina_cameras.is_empty() {
            text.push_str(" (needs Patina on the camera)");
        }
        text.push_str(note);
        commands.spawn(label(text, 0.0, 0.0));
    }
}
