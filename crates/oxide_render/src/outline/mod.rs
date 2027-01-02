//! The selection outline of the editor: a line of constant width in pixels
//! around the selected meshes, brighter for the main selection, fainter
//! where they are hidden behind other geometry, and a light highlight on the
//! mesh under the cursor. Only the cameras with [`SelectionOutline`] draw it
//! (the runtime puts it on the editor camera, never on a game camera).
//!
//! It takes three steps a frame, and none while nothing is outlined:
//!
//! 1. **Mask of the meshes** ([`mask`]): after the opaque pass the outlined
//!    meshes are drawn again, with their skinning and morph targets, into a
//!    small integer texture with a depth of its own. Each pixel keeps the
//!    nearest outlined surface: its class (main selection, selection,
//!    highlight) and whether the scene hides it there.
//! 2. **Mask of Facet** (virtual geometry): a full-screen pass reads Facet's
//!    visibility buffer and marks the pixels of the outlined instances, with
//!    their exact depth, in the same mask.
//! 3. **Outline**: after tonemapping and antialiasing a full-screen pass
//!    looks around each pixel, within the width, for the nearest pixel of a
//!    mask region other than its own; the distance gives a soft edge (one
//!    pixel of antialiasing) at any width. It blends over the picture, so the
//!    line has exactly the chosen colour.
//!
//! Facet instances hidden behind other Facet geometry are not in the
//! visibility buffer: their hidden part has no line. The meshes and the
//! visible part of Facet do.

pub(crate) mod mask;

use bevy::anti_alias::fxaa::fxaa;
use bevy::anti_alias::smaa::smaa;
use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::{main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::core_pipeline::upscaling::upscaling;
use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;
use bevy::shader::ShaderDefVal;
use bevy::render::render_resource::binding_types::{
    storage_buffer_read_only_sized, texture_2d, texture_depth_2d, texture_depth_2d_multisampled, texture_storage_2d,
    uniform_buffer_sized,
};
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::camera::primitives::Aabb;
use bevy::math::URect;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::render::view::{ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

use crate::facet::render::FacetViewResources;

/// Format of the mask: the class in the two low bits, bit 2 set where the
/// outlined surface is hidden by the scene.
const MASK_FORMAT: TextureFormat = TextureFormat::R8Uint;
const MASK_DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;

/// On a camera: it draws the selection outline over its picture.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct SelectionOutline {
    /// Colour of the main selection; the other selected meshes take a dimmer shade.
    pub color: Color,
    /// Width in logical pixels.
    pub width: f32,
}

impl Default for SelectionOutline {
    fn default() -> Self {
        Self { color: Color::srgb(1.0, 0.56, 0.12), width: 2.0 }
    }
}

/// How a mesh is outlined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OutlineClass {
    /// The main selection: the brightest line.
    Primary = 1,
    /// The rest of the selection.
    Selected = 2,
    /// Under the cursor: a thin light line, nothing where it is hidden.
    Hovered = 3,
}

/// The entities outlined in this frame: those with a mesh (`Mesh3d`) or a
/// Facet mesh (`FacetMesh3d`, `FacetInstances`), each with its class. Whoever
/// knows the selection fills it (the runtime, from the editor's selection,
/// with the children of the selected entities).
#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub struct OutlineTargets(pub EntityHashMap<OutlineClass>);

impl OutlineTargets {
    /// Sets the class of an entity; a stronger class (the main selection
    /// over the selection, both over the highlight) wins.
    pub fn insert(&mut self, entity: Entity, class: OutlineClass) {
        let slot = self.0.entry(entity).or_insert(class);
        *slot = (*slot).min(class);
    }
}

pub struct OutlinePlugin;

