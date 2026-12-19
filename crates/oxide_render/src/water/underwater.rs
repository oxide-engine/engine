//! The camera under water (`docs/water.md`, *Under water*).
//!
//! A fullscreen pass after the main pass and before post-processing. For
//! each pixel it finds where the lens is: under the surface or above it (a
//! camera half in the water shows the waterline across the picture, with a
//! thin dark meniscus). Under it, the scene fades with the distance through
//! the water towards the colour the water scatters, darker the deeper the
//! light has to go, and wobbles a little.
//!
//! The game writes [`CameraUnderwater`] on the camera (`oxide_water` does,
//! from the water query); without it, or with the camera well above the
//! water, the pass does not run.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::pbr::{MeshPipelineSystems, MeshPipelineViewLayoutKey, MeshPipelineViewLayouts, MeshViewBindGroup, ViewKeyCache};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, texture_depth_2d, texture_depth_2d_multisampled, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::{ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, RenderApp, RenderStartup};
use bytemuck::{Pod, Zeroable};

/// What the water is like around a camera, written by the water system.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct CameraUnderwater {
    /// Height of the surface over the camera, world metres.
    pub surface: f32,
    /// How far the camera is under it, metres (negative above).
    pub depth: f32,
    /// Light lost per metre of water, per channel.
    pub absorption: Vec3,
    /// The colour the water scatters back.
    pub scattering: Vec3,
    /// Strength of underwater caustics and sun shafts (0 none, 1 default).
    pub caustics: f32,
    /// Local slope of the wave surface over the camera `(dz/dx, dz/dy)` so
    /// the waterline across the lens tilts with real 3D waves.
    pub surface_slope: Vec2,
}

impl Default for CameraUnderwater {
    fn default() -> Self {
        Self {
            surface: f32::NEG_INFINITY,
            depth: f32::NEG_INFINITY,
            absorption: Vec3::new(0.45, 0.09, 0.06),
            scattering: Vec3::new(0.0, 0.09, 0.11),
            caustics: 1.0,
            surface_slope: Vec2::ZERO,
        }
    }
}

impl CameraUnderwater {
    /// The pass runs only near or under the surface: a lens at most this far
    /// above it may cross it at the edges of the picture.
    pub const REACH: f32 = 1.5;

    pub fn active(&self) -> bool {
        self.depth.is_finite() && self.depth > -Self::REACH
    }
}

pub struct UnderwaterPlugin;

impl Plugin for UnderwaterPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "underwater.wesl");
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<UnderwaterPipelines>()
            .add_systems(RenderStartup, init_underwater.after(MeshPipelineSystems))
            .add_systems(ExtractSchedule, extract_underwater)
            // After the height fog: under water, the water hides the fog.
            .add_systems(
                Core3d,
                underwater.after(crate::height_fog::height_fog).after(Core3dSystems::MainPass).before(Core3dSystems::EarlyPostProcess),
            );
    }
}

#[derive(Component, Clone, Copy)]
struct ViewUnderwater(GpuUnderwater);

/// `Underwater` in `underwater.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
struct GpuUnderwater {
    /// rgb absorption, w surface height.
    absorption: [f32; 4],
    /// rgb scattering, w caustics / shafts strength.
    scattering: [f32; 4],
    /// xy local wave slope (dz/dx, dz/dy), zw free.
    tilt: [f32; 4],
}

fn extract_underwater(mut commands: Commands, cameras: Extract<Query<(RenderEntity, &Camera, Option<&CameraUnderwater>), With<Camera3d>>>) {
    for (render_entity, camera, water) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        match water.filter(|w| camera.is_active && w.active()) {
            Some(w) => {
                entity.insert(ViewUnderwater(GpuUnderwater {
                    absorption: [w.absorption.x.max(0.0), w.absorption.y.max(0.0), w.absorption.z.max(0.0), w.surface],
                    scattering: [w.scattering.x.max(0.0), w.scattering.y.max(0.0), w.scattering.z.max(0.0), w.caustics.max(0.0)],
                    tilt: [w.surface_slope.x.clamp(-2.0, 2.0), w.surface_slope.y.clamp(-2.0, 2.0), 0.0, 0.0],
                }));
            }
            None => {
                entity.remove::<ViewUnderwater>();
            }
        }
    }
}

