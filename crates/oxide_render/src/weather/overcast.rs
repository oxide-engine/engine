//! The light of a cloudy sky.
//!
//! The atmosphere lights the level through an environment map that Bevy renders each
//! frame without clouds: under a closed sky the shadows, the puddles and the snow would
//! stay as blue as on a clear day. Right after Bevy draws the map, this pass fades it
//! towards the grey of an overcast sky by how much of the sky is cloud. Everything that
//! reads the map follows: Bevy's ambient light and reflections, and Patina's sky.
//!
//! It follows the clouds of each camera's resolved settings, so also the weather of a
//! zone and the clouds of a level without a Sky.

use bevy::asset::uuid_handle;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::core_3d::main_opaque_pass_3d;
use bevy::light::{AtmosphereEnvironmentMapLight, GeneratedEnvironmentMapLight};
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{texture_2d_array, texture_storage_2d_array, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::texture::{CachedTexture, GpuImage, TextureCache};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};

use crate::settings::{RenderInternal, ResolvedRenderSettings};

const SHADER: Handle<Shader> = uuid_handle!("7c1e6d54-2f0b-4f7e-8a43-c0d9a61be275");

/// How much of the sky's light is the clouds', for a cloud coverage: scattered clouds
/// leave the light blue, a closed sky is grey.
pub fn overcast_amount(coverage: f32) -> f32 {
    let t = ((coverage - 0.3) / 0.6).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t) * 0.97
}

/// The mean luminance of a closed sky (cd/m²) under a sun of `illuminance` lux at a
/// height whose sine is `height`: about a quarter of the sunlight comes through.
pub fn overcast_luminance(illuminance: f32, height: f32) -> f32 {
    // A little light before the sun rises and after it sets.
    let light = (height + 0.05).max(0.0) / 1.05;
    illuminance.max(0.0) * light * 0.25 * std::f32::consts::FRAC_1_PI
}

/// `Overcast` in the shader, and the map of the camera it is for.
#[derive(Component, Clone)]
struct ViewOvercast {
    map: AssetId<Image>,
    luminance: f32,
    amount: f32,
}

/// The map without clouds, to read while the other is written.
#[derive(Component)]
struct ClearSky(CachedTexture);

#[derive(Resource)]
struct OvercastPipeline {
    layout: BindGroupLayoutDescriptor,
    pipeline: CachedComputePipelineId,
}

pub(crate) fn build(app: &mut App) {
    if let Some(mut shaders) = app.world_mut().get_resource_mut::<Assets<Shader>>() {
        let _ = shaders.insert(&SHADER, Shader::from_wgsl(include_str!("overcast.wgsl"), "oxide_render/weather/overcast.wgsl"));
    }
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(ExtractSchedule, extract_views)
        .add_systems(Render, prepare_textures.in_set(RenderSystems::PrepareResources))
        // Bevy draws the map between the prepass and the main pass: first thing after it.
        .add_systems(Core3d, cover_sky.in_set(Core3dSystems::MainPass).before(main_opaque_pass_3d));
}

#[allow(clippy::type_complexity)]
fn extract_views(
    mut commands: Commands,
    suns: Extract<Query<(&DirectionalLight, &GlobalTransform), Without<RenderInternal>>>,
    cameras: Extract<
        Query<(RenderEntity, &Camera, Option<&ResolvedRenderSettings>, Option<&GeneratedEnvironmentMapLight>, Has<AtmosphereEnvironmentMapLight>), With<Camera3d>>,
    >,
) {
    let sun = suns.iter().max_by(|a, b| a.0.illuminance.total_cmp(&b.0.illuminance));
    let luminance = sun.map_or(0.0, |(light, at)| overcast_luminance(light.illuminance, at.back().z));
    for (render_entity, camera, resolved, map, atmosphere) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        let coverage = resolved.filter(|r| r.settings.clouds.enabled).map_or(0.0, |r| r.settings.clouds.coverage);
        let amount = overcast_amount(coverage);
        match map.filter(|_| camera.is_active && atmosphere && amount > 0.001) {
            Some(map) => {
                entity.insert(ViewOvercast { map: map.environment_map.id(), luminance, amount });
            }
            None => {
                entity.remove::<(ViewOvercast, ClearSky)>();
            }
        }
    }
}

