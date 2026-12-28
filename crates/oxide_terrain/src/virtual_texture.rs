//! Draws the runtime virtual texture of the ground: the layers of the terrain the camera is
//! on, seen from above. Its look goes in the pages that are seen
//! ([`oxide_render::ground_pages`]), its shape in the levels around the camera, a strip at a
//! time ([`oxide_render::ground`]).
//!
//! There is one ground, for the first camera of the scene: the other views (shadows,
//! captures, reflections) read the same one, so that the ground has the same shape for
//! all. Without anything that needs it ([`wanted`]) there are no textures and nothing is
//! drawn.

use crate::render::{SceneCamera, TerrainGpus, TerrainMaterial, tallest_canopy};
use crate::store::{Terrain, Terrains, normalize};
use bevy::core_pipeline::schedule::camera_driver;
use bevy::pbr::{MATERIAL_BIND_GROUP_INDEX, PreparedMaterial};
use bevy::prelude::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::erased_render_asset::ErasedRenderAssets;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::globals::{GlobalsBuffer, GlobalsUniform};
use bevy::render::material_bind_groups::MaterialBindGroupAllocators;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{storage_buffer_read_only_sized, uniform_buffer, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderGraph, RenderGraphSystems, RenderQueue};
use bevy::render::storage::{GpuShaderBuffer, ShaderBuffer};
use bevy::render::sync_world::MainEntity;
use bevy::render::texture::GpuImage;
use bevy::render::view::{ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::render_phase::TrackedRenderPass;
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::shader::ShaderDefVal;
use bytemuck::{Pod, Zeroable};
use oxide_render::ground::{Clipmap, GpuGround, GroundReaders, GroundTexture, HEIGHT_FORMAT, LEVELS, REACH, RELIEF_FORMAT};
use oxide_render::ground_pages::{
    AtlasSize, GpuGroundPages, GroundPages, PAGE_FORMATS, PAGE_TARGET_SIDE, PagesChanged, PagesView, SLOT, nominal_distance,
};
use oxide_render::ground_writers::{GroundWriters, WriterAssets, WriterPass};
use oxide_protocol::terrain::{CHUNK_QUADS, TerrainDef};
use oxide_protocol::visualization::Visualization;
use oxide_render::scalability::RenderScalability;
use oxide_render::visualize::ActiveVisualization;
use std::any::TypeId;

pub(crate) struct VirtualTexturePlugin;

impl Plugin for VirtualTexturePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CurrentGround>().add_plugins(ExtractResourcePlugin::<CurrentGround>::default());
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<GroundEdits>()
            .init_resource::<Drawn>()
            .add_systems(Render, forget_edits.in_set(RenderSystems::Cleanup))
            .add_systems(RenderGraph, draw_ground.in_set(RenderGraphSystems::Render).before(camera_driver));
    }
}

/// The ground of this frame, for who draws it and for who gives it a shape.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct CurrentGround(pub Option<Ground>);

#[derive(Clone)]
pub(crate) struct Ground {
    pub terrain: Entity,
    camera: Entity,
    /// The camera in the space of the terrain.
    pub eye: Vec3,
    /// Its shape is drawn in the levels around the camera. Otherwise only the place of the
    /// camera is told: the woods far from it rise in the place of their trees.
    shaped: bool,
    /// The pages of its look.
    pages: Option<Pages>,
    /// Metres from the camera where the relief begins to go flat, and where it is. Without
    /// relief there is no end.
    pub relief: Option<Vec2>,
    world_from_local: Mat4,
    /// What is drawn: the layers for normal meshes, which do not read this texture.
    material: AssetId<TerrainMaterial>,
    shader: Handle<Shader>,
    /// Changes with the grid of the terrain.
    generation: u64,
}

impl Ground {
    /// Whether what draws over the layers has somewhere to draw.
    pub fn has_pages(&self) -> bool {
        self.pages.is_some()
    }
}

/// The look of the ground in pages.
#[derive(Clone, Copy, PartialEq)]
struct Pages {
    /// The ground they cover, in metres in the space of the terrain.
    area: Rect,
    /// Metres per texel of the finest level.
    texel: f32,
    atlas: AtlasSize,
    /// The terrain reads them in place of its layers.
    terrain_reads: bool,
    /// Pages drawn in a frame, at most.
    budget: usize,
    /// The view mode, as `GROUND_VIEW_*` in the shader (0: none).
    view: u32,
}