#[derive(Resource)]
struct UnderwaterShader {
    mesh_view_layouts: MeshPipelineViewLayouts,
    layouts: [BindGroupLayoutDescriptor; 2],
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    sampler: Sampler,
}

#[derive(Resource, Default)]
struct UnderwaterPipelines(HashMap<(MeshPipelineViewLayoutKey, TextureFormat), CachedRenderPipelineId>);

fn init_underwater(
    mut commands: Commands,
    mesh_view_layouts: Res<MeshPipelineViewLayouts>,
    fullscreen: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
    device: Res<RenderDevice>,
) {
    let layout = |label: &'static str, multisampled: bool| {
        BindGroupLayoutDescriptor::new(
            label,
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    uniform_buffer_sized(false, None),
                    if multisampled { texture_depth_2d_multisampled() } else { texture_depth_2d() },
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                ),
            ),
        )
    };
    commands.insert_resource(UnderwaterShader {
        mesh_view_layouts: mesh_view_layouts.clone(),
        layouts: [layout("underwater", false), layout("underwater_msaa", true)],
        shader: load_embedded_asset!(asset_server.as_ref(), "underwater.wesl"),
        fullscreen: fullscreen.clone(),
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("underwater"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            ..default()
        }),
    });
}

#[allow(clippy::too_many_arguments)]
fn underwater(
    view: ViewQuery<(&ViewTarget, &ViewDepthStencilTexture, &ExtractedView, &MeshViewBindGroup, &Msaa, &ViewUnderwater)>,
    shader: Option<Res<UnderwaterShader>>,
    mut pipelines: ResMut<UnderwaterPipelines>,
    pipeline_cache: Res<PipelineCache>,
    view_keys: Res<ViewKeyCache>,
    mut ctx: RenderContext,
) {
    let (target, depth, extracted, view_bind_group, msaa, water) = view.into_inner();
    let Some(shader) = shader else { return };
    let Some(mesh_key) = view_keys.get(&extracted.retained_view_entity) else { return };
    let view_key = MeshPipelineViewLayoutKey::from(*mesh_key);
    let multisampled = *msaa != Msaa::Off;
    let format = target.main_texture_format();
    let id = *pipelines.0.entry((view_key, format)).or_insert_with(|| {
        let mut defs: Vec<bevy::shader::ShaderDefVal> = Vec::new();
        if multisampled {
            defs.push("MULTISAMPLED".into());
        }
        let view_layout = shader.mesh_view_layouts.get_view_layout(view_key);
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("underwater".into()),
            layout: vec![view_layout.main_layout.clone(), shader.layouts[usize::from(multisampled)].clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.shader.clone(),
                shader_defs: defs,
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        })
    });
    let Some(pipeline) = pipeline_cache.get_render_pipeline(id) else { return };
    let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else { return };
    let device = ctx.render_device().clone();
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("underwater_params"),
        contents: bytemuck::bytes_of(&water.0),
        usage: BufferUsages::UNIFORM,
    });
    let post = target.post_process_write();
    let bind_group = device.create_bind_group(
        "underwater",
        &pipeline_cache.get_bind_group_layout(&shader.layouts[usize::from(multisampled)]),
        &BindGroupEntries::sequential((params.as_entire_binding(), depth_view, post.source, &shader.sampler)),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("underwater"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations::default(),
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
    pass.set_bind_group(1, &bind_group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_only_near_the_surface() {
        assert!(!CameraUnderwater::default().active());
        assert!(!CameraUnderwater { depth: -5.0, ..default() }.active());
        assert!(CameraUnderwater { depth: -0.5, ..default() }.active());
        assert!(CameraUnderwater { depth: 3.0, ..default() }.active());
        assert_eq!(std::mem::size_of::<GpuUnderwater>(), 48);
    }

    #[test]
    fn extraction_has_compatible_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_underwater).initialize(&mut world);
    }
}
