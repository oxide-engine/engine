//! Lato render world delle particelle.
//!
//! - Estrazione: per ogni `ParticleEffect` visibile la definizione, la
//!   trasformazione, se emette, se va fatto ripartire e la texture.
//! - Preparazione: un buffer di particelle per emettitore (ricreato se cambia
//!   la capacità o si riparte), quante ne nascono in questo frame (spawn
//!   rate con accumulo, raffiche) e i parametri.
//! - Nella prima vista del frame una dispatch per emettitore simula tutte le
//!   particelle; poi, in ogni vista 3D, dopo la passata trasparente, un draw
//!   per emettitore (quad orientati alla camera) sopra la luce, con il test di
//!   profondità della scena (Bevy e Facet) e le soft particles dalla depth del
//!   prepass.

use bevy::render::diagnostic::RecordDiagnostics;
use bevy::camera::visibility::RenderLayers;
use bevy::asset::{AssetId, embedded_asset, load_embedded_asset};
use bevy::core_pipeline::core_3d::{CORE_3D_DEPTH_FORMAT, main_transparent_pass_3d};
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, storage_buffer_sized, texture_2d, texture_depth_2d, uniform_buffer,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::texture::{FallbackImage, GpuImage};
use bevy::render::view::{Msaa, ViewDepthStencilTexture, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Extract, Render, RenderApp, RenderStartup, RenderSystems};

use super::{EffectClock, EffectCounter, EffectDef, EmitterShape, ParticleBlend, ParticleEffect, RestartEffect};
use bevy::render::storage::{GpuShaderBuffer, ShaderBuffer};

/// Particelle al più per emettitore.
const MAX_CAPACITY: u32 = 1 << 20;
const PARTICLE_BYTES: u64 = 48;

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "particles.wesl");
    app.init_resource::<EffectTextures>()
        .add_systems(PostUpdate, load_textures)
        .add_systems(First, clear_restarts);
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<ExtractedEmitters>()
        .init_resource::<Emitters>()
        .add_systems(RenderStartup, init_pipelines)
        .add_systems(ExtractSchedule, extract_emitters)
        .add_systems(Render, prepare_emitters.in_set(RenderSystems::PrepareResources))
        .add_systems(Render, prepare_bind_groups.in_set(RenderSystems::PrepareBindGroups))
        .add_systems(Core3d, particles_pass.after(main_transparent_pass_3d).in_set(Core3dSystems::MainPass));
}

// ---------------------------------------------------------------------------
// Main world.

/// La texture di ogni effetto, caricata dal Content.
#[derive(Resource, Default)]
struct EffectTextures(HashMap<Entity, (String, Handle<Image>)>);

fn load_textures(effects: Query<(Entity, &ParticleEffect, Option<&super::EffectPicture>)>, assets: Res<AssetServer>, mut textures: ResMut<EffectTextures>) {
    let mut seen = Vec::new();
    for (entity, effect, picture) in &effects {
        let path = effect.definition.texture.trim();
        if path.is_empty() {
            continue;
        }
        seen.push(entity);
        if let Some(super::EffectPicture(handle)) = picture {
            if textures.0.get(&entity).is_none_or(|(_, current)| current != handle) {
                textures.0.insert(entity, (path.to_owned(), handle.clone()));
            }
            continue;
        }
        if textures.0.get(&entity).is_some_and(|(p, _)| p == path) {
            continue;
        }
        let handle = assets.load(crate::decals::content_texture_path(path));
        textures.0.insert(entity, (path.to_owned(), handle));
    }
    textures.0.retain(|entity, _| seen.contains(entity));
}

/// `RestartEffect` vale un frame: il render world lo ha già visto.
fn clear_restarts(mut commands: Commands, restarts: Query<Entity, With<RestartEffect>>) {
    for entity in &restarts {
        commands.entity(entity).remove::<RestartEffect>();
    }
}

// ---------------------------------------------------------------------------
// Estrazione.