fn init_pipeline(mut commands: Commands, pipeline_cache: Res<PipelineCache>) {
    let layout = BindGroupLayoutDescriptor::new(
        "weather_overcast",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                texture_2d_array(TextureSampleType::Float { filterable: false }),
                texture_storage_2d_array(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                uniform_buffer_sized(false, None),
            ),
        ),
    );
    let pipeline = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("weather_overcast".into()),
        layout: vec![layout.clone()],
        shader: SHADER,
        entry_point: Some("cover_sky".into()),
        ..default()
    });
    commands.insert_resource(OvercastPipeline { layout, pipeline });
}

fn prepare_textures(
    mut commands: Commands,
    views: Query<(Entity, &ViewOvercast)>,
    images: Res<RenderAssets<GpuImage>>,
    mut cache: ResMut<TextureCache>,
    device: Res<RenderDevice>,
) {
    for (entity, view) in &views {
        let Some(map) = images.get(view.map) else { continue };
        let texture = cache.get(
            &device,
            TextureDescriptor {
                label: Some("weather_clear_sky"),
                size: map.texture.size(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );
        commands.entity(entity).insert(ClearSky(texture));
    }
}

/// Bevy draws the maps of all the cameras for each view with an atmosphere, so all of
/// them are covered again after each.
fn cover_sky(
    _view: ViewQuery<&ViewOvercast>,
    views: Query<(&ViewOvercast, &ClearSky)>,
    pipeline: Option<Res<OvercastPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    images: Res<RenderAssets<GpuImage>>,
    mut ctx: RenderContext,
) {
    let Some(pipeline) = pipeline else { return };
    let Some(compute) = pipeline_cache.get_compute_pipeline(pipeline.pipeline) else { return };
    let device = ctx.render_device().clone();
    for (view, clear) in &views {
        let Some(map) = images.get(view.map) else { continue };
        let size = map.texture.size();
        let array = TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..default() };
        let params = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("weather_overcast_params"),
            contents: bytemuck::bytes_of(&[view.luminance, view.amount, 0.0, 0.0]),
            usage: BufferUsages::UNIFORM,
        });
        let group = device.create_bind_group(
            "weather_overcast",
            &pipeline_cache.get_bind_group_layout(&pipeline.layout),
            &BindGroupEntries::sequential((&clear.0.texture.create_view(&array), &map.texture.create_view(&array), params.as_entire_binding())),
        );
        let encoder = ctx.command_encoder();
        encoder.copy_texture_to_texture(map.texture.as_image_copy(), clear.0.texture.as_image_copy(), size);
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("weather_overcast"), timestamp_writes: None });
        pass.set_pipeline(compute);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(size.width.div_ceil(8), size.height.div_ceil(8), 6);
    }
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
        IntoSystem::into_system(prepare_textures).initialize(&mut World::new());
        IntoSystem::into_system(cover_sky).initialize(&mut World::new());
    }

    #[test]
    fn scattered_clouds_leave_the_light_of_the_sky_alone() {
        assert_eq!((overcast_amount(0.0), overcast_amount(0.3)), (0.0, 0.0));
        assert!(overcast_amount(0.55) < 0.5 && overcast_amount(0.92) > 0.95);
        // A grey day at noon is several thousand cd/m²; the night is dark.
        assert!((6000.0..9000.0).contains(&overcast_luminance(100_000.0, 1.0)));
        assert_eq!(overcast_luminance(100_000.0, -0.3), 0.0);
    }

    #[test]
    fn the_top_of_the_map_is_the_sky() {
        // `height_of` in the shader reads Y: the cubemaps have the sky of the world there.
        assert_eq!(crate::axes::cube_direction(Vec3::Z), Vec3::Y);
        assert!(include_str!("overcast.wgsl").contains("return normalize(dir).y;"));
    }

    #[test]
    fn the_shader_passes_naga() {
        let source = include_str!("overcast.wgsl");
        let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }
}
