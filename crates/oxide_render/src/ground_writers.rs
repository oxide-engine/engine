//! What is drawn over the layers of the terrain in the pages of its virtual texture
//! ([`crate::ground_pages`]): decals, roads, meshes. The terrain says what there is in
//! [`GroundWriters`]; who draws the pages calls [`WriterPass::prepare`] and, after the
//! layers, [`WriterPass::draw`].
//!
//! A writer is a list of triangles in the space of the terrain, seen from above, with a look
//! made of textures or of a graph material. They blend with what is already there, in the
//! order they have; the pages are drawn again only where one changes.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use bevy::asset::uuid_handle;
use bevy::mesh::VertexBufferLayout;
use bevy::prelude::*;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_phase::TrackedRenderPass;
use bevy::render::render_resource::binding_types::{sampler, storage_buffer_read_only_sized, texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice};
use bevy::render::texture::{FallbackImage, GpuImage};
use bevy::render::RenderApp;
use bytemuck::{Pod, Zeroable};

use crate::ground_pages::{PAGE_FORMATS, PAGE_TARGET_SIDE, PageDraw, SLOT, nominal_distance};
use crate::material_graph::core::codegen::{Compiled, MAX_TEXTURES};
use crate::material_graph::core::graph::BlendMode;
use crate::weather::depth_map::PrecipitationMapGpu;
use crate::weather::gpu::WeatherDataGpu;

const SHADER: Handle<Shader> = uuid_handle!("2f2bb1de-6a0c-4d4e-9d50-7c0a3a1b7f03");
const SOURCE: &str = include_str!("ground_writers.wesl");
const DEPTH: TextureFormat = TextureFormat::Depth32Float;

/// A corner of a triangle of a writer.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct WriterVertex {
    /// In the space of the terrain.
    pub position: [f32; 3],
    /// Metres from the border, where it fades.
    pub edge: f32,
    pub uv: [f32; 2],
    pub normal: [f32; 3],
    /// Where the U of the picture grows; `w` as in the tangents of a mesh.
    pub tangent: [f32; 4],
    pub color: [f32; 4],
}

/// The triangles of a writer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WriterShape {
    pub vertices: Vec<WriterVertex>,
    /// Pieces to draw on their own: a long road is drawn only where its page is.
    pub parts: Vec<(Range<u32>, Rect)>,
}

impl WriterShape {
    /// Adds triangles as a part of their own.
    pub fn add(&mut self, vertices: impl IntoIterator<Item = WriterVertex>) {
        let first = self.vertices.len() as u32;
        self.vertices.extend(vertices);
        let new = &self.vertices[first as usize..];
        let points = new.iter().map(|vertex| Vec2::new(vertex.position[0], vertex.position[1]));
        if let Some(bounds) = points.map(|p| Rect::from_corners(p, p)).reduce(|a, b| a.union(b)) {
            self.parts.push((first..self.vertices.len() as u32, bounds));
        }
    }

    fn heights(&self) -> (f32, f32) {
        self.vertices.iter().fold((f32::MAX, f32::MIN), |(low, high), v| (low.min(v.position[2]), high.max(v.position[2])))
    }
}

/// `WriterMaterial` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct WriterMaterial {
    /// Linear, with the opacity.
    pub color: Vec4,
    pub roughness: f32,
    pub metallic: f32,
    pub normal_strength: f32,
    /// 1: the surface texture is an occlusion, roughness, metallic; 0: only its green counts.
    pub packed: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WriterLook {
    /// Colour with alpha, normal, surface. A texture that is not there is white, or flat.
    Textures { material: WriterMaterial, textures: [Option<Handle<Image>>; 3] },
    /// The shader of [`graph_module`], with the parameters and the textures of the graph.
    Graph { shader: Handle<Shader>, params: Arc<[Vec4]>, textures: [Option<Handle<Image>>; MAX_TEXTURES] },
}

