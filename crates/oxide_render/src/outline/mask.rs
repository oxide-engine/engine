//! The mask of the outlined meshes: a render phase of its own, with
//! Bevy's mesh pipeline (view, mesh, skinning and morph target bindings)
//! and a fragment shader that writes the class of the mesh and whether the
//! scene hides it there. Built on Bevy's `custom_render_phase` example.

use std::ops::Range;

use bevy::core_pipeline::core_3d::TransparentSortingInfo3d;
use bevy::ecs::entity::EntityHash;
use bevy::ecs::system::SystemParamItem;
use bevy::ecs::system::lifetimeless::{Read, SRes};
use bevy::math::FloatOrd;
use bevy::mesh::{MeshAttributeCompressionFlags, MeshVertexBufferLayoutRef};
use bevy::pbr::{
    DrawMesh, MeshInputUniform, MeshPipeline, MeshPipelineKey, MeshPipelineSystems, MeshPipelineViewLayoutKey, MeshUniform,
    RenderMeshInstances, SetMeshBindGroup, SetMeshViewBindGroup, ViewKeyCache, setup_morph_and_skinning_defs, skins_use_uniform_buffers,
};
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::shader::ShaderDefVal;
use bevy::render::batching::gpu_preprocessing::{
    IndirectParametersMetadata, UntypedPhaseIndirectParametersBuffers, batch_and_prepare_sorted_render_phase,
};
use bevy::render::batching::{GetBatchData, GetFullBatchData};
use bevy::render::mesh::RenderMesh;
use bevy::render::mesh::allocator::MeshAllocator;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_phase::{
    AddRenderCommand, CachedRenderPipelinePhaseItem, DrawFunctionId, DrawFunctions, PhaseItem, PhaseItemExtraIndex, RenderCommand,
    RenderCommandResult, SetItemPipeline, SortedPhaseItem, SortedRenderPhasePlugin, TrackedRenderPass, ViewSortedRenderPhases,
    sort_phase_system,
};
use bevy::render::render_resource::binding_types::{texture_depth_2d, texture_depth_2d_multisampled};
use bevy::render::render_resource::*;
use bevy::render::renderer::RenderDevice;
use bevy::render::sync_world::MainEntity;
use bevy::render::view::{ExtractedView, RetainedViewEntity, ViewDepthStencilTexture};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderDebugFlags, RenderStartup, RenderSystems};
use indexmap::IndexMap;
use nonmax::NonMaxU32;

use super::{OutlineClass, RenderOutlineTargets, SelectionOutline};

pub(super) fn build(app: &mut App) {
    app.add_plugins(SortedRenderPhasePlugin::<OutlineMask3d, MeshPipeline>::new(RenderDebugFlags::default()));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<SpecializedMeshPipelines<OutlineMaskPipeline>>()
        .init_resource::<DrawFunctions<OutlineMask3d>>()
        .add_render_command::<OutlineMask3d, DrawOutlineMask>()
        .init_resource::<ViewSortedRenderPhases<OutlineMask3d>>()
        .add_systems(RenderStartup, init_pipeline.after(MeshPipelineSystems))
        .add_systems(ExtractSchedule, extract_phases)
        .add_systems(
            Render,
            (
                prepare_depth_bind_groups.in_set(RenderSystems::PrepareBindGroups),
                queue_meshes.in_set(RenderSystems::QueueMeshes),
                sort_phase_system::<OutlineMask3d>.in_set(RenderSystems::PhaseSort),
                batch_and_prepare_sorted_render_phase::<OutlineMask3d, OutlineMaskPipeline>.in_set(RenderSystems::PrepareResources),
            ),
        );
}

#[derive(Resource)]
pub(crate) struct OutlineMaskPipeline {
    mesh_pipeline: MeshPipeline,
    /// Group 1: the depth of the scene, plain or multisampled.
    depth_layout: [BindGroupLayoutDescriptor; 2],
    shader: Handle<Shader>,
    skins_use_uniform_buffers: bool,
}