impl Plugin for OutlinePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "outline.wesl");
        embedded_asset!(app, "outline_mask.wesl");
        embedded_asset!(app, "outline_facet.wesl");
        app.init_resource::<OutlineTargets>();
        mask::build(app);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<RenderOutlineTargets>()
            .init_resource::<RenderOutlineBounds>()
            .init_resource::<OutlinePipelines>()
            .add_systems(RenderStartup, init_outline)
            .add_systems(ExtractSchedule, (extract_targets, extract_cameras))
            .add_systems(
                Render,
                (prepare_textures.in_set(RenderSystems::PrepareResources), prepare_pipelines.in_set(RenderSystems::Prepare)),
            )
            .add_systems(
                Core3d,
                (
                    mask_pass
                        .after(main_opaque_pass_3d)
                        .after(crate::facet::render::main_pass::<false>)
                        .before(main_transparent_pass_3d)
                        .in_set(Core3dSystems::MainPass),
                    outline_pass
                        .after(tonemapping)
                        .after(fxaa)
                        .after(smaa)
                        .after(crate::film_grain::film_grain)
                        .before(upscaling)
                        .in_set(Core3dSystems::PostProcess),
                ),
            );
    }
}

/// [`OutlineTargets`] in the render world, by game entity.
#[derive(Resource, Default)]
pub(crate) struct RenderOutlineTargets(pub EntityHashMap<OutlineClass>);

fn extract_targets(
    targets: Extract<Res<OutlineTargets>>,
    bounds: Extract<Query<(&Aabb, &GlobalTransform, Has<SkinnedMesh>)>>,
    mut render: ResMut<RenderOutlineTargets>,
    mut render_bounds: ResMut<RenderOutlineBounds>,
) {
    if targets.is_changed() || render.0.len() != targets.0.len() {
        render.0.clone_from(&targets.0);
    }
    render_bounds.0 = world_bounds(targets.0.keys().map(|entity| bounds.get(*entity).ok()));
}

/// The box around the outlined entities, in world space, every frame since
/// they move. None when one of them has no trustworthy box (a skinned mesh
/// moves out of its own, Facet has none): then the line pass covers the
/// whole view.
#[derive(Resource, Default)]
pub(crate) struct RenderOutlineBounds(Option<(Vec3, Vec3)>);

fn world_bounds<'a>(boxes: impl Iterator<Item = Option<(&'a Aabb, &'a GlobalTransform, bool)>>) -> Option<(Vec3, Vec3)> {
    let mut union: Option<(Vec3, Vec3)> = None;
    for item in boxes {
        let (aabb, transform, skinned) = item?;
        if skinned {
            return None;
        }
        let affine = transform.affine();
        let centre = affine.transform_point3(aabb.center.into());
        let half = affine.matrix3.abs() * Vec3::from(aabb.half_extents);
        let (min, max) = (centre - half, centre + half);
        union = Some(union.map_or((min, max), |(lo, hi)| (lo.min(min), hi.max(max))));
    }
    union
}

fn texture_size(texture: &Texture) -> UVec2 {
    let size = texture.size();
    UVec2::new(size.width, size.height)
}

/// The rectangle of the view, in pixels, that the box covers, grown by
/// `margin`; None when it cannot be told (a corner behind the eye) and an
/// empty one when the box is outside the view.
fn screen_rect(clip_from_world: Mat4, (min, max): (Vec3, Vec3), size: UVec2, margin: f32) -> Option<URect> {
    let mut lo = Vec2::splat(f32::MAX);
    let mut hi = Vec2::splat(f32::MIN);
    for corner in 0..8 {
        let point = Vec3::new(
            if corner & 1 == 0 { min.x } else { max.x },
            if corner & 2 == 0 { min.y } else { max.y },
            if corner & 4 == 0 { min.z } else { max.z },
        );
        let clip = clip_from_world * point.extend(1.0);
        if clip.w <= 1e-4 {
            return None;
        }
        let ndc = clip.truncate().truncate() / clip.w;
        let pixel = Vec2::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * size.as_vec2();
        lo = lo.min(pixel);
        hi = hi.max(pixel);
    }
    let lo = (lo - margin).floor().clamp(Vec2::ZERO, size.as_vec2()).as_uvec2();
    let hi = (hi + margin).ceil().clamp(Vec2::ZERO, size.as_vec2()).as_uvec2();
    Some(URect::from_corners(lo, hi.max(lo)))
}