struct ExtractedEmitter {
    entity: Entity,
    world_from_local: Mat4,
    def: EffectDef,
    playing: bool,
    restart: bool,
    texture: Option<AssetId<Image>>,
    layers: RenderLayers,
    clock: Option<EffectClock>,
    counter: Option<AssetId<ShaderBuffer>>,
}

#[derive(Resource, Default)]
struct ExtractedEmitters {
    emitters: Vec<ExtractedEmitter>,
    dt: f32,
    elapsed: f32,
}

#[allow(clippy::type_complexity)]
fn extract_emitters(
    effects: Extract<
        Query<(
            Entity,
            &ParticleEffect,
            &GlobalTransform,
            &InheritedVisibility,
            Has<RestartEffect>,
            (Option<&RenderLayers>, Option<&EffectClock>, Option<&EffectCounter>),
        )>,
    >,
    textures: Extract<Res<EffectTextures>>,
    time: Extract<Res<Time<Real>>>,
    mut extracted: ResMut<ExtractedEmitters>,
) {
    extracted.emitters.clear();
    // Tempo reale: le particelle si muovono anche con la simulazione in pausa
    // nell'editor, come l'anteprima dei Niagara di Unreal.
    extracted.dt = time.delta_secs().min(0.1);
    extracted.elapsed = time.elapsed_secs_wrapped();
    for (entity, effect, transform, visibility, restart, (layers, clock, counter)) in &effects {
        if !visibility.get() {
            continue;
        }
        extracted.emitters.push(ExtractedEmitter {
            entity,
            world_from_local: transform.to_matrix(),
            def: effect.definition.clone(),
            playing: effect.playing,
            restart,
            texture: textures.0.get(&entity).map(|(_, h)| h.id()),
            layers: layers.cloned().unwrap_or_default(),
            clock: clock.copied(),
            counter: counter.map(|counter| counter.0.id()),
        });
    }
}

// ---------------------------------------------------------------------------
// Emettitori in GPU.

/// `Params` in `particles.wesl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuEmitterParams {
    world_from_local: [[f32; 4]; 4],
    direction: [f32; 4],
    shape: [f32; 4],
    box_size: [f32; 4],
    gravity: [f32; 4],
    speed_life: [f32; 4],
    color_start: [f32; 4],
    color_mid: [f32; 4],
    color_end: [f32; 4],
    size: [f32; 4],
    spin_turb: [f32; 4],
    flipbook: [f32; 4],
    misc: [f32; 4],
    spawn: [u32; 4],
}

struct GpuEmitter {
    particles: Buffer,
    params: Buffer,
    capacity: u32,
    head: u32,
    accumulated: f32,
    burst_timer: f32,
    burst_due: bool,
    frame: u32,
    blend: ParticleBlend,
    texture: Option<AssetId<Image>>,
    compute_group: Option<BindGroup>,
    draw_group: Option<BindGroup>,
    /// Il bind group di disegno ha già la texture (non quella di ripiego).
    texture_bound: bool,
    /// Chi lo vede: le camere con un layer in comune.
    layers: RenderLayers,
    counter: Option<AssetId<ShaderBuffer>>,
}

#[derive(Resource, Default)]
struct Emitters {
    map: HashMap<Entity, GpuEmitter>,
    /// In ordine di estrazione (disegno stabile).
    order: Vec<Entity>,
    /// La simulazione di questo frame è già partita (nella prima vista).
    simulated: bool,
}

