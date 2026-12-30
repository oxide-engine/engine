//! Virtual shadow maps for the sun: `docs/virtual-shadow-maps.md`.
//!
//! Around the camera the sun has sixteen shadow maps ([`clipmap`]), each twice as wide as the
//! one before and none of them whole: a frame marks the pages that its pixels need, gives
//! them memory from a pool, draws those that are not valid and keeps the others. All of it
//! on the GPU and in the frame (`pages.wesl`), after the depth of the frame is there and
//! before the lighting reads it.
//!
//! The lighting is Bevy's, and its shaders have one texture for the shadows of the
//! directional lights. In virtual mode that texture is ours ([`Carrier`]): the first layers
//! are a copy of Bevy's, where the spot lights are, the last ones are the pool, and the
//! first pages of the pool hold the page tables and a few parameters. `sample.wesl`, which
//! `axes.rs` puts into Bevy's `shadows.wesl`, reads them.
//!
//! Behind `r.shadows.virtual`.

pub mod clipmap;
mod movers;
mod windows;

pub use movers::{MovesShadow, ShadowStandsStill};

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::light::SimulationLightSystems;
use bevy::pbr::{ExtractedDirectionalLight, LightEntity, ViewLightEntities, ViewShadowBindings, prepare_lights};
use bevy::prelude::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::extract_component::ExtractComponentPlugin;
use bevy::render::render_resource::binding_types::{
    storage_buffer_read_only_sized, storage_buffer_sized, texture_2d_array, texture_depth_2d, texture_storage_2d, uniform_buffer,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{ExtractedView, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

use crate::facet::readback::ReadbackRing;
use crate::scalability::RenderScalability;
use clipmap::{CODE_ZERO, LEVEL_PAGES, LEVELS, Levels, PAGE};
use windows::{Report, Reports, VirtualShadowView, VirtualSun, VirtualSunLight};

/// Words of a level in the places of a frame: `VSM_LEVEL_WORDS` in `frame.wesl`.
const LEVEL_WORDS: u64 = 21845;
/// The first physical pages hold the tables and the parameters: `RESERVED` in `pages.wesl`.
const RESERVED: u32 = 17;
/// The most physical pages a table entry can name: `PHYSICAL` in `pages.wesl`.
const MOST_PAGES: u32 = 0x1fff - 1;
/// Counters at the head of the lists: `LISTS` in `pages.wesl`.
const COUNTERS: u64 = 16;
/// Words of the requests: a bit for each page of each level.
const REQUEST_WORDS: u64 = LEVELS as u64 * 512;
/// The most squares of Bevy's meshes in a frame: one for each cascade a light may have.
const MOST_SQUARES: usize = 16;
/// The depth of the pool, and of Bevy's shadow maps.
const DEPTH_FORMAT: TextureFormat = bevy::pbr::CORE_3D_SHADOW_MAP_FORMAT;
/// What the rasters write the depth of a frame into, with `atomicMax`.
const SCRATCH_FORMAT: TextureFormat = TextureFormat::R32Uint;

pub struct VirtualShadowsPlugin;

impl Plugin for VirtualShadowsPlugin {
    fn build(&self, app: &mut App) {
        bevy::shader::load_shader_library!(app, "frame.wesl");
        embedded_asset!(app, "pages.wesl");
        embedded_asset!(app, "resolve.wesl");
        let reports = Reports::default();
        app.init_resource::<VirtualSun>()
            .init_resource::<movers::MeshShadows>()
            .register_type::<MovesShadow>()
            .register_type::<ShadowStandsStill>()
            .add_observer(movers::left)
            .add_systems(
                PostUpdate,
                (
                    movers::follow_meshes.after(TransformSystems::Propagate).after(bevy::camera::visibility::VisibilitySystems::CalculateBounds).before(windows::place_squares),
                    movers::sort_casters.after(SimulationLightSystems::CheckLightVisibility),
                ),
            )
            .insert_resource(reports.clone())
            .add_plugins((ExtractComponentPlugin::<VirtualShadowView>::default(), ExtractComponentPlugin::<VirtualSunLight>::default()))
            .add_systems(
                PostUpdate,
                windows::place_squares
                    .after(SimulationLightSystems::UpdateDirectionalLightCascades)
                    .after(crate::sun_shadows::raise_cascades)
                    .before(SimulationLightSystems::UpdateLightFrusta),
            );
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .insert_resource(reports)
            .init_resource::<VirtualShadowSettings>()
            .init_resource::<VirtualShadows>()
            .init_resource::<ShadowChanges>()
            .add_systems(RenderStartup, init_pipelines)
            .add_systems(ExtractSchedule, (extract_settings, extract_meshes))
            .add_systems(
                Render,
                (
                    mark_the_sun.before(prepare_lights).in_set(RenderSystems::CreateViews),
                    // The sets of the renderer are in order only for systems the scheduler sees
                    // touching the same data, and `prepare_lights` gives the views their shadow
                    // textures and light views through commands: without saying so this ran
                    // on those of the frame before.
                    // Facet says what changed among its instances as it writes them.
                    prepare.after(prepare_lights).after(crate::facet::render::prepare_views).in_set(RenderSystems::PrepareResources),
                    read_report.in_set(RenderSystems::Cleanup),
                ),
            )
            // After the depth of the frame is there, and after Bevy has drawn its meshes into
            // the squares of this frame (nothing else puts its shadow passes before ours: left to
            // itself the pass took the squares of the frame before).
            .add_systems(
                Core3d,
                virtual_shadow_pass
                    .after(Core3dSystems::Prepass)
                    .after(bevy::pbr::per_view_shadow_pass::<{ bevy::pbr::EARLY_SHADOW_PASS }>)
                    .after(bevy::pbr::per_view_shadow_pass::<{ bevy::pbr::LATE_SHADOW_PASS }>)
                    .before(Core3dSystems::MainPass),
            );
    }
}

/// What changed among the things that cast a shadow, as whoever draws them into the pages
/// tells it (Facet, in `facet/render.rs`). Boxes of the world, low and high corner.
#[derive(Resource, Default)]
pub(crate) struct ShadowChanges {
    /// Where something that stands still appeared, went away or began to move: what the
    /// pages there hold of what stands still is drawn again. Taken by the frame that does it.
    stale: Vec<(Vec3, Vec3)>,
    /// Too much changed to say where: every page is drawn again.
    everything: bool,
    /// What moves by itself in this frame, or has moved: it is drawn at every frame, at every
    /// level, into the pages of what moves. Said again at every frame.
    pub moving: Vec<(Vec3, Vec3)>,
    /// The same of Bevy's meshes (`movers.rs`).
    moving_meshes: Vec<(Vec3, Vec3)>,
}

/// What the main world knows of Bevy's meshes: where those that stand still changed, taken
/// from it, and where those that move are.
fn extract_meshes(mut main_world: ResMut<bevy::render::MainWorld>, mut changes: ResMut<ShadowChanges>) {
    let Some(mut meshes) = main_world.get_resource_mut::<movers::MeshShadows>() else { return };
    for (low, high) in std::mem::take(&mut meshes.stale) {
        changes.stale(low, high);
    }
    changes.moving_meshes.clone_from(&meshes.moving);
}

impl ShadowChanges {
    /// More places than this at a time are everywhere (a level that loads).
    const MOST: usize = 64;

    pub(crate) fn stale(&mut self, low: Vec3, high: Vec3) {
        if self.stale.len() >= Self::MOST {
            self.everything();
        } else if !self.everything && low.cmple(high).all() {
            self.stale.push((low, high));
        }
    }

    pub(crate) fn everything(&mut self) {
        self.everything = true;
        self.stale.clear();
    }
}

/// The words of a bit for each page of each level.
const MASK_WORDS: usize = LEVELS * 512;

/// Sets the bits of the pages a box falls on, in some levels.
fn mark_pages(mask: &mut [u32], levels: &Levels, among: std::ops::Range<usize>, low: Vec3, high: Vec3) {
    for level in among {
        let Some((first, last)) = levels.pages_of(level, low, high) else { continue };
        let words = &mut mask[level * 512..(level + 1) * 512];
        if last - first == IVec2::splat(LEVEL_PAGES as i32 - 1) {
            words.fill(u32::MAX);
            continue;
        }
        for y in first.y..=last.y {
            for x in first.x..=last.x {
                let slot = clipmap::slot(IVec2::new(x, y)) as usize;
                words[slot >> 5] |= 1 << (slot & 31);
            }
        }
    }
}

/// `r.shadows.virtual*`.
#[derive(Resource, Clone, Copy, PartialEq, Debug)]
pub(crate) struct VirtualShadowSettings {
    pub enabled: bool,
    pub bias: f32,
    pub pool_pages: u32,
    pub pages_per_frame: u32,
    pub stats: bool,
    /// Texels a surface is read off along its normal, and towards the light.
    pub offsets: [f32; 2],
    pub debug: u32,
    /// The levels with texels up to this many metres draw what moves at every frame.
    pub moving_texel: f32,
    /// How many pages for what moves there may be in a frame.
    pub moving_pages: u32,
    /// What moves is not drawn with texels finer than this many metres.
    pub moving_finest: f32,
    /// Texels the shape of what moves may be off by.
    pub moving_error: f32,
}

impl Default for VirtualShadowSettings {
    fn default() -> Self {
        let shadows = crate::scalability::ShadowsScalability::default();
        Self {
            enabled: shadows.virtual_maps,
            bias: shadows.virtual_resolution_bias,
            pool_pages: shadows.virtual_pool_pages,
            pages_per_frame: shadows.virtual_pages_per_frame,
            stats: shadows.virtual_stats,
            offsets: [shadows.virtual_normal_offset, shadows.virtual_depth_offset],
            debug: shadows.virtual_debug,
            moving_texel: shadows.virtual_moving_texel,
            moving_pages: shadows.virtual_moving_pages,
            moving_finest: shadows.virtual_moving_finest_texel,
            moving_error: shadows.virtual_moving_error,
        }
    }
}

fn extract_settings(scalability: Extract<Option<Res<RenderScalability>>>, support: Option<Res<crate::facet::FacetSupport>>, mut settings: ResMut<VirtualShadowSettings>) {
    let Some(scalability) = scalability.as_ref() else { return };
    let shadows = &scalability.shadows;
    let now = VirtualShadowSettings {
        // The rasters write the depth with atomics on textures, as Facet does.
        enabled: shadows.virtual_maps && support.is_some_and(|support| support.supported()),
        bias: shadows.virtual_resolution_bias.clamp(-2.0, 4.0),
        pool_pages: shadows.virtual_pool_pages.clamp(256, MOST_PAGES),
        pages_per_frame: shadows.virtual_pages_per_frame.clamp(64, 4096),
        stats: shadows.virtual_stats,
        offsets: [shadows.virtual_normal_offset.clamp(0.0, 64.0), shadows.virtual_depth_offset.clamp(0.0, 64.0)],
        debug: shadows.virtual_debug,
        moving_texel: shadows.virtual_moving_texel.clamp(0.0, 1.0),
        moving_pages: shadows.virtual_moving_pages.clamp(0, 2048),
        moving_finest: shadows.virtual_moving_finest_texel.clamp(0.0, 0.1),
        moving_error: shadows.virtual_moving_error.clamp(1.0, 8.0),
    };
    if *settings != now {
        *settings = now;
    }
}

/// `VsmLevel` in `frame.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct GpuLevel {
    anchor_page: [i32; 2],
    window: [i32; 2],
    offset: [f32; 2],
    depth: f32,
    epoch: u32,
}

/// `VsmFrame` in `frame.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuFrame {
    axis_x: [f32; 4],
    axis_y: [f32; 4],
    axis_z: [f32; 4],
    anchor: [f32; 4],
    eye: [f32; 4],
    bias: f32,
    frame: u32,
    light_epoch: u32,
    pool_pages: u32,
    layer_pages: u32,
    places: u32,
    scratch_pages: u32,
    reset: u32,
    squares: u32,
    square_pages: u32,
    moving_levels: u32,
    moving_pages: u32,
    moving_first: u32,
    turn: f32,
    churn: u32,
    moving_error: f32,
    levels: [GpuLevel; LEVELS],
    /// What the lighting reads (`sample.wesl`): 0 to 8 the axes, 9 to 11 the anchor, 12 the
    /// bias, 13 and 14 how far off a surface it is read, then eight for each level from 16 on.
    params: [u32; 144],
}