fn init_pipeline(mut commands: Commands, mesh_pipeline: Res<MeshPipeline>, asset_server: Res<AssetServer>, device: Res<RenderDevice>) {
    let depth_layout = [false, true].map(|multisampled| {
        BindGroupLayoutDescriptor::new(
            "outline_mask_depth",
            &BindGroupLayoutEntries::single(ShaderStages::FRAGMENT, if multisampled { texture_depth_2d_multisampled() } else { texture_depth_2d() }),
        )
    });
    commands.insert_resource(OutlineMaskPipeline {
        mesh_pipeline: mesh_pipeline.clone(),
        depth_layout,
        shader: bevy::asset::load_embedded_asset!(asset_server.as_ref(), "outline_mask.wesl"),
        skins_use_uniform_buffers: skins_use_uniform_buffers(&device.limits()),
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct OutlineMaskKey {
    mesh: MeshPipelineKey,
    class: OutlineClass,
}

impl SpecializedMeshPipeline for OutlineMaskPipeline {
    type Key = OutlineMaskKey;

    fn specialize(&self, key: Self::Key, layout: &MeshVertexBufferLayoutRef) -> Result<RenderPipelineDescriptor, SpecializedMeshPipelineError> {
        let mut shader_defs: Vec<ShaderDefVal> = vec![match key.class {
            OutlineClass::Primary => "CLASS_PRIMARY".into(),
            OutlineClass::Selected => "CLASS_SELECTED".into(),
            OutlineClass::Hovered => "CLASS_HOVERED".into(),
        }];
        let multisampled = key.mesh.msaa_samples() > 1;
        if multisampled {
            shader_defs.push("MULTISAMPLED".into());
        }
        let mut vertex_attributes = vec![Mesh::ATTRIBUTE_POSITION.at_shader_location(0)];
        if layout.0.get_attribute_compression().contains(MeshAttributeCompressionFlags::COMPRESS_POSITION) {
            shader_defs.push("VERTEX_POSITIONS_COMPRESSED".into());
        }
        let mesh_layout = setup_morph_and_skinning_defs(
            &self.mesh_pipeline.mesh_layouts,
            layout,
            1,
            &key.mesh,
            &mut shader_defs,
            &mut vertex_attributes,
            self.skins_use_uniform_buffers,
        );
        let vertex_buffer_layout = layout.0.get_layout(&vertex_attributes)?;
        let view_layout = self.mesh_pipeline.get_view_layout(MeshPipelineViewLayoutKey::from(key.mesh));
        Ok(RenderPipelineDescriptor {
            label: Some("outline_mask".into()),
            layout: vec![view_layout.main_layout.clone(), self.depth_layout[multisampled as usize].clone(), mesh_layout],
            vertex: VertexState { shader: self.shader.clone(), shader_defs: shader_defs.clone(), buffers: vec![vertex_buffer_layout], ..default() },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs,
                targets: vec![Some(ColorTargetState { format: super::MASK_FORMAT, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            primitive: PrimitiveState {
                topology: key.mesh.primitive_topology(),
                strip_index_format: key.mesh.strip_index_format(),
                // Both faces: a mirrored picture or an open mesh still fill the mask.
                cull_mode: None,
                ..default()
            },
            depth_stencil: Some(DepthStencilState {
                format: super::MASK_DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::GreaterEqual),
                stencil: default(),
                bias: default(),
            }),
            ..default()
        })
    }
}

/// The depth of the scene for the mask shader (group 1).
#[derive(Component)]
pub(crate) struct OutlineDepthBindGroup(BindGroup);

fn prepare_depth_bind_groups(
    mut commands: Commands,
    views: Query<(Entity, &ViewDepthStencilTexture, Option<&bevy::render::view::Msaa>), With<super::OutlineTextures>>,
    pipeline: Option<Res<OutlineMaskPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
) {
    let Some(pipeline) = pipeline else { return };
    for (entity, depth, msaa) in &views {
        let multisampled = msaa.is_some_and(|msaa| msaa.samples() > 1);
        let bind_group = device.create_bind_group(
            "outline_mask_depth",
            &pipeline_cache.get_bind_group_layout(&pipeline.depth_layout[multisampled as usize]),
            &BindGroupEntries::single(&depth.attachment.texture.default_view),
        );
        commands.entity(entity).insert(OutlineDepthBindGroup(bind_group));
    }
}

struct SetOutlineDepthBindGroup<const I: usize>;

impl<P: PhaseItem, const I: usize> RenderCommand<P> for SetOutlineDepthBindGroup<I> {
    type Param = ();
    type ViewQuery = Read<OutlineDepthBindGroup>;
    type ItemQuery = ();

    fn render<'w>(
        _: &P,
        bind_group: bevy::ecs::query::ROQueryItem<'w, '_, Self::ViewQuery>,
        _: Option<()>,
        _: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        pass.set_bind_group(I, &bind_group.0, &[]);
        RenderCommandResult::Success
    }
}

type DrawOutlineMask = (SetItemPipeline, SetMeshViewBindGroup<0>, SetOutlineDepthBindGroup<1>, SetMeshBindGroup<2>, DrawMesh);

/// A mesh in the mask.
pub(crate) struct OutlineMask3d {
    sorting_info: TransparentSortingInfo3d,
    distance: FloatOrd,
    entity: (Entity, MainEntity),
    pipeline: CachedRenderPipelineId,
    draw_function: DrawFunctionId,
    batch_range: Range<u32>,
    extra_index: PhaseItemExtraIndex,
    indexed: bool,
}

impl PhaseItem for OutlineMask3d {
    fn entity(&self) -> Entity {
        self.entity.0
    }

    fn main_entity(&self) -> MainEntity {
        self.entity.1
    }

    fn draw_function(&self) -> DrawFunctionId {
        self.draw_function
    }

    fn batch_range(&self) -> &Range<u32> {
        &self.batch_range
    }

    fn batch_range_mut(&mut self) -> &mut Range<u32> {
        &mut self.batch_range
    }

    fn extra_index(&self) -> PhaseItemExtraIndex {
        self.extra_index.clone()
    }

    fn batch_range_and_extra_index_mut(&mut self) -> (&mut Range<u32>, &mut PhaseItemExtraIndex) {
        (&mut self.batch_range, &mut self.extra_index)
    }
}

impl SortedPhaseItem for OutlineMask3d {
    type SortKey = FloatOrd;

    fn sort_key(&self) -> Self::SortKey {
        self.distance
    }

    fn sort(items: &mut IndexMap<(Entity, MainEntity), Self, EntityHash>) {
        items.sort_by_key(|_, item| item.distance);
    }

    fn recalculate_sort_keys(items: &mut IndexMap<(Entity, MainEntity), Self, EntityHash>, view: &ExtractedView) {
        let rangefinder = view.rangefinder3d();
        for item in items.values_mut() {
            item.distance = FloatOrd(item.sorting_info.sort_distance(&rangefinder));
        }
    }

    fn indexed(&self) -> bool {
        self.indexed
    }
}

impl CachedRenderPipelinePhaseItem for OutlineMask3d {
    fn cached_pipeline(&self) -> CachedRenderPipelineId {
        self.pipeline
    }
}

impl GetBatchData for OutlineMaskPipeline {
    type Param = (SRes<RenderMeshInstances>, SRes<MeshAllocator>);
    type BatchSetCompareData = AssetId<Mesh>;
    type BatchCompareData = ();
    type BufferData = MeshUniform;

    fn get_batch_data(
        (mesh_instances, mesh_allocator): &SystemParamItem<Self::Param>,
        (_, main_entity): (Entity, MainEntity),
    ) -> Option<(Self::BufferData, Option<(Self::BatchSetCompareData, Self::BatchCompareData)>)> {
        let RenderMeshInstances::CpuBuilding(ref mesh_instances) = **mesh_instances else { return None };
        let mesh_instance = mesh_instances.get(&main_entity)?;
        Some((mesh_uniform(mesh_instance, mesh_allocator), None))
    }
}

fn mesh_uniform(mesh_instance: &bevy::pbr::RenderMeshInstanceCpu, mesh_allocator: &MeshAllocator) -> MeshUniform {
    let first_vertex_index = mesh_allocator.mesh_vertex_slice(&mesh_instance.mesh_asset_id()).map_or(0, |slice| slice.range.start);
    let metadata_index = mesh_allocator.mesh_metadata_slice(&mesh_instance.mesh_asset_id()).map(|slice| slice.range.start);
    MeshUniform::new(
        &mesh_instance.transforms,
        first_vertex_index,
        mesh_instance.material_bindings_index().slot,
        None,
        None,
        None,
        Some(mesh_instance.tag()),
        metadata_index,
    )
}

impl GetFullBatchData for OutlineMaskPipeline {
    type BufferInputData = MeshInputUniform;

    fn get_index_and_compare_data(
        (mesh_instances, _): &SystemParamItem<Self::Param>,
        main_entity: MainEntity,
    ) -> Option<(NonMaxU32, Option<(Self::BatchSetCompareData, Self::BatchCompareData)>)> {
        let RenderMeshInstances::GpuBuilding(ref mesh_instances) = **mesh_instances else { return None };
        let mesh_instance = mesh_instances.get(&main_entity)?;
        Some((
            NonMaxU32::new(mesh_instance.gpu_specific.current_uniform_index())?,
            mesh_instance.should_batch().then_some((mesh_instance.mesh_asset_id(), ())),
        ))
    }

    fn get_binned_batch_data((mesh_instances, mesh_allocator): &SystemParamItem<Self::Param>, main_entity: MainEntity) -> Option<Self::BufferData> {
        let RenderMeshInstances::CpuBuilding(ref mesh_instances) = **mesh_instances else { return None };
        let mesh_instance = mesh_instances.get(&main_entity)?;
        Some(mesh_uniform(mesh_instance, mesh_allocator))
    }

    fn write_batch_indirect_parameters_metadata(
        indexed: bool,
        base_output_index: u32,
        batch_set_index: Option<NonMaxU32>,
        indirect_parameters_buffers: &mut UntypedPhaseIndirectParametersBuffers,
        indirect_parameters_offset: u32,
    ) {
        let metadata = IndirectParametersMetadata {
            base_output_index,
            batch_set_index: batch_set_index.map_or(!0, u32::from),
            mesh_index: 0,
            early_instance_count: 0,
            late_instance_count: 0,
        };
        if indexed {
            indirect_parameters_buffers.indexed.set(indirect_parameters_offset, metadata);
        } else {
            indirect_parameters_buffers.non_indexed.set(indirect_parameters_offset, metadata);
        }
    }

    fn get_binned_index(_: &SystemParamItem<Self::Param>, _: MainEntity) -> Option<NonMaxU32> {
        None
    }
}

/// The cameras that draw the outline get the phase.
fn extract_phases(
    mut phases: ResMut<ViewSortedRenderPhases<OutlineMask3d>>,
    cameras: Extract<Query<(Entity, &Camera), (With<Camera3d>, With<SelectionOutline>)>>,
    mut live: Local<HashSet<RetainedViewEntity>>,
) {
    live.clear();
    for (main_entity, camera) in &cameras {
        if !camera.is_active {
            continue;
        }
        let view = RetainedViewEntity::new(main_entity.into(), None, 0);
        phases.prepare_for_new_frame(view);
        live.insert(view);
    }
    phases.retain(|view, _| live.contains(view));
}

/// The outlined meshes, again each frame (a selection is a handful of meshes).
#[allow(clippy::too_many_arguments)]
fn queue_meshes(
    draw_functions: Res<DrawFunctions<OutlineMask3d>>,
    mut pipelines: ResMut<SpecializedMeshPipelines<OutlineMaskPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Option<Res<OutlineMaskPipeline>>,
    render_meshes: Res<RenderAssets<RenderMesh>>,
    mesh_instances: Res<RenderMeshInstances>,
    mut phases: ResMut<ViewSortedRenderPhases<OutlineMask3d>>,
    views: Query<&ExtractedView, With<super::ViewSelectionOutline>>,
    view_keys: Res<ViewKeyCache>,
    targets: Res<RenderOutlineTargets>,
) {
    let Some(pipeline) = pipeline else { return };
    if targets.0.is_empty() {
        return;
    }
    let draw = draw_functions.read().id::<DrawOutlineMask>();
    for view in &views {
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else { continue };
        let Some(&view_key) = view_keys.get(&view.retained_view_entity) else { continue };
        for (entity, class) in &targets.0 {
            let main_entity = MainEntity::from(*entity);
            let Some(mesh_instance) = mesh_instances.render_mesh_queue_data(main_entity) else { continue };
            let Some(mesh) = render_meshes.get(mesh_instance.mesh_asset_id()) else { continue };
            let key = OutlineMaskKey { mesh: view_key | MeshPipelineKey::from_bits_retain(mesh.key_bits.bits()), class: *class };
            let id = match pipelines.specialize(&pipeline_cache, &pipeline, key, &mesh.layout) {
                Ok(id) => id,
                Err(err) => {
                    error!("selection outline: {err}");
                    continue;
                }
            };
            phase.add_transient(OutlineMask3d {
                sorting_info: TransparentSortingInfo3d::AlwaysOnTop,
                distance: FloatOrd(0.0),
                entity: (Entity::PLACEHOLDER, main_entity),
                pipeline: id,
                draw_function: draw,
                batch_range: 0..1,
                extra_index: PhaseItemExtraIndex::None,
                indexed: mesh.indexed(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_valid_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_phases).initialize(&mut world);
        IntoSystem::into_system(queue_meshes).initialize(&mut World::new());
        IntoSystem::into_system(prepare_depth_bind_groups).initialize(&mut World::new());
    }
}