/// Whether something reads the shape of the ground of this terrain: the relief near the
/// camera, or what blends with it.
fn wants_shape(def: &TerrainDef, displacement: bool, blends: bool) -> bool {
    displacement && def.relief() > 0.0 || blends
}

/// The number of a view mode of the virtual texture in the shaders (`GROUND_VIEW_*`).
fn view_of(view: Option<Visualization>) -> u32 {
    match view {
        Some(Visualization::VirtualTexturePages) => 1,
        Some(Visualization::VirtualTextureLevels) => 2,
        Some(Visualization::VirtualTextureMissing) => 3,
        _ => 0,
    }
}

/// Picks the terrain and the camera, and makes the textures when they are needed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn choose_ground(
    terrains: Res<Terrains>,
    gpus: Res<TerrainGpus>,
    scalability: Option<Res<RenderScalability>>,
    scene: Query<(Entity, &Terrain, &GlobalTransform, &InheritedVisibility)>,
    cameras: Query<(Entity, &Camera, &GlobalTransform), SceneCamera>,
    (active, readers): (Option<Res<ActiveVisualization>>, Option<Res<GroundReaders>>),
    mut current: ResMut<CurrentGround>,
    texture: Option<ResMut<GroundTexture>>,
    mut images: ResMut<Assets<Image>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
) {
    let Some(mut texture) = texture else { return };
    let settings = scalability.map(|s| s.terrain.clone()).unwrap_or_default();
    let view = view_of(active.and_then(|active| active.0));
    let read_by_materials = readers.is_some_and(|readers| readers.0);
    let camera = cameras.iter().filter(|(_, camera, _)| camera.is_active).min_by_key(|(entity, camera, _)| (camera.order, *entity));
    current.0 = camera.and_then(|(camera, _, eye)| {
        scene
            .iter()
            .filter(|(.., visible)| visible.get())
            .filter_map(|(entity, terrain, transform, _)| {
                let path = normalize(&terrain.asset);
                let (state, gpu) = (terrains.get(&path)?, gpus.terrains.get(&path)?);
                let eye = transform.affine().inverse().transform_point3(eye.translation());
                let scale = state.scale();
                let (a, b) = (scale.origin, scale.to_local((state.data().size - 1).as_vec2()));
                let away = eye.truncate().distance(eye.truncate().clamp(a.min(b), a.max(b)));
                let def = state.def();
                let blends = read_by_materials || def.foliage.iter().any(|kind| kind.ground_blend > 0.0);
                // Farther than this not even the last level reaches it.
                let shaped = wants_shape(def, settings.displacement, blends) && away < REACH * (1 << LEVELS) as f32 * 0.5;
                // The layers that change by themselves cannot be drawn once.
                let terrain_reads = settings.virtual_texture && def.virtual_texture.enabled && !gpu.changes;
                let pages = (terrain_reads || blends || view != 0).then(|| {
                    let whole = Rect::from_corners(a, b);
                    let texture = &def.virtual_texture;
                    let area = texture.area.map_or(whole, |[x0, y0, x1, y1]| Rect::new(x0, y0, x1, y1).intersect(whole));
                    let mib = if texture.memory > 0 { texture.memory } else { settings.virtual_texture_mib };
                    Pages {
                        area,
                        texel: texture.texel_size,
                        atlas: AtlasSize::new(mib, settings.virtual_texture_compression),
                        terrain_reads,
                        budget: settings.virtual_texture_pages as usize,
                        view,
                    }
                });
                let pages = pages.filter(|pages| pages.area.width() > 0.0 && pages.area.height() > 0.0);
                if !shaped && pages.is_none() && tallest_canopy(def) <= 0.0 {
                    return None;
                }
                // More chunks than these would be too many patches (`MAX_PATCHES`).
                let end = settings.displacement_distance.clamp(1.0, 4.0 * CHUNK_QUADS as f32 * scale.spacing);
                let ground = Ground {
                    terrain: entity,
                    camera,
                    eye,
                    shaped,
                    pages,
                    relief: (shaped && settings.displacement && def.relief() > 0.0).then_some(Vec2::new(end * 0.6, end)),
                    world_from_local: transform.to_matrix(),
                    material: gpu.proxy_material.id(),
                    shader: gpu.shader.clone()?,
                    generation: state.generation,
                };
                Some((away, ground))
            })
            .min_by(|(a, _), (b, _)| a.total_cmp(b))
            .map(|(_, ground)| ground)
    });
    let ground = current.0.as_ref();
    let size = if ground.is_some_and(|ground| ground.shaped) { settings.virtual_texture_size.clamp(256, 4096).next_power_of_two() } else { 1 };
    let atlas = ground.and_then(|ground| ground.pages).map_or(AtlasSize::NONE, |pages| pages.atlas);
    if (texture.size, texture.atlas) != (size, atlas) {
        *texture = GroundTexture::new(size, atlas, &mut images, &mut buffers);
    }
}