impl GpuFrame {
    fn new(levels: &Levels, eye: Vec3, pixel: f32, bias: f32, offsets: [f32; 2]) -> Self {
        let mut params = [0; 144];
        params[..9].copy_from_slice(&levels.axes.codes);
        for axis in 0..3 {
            params[9 + axis] = (levels.anchor[axis] + CODE_ZERO) as u32;
        }
        params[12] = ((bias + 8.0) * 65536.0).round() as u32;
        params[13] = (offsets[0] * 65536.0).round() as u32;
        params[14] = (offsets[1] * 65536.0).round() as u32;
        let mut gpu_levels = [GpuLevel::default(); LEVELS];
        for (index, level) in levels.levels.iter().enumerate() {
            let code = |value: i32| (value + CODE_ZERO) as u32;
            let at = 16 + index * 8;
            params[at..at + 7].copy_from_slice(&[
                code(level.anchor_page.x),
                code(level.anchor_page.y),
                code(level.window.x),
                code(level.window.y),
                level.offset[0],
                level.offset[1],
                level.depth,
            ]);
            gpu_levels[index] = GpuLevel {
                anchor_page: level.anchor_page.to_array(),
                window: level.window.to_array(),
                offset: level.offset_metres(index).to_array(),
                depth: level.depth_of_anchor(),
                epoch: level.epoch,
            };
        }
        Self {
            axis_x: levels.axes.row(0).extend(0.0).to_array(),
            axis_y: levels.axes.row(1).extend(0.0).to_array(),
            axis_z: levels.axes.row(2).extend(0.0).to_array(),
            anchor: levels.anchor.as_vec3().extend(0.0).to_array(),
            eye: eye.extend(pixel).to_array(),
            bias,
            frame: 0,
            light_epoch: levels.light_epoch,
            pool_pages: 0,
            layer_pages: 0,
            places: 0,
            scratch_pages: 0,
            reset: 0,
            squares: 0,
            square_pages: 1,
            moving_levels: 0,
            moving_pages: 0,
            moving_first: 0,
            turn: levels.turn,
            churn: 0,
            moving_error: 1.0,
            levels: gpu_levels,
            params,
        }
    }
}

