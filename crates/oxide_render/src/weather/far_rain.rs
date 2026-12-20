//! Far rain: heavy rain beyond the drops of the particles.
//!
//! The rain effect fills a box of 40 m around the camera. From there on a downpour is
//! read as sheets, not as drops: two layers of streaks scroll on cylinders around the
//! view, slanted by the wind, hidden by whatever is nearer and by the precipitation map
//! under a roof. They fade in with `rain` above 0.4 and follow the weather of the camera's place.
//! `r.weather.far_rain` turns them off.
//!
//! The pass comes after the height fog and before the first post-process, so bloom and
//! exposure see the rain as part of the scene.

use bevy::asset::uuid_handle;
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::light::GlobalAmbientLight;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{texture_2d, texture_depth_2d, uniform_buffer, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::{ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Extract, ExtractSchedule, RenderApp, RenderStartup};

use super::ViewWeather;
use super::depth_map::PrecipitationMapGpu;
use super::gpu::WeatherDataGpu;
use crate::scalability::RenderScalability;
use crate::settings::{RenderInternal, ResolvedRenderSettings};
use crate::view_style::ViewStyle;

const SHADER: Handle<Shader> = uuid_handle!("2d0f7c8e-93a4-4c1b-8b6e-6b1c0a5e7f93");

/// How much far rain there is for `rain`: none in a steady rain, all in a downpour.
pub fn far_rain_amount(rain: f32) -> f32 {
    let t = ((rain - 0.4) / 0.6).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `FarRain` in the shader, for a view that draws it.
#[repr(C)]
#[derive(Component, Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct ViewFarRain {
    light: [f32; 3],
    amount: f32,
}

#[derive(Resource)]
struct FarRainPipeline {
    layout: BindGroupLayoutDescriptor,
    fullscreen: FullscreenShader,
    by_format: HashMap<TextureFormat, CachedRenderPipelineId>,
}

fn source() -> String {
    crate::weather_shader::with_weather(include_str!("far_rain.wesl"))
}

pub(crate) fn build(app: &mut App) {
    if let Some(mut shaders) = app.world_mut().get_resource_mut::<Assets<Shader>>() {
        let _ = shaders.insert(&SHADER, Shader::from_wesl(source(), "oxide_render/weather/far_rain.wesl"));
    }
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app.add_systems(RenderStartup, init_pipeline).add_systems(ExtractSchedule, extract_views).add_systems(
        Core3d,
        far_rain.after(Core3dSystems::MainPass).after(crate::height_fog::height_fog).before(Core3dSystems::EarlyPostProcess),
    );
}

#[allow(clippy::type_complexity)]
fn extract_views(
    mut commands: Commands,
    weather: Extract<Option<Res<ViewWeather>>>,
    scalability: Extract<Option<Res<RenderScalability>>>,
    ambient: Extract<Option<Res<GlobalAmbientLight>>>,
    suns: Extract<Query<(&DirectionalLight, &GlobalTransform), Without<RenderInternal>>>,
    cameras: Extract<Query<(RenderEntity, &Camera, Option<&ResolvedRenderSettings>, Option<&ViewStyle>), (With<Camera3d>, Without<RenderInternal>)>>,
) {
    let on = scalability.as_deref().is_none_or(|s| s.weather.far_rain);
    let amount = weather.as_deref().filter(|w| on && w.active).map_or(0.0, |w| far_rain_amount(w.values.rain));
    // The sky's light as for the lit particles: the ambient light, or a fifth of the sun
    // above the horizon where the sky lights the level through an environment map.
    let color = |c: Color, strength: f32| {
        let c = c.to_linear();
        Vec3::new(c.red, c.green, c.blue) * strength
    };
    let sky = ambient.as_deref().map_or(Vec3::ZERO, |a| color(a.color, a.brightness));
    let sun: Vec3 = suns.iter().map(|(light, at)| color(light.color, light.illuminance * at.back().z.max(0.0) * 0.2 * std::f32::consts::FRAC_1_PI)).sum();
    // Rain is a little blue, as the drops.
    let light = sky.max(sun) * Vec3::new(0.83, 0.91, 1.0);
    for (render_entity, camera, resolved, style) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        let lit = style.is_none_or(|s| *s == ViewStyle::Lit);
        if amount > 0.001 && camera.is_active && lit && resolved.is_some() {
            entity.insert(ViewFarRain { light: light.to_array(), amount });
        } else {
            entity.remove::<ViewFarRain>();
        }
    }
}