/// Where the terrains changed in this frame, in metres in their space.
#[derive(Resource, Default)]
pub(crate) struct GroundEdits(pub Vec<Rect>);

fn forget_edits(mut edits: ResMut<GroundEdits>) {
    edits.0.clear();
}

/// `VirtualGround` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuVirtualGround {
    world_from_local: Mat4,
    local_from_world: Mat4,
    /// 1, or 0 when the ground is not given its relief.
    relief: f32,
    unused: [f32; 3],
}

/// `VirtualPiece` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuPiece {
    first: UVec2,
    size: UVec2,
    origin: IVec2,
    texel: f32,
    texels: u32,
    dist: f32,
    unused: [f32; 3],
}

/// What the textures hold of.
#[derive(Clone, Copy, PartialEq)]
struct Subject {
    terrain: Entity,
    generation: u64,
    textures: AssetId<Image>,
}

/// The two things the layers are drawn for: their shape and their look.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Shape,
    Look,
}

/// The pipelines of a shader, by [`Kind`].
type Both = [CachedRenderPipelineId; 2];

#[derive(Resource, Default)]
struct Drawn {
    clipmap: Clipmap,
    subject: Option<Subject>,
    /// The place of the camera was told without a ground.
    told: bool,
    /// What the ground looks like: when one of these changes it is all drawn again.
    look: Option<(BindGroupId, Both, Mat4, bool)>,
    material: Option<BindGroup>,
    pipelines: Option<Both>,
    /// The ones of the last shader asked for, until they are ready.
    next: Option<(AssetId<Shader>, Both)>,
    /// One pair per level.
    targets: Vec<[TextureView; 2]>,
}

fn view_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "ground_view",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (uniform_buffer::<ViewUniform>(true), uniform_buffer::<GlobalsUniform>(false)),
        ),
    )
}

fn pieces_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "ground_pieces",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX_FRAGMENT,
            (uniform_buffer_sized(false, None), storage_buffer_read_only_sized(false, None)),
        ),
    )
}

fn empty_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new("ground_empty", &[])
}

fn pipeline(shader: Handle<Shader>, material: BindGroupLayoutDescriptor, kind: Kind) -> RenderPipelineDescriptor {
    let mut shader_defs: Vec<ShaderDefVal> = vec![
        "TERRAIN_VIRTUAL".into(),
        "TERRAIN_PROXY".into(),
        // `globals` is where the prepass has it.
        "PREPASS_PIPELINE".into(),
        ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), MATERIAL_BIND_GROUP_INDEX as u32),
    ];
    if kind == Kind::Look {
        shader_defs.push("TERRAIN_PAGES".into());
    }
    let formats: &[TextureFormat] = if kind == Kind::Look { &PAGE_FORMATS } else { &[RELIEF_FORMAT, HEIGHT_FORMAT] };
    let targets = formats.iter().map(|&format| Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })).collect();
    RenderPipelineDescriptor {
        label: Some(if kind == Kind::Look { "ground_pages" } else { "ground_virtual_texture" }.into()),
        layout: vec![view_layout(), pieces_layout(), empty_layout(), material],
        vertex: VertexState {
            shader: shader.clone(),
            shader_defs: shader_defs.clone(),
            entry_point: Some("virtual_vertex".into()),
            ..default()
        },
        primitive: PrimitiveState { topology: PrimitiveTopology::TriangleStrip, ..default() },
        fragment: Some(FragmentState {
            shader,
            shader_defs,
            entry_point: Some("virtual_fragment".into()),
            targets,
            ..default()
        }),
        ..default()
    }
}