/// Something drawn in the ground.
#[derive(Clone, Debug, PartialEq)]
pub struct GroundWriter {
    pub entity: Entity,
    /// What has a higher one is drawn over the others.
    pub order: i32,
    pub shape: Arc<WriterShape>,
    pub look: WriterLook,
    /// Metres in which it fades at its border, and how ragged the border is, from 0 to 1.
    pub falloff: f32,
    pub ragged: f32,
    pub opacity: f32,
}

/// What is drawn over the layers of the terrain of this frame, in order.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct GroundWriters(pub Arc<Vec<GroundWriter>>);

/// The module that draws a graph material in the pages.
pub fn graph_module(compiled: &Compiled) -> String {
    let (common, _) = SOURCE.split_once("//<textures").expect("marker in the shader");
    let body = compiled.body.replace("@group(OXMAT_GROUP)", "@group(1)");
    // The weather goes on the terrain as a whole: here it is dry.
    let body = body
        .replace("@group(1) @binding(123) var<uniform> oxw_data", "var<private> oxw_data")
        .replace("@group(1) @binding(125) var<uniform> oxw_map", "var<private> oxw_map");
    let opacity = match compiled.settings.blend {
        _ if compiled.page_output => "saturate(surface.opacity)".to_owned(),
        BlendMode::Opaque => "1.0".to_owned(),
        BlendMode::Masked => format!("step({:?}, surface.opacity_mask)", compiled.settings.opacity_mask_threshold),
        BlendMode::Translucent | BlendMode::Additive => "saturate(surface.opacity)".to_owned(),
    };
    format!("{common}\n{body}\n{}", GRAPH.replace("SURFACE", compiled.page_function()).replace("OPACITY", &opacity))
}

const GRAPH: &str = r#"
fn writer_inputs(in: WriterPixel) -> OxIn {
    let to_world = writer_ground.world_from_local;
    var o: OxIn;
    o.world_position = (to_world * vec4<f32>(in.position, 1.0)).xyz;
    // Normals go with the inverse transpose.
    o.world_normal = normalize((vec4<f32>(in.normal, 0.0) * writer_ground.local_from_world).xyz);
    o.world_tangent = vec4<f32>(normalize((to_world * vec4<f32>(in.tangent.xyz, 0.0)).xyz), in.tangent.w);
    o.uv0 = in.uv;
    o.uv1 = in.uv;
    o.vertex_color = in.color;
    o.frag_coord = in.at;
    o.view_dir = vec3<f32>(0.0, 0.0, 1.0);
    o.pixel_depth = writer_pages[in.page].distance;
    o.scene_depth = o.pixel_depth;
    o.camera_position = o.world_position + vec3<f32>(0.0, 0.0, o.pixel_depth);
    o.object_position = to_world[3].xyz;
    o.local_position = in.position;
    o.world_from_local = to_world;
    o.view_from_world = mat4x4<f32>(
        vec4<f32>(1.0, 0.0, 0.0, 0.0),
        vec4<f32>(0.0, 1.0, 0.0, 0.0),
        vec4<f32>(0.0, 0.0, 1.0, 0.0),
        vec4<f32>(0.0, 0.0, 0.0, 1.0),
    );
    return o;
}

@fragment
fn writer_fragment(in: WriterPixel) -> WriterTexel {
    let surface = SURFACE(writer_inputs(in));
    let normal = (vec4<f32>(surface.normal, 0.0) * writer_ground.world_from_local).xyz;
    return writer_texel(surface.base_color, normal, surface.roughness, surface.ambient_occlusion, writer_cover(in) * OPACITY);
}

@fragment
fn writer_metallic(in: WriterPixel) -> @location(0) vec4<f32> {
    let surface = SURFACE(writer_inputs(in));
    return vec4<f32>(0.0, 0.0, 0.0, saturate(surface.metallic) * writer_cover(in) * OPACITY);
}
"#;

pub(crate) fn add_shaders(shaders: &mut Assets<Shader>) {
    let _ = shaders.insert(&SHADER, Shader::from_wesl(SOURCE, "oxide_render/ground_writers.wesl"));
}

