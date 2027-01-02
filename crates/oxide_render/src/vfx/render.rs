//! Render world of the particles.
//!
//! - Extraction: for every visible `ParticleEffect` its definition (with the
//!   Live values), transform, generated shader, textures, vector field and
//!   mesh surface.
//! - Preparation: a buffer of particles per emitter (made again when the
//!   capacity changes or the effect restarts), how many are born this frame
//!   (rates with accumulation, bursts) and the uniform: a header and the
//!   values of the modules (`codegen::pack`).
//! - Pipelines per stack: when the stack changes the new shader compiles
//!   while the old one keeps playing with the old values.
//! - Once per frame the emitter is simulated (after the transparent pass) in
//!   one of the 3D views that see it, with that view's depth for the
//!   collisions: the biggest one with a depth prepass and no MSAA (the
//!   viewport, not a probe bake or a small output), else the first one; then
//!   every view that sees it draws each of its renderers
//!   (sprites, ribbons) with the depth test of the scene (Bevy and Facet) and
//!   soft particles from the depth of the prepass.
//! - An emitter with an `Alpha` renderer is sorted back to front in every view
//!   that draws it (`sort.wesl`, a counting sort on the GPU) and drawn with an
//!   indirect draw of its living particles; emitters are drawn far to near.
//! - A lit renderer draws with Bevy's mesh view bind group in group 0 (lights,
//!   shadow maps, clusters), so it takes the view's lights like a surface.

use bevy::asset::{AssetId, embedded_asset, load_embedded_asset};
use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::core_3d::{CORE_3D_DEPTH_FORMAT, main_transparent_pass_3d};
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass, ViewPrepassTextures};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::light::GlobalAmbientLight;
use bevy::pbr::{MeshPipelineSystems, MeshPipelineViewLayoutKey, MeshPipelineViewLayouts, MeshViewBindGroup, ViewKeyCache};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, storage_buffer_sized, texture_2d, texture_3d, texture_depth_2d, uniform_buffer,
    uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::storage::{GpuShaderBuffer, ShaderBuffer};
use bevy::render::texture::{FallbackImage, GpuImage};
use bevy::render::view::{ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Extract, Render, RenderApp, RenderStartup, RenderSystems};

use super::sources::{EffectFields, EffectTextures, MeshSurfaces, VectorField};
use super::{EffectClock, EffectCounter, EffectDef, EffectShaders, ParticleBlend, ParticleEffect, ParticleOverrides, RestartEffect};
use crate::effect_model::MAX_CAPACITY;
use crate::effect_model::codegen::{self, Renderer, StackKey};
use crate::patina::Patina;

const PARTICLE_BYTES: u64 = 48;
/// Keys of the depth sort (`KEYS` in `sort.wesl`).
const SORT_KEYS: u64 = 4096;

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "count.wesl");
    embedded_asset!(app, "sort.wesl");
    app.add_systems(First, clear_restarts);
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<ExtractedEmitters>()
        .init_resource::<Emitters>()
        .add_systems(RenderStartup, init_pipelines.after(MeshPipelineSystems))
        .add_systems(ExtractSchedule, extract_emitters)
        .add_systems(Render, prepare_emitters.in_set(RenderSystems::PrepareResources))
        .add_systems(Render, prepare_bind_groups.in_set(RenderSystems::PrepareBindGroups))
        .add_systems(Core3d, particles_pass.after(main_transparent_pass_3d).after(crate::shader_complexity::CostCopy).in_set(crate::fsr::Picture::SeeThrough).in_set(Core3dSystems::MainPass));
}

/// `RestartEffect` lasts one frame: the render world has seen it.
fn clear_restarts(mut commands: Commands, restarts: Query<Entity, With<RestartEffect>>) {
    for entity in &restarts {
        commands.entity(entity).remove::<RestartEffect>();
    }
}

// ---------------------------------------------------------------------------
// Extraction.

struct ExtractedEmitter {
    entity: Entity,
    world_from_local: Mat4,
    def: EffectDef,
    shader: Handle<Shader>,
    playing: bool,
    restart: bool,
    /// One per renderer.
    textures: Vec<Option<AssetId<Image>>>,
    /// Texture and box of the vector field.
    field: Option<(AssetId<Image>, Vec3, Vec3)>,
    /// Triangles of the mesh surface and how many.
    mesh: Option<(AssetId<ShaderBuffer>, u32)>,
    layers: RenderLayers,
    clock: Option<EffectClock>,
    counter: Option<AssetId<ShaderBuffer>>,
}

