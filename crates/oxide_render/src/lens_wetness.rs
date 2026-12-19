//! Water on the lens: one pass for the whole engine (`docs/water.md`, *Wet
//! lens*; shared with the weather).
//!
//! A camera with [`LensWetness`] gets drops on the lens that bend the picture
//! behind them, and, when it has just come out of the water, a sheet that
//! runs down in streaks and breaks into drops as it drains. Several sources
//! feed the same component, each its own field: the water writes `sheet`
//! (it fades by itself in a few seconds), the weather `drops` (rain). The
//! pass runs after tone mapping and before the film grain.

use bevy::anti_alias::fxaa::fxaa;
use bevy::anti_alias::smaa::smaa;
use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::core_pipeline::upscaling::upscaling;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::ViewTarget;
use bevy::render::{Extract, ExtractSchedule, RenderApp, RenderStartup};
use bytemuck::{Pod, Zeroable};

/// Water on a camera's lens, 0–1 each.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Reflect)]
#[reflect(Component, Default)]
pub struct LensWetness {
    /// A sheet of water running off, after the camera comes out of it.
    pub sheet: f32,
    /// Drops sitting on the lens (rain).
    pub drops: f32,
}

impl LensWetness {
    pub fn is_dry(&self) -> bool {
        self.sheet <= 0.001 && self.drops <= 0.001
    }
}

pub struct LensWetnessPlugin;

impl Plugin for LensWetnessPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "lens_wetness.wesl");
        app.register_type::<LensWetness>();
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<LensPipelines>()
            .add_systems(RenderStartup, init_lens)
            .add_systems(ExtractSchedule, extract_lens)
            .add_systems(
                Core3d,
                lens_wetness
                    .after(tonemapping)
                    .after(fxaa)
                    .after(smaa)
                    .before(crate::film_grain::film_grain)
                    .before(upscaling)
                    .in_set(Core3dSystems::PostProcess),
            );
    }
}

#[derive(Component, Clone, Copy)]
struct ViewLens(GpuLens);

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
struct GpuLens {
    sheet: f32,
    drops: f32,
    time: f32,
    aspect: f32,
}

fn extract_lens(mut commands: Commands, time: Extract<Res<Time<Real>>>, cameras: Extract<Query<(RenderEntity, &Camera, Option<&LensWetness>), With<Camera3d>>>) {
    for (render_entity, camera, lens) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        match lens.filter(|lens| camera.is_active && !lens.is_dry()) {
            Some(lens) => {
                let size = camera.logical_viewport_size().unwrap_or(Vec2::ONE);
                entity.insert(ViewLens(GpuLens {
                    sheet: lens.sheet.clamp(0.0, 1.0),
                    drops: lens.drops.clamp(0.0, 1.0),
                    time: time.elapsed_secs_wrapped(),
                    aspect: size.x / size.y.max(1.0),
                }));
            }
            None => {
                entity.remove::<ViewLens>();
            }
        }
    }
}

#[derive(Resource)]
struct LensShader {
    layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    sampler: Sampler,
}

#[derive(Resource, Default)]
struct LensPipelines(HashMap<TextureFormat, CachedRenderPipelineId>);

fn init_lens(mut commands: Commands, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>, device: Res<RenderDevice>) {
    commands.insert_resource(LensShader {
        layout: BindGroupLayoutDescriptor::new(
            "lens_wetness",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (texture_2d(TextureSampleType::Float { filterable: true }), sampler(SamplerBindingType::Filtering), uniform_buffer_sized(false, None)),
            ),
        ),
        shader: load_embedded_asset!(asset_server.as_ref(), "lens_wetness.wesl"),
        fullscreen: fullscreen.clone(),
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("lens_wetness"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            ..default()
        }),
    });
}

fn lens_wetness(
    view: ViewQuery<(&ViewTarget, &ViewLens)>,
    shader: Option<Res<LensShader>>,
    mut pipelines: ResMut<LensPipelines>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, lens) = view.into_inner();
    let Some(shader) = shader else { return };
    let format = target.main_texture_format();
    let id = *pipelines.0.entry(format).or_insert_with(|| {
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("lens_wetness".into()),
            layout: vec![shader.layout.clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.shader.clone(),
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        })
    });
    let Some(pipeline) = pipeline_cache.get_render_pipeline(id) else { return };
    let device = ctx.render_device().clone();
    let buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("lens_wetness_params"),
        contents: bytemuck::bytes_of(&lens.0),
        usage: BufferUsages::UNIFORM,
    });
    let post = target.post_process_write();
    let bind_group = device.create_bind_group(
        "lens_wetness",
        &pipeline_cache.get_bind_group_layout(&shader.layout),
        &BindGroupEntries::sequential((post.source, &shader.sampler, buffer.as_entire_binding())),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("lens_wetness"),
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
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dry_lens_skips_the_pass() {
        assert!(LensWetness::default().is_dry());
        assert!(!LensWetness { sheet: 0.5, drops: 0.0 }.is_dry());
        assert_eq!(std::mem::size_of::<GpuLens>(), 16);
    }

    #[test]
    fn extraction_has_compatible_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_lens).initialize(&mut world);
    }
}