/// `WriterPage` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuPage {
    corner: Vec2,
    first: IVec2,
    texel: f32,
    side: f32,
    distance: f32,
    unused: f32,
}

/// `Writer` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuWriter {
    falloff: f32,
    ragged: f32,
    opacity: f32,
    rank: f32,
    step: f32,
    low: f32,
    height: f32,
    unused: f32,
}

/// What draws a writer: the look, and then the metallic.
type Pipelines = [CachedRenderPipelineId; 2];

/// A writer on the GPU.
struct Prepared {
    writer: GroundWriter,
    vertices: Buffer,
    /// `None` until its textures are there.
    material: Option<BindGroup>,
    pipelines: Pipelines,
    /// It could be drawn in the last frame.
    ready: bool,
}

/// Draws the writers in the pages, in the render world.
#[derive(Resource, Default)]
pub struct WriterPass {
    prepared: HashMap<Entity, Prepared>,
    /// In the order to draw them.
    order: Vec<Entity>,
    pipelines: HashMap<Option<AssetId<Shader>>, Pipelines>,
    sampler: Option<[Sampler; 2]>,
    depth: Option<TextureView>,
}

/// What [`WriterPass::prepare`] needs.
#[derive(bevy::ecs::system::SystemParam)]
pub struct WriterAssets<'w> {
    images: Res<'w, RenderAssets<GpuImage>>,
    fallback: Res<'w, FallbackImage>,
    weather: Option<Res<'w, WeatherDataGpu>>,
    weather_map: Option<Res<'w, PrecipitationMapGpu>>,
}

fn ground_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "ground_writer_pages",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX_FRAGMENT,
            (uniform_buffer_sized(false, None), storage_buffer_read_only_sized(false, None)),
        ),
    )
}

fn textures_layout() -> BindGroupLayoutDescriptor {
    let texture = || texture_2d(TextureSampleType::Float { filterable: true });
    BindGroupLayoutDescriptor::new(
        "ground_writer_textures",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (uniform_buffer_sized(false, None), texture(), texture(), texture(), sampler(SamplerBindingType::Filtering)),
        ),
    )
}

fn graph_layout() -> BindGroupLayoutDescriptor {
    // The textures are whole here, without the numbers of the virtual ones.
    let mut entries = crate::facet::graph_layout_entries();
    entries.retain(|entry| entry.binding != 119);
    BindGroupLayoutDescriptor { label: "ground_writer_graph".into(), entries }
}

fn pipelines(cache: &PipelineCache, graph: Option<&Handle<Shader>>) -> Pipelines {
    let over = BlendComponent { src_factor: BlendFactor::SrcAlpha, dst_factor: BlendFactor::OneMinusSrcAlpha, operation: BlendOperation::Add };
    // The alpha of the colour is the metallic: what is covered loses it, and gets its own later.
    let away = BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::OneMinusSrcAlpha, operation: BlendOperation::Add };
    let add = BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::One, operation: BlendOperation::Add };
    let target = |format, alpha, write_mask| Some(ColorTargetState { format, blend: Some(BlendState { color: over, alpha }), write_mask });
    let look = PAGE_FORMATS.map(|format| target(format, away, ColorWrites::ALL)).to_vec();
    // The pass has the three of them, also for who writes in one.
    let [color, normal, surface] = PAGE_FORMATS;
    let nothing = |format| Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::empty() });
    let metallic = vec![target(color, add, ColorWrites::ALPHA), nothing(normal), nothing(surface)];
    let vertex = VertexBufferLayout {
        array_stride: size_of::<WriterVertex>() as u64,
        step_mode: VertexStepMode::Vertex,
        attributes: [
            (VertexFormat::Float32x3, std::mem::offset_of!(WriterVertex, position)),
            (VertexFormat::Float32, std::mem::offset_of!(WriterVertex, edge)),
            (VertexFormat::Float32x2, std::mem::offset_of!(WriterVertex, uv)),
            (VertexFormat::Float32x3, std::mem::offset_of!(WriterVertex, normal)),
            (VertexFormat::Float32x4, std::mem::offset_of!(WriterVertex, tangent)),
            (VertexFormat::Float32x4, std::mem::offset_of!(WriterVertex, color)),
        ]
        .into_iter()
        .enumerate()
        .map(|(location, (format, offset))| VertexAttribute { format, offset: offset as u64, shader_location: location as u32 })
        .collect(),
    };
    [("writer_fragment", look), ("writer_metallic", metallic)].map(|(entry, targets)| {
        let shader = graph.cloned().unwrap_or(SHADER);
        cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("ground_writer".into()),
            layout: vec![ground_layout(), if graph.is_some() { graph_layout() } else { textures_layout() }],
            immediate_size: size_of::<GpuWriter>() as u32,
            vertex: VertexState { shader: shader.clone(), entry_point: Some("writer_vertex".into()), buffers: vec![vertex.clone()], ..default() },
            depth_stencil: Some(DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::GreaterEqual),
                stencil: default(),
                bias: default(),
            }),
            fragment: Some(FragmentState { shader, entry_point: Some(entry.into()), targets, ..default() }),
            ..default()
        })
    })
}

