//! Facet in the pages of a virtual shadow map (`crate::virtual_shadows`,
//! `docs/virtual-shadow-maps.md`).
//!
//! A level of the virtual shadow map is a light view like a cascade, 16,384 texels wide,
//! of which a frame draws a few pages. The culling is that of the shadow maps, with one
//! test more: what touches no page that is drawn in this frame goes away, instance, node
//! or cluster (`vsm_any_to_draw` in `cull.wesl`). The software raster writes the depth
//! through the places of the pages (`write_pixel` in `facet.wesl`); the hardware raster
//! draws the larger clusters into squares of four by four pages, with the square as its
//! viewport, and writes in the same way from its fragments. The graph materials
//! with a mask or an offset of their own have a raster of their own here too, all of it in
//! the hardware (`graph_virtual_fragment` in `facet/graph.rs`).
//!
//! **One culling serves all the levels.** A culling for each of the sixteen cost ten
//! milliseconds of CPU and three of GPU a frame in the Landscape template with nothing to
//! draw: some two hundred passes. Now an instance goes down the hierarchy once for each
//! level that has a page of it to draw, with the level beside it, and one software dispatch
//! and one hardware draw take the clusters of all the levels.

use bevy::diagnostic::FrameCount;
use bevy::ecs::system::SystemParam;

use super::*;
use crate::virtual_shadows::clipmap::{LEVEL_TEXELS, LEVELS};
use crate::virtual_shadows::{VirtualShadows, VirtualTargets};

/// The side of a square of four by four pages, the viewport of the hardware raster: `VSM_BLOCK`
/// in `virtual_shadows/frame.wesl`.
const BLOCK: u32 = 512;

/// The software and the hardware raster of a level.
struct Rasters {
    software: CachedComputePipelineId,
    hardware: CachedRenderPipelineId,
}

/// The pipelines that draw into the pages: those of the shadow maps with `VIRTUAL_SHADOWS`,
/// made when the first virtual shadow map is.
pub(crate) struct VirtualPipelines {
    cull_layout: BindGroupLayoutDescriptor,
    raster_layout: BindGroupLayoutDescriptor,
    cull_instances: CachedComputePipelineId,
    cull_nodes: CachedComputePipelineId,
    cull_clusters: CachedComputePipelineId,
    cull_finish: CachedComputePipelineId,
    plain: Rasters,
    /// With masks in virtual textures, from the first one on.
    tiled: OnceLock<Rasters>,
}

fn shader_defs(tiles: bool) -> Vec<bevy::shader::ShaderDefVal> {
    let mut defs = vec!["VIRTUAL_SHADOWS".into()];
    if tiles {
        defs.push("VIRTUAL_TEXTURES".into());
    }
    defs
}