/// Views of the layers of the textures, to draw in.
fn targets(texture: &GroundTexture, images: &RenderAssets<GpuImage>) -> Option<Vec<[TextureView; 2]>> {
    let ready = [images.get(&texture.relief)?, images.get(&texture.height)?];
    let view = |image: &GpuImage, level: u32| {
        image.texture.create_view(&TextureViewDescriptor {
            label: Some("ground_level"),
            dimension: Some(TextureViewDimension::D2),
            base_array_layer: level,
            array_layer_count: Some(1),
            ..default()
        })
    };
    Some((0..LEVELS as u32).map(|level| std::array::from_fn(|i| view(ready[i], level))).collect())
}

/// What drawing in the frame needs.
struct Ready<'a> {
    pipelines: [&'a RenderPipeline; 2],
    view_group: BindGroup,
    view: u32,
    empty: BindGroup,
    material: BindGroup,
}

#[allow(clippy::too_many_arguments)]
fn draw_ground(
    current: Option<Res<CurrentGround>>,
    texture: Option<Res<GroundTexture>>,
    images: Res<RenderAssets<GpuImage>>,
    buffers: Res<RenderAssets<GpuShaderBuffer>>,
    materials: Res<ErasedRenderAssets<PreparedMaterial>>,
    allocators: Res<MaterialBindGroupAllocators>,
    cache: Res<PipelineCache>,
    views: Query<(&MainEntity, &ViewUniformOffset)>,
    (view_uniforms, globals): (Res<ViewUniforms>, Res<GlobalsBuffer>),
    queue: Res<RenderQueue>,
    (edits, writers, writer_assets): (Res<GroundEdits>, Option<Res<GroundWriters>>, WriterAssets),
    (mut drawn, mut pages, mut over): (ResMut<Drawn>, ResMut<GroundPages>, ResMut<WriterPass>),
    mut ctx: RenderContext,
) {
    let (Some(current), Some(texture)) = (current, texture) else { return };
    let Some(params) = buffers.get(&texture.params) else { return };
    let Some(ground) = &current.0 else {
        if drawn.subject.is_some() || drawn.told {
            queue.write_buffer(&params.buffer, 0, bytemuck::bytes_of(&GpuGround::NONE));
            *drawn = default();
            pages.clear();
            over.clear();
        }
        return;
    };
    let drawn = &mut *drawn;
    if !ground.shaped && ground.pages.is_none() {
        let params_now = GpuGround {
            local_from_world: ground.world_from_local.inverse(),
            world_from_local: ground.world_from_local,
            eye: ground.eye,
            ..GpuGround::NONE
        };
        queue.write_buffer(&params.buffer, 0, bytemuck::bytes_of(&params_now));
        *drawn = default();
        pages.clear();
        over.clear();
        // Something else than a ground to take away when there will be none.
        drawn.told = true;
        return;
    }
    let subject = Subject { terrain: ground.terrain, generation: ground.generation, textures: texture.color.id() };
    if drawn.subject != Some(subject) {
        let Some(targets) = targets(&texture, &images) else { return };
        drawn.targets = targets;
        drawn.subject = Some(subject);
        drawn.look = None;
        drawn.clipmap.clear(texture.size);
        pages.clear();
        over.clear();
    }

    // The layers and their shader: while the new ones are on their way the ones before stay.
    if let Some(prepared) = materials.get(ground.material) {
        if drawn.next.is_none_or(|(shader, _)| shader != ground.shader.id())
            && let Some(layout) = prepared.properties.material_layout.clone()
        {
            let queue = |kind| cache.queue_render_pipeline(pipeline(ground.shader.clone(), layout.clone(), kind));
            drawn.next = Some((ground.shader.id(), [Kind::Shape, Kind::Look].map(queue)));
        }
        let group = allocators
            .get(&TypeId::of::<TerrainMaterial>())
            .and_then(|allocator| allocator.get(prepared.binding.group))
            .and_then(|slab| slab.bind_group().cloned());
        if let Some((_, next)) = drawn.next
            && next.iter().all(|&id| cache.get_render_pipeline(id).is_some())
            && group.is_some()
        {
            drawn.pipelines = Some(next);
            drawn.material = group;
        }
    }
    let view = views.iter().find(|(entity, _)| entity.id() == ground.camera).map(|(_, offset)| offset.offset);
    let device = ctx.render_device().clone();
    let layout = |descriptor: BindGroupLayoutDescriptor| cache.get_bind_group_layout(&descriptor);
    let ready = (|| {
        let [shape, look] = drawn.pipelines?;
        let bindings = (view_uniforms.uniforms.binding()?, globals.buffer.binding()?);
        Some(Ready {
            pipelines: [cache.get_render_pipeline(shape)?, cache.get_render_pipeline(look)?],
            view_group: device.create_bind_group("ground_view", &layout(view_layout()), &BindGroupEntries::sequential(bindings)),
            view: view?,
            empty: device.create_bind_group("ground_empty", &layout(empty_layout()), &[]),
            material: drawn.material.clone()?,
        })
    })();

    if let (Some(ready), Some(both)) = (ready, drawn.pipelines) {
        let look = (ready.material.id(), both, ground.world_from_local, ground.relief.is_some());
        let other = drawn.look.replace(look).is_some_and(|before| before != look);
        if other {
            drawn.clipmap.refresh();
        }
        let uniform = GpuVirtualGround {
            world_from_local: ground.world_from_local,
            local_from_world: ground.world_from_local.inverse(),
            relief: if ground.relief.is_some() { 1.0 } else { 0.0 },
            unused: [0.0; 3],
        };
        let uniform = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("ground_virtual_texture"),
            contents: bytemuck::bytes_of(&uniform),
            usage: BufferUsages::UNIFORM,
        });
        let group_of = |pieces: &[GpuPiece]| {
            let pieces = device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("ground_pieces"),
                contents: bytemuck::cast_slice(pieces),
                usage: BufferUsages::STORAGE,
            });
            device.create_bind_group(
                "ground_pieces",
                &layout(pieces_layout()),
                &BindGroupEntries::sequential((uniform.as_entire_binding(), pieces.as_entire_binding())),
            )
        };
        if ground.shaped {
            draw_shape(&mut ctx, drawn, ground, &texture, &edits.0, &ready, &group_of);
        }
        if let Some(wanted) = &ground.pages
            && pages.ready(&device, &cache, wanted.atlas.compressed)
            && let (Some(color), Some(normal), Some(surface)) = (images.get(&texture.color), images.get(&texture.normal), images.get(&texture.surface))
        {
            let atlas = [&color.texture, &normal.texture, &surface.texture];
            let moved = over.prepare(&writers.map(|writers| writers.clone()).unwrap_or_default(), &writer_assets, &device, &cache);
            let changed = PagesChanged { ground: &edits.0, over: &moved, everything: other };
            draw_pages(&mut ctx, &mut pages, &mut over, ground, wanted, changed, &ready, &group_of, (&cache, atlas));
        }
    }

    let finest = drawn.clipmap.finest();
    let mut gpu_pages = pages.write_table(&queue, &params.buffer);
    match &ground.pages {
        Some(wanted) => {
            gpu_pages.terrain_reads = u32::from(wanted.terrain_reads && gpu_pages != GpuGroundPages::NONE);
            gpu_pages.view = wanted.view;
        }
        None => gpu_pages = GpuGroundPages::NONE,
    }
    let params_now = GpuGround {
        local_from_world: ground.world_from_local.inverse(),
        world_from_local: ground.world_from_local,
        eye: ground.eye,
        size: texture.size as f32,
        relief: ground.relief.unwrap_or(GpuGround::NONE.relief),
        finest: finest as f32,
        // Without a picture of this frame's place there is nothing to read.
        levels: if ground.shaped && finest < LEVELS && drawn.look.is_some() { LEVELS as f32 } else { 0.0 },
        pages: gpu_pages,
    };
    queue.write_buffer(&params.buffer, 0, bytemuck::bytes_of(&params_now));
}

