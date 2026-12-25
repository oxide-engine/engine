//! The surface pass: wet ground, puddles, ripples, streaks, snow and dust on every
//! opaque surface, by themselves.
//!
//! It runs between the G-buffer and the lighting: after Bevy's deferred prepass and
//! Facet's material passes, before the deferred lighting and Patina, so every kind of
//! mesh and material is covered. It reads the G-buffer and the depth and rewrites base
//! colour, roughness, metalness and normal. A pixel is skipped when its material set the
//! *weather handled* flag (bit 3 of the deferred flags) or is unlit; forward and
//! translucent surfaces are not touched.
//!
//! The G-buffer cannot be read and written in one pass: it is first copied into a
//! texture of the view, then drawn back with the weather on top. Nothing runs while
//! the surfaces are dry and clean (a level without rain renders the same).

use bevy::asset::uuid_handle;
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::deferred::DEFERRED_PREPASS_FORMAT;
use bevy::core_pipeline::prepass::{DeferredPrepass, ViewPrepassTextures};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::image::ToExtents;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_resource::binding_types::{texture_2d, texture_depth_2d, uniform_buffer, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::view::{ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};

use super::depth_map::{PrecipitationMapGpu, empty_map};
use super::gpu::WeatherDataGpu;
use crate::settings::{RenderInternal, ResolvedRenderSettings};
use crate::view_style::ViewStyle;

/// `surface.wesl` with the shared functions of the weather in it.
const SHADER: Handle<Shader> = uuid_handle!("5f1c9a37-60d2-4b0e-9d57-3c8f2b7de411");

/// A view whose surfaces take the weather.
#[derive(Component, Clone, Copy)]
struct WeatherSurfaces;

/// The copy of the G-buffer of a view.
#[derive(Component)]
struct GbufferCopy(CachedTexture);

#[derive(Resource)]
struct SurfacePipelines {
    layout: BindGroupLayoutDescriptor,
    copy: CachedRenderPipelineId,
    apply: CachedRenderPipelineId,
    empty_map: (TextureView, Buffer),
}

pub(crate) fn build(app: &mut App) {
    if let Some(mut shaders) = app.world_mut().get_resource_mut::<Assets<Shader>>() {
        let source = crate::weather_shader::with_weather(include_str!("surface.wesl"));
        let _ = shaders.insert(&SHADER, Shader::from_wesl(source, "oxide_render/weather/surface.wesl"));
    }
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .add_systems(RenderStartup, init_pipelines)
        .add_systems(ExtractSchedule, extract_views)
        .add_systems(Render, prepare_copies.in_set(RenderSystems::PrepareResources))
        .add_systems(
            Core3d,
            surface_pass
                .after(Core3dSystems::Prepass)
                .before(Core3dSystems::MainPass)
                .before(crate::patina::gather::patina_gather),
        );
}

/// The cameras of the game and of the editor, in the Lit view.
#[allow(clippy::type_complexity)]
fn extract_views(
    mut commands: Commands,
    cameras: Extract<Query<(RenderEntity, &Camera, Option<&ResolvedRenderSettings>, Option<&ViewStyle>), (With<Camera3d>, Without<RenderInternal>)>>,
) {
    for (render_entity, camera, resolved, style) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        let lit = style.is_none_or(|s| *s == ViewStyle::Lit);
        if camera.is_active && lit && resolved.is_some() {
            entity.insert(WeatherSurfaces);
        } else {
            entity.remove::<WeatherSurfaces>();
        }
    }
}

fn init_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    fullscreen: Res<FullscreenShader>,
    device: Res<RenderDevice>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "weather_surface",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<ViewUniform>(true),
                texture_2d(TextureSampleType::Uint),
                texture_depth_2d(),
                uniform_buffer_sized(false, None),
                texture_2d(TextureSampleType::Float { filterable: false }),
                uniform_buffer_sized(false, None),
            ),
        ),
    );
    let pipeline = |entry: &'static str| {
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some(format!("weather_surface_{entry}").into()),
            layout: vec![layout.clone()],
            vertex: fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: SHADER,
                entry_point: Some(entry.into()),
                targets: vec![Some(ColorTargetState { format: DEFERRED_PREPASS_FORMAT, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        })
    };
    let (copy, apply) = (pipeline("copy"), pipeline("apply"));
    commands.insert_resource(SurfacePipelines { layout, copy, apply, empty_map: empty_map(&device) });
}