/// `Page` in `pages.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuPage {
    level: u32,
    page: [i32; 2],
    asked: u32,
    epoch: u32,
    light_epoch: u32,
    pad: [u32; 2],
}

/// `Square` in `pages.wesl` and `resolve.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct GpuSquare {
    level: u32,
    layer: u32,
    first: [i32; 2],
}

/// The compute and render pipelines of the pages.
#[derive(Resource)]
struct Pipelines {
    buffers_layout: BindGroupLayoutDescriptor,
    view_layout: BindGroupLayoutDescriptor,
    resolve_layout: BindGroupLayoutDescriptor,
    /// The same, and the layers of the pool that stand still, to read.
    moving_layout: BindGroupLayoutDescriptor,
    mark: CachedComputePipelineId,
    coarse: CachedComputePipelineId,
    keep: CachedComputePipelineId,
    allocate: CachedComputePipelineId,
    allocate_moving: CachedComputePipelineId,
    clear_moving: CachedComputePipelineId,
    coarser: CachedComputePipelineId,
    finish: CachedComputePipelineId,
    whole: CachedComputePipelineId,
    waiting: CachedComputePipelineId,
    drawn: CachedRenderPipelineId,
    table: CachedRenderPipelineId,
    square: CachedRenderPipelineId,
    moving: CachedRenderPipelineId,
}

fn init_pipelines(mut commands: Commands, cache: Res<PipelineCache>, asset_server: Res<AssetServer>) {
    let pages = load_embedded_asset!(asset_server.as_ref(), "pages.wesl");
    let resolve = load_embedded_asset!(asset_server.as_ref(), "resolve.wesl");
    let write = || storage_buffer_sized(false, None);
    let read = || storage_buffer_read_only_sized(false, None);
    let buffers_layout = BindGroupLayoutDescriptor::new(
        "virtual_shadow_pages",
        &BindGroupLayoutEntries::with_indices(ShaderStages::COMPUTE, ((0, write()), (1, write()), (2, write()), (3, write()), (4, write()), (6, read()), (7, write()), (8, read()), (37, read()))),
    );
    let view_layout = BindGroupLayoutDescriptor::new(
        "virtual_shadow_view",
        &BindGroupLayoutEntries::with_indices(ShaderStages::COMPUTE, ((0, uniform_buffer::<ViewUniform>(true)), (1, texture_depth_2d()))),
    );
    let resolve_entries = BindGroupLayoutEntries::with_indices(
        ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE,
        (
            (2, read()),
            (4, read()),
            (5, texture_storage_2d(SCRATCH_FORMAT, StorageTextureAccess::ReadWrite)),
            (6, read()),
            (7, texture_2d_array(TextureSampleType::Depth)),
            (8, read()),
            (37, read()),
        ),
    );
    let resolve_layout = BindGroupLayoutDescriptor::new("virtual_shadow_resolve", &resolve_entries);
    let still = BindGroupLayoutEntries::with_indices(ShaderStages::FRAGMENT, ((0, read()), (9, texture_2d_array(TextureSampleType::Depth))));
    let moving_layout = BindGroupLayoutDescriptor::new("virtual_shadow_resolve_moving", &[&resolve_entries[..], &still[..]].concat());
    let compute = |entry: &'static str, layout: Vec<BindGroupLayoutDescriptor>| {
        cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("virtual_shadow_{entry}").into()),
            layout,
            immediate_size: 8,
            shader: pages.clone(),
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let render = |vertex: &'static str, fragment: &'static str, compare: CompareFunction| {
        // The pages of what moves read the layers of what stands still: another layout.
        let moving = fragment == "moving_fragment";
        let shader_defs: Vec<bevy::shader::ShaderDefVal> = if moving { vec!["MOVING".into()] } else { Vec::new() };
        cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some(format!("virtual_shadow_{fragment}").into()),
            layout: vec![if moving { moving_layout.clone() } else { resolve_layout.clone() }],
            immediate_size: 8,
            vertex: VertexState { shader: resolve.clone(), shader_defs: shader_defs.clone(), entry_point: Some(vertex.into()), ..default() },
            fragment: Some(FragmentState { shader: resolve.clone(), shader_defs, entry_point: Some(fragment.into()), ..default() }),
            depth_stencil: Some(DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(compare),
                stencil: default(),
                bias: default(),
            }),
            ..default()
        })
    };
    let buffers = vec![buffers_layout.clone()];
    commands.insert_resource(Pipelines {
        mark: compute("mark", vec![buffers_layout.clone(), view_layout.clone()]),
        coarse: compute("coarse", buffers.clone()),
        keep: compute("keep", buffers.clone()),
        allocate: compute("allocate", buffers.clone()),
        allocate_moving: compute("allocate_moving", buffers.clone()),
        clear_moving: cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("virtual_shadow_clear_moving".into()),
            layout: vec![resolve_layout.clone()],
            immediate_size: 8,
            shader: resolve.clone(),
            entry_point: Some("clear_moving".into()),
            ..default()
        }),
        coarser: compute("coarser", buffers.clone()),
        finish: compute("finish", buffers.clone()),
        whole: compute("whole", buffers.clone()),
        waiting: compute("waiting", buffers),
        // A page drawn in this frame takes the place of what was there; Bevy's meshes go on
        // top of it where they are nearer to the light.
        drawn: render("drawn_vertex", "drawn_fragment", CompareFunction::Always),
        table: render("table_vertex", "table_fragment", CompareFunction::Always),
        square: render("square_vertex", "square_fragment", CompareFunction::Greater),
        moving: render("moving_vertex", "moving_fragment", CompareFunction::Always),
        buffers_layout,
        view_layout,
        resolve_layout,
        moving_layout,
    });
}

/// The texture the lighting reads the shadows of the directional lights from, in virtual
/// mode: Bevy's layers first, then the pool, its first layer last.
struct Carrier {
    texture: Texture,
    /// All of it, as Bevy's shaders bind it.
    view: TextureView,
    /// Each layer of the pool, to draw into: those of the pages that stand still, then
    /// those of the pages for what moves.
    pool: Vec<TextureView>,
    /// The layers of the pages that stand still, to read while drawing into the others.
    still: TextureView,
    still_layers: u32,
    side: u32,
    /// Layers of Bevy's texture, copied here.
    mirrored: u32,
}

