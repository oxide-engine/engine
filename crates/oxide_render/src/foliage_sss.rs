//! Deferred two-sided foliage subsurface transmission pass (#36).
//!
//! Reads the 4-bit subsurface strength stored in bits 4..7 of `gbuffer.a`'s
//! flags (`0` = off, `1..=15` = `0.067..=1.0`) and additively renders
//! transmitted direct sunlight (with cascade shadows) and sky irradiance onto
//! the HDR `ViewTarget` right after Bevy's `deferred_lighting` pass.
//!
//! When no active foliage batch or graph material in the scene enables
//! subsurface transmission, the pass is skipped completely on the CPU (zero
//! GPU cost).

use bevy::asset::{AssetServer, embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::main_opaque_pass_3d;
use bevy::core_pipeline::prepass::DeferredPrepass;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::light::GlobalAmbientLight;
use bevy::pbr::deferred::{SkipDeferredLighting, deferred_lighting};
use bevy::pbr::{MeshPipeline, MeshPipelineKey, MeshPipelineSystems, MeshViewBindGroup, ViewKeyCache};
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_resource::binding_types::uniform_buffer_sized;
use bevy::render::render_resource::*;
use bevy::shader::{ShaderDefVal, load_shader_library};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

use crate::facet::FacetInstances;
use crate::material_graph::GraphMaterialAsset;
use crate::patina::surface_cache::PatinaInternal;
use crate::settings::RenderInternal;
use crate::view_style::ViewStyle;

/// Whether any active foliage batch or graph material uses subsurface transmission,
/// plus the fallback linear sky ambient for scenes without an environment map.
#[derive(Resource, Default, Clone, Copy)]
struct ExtractedFoliageSss {
    active: bool,
    sky_fallback: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuFoliageSssUniform {
    sky_fallback: [f32; 4],
}

/// Marker on render-world views that should run the foliage subsurface pass (Lit cameras).
#[derive(Component, Clone, Copy)]
struct FoliageSssView;

#[derive(Component)]
struct FoliageSssPipeline {
    pipeline_id: CachedRenderPipelineId,
}

#[derive(Resource)]
struct FoliageSssLayout {
    mesh_pipeline: MeshPipeline,
    fullscreen: FullscreenShader,
    group_2_layout: BindGroupLayoutDescriptor,
    uniform_buffer: Buffer,
    shader: Handle<Shader>,
}

pub(crate) struct FoliageSubsurfacePlugin;

impl Plugin for FoliageSubsurfacePlugin {
    fn build(&self, app: &mut App) {
        if app.world().contains_resource::<Assets<Shader>>() {
            load_shader_library!(app, "foliage_light.wesl");
            embedded_asset!(app, "foliage_sss.wesl");
        }
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<ExtractedFoliageSss>()
            .init_resource::<SpecializedRenderPipelines<FoliageSssLayout>>()
            .add_systems(RenderStartup, init_layout.after(MeshPipelineSystems))
            .add_systems(ExtractSchedule, (extract_active, extract_views))
            .add_systems(Render, prepare_pipelines.in_set(RenderSystems::Prepare))
            .add_systems(
                Core3d,
                foliage_subsurface_pass
                    .after(deferred_lighting)
                    // Both write the picture and swap its textures: without an order one
                    // of them is lost. The clouds come last and stop this light too.
                    .after(crate::patina::gather::patina_composite)
                    .before(crate::clouds::CloudShadowSystems)
                    .before(main_opaque_pass_3d)
                    .in_set(Core3dSystems::MainPass),
            );
    }
}

#[allow(clippy::type_complexity)]
fn extract_active(
    bulk: Extract<Query<&FacetInstances>>,
    graph_meshes: Extract<Query<&MeshMaterial3d<GraphMaterialAsset>>>,
    graph_assets: Extract<Option<Res<Assets<GraphMaterialAsset>>>>,
    ambient: Extract<Option<Res<GlobalAmbientLight>>>,
    mut out: ResMut<ExtractedFoliageSss>,
) {
    let mut active = bulk.iter().any(|b| b.subsurface > 0.001 && !b.instances.is_empty());
    if !active
        && let Some(assets) = graph_assets.as_deref()
    {
        active = bulk
            .iter()
            .filter_map(|b| b.graph_material.as_ref())
            .any(|h| assets.get(h).is_some_and(|a| a.extension.uses_subsurface))
            || graph_meshes
                .iter()
                .any(|h| assets.get(&h.0).is_some_and(|a| a.extension.uses_subsurface));
    }
    let sky = ambient.as_deref().map_or([0.0; 4], |a| {
        let c = a.color.to_linear();
        [c.red * a.brightness, c.green * a.brightness, c.blue * a.brightness, 0.0]
    });
    out.active = active;
    out.sky_fallback = sky;
}

#[allow(clippy::type_complexity)]
fn extract_views(
    mut commands: Commands,
    cameras: Extract<
        Query<
            (RenderEntity, &Camera, Option<&ViewStyle>),
            (With<Camera3d>, Without<RenderInternal>, Without<PatinaInternal>),
        >,
    >,
) {
    for (render_entity, camera, style) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        let lit = style.is_none_or(|s| *s == ViewStyle::Lit);
        if camera.is_active && lit {
            entity.insert(FoliageSssView);
        } else {
            entity.remove::<FoliageSssView>();
        }
    }
}

fn init_layout(
    mut commands: Commands,
    mesh_pipeline: Res<MeshPipeline>,
    fullscreen: Res<FullscreenShader>,
    device: Res<RenderDevice>,
    asset_server: Res<AssetServer>,
) {
    let group_2_layout = BindGroupLayoutDescriptor::new(
        "foliage_sss_group_2",
        &BindGroupLayoutEntries::single(ShaderStages::FRAGMENT, uniform_buffer_sized(false, None)),
    );
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("foliage_sss_uniform"),
        size: size_of::<GpuFoliageSssUniform>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    commands.insert_resource(FoliageSssLayout {
        mesh_pipeline: mesh_pipeline.clone(),
        fullscreen: fullscreen.clone(),
        group_2_layout,
        uniform_buffer,
        shader: load_embedded_asset!(asset_server.as_ref(), "foliage_sss.wesl"),
    });
}

impl SpecializedRenderPipeline for FoliageSssLayout {
    type Key = MeshPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let mut shader_defs: Vec<ShaderDefVal> = Vec::new();
        shader_defs.push("DEFERRED_LIGHTING_PIPELINE".into());
        shader_defs.push("DEFERRED_PREPASS".into());
        shader_defs.push("STANDARD_MATERIAL_CLEARCOAT".into());

        if key.contains(MeshPipelineKey::DEPTH_PREPASS) {
            shader_defs.push("DEPTH_PREPASS".into());
        }
        if key.contains(MeshPipelineKey::NORMAL_PREPASS) {
            shader_defs.push("NORMAL_PREPASS".into());
        }
        if key.contains(MeshPipelineKey::MOTION_VECTOR_PREPASS) {
            shader_defs.push("MOTION_VECTOR_PREPASS".into());
        }
        if key.contains(MeshPipelineKey::ENVIRONMENT_MAP) {
            shader_defs.push("ENVIRONMENT_MAP".into());
        }
        if key.contains(MeshPipelineKey::DISTANCE_FOG) {
            shader_defs.push("DISTANCE_FOG".into());
        }
        if key.contains(MeshPipelineKey::ATMOSPHERE) {
            shader_defs.push("ATMOSPHERE".into());
        }

        let shadow_filter = key.intersection(MeshPipelineKey::SHADOW_FILTER_METHOD_RESERVED_BITS);
        if shadow_filter == MeshPipelineKey::SHADOW_FILTER_METHOD_HARDWARE_2X2 {
            shader_defs.push("SHADOW_FILTER_METHOD_HARDWARE_2X2".into());
        } else if shadow_filter == MeshPipelineKey::SHADOW_FILTER_METHOD_GAUSSIAN {
            shader_defs.push("SHADOW_FILTER_METHOD_GAUSSIAN".into());
        } else if shadow_filter == MeshPipelineKey::SHADOW_FILTER_METHOD_TEMPORAL {
            shader_defs.push("SHADOW_FILTER_METHOD_TEMPORAL".into());
        }

        if self.mesh_pipeline.binding_arrays_are_usable {
            shader_defs.push("MULTIPLE_LIGHT_PROBES_IN_ARRAY".into());
            shader_defs.push("MULTIPLE_LIGHTMAPS_IN_ARRAY".into());
        }
        if self.mesh_pipeline.clustered_decals_are_usable {
            shader_defs.push("CLUSTERED_DECALS_ARE_USABLE".into());
        }

        let view_layout = self.mesh_pipeline.get_view_layout(key.into());
        RenderPipelineDescriptor {
            label: Some("foliage_subsurface_pipeline".into()),
            layout: vec![
                view_layout.main_layout,
                view_layout.binding_array_layout,
                self.group_2_layout.clone(),
            ],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs,
                targets: vec![Some(ColorTargetState {
                    format: key.target_format(),
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::One,
                            operation: BlendOperation::Add,
                        },
                        alpha: BlendComponent {
                            src_factor: BlendFactor::Zero,
                            dst_factor: BlendFactor::One,
                            operation: BlendOperation::Add,
                        },
                    }),
                    write_mask: ColorWrites::COLOR,
                })],
                ..default()
            }),
            ..default()
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn prepare_pipelines(
    mut commands: Commands,
    extracted: Res<ExtractedFoliageSss>,
    queue: Res<RenderQueue>,
    pipeline_cache: Res<PipelineCache>,
    view_key_cache: Res<ViewKeyCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<FoliageSssLayout>>,
    layout: Option<Res<FoliageSssLayout>>,
    cameras: Query<
        (Entity, &ExtractedView, Has<DeferredPrepass>, Has<SkipDeferredLighting>, Has<FoliageSssView>),
        With<ExtractedCamera>,
    >,
) {
    let Some(layout) = layout else { return };
    if !extracted.active {
        return;
    }
    queue.write_buffer(
        &layout.uniform_buffer,
        0,
        bytemuck::bytes_of(&GpuFoliageSssUniform { sky_fallback: extracted.sky_fallback }),
    );
    for (entity, view, deferred_prepass, skip_deferred, is_lit_view) in &cameras {
        if !deferred_prepass || skip_deferred || !is_lit_view {
            commands.entity(entity).remove::<FoliageSssPipeline>();
            continue;
        }
        let Some(view_key) = view_key_cache.get(&view.retained_view_entity) else { continue };
        let pipeline_id = pipelines.specialize(&pipeline_cache, &layout, *view_key);
        commands.entity(entity).insert(FoliageSssPipeline { pipeline_id });
    }
}