/// The outline of a view, in pixels of the view.
#[derive(Component, Clone, Copy)]
pub(crate) struct ViewSelectionOutline {
    params: GpuOutline,
}

/// `Outline` in `outline.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
struct GpuOutline {
    /// Linear colours (premultiplied by nothing): main, selected, highlight.
    primary: [f32; 4],
    selected: [f32; 4],
    hovered: [f32; 4],
    /// Width of the selection line and of the highlight, in pixels of the view.
    width: f32,
    hover_width: f32,
    /// Opacity of the line where the outlined surface is hidden.
    hidden: f32,
    /// How far around a pixel the pass looks, in whole pixels.
    reach: i32,
    /// Pixels of the mask for each one of the picture (set by the pass).
    mask_scale: Vec2,
    _pad: Vec2,
}

impl GpuOutline {
    fn new(outline: &SelectionOutline, pixels_per_logical: f32) -> Self {
        let base = outline.color.to_linear();
        let dim = LinearRgba::rgb(base.red * 0.55, base.green * 0.55, base.blue * 0.55);
        let width = (outline.width.clamp(1.0, 5.0) * pixels_per_logical).max(1.0);
        let hover_width = (width * 0.5).max(1.0);
        Self {
            primary: [base.red, base.green, base.blue, 1.0],
            selected: [dim.red, dim.green, dim.blue, 1.0],
            hovered: [0.9, 0.9, 0.9, 0.55],
            width,
            hover_width,
            hidden: 0.4,
            reach: width.ceil() as i32 + 1,
            mask_scale: Vec2::ONE,
            _pad: Vec2::ZERO,
        }
    }
}

fn extract_cameras(
    mut commands: Commands,
    cameras: Extract<Query<(RenderEntity, &Camera, Option<&SelectionOutline>, Option<&crate::view_resolution::ViewResolution>), With<Camera3d>>>,
) {
    for (render_entity, camera, outline, resolution) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        match outline.filter(|_| camera.is_active) {
            Some(outline) => {
                let scale = camera.target_scaling_factor().unwrap_or(1.0) * resolution.map_or(1.0, |r| r.0.clamp(0.1, 1.0));
                entity.insert(ViewSelectionOutline { params: GpuOutline::new(outline, scale) });
            }
            None => {
                entity.remove::<ViewSelectionOutline>();
            }
        }
    }
}

/// The mask of a view and its depth, as big as the view.
#[derive(Component)]
pub(crate) struct OutlineTextures {
    mask: CachedTexture,
    depth: CachedTexture,
}

fn prepare_textures(
    mut commands: Commands,
    views: Query<(Entity, &ExtractedView), With<ViewSelectionOutline>>,
    stale: Query<Entity, (With<OutlineTextures>, Without<ViewSelectionOutline>)>,
    targets: Res<RenderOutlineTargets>,
    device: Res<bevy::render::renderer::RenderDevice>,
    mut cache: ResMut<TextureCache>,
) {
    // A camera that stopped drawing the outline: no mask pass for it.
    for entity in &stale {
        commands.entity(entity).remove::<OutlineTextures>();
    }
    for (entity, view) in &views {
        if targets.0.is_empty() {
            commands.entity(entity).remove::<OutlineTextures>();
            continue;
        }
        let size = view.viewport.zw().max(UVec2::ONE);
        let mut texture = |label: &'static str, format, usage| {
            cache.get(
                &device,
                TextureDescriptor {
                    label: Some(label),
                    size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                },
            )
        };
        let mask = texture("outline_mask", MASK_FORMAT, TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING);
        let depth = texture("outline_mask_depth", MASK_DEPTH_FORMAT, TextureUsages::RENDER_ATTACHMENT);
        commands.entity(entity).insert(OutlineTextures { mask, depth });
    }
}