/// What the pages of a frame are kept in.
struct Buffers {
    frame: Buffer,
    places: Buffer,
    requests: Buffer,
    table: Buffer,
    lists: Buffer,
    squares: Buffer,
    moving: Buffer,
    /// The requests of the frame as the pixels made them, for the report: they are written
    /// over before it is read.
    asked: Buffer,
    /// The pages what moves falls on, then those that are of no use any more: a bit each.
    changes: Buffer,
    pool_pages: u32,
    moving_pages: u32,
    places_in_frame: u32,
    scratch_pages: u32,
    scratch: TextureView,
    group: BindGroup,
    /// The counters and the pages that wait for Bevy's meshes, on their way to the CPU.
    report: ReadbackRing,
}

/// The virtual shadow map of the sun in this frame.
#[derive(Resource, Default)]
pub(crate) struct VirtualShadows {
    carrier: Option<Carrier>,
    buffers: Option<Buffers>,
    frame: u32,
    /// The sun is virtual in this frame: the entity of the light, and how many of the layers
    /// of Bevy's texture its cascades take.
    sun: Option<(Entity, u32)>,
    /// The camera the levels follow, and the levels, when there is something to do.
    active: Option<(Entity, Levels)>,
    /// Bevy's own shadow texture, which our own takes the place of in the shaders, how
    /// many squares of Bevy's meshes it holds in this frame, and the pages along one.
    theirs: Option<(TextureView, u32, u32)>,
    /// Bevy's meshes come into the pages through squares, some frames after Facet.
    meshes_later: bool,
    /// The pages of [`ShadowChanges`] were marked in the frame before: they are to be wiped.
    marked: bool,
    /// The epoch of the light in the last frame, to say when it jumps.
    light_epoch: u32,
    /// The levels that draw what moves at every frame, and the finest it is drawn in.
    moving_levels: u32,
    moving_first: u32,
    /// Nothing drawn before is of use: the pool or the textures are new.
    reset: bool,
    /// Layers of Bevy's own texture to copy, when it holds more than the cascades of the sun.
    copy: Option<(Texture, u32)>,
    /// The frame the counters were last written in the log.
    told: u32,
}

/// What Facet needs to draw into the pages of a frame.
pub(crate) struct VirtualTargets<'a> {
    pub camera: Entity,
    pub levels: &'a Levels,
    /// `vsm_frame` in `frame.wesl`.
    pub frame: &'a Buffer,
    /// For each page of each level the place it is drawn into.
    pub places: &'a Buffer,
    /// Where the rasters write the depth.
    pub scratch: &'a TextureView,
}

impl VirtualShadows {
    /// The camera whose cascades of the sun are squares of pages: Facet has nothing to draw
    /// into them, it draws into the pages.
    pub(crate) fn camera(&self) -> Option<Entity> {
        self.active.as_ref().map(|(camera, _)| *camera)
    }

    pub(crate) fn targets(&self) -> Option<VirtualTargets<'_>> {
        let (camera, levels) = self.active.as_ref()?;
        let buffers = self.buffers.as_ref()?;
        Some(VirtualTargets { camera: *camera, levels, frame: &buffers.frame, places: &buffers.places, scratch: &buffers.scratch })
    }
}

/// Tells Bevy's shaders which light has a virtual shadow map: the one the main world chose
/// (`windows::place_squares`). `vsm_is_virtual` in `sample.wesl`.
fn mark_the_sun(
    settings: Res<VirtualShadowSettings>,
    mut shadows: ResMut<VirtualShadows>,
    mut lights: Query<(Entity, &mut ExtractedDirectionalLight), With<VirtualSunLight>>,
) {
    shadows.sun = None;
    if !settings.enabled {
        return;
    }
    if let Some((entity, mut sun)) = lights.iter_mut().find(|(_, light)| light.shadow_maps_enabled) {
        sun.shadow_depth_bias = -1.0;
        let cascades = sun.cascade_shadow_config.bounds.len().min(bevy::pbr::MAX_CASCADES_PER_LIGHT) as u32;
        shadows.sun = Some((entity, cascades));
    }
}