impl VirtualPipelines {
    fn queue(pipelines: &FacetPipelines, cache: &PipelineCache) -> Self {
        // `vsm_frame` and `vsm_places`.
        let with_pages = |layout: &BindGroupLayoutDescriptor, label: &'static str, stages: ShaderStages| {
            let read = || storage_buffer_read_only_sized(false, None);
            let pages = BindGroupLayoutEntries::with_indices(stages, ((37, read()), (38, read())));
            BindGroupLayoutDescriptor::new(label, &[&layout.entries[..], &pages[..]].concat())
        };
        let cull_layout = with_pages(&pipelines.cull_layout, "facet_virtual_cull_layout", ShaderStages::COMPUTE);
        let raster_layout = with_pages(&pipelines.raster_layout, "facet_virtual_raster_layout", STAGES);
        let cull = |entry: &'static str| {
            cache.queue_compute_pipeline(ComputePipelineDescriptor {
                label: Some(format!("facet_virtual_{entry}").into()),
                layout: vec![cull_layout.clone()],
                immediate_size: 8,
                shader: pipelines.cull_shader.clone(),
                shader_defs: shader_defs(false),
                entry_point: Some(entry.into()),
                ..default()
            })
        };
        Self {
            cull_instances: cull("cull_instances"),
            cull_nodes: cull("cull_nodes"),
            cull_clusters: cull("cull_clusters"),
            cull_finish: cull("finish"),
            plain: Self::rasters(pipelines, cache, &raster_layout, false),
            tiled: OnceLock::new(),
            cull_layout,
            raster_layout,
        }
    }

    fn rasters(pipelines: &FacetPipelines, cache: &PipelineCache, raster_layout: &BindGroupLayoutDescriptor, tiles: bool) -> Rasters {
        let layout = vec![raster_layout.clone(), pipelines.alpha_layout.clone()];
        let shader = &pipelines.shader;
        Rasters {
            software: cache.queue_compute_pipeline(ComputePipelineDescriptor {
                label: Some("facet_virtual_raster_software".into()),
                layout: layout.clone(),
                immediate_size: 8,
                shader: shader.clone(),
                shader_defs: shader_defs(tiles),
                entry_point: Some("raster_software".into()),
                ..default()
            }),
            hardware: cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("facet_virtual_raster_hardware".into()),
                layout,
                immediate_size: 8,
                vertex: VertexState { shader: shader.clone(), shader_defs: shader_defs(tiles), entry_point: Some("raster_vertex".into()), ..default() },
                // What is nearer to the light than the level tells apart still casts.
                primitive: PrimitiveState { unclipped_depth: true, ..default() },
                fragment: Some(FragmentState {
                    shader: shader.clone(),
                    shader_defs: shader_defs(tiles),
                    entry_point: Some("virtual_fragment".into()),
                    // The fragments write the depth themselves: nothing goes to the target.
                    targets: vec![Some(ColorTargetState { format: TextureFormat::R8Uint, blend: None, write_mask: ColorWrites::empty() })],
                    ..default()
                }),
                ..default()
            }),
        }
    }

    /// The rasters to use: those that read masks in virtual textures when there are any, once
    /// they are compiled.
    fn ready<'a>(&self, pipelines: &FacetPipelines, cache: &'a PipelineCache, tiled: bool) -> Option<(&'a ComputePipeline, &'a RenderPipeline)> {
        let get = |rasters: &Rasters| Some((cache.get_compute_pipeline(rasters.software)?, cache.get_render_pipeline(rasters.hardware)?));
        if tiled {
            let rasters = self.tiled.get_or_init(|| Self::rasters(pipelines, cache, &self.raster_layout, true));
            if let Some(ready) = get(rasters) {
                return Some(ready);
            }
        }
        get(&self.plain)
    }
}

impl FacetPipelines {
    pub(crate) fn virtual_shadows(&self, cache: &PipelineCache) -> &VirtualPipelines {
        self.virtual_shadows.get_or_init(|| VirtualPipelines::queue(self, cache))
    }

    /// The raster into the pages for the shader of a graph with a mask or an offset, like
    /// [`Rasters::hardware`] with the graph's group 1 in place of the alpha mask one.
    pub(crate) fn queue_graph_pages(&self, cache: &PipelineCache, graph_shader: Handle<Shader>) -> CachedRenderPipelineId {
        cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("facet_graph_pages".into()),
            layout: vec![self.virtual_shadows(cache).raster_layout.clone(), self.graph_layout.clone()],
            immediate_size: 8,
            vertex: VertexState {
                shader: graph_shader.clone(),
                shader_defs: shader_defs(false),
                entry_point: Some("graph_raster_vertex".into()),
                ..default()
            },
            primitive: PrimitiveState { unclipped_depth: true, ..default() },
            fragment: Some(FragmentState {
                shader: graph_shader,
                shader_defs: shader_defs(false),
                entry_point: Some("graph_virtual_fragment".into()),
                targets: vec![Some(ColorTargetState { format: TextureFormat::R8Uint, blend: None, write_mask: ColorWrites::empty() })],
                ..default()
            }),
            ..default()
        })
    }
}

/// The error allowed in the shape of what casts, in texels of its level. The texels of a
/// virtual shadow map are about as large as the pixels, and the lighting reads them a
/// texel or two off the surface: with the four texels of the cascades (whose texels are
/// far smaller than a pixel near the camera) a coarser tree would shade the one on screen.
const TEXEL_ERROR: f32 = 1.0;