/// A copy texture as big as the G-buffer, for each view that needs one this frame.
///
/// The size comes from the camera, as Bevy takes that of the G-buffer: its textures are made
/// in the same set, and here they may still be those of the frame before. When the
/// resolution went up the copy was too small, and what fell out of it came back black.
fn prepare_copies(
    mut commands: Commands,
    views: Query<(Entity, &ExtractedCamera), (With<WeatherSurfaces>, With<DeferredPrepass>)>,
    weather: Option<Res<WeatherDataGpu>>,
    mut cache: ResMut<TextureCache>,
    device: Res<RenderDevice>,
) {
    if !weather.is_some_and(|w| w.data.touches_surfaces()) {
        return;
    }
    for (entity, camera) in &views {
        let Some(size) = camera.physical_target_size else { continue };
        let texture = cache.get(
            &device,
            TextureDescriptor {
                label: Some("weather_surface_gbuffer_copy"),
                size: size.to_extents(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: DEFERRED_PREPASS_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );
        commands.entity(entity).insert(GbufferCopy(texture));
    }
}

#[allow(clippy::too_many_arguments)]
fn surface_pass(
    view: ViewQuery<(&ViewPrepassTextures, &ViewUniformOffset, &GbufferCopy), With<WeatherSurfaces>>,
    pipelines: Option<Res<SurfacePipelines>>,
    weather: Option<Res<WeatherDataGpu>>,
    map: Option<Res<PrecipitationMapGpu>>,
    view_uniforms: Res<ViewUniforms>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (prepass, view_offset, copy) = view.into_inner();
    let (Some(pipelines), Some(weather)) = (pipelines, weather) else { return };
    if !weather.data.touches_surfaces() {
        return;
    }
    let (Some(copy_pipeline), Some(apply_pipeline)) =
        (pipeline_cache.get_render_pipeline(pipelines.copy), pipeline_cache.get_render_pipeline(pipelines.apply))
    else {
        return;
    };
    let (Some(deferred), Some(depth)) = (prepass.deferred.as_ref(), prepass.depth_only_view()) else { return };
    let Some(view_binding) = view_uniforms.uniforms.binding() else { return };
    let (map_view, map_uniform) = match map.as_deref() {
        Some(map) => (&map.view, &map.uniform),
        None => (&pipelines.empty_map.0, &pipelines.empty_map.1),
    };
    let device = ctx.render_device().clone();
    let layout = pipeline_cache.get_bind_group_layout(&pipelines.layout);
    let group = |gbuffer: &TextureView| {
        device.create_bind_group(
            "weather_surface",
            &layout,
            &BindGroupEntries::sequential((
                view_binding.clone(),
                gbuffer,
                depth,
                weather.buffer.as_entire_binding(),
                map_view,
                map_uniform.as_entire_binding(),
            )),
        )
    };
    let from_gbuffer = group(&deferred.texture.default_view);
    let from_copy = group(&copy.0.default_view);
    let encoder = ctx.command_encoder();
    fn target(view: &TextureView) -> RenderPassColorAttachment<'_> {
        RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: Operations { load: LoadOp::Load, store: StoreOp::Store } }
    }
    {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("weather_surface_copy"),
            color_attachments: &[Some(target(&copy.0.default_view))],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(copy_pipeline);
        pass.set_bind_group(0, &from_gbuffer, &[view_offset.offset]);
        pass.draw(0..3, 0..1);
    }
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("weather_surface"),
        color_attachments: &[Some(target(&deferred.texture.default_view))],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(apply_pipeline);
    pass.set_bind_group(0, &from_copy, &[view_offset.offset]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_views).initialize(&mut world);
        IntoSystem::into_system(init_pipelines).initialize(&mut World::new());
        IntoSystem::into_system(prepare_copies).initialize(&mut World::new());
        IntoSystem::into_system(surface_pass).initialize(&mut World::new());
    }

    /// Bevy makes the G-buffer in the same set, before or after: whoever looks at it there
    /// may find the one of the frame before, with another size.
    #[test]
    fn the_copy_does_not_look_at_the_gbuffer_of_the_frame_before() {
        let mut world = World::new();
        let bevy::ecs::system::SystemAccess::Shared(access) = IntoSystem::into_system(prepare_copies).initialize(&mut world) else {
            panic!("it reads views and makes textures");
        };
        let reads = |id| access.combined_access().has_read(id);
        let gbuffer = world.register_component::<ViewPrepassTextures>();
        let camera = world.register_component::<ExtractedCamera>();
        assert!(!reads(gbuffer));
        assert!(reads(camera), "the size of this frame");
    }
}