fn begin<'a>(ctx: &'a mut RenderContext, label: &'static str, targets: &[TextureView]) -> TrackedRenderPass<'a> {
    let attachments: Vec<_> = targets
        .iter()
        .map(|view| {
            Some(RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: Operations { load: LoadOp::Load, store: StoreOp::Store } })
        })
        .collect();
    ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some(label),
        color_attachments: &attachments,
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

impl Ready<'_> {
    fn bind<'a>(&'a self, pass: &mut TrackedRenderPass<'a>, kind: Kind, pieces: &'a BindGroup) {
        pass.set_render_pipeline(self.pipelines[kind as usize]);
        pass.set_bind_group(0, &self.view_group, &[self.view]);
        pass.set_bind_group(1, pieces, &[]);
        pass.set_bind_group(2, &self.empty, &[]);
        pass.set_bind_group(MATERIAL_BIND_GROUP_INDEX, &self.material, &[]);
    }
}

/// The strips of the levels around the camera that came into view.
fn draw_shape(
    ctx: &mut RenderContext,
    drawn: &mut Drawn,
    ground: &Ground,
    texture: &GroundTexture,
    edits: &[Rect],
    ready: &Ready,
    group_of: &dyn Fn(&[GpuPiece]) -> BindGroup,
) {
    let works = drawn.clipmap.follow(ground.eye.truncate(), edits, 1);
    if works.is_empty() {
        return;
    }
    let mut pieces = Vec::new();
    let mut passes = Vec::new();
    for work in &works {
        let first = pieces.len() as u32;
        let texel = texture.texel(work.level);
        pieces.extend(work.pieces.iter().map(|piece| GpuPiece {
            first: piece.min,
            size: piece.size,
            origin: work.origin,
            texel,
            texels: texture.size,
            // The shape is the same from everywhere.
            dist: 0.0,
            unused: [0.0; 3],
        }));
        passes.push((work.level, first..pieces.len() as u32));
    }
    let group = group_of(&pieces);
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "ground_virtual_texture");
    for (level, instances) in passes {
        let mut pass = begin(ctx, "ground_virtual_texture", &drawn.targets[level]);
        ready.bind(&mut pass, Kind::Shape, &group);
        pass.draw(0..4, instances);
    }
    span.end(ctx.command_encoder());
}