/// The levels of the frame, the textures and the buffers, and our texture in the place of
/// Bevy's for every view.
#[allow(clippy::too_many_arguments)]
fn prepare(
    settings: Res<VirtualShadowSettings>,
    mut shadows: ResMut<VirtualShadows>,
    mut changes: ResMut<ShadowChanges>,
    pipelines: Option<Res<Pipelines>>,
    cache: Res<PipelineCache>,
    cameras: Query<(Entity, &ExtractedView, &ViewPrepassTextures, &VirtualShadowView, Option<&ViewLightEntities>)>,
    light_views: Query<&LightEntity>,
    mut bindings: Query<&mut ViewShadowBindings>,
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
) {
    let shadows = &mut *shadows;
    shadows.active = None;
    shadows.copy = None;
    shadows.theirs = None;
    shadows.frame = shadows.frame.wrapping_add(1);
    if !settings.enabled {
        // The memory goes with the mode.
        shadows.carrier = None;
        shadows.buffers = None;
        *changes = default();
        return;
    }
    // A sun that waits a frame for its cascades (`sun_shadows`) has no shadow in that frame:
    // the pages stay.
    let (Some((sun, cascades)), Some(pipelines)) = (shadows.sun, pipelines) else { return };
    // The camera the levels follow: the main world chose it.
    let Some((camera, view, _, placed, lights_of)) = cameras.iter().find(|(_, _, prepass, ..)| prepass.depth.is_some()) else { return };
    // Bevy's own texture, as it gave it to that camera in this frame. (A view that is not
    // drawn any more keeps what it had in its last frame: ours.)
    let Ok((theirs, their_view)) = bindings.get(camera).map(|bindings| (bindings.directional_light_depth_texture.clone(), bindings.directional_light_depth_texture_view.clone())) else {
        return;
    };
    if shadows.carrier.as_ref().is_some_and(|carrier| carrier.view.id() == their_view.id()) {
        return;
    }

    let side = theirs.width();
    let layer_pages = side / PAGE;
    let per_layer = layer_pages * layer_pages;
    let pool_layers = settings.pool_pages.div_ceil(per_layer).max(1);
    let pool_pages = (pool_layers * per_layer).min(MOST_PAGES);
    // The pages for what moves are the physical pages after those of the pool, in layers of
    // their own: the first of them is the first of a layer.
    let moving_levels = (0..LEVELS).take_while(|level| clipmap::texel(*level) as f32 <= settings.moving_texel).count() as u32;
    let moving_pages = if pool_pages != pool_layers * per_layer { 0 } else { settings.moving_pages.min(MOST_PAGES - pool_pages) };
    let moving_layers = moving_pages.div_ceil(per_layer);
    let moving_levels = if moving_pages == 0 { 0 } else { moving_levels };
    // The level what moves is drawn in for those finer than it: one of those that draw it.
    let moving_first = (clipmap::level_not_finer(settings.moving_finest) as u32).min(moving_levels.saturating_sub(1));
    if shadows.moving_levels != moving_levels {
        // What the pages that stand still hold is another thing now.
        shadows.moving_levels = moving_levels;
        shadows.reset = true;
    }
    let layers = pool_layers + moving_layers;
    // Bevy's texture has a layer for each square of this frame: room for as many as it ever
    // had, or every change of their number would make the pool anew.
    let theirs_layers = theirs.depth_or_array_layers();
    let mirrored = shadows.carrier.as_ref().filter(|carrier| carrier.side == side).map_or(theirs_layers, |carrier| carrier.mirrored.max(theirs_layers));
    if shadows.carrier.as_ref().is_none_or(|carrier| carrier.side != side || carrier.mirrored != mirrored || carrier.pool.len() as u32 != layers || carrier.still_layers != pool_layers) {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("virtual_shadow_pool"),
            size: Extent3d { width: side, height: side, depth_or_array_layers: mirrored + layers },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor {
            label: Some("virtual_shadow_pool_array"),
            dimension: Some(TextureViewDimension::D2Array),
            aspect: TextureAspect::DepthOnly,
            ..default()
        });
        let pool = (0..layers)
            .map(|layer| {
                texture.create_view(&TextureViewDescriptor {
                    label: Some("virtual_shadow_pool_layer"),
                    dimension: Some(TextureViewDimension::D2),
                    base_array_layer: mirrored + layers - 1 - layer,
                    array_layer_count: Some(1),
                    ..default()
                })
            })
            .collect();
        let still = texture.create_view(&TextureViewDescriptor {
            label: Some("virtual_shadow_pool_still"),
            dimension: Some(TextureViewDimension::D2Array),
            aspect: TextureAspect::DepthOnly,
            base_array_layer: mirrored + moving_layers,
            array_layer_count: Some(pool_layers),
            ..default()
        });
        shadows.carrier = Some(Carrier { texture, view, pool, still, still_layers: pool_layers, side, mirrored });
        shadows.reset = true;
    }
    let places_in_frame = settings.pages_per_frame.min(pool_pages);
    if shadows.buffers.as_ref().is_none_or(|buffers| buffers.pool_pages != pool_pages || buffers.places_in_frame != places_in_frame || buffers.moving_pages != moving_pages) {
        shadows.buffers = Some(Buffers::new(&device, &cache, &pipelines, pool_pages, places_in_frame, moving_pages));
        shadows.reset = true;
    }
    let (Some(carrier), Some(buffers)) = (&shadows.carrier, &shadows.buffers) else { return };

    let eye = view.world_from_view.translation();
    let levels = placed.levels.clone();
    // What changed, as pages: those what moves by itself falls on, beyond the levels that
    // draw what moves for every page, and those to draw again.
    let changes = &mut *changes;
    if std::mem::take(&mut changes.everything) {
        shadows.reset = true;
        changes.stale.clear();
        if settings.stats {
            info!("virtual shadows: every page is drawn again, too much changed among what casts (meshes that loaded, or many places at once)");
        }
    }
    if settings.stats && !changes.stale.is_empty() {
        info!("virtual shadows: {} places where what stands still changed", changes.stale.len());
    }
    if settings.stats && shadows.light_epoch != levels.light_epoch {
        info!("virtual shadows: the sun jumped, every page is drawn again");
    }
    shadows.light_epoch = levels.light_epoch;
    let marked = !changes.stale.is_empty() || (moving_pages > 0 && !(changes.moving.is_empty() && changes.moving_meshes.is_empty()));
    if marked || shadows.marked {
        let mut masks = vec![0u32; 2 * MASK_WORDS];
        let (goes, stale) = masks.split_at_mut(MASK_WORDS);
        if moving_pages > 0 {
            for (low, high) in changes.moving.iter().chain(&changes.moving_meshes) {
                mark_pages(goes, &levels, moving_levels as usize..LEVELS, *low, *high);
            }
        }
        for (low, high) in changes.stale.drain(..) {
            mark_pages(stale, &levels, 0..LEVELS, low, high);
        }
        queue.write_buffer(&buffers.changes, 0, bytemuck::cast_slice(&masks));
    }
    shadows.marked = marked;
    // The squares of Bevy's meshes: each is a cascade of the sun for this camera, and its
    // layer of Bevy's texture is the place of its view among those of the camera.
    let mut squares = [GpuSquare::default(); MOST_SQUARES];
    let mut count = 0;
    for (layer, light_view) in lights_of.map_or(&[][..], |lights| &lights.lights[..]).iter().enumerate() {
        if let Ok(LightEntity::Directional { light_entity, cascade_index }) = light_views.get(*light_view)
            && *light_entity == sun
            && let Some(square) = placed.squares.get(*cascade_index)
            && count < MOST_SQUARES
        {
            // The high bits: its pages are drawn again, the sun has turned, or it holds the
            // meshes that move (`AGAIN` and `MOVES` in `pages.wesl`).
            let again = if *cascade_index >= placed.moving_from {
                1 << 30
            } else if *cascade_index >= placed.refresh_from {
                1 << 31
            } else {
                0
            };
            squares[count] = GpuSquare { level: square.level, layer: layer as u32 | again, first: square.first.to_array() };
            count += 1;
        }
    }
    queue.write_buffer(&buffers.squares, 0, bytemuck::cast_slice(&squares));
    // The size of a pixel a metre away.
    let pixel = 2.0 / (view.clip_from_view.y_axis.y.abs() * view.viewport.w as f32).max(1e-6);
    let mut frame = GpuFrame::new(&levels, eye, pixel, settings.bias, settings.offsets);
    frame.params[15] = settings.debug;
    frame.frame = placed.serial;
    frame.squares = count as u32;
    frame.square_pages = placed.square_pages.min(layer_pages).max(1);
    frame.pool_pages = pool_pages;
    frame.layer_pages = layer_pages;
    frame.places = places_in_frame;
    frame.scratch_pages = buffers.scratch_pages;
    frame.moving_levels = moving_levels;
    frame.moving_first = moving_first;
    frame.churn = placed.churn as u32;
    frame.moving_error = settings.moving_error;
    shadows.moving_first = moving_first;
    frame.moving_pages = moving_pages;
    frame.reset = shadows.reset as u32;
    queue.write_buffer(&buffers.frame, 0, bytemuck::bytes_of(&frame));
    shadows.reset = false;

    for mut bindings in &mut bindings {
        bindings.directional_light_depth_texture_view = carrier.view.clone();
    }
    shadows.theirs = Some((their_view, count as u32, frame.square_pages));
    shadows.meshes_later = placed.meshes;
    // The spot lights, and a second sun, are in Bevy's texture with the cascades of the first.
    if theirs_layers > cascades.max(1) {
        shadows.copy = Some((theirs, theirs_layers));
    }
    shadows.active = Some((camera, levels));
}

