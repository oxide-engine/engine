//! Volumetric height fog, like Unreal's Exponential Height Fog with Volumetric
//! Fog on.
//!
//! The density falls with height: `density * exp(-falloff * (z - base_height))`
//! (below the base it grows, up to [`MAX_GROWTH`] times). A fullscreen pass,
//! after lighting and before post-processing, follows each pixel's ray all the
//! way to the surface, or out of the fog on the sky, so distant terrain and
//! the horizon fade with no edge:
//! - the optical depth of every segment is the exact integral of the
//!   exponential density (closed form), so even the kilometre-long segments
//!   far from the camera are right;
//! - in each segment the sun comes in with its shadow (the shadow map
//!   cascades), the Henyey-Greenstein phase and the fog attenuation between
//!   the point and the sun, analytic too;
//! - the clustered point and spot lights, with their shadows
//!   (`local_lights_intensity`, 0 turns them off);
//! - the ambient light is uniform (a sky of illuminance `ambient_intensity`).
//!
//! The ray is marched in `steps` segments up to the end of the sun's shadow
//! cascades: three quarters within the first 64 m, denser near the camera,
//! with a per-pixel start noise that changes every frame (TAA smooths it, SMAA
//! leaves a fine grain). The light shafts between trunks come from the sun
//! shadows. Past the cascades a few segments growing geometrically carry the
//! fog analytically to the end of the ray.
//!
//! The settings live in `RenderSettings::height_fog`: the extraction resolves
//! them per camera (own or global) with no components in the game world. The
//! camera gets Bevy's `VolumetricFog` (see `settings`), which makes the depth
//! readable.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::pbr::{MeshPipelineSystems, MeshPipelineViewLayoutKey, MeshPipelineViewLayouts, MeshViewBindGroup, ViewKeyCache};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, texture_depth_2d, texture_depth_2d_multisampled, uniform_buffer_sized};
use bevy::render::renderer::RenderDevice;
use bevy::render::texture::FallbackImage;
use bevy::render::render_resource::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::{ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, RenderApp, RenderStartup};
use bevy::shader::ShaderDefVal;
use bytemuck::{Pod, Zeroable};

use crate::settings::{HeightFogSettings, RenderInternal, RenderSettings, SceneCapture};

/// Sotto la quota di base la densità cresce al più di tanto.
pub const MAX_GROWTH: f32 = 8.0;

pub struct HeightFogPlugin;

impl Plugin for HeightFogPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "height_fog.wesl");
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<HeightFogPipelines>()
            .add_systems(RenderStartup, init_height_fog.after(MeshPipelineSystems))
            .add_systems(ExtractSchedule, extract_height_fog)
            .add_systems(Core3d, height_fog.after(Core3dSystems::MainPass).before(Core3dSystems::EarlyPostProcess));
    }
}

/// La nebbia d'altezza di una vista, già nei valori dello shader.
#[derive(Component, Clone, Copy)]
pub(crate) struct ViewHeightFog(GpuHeightFog);

/// `HeightFog` in `height_fog.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
pub(crate) struct GpuHeightFog {
    /// Colore della diffusione (albedo), w libero.
    color: [f32; 4],
    /// Luce ambiente: colore per illuminamento in lux, w libero.
    ambient: [f32; 4],
    /// density, base_height, falloff, one free.
    shape: [f32; 4],
    /// Anisotropy, sun intensity, march steps, max growth below the base.
    lighting: [f32; 4],
    /// Point and spot light intensity; cloud shadow strength (0 = none) and
    /// the side of the cloud shadow map in metres, filled per view; one free.
    local: [f32; 4],
}

impl GpuHeightFog {
    pub(crate) fn from_settings(s: &HeightFogSettings) -> Self {
        let color = s.color.to_linear();
        let ambient = s.ambient_color.to_linear();
        let lux = s.ambient_intensity.max(0.0);
        Self {
            color: [color.red, color.green, color.blue, 0.0],
            ambient: [ambient.red * lux, ambient.green * lux, ambient.blue * lux, 0.0],
            shape: [s.density.max(0.0), s.base_height, s.falloff.max(1e-4), 0.0],
            lighting: [s.anisotropy.clamp(-0.95, 0.95), s.sun_intensity.max(0.0), s.steps.clamp(4, 128) as f32, MAX_GROWTH],
            local: [s.local_lights_intensity.max(0.0), 0.0, 0.0, 0.0],
        }
    }
}

/// Le camere 3D del gioco con la nebbia d'altezza accesa, nelle impostazioni
/// proprie o in quelle globali (come `settings::resolved`).
fn extract_height_fog(
    mut commands: Commands,
    cameras: Extract<Query<(RenderEntity, &Camera, Option<&RenderSettings>, Option<&crate::view_style::ViewStyle>), (With<Camera3d>, Or<(Without<RenderInternal>, With<SceneCapture>)>)>>,
    globals: Extract<Query<(Entity, &RenderSettings), Without<Camera>>>,
    scalability: Extract<Option<Res<crate::scalability::RenderScalability>>>,
    layer: Extract<Option<Res<crate::sky::SkyLayer>>>,
) {
    let global = globals.iter().min_by_key(|(entity, _)| *entity).map(|(_, s)| s);
    let layer = layer.as_deref().cloned().unwrap_or_default();
    for (render_entity, camera, own, style) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        match crate::sky::layered(own.or(global), crate::sky::layer_for(&layer, style)).filter(|s| camera.is_active && s.height_fog.enabled && s.height_fog.density > 0.0) {
            Some(settings) => {
                // `r.height_fog.max_steps`.
                let fog = match scalability.as_deref() {
                    Some(scalability) => scalability.height_fog(&settings.height_fog),
                    None => settings.height_fog.clone(),
                };
                entity.insert(ViewHeightFog(GpuHeightFog::from_settings(&fog)));
            }
            None => {
                entity.remove::<ViewHeightFog>();
            }
        }
    }
}