/// The layouts and shaders of the Facet mask and of the outline.
#[derive(Resource)]
pub(crate) struct OutlineShaders {
    facet_layout: [BindGroupLayoutDescriptor; 2],
    outline_layout: [BindGroupLayoutDescriptor; 2],
    facet_shader: Handle<Shader>,
    outline_shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

/// The pipelines by variant: (multisampled scene depth) for Facet,
/// (format, multisampled) for the outline.
#[derive(Resource, Default)]
pub(crate) struct OutlinePipelines {
    facet: bevy::platform::collections::HashMap<bool, CachedRenderPipelineId>,
    outline: bevy::platform::collections::HashMap<(TextureFormat, bool), CachedRenderPipelineId>,
}

/// A depth texture as the shaders read it, plain or multisampled.
fn scene_depth_entry(multisampled: bool) -> BindGroupLayoutEntryBuilder {
    if multisampled { texture_depth_2d_multisampled() } else { texture_depth_2d() }
}

fn init_outline(mut commands: Commands, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>) {
    let facet_layout = [false, true].map(|multisampled| {
        BindGroupLayoutDescriptor::new(
            "outline_facet",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    texture_storage_2d(TextureFormat::R64Uint, StorageTextureAccess::ReadOnly),
                    storage_buffer_read_only_sized(false, None),
                    storage_buffer_read_only_sized(false, None),
                    scene_depth_entry(multisampled),
                ),
            ),
        )
    });
    let outline_layout = [false, true].map(|multisampled| {
        BindGroupLayoutDescriptor::new(
            "outline",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (texture_2d(TextureSampleType::Uint), scene_depth_entry(multisampled), uniform_buffer_sized(false, None)),
            ),
        )
    });
    commands.insert_resource(OutlineShaders {
        facet_layout,
        outline_layout,
        facet_shader: load_embedded_asset!(asset_server.as_ref(), "outline_facet.wesl"),
        outline_shader: load_embedded_asset!(asset_server.as_ref(), "outline.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

/// Queues the pipelines the outlined views need; the passes only look them
/// up, so that the mask pass can read the whole render world to draw the
/// meshes.
fn prepare_pipelines(
    views: Query<(&ViewTarget, Option<&Msaa>), With<ViewSelectionOutline>>,
    shaders: Option<Res<OutlineShaders>>,
    mut pipelines: ResMut<OutlinePipelines>,
    pipeline_cache: Res<PipelineCache>,
    facet: Option<Res<crate::facet::FacetSupport>>,
) {
    let Some(shaders) = shaders else { return };
    // A card without 64-bit textures cannot even make this pipeline, and there every model is
    // a normal mesh.
    let with_facet = facet.is_some_and(|facet| facet.supported());
    for (target, msaa) in &views {
        let multisampled = msaa.is_some_and(|msaa| msaa.samples() > 1);
        if with_facet {
            pipelines.facet.entry(multisampled).or_insert_with(|| {
                pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
                    label: Some("outline_facet".into()),
                    layout: vec![shaders.facet_layout[multisampled as usize].clone()],
                    vertex: shaders.fullscreen.to_vertex_state(),
                    fragment: Some(FragmentState {
                        shader: shaders.facet_shader.clone(),
                        shader_defs: multisampled_defs(multisampled),
                        targets: vec![Some(ColorTargetState { format: MASK_FORMAT, blend: None, write_mask: ColorWrites::ALL })],
                        ..default()
                    }),
                    depth_stencil: Some(DepthStencilState {
                        format: MASK_DEPTH_FORMAT,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(CompareFunction::GreaterEqual),
                        stencil: default(),
                        bias: default(),
                    }),
                    ..default()
                })
            });
        }
        let format = target.main_texture_format();
        pipelines.outline.entry((format, multisampled)).or_insert_with(|| {
            pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("outline".into()),
                layout: vec![shaders.outline_layout[multisampled as usize].clone()],
                vertex: shaders.fullscreen.to_vertex_state(),
                fragment: Some(FragmentState {
                    shader: shaders.outline_shader.clone(),
                    shader_defs: multisampled_defs(multisampled),
                    targets: vec![Some(ColorTargetState { format, blend: Some(BlendState::ALPHA_BLENDING), write_mask: ColorWrites::COLOR })],
                    ..default()
                }),
                ..default()
            })
        });
    }
}