#[derive(Resource, Default)]
struct ExtractedEmitters {
    emitters: Vec<ExtractedEmitter>,
    dt: f32,
    elapsed: f32,
    /// The light of the sky (`GlobalAmbientLight`), for lit particles in the
    /// views of Patina, where Bevy's ambient is off.
    sky: Vec4,
    /// The weather's wind of this moment (m/s) and the gust factor in `w`.
    wind: Vec4,
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn extract_emitters(
    effects: Extract<
        Query<(
            Entity,
            &ParticleEffect,
            &GlobalTransform,
            &InheritedVisibility,
            Has<RestartEffect>,
            (Option<&ParticleOverrides>, Option<&RenderLayers>, Option<&EffectClock>, Option<&EffectCounter>),
        )>,
    >,
    shaders: Extract<Res<EffectShaders>>,
    textures: Extract<Res<EffectTextures>>,
    fields: Extract<Res<EffectFields>>,
    field_assets: Extract<Res<Assets<VectorField>>>,
    surfaces: Extract<Res<MeshSurfaces>>,
    time: Extract<Res<Time<Real>>>,
    ambient: Extract<Option<Res<GlobalAmbientLight>>>,
    weather: Extract<Option<Res<crate::weather::ViewWeather>>>,
    mut extracted: ResMut<ExtractedEmitters>,
) {
    extracted.emitters.clear();
    extracted.wind = weather.as_deref().map_or(Vec4::ZERO, |w| Vec4::new(w.wind_now[0], w.wind_now[1], 0.0, w.gust));
    extracted.sky = ambient.as_deref().map_or(Vec4::ZERO, |a| {
        let c = a.color.to_linear();
        Vec4::new(c.red, c.green, c.blue, 0.0) * a.brightness
    });
    // Real time: particles move even with the simulation paused in the editor.
    extracted.dt = time.delta_secs().min(0.1);
    extracted.elapsed = time.elapsed_secs_wrapped();
    for (entity, effect, transform, visibility, restart, (overrides, layers, clock, counter)) in &effects {
        if !visibility.get() {
            continue;
        }
        let Some(shader) = shaders.by_entity.get(&entity) else { continue };
        let field = fields
            .0
            .get(&entity)
            .and_then(|(_, handle)| field_assets.get(handle))
            .map(|field| (field.texture.id(), field.min, field.max));
        let mesh = surfaces.0.get(&entity).and_then(|s| Some((s.buffer.as_ref()?.id(), s.triangles)));
        extracted.emitters.push(ExtractedEmitter {
            entity,
            world_from_local: transform.to_matrix(),
            def: shader.definition(effect, overrides),
            shader: shader.handle.clone(),
            playing: effect.playing,
            restart,
            textures: textures.0.get(&entity).map_or_else(Vec::new, |slots| {
                slots.iter().map(|slot| slot.as_ref().map(|(_, handle)| handle.id())).collect()
            }),
            field,
            mesh,
            layers: layers.cloned().unwrap_or_default(),
            clock: clock.copied(),
            counter: counter.map(|counter| counter.0.id()),
        });
    }
}

// ---------------------------------------------------------------------------
// Emitters on the GPU.

/// `Emitter` in the generated shaders, before `modules`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct EmitterHeader {
    world_from_local: [[f32; 4]; 4],
    local_from_world: [[f32; 4]; 4],
    clock: [f32; 4],
    field_min: [f32; 4],
    field_max: [f32; 4],
    spawn: [u32; 4],
    wind: [f32; 4],
}

const _: () = assert!(size_of::<EmitterHeader>() == codegen::HEADER_BYTES);

/// A stack with its shader: what is playing, or what is compiling.
struct Stack {
    key: StackKey,
    shader: Handle<Shader>,
    /// The last definition with this stack (its values fill the uniform).
    def: EffectDef,
    renderers: Vec<Renderer>,
    simulate: CachedComputePipelineId,
}

/// The back-to-front order of an emitter, made again in every view.
struct SortBuffers {
    keys: Buffer,
    order: Buffer,
    /// The indirect draw (`sort.wesl`).
    args: Buffer,
    group: Option<BindGroup>,
}

struct GpuEmitter {
    particles: Buffer,
    params: Buffer,
    capacity: u32,
    head: u32,
    accumulated: f32,
    /// Per burst: time since it fired (`None`: not fired yet).
    bursts: Vec<Option<f32>>,
    frame: u32,
    stack: Stack,
    /// A new stack whose shader is not ready yet.
    pending: Option<Stack>,
    textures: Vec<Option<AssetId<Image>>>,
    field: Option<AssetId<Image>>,
    mesh: Option<AssetId<ShaderBuffer>>,
    compute_group: Option<BindGroup>,
    /// What the compute group holds: the field and the mesh (or the stand-ins).
    compute_bound: (Option<AssetId<Image>>, Option<AssetId<ShaderBuffer>>),
    /// Per renderer, with the texture it holds (`None`: the white stand-in).
    draw_groups: Vec<(BindGroup, Option<AssetId<Image>>)>,
    /// With an `Alpha` renderer: sorted back to front in every view.
    sort: Option<SortBuffers>,
    /// Where the effect is (emitters are drawn far to near).
    origin: Vec3,
    /// Who sees it: the cameras with a layer in common.
    layers: RenderLayers,
    counter: Option<AssetId<ShaderBuffer>>,
}