fn foliage_subsurface_pass(
    view: ViewQuery<(&MeshViewBindGroup, &ViewTarget, &FoliageSssPipeline), With<FoliageSssView>>,
    extracted: Res<ExtractedFoliageSss>,
    pipeline_cache: Res<PipelineCache>,
    layout: Option<Res<FoliageSssLayout>>,
    mut ctx: RenderContext,
) {
    if !extracted.active {
        return;
    }
    let Some(layout) = layout else { return };
    let (mesh_view_bind_group, target, sss_pipeline) = view.into_inner();
    let Some(pipeline) = pipeline_cache.get_render_pipeline(sss_pipeline.pipeline_id) else {
        return;
    };

    let bind_group_2 = ctx.render_device().create_bind_group(
        "foliage_sss_group_2",
        &pipeline_cache.get_bind_group_layout(&layout.group_2_layout),
        &BindGroupEntries::single(layout.uniform_buffer.as_entire_binding()),
    );

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("foliage_subsurface"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let span = diagnostics.pass_span(&mut pass, "foliage_subsurface");
    pass.set_render_pipeline(pipeline);
    pass.set_bind_group(0, &mesh_view_bind_group.main, &mesh_view_bind_group.main_offsets);
    pass.set_bind_group(1, &mesh_view_bind_group.binding_array, &[]);
    pass.set_bind_group(2, &bind_group_2, &[]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        let mut extract_world = World::new();
        extract_world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_active).initialize(&mut extract_world);
        IntoSystem::into_system(extract_views).initialize(&mut extract_world);
        IntoSystem::into_system(init_layout).initialize(&mut World::new());
        IntoSystem::into_system(prepare_pipelines).initialize(&mut World::new());
        IntoSystem::into_system(foliage_subsurface_pass).initialize(&mut World::new());
    }
}
