//! Film grain (`RenderSettings::film_grain`): a fine noise that
//! changes on every frame, stronger in the shadows and mid tones than in the highlights.
//!
//! A full-screen pass after tonemapping and antialiasing (which would otherwise
//! blur it), before the final upscale: it works on the colors as
//! they will be seen. The settings are resolved per camera in the extraction, like the
//! height fog.

use bevy::anti_alias::fxaa::fxaa;
use bevy::anti_alias::smaa::smaa;
use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::core_pipeline::upscaling::upscaling;
use bevy::diagnostic::FrameCount;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::ViewTarget;
use bevy::render::{Extract, ExtractSchedule, RenderApp, RenderStartup};
use bytemuck::{Pod, Zeroable};

use crate::settings::{FilmGrainSettings, RenderInternal, RenderSettings};

pub struct FilmGrainPlugin;

impl Plugin for FilmGrainPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "film_grain.wesl");
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<FilmGrainPipelines>()
            .add_systems(RenderStartup, init_film_grain)
            .add_systems(ExtractSchedule, extract_film_grain)
            .add_systems(
                Core3d,
                film_grain.after(tonemapping).after(fxaa).after(smaa).before(upscaling).in_set(Core3dSystems::PostProcess),
            );
    }
}

/// The grain of a view, in the shader's values.
#[derive(Component, Clone, Copy)]
pub(crate) struct ViewFilmGrain(GpuFilmGrain);

/// `FilmGrain` in `film_grain.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
struct GpuFilmGrain {
    intensity: f32,
    /// Side of a grain, in pixels.
    size: f32,
    /// How much grain is left in the highlights (0..1).
    highlights: f32,
    /// The frame, to change the noise.
    frame: u32,
}

impl GpuFilmGrain {
    fn from_settings(s: &FilmGrainSettings) -> Self {
        Self {
            intensity: s.intensity.clamp(0.0, 1.0),
            size: s.size.clamp(1.0, 8.0),
            highlights: s.highlights.clamp(0.0, 1.0),
            frame: 0,
        }
    }
}

fn extract_film_grain(
    mut commands: Commands,
    cameras: Extract<Query<(RenderEntity, &Camera, Option<&RenderSettings>), (With<Camera3d>, Without<RenderInternal>)>>,
    globals: Extract<Query<(Entity, &RenderSettings), Without<Camera>>>,
) {
    let global = globals.iter().min_by_key(|(entity, _)| *entity).map(|(_, s)| s);
    for (render_entity, camera, own) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        match own.or(global).filter(|s| camera.is_active && s.film_grain.enabled && s.film_grain.intensity > 0.0) {
            Some(settings) => {
                entity.insert(ViewFilmGrain(GpuFilmGrain::from_settings(&settings.film_grain)));
            }
            None => {
                entity.remove::<ViewFilmGrain>();
            }
        }
    }
}

#[derive(Resource)]
pub(crate) struct FilmGrainShader {
    layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

#[derive(Resource, Default)]
pub(crate) struct FilmGrainPipelines(HashMap<TextureFormat, CachedRenderPipelineId>);

fn init_film_grain(mut commands: Commands, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>) {
    commands.insert_resource(FilmGrainShader {
        layout: BindGroupLayoutDescriptor::new(
            "film_grain",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (texture_2d(TextureSampleType::Float { filterable: false }), uniform_buffer_sized(false, None)),
            ),
        ),
        shader: load_embedded_asset!(asset_server.as_ref(), "film_grain.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

pub(crate) fn film_grain(
    view: ViewQuery<(&ViewTarget, &ViewFilmGrain)>,
    shader: Option<Res<FilmGrainShader>>,
    mut pipelines: ResMut<FilmGrainPipelines>,
    pipeline_cache: Res<PipelineCache>,
    frame: Option<Res<FrameCount>>,
    mut ctx: RenderContext,
) {
    let (target, grain) = view.into_inner();
    let Some(shader) = shader else { return };
    let format = target.main_texture_format();
    let id = *pipelines.0.entry(format).or_insert_with(|| {
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("film_grain".into()),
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
    let mut params = grain.0;
    params.frame = frame.map_or(0, |f| f.0);
    let device = ctx.render_device().clone();
    let buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("film_grain_params"),
        contents: bytemuck::bytes_of(&params),
        usage: BufferUsages::UNIFORM,
    });
    let post = target.post_process_write();
    let bind_group = device.create_bind_group(
        "film_grain",
        &pipeline_cache.get_bind_group_layout(&shader.layout),
        &BindGroupEntries::sequential((post.source, buffer.as_entire_binding())),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("film_grain"),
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
    fn shader_values_stay_in_range() {
        let settings = FilmGrainSettings { intensity: 5.0, size: 0.0, highlights: -1.0, ..default() };
        let gpu = GpuFilmGrain::from_settings(&settings);
        assert_eq!(gpu.intensity, 1.0);
        assert_eq!(gpu.size, 1.0);
        assert_eq!(gpu.highlights, 0.0);
        assert_eq!(std::mem::size_of::<GpuFilmGrain>(), 16);
    }

    #[test]
    fn extraction_has_compatible_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        let mut system = IntoSystem::into_system(extract_film_grain);
        system.initialize(&mut world);
    }
}