fn init_pipeline(mut commands: Commands, fullscreen: Res<FullscreenShader>) {
    let layout = BindGroupLayoutDescriptor::new(
        "far_rain",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<ViewUniform>(true),
                texture_depth_2d(),
                uniform_buffer_sized(false, None),
                texture_2d(TextureSampleType::Float { filterable: false }),
                uniform_buffer_sized(false, None),
                uniform_buffer_sized(false, None),
            ),
        ),
    );
    commands.insert_resource(FarRainPipeline { layout, fullscreen: fullscreen.clone(), by_format: HashMap::default() });
}

fn far_rain(
    view: ViewQuery<(&ViewTarget, &ViewPrepassTextures, &ViewUniformOffset, &ViewFarRain)>,
    pipeline: Option<ResMut<FarRainPipeline>>,
    weather: Option<Res<WeatherDataGpu>>,
    map: Option<Res<PrecipitationMapGpu>>,
    view_uniforms: Res<ViewUniforms>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, prepass, offset, rain) = view.into_inner();
    let (Some(mut pipeline), Some(weather), Some(map)) = (pipeline, weather, map) else { return };
    let (Some(depth), Some(view_binding)) = (prepass.depth_only_view(), view_uniforms.uniforms.binding()) else { return };
    let format = target.main_texture_format();
    let pipeline = &mut *pipeline;
    let id = *pipeline.by_format.entry(format).or_insert_with(|| {
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("far_rain".into()),
            layout: vec![pipeline.layout.clone()],
            vertex: pipeline.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: SHADER,
                targets: vec![Some(ColorTargetState {
                    format,
                    // The rain covers what is behind it by its alpha; its light is already multiplied.
                    blend: Some(BlendState {
                        color: BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::OneMinusSrcAlpha, operation: BlendOperation::Add },
                        alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        })
    });
    let Some(render_pipeline) = pipeline_cache.get_render_pipeline(id) else { return };
    let device = ctx.render_device().clone();
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("far_rain_params"),
        contents: bytemuck::bytes_of(rain),
        usage: BufferUsages::UNIFORM,
    });
    let group = device.create_bind_group(
        "far_rain",
        &pipeline_cache.get_bind_group_layout(&pipeline.layout),
        &BindGroupEntries::sequential((
            view_binding,
            depth,
            weather.buffer.as_entire_binding(),
            &map.view,
            map.uniform.as_entire_binding(),
            params.as_entire_binding(),
        )),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("far_rain"),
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
    let span = bevy::render::diagnostic::RecordDiagnostics::pass_span(&diagnostics, &mut pass, "far_rain");
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(0, &group, &[offset.offset]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_views).initialize(&mut world);
        IntoSystem::into_system(init_pipeline).initialize(&mut World::new());
        IntoSystem::into_system(far_rain).initialize(&mut World::new());
    }

    #[test]
    fn far_rain_is_for_heavy_rain() {
        assert_eq!((far_rain_amount(0.0), far_rain_amount(0.4)), (0.0, 0.0));
        assert!(far_rain_amount(0.6) > 0.1 && far_rain_amount(0.6) < 0.4);
        assert_eq!(far_rain_amount(1.0), 1.0);
        assert_eq!(size_of::<ViewFarRain>(), 16);
    }

    /// The passes of the weather without what comes from Bevy, so naga can read them: a
    /// reserved word or a wrong type fails here, not in the game.
    #[test]
    fn the_shaders_pass_naga() {
        let bevy = r#"
struct View { world_from_clip: mat4x4<f32>, world_position: vec3<f32>, exposure: f32 }
struct FullscreenVertexOutput { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }
const DEFERRED_FLAGS_UNLIT_BIT: u32 = 1u;
fn octahedral_encode(v: vec3<f32>) -> vec2<f32> { return v.xy; }
fn octahedral_decode(v: vec2<f32>) -> vec3<f32> { return vec3(v, 1.0); }
fn unpack_24bit_normal(v: u32) -> vec2<f32> { return vec2(f32(v)); }
fn unpack_flags(v: u32) -> u32 { return v >> 24u; }
fn pack_24bit_normal_and_flags(n: vec2<f32>, f: u32) -> u32 { return u32(n.x) | (f << 24u); }
fn unpack_unorm4x8_(v: u32) -> vec4<f32> { return unpack4x8unorm(v); }
fn pack_unorm4x8_(v: vec4<f32>) -> u32 { return pack4x8unorm(v); }
"#;
        for source in [source(), crate::weather_shader::with_weather(include_str!("surface.wesl"))] {
            // The imports are at the top, before the first declaration.
            let start = source.find("@group").unwrap().min(source.find("struct FarRain").unwrap_or(usize::MAX));
            let source = format!("{bevy}{}", &source[start..]);
            let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|e| panic!("{e:?}"));
        }
    }
}