impl WriterPass {
    /// Forgets the writers: another terrain.
    pub fn clear(&mut self) {
        self.prepared.clear();
        self.order.clear();
    }

    /// Brings to the GPU what is new, and returns the ground that looks different because of it.
    pub fn prepare(&mut self, writers: &GroundWriters, assets: &WriterAssets, device: &RenderDevice, cache: &PipelineCache) -> Vec<Rect> {
        let mut changed = Vec::new();
        let everywhere = |writer: &GroundWriter| writer.shape.parts.iter().map(|(_, bounds)| *bounds).collect::<Vec<_>>();
        let order: Vec<Entity> = writers.0.iter().map(|writer| writer.entity).collect();
        // The ones that went away, and the ones that changed place among the others.
        self.prepared.retain(|entity, prepared| {
            let stays = order.contains(entity);
            if !stays && prepared.ready {
                changed.extend(everywhere(&prepared.writer));
            }
            stays
        });
        self.order = order;
        let samplers = self.sampler.get_or_insert_with(|| {
            [AddressMode::Repeat, AddressMode::ClampToEdge].map(|mode| {
                device.create_sampler(&SamplerDescriptor {
                    label: Some("ground_writer"),
                    address_mode_u: mode,
                    address_mode_v: mode,
                    address_mode_w: mode,
                    mag_filter: FilterMode::Linear,
                    min_filter: FilterMode::Linear,
                    mipmap_filter: MipmapFilterMode::Linear,
                    anisotropy_clamp: 8,
                    ..default()
                })
            })
        });
        for writer in writers.0.iter() {
            let before = self.prepared.remove(&writer.entity);
            let same = before.as_ref().is_some_and(|before| before.writer == *writer);
            let graph = match &writer.look {
                WriterLook::Graph { shader, .. } => Some(shader),
                WriterLook::Textures { .. } => None,
            };
            let mut now = match before {
                Some(before) if same => before,
                before => {
                    let vertices = match &before {
                        Some(before) if Arc::ptr_eq(&before.writer.shape, &writer.shape) || before.writer.shape == writer.shape => {
                            before.vertices.clone()
                        }
                        _ => device.create_buffer_with_data(&BufferInitDescriptor {
                            label: Some("ground_writer"),
                            contents: bytemuck::cast_slice(&writer.shape.vertices),
                            usage: BufferUsages::VERTEX,
                        }),
                    };
                    if let Some(before) = before.filter(|before| before.ready) {
                        changed.extend(everywhere(&before.writer));
                    }
                    let key = graph.map(Handle::id);
                    let pipelines = *self.pipelines.entry(key).or_insert_with(|| pipelines(cache, graph));
                    Prepared { writer: writer.clone(), vertices, material: None, pipelines, ready: false }
                }
            };
            if now.material.is_none() {
                now.material = bind(&writer.look, assets, device, cache, samplers);
            }
            let ready = now.material.is_some() && now.pipelines.iter().all(|&id| cache.get_render_pipeline(id).is_some());
            if ready && !now.ready {
                changed.extend(everywhere(writer));
            }
            now.ready = ready;
            self.prepared.insert(writer.entity, now);
        }
        changed
    }