impl Buffers {
    fn new(device: &RenderDevice, cache: &PipelineCache, pipelines: &Pipelines, pool_pages: u32, places_in_frame: u32, moving_pages: u32) -> Self {
        let buffer = |label, words: u64, usage| device.create_buffer(&BufferDescriptor { label: Some(label), size: words * 4, usage, mapped_at_creation: false });
        let storage = BufferUsages::STORAGE | BufferUsages::COPY_DST;
        let frame = buffer("virtual_shadow_frame", size_of::<GpuFrame>() as u64 / 4, storage);
        // The levels of what stands still, then those of what moves.
        let places = buffer("virtual_shadow_places", 2 * LEVELS as u64 * LEVEL_WORDS, storage);
        let moving = buffer("virtual_shadow_moving", LEVELS as u64 * 16384, storage);
        let asked = buffer("virtual_shadow_asked", REQUEST_WORDS, BufferUsages::COPY_DST | BufferUsages::COPY_SRC);
        let changes = buffer("virtual_shadow_changes", 2 * MASK_WORDS as u64, storage);
        let table = buffer("virtual_shadow_table", LEVELS as u64 * 16384, storage);
        let requests = buffer("virtual_shadow_requests", REQUEST_WORDS, storage | BufferUsages::COPY_SRC);
        let lists = buffer("virtual_shadow_lists", COUNTERS + 3 * pool_pages as u64 + 2 * places_in_frame as u64 + moving_pages.max(1) as u64, storage | BufferUsages::COPY_SRC);
        let squares = buffer("virtual_shadow_squares", MOST_SQUARES as u64 * 4, storage);
        let free = GpuPage { level: u32::MAX, page: [0; 2], asked: 0, epoch: 0, light_epoch: 0, pad: [0; 2] };
        let pool = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("virtual_shadow_pool_pages"),
            contents: bytemuck::cast_slice(&vec![free; pool_pages as usize]),
            usage: BufferUsages::STORAGE,
        });
        // A square for each place: those of the pages that stand still, then those of what moves.
        let scratch_pages = ((places_in_frame + moving_pages) as f32).sqrt().ceil() as u32;
        let scratch = device
            .create_texture(&TextureDescriptor {
                label: Some("virtual_shadow_scratch"),
                size: Extent3d { width: scratch_pages * PAGE, height: scratch_pages * PAGE, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: SCRATCH_FORMAT,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::STORAGE_ATOMIC,
                view_formats: &[],
            })
            .create_view(&TextureViewDescriptor::default());
        let group = device.create_bind_group(
            "virtual_shadow_pages",
            &cache.get_bind_group_layout(&pipelines.buffers_layout),
            &BindGroupEntries::with_indices((
                (0, places.as_entire_binding()),
                (1, requests.as_entire_binding()),
                (2, table.as_entire_binding()),
                (3, pool.as_entire_binding()),
                (4, lists.as_entire_binding()),
                (6, squares.as_entire_binding()),
                (7, moving.as_entire_binding()),
                (8, changes.as_entire_binding()),
                (37, frame.as_entire_binding()),
            )),
        );
        Self {
            frame,
            places,
            requests,
            table,
            lists,
            squares,
            moving,
            asked,
            changes,
            pool_pages,
            moving_pages,
            places_in_frame,
            scratch_pages,
            scratch,
            group,
            report: ReadbackRing::new(device, "virtual_shadow_report", (COUNTERS + 2 * REQUEST_WORDS) * 4, 4),
        }
    }
}