fn multisampled_defs(multisampled: bool) -> Vec<ShaderDefVal> {
    if multisampled { vec!["MULTISAMPLED".into()] } else { Vec::new() }
}

/// The class of each instance of a Facet view, 0 for those not outlined.
fn facet_classes(facet: &FacetViewResources, targets: &RenderOutlineTargets, bulk: &crate::facet::BulkInstances) -> Option<Vec<u32>> {
    let source = &facet.outline;
    let mut classes = vec![0u32; (source.first as usize + source.entities.len()).max(1)];
    let mut any = false;
    for (index, entity) in source.entities.iter().enumerate() {
        if let Some(class) = targets.0.get(entity) {
            classes[source.first as usize + index] = *class as u32;
            any = true;
        }
    }
    for (entity, range) in &source.bulk {
        if let Some(class) = targets.0.get(entity) {
            for slot in classes.iter_mut().take(range.end as usize).skip(range.start as usize) {
                *slot = *class as u32;
            }
            any = true;
        }
    }
    for (entity, class) in targets.0.iter().filter(|_| facet.sees_bulk()) {
        if let Some(slot) = bulk.settled.index_of(*entity).and_then(|index| classes.get_mut(index as usize)) {
            *slot = *class as u32;
            any = true;
        }
    }
    any.then_some(classes)
}