    /// Draws the writers in the pages, over their layers. Returns the pages they are on.
    pub fn draw(
        &mut self,
        ctx: &mut RenderContext,
        cache: &PipelineCache,
        draws: &[PageDraw],
        targets: &[TextureView; 3],
        world_from_local: Mat4,
    ) -> Vec<bool> {
        let mut covered = vec![false; draws.len()];
        // Which parts are in which pages: most of the pages have none.
        let mut jobs: Vec<(usize, usize, Range<u32>)> = Vec::new();
        for (rank, entity) in self.order.iter().enumerate() {
            let Some(prepared) = self.prepared.get(entity).filter(|prepared| prepared.ready) else { continue };
            for (range, bounds) in &prepared.writer.shape.parts {
                for (page, draw) in draws.iter().enumerate() {
                    if !bounds.intersect(draw.ground).is_empty() {
                        covered[page] = true;
                        jobs.push((rank, page, range.clone()));
                    }
                }
            }
        }
        if jobs.is_empty() {
            return covered;
        }
        jobs.sort_by_key(|(rank, page, range)| (*rank, *page, range.start));
        let device = ctx.render_device().clone();
        let depth = self.depth.get_or_insert_with(|| {
            let size = Extent3d { width: PAGE_TARGET_SIDE, height: PAGE_TARGET_SIDE, depth_or_array_layers: 1 };
            device
                .create_texture(&TextureDescriptor {
                    label: Some("ground_writer_depth"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: DEPTH,
                    usage: TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&default())
        });
        let pages: Vec<GpuPage> = draws
            .iter()
            .map(|draw| GpuPage {
                corner: draw.corner.as_vec2(),
                first: draw.first,
                texel: draw.texel,
                side: PAGE_TARGET_SIDE as f32,
                distance: nominal_distance(draw.texel, draw.level),
                unused: 0.0,
            })
            .collect();
        let buffer = |label, contents: &[u8], usage| device.create_buffer_with_data(&BufferInitDescriptor { label: Some(label), contents, usage });
        let ground = buffer(
            "ground_writer_space",
            bytemuck::cast_slice(&[world_from_local, world_from_local.inverse()]),
            BufferUsages::UNIFORM,
        );
        let pages = buffer("ground_writer_pages", bytemuck::cast_slice(&pages), BufferUsages::STORAGE);
        let group = device.create_bind_group(
            "ground_writer_pages",
            &cache.get_bind_group_layout(&ground_layout()),
            &BindGroupEntries::sequential((ground.as_entire_binding(), pages.as_entire_binding())),
        );
        let attachments = targets.each_ref().map(|view| {
            Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Load, store: StoreOp::Store },
            })
        });
        let mut pass: TrackedRenderPass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("ground_writers"),
            color_attachments: &attachments,
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(Operations { load: LoadOp::Clear(0.0), store: StoreOp::Discard }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &group, &[]);
        let ranks = self.order.len() as f32;
        for same in jobs.chunk_by(|a, b| a.0 == b.0) {
            let rank = same[0].0;
            let prepared = &self.prepared[&self.order[rank]];
            let Some(material) = &prepared.material else { continue };
            let writer = &prepared.writer;
            let (low, high) = writer.shape.heights();
            let values = GpuWriter {
                falloff: writer.falloff.max(0.0),
                ragged: writer.ragged.clamp(0.0, 1.0),
                opacity: writer.opacity.clamp(0.0, 1.0),
                // With what its height adds it stays under the next one.
                rank: rank as f32 / ranks,
                step: 0.9 / ranks,
                low,
                height: (high - low).max(1e-3),
                unused: 0.0,
            };
            let metallic = !matches!(&writer.look, WriterLook::Textures { material, .. } if material.metallic <= 0.0);
            pass.set_bind_group(1, material, &[]);
            pass.set_vertex_buffer(0, prepared.vertices.slice(..));
            for &id in prepared.pipelines.iter().take(if metallic { 2 } else { 1 }) {
                let Some(pipeline) = cache.get_render_pipeline(id) else { continue };
                pass.set_render_pipeline(pipeline);
                pass.set_immediates(0, bytemuck::bytes_of(&values));
                for (_, page, range) in same {
                    let corner = draws[*page].corner;
                    pass.set_scissor_rect(corner.x, corner.y, SLOT, SLOT);
                    pass.draw(range.clone(), *page as u32..*page as u32 + 1);
                }
            }
        }
        covered
    }
}