/// The pages of the frame: marked, given memory, drawn and put where the lighting reads them.
#[allow(clippy::too_many_arguments)]
fn virtual_shadow_pass(
    view: ViewQuery<(Entity, &ViewUniformOffset, &ViewPrepassTextures, &ExtractedView)>,
    mut shadows: ResMut<VirtualShadows>,
    pipelines: Option<Res<Pipelines>>,
    cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    settings: Res<VirtualShadowSettings>,
    casters: crate::facet::render::VirtualCasters,
    mut ctx: RenderContext,
) {
    let (entity, view_offset, prepass, extracted) = view.into_inner();
    let shadows = &mut *shadows;
    let Some(pipelines) = pipelines else { return };
    if shadows.active.as_ref().is_none_or(|(camera, _)| *camera != entity) {
        return;
    }
    let (Some(carrier), Some(buffers), Some(depth), Some(view_binding)) = (&shadows.carrier, &mut shadows.buffers, &prepass.depth, view_uniforms.uniforms.binding()) else {
        return;
    };
    let compute = |id| cache.get_compute_pipeline(id);
    let (Some(mark), Some(coarse), Some(keep), Some(allocate), Some(allocate_moving), Some(clear_moving), Some(coarser), Some(finish), Some(whole), Some(waiting)) = (
        compute(pipelines.mark),
        compute(pipelines.coarse),
        compute(pipelines.keep),
        compute(pipelines.allocate),
        compute(pipelines.allocate_moving),
        compute(pipelines.clear_moving),
        compute(pipelines.coarser),
        compute(pipelines.finish),
        compute(pipelines.whole),
        compute(pipelines.waiting),
    ) else {
        return;
    };
    let (Some(drawn), Some(table), Some(square), Some(moving), Some((their_view, squares, square_pages))) = (
        cache.get_render_pipeline(pipelines.drawn),
        cache.get_render_pipeline(pipelines.table),
        cache.get_render_pipeline(pipelines.square),
        cache.get_render_pipeline(pipelines.moving),
        shadows.theirs.clone(),
    ) else {
        // Nothing was managed in this frame: what the lighting finds is of the frame before,
        // or nothing at all.
        return;
    };
    let device = ctx.render_device().clone();
    let view_group = device.create_bind_group(
        "virtual_shadow_view",
        &cache.get_bind_group_layout(&pipelines.view_layout),
        &BindGroupEntries::with_indices(((0, view_binding), (1, &depth.texture.default_view))),
    );
    let resolve = device.create_bind_group(
        "virtual_shadow_resolve",
        &cache.get_bind_group_layout(&pipelines.resolve_layout),
        &BindGroupEntries::with_indices((
            (2, buffers.table.as_entire_binding()),
            (4, buffers.lists.as_entire_binding()),
            (5, &buffers.scratch),
            (6, buffers.squares.as_entire_binding()),
            (7, &their_view),
            (8, buffers.moving.as_entire_binding()),
            (37, buffers.frame.as_entire_binding()),
        )),
    );
    let moves = buffers.moving_pages > 0;
    // The pages of what moves read those that stand still, in other layers of the same texture.
    let resolve_moving = moves.then(|| {
        device.create_bind_group(
            "virtual_shadow_resolve_moving",
            &cache.get_bind_group_layout(&pipelines.moving_layout),
            &BindGroupEntries::with_indices((
                (2, buffers.table.as_entire_binding()),
                (4, buffers.lists.as_entire_binding()),
                (5, &buffers.scratch),
                (6, buffers.squares.as_entire_binding()),
                (7, &their_view),
                (8, buffers.moving.as_entire_binding()),
                (0, buffers.places.as_entire_binding()),
                (9, &carrier.still),
                (37, buffers.frame.as_entire_binding()),
            )),
        )
    });
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "virtual_shadows");

    let encoder = ctx.command_encoder();
    encoder.clear_buffer(&buffers.requests, 0, None);
    encoder.clear_buffer(&buffers.places, 0, None);
    encoder.clear_buffer(&buffers.moving, 0, None);
    encoder.clear_buffer(&buffers.lists, 0, Some(COUNTERS * 4));
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("virtual_shadow_pages"), timestamp_writes: None });
        pass.set_bind_group(0, &buffers.group, &[]);
        pass.set_bind_group(1, &view_group, &[view_offset.offset]);
        pass.set_pipeline(mark);
        pass.set_immediates(0, bytemuck::bytes_of(&[0u32, 0]));
        pass.dispatch_workgroups(extracted.viewport.z.div_ceil(8), extracted.viewport.w.div_ceil(8), 1);
        pass.set_pipeline(coarse);
        pass.dispatch_workgroups(1, 1, 1);
        pass.set_pipeline(keep);
        pass.dispatch_workgroups(buffers.pool_pages.div_ceil(64), 1, 1);
        // The wide levels first: when a frame cannot draw everything, what is left out has a
        // wider page to fall back on.
        pass.set_pipeline(allocate);
        for level in (0..LEVELS as u32).rev() {
            pass.set_immediates(0, bytemuck::bytes_of(&[level, 0]));
            pass.dispatch_workgroups(LEVEL_PAGES * LEVEL_PAGES / 64, 1, 1);
        }
        // What moves, in the levels near the camera.
        if moves {
            pass.set_pipeline(allocate_moving);
            // The level the finer ones are filled from first, then the wide levels, where
            // only what moves by itself has pages: when the pages run out they are not
            // the ones to go without.
            let first = shadows.moving_first;
            for level in std::iter::once(first).chain((0..LEVELS as u32).rev().filter(|level| *level != first)) {
                pass.set_immediates(0, bytemuck::bytes_of(&[level, 0]));
                pass.dispatch_workgroups(LEVEL_PAGES * LEVEL_PAGES / 64, 1, 1);
            }
        }
        pass.set_pipeline(coarser);
        // The tables of what stands still, then those of what moves.
        let tables = if moves { 2 * LEVELS as u32 } else { LEVELS as u32 };
        for mip in 1..=7u32 {
            let side = LEVEL_PAGES >> mip;
            pass.set_immediates(0, bytemuck::bytes_of(&[mip, 0]));
            pass.dispatch_workgroups((tables * side * side).div_ceil(64), 1, 1);
        }
    }

    // The requests as the pixels made them, for the main world.
    ctx.command_encoder().copy_buffer_to_buffer(&buffers.requests, 0, &buffers.asked, 0, Some(REQUEST_WORDS * 4));

    // Facet's clusters, into the places of the frame. (`r.shadows.virtual_debug` 16: without
    // them, to see what Bevy's meshes cast by themselves.)
    let drew = (settings.debug & 16) != 0
        || shadows.active.as_ref().is_some_and(|(_, levels)| {
            let targets = VirtualTargets { camera: entity, levels, frame: &buffers.frame, places: &buffers.places, scratch: &buffers.scratch };
            casters.draw(&mut ctx, &targets)
        });

    let encoder = ctx.command_encoder();
    let square_instances = squares * square_pages * square_pages;
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("virtual_shadow_finish"), timestamp_writes: None });
        pass.set_bind_group(0, &buffers.group, &[]);
        if drew {
            pass.set_pipeline(finish);
            pass.set_immediates(0, bytemuck::bytes_of(&[shadows.meshes_later as u32, 0]));
            pass.dispatch_workgroups(buffers.places_in_frame.div_ceil(64), 1, 1);
        }
        if square_instances > 0 {
            pass.set_pipeline(whole);
            pass.dispatch_workgroups(square_instances.div_ceil(64), 1, 1);
        }
        pass.set_pipeline(waiting);
        pass.dispatch_workgroups((REQUEST_WORDS as u32).div_ceil(64), 1, 1);
    }
    if let Some((theirs, layers)) = &shadows.copy {
        let size = Extent3d { width: carrier.side, height: carrier.side, depth_or_array_layers: *layers };
        encoder.copy_texture_to_texture(theirs.as_image_copy(), carrier.texture.as_image_copy(), size);
    }
    let still_layers = carrier.still_layers as usize;
    for (layer, target) in carrier.pool.iter().enumerate() {
        // The layers of what moves, after all those they read.
        if layer >= still_layers {
            let Some(resolve_moving) = &resolve_moving else { break };
            let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("virtual_shadow_resolve_moving"),
                color_attachments: &[],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: target,
                    depth_ops: Some(Operations { load: LoadOp::Load, store: StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, resolve_moving, &[]);
            pass.set_render_pipeline(moving);
            pass.set_immediates(0, bytemuck::bytes_of(&[layer as u32, 0]));
            pass.draw(0..6, 0..buffers.moving_pages);
            continue;
        }
        let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("virtual_shadow_resolve"),
            color_attachments: &[],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: target,
                depth_ops: Some(Operations { load: LoadOp::Load, store: StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &resolve, &[]);
        // Each pipeline is told which layer this is, once it is set.
        let layer = [layer as u32, 0];
        if drew {
            pass.set_render_pipeline(drawn);
            pass.set_immediates(0, bytemuck::bytes_of(&layer));
            pass.draw(0..6, 0..buffers.places_in_frame);
        }
        if square_instances > 0 {
            pass.set_render_pipeline(square);
            pass.set_immediates(0, bytemuck::bytes_of(&layer));
            pass.draw(0..6, 0..square_instances);
        }
        if layer[0] == 0 {
            pass.set_render_pipeline(table);
            pass.set_immediates(0, bytemuck::bytes_of(&layer));
            pass.draw(0..6, 0..RESERVED);
        }
    }
    if moves {
        let mut pass = ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("virtual_shadow_clear_moving"), timestamp_writes: None });
        pass.set_bind_group(0, &resolve, &[]);
        pass.set_pipeline(clear_moving);
        pass.set_immediates(0, bytemuck::bytes_of(&[0u32, 0]));
        pass.dispatch_workgroups(PAGE / 8, PAGE / 8, buffers.moving_pages);
    }
    let (lists, requests, asked) = (buffers.lists.clone(), buffers.requests.clone(), buffers.asked.clone());
    buffers.report.copy(&mut ctx, |ctx, destination| {
        ctx.command_encoder().copy_buffer_to_buffer(&lists, 0, destination, 0, Some(COUNTERS * 4));
        ctx.command_encoder().copy_buffer_to_buffer(&requests, 0, destination, COUNTERS * 4, Some(REQUEST_WORDS * 4));
        ctx.command_encoder().copy_buffer_to_buffer(&asked, 0, destination, (COUNTERS + REQUEST_WORDS) * 4, Some(REQUEST_WORDS * 4));
    });
    span.end(ctx.command_encoder());
}