/// The pages that are seen and are not there, and the ones whose ground changed.
#[allow(clippy::too_many_arguments)]
fn draw_pages(
    ctx: &mut RenderContext,
    pages: &mut GroundPages,
    over: &mut WriterPass,
    ground: &Ground,
    wanted: &Pages,
    changed: PagesChanged,
    ready: &Ready,
    group_of: &dyn Fn(&[GpuPiece]) -> BindGroup,
    (cache, atlas): (&PipelineCache, [&Texture; 3]),
) {
    let view = PagesView { area: wanted.area, texel: wanted.texel, eye: ground.eye.truncate(), camera: ground.camera };
    let draws = pages.plan(view, wanted.atlas, changed, wanted.budget);
    if draws.is_empty() {
        return;
    }
    let Some(targets) = pages.targets().cloned() else { return };
    let pieces: Vec<GpuPiece> = draws
        .iter()
        .map(|draw| GpuPiece {
            first: draw.corner,
            size: UVec2::splat(SLOT),
            origin: draw.first,
            texel: draw.texel,
            texels: PAGE_TARGET_SIDE,
            dist: nominal_distance(draw.texel, draw.level),
            unused: [0.0; 3],
        })
        .collect();
    let group = group_of(&pieces);
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "ground_pages");
    {
        let mut pass = begin(ctx, "ground_pages", &targets);
        ready.bind(&mut pass, Kind::Look, &group);
        pass.draw(0..4, 0..pieces.len() as u32);
    }
    pages.cover(&over.draw(ctx, cache, &draws, &targets, ground.world_from_local));
    span.end(ctx.command_encoder());
    pages.store(ctx, cache, atlas);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_start() {
        let mut world = World::new();
        IntoSystem::into_system(choose_ground).initialize(&mut world);
        IntoSystem::into_system(forget_edits).initialize(&mut world);
        IntoSystem::into_system(draw_ground).initialize(&mut world);
    }

    /// Sizes and places of the fields as the shader reads them.
    #[test]
    fn the_buffers_match_the_shader() {
        assert_eq!(size_of::<GpuVirtualGround>(), 144);
        assert_eq!(size_of::<GpuPiece>(), 48);
        assert_eq!(std::mem::offset_of!(GpuPiece, texel), 24);
        assert_eq!(std::mem::offset_of!(GpuPiece, dist), 32);
    }
}