/// Step 1 and 2: the masks of Facet and of the meshes.
#[allow(clippy::too_many_arguments)]
fn mask_pass(
    world: &World,
    view: ViewQuery<(
        &ExtractedView,
        &OutlineTextures,
        &ViewDepthStencilTexture,
        Option<&Msaa>,
        Option<&FacetViewResources>,
    )>,
    phases: Res<bevy::render::render_phase::ViewSortedRenderPhases<mask::OutlineMask3d>>,
    (targets, bulk): (Res<RenderOutlineTargets>, Option<Res<crate::facet::BulkInstances>>),
    shaders: Option<Res<OutlineShaders>>,
    pipelines: Res<OutlinePipelines>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (extracted, textures, depth, msaa, facet) = view.into_inner();
    let Some(shaders) = shaders else { return };
    let multisampled = msaa.is_some_and(|msaa| msaa.samples() > 1);
    let device = ctx.render_device().clone();
    let scene_depth = &depth.attachment.texture.default_view;

    let facet_draw = facet.filter(|facet| facet.size() == texture_size(&textures.mask.texture)).and_then(|facet| {
        let classes = facet_classes(facet, &targets, bulk.as_deref()?)?;
        let id = *pipelines.facet.get(&multisampled)?;
        let pipeline = pipeline_cache.get_render_pipeline(id)?;
        let buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("outline_facet_classes"),
            contents: bytemuck::cast_slice(&classes),
            usage: BufferUsages::STORAGE,
        });
        let bind_group = device.create_bind_group(
            "outline_facet",
            &pipeline_cache.get_bind_group_layout(&shaders.facet_layout[multisampled as usize]),
            &BindGroupEntries::sequential((
                facet.visbuffer(),
                facet.outline.visible.as_entire_binding(),
                buffer.as_entire_binding(),
                scene_depth,
            )),
        );
        Some((pipeline, bind_group))
    });

    // GPU time for the profiler (`profiler.snapshot`).
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "selection_outline_mask");
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("outline_mask"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: &textures.mask.default_view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations { load: LoadOp::Clear(LinearRgba::NONE.into()), store: StoreOp::Store },
        })],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: &textures.depth.default_view,
            depth_ops: Some(Operations { load: LoadOp::Clear(0.0), store: StoreOp::Store }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some((pipeline, bind_group)) = &facet_draw {
        pass.set_render_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    if let Some(phase) = phases.get(&extracted.retained_view_entity)
        && let Err(err) = phase.render(&mut pass, world, view_entity)
    {
        error!("selection outline: the mask was not drawn: {err:?}");
    }
    drop(pass);
    span.end(ctx.command_encoder());
}

/// Step 3: the line, over the finished picture.
#[allow(clippy::too_many_arguments)]
fn outline_pass(
    view: ViewQuery<(
        &ExtractedView,
        &ViewTarget,
        &ViewSelectionOutline,
        &OutlineTextures,
        &ViewDepthStencilTexture,
        Option<&Msaa>,
    )>,
    bounds: Res<RenderOutlineBounds>,
    shaders: Option<Res<OutlineShaders>>,
    pipelines: Res<OutlinePipelines>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (extracted, target, outline, textures, depth, msaa) = view.into_inner();
    // Only the pixels near the outlined meshes: the search around each pixel
    // costs, the rest of the view has nothing to find.
    // The picture can be larger than the mask: the temporal upscaling comes before.
    let size = extracted.viewport.zw().max(UVec2::ONE);
    let mask_scale = texture_size(&textures.mask.texture).as_vec2() / size.as_vec2();
    let reach = outline.params.reach as f32 / mask_scale.min_element();
    let clip_from_world = extracted
        .clip_from_world
        .unwrap_or_else(|| extracted.clip_from_view * extracted.world_from_view.to_matrix().inverse());
    let scissor = bounds
        .0
        .and_then(|bounds| screen_rect(clip_from_world, bounds, size, reach + 2.0))
        .unwrap_or(URect::from_corners(UVec2::ZERO, size));
    if scissor.is_empty() {
        return;
    }
    let Some(shaders) = shaders else { return };
    let multisampled = msaa.is_some_and(|msaa| msaa.samples() > 1);
    let format = target.main_texture_format();
    let Some(id) = pipelines.outline.get(&(format, multisampled)) else { return };
    let Some(pipeline) = pipeline_cache.get_render_pipeline(*id) else { return };
    let device = ctx.render_device().clone();
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("outline_params"),
        contents: bytemuck::bytes_of(&GpuOutline { mask_scale, ..outline.params }),
        usage: BufferUsages::UNIFORM,
    });
    let bind_group = device.create_bind_group(
        "outline",
        &pipeline_cache.get_bind_group_layout(&shaders.outline_layout[multisampled as usize]),
        &BindGroupEntries::sequential((&textures.mask.default_view, &depth.attachment.texture.default_view, params.as_entire_binding())),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("outline"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target.main_texture_view(),
            depth_slice: None,
            resolve_target: None,
            ops: Operations { load: LoadOp::Load, store: StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let span = diagnostics.pass_span(&mut pass, "selection_outline");
    pass.set_scissor_rect(scissor.min.x, scissor.min.y, scissor.width(), scissor.height());
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::CameraProjection;
    use bevy::math::Vec3A;
    use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4};

    /// The line without what comes from Bevy, so naga can read it.
    #[test]
    fn the_shader_of_the_line_passes_naga() {
        let source = include_str!("outline.wesl");
        let bevy = "struct FullscreenVertexOutput { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }\n";
        let source = format!("{bevy}{}", &source[source.find("struct Outline").unwrap()..]);
        for (left_out, kept) in [("@if(MULTISAMPLED)\n@group(0) @binding(1) var scene_depth: texture_depth_multisampled_2d;\n@else\n", ""), ("@if(MULTISAMPLED)\n", "")] {
            let mut source = source.replace("\r\n", "\n").replacen(left_out, kept, 1);
            source = source.replace("@else\n@group(0) @binding(1) var scene_depth: texture_depth_2d;\n", "");
            let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
        }
    }

    #[test]
    fn stronger_class_wins() {
        let mut targets = OutlineTargets::default();
        let entity = Entity::from_raw_u32(7).unwrap();
        targets.insert(entity, OutlineClass::Hovered);
        targets.insert(entity, OutlineClass::Primary);
        targets.insert(entity, OutlineClass::Selected);
        assert_eq!(targets.0[&entity], OutlineClass::Primary);
    }

    #[test]
    fn widths_in_pixels_of_the_view() {
        let outline = SelectionOutline { width: 2.0, ..default() };
        let gpu = GpuOutline::new(&outline, 1.5);
        assert_eq!(gpu.width, 3.0);
        assert_eq!(gpu.hover_width, 1.5);
        assert_eq!(gpu.reach, 4);
        // Never thinner than a pixel, even at a reduced resolution.
        assert_eq!(GpuOutline::new(&outline, 0.25).width, 1.0);
        assert_eq!(size_of::<GpuOutline>(), 80);
    }

    #[test]
    fn bounds_cover_every_outlined_box() {
        let unit = Aabb { center: Vec3A::ZERO, half_extents: Vec3A::splat(0.5) };
        let here = GlobalTransform::from_translation(Vec3::new(2.0, 0.0, 0.0));
        let turned = GlobalTransform::from(Transform::from_xyz(0.0, 3.0, 0.0).with_rotation(Quat::from_rotation_z(FRAC_PI_4)));
        let (min, max) = world_bounds([Some((&unit, &here, false)), Some((&unit, &turned, false))].into_iter()).unwrap();
        assert!(min.abs_diff_eq(Vec3::new(-FRAC_1_SQRT_2, -0.5, -0.5), 1e-5), "{min}");
        assert!(max.abs_diff_eq(Vec3::new(2.5, 3.0 + FRAC_1_SQRT_2, 0.5), 1e-5), "{max}");
        // A skinned mesh or an entity without a box: the whole view.
        assert_eq!(world_bounds([Some((&unit, &here, true))].into_iter()), None);
        assert_eq!(world_bounds([Some((&unit, &here, false)), None].into_iter()), None);
    }

    #[test]
    fn the_rectangle_follows_the_box_on_screen() {
        let size = UVec2::new(200, 100);
        // Looking along X, Z up, as the editor camera does.
        let projection = PerspectiveProjection { fov: FRAC_PI_2, aspect_ratio: 2.0, near: 0.1, ..default() };
        let eye = Transform::default().looking_to(Vec3::X, Vec3::Z);
        let clip_from_world = projection.get_clip_from_view() * eye.to_matrix().inverse();
        // A box in front of the eye, in the middle of the view.
        let rect = screen_rect(clip_from_world, (Vec3::new(9.0, -1.0, -1.0), Vec3::new(11.0, 1.0, 1.0)), size, 3.0).unwrap();
        assert!(rect.min.x > 70 && rect.max.x < 130 && rect.min.y > 20 && rect.max.y < 80, "{rect:?}");
        assert!(rect.contains(UVec2::new(100, 50)));
        // A corner behind the eye: it cannot be told, the whole view.
        let behind = screen_rect(clip_from_world, (Vec3::new(-11.0, -1.0, -1.0), Vec3::new(-9.0, 1.0, 1.0)), size, 3.0);
        assert_eq!(behind, None);
        // Off to the side: an empty rectangle.
        let aside = screen_rect(clip_from_world, (Vec3::new(1.0, 50.0, -1.0), Vec3::new(2.0, 60.0, 1.0)), size, 3.0).unwrap();
        assert!(aside.is_empty(), "{aside:?}");
    }

    #[test]
    fn systems_have_valid_access() {
        let render_world = || {
            let mut world = World::new();
            world.insert_resource(bevy::render::MainWorld::default());
            world
        };
        IntoSystem::into_system(extract_targets).initialize(&mut render_world());
        IntoSystem::into_system(extract_cameras).initialize(&mut render_world());
        IntoSystem::into_system(prepare_textures).initialize(&mut World::new());
        IntoSystem::into_system(prepare_pipelines).initialize(&mut World::new());
        IntoSystem::into_system(mask_pass).initialize(&mut World::new());
        IntoSystem::into_system(outline_pass).initialize(&mut World::new());
    }
}