/// What the GPU says of a frame, a frame or two later: the pages that wait for Bevy's meshes,
/// for the main world, and with `r.shadows.virtual_stats` the counters in the log, every two
/// seconds or so.
fn read_report(mut shadows: ResMut<VirtualShadows>, settings: Res<VirtualShadowSettings>, reports: Res<Reports>, device: Res<RenderDevice>) {
    let shadows = &mut *shadows;
    let Some(buffers) = &mut shadows.buffers else { return };
    let Some(bytes) = buffers.report.poll(&device).pop() else { return };
    if bytes.len() < ((COUNTERS + 2 * REQUEST_WORDS) * 4) as usize {
        return;
    }
    let words: &[u32] = bytemuck::cast_slice(&bytes);
    let (counters, pages) = words.split_at(COUNTERS as usize);
    let (waiting, asked) = pages.split_at(REQUEST_WORDS as usize);
    if let Ok(mut report) = reports.0.lock() {
        *report = Some(Report { serial: counters[9], waiting: waiting.to_vec(), asked: asked[..REQUEST_WORDS as usize].to_vec() });
    }
    if !settings.stats || shadows.frame.wrapping_sub(shadows.told) < 120 {
        return;
    }
    shadows.told = shadows.frame;
    info!(
        "virtual shadows: {} pages asked for, {} kept, {} drawn, {} wait for a place, {} without memory; Bevy's meshes are in {}, came into {} in this frame, {} wait for them; {} of {} pages free or to take; {} of {} pages for what moves",
        counters[5],
        counters[8],
        counters[4].min(buffers.places_in_frame),
        counters[7],
        counters[6],
        counters[12],
        counters[11],
        counters[10],
        counters[0] + counters[1] + counters[2],
        buffers.pool_pages,
        counters[13],
        buffers.moving_pages,
    );
    debug_assert_eq!(counters[10], waiting.iter().map(|bits| bits.count_ones()).sum::<u32>());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_have_no_access_conflicts() {
        // `extract_settings` reads the main world, which a test has not: it takes one
        // resource of each world and nothing else.
        let mut world = World::new();
        IntoSystem::into_system(mark_the_sun).initialize(&mut world);
        IntoSystem::into_system(prepare).initialize(&mut world);
        IntoSystem::into_system(read_report).initialize(&mut world);
        IntoSystem::into_system(init_pipelines).initialize(&mut world);
    }

    #[test]
    fn the_frame_is_laid_out_as_the_shaders_read_it() {
        assert_eq!(size_of::<GpuLevel>(), 32);
        // A multiple of 16, as the shader counts it.
        assert_eq!(size_of::<GpuFrame>(), 1232);
        assert_eq!(std::mem::offset_of!(GpuFrame, levels), 144);
        assert_eq!(std::mem::offset_of!(GpuFrame, params), 656);
        assert_eq!(size_of::<GpuSquare>(), 16);
        assert_eq!(size_of::<GpuPage>(), 32);
        // The words of a level: its table and the seven coarser ones.
        assert_eq!((0..8).map(|mip| u64::from((LEVEL_PAGES >> mip) * (LEVEL_PAGES >> mip))).sum::<u64>(), LEVEL_WORDS);
    }

    #[test]
    fn the_lighting_gets_the_levels_as_codes() {
        let mut clipmap = clipmap::Clipmap::default();
        let levels = clipmap.update(Vec3::new(-300.0, 45.0, 12.0), Quat::from_rotation_x(-0.8), 0.001);
        let frame = GpuFrame::new(&levels, Vec3::ZERO, 0.001, 0.5, [1.5, 2.0]);
        assert!(frame.params.iter().all(|code| *code <= clipmap::CODE));
        assert_eq!(frame.params[12], (8.5f32 * 65536.0) as u32);
        for (index, level) in levels.levels.iter().enumerate() {
            let at = 16 + index * 8;
            assert_eq!(frame.params[at] as i32 - CODE_ZERO, level.anchor_page.x);
            assert_eq!(frame.params[at + 3] as i32 - CODE_ZERO, level.window.y);
            // What the shader makes of the codes is what the rasters were given.
            let offset = frame.params[at + 4] as f32 * ((clipmap::texel(index) as f32 * PAGE as f32) / clipmap::CODE as f32);
            assert!((offset - frame.levels[index].offset[0]).abs() <= f32::EPSILON * offset.abs() * 4.0, "level {index}");
            assert_eq!(frame.params[at + 6] as f32 / clipmap::CODE as f32, frame.levels[index].depth);
        }
    }

    /// The numbers of the lighting go through texels of a depth texture: what `table_fragment`
    /// writes and `vsm_code` reads, with the sums of the shaders in the floats of the shaders.
    #[test]
    fn a_code_comes_back_from_its_texel() {
        let written = |code: u32| code as f32 / 16777216.0;
        let read = |texel: f32| (texel * 16777216.0) as u32;
        let near = |code: u32| code.saturating_sub(300)..=(code + 300).min(clipmap::CODE);
        for code in near(0).chain(near(1 << 13)).chain(near(CODE_ZERO as u32)).chain(near(CODE_ZERO as u32 + 100_000)).chain(near(clipmap::CODE)) {
            assert_eq!(read(written(code)), code);
        }
        // The formulas above are those of the shaders.
        assert!(include_str!("sample.wesl").contains("return u32(textureLoad(view_bindings::directional_shadow_textures, at.xy, at.z, 0) * 16777216.0);"));
        assert!(include_str!("resolve.wesl").contains("return f32(code) / 16777216.0;"));
    }

    /// A shader with what it imports put in front of it by hand, as the tests of the others do.
    fn shader(source: &str) -> String {
        let source: String = source.lines().filter(|line| !line.starts_with("import ")).map(|line| format!("{line}\n")).collect();
        format!("struct View {{ viewport: vec4<f32>, world_from_clip: mat4x4<f32> }}\n{}\n{source}", include_str!("frame.wesl"))
    }

    #[test]
    fn the_shaders_are_valid() {
        // `resolve.wesl` as the pipeline of the pages of what moves gets it: with everything.
        let resolve = include_str!("resolve.wesl").replace("@if(MOVING)", "");
        for (name, source) in [("pages", include_str!("pages.wesl")), ("resolve", resolve.as_str())] {
            let source = shader(source);
            let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{name}: {}", error.emit_to_string(&source)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        }
    }

    #[test]
    fn the_shader_of_the_lighting_is_valid() {
        // As it goes into Bevy's `shadows.wesl`: after the filter of the sun of the cascades,
        // whose samples it shares.
        let source = format!(
            "struct Globals {{ frame_count: u32 }}
            struct View {{ clip_from_view: mat4x4<f32>, viewport: vec4<f32>, world_position: vec3<f32>, mip_bias: f32 }}
            @group(0) @binding(0) var directional_shadow_textures: texture_depth_2d_array;
            @group(0) @binding(1) var directional_shadow_textures_comparison_sampler: sampler_comparison;
            @group(0) @binding(2) var<uniform> globals: Globals; @group(0) @binding(3) var<uniform> view: View;
            const PI_2: f32 = 6.2831855; fn interleaved_gradient_noise(at: vec2<f32>, frame: u32) -> f32 {{ return at.x; }}
            fn sample_shadow_map_castano_thirteen(at: vec2<f32>, depth: f32, layer: i32) -> f32 {{ return depth; }}\n{}\n{}",
            include_str!("../shaders/sun_shadow.wesl").replace("view_bindings::", "").replace("utils::", ""),
            include_str!("sample.wesl").replace("view_bindings::", "").replace("utils::", "")
        );
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }

    #[test]
    fn the_lighting_picks_levels_as_the_marking_does() {
        let body = |source: &str| {
            let start = source.find("fn vsm_level_of").expect("the function");
            source[start..start + source[start..].find("\n}\n").expect("its end")].to_owned()
        };
        assert_eq!(body(include_str!("frame.wesl")), body(include_str!("sample.wesl")));
    }
}