fn prepare_emitters(
    extracted: Res<ExtractedEmitters>,
    mut emitters: ResMut<Emitters>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let emitters = &mut *emitters;
    emitters.simulated = false;
    emitters.order.clear();
    for e in &extracted.emitters {
        let def = &e.def;
        let EffectClock { dt, elapsed } = e.clock.unwrap_or(EffectClock { dt: extracted.dt, elapsed: extracted.elapsed });
        let capacity = def.capacity.clamp(16, MAX_CAPACITY);
        let recreate = e.restart || emitters.map.get(&e.entity).is_none_or(|g| g.capacity != capacity);
        if recreate {
            // I buffer nuovi sono a zero: tutte le particelle morte.
            let particles = device.create_buffer(&BufferDescriptor {
                label: Some("particles"),
                size: capacity as u64 * PARTICLE_BYTES,
                usage: BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let params = device.create_buffer(&BufferDescriptor {
                label: Some("particle_params"),
                size: size_of::<GpuEmitterParams>() as u64,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            emitters.map.insert(
                e.entity,
                GpuEmitter {
                    particles,
                    params,
                    capacity,
                    head: 0,
                    accumulated: 0.0,
                    burst_timer: 0.0,
                    burst_due: true,
                    frame: 0,
                    blend: def.blend,
                    texture: None,
                    compute_group: None,
                    draw_group: None,
                    texture_bound: false,
                    layers: RenderLayers::default(),
                    counter: None,
                },
            );
        }
        let gpu = emitters.map.get_mut(&e.entity).expect("appena inserito");
        emitters.order.push(e.entity);
        gpu.layers = e.layers.clone();
        gpu.counter = e.counter;

        // Quante nascono: spawn rate con accumulo e raffiche.
        let mut count = 0u32;
        if e.playing {
            gpu.accumulated += def.spawn_rate.max(0.0) * dt;
            let whole = gpu.accumulated.floor();
            gpu.accumulated -= whole;
            count += whole as u32;
            if def.burst_count > 0 {
                gpu.burst_timer += dt;
                if gpu.burst_due || (def.burst_interval > 0.0 && gpu.burst_timer >= def.burst_interval) {
                    count += def.burst_count;
                    gpu.burst_timer = 0.0;
                    gpu.burst_due = false;
                }
            }
        }
        let count = count.min(capacity);
        let start = gpu.head;
        gpu.head = (gpu.head + count) % capacity;
        gpu.frame = gpu.frame.wrapping_add(1);
        if gpu.blend != def.blend || gpu.texture != e.texture {
            gpu.blend = def.blend;
            gpu.texture = e.texture;
            gpu.draw_group = None;
            gpu.texture_bound = false;
        }

        let linear = |c: Color| c.to_linear().to_f32_array();
        let shape = match def.shape {
            EmitterShape::Point => 0.0,
            EmitterShape::Sphere => 1.0,
            EmitterShape::Hemisphere => 2.0,
            EmitterShape::Cone => 3.0,
            EmitterShape::Box => 4.0,
        };
        let direction = def.direction.try_normalize().unwrap_or(Vec3::Y);
        let params = GpuEmitterParams {
            world_from_local: e.world_from_local.to_cols_array_2d(),
            direction: [direction.x, direction.y, direction.z, def.cone_angle.clamp(0.0, 180.0).to_radians()],
            shape: [shape, def.shape_radius.max(0.0), 0.0, 0.0],
            box_size: def.box_size.extend(0.0).to_array(),
            gravity: [def.gravity.x, def.gravity.y, def.gravity.z, def.drag.max(0.0)],
            speed_life: [def.speed.x, def.speed.y, def.lifetime.x.max(0.01), def.lifetime.y.max(def.lifetime.x).max(0.01)],
            color_start: linear(def.color_start),
            color_mid: linear(def.color_mid),
            color_end: linear(def.color_end),
            size: [def.size_start.max(0.0), def.size_end.max(0.0), def.size_random.clamp(0.0, 1.0), def.stretch.max(0.0)],
            spin_turb: [def.spin.x.to_radians(), def.spin.y.to_radians(), def.turbulence, def.color_mid_time],
            flipbook: [def.flipbook_columns.max(1) as f32, def.flipbook_rows.max(1) as f32, def.flipbook_fps, def.intensity.max(0.0)],
            misc: [def.soft_distance.max(0.0), e.texture.is_some() as u32 as f32, elapsed, dt],
            spawn: [start, count, capacity, gpu.frame.wrapping_mul(2654435761)],
        };
        queue.write_buffer(&gpu.params, 0, bytemuck::bytes_of(&params));
    }
    let order = emitters.order.clone();
    emitters.map.retain(|entity, _| order.contains(entity));
}

// ---------------------------------------------------------------------------
// Pipeline.

#[derive(Resource)]
struct ParticlePipelines {
    empty_layout: BindGroupLayoutDescriptor,
    view_layout: BindGroupLayoutDescriptor,
    compute_layout: BindGroupLayoutDescriptor,
    draw_layout: BindGroupLayoutDescriptor,
    simulate: CachedComputePipelineId,
    count_layout: BindGroupLayoutDescriptor,
    count: CachedComputePipelineId,
    draw: HashMap<(TextureFormat, u32, ParticleBlend), CachedRenderPipelineId>,
    shader: Handle<Shader>,
    /// Profondità finta per le viste senza prepass (soft particles spente).
    dummy_depth: TextureView,
    empty_group: Option<BindGroup>,
}

fn init_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
    device: Res<RenderDevice>,
) {
    let shader = load_embedded_asset!(asset_server.as_ref(), "particles.wesl");
    let stages = ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE;
    let empty_layout = BindGroupLayoutDescriptor::new("particle_empty_layout", &[]);
    let view_layout = BindGroupLayoutDescriptor::new(
        "particle_view_layout",
        &BindGroupLayoutEntries::with_indices(stages, ((0, uniform_buffer::<ViewUniform>(true)), (1, texture_depth_2d()))),
    );
    let compute_layout = BindGroupLayoutDescriptor::new(
        "particle_compute_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            ((0, uniform_buffer::<[[f32; 4]; 17]>(false)), (1, storage_buffer_sized(false, None))),
        ),
    );
    let draw_layout = BindGroupLayoutDescriptor::new(
        "particle_draw_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::VERTEX_FRAGMENT,
            (
                (0, uniform_buffer::<[[f32; 4]; 17]>(false)),
                (2, texture_2d(TextureSampleType::Float { filterable: true })),
                (3, sampler(SamplerBindingType::Filtering)),
                (4, storage_buffer_read_only_sized(false, None)),
            ),
        ),
    );
    let simulate = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("particle_simulate".into()),
        layout: vec![empty_layout.clone(), compute_layout.clone()],
        shader: shader.clone(),
        entry_point: Some("simulate".into()),
        ..default()
    });
    let count_layout = BindGroupLayoutDescriptor::new(
        "particle_count_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            ((1, storage_buffer_sized(false, None)), (5, storage_buffer_sized(false, None))),
        ),
    );
    let count = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("particle_count".into()),
        layout: vec![empty_layout.clone(), count_layout.clone()],
        shader: shader.clone(),
        entry_point: Some("count_alive".into()),
        ..default()
    });
    let dummy = device.create_texture(&TextureDescriptor {
        label: Some("particle_dummy_depth"),
        size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: CORE_3D_DEPTH_FORMAT,
        usage: TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    commands.insert_resource(ParticlePipelines {
        empty_layout,
        view_layout,
        compute_layout,
        draw_layout,
        simulate,
        count_layout,
        count,
        draw: HashMap::default(),
        shader,
        dummy_depth: dummy.create_view(&TextureViewDescriptor::default()),
        empty_group: None,
    });
}

impl ParticlePipelines {
    fn draw_pipeline(&mut self, cache: &PipelineCache, format: TextureFormat, samples: u32, blend: ParticleBlend) -> CachedRenderPipelineId {
        let (view_layout, draw_layout, shader) = (self.view_layout.clone(), self.draw_layout.clone(), self.shader.clone());
        *self.draw.entry((format, samples, blend)).or_insert_with(|| {
            let component = match blend {
                // Somma (alpha della destinazione invariata).
                ParticleBlend::Additive => BlendState {
                    color: BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                    alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                },
                ParticleBlend::Alpha => BlendState::PREMULTIPLIED_ALPHA_BLENDING,
            };
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("particle_draw".into()),
                layout: vec![view_layout, draw_layout],
                immediate_size: 8,
                vertex: VertexState { shader: shader.clone(), entry_point: Some("particle_vertex".into()), ..default() },
                fragment: Some(FragmentState {
                    shader,
                    entry_point: Some("particle_fragment".into()),
                    targets: vec![Some(ColorTargetState { format, blend: Some(component), write_mask: ColorWrites::ALL })],
                    ..default()
                }),
                depth_stencil: Some(DepthStencilState {
                    format: CORE_3D_DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::GreaterEqual),
                    stencil: StencilState::default(),
                    bias: DepthBiasState::default(),
                }),
                multisample: MultisampleState { count: samples, ..default() },
                ..default()
            })
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_bind_groups(
    pipelines: Option<ResMut<ParticlePipelines>>,
    pipeline_cache: Res<PipelineCache>,
    mut emitters: ResMut<Emitters>,
    views: Query<(&ViewTarget, Option<&Msaa>)>,
    images: Res<RenderAssets<GpuImage>>,
    fallback: Res<FallbackImage>,
    device: Res<RenderDevice>,
) {
    let Some(mut pipelines) = pipelines else { return };
    if emitters.map.is_empty() {
        return;
    }
    for (target, msaa) in &views {
        let samples = msaa.map_or(1, |m| m.samples());
        for blend in [ParticleBlend::Additive, ParticleBlend::Alpha] {
            pipelines.draw_pipeline(&pipeline_cache, target.main_texture_format(), samples, blend);
        }
    }
    if pipelines.empty_group.is_none() {
        pipelines.empty_group =
            Some(device.create_bind_group("particle_empty", &pipeline_cache.get_bind_group_layout(&pipelines.empty_layout), &[]));
    }
    let compute_layout = pipeline_cache.get_bind_group_layout(&pipelines.compute_layout);
    let draw_layout = pipeline_cache.get_bind_group_layout(&pipelines.draw_layout);
    for gpu in emitters.map.values_mut() {
        if gpu.compute_group.is_none() {
            gpu.compute_group = Some(device.create_bind_group(
                "particle_compute",
                &compute_layout,
                &BindGroupEntries::with_indices(((0, gpu.params.as_entire_binding()), (1, gpu.particles.as_entire_binding()))),
            ));
        }
        // La texture può arrivare dopo (caricamento): fino ad allora il bianco,
        // poi il bind group si rifà.
        let image = gpu.texture.and_then(|id| images.get(id));
        let late_texture = image.is_some() && !gpu.texture_bound;
        if gpu.draw_group.is_none() || late_texture {
            gpu.texture_bound = image.is_some();
            let (view, sampler) = match image {
                Some(image) => (&image.texture_view, &image.sampler),
                None => (&fallback.d2.texture_view, &fallback.d2.sampler),
            };
            gpu.draw_group = Some(device.create_bind_group(
                "particle_draw",
                &draw_layout,
                &BindGroupEntries::with_indices((
                    (0, gpu.params.as_entire_binding()),
                    (2, view),
                    (3, sampler),
                    (4, gpu.particles.as_entire_binding()),
                )),
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// Passata.

#[allow(clippy::too_many_arguments)]
fn particles_pass(
    view: ViewQuery<(
        &ExtractedCamera,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &ViewUniformOffset,
        Option<&ViewPrepassTextures>,
        Option<&Msaa>,
        Option<&RenderLayers>,
    )>,
    pipelines: Option<Res<ParticlePipelines>>,
    pipeline_cache: Res<PipelineCache>,
    mut emitters: ResMut<Emitters>,
    view_uniforms: Res<ViewUniforms>,
    counters: Res<RenderAssets<GpuShaderBuffer>>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (camera, target, depth, view_offset, prepass, msaa, layers) = view.into_inner();
    let Some(pipelines) = pipelines else { return };
    if emitters.order.is_empty() {
        return;
    }
    let Some(view_binding) = view_uniforms.uniforms.binding() else { return };
    let Some(empty_group) = pipelines.empty_group.as_ref() else { return };

    // Span del profiler (tempi GPU di simulazione e disegno).
    let ctx_diagnostics = ctx.diagnostic_recorder();
    // Simulazione: una volta per frame, nella prima vista.
    if !emitters.simulated
        && let Some(simulate) = pipeline_cache.get_compute_pipeline(pipelines.simulate)
    {
        emitters.simulated = true;
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("particles_simulate"), timestamp_writes: None });
        let diagnostics = ctx_diagnostics.as_deref();
        let span = diagnostics.pass_span(&mut pass, "vfx_simulate");
        pass.set_pipeline(simulate);
        pass.set_bind_group(0, empty_group, &[]);
        for entity in &emitters.order {
            let Some(gpu) = emitters.map.get(entity) else { continue };
            let Some(group) = gpu.compute_group.as_ref() else { continue };
            pass.set_bind_group(1, group, &[]);
            pass.dispatch_workgroups(gpu.capacity.div_ceil(64), 1, 1);
        }
        span.end(&mut pass);
        drop(pass);
        count_alive(&mut ctx, &pipelines, &pipeline_cache, &emitters, &counters, &device);
    }

    // Una vista disegna solo gli effetti dei suoi layer: le anteprime degli
    // asset ne hanno di loro.
    let layers = layers.cloned().unwrap_or_default();
    if !emitters.map.values().any(|gpu| gpu.layers.intersects(&layers)) {
        return;
    }
    let samples = msaa.map_or(1, |m| m.samples());
    // Soft particles dalla depth del prepass (non multicampionata).
    let prepass_depth = prepass.and_then(|p| p.depth.as_ref()).filter(|_| samples == 1);
    let soft = prepass_depth.is_some() as u32;
    let depth_view = prepass_depth.map_or(&pipelines.dummy_depth, |d| &d.texture.default_view);
    let view_group = device.create_bind_group(
        "particle_view",
        &pipeline_cache.get_bind_group_layout(&pipelines.view_layout),
        &BindGroupEntries::with_indices(((0, view_binding), (1, depth_view))),
    );
    let format = target.main_texture_format();
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("particles"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let diagnostics = ctx_diagnostics.as_deref();
    let span = diagnostics.pass_span(&mut pass, "vfx_draw");
    if let Some(viewport) = camera.viewport.as_ref() {
        pass.set_camera_viewport(viewport);
    }
    pass.set_bind_group(0, &view_group, &[view_offset.offset]);
    for entity in &emitters.order {
        let Some(gpu) = emitters.map.get(entity).filter(|gpu| gpu.layers.intersects(&layers)) else { continue };
        let Some(group) = gpu.draw_group.as_ref() else { continue };
        let Some(id) = pipelines.draw.get(&(format, samples, gpu.blend)) else { continue };
        let Some(pipeline) = pipeline_cache.get_render_pipeline(*id) else { continue };
        pass.set_render_pipeline(pipeline);
        pass.set_immediates(0, bytemuck::bytes_of(&[soft, 0u32]));
        pass.set_bind_group(1, group, &[]);
        pass.draw(0..6, 0..gpu.capacity);
    }
    span.end(&mut pass);
}

/// Conta le particelle vive degli effetti che lo chiedono ([`EffectCounter`]).
fn count_alive(
    ctx: &mut RenderContext,
    pipelines: &ParticlePipelines,
    cache: &PipelineCache,
    emitters: &Emitters,
    counters: &RenderAssets<GpuShaderBuffer>,
    device: &RenderDevice,
) {
    let (Some(count), Some(empty_group)) = (cache.get_compute_pipeline(pipelines.count), pipelines.empty_group.as_ref()) else { return };
    for gpu in emitters.map.values() {
        let Some(counter) = gpu.counter.and_then(|id| counters.get(id)) else { continue };
        let group = device.create_bind_group(
            "particle_count",
            &cache.get_bind_group_layout(&pipelines.count_layout),
            &BindGroupEntries::with_indices(((1, gpu.particles.as_entire_binding()), (5, counter.buffer.as_entire_binding()))),
        );
        let encoder = ctx.command_encoder();
        encoder.clear_buffer(&counter.buffer, 0, None);
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("particles_count"), timestamp_writes: None });
        pass.set_pipeline(count);
        pass.set_bind_group(0, empty_group, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.dispatch_workgroups(gpu.capacity.div_ceil(64), 1, 1);
    }
}