#[derive(Resource, Default)]
struct Emitters {
    map: HashMap<Entity, GpuEmitter>,
    /// In the order of extraction (stable drawing).
    order: Vec<Entity>,
    /// Simulated in this frame already (by the view chosen for them).
    simulated: HashSet<Entity>,
    /// The view that simulates each emitter this frame, when one can give it
    /// collisions (missing: the first view that sees it).
    simulate_in: HashMap<Entity, Entity>,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn prepare_emitters(
    extracted: Res<ExtractedEmitters>,
    mut emitters: ResMut<Emitters>,
    views: Query<(Entity, &ExtractedCamera, Option<&RenderLayers>, Option<&Msaa>), (With<ExtractedView>, Or<(With<DepthPrepass>, With<DeferredPrepass>)>)>,
    pipelines: Option<ResMut<ParticlePipelines>>,
    pipeline_cache: Res<PipelineCache>,
    images: Res<RenderAssets<GpuImage>>,
    buffers: Res<RenderAssets<GpuShaderBuffer>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let Some(mut pipelines) = pipelines else { return };
    let emitters = &mut *emitters;
    emitters.simulated.clear();
    emitters.order.clear();
    emitters.simulate_in.clear();
    // Views whose depth collisions can read, biggest first.
    let mut depth_views: Vec<(Entity, RenderLayers, u32)> = views
        .iter()
        .filter(|(.., msaa)| msaa.is_none_or(|m| m.samples() == 1))
        .map(|(entity, camera, layers, _)| {
            let size = camera.physical_viewport_size.unwrap_or_default();
            (entity, layers.cloned().unwrap_or_default(), size.x * size.y)
        })
        .collect();
    depth_views.sort_by_key(|(entity, _, area)| (std::cmp::Reverse(*area), *entity));
    for e in &extracted.emitters {
        let def = &e.def;
        let EffectClock { dt, elapsed } = e.clock.unwrap_or(EffectClock { dt: extracted.dt, elapsed: extracted.elapsed });
        let capacity = def.capacity.clamp(16, MAX_CAPACITY);
        let key = StackKey::of(def);
        let recreate = e.restart || emitters.map.get(&e.entity).is_none_or(|g| g.capacity != capacity);
        if recreate {
            // New buffers are zero: every particle dead.
            let particles = device.create_buffer(&BufferDescriptor {
                label: Some("particles"),
                size: capacity as u64 * PARTICLE_BYTES,
                usage: BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            // The stack that was playing goes on (no wait for a shader).
            let (stack, pending) = match emitters.map.remove(&e.entity) {
                Some(old) => (old.stack, old.pending),
                None => (pipelines.stack(&pipeline_cache, key.clone(), e.shader.clone(), def), None),
            };
            emitters.map.insert(
                e.entity,
                GpuEmitter {
                    particles,
                    params: params_buffer(&device, &stack.def),
                    capacity,
                    head: 0,
                    accumulated: 0.0,
                    bursts: Vec::new(),
                    frame: 0,
                    stack,
                    pending,
                    textures: Vec::new(),
                    field: None,
                    mesh: None,
                    compute_group: None,
                    compute_bound: (None, None),
                    draw_groups: Vec::new(),
                    sort: None,
                    origin: Vec3::ZERO,
                    layers: RenderLayers::default(),
                    counter: None,
                },
            );
        }
        let gpu = emitters.map.get_mut(&e.entity).expect("just inserted");
        emitters.order.push(e.entity);
        if let Some((view, ..)) = depth_views.iter().find(|(_, layers, _)| layers.intersects(&e.layers)) {
            emitters.simulate_in.insert(e.entity, *view);
        }
        gpu.layers = e.layers.clone();
        gpu.counter = e.counter;

        // The stack: the same one takes the new values; another one compiles
        // while this one plays on.
        if gpu.stack.key == key {
            gpu.stack.def = def.clone();
            // Blend and textures are values: the same stack, other renderers.
            gpu.stack.renderers = codegen::renderers(def);
            gpu.pending = None;
        } else if let Some(pending) = gpu.pending.as_mut().filter(|p| p.key == key) {
            pending.def = def.clone();
            pending.renderers = codegen::renderers(def);
        } else {
            gpu.pending = Some(pipelines.stack(&pipeline_cache, key, e.shader.clone(), def));
        }
        if gpu.pending.as_ref().is_some_and(|p| pipeline_cache.get_compute_pipeline(p.simulate).is_some()) {
            gpu.stack = gpu.pending.take().expect("checked");
            gpu.draw_groups.clear();
            gpu.compute_group = None;
        }
        let size = (codegen::HEADER_BYTES + codegen::slot_count(&gpu.stack.def) * 16) as u64;
        if gpu.params.size() != size {
            gpu.params = params_buffer(&device, &gpu.stack.def);
            gpu.draw_groups.clear();
            gpu.compute_group = None;
        }
        // Alpha particles are sorted: the buffers of the order, or none.
        let sorted = gpu.stack.renderers.iter().any(|r| r.blend == ParticleBlend::Alpha);
        if sorted != gpu.sort.is_some() {
            gpu.sort = sorted.then(|| sort_buffers(&device, &queue, capacity));
            gpu.draw_groups.clear();
        }
        gpu.origin = e.world_from_local.w_axis.truncate();
        // The textures follow the renderers of the stack that plays.
        let renderers = gpu.stack.renderers.len();
        gpu.textures = if e.textures.len() == renderers { e.textures.clone() } else { vec![None; renderers] };
        gpu.field = e.field.map(|(id, ..)| id).filter(|id| images.get(*id).is_some());
        gpu.mesh = e.mesh.map(|(id, _)| id).filter(|id| buffers.get(*id).is_some());

        // How many are born: rates with accumulation, and bursts.
        let mut count = 0u32;
        let bursts = def.bursts();
        gpu.bursts.resize(bursts.len(), None);
        if e.playing {
            gpu.accumulated += def.spawn_rate() * dt;
            let whole = gpu.accumulated.floor();
            gpu.accumulated -= whole;
            count += whole as u32;
            for ((burst, interval), timer) in bursts.iter().zip(&mut gpu.bursts) {
                let fire = match timer {
                    None => true,
                    Some(t) => {
                        *t += dt;
                        *interval > 0.0 && *t >= *interval
                    }
                };
                if fire {
                    count = count.saturating_add(*burst);
                    *timer = Some(0.0);
                }
            }
        }
        let count = count.min(capacity);
        let start = gpu.head;
        gpu.head = (gpu.head + count) % capacity;
        gpu.frame = gpu.frame.wrapping_add(1);

        let (field_min, field_max) = match e.field.filter(|_| gpu.field.is_some()) {
            Some((_, min, max)) => (min.extend(0.0), max.extend(1.0)),
            None => (Vec4::ZERO, Vec4::ZERO),
        };
        let triangles = e.mesh.filter(|_| gpu.mesh.is_some()).map_or(0, |(_, n)| n);
        let header = EmitterHeader {
            world_from_local: e.world_from_local.to_cols_array_2d(),
            local_from_world: e.world_from_local.inverse().to_cols_array_2d(),
            clock: [elapsed, dt, 0.0, triangles as f32],
            field_min: field_min.to_array(),
            field_max: field_max.to_array(),
            spawn: [start, count, capacity, gpu.frame.wrapping_mul(2654435761)],
            wind: extracted.wind.to_array(),
        };
        let mut bytes = bytemuck::bytes_of(&header).to_vec();
        bytes.extend_from_slice(bytemuck::cast_slice(&codegen::pack(&gpu.stack.def)));
        queue.write_buffer(&gpu.params, 0, &bytes);
    }
    let order = emitters.order.clone();
    emitters.map.retain(|entity, _| order.contains(entity));
}

fn sort_buffers(device: &RenderDevice, queue: &RenderQueue, capacity: u32) -> SortBuffers {
    let storage = |label, size: u64, extra: BufferUsages| {
        device.create_buffer(&BufferDescriptor { label: Some(label), size, usage: BufferUsages::STORAGE | extra, mapped_at_creation: false })
    };
    let args = storage("particle_sort_args", 16, BufferUsages::INDIRECT | BufferUsages::COPY_DST);
    // Six vertices per instance; the instances are written by the sort.
    queue.write_buffer(&args, 0, bytemuck::cast_slice(&[6u32, 0, 0, 0]));
    SortBuffers {
        keys: storage("particle_sort_keys", capacity as u64 * 4, BufferUsages::empty()),
        order: storage("particle_sort_order", capacity as u64 * 4, BufferUsages::empty()),
        args,
        group: None,
    }
}

fn params_buffer(device: &RenderDevice, def: &EffectDef) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("particle_emitter"),
        size: (codegen::HEADER_BYTES + codegen::slot_count(def) * 16) as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

// ---------------------------------------------------------------------------
// Pipelines.

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DrawKey {
    shader: AssetId<Shader>,
    renderer: usize,
    format: TextureFormat,
    samples: u32,
    blend: ParticleBlend,
    /// Lit renderers use the mesh view bind group of the view, whose layout
    /// depends on the view.
    lit: Option<MeshPipelineViewLayoutKey>,
}

/// The passes of the depth sort (`sort.wesl`).
struct SortPipelines {
    clear: CachedComputePipelineId,
    keys: CachedComputePipelineId,
    scan: CachedComputePipelineId,
    scatter: CachedComputePipelineId,
}

#[derive(Resource)]
struct ParticlePipelines {
    /// Group 0: the view (simulation, unlit drawing, sorting).
    view_layout: BindGroupLayoutDescriptor,
    compute_layout: BindGroupLayoutDescriptor,
    draw_layout: BindGroupLayoutDescriptor,
    /// Group 2: the depth of the scene.
    depth_layout: BindGroupLayoutDescriptor,
    sort_layout: BindGroupLayoutDescriptor,
    sort: SortPipelines,
    /// `OXIDE_VFX_SORT=0` draws Alpha particles in buffer order, to compare.
    sort_enabled: bool,
    /// Shared by the sorts, one emitter after the other.
    histogram: Buffer,
    /// `order` of the emitters that are not sorted.
    dummy_order: Buffer,
    mesh_view_layouts: MeshPipelineViewLayouts,
    count_layout: BindGroupLayoutDescriptor,
    count: CachedComputePipelineId,
    simulate: HashMap<AssetId<Shader>, CachedComputePipelineId>,
    draw: HashMap<DrawKey, CachedRenderPipelineId>,
    /// Depth for views without a prepass: 0, infinitely far (no soft fade,
    /// no collisions).
    dummy_depth: TextureView,
    /// The precipitation map when the weather has none: empty.
    dummy_precip: (TextureView, Buffer),
    /// Triangles for effects without a mesh surface.
    dummy_mesh: Buffer,
}

fn init_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
    device: Res<RenderDevice>,
    mesh_view_layouts: Res<MeshPipelineViewLayouts>,
) {
    let count_shader = load_embedded_asset!(asset_server.as_ref(), "count.wesl");
    let sort_shader: Handle<Shader> = load_embedded_asset!(asset_server.as_ref(), "sort.wesl");
    let view_layout = BindGroupLayoutDescriptor::new(
        "particle_view_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE,
            ((0, uniform_buffer::<ViewUniform>(true)),),
        ),
    );
    let depth_layout = BindGroupLayoutDescriptor::new(
        "particle_depth_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE,
            (
                (0, texture_depth_2d()),
                (1, texture_2d(TextureSampleType::Float { filterable: false })),
                (2, uniform_buffer_sized(false, None)),
            ),
        ),
    );
    let sort_layout = BindGroupLayoutDescriptor::new(
        "particle_sort_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                storage_buffer_read_only_sized(false, None),
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
            ),
        ),
    );
    let sort_pass = |entry: &'static str| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("particle_sort_{entry}").into()),
            layout: vec![view_layout.clone(), sort_layout.clone()],
            shader: sort_shader.clone(),
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let sort = SortPipelines { clear: sort_pass("clear"), keys: sort_pass("keys_of"), scan: sort_pass("scan"), scatter: sort_pass("scatter") };
    let compute_layout = BindGroupLayoutDescriptor::new(
        "particle_compute_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            (
                (0, uniform_buffer_sized(false, None)),
                (1, storage_buffer_sized(false, None)),
                (6, texture_3d(TextureSampleType::Float { filterable: true })),
                (7, sampler(SamplerBindingType::Filtering)),
                (8, storage_buffer_read_only_sized(false, None)),
            ),
        ),
    );
    let draw_layout = BindGroupLayoutDescriptor::new(
        "particle_draw_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::VERTEX_FRAGMENT,
            (
                (0, uniform_buffer_sized(false, None)),
                (2, texture_2d(TextureSampleType::Float { filterable: true })),
                (3, sampler(SamplerBindingType::Filtering)),
                (4, storage_buffer_read_only_sized(false, None)),
                (5, storage_buffer_read_only_sized(false, None)),
            ),
        ),
    );
    let count_layout = BindGroupLayoutDescriptor::new(
        "particle_count_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (storage_buffer_read_only_sized(false, None), storage_buffer_sized(false, None)),
        ),
    );
    let count = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("particle_count".into()),
        layout: vec![count_layout.clone()],
        shader: count_shader,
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
    let dummy_mesh = device.create_buffer(&BufferDescriptor {
        label: Some("particle_dummy_mesh"),
        size: 48,
        usage: BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    let histogram = device.create_buffer(&BufferDescriptor {
        label: Some("particle_sort_histogram"),
        size: SORT_KEYS * 4,
        usage: BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    let dummy_order = device.create_buffer(&BufferDescriptor {
        label: Some("particle_dummy_order"),
        size: 16,
        usage: BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    commands.insert_resource(ParticlePipelines {
        view_layout,
        compute_layout,
        draw_layout,
        depth_layout,
        sort_layout,
        sort,
        sort_enabled: std::env::var("OXIDE_VFX_SORT").map_or(true, |v| v.trim() != "0"),
        histogram,
        dummy_order,
        mesh_view_layouts: mesh_view_layouts.clone(),
        count_layout,
        count,
        simulate: HashMap::default(),
        draw: HashMap::default(),
        dummy_depth: dummy.create_view(&TextureViewDescriptor::default()),
        dummy_precip: crate::weather::depth_map::empty_map(&device),
        dummy_mesh,
    });
}

impl ParticlePipelines {
    fn stack(&mut self, cache: &PipelineCache, key: StackKey, shader: Handle<Shader>, def: &EffectDef) -> Stack {
        let layout = vec![self.view_layout.clone(), self.compute_layout.clone(), self.depth_layout.clone()];
        let simulate = *self.simulate.entry(shader.id()).or_insert_with(|| {
            cache.queue_compute_pipeline(ComputePipelineDescriptor {
                label: Some("particle_simulate".into()),
                layout,
                shader: shader.clone(),
                entry_point: Some("simulate".into()),
                ..default()
            })
        });
        Stack { key, shader, def: def.clone(), renderers: codegen::renderers(def), simulate }
    }

    fn draw_pipeline(&mut self, cache: &PipelineCache, shader: &Handle<Shader>, key: DrawKey) -> CachedRenderPipelineId {
        let view_layout = match key.lit {
            Some(view_key) if !self.draw.contains_key(&key) => self.mesh_view_layouts.get_view_layout(view_key).main_layout,
            _ => self.view_layout.clone(),
        };
        let (draw_layout, depth_layout) = (self.draw_layout.clone(), self.depth_layout.clone());
        *self.draw.entry(key).or_insert_with(|| {
            // As the height fog: hardware 2×2 filtering of the sun's shadow map.
            let shader_defs: Vec<bevy::shader::ShaderDefVal> =
                if key.lit.is_some() { vec!["SHADOW_FILTER_METHOD_HARDWARE_2X2".into()] } else { Vec::new() };
            let component = match key.blend {
                // A sum (the alpha of the target stays).
                ParticleBlend::Additive => BlendState {
                    color: BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                    alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                },
                ParticleBlend::Alpha => BlendState::PREMULTIPLIED_ALPHA_BLENDING,
            };
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("particle_draw".into()),
                layout: vec![view_layout, draw_layout, depth_layout],
                immediate_size: size_of::<DrawImmediates>() as u32,
                vertex: VertexState {
                    shader: shader.clone(),
                    shader_defs: shader_defs.clone(),
                    entry_point: Some(format!("vertex_{}", key.renderer).into()),
                    ..default()
                },
                fragment: Some(FragmentState {
                    shader: shader.clone(),
                    shader_defs,
                    entry_point: Some(format!("fragment_{}", key.renderer).into()),
                    targets: vec![Some(ColorTargetState { format: key.format, blend: Some(component), write_mask: ColorWrites::ALL })],
                    ..default()
                }),
                depth_stencil: Some(DepthStencilState {
                    format: CORE_3D_DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::GreaterEqual),
                    stencil: StencilState::default(),
                    bias: DepthBiasState::default(),
                }),
                multisample: MultisampleState { count: key.samples, ..default() },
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
    views: Query<(&ViewTarget, &ExtractedView, Option<&Msaa>)>,
    view_keys: Res<ViewKeyCache>,
    images: Res<RenderAssets<GpuImage>>,
    buffers: Res<RenderAssets<GpuShaderBuffer>>,
    fallback: Res<FallbackImage>,
    device: Res<RenderDevice>,
) {
    let Some(mut pipelines) = pipelines else { return };
    if emitters.map.is_empty() {
        return;
    }
    // The draw pipelines of every stack (also those compiling) for every view.
    for gpu in emitters.map.values() {
        for stack in [Some(&gpu.stack), gpu.pending.as_ref()].into_iter().flatten() {
            for (target, view, msaa) in &views {
                for (renderer, r) in stack.renderers.iter().enumerate() {
                    let lit = match r.lit {
                        false => None,
                        true => match view_keys.get(&view.retained_view_entity) {
                            Some(key) => Some(MeshPipelineViewLayoutKey::from(*key)),
                            None => continue,
                        },
                    };
                    let key = DrawKey {
                        shader: stack.shader.id(),
                        renderer,
                        format: target.main_texture_format(),
                        samples: msaa.map_or(1, |m| m.samples()),
                        blend: r.blend,
                        lit,
                    };
                    pipelines.draw_pipeline(&pipeline_cache, &stack.shader, key);
                }
            }
        }
    }
    let compute_layout = pipeline_cache.get_bind_group_layout(&pipelines.compute_layout);
    let draw_layout = pipeline_cache.get_bind_group_layout(&pipelines.draw_layout);
    let sort_layout = pipeline_cache.get_bind_group_layout(&pipelines.sort_layout);
    for gpu in emitters.map.values_mut() {
        if let Some(sort) = gpu.sort.as_mut().filter(|s| s.group.is_none()) {
            sort.group = Some(device.create_bind_group(
                "particle_sort",
                &sort_layout,
                &BindGroupEntries::sequential((
                    gpu.particles.as_entire_binding(),
                    sort.keys.as_entire_binding(),
                    sort.order.as_entire_binding(),
                    sort.args.as_entire_binding(),
                    pipelines.histogram.as_entire_binding(),
                )),
            ));
        }
        if gpu.compute_group.is_none() || gpu.compute_bound != (gpu.field, gpu.mesh) {
            gpu.compute_bound = (gpu.field, gpu.mesh);
            let field = gpu.field.and_then(|id| images.get(id)).unwrap_or(&fallback.d3);
            let mesh = gpu.mesh.and_then(|id| buffers.get(id)).map_or(&pipelines.dummy_mesh, |b| &b.buffer);
            gpu.compute_group = Some(device.create_bind_group(
                "particle_compute",
                &compute_layout,
                &BindGroupEntries::with_indices((
                    (0, gpu.params.as_entire_binding()),
                    (1, gpu.particles.as_entire_binding()),
                    (6, &field.texture_view),
                    (7, &field.sampler),
                    (8, mesh.as_entire_binding()),
                )),
            ));
        }
        // A texture can arrive later (loading): until then white, then the
        // bind group is made again.
        let wanted: Vec<Option<AssetId<Image>>> =
            gpu.textures.iter().map(|id| id.filter(|id| images.get(*id).is_some())).collect();
        if gpu.draw_groups.len() != wanted.len() || gpu.draw_groups.iter().zip(&wanted).any(|((_, bound), want)| bound != want) {
            let order = gpu.sort.as_ref().map_or(&pipelines.dummy_order, |s| &s.order);
            gpu.draw_groups = wanted
                .iter()
                .map(|texture| {
                    let image = texture.and_then(|id| images.get(id)).unwrap_or(&fallback.d2);
                    let group = device.create_bind_group(
                        "particle_draw",
                        &draw_layout,
                        &BindGroupEntries::with_indices((
                            (0, gpu.params.as_entire_binding()),
                            (2, &image.texture_view),
                            (3, &image.sampler),
                            (4, gpu.particles.as_entire_binding()),
                            (5, order.as_entire_binding()),
                        )),
                    );
                    (group, *texture)
                })
                .collect();
        }
    }
}

// ---------------------------------------------------------------------------
// The pass.

/// `Immediates` of the generated shaders.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DrawImmediates {
    soft: u32,
    sorted: u32,
    _pad: [u32; 2],
    sky: [f32; 4],
}

#[allow(clippy::too_many_arguments)]
fn particles_pass(
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &ViewUniformOffset,
        Option<&ViewPrepassTextures>,
        Option<&Msaa>,
        Option<&RenderLayers>,
        (Option<&MeshViewBindGroup>, Has<Patina>),
    )>,
    pipelines: Option<Res<ParticlePipelines>>,
    pipeline_cache: Res<PipelineCache>,
    mut emitters: ResMut<Emitters>,
    extracted: Res<ExtractedEmitters>,
    view_uniforms: Res<ViewUniforms>,
    view_keys: Res<ViewKeyCache>,
    counters: Res<RenderAssets<GpuShaderBuffer>>,
    device: Res<RenderDevice>,
    precip: Option<Res<crate::weather::depth_map::PrecipitationMapGpu>>,
    mut ctx: RenderContext,
) {
    let precip = precip.as_deref();
    let view_entity = view.entity();
    let (camera, extracted_view, target, depth, view_offset, prepass, msaa, layers, (mesh_view, patina)) = view.into_inner();
    let Some(pipelines) = pipelines else { return };
    if emitters.order.is_empty() {
        return;
    }
    // A view draws only the effects of its layers: the previews of the
    // assets have their own.
    let layers = layers.cloned().unwrap_or_default();
    let mut seen: Vec<Entity> =
        emitters.order.iter().copied().filter(|e| emitters.map.get(e).is_some_and(|gpu| gpu.layers.intersects(&layers))).collect();
    if seen.is_empty() {
        return;
    }
    let Some(view_binding) = view_uniforms.uniforms.binding() else { return };
    let samples = msaa.map_or(1, |m| m.samples());
    // The depth of the prepass (not multisampled): soft particles and collisions.
    let prepass_depth = prepass.and_then(|p| p.depth.as_ref()).filter(|_| samples == 1);
    let soft = prepass_depth.is_some() as u32;
    let depth_view = prepass_depth.map_or(&pipelines.dummy_depth, |d| &d.texture.default_view);
    let view_group = device.create_bind_group(
        "particle_view",
        &pipeline_cache.get_bind_group_layout(&pipelines.view_layout),
        &BindGroupEntries::with_indices(((0, view_binding),)),
    );
    let depth_group = device.create_bind_group(
        "particle_depth",
        &pipeline_cache.get_bind_group_layout(&pipelines.depth_layout),
        &BindGroupEntries::with_indices((
            (0, depth_view),
            (1, precip.map_or(&pipelines.dummy_precip.0, |m| &m.view)),
            (2, precip.map_or(&pipelines.dummy_precip.1, |m| &m.uniform).as_entire_binding()),
        )),
    );
    // Profiler spans (GPU times of simulation, sorting and drawing).
    let ctx_diagnostics = ctx.diagnostic_recorder();

    // Simulation: once per frame, in the view chosen for the emitter (or the
    // first one that sees it).
    let emitters = &mut *emitters;
    let to_simulate: Vec<Entity> = seen
        .iter()
        .copied()
        .filter(|e| !emitters.simulated.contains(e) && emitters.simulate_in.get(e).is_none_or(|v| *v == view_entity))
        .collect();
    if !to_simulate.is_empty() {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("particles_simulate"), timestamp_writes: None });
        let diagnostics = ctx_diagnostics.as_deref();
        let span = diagnostics.pass_span(&mut pass, "vfx_simulate");
        pass.set_bind_group(0, &view_group, &[view_offset.offset]);
        pass.set_bind_group(2, &depth_group, &[]);
        for entity in &to_simulate {
            let Some(gpu) = emitters.map.get(entity) else { continue };
            let (Some(group), Some(simulate)) = (gpu.compute_group.as_ref(), pipeline_cache.get_compute_pipeline(gpu.stack.simulate))
            else {
                continue;
            };
            emitters.simulated.insert(*entity);
            pass.set_pipeline(simulate);
            pass.set_bind_group(1, group, &[]);
            pass.dispatch_workgroups(gpu.capacity.div_ceil(64), 1, 1);
        }
        span.end(&mut pass);
        drop(pass);
        count_alive(&mut ctx, &pipelines, &pipeline_cache, emitters, &to_simulate, &counters, &device);
    }

    // Far emitters first, so that an emitter of smoke covers the one behind it.
    let eye = extracted_view.world_from_view.translation();
    seen.sort_by(|a, b| {
        let distance = |e: &Entity| emitters.map.get(e).map_or(0.0, |gpu| gpu.origin.distance_squared(eye));
        distance(b).total_cmp(&distance(a))
    });

    // Sorting: the Alpha emitters back to front for this view (each view
    // sorts again: the buffer of the order is the emitter's, used by this
    // view's draw before the next view sorts).
    let sort = &pipelines.sort;
    let sort_passes = [sort.clear, sort.keys, sort.scan, sort.scatter].map(|id| pipeline_cache.get_compute_pipeline(id));
    let mut sorted: HashSet<Entity> = HashSet::default();
    if let [Some(clear), Some(keys), Some(scan), Some(scatter)] = sort_passes
        && pipelines.sort_enabled
        && seen.iter().any(|e| emitters.map.get(e).is_some_and(|gpu| gpu.sort.is_some()))
    {
        let mut pass =
            ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("particles_sort"), timestamp_writes: None });
        let diagnostics = ctx_diagnostics.as_deref();
        let span = diagnostics.pass_span(&mut pass, "vfx_sort");
        pass.set_bind_group(0, &view_group, &[view_offset.offset]);
        for entity in &seen {
            let Some(gpu) = emitters.map.get(entity) else { continue };
            let Some(group) = gpu.sort.as_ref().and_then(|s| s.group.as_ref()) else { continue };
            pass.set_bind_group(1, group, &[]);
            pass.set_pipeline(clear);
            pass.dispatch_workgroups(SORT_KEYS.div_ceil(256) as u32, 1, 1);
            pass.set_pipeline(keys);
            pass.dispatch_workgroups(gpu.capacity.div_ceil(256), 1, 1);
            pass.set_pipeline(scan);
            pass.dispatch_workgroups(1, 1, 1);
            pass.set_pipeline(scatter);
            pass.dispatch_workgroups(gpu.capacity.div_ceil(256), 1, 1);
            sorted.insert(*entity);
        }
        span.end(&mut pass);
    }

    let format = target.main_texture_format();
    let lit_key = view_keys.get(&extracted_view.retained_view_entity).map(|key| MeshPipelineViewLayoutKey::from(*key));
    // Patina's views have Bevy's ambient off: the sky lights lit particles.
    let sky = if patina { extracted.sky } else { Vec4::ZERO };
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
    pass.set_bind_group(2, &depth_group, &[]);
    for entity in &seen {
        let Some(gpu) = emitters.map.get(entity) else { continue };
        let is_sorted = sorted.contains(entity);
        let immediates = DrawImmediates { soft, sorted: is_sorted as u32, _pad: [0; 2], sky: sky.to_array() };
        for (renderer, (r, (group, _))) in gpu.stack.renderers.iter().zip(&gpu.draw_groups).enumerate() {
            let lit = match (r.lit, lit_key, mesh_view) {
                (false, ..) => None,
                (true, Some(key), Some(_)) => Some(key),
                // A lit renderer in a view without lights (none here).
                (true, ..) => continue,
            };
            let key = DrawKey { shader: gpu.stack.shader.id(), renderer, format, samples, blend: r.blend, lit };
            let Some(pipeline) = pipelines.draw.get(&key).and_then(|id| pipeline_cache.get_render_pipeline(*id)) else { continue };
            pass.set_render_pipeline(pipeline);
            pass.set_immediates(0, bytemuck::bytes_of(&immediates));
            match (lit, mesh_view) {
                (Some(_), Some(mesh_view)) => pass.set_bind_group(0, &mesh_view.main, &mesh_view.main_offsets),
                _ => pass.set_bind_group(0, &view_group, &[view_offset.offset]),
            }
            pass.set_bind_group(1, group, &[]);
            match gpu.sort.as_ref().filter(|_| is_sorted) {
                Some(sort) => pass.draw_indirect(&sort.args, 0),
                None => pass.draw(0..6, 0..gpu.capacity),
            }
        }
    }
    span.end(&mut pass);
}

/// Counts the living particles of the effects that ask for it ([`EffectCounter`]).
fn count_alive(
    ctx: &mut RenderContext,
    pipelines: &ParticlePipelines,
    cache: &PipelineCache,
    emitters: &Emitters,
    simulated: &[Entity],
    counters: &RenderAssets<GpuShaderBuffer>,
    device: &RenderDevice,
) {
    let Some(count) = cache.get_compute_pipeline(pipelines.count) else { return };
    for gpu in simulated.iter().filter_map(|e| emitters.map.get(e)) {
        let Some(counter) = gpu.counter.and_then(|id| counters.get(id)) else { continue };
        let group = device.create_bind_group(
            "particle_count",
            &cache.get_bind_group_layout(&pipelines.count_layout),
            &BindGroupEntries::sequential((gpu.particles.as_entire_binding(), counter.buffer.as_entire_binding())),
        );
        let encoder = ctx.command_encoder();
        encoder.clear_buffer(&counter.buffer, 0, None);
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("particles_count"), timestamp_writes: None });
        pass.set_pipeline(count);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(gpu.capacity.div_ceil(64), 1, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(clear_restarts).initialize(&mut world);
        IntoSystem::into_system(prepare_emitters).initialize(&mut world);
        IntoSystem::into_system(prepare_bind_groups).initialize(&mut world);
        IntoSystem::into_system(init_pipelines).initialize(&mut World::new());
        IntoSystem::into_system(particles_pass).initialize(&mut World::new());
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_emitters).initialize(&mut world);
    }
}