#[derive(Resource)]
pub(crate) struct HeightFogShader {
    mesh_view_layouts: MeshPipelineViewLayouts,
    /// Il gruppo 1, senza e con MSAA.
    layouts: [BindGroupLayoutDescriptor; 2],
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    cloud_sampler: Sampler,
}

#[derive(Resource, Default)]
pub(crate) struct HeightFogPipelines(HashMap<(MeshPipelineViewLayoutKey, TextureFormat), CachedRenderPipelineId>);

fn init_height_fog(
    mut commands: Commands,
    mesh_view_layouts: Res<MeshPipelineViewLayouts>,
    fullscreen: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
    device: Res<RenderDevice>,
) {
    let cloud_sampler = device.create_sampler(&SamplerDescriptor {
        label: Some("height_fog_cloud_shadow"),
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    });
    let layout = |label: &'static str, multisampled: bool| {
        BindGroupLayoutDescriptor::new(
            label,
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    uniform_buffer_sized(false, None),
                    if multisampled { texture_depth_2d_multisampled() } else { texture_depth_2d() },
                    // The cloud shadow map of the view, or a white texture.
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                ),
            ),
        )
    };
    commands.insert_resource(HeightFogShader {
        mesh_view_layouts: mesh_view_layouts.clone(),
        layouts: [layout("height_fog", false), layout("height_fog_msaa", true)],
        shader: load_embedded_asset!(asset_server.as_ref(), "height_fog.wesl"),
        fullscreen: fullscreen.clone(),
        cloud_sampler,
    });
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn height_fog(
    view: ViewQuery<(
        &ViewTarget,
        &ViewDepthStencilTexture,
        &ExtractedView,
        &MeshViewBindGroup,
        &Msaa,
        &ViewHeightFog,
        Option<&crate::clouds::ViewClouds>,
        Option<&crate::clouds::ViewCloudShadowMap>,
    )>,
    shader: Option<Res<HeightFogShader>>,
    fallback: Res<FallbackImage>,
    mut pipelines: ResMut<HeightFogPipelines>,
    pipeline_cache: Res<PipelineCache>,
    view_keys: Res<ViewKeyCache>,
    mut ctx: RenderContext,
) {
    let (target, depth, extracted, view_bind_group, msaa, fog, clouds, cloud_map) = view.into_inner();
    let Some(shader) = shader else { return };
    let Some(mesh_key) = view_keys.get(&extracted.retained_view_entity) else { return };
    let view_key = MeshPipelineViewLayoutKey::from(*mesh_key);
    let multisampled = *msaa != Msaa::Off;
    let format = target.main_texture_format();
    let id = *pipelines.0.entry((view_key, format)).or_insert_with(|| {
        let mut defs: Vec<ShaderDefVal> = vec!["SHADOW_FILTER_METHOD_HARDWARE_2X2".into()];
        if multisampled {
            defs.push("MULTISAMPLED".into());
        }
        let view_layout = shader.mesh_view_layouts.get_view_layout(view_key);
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("height_fog".into()),
            layout: vec![view_layout.main_layout.clone(), shader.layouts[usize::from(multisampled)].clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.shader.clone(),
                shader_defs: defs,
                targets: vec![Some(ColorTargetState {
                    format,
                    // Sopra la scena: colore premoltiplicato, alpha = quanto la nebbia copre.
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::OneMinusSrcAlpha,
                            operation: BlendOperation::Add,
                        },
                        alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        })
    });
    let Some(pipeline) = pipeline_cache.get_render_pipeline(id) else { return };
    let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else { return };
    let device = ctx.render_device().clone();
    // The cloud shadows darken the sun in the fog too (light shafts between
    // clouds), with the map the ground shadows use this frame.
    let mut gpu = fog.0;
    let shadow_map = match (clouds, cloud_map) {
        (Some(clouds), Some(map)) => {
            gpu.local[1] = clouds.0.shadow[1];
            gpu.local[2] = clouds.0.shadow[0];
            &map.0.default_view
        }
        _ => &fallback.d2.texture_view,
    };
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("height_fog_params"),
        contents: bytemuck::bytes_of(&gpu),
        usage: BufferUsages::UNIFORM,
    });
    let bind_group = device.create_bind_group(
        "height_fog",
        &pipeline_cache.get_bind_group_layout(&shader.layouts[usize::from(multisampled)]),
        &BindGroupEntries::sequential((params.as_entire_binding(), depth_view, shadow_map, &shader.cloud_sampler)),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("height_fog"),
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
    let span = diagnostics.pass_span(&mut pass, "height_fog");
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
    pass.set_bind_group(1, &bind_group, &[]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i_valori_dello_shader_restano_nei_limiti() {
        let settings = HeightFogSettings { falloff: 0.0, steps: 1000, anisotropy: 2.0, ..default() };
        let gpu = GpuHeightFog::from_settings(&settings);
        assert!(gpu.shape[2] > 0.0, "il falloff non può essere zero: lo shader divide");
        assert_eq!(gpu.lighting[2], 128.0);
        assert!(gpu.lighting[0] < 1.0);
        assert_eq!(std::mem::size_of::<GpuHeightFog>(), 80);
    }

    #[test]
    fn l_estrazione_ha_accessi_compatibili() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        let mut system = IntoSystem::into_system(extract_height_fog);
        system.initialize(&mut world);
    }
}
