//! Draws the runtime virtual texture of the ground ([`oxide_render::ground`]): the layers
//! of the terrain the camera is on, seen from above, a strip at a time.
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
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::shader::ShaderDefVal;
use bytemuck::{Pod, Zeroable};
use oxide_render::ground::{
    COLOR_FORMAT, Clipmap, GpuGround, GroundTexture, HEIGHT_FORMAT, LEVELS, NORMAL_FORMAT, REACH, RELIEF_FORMAT,
};
use oxide_protocol::terrain::{CHUNK_QUADS, TerrainDef};
use oxide_render::scalability::RenderScalability;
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
    /// Its look is drawn in the textures. Otherwise only the place of the camera is told:
    /// the woods far from it rise in the place of their trees.
    drawn: bool,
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

/// Whether something reads the ground of this terrain: the relief near the camera, or
/// what blends with it.
fn wanted(def: &TerrainDef, displacement: bool) -> bool {
    displacement && def.relief() > 0.0 || def.foliage.iter().any(|kind| kind.ground_blend > 0.0)
}

/// Picks the terrain and the camera, and makes the textures when they are needed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn choose_ground(
    terrains: Res<Terrains>,
    gpus: Res<TerrainGpus>,
    scalability: Option<Res<RenderScalability>>,
    scene: Query<(Entity, &Terrain, &GlobalTransform, &InheritedVisibility)>,
    cameras: Query<(Entity, &Camera, &GlobalTransform), SceneCamera>,
    mut current: ResMut<CurrentGround>,
    texture: Option<ResMut<GroundTexture>>,
    mut images: ResMut<Assets<Image>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
) {
    let Some(mut texture) = texture else { return };
    let settings = scalability.map(|s| s.terrain.clone()).unwrap_or_default();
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
                // Farther than this not even the last level reaches it.
                let drawn = wanted(state.def(), settings.displacement) && away < REACH * (1 << LEVELS) as f32 * 0.5;
                if !drawn && tallest_canopy(state.def()) <= 0.0 {
                    return None;
                }
                // More chunks than these would be too many patches (`MAX_PATCHES`).
                let end = settings.displacement_distance.clamp(1.0, 4.0 * CHUNK_QUADS as f32 * scale.spacing);
                let ground = Ground {
                    terrain: entity,
                    camera,
                    eye,
                    drawn,
                    relief: (drawn && settings.displacement && state.def().relief() > 0.0).then_some(Vec2::new(end * 0.6, end)),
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
    let size = if current.0.as_ref().is_some_and(|ground| ground.drawn) { settings.virtual_texture_size.clamp(256, 4096).next_power_of_two() } else { 1 };
    if texture.size != size {
        *texture = GroundTexture::new(size, &mut images, &mut buffers);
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

#[derive(Resource, Default)]
struct Drawn {
    clipmap: Clipmap,
    subject: Option<Subject>,
    /// The place of the camera was told without a ground.
    told: bool,
    /// What the ground looks like: when one of these changes it is all drawn again.
    look: Option<(BindGroupId, CachedRenderPipelineId, Mat4, bool)>,
    material: Option<BindGroup>,
    pipeline: Option<CachedRenderPipelineId>,
    /// The one of the last shader asked for, until it is ready.
    next: Option<(AssetId<Shader>, CachedRenderPipelineId)>,
    /// One set per level.
    targets: Vec<[TextureView; 4]>,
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

fn pipeline(shader: Handle<Shader>, material: BindGroupLayoutDescriptor) -> RenderPipelineDescriptor {
    let shader_defs: Vec<ShaderDefVal> = vec![
        "TERRAIN_VIRTUAL".into(),
        "TERRAIN_PROXY".into(),
        // `globals` is where the prepass has it.
        "PREPASS_PIPELINE".into(),
        ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), MATERIAL_BIND_GROUP_INDEX as u32),
    ];
    let target = |format| Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL });
    RenderPipelineDescriptor {
        label: Some("ground_virtual_texture".into()),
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
            targets: [COLOR_FORMAT, NORMAL_FORMAT, RELIEF_FORMAT, HEIGHT_FORMAT].map(target).to_vec(),
            ..default()
        }),
        ..default()
    }
}