/// On the camera the levels follow: what draws Facet into the pages of this frame.
#[derive(Component)]
pub(crate) struct FacetVirtualGroups {
    cull: BindGroup,
    blocks: InstanceBlocks,
    /// Offset of the view in the uniforms.
    view: u32,
    raster: BindGroup,
    bins: BindGroup,
    /// What the hardware raster has to have as a target. Nothing is written to it.
    target: TextureView,
}

/// The view of a level: for the culling and the choice of the detail. The places of the
/// vertices come from `vsm_texels`.
fn level_view(levels: &crate::virtual_shadows::clipmap::Levels, level: usize, camera: &ExtractedView) -> ExtractedView {
    let (world_from_view, clip_from_view) = levels.window_view(level);
    ExtractedView {
        retained_view_entity: camera.retained_view_entity,
        clip_from_view,
        world_from_view: world_from_view.into(),
        clip_from_world: Some(clip_from_view * world_from_view.inverse()),
        target_format: camera.target_format,
        // A page more on each side than the window, as the view is.
        viewport: UVec4::new(0, 0, LEVEL_TEXELS + 256, LEVEL_TEXELS + 256),
        color_grading: camera.color_grading.clone(),
        invert_culling: false,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_virtual_shadow_groups(
    mut commands: Commands,
    shadows: Res<VirtualShadows>,
    views: Query<(Entity, &ExtractedView, Option<&FacetViewResources>, Has<FacetVirtualGroups>)>,
    (gpu, paint): (Res<FacetGpuMeshes>, Res<super::super::paint::PaintBuffers>),
    bulk: Res<super::super::bulk::BulkInstances>,
    shadow: Option<Res<FacetShadowBuffers>>,
    (pixel_error, options): (Res<PixelError>, Res<ShadowOptions>),
    pipelines: Option<Res<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    (ground, tiles): (Option<Res<GroundBindings>>, Option<Res<VirtualTextureBindings>>),
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    frame: Res<FrameCount>,
    mut uniforms: Local<DynamicUniformBuffer<ViewUniform>>,
    mut target: Local<Option<TextureView>>,
) {
    let targets = shadows.targets();
    let mut groups = None;
    if let (Some(targets), Some(pipelines), Some(shadow), Some(mesh), Some(ground), Some(tiles), Some((paint_rows, paint_tables))) =
        (&targets, &pipelines, &shadow, gpu.buffers.as_ref(), &ground, &tiles, paint.buffers())
        && let Ok((_, view, Some(res), _)) = views.get(targets.camera)
    {
        let virtual_pipelines = pipelines.virtual_shadows(&pipeline_cache);
        let b = &shadow.buffers;
        let camera = lod_camera(view, pixel_error.0);
        let camera_pos = view.world_from_view.translation();
        // Everything that casts, whichever level it falls in: the pages decide on the GPU.
        // The view is the widest level's: of a view the culling reads the frame, and the
        // first level gives the size of a texel.
        let widest = level_view(targets.levels, LEVELS - 1, view);
        let light_clip = widest.clip_from_view * widest.world_from_view.to_matrix().inverse();
        let mut ranges = if res.uses_bulk { bulk.visible_ranges(light_clip, 4, camera_pos, true) } else { Vec::new() };
        if res.dynamic_range.1 > 0 {
            ranges.push(res.dynamic_range);
        }
        let blocks = InstanceBlocks::new(&device, &ranges);
        let mut uniform = light_view_uniform(&widest, camera_pos);
        // The pages of the models that are used are stamped with the frame.
        uniform.frame_count = frame.0;
        uniforms.clear();
        let offset = uniforms.push(&uniform);
        uniforms.write_buffer(&device, &queue);
        if let Some(view_binding) = uniforms.binding() {
            let layout = |l: &BindGroupLayoutDescriptor| pipeline_cache.get_bind_group_layout(l);
            let occlusion = device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("facet_virtual_occlusion"),
                contents: bytemuck::bytes_of(&GpuOcclusion {
                    clip_from_world: Mat4::IDENTITY.to_cols_array_2d(),
                    viewport: [1.0, 1.0],
                    enabled: 0,
                    pass_index: 1,
                    levels: 1,
                    // The pages are the frustum of a level.
                    frustum_planes: 0,
                    prefetch_threshold: 0.0,
                    lod_with_camera: 1,
                    lod_camera: lod_light(&level_view(targets.levels, 0, view), TEXEL_ERROR),
                    camera,
                    plant_reach: options.plant_reach,
                    moving_first: res.dynamic_range.0 + res.dynamic_range.1 - res.moved,
                    moving_count: res.moved,
                    _pad: 0.0,
                }),
                usage: BufferUsages::STORAGE,
            });
            let cull = device.create_bind_group(
                "facet_virtual_cull",
                &layout(&virtual_pipelines.cull_layout),
                &BindGroupEntries::with_indices((
                    (0, mesh.pages.as_entire_binding()),
                    (2, res.instances.as_entire_binding()),
                    (3, mesh.mesh_info.as_entire_binding()),
                    (5, view_binding.clone()),
                    (8, mesh.nodes.as_entire_binding()),
                    (9, mesh.page_table.as_entire_binding()),
                    (10, mesh.group_bits.as_entire_binding()),
                    (11, b.queue_a.as_entire_binding()),
                    (12, b.queue_b.as_entire_binding()),
                    (13, b.leaves.as_entire_binding()),
                    (14, b.visible.as_entire_binding()),
                    (15, b.args[0].as_entire_binding()),
                    (20, mesh.zero_args.as_entire_binding()),
                    (21, &shadow.dummy_hzb),
                    (22, occlusion.as_entire_binding()),
                    (23, shadow.dummy_post.as_entire_binding()),
                    (24, shadow.dummy_post.as_entire_binding()),
                    (25, shadow.dummy_post.as_entire_binding()),
                    (27, mesh.requests.as_entire_binding()),
                    (28, mesh.page_usage.as_entire_binding()),
                    (36, blocks.buffer.as_entire_binding()),
                    (37, targets.frame.as_entire_binding()),
                    (38, targets.places.as_entire_binding()),
                )),
            );
            let raster = device.create_bind_group(
                "facet_virtual_raster",
                &layout(&virtual_pipelines.raster_layout),
                &[
                    &BindGroupEntries::with_indices((
                        (0, mesh.pages.as_entire_binding()),
                        (1, b.visible.as_entire_binding()),
                        (2, res.instances.as_entire_binding()),
                        (3, mesh.mesh_info.as_entire_binding()),
                        (4, &res.visbuffer.default_view),
                        (5, view_binding.clone()),
                        (16, b.args[0].as_entire_binding()),
                        // The rasters write the depth here, a square for each page of the frame.
                        (17, targets.scratch),
                        (20, mesh.zero_args.as_entire_binding()),
                        (33, b.bins.as_entire_binding()),
                        (34, b.binned.as_entire_binding()),
                        (56, paint_rows.as_entire_binding()),
                        (57, paint_tables.as_entire_binding()),
                        (50, ground.params.as_entire_binding()),
                        (51, &ground.sampler),
                        (52, &ground.relief),
                        (37, targets.frame.as_entire_binding()),
                        (38, targets.places.as_entire_binding()),
                    ))[..],
                    &tiles.entries(FIRST_FACET_BINDING)[..],
                ]
                .concat(),
            );
            let bins = device.create_bind_group(
                "facet_virtual_bins",
                &layout(&pipelines.bins_layout),
                &BindGroupEntries::with_indices((
                    (1, b.visible.as_entire_binding()),
                    (2, res.instances.as_entire_binding()),
                    (16, b.args[0].as_entire_binding()),
                    (20, mesh.zero_args.as_entire_binding()),
                    (33, b.bins.as_entire_binding()),
                    (34, b.binned.as_entire_binding()),
                )),
            );
            let target = target.get_or_insert_with(|| {
                device
                    .create_texture(&TextureDescriptor {
                        label: Some("facet_virtual_raster_target"),
                        size: Extent3d { width: BLOCK, height: BLOCK, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: TextureDimension::D2,
                        format: TextureFormat::R8Uint,
                        usage: TextureUsages::RENDER_ATTACHMENT,
                        view_formats: &[],
                    })
                    .create_view(&TextureViewDescriptor::default())
            });
            groups = Some((targets.camera, FacetVirtualGroups { cull, blocks, view: offset, raster, bins, target: target.clone() }));
        }
    }
    for (entity, _, _, had) in &views {
        match groups.take_if(|(camera, _)| *camera == entity) {
            Some((_, groups)) => {
                commands.entity(entity).insert(groups);
            }
            None if had => {
                commands.entity(entity).remove::<FacetVirtualGroups>();
            }
            None => {}
        }
    }
}

/// Facet, for who manages the pages of a virtual shadow map.
#[derive(SystemParam)]
pub(crate) struct VirtualCasters<'w, 's> {
    pipelines: Option<Res<'w, FacetPipelines>>,
    cache: Res<'w, PipelineCache>,
    gpu: Res<'w, FacetGpuMeshes>,
    shadow: Option<Res<'w, FacetShadowBuffers>>,
    materials: Res<'w, super::super::material::FacetMaterials>,
    options: Res<'w, ShadowOptions>,
    groups: Query<'w, 's, &'static FacetVirtualGroups>,
    views: Query<'w, 's, Has<FacetViewResources>>,
}

impl VirtualCasters<'_, '_> {
    /// Draws Facet into the pages that have a place in this frame. `false` when it could not
    /// (its pipelines are still being compiled, say): the pages are then to be drawn again.
    pub(crate) fn draw(&self, ctx: &mut RenderContext, targets: &VirtualTargets) -> bool {
        let Ok(groups) = self.groups.get(targets.camera) else {
            // Nothing of Facet for this camera: nothing of it is missing from the pages.
            return self.gpu.buffers.is_none() || !self.views.get(targets.camera).unwrap_or(false);
        };
        let (Some(pipelines), Some(shadow), Some(alpha)) = (&self.pipelines, &self.shadow, self.materials.alpha.as_ref()) else { return false };
        let virtual_pipelines = pipelines.virtual_shadows(&self.cache);
        let compute = |id| self.cache.get_compute_pipeline(id);
        let (Some(cull_instances), Some(cull_nodes), Some(cull_clusters), Some(cull_finish), Some((software, hardware))) = (
            compute(virtual_pipelines.cull_instances),
            compute(virtual_pipelines.cull_nodes),
            compute(virtual_pipelines.cull_clusters),
            compute(virtual_pipelines.cull_finish),
            virtual_pipelines.ready(pipelines, &self.cache, self.materials.tiled_masks),
        ) else {
            return false;
        };
        // The graphs with a raster of their own, those whose pipeline is there. (Another that
        // comes later says so: `FacetMaterials::graph_pipelines`.)
        let graphs: Vec<_> = self
            .materials
            .bins
            .iter()
            .enumerate()
            .filter_map(|(index, bin)| {
                let group = &self.materials.draws.get(bin.slot)?.graph.as_ref()?.bind_group;
                Some((index as u32 + 1, self.cache.get_render_pipeline(bin.pages?)?, group))
            })
            .collect();
        let shared = if graphs.is_empty() { None } else { Pipelines::get(pipelines, &self.materials, &self.cache, None) };
        let b = &shadow.buffers;
        let depth = self.gpu.depth.min(MAX_LEVELS);
        let sync = |ctx: &mut RenderContext| {
            ctx.command_encoder().copy_buffer_to_buffer(&b.args[0], 0, &b.indirect[0], 0, None);
        };
        ctx.command_encoder().push_debug_group("facet_virtual_shadows");
        let diagnostics = ctx.diagnostic_recorder();
        let diagnostics = diagnostics.as_deref();
        let span = diagnostics.time_span(ctx.command_encoder(), "facet_virtual_shadows");
        let (g, offset) = (&groups.cull, groups.view);
        let culling = diagnostics.time_span(ctx.command_encoder(), "culling");
        ctx.command_encoder().copy_buffer_to_buffer(&shadow.initial_args, 0, &b.args[0], 0, Some(ARGS_BYTES));
        cull_all_instances(ctx, g, offset, cull_instances, &groups.blocks);
        for node_level in 0..depth {
            sync(ctx);
            cull_dispatch(ctx, g, offset, cull_nodes, [node_level, 0], |pass| {
                pass.dispatch_workgroups_indirect(&b.indirect[0], node_level as u64 * 16);
            });
        }
        sync(ctx);
        // `--facet-shadow-raster sw|hw`, to compare: otherwise the small clusters go to the
        // software raster.
        let raster_choice = if matches!(self.options.raster, 1 | 2) { self.options.raster } else { 0 };
        cull_dispatch(ctx, g, offset, cull_clusters, [0, raster_choice], |pass| {
            pass.dispatch_workgroups_indirect(&b.indirect[0], ARGS_LEAVES as u64 * 4);
            pass.set_pipeline(cull_finish);
            pass.dispatch_workgroups(1, 1, 1);
        });
        sync(ctx);
        // What the culling counted, for who keeps the pages: with the lists too short for
        // what the pages of this frame hold, something of it is missing.
        let (counted, first) = targets.culled;
        ctx.command_encoder().copy_buffer_to_buffer(&b.args[0], ARGS_LEAVES as u64 * 4, counted, first, Some((ARGS_WORDS as u64 - ARGS_LEAVES as u64) * 4));
        if let Some(shared) = &shared {
            bin_clusters(ctx, shared, &b.bins, &b.bin_indirect, &groups.bins, alpha);
        }
        culling.end(ctx.command_encoder());
        let small = diagnostics.time_span(ctx.command_encoder(), "small triangles");
        {
            let mut pass = ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("facet_virtual_raster_software"), timestamp_writes: None });
            pass.set_pipeline(software);
            pass.set_immediates(0, bytemuck::bytes_of(&[0u32, 0]));
            pass.set_bind_group(0, &groups.raster, &[offset]);
            pass.set_bind_group(1, alpha, &[]);
            pass.dispatch_workgroups_indirect(&b.indirect[0], ARGS_SOFTWARE as u64 * 4);
        }
        small.end(ctx.command_encoder());
        let large = diagnostics.time_span(ctx.command_encoder(), "large triangles");
        {
            let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("facet_virtual_raster_hardware"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &groups.target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations { load: LoadOp::Load, store: StoreOp::Discard },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_render_pipeline(hardware);
            pass.set_immediates(0, bytemuck::bytes_of(&[0u32, 0]));
            pass.set_bind_group(0, &groups.raster, &[offset]);
            pass.set_bind_group(1, alpha, &[]);
            pass.draw_indirect(&b.indirect[0], ARGS_DRAW as u64 * 4);
            for (bin, pipeline, group) in graphs.iter().filter(|_| shared.is_some()) {
                pass.set_render_pipeline(pipeline);
                pass.set_immediates(0, bytemuck::bytes_of(&[*bin, 0]));
                pass.set_bind_group(1, group, &[]);
                pass.draw_indirect(&b.bin_indirect, *bin as u64 * 16);
            }
        }
        large.end(ctx.command_encoder());
        span.end(ctx.command_encoder());
        ctx.command_encoder().pop_debug_group();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_has_no_access_conflicts() {
        IntoSystem::into_system(prepare_virtual_shadow_groups).initialize(&mut World::new());
    }

    #[test]
    fn a_level_is_a_view_of_its_window() {
        let mut clipmap = crate::virtual_shadows::clipmap::Clipmap::default();
        let levels = clipmap.update(Vec3::new(10.0, -40.0, 3.0), Quat::from_rotation_x(-0.9), 0.001);
        let camera = ExtractedView {
            retained_view_entity: bevy::render::view::RetainedViewEntity::new(Entity::PLACEHOLDER.into(), None, 0),
            clip_from_view: Mat4::IDENTITY,
            world_from_view: default(),
            clip_from_world: None,
            target_format: TextureFormat::Rgba16Float,
            viewport: UVec4::new(0, 0, 1920, 1080),
            color_grading: default(),
            invert_culling: true,
        };
        let view = level_view(&levels, 9, &camera);
        // Orthographic, and as many texels to a metre as the level has.
        assert_eq!(view.clip_from_view.w_axis.w, 1.0);
        let [.., scale] = lod_light(&view, 1.0);
        let texels_per_metre = 1.0 / crate::virtual_shadows::clipmap::texel(9) as f32;
        assert!((-scale / texels_per_metre - 1.0).abs() < 1e-3, "{scale} against {texels_per_metre}");
    }
}