fn bind(look: &WriterLook, assets: &WriterAssets, device: &RenderDevice, cache: &PipelineCache, [repeat, clamp]: &[Sampler; 2]) -> Option<BindGroup> {
    let uniform = |contents: &[u8]| {
        device.create_buffer_with_data(&BufferInitDescriptor { label: Some("ground_writer"), contents, usage: BufferUsages::UNIFORM })
    };
    let view = |handle: &Option<Handle<Image>>| match handle {
        Some(handle) => assets.images.get(handle).map(|image| image.texture_view.clone()),
        None => Some(assets.fallback.d2.texture_view.clone()),
    };
    match look {
        WriterLook::Textures { material, textures } => {
            let mut material = *material;
            if textures[1].is_none() {
                // White is not a flat normal.
                material.normal_strength = 0.0;
            }
            let [color, normal, surface] = [view(&textures[0])?, view(&textures[1])?, view(&textures[2])?];
            Some(device.create_bind_group(
                "ground_writer",
                &cache.get_bind_group_layout(&textures_layout()),
                &BindGroupEntries::sequential((uniform(bytemuck::bytes_of(&material)).as_entire_binding(), &color, &normal, &surface, repeat)),
            ))
        }
        WriterLook::Graph { params, textures, .. } => {
            let (weather, map) = (assets.weather.as_ref()?, assets.weather_map.as_ref()?);
            let views: Vec<TextureView> = textures.iter().map(view).collect::<Option<_>>()?;
            Some(device.create_bind_group(
                "ground_writer",
                &cache.get_bind_group_layout(&graph_layout()),
                &BindGroupEntries::with_indices((
                    (110, uniform(bytemuck::cast_slice(params)).as_entire_binding()),
                    (111, &views[0]),
                    (112, &views[1]),
                    (113, &views[2]),
                    (114, &views[3]),
                    (115, &views[4]),
                    (116, &views[5]),
                    (117, &views[6]),
                    (118, &views[7]),
                    (120, repeat),
                    (122, clamp),
                    (123, weather.buffer.as_entire_binding()),
                    (124, &map.view),
                    (125, map.uniform.as_entire_binding()),
                )),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid(source: &str) {
        let source = source.replace("//<textures", "");
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
    }

    #[test]
    fn the_shaders_are_valid() {
        use crate::material_graph::core::codegen::{CompileOptions, NoFunctions, compile};
        use crate::material_graph::core::graph::MaterialGraph;
        valid(SOURCE);
        let compiled = compile(&MaterialGraph::new_material(), &NoFunctions, &CompileOptions::default()).unwrap();
        valid(&graph_module(&compiled));
    }

    #[test]
    fn a_shape_knows_where_its_parts_are() {
        let at = |x: f32, y: f32| WriterVertex { position: [x, y, 1.0], ..Zeroable::zeroed() };
        let mut shape = WriterShape::default();
        shape.add([at(0.0, 0.0), at(2.0, 0.0), at(0.0, 3.0)]);
        shape.add([at(10.0, 0.0), at(12.0, 1.0), at(11.0, -3.0)]);
        assert_eq!(shape.parts, [(0..3, Rect::new(0.0, 0.0, 2.0, 3.0)), (3..6, Rect::new(10.0, -3.0, 12.0, 1.0))]);
        shape.add([]);
        assert_eq!(shape.parts.len(), 2);
    }
}