/// Views of the layers of the textures, to draw in.
fn targets(texture: &GroundTexture, images: &RenderAssets<GpuImage>) -> Option<Vec<[TextureView; 4]>> {
    let all = [&texture.color, &texture.normal, &texture.relief, &texture.height];
    let mut ready = Vec::new();
    for handle in all {
        ready.push(images.get(handle)?);
    }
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

/// How far who looks at a level is: the layers change with the distance.
fn nominal_distance(level: usize) -> f32 {
    REACH * 0.5 * 0.75 * (1 << level) as f32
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
    edits: Res<GroundEdits>,
    mut drawn: ResMut<Drawn>,
    mut ctx: RenderContext,
) {
    let (Some(current), Some(texture)) = (current, texture) else { return };
    let Some(params) = buffers.get(&texture.params) else { return };
    let Some(ground) = &current.0 else {
        if drawn.subject.is_some() || drawn.told {
            queue.write_buffer(&params.buffer, 0, bytemuck::bytes_of(&GpuGround::NONE));
            *drawn = default();
        }
        return;
    };
    let drawn = &mut *drawn;
    if !ground.drawn {
        let params_now = GpuGround {
            local_from_world: ground.world_from_local.inverse(),
            world_from_local: ground.world_from_local,
            eye: ground.eye,
            ..GpuGround::NONE
        };
        queue.write_buffer(&params.buffer, 0, bytemuck::bytes_of(&params_now));
        *drawn = default();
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
    }

    // The layers and their shader: while the new ones are on their way the ones before stay.
    if let Some(prepared) = materials.get(ground.material) {
        if drawn.next.is_none_or(|(shader, _)| shader != ground.shader.id())
            && let Some(layout) = prepared.properties.material_layout.clone()
        {
            drawn.next = Some((ground.shader.id(), cache.queue_render_pipeline(pipeline(ground.shader.clone(), layout))));
        }
        let group = allocators
            .get(&TypeId::of::<TerrainMaterial>())
            .and_then(|allocator| allocator.get(prepared.binding.group))
            .and_then(|slab| slab.bind_group().cloned());
        if let Some((_, next)) = drawn.next
            && cache.get_render_pipeline(next).is_some()
            && group.is_some()
        {
            drawn.pipeline = Some(next);
            drawn.material = group;
        }
    }
    let view = views.iter().find(|(entity, _)| entity.id() == ground.camera).map(|(_, offset)| offset.offset);
    let ready = (|| {
        let id = drawn.pipeline?;
        Some((id, cache.get_render_pipeline(id)?, drawn.material.clone()?, view?, view_uniforms.uniforms.binding()?, globals.buffer.binding()?))
    })();

    if let Some((id, pipeline, material, view, view_binding, globals_binding)) = ready {
        let look = (material.id(), id, ground.world_from_local, ground.relief.is_some());
        if drawn.look.replace(look).is_some_and(|before| before != look) {
            drawn.clipmap.refresh();
        }
        let works = drawn.clipmap.follow(ground.eye.truncate(), &edits.0, 1);
        if !works.is_empty() {
            let mut pieces = Vec::new();
            let mut passes = Vec::new();
            for work in &works {
                let first = pieces.len() as u32;
                pieces.extend(work.pieces.iter().map(|piece| GpuPiece {
                    first: piece.min,
                    size: piece.size,
                    origin: work.origin,
                    texel: texture.texel(work.level),
                    texels: texture.size,
                    dist: nominal_distance(work.level),
                    unused: [0.0; 3],
                }));
                passes.push((work.level, first..pieces.len() as u32));
            }
            let device = ctx.render_device().clone();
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
            let pieces = device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("ground_pieces"),
                contents: bytemuck::cast_slice(&pieces),
                usage: BufferUsages::STORAGE,
            });
            let layout = |descriptor: BindGroupLayoutDescriptor| cache.get_bind_group_layout(&descriptor);
            let view_group =
                device.create_bind_group("ground_view", &layout(view_layout()), &BindGroupEntries::sequential((view_binding, globals_binding)));
            let pieces_group = device.create_bind_group(
                "ground_pieces",
                &layout(pieces_layout()),
                &BindGroupEntries::sequential((uniform.as_entire_binding(), pieces.as_entire_binding())),
            );
            let empty = device.create_bind_group("ground_empty", &layout(empty_layout()), &[]);

            let diagnostics = ctx.diagnostic_recorder();
            let diagnostics = diagnostics.as_deref();
            let span = diagnostics.time_span(ctx.command_encoder(), "ground_virtual_texture");
            for (level, instances) in passes {
                let attachment = |view| {
                    Some(RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations { load: LoadOp::Load, store: StoreOp::Store },
                    })
                };
                let attachments = drawn.targets[level].each_ref().map(|view| attachment(view));
                let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
                    label: Some("ground_virtual_texture"),
                    color_attachments: &attachments,
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_render_pipeline(pipeline);
                pass.set_bind_group(0, &view_group, &[view]);
                pass.set_bind_group(1, &pieces_group, &[]);
                pass.set_bind_group(2, &empty, &[]);
                pass.set_bind_group(MATERIAL_BIND_GROUP_INDEX, &material, &[]);
                pass.draw(0..4, instances);
            }
            span.end(ctx.command_encoder());
        }
    }

    let finest = drawn.clipmap.finest();
    let params_now = GpuGround {
        local_from_world: ground.world_from_local.inverse(),
        world_from_local: ground.world_from_local,
        eye: ground.eye,
        size: texture.size as f32,
        relief: ground.relief.unwrap_or(GpuGround::NONE.relief),
        finest: finest as f32,
        // Without a picture of this frame's place there is nothing to read.
        levels: if finest < LEVELS && drawn.look.is_some() { LEVELS as f32 } else { 0.0 },
    };
    queue.write_buffer(&params.buffer, 0, bytemuck::bytes_of(&params_now));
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
