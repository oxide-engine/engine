//! Nuvole volumetriche (`RenderSettings::clouds`), come le Volumetric Clouds
//! di Unreal.
//!
//! - **Strato**: fra `bottom_altitude` e `bottom_altitude + thickness`, su
//!   sfere concentriche alla Terra dell'atmosfera (centro a −6360 km su Y):
//!   all'orizzonte lo strato scende come nel cielo vero.
//! - **Forma**: una texture 3D di rumore Perlin-Worley e Worley
//!   ([`crate::clouds_noise`]), generata sulla CPU in un thread la prima volta
//!   che una scena accende le nuvole. Una fetta del rumore a scala larga fa da
//!   mappa della copertura; la forma si arrotonda in basso e si assottiglia in
//!   alto; i dettagli erodono i bordi.
//! - **Luce**: il primo sole, con l'ombra delle nuvole stesse (sei campioni
//!   verso il sole) e la fase a due lobi; la diffusione multipla come luce
//!   quasi uniforme che penetra di più (`multiple_scattering`); il cielo come
//!   luce uniforme del suo colore, in frazione del sole. Niente sole, nuvole
//!   scure.
//! - **Come si disegna**: un pass a schermo intero dopo la luce e prima della
//!   nebbia d'altezza (che le copre se è più vicina), sopra il cielo e sopra la
//!   geometria più lontana delle nuvole. Il punto di partenza ha un rumore per
//!   pixel che cambia a ogni frame, che il TAA leviga.
//!
//! Le impostazioni si risolvono per camera nell'estrazione, come la nebbia
//! d'altezza. Non le vedono le camere interne (bake delle probe, card di
//! Patina); le nuvole non fanno ombra a terra.

use bevy::asset::{RenderAssetUsages, embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::pbr::{MeshPipelineSystems, MeshPipelineViewLayoutKey, MeshPipelineViewLayouts, MeshViewBindGroup, ViewKeyCache};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{
    sampler, texture_3d, texture_depth_2d, texture_depth_2d_multisampled, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::texture::GpuImage;
use bevy::render::view::{ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, RenderApp, RenderStartup};
use bevy::shader::ShaderDefVal;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use bytemuck::{Pod, Zeroable};

use crate::clouds_noise;
use crate::settings::{CloudsSettings, RenderInternal, RenderSettings};

pub struct CloudsPlugin;

impl Plugin for CloudsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "clouds.wesl");
        app.init_resource::<CloudNoise>()
            .add_plugins(ExtractResourcePlugin::<CloudNoise>::default())
            .add_systems(PostUpdate, generate_noise);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<CloudPipelines>()
            .add_systems(RenderStartup, init_clouds.after(MeshPipelineSystems))
            .add_systems(ExtractSchedule, extract_clouds)
            .add_systems(
                Core3d,
                clouds
                    .after(Core3dSystems::MainPass)
                    .before(crate::height_fog::height_fog)
                    .before(Core3dSystems::EarlyPostProcess),
            );
    }
}

/// La texture del rumore, quando è pronta.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
struct CloudNoise {
    image: Option<Handle<Image>>,
}

/// La generazione in corso.
#[derive(Default)]
struct NoiseTask(Option<Task<Vec<u8>>>);

/// La prima volta che una scena vuole le nuvole, il rumore si genera in un
/// thread (un secondo circa); finché non c'è le nuvole non si disegnano.
fn generate_noise(
    mut noise: ResMut<CloudNoise>,
    mut task: Local<NoiseTask>,
    mut images: ResMut<Assets<Image>>,
    settings: Query<&RenderSettings>,
) {
    if noise.image.is_some() {
        return;
    }
    match task.0.as_mut() {
        None => {
            if settings.iter().any(|s| s.clouds.enabled) {
                let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).max(1));
                task.0 = Some(AsyncComputeTaskPool::get().spawn(async move { clouds_noise::generate(threads) }));
            }
        }
        Some(running) => {
            if let Some(data) = block_on(future::poll_once(running)) {
                task.0 = None;
                noise.image = Some(images.add(noise_image(data)));
            }
        }
    }
}

fn noise_image(data: Vec<u8>) -> Image {
    let size = clouds_noise::SIZE as u32;
    let mut image = Image::new(
        Extent3d { width: size, height: size, depth_or_array_layers: size },
        TextureDimension::D3,
        data,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        address_mode_w: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        ..default()
    });
    image
}

/// Le nuvole di una vista, nei valori dello shader.
#[derive(Component, Clone, Copy)]
struct ViewClouds(GpuClouds);

/// `Clouds` in `clouds.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
struct GpuClouds {
    /// Colore (albedo), w = densità (estinzione per metro).
    color: [f32; 4],
    /// Quota della base, spessore, copertura, distanza massima.
    layer: [f32; 4],
    /// 1 / grandezza delle forme, 1 / grandezza dei dettagli, forza dei dettagli, campioni.
    shape: [f32; 4],
    /// Vento in m/s (x, z), intensità del sole, forza della diffusione multipla.
    lighting: [f32; 4],
    /// Colore del cielo per la sua intensità (in frazione del sole), w libero.
    ambient: [f32; 4],
}

impl GpuClouds {
    fn from_settings(s: &CloudsSettings) -> Self {
        let color = s.color.to_linear();
        let wind = s.wind_direction.normalize_or_zero() * s.wind_speed;
        let sky = s.ambient_color.to_linear();
        let ambient = s.ambient_intensity.max(0.0);
        Self {
            color: [color.red, color.green, color.blue, s.density.max(0.0)],
            layer: [s.bottom_altitude, s.thickness.max(10.0), s.coverage.clamp(0.0, 1.0), s.distance.max(100.0)],
            shape: [
                1.0 / s.shape_size.max(10.0),
                1.0 / s.detail_size.max(1.0),
                s.detail_strength.clamp(0.0, 1.0),
                s.steps.clamp(8, 256) as f32,
            ],
            lighting: [wind.x, wind.y, s.sun_intensity.max(0.0), s.multiple_scattering.max(0.0)],
            ambient: [sky.red * ambient, sky.green * ambient, sky.blue * ambient, 0.0],
        }
    }
}

fn extract_clouds(
    mut commands: Commands,
    cameras: Extract<Query<(RenderEntity, &Camera, Option<&RenderSettings>), (With<Camera3d>, Without<RenderInternal>)>>,
    globals: Extract<Query<(Entity, &RenderSettings), Without<Camera>>>,
) {
    let global = globals.iter().min_by_key(|(entity, _)| *entity).map(|(_, s)| s);
    for (render_entity, camera, own) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        let wanted = own.or(global).filter(|s| {
            camera.is_active && s.clouds.enabled && s.clouds.density > 0.0 && s.clouds.coverage > 0.0
        });
        match wanted {
            Some(settings) => {
                entity.insert(ViewClouds(GpuClouds::from_settings(&settings.clouds)));
            }
            None => {
                entity.remove::<ViewClouds>();
            }
        }
    }
}

#[derive(Resource)]
struct CloudShader {
    mesh_view_layouts: MeshPipelineViewLayouts,
    /// Il gruppo 1, senza e con MSAA.
    layouts: [BindGroupLayoutDescriptor; 2],
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

#[derive(Resource, Default)]
struct CloudPipelines(HashMap<(MeshPipelineViewLayoutKey, TextureFormat), CachedRenderPipelineId>);

fn init_clouds(
    mut commands: Commands,
    mesh_view_layouts: Res<MeshPipelineViewLayouts>,
    fullscreen: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
) {
    let layout = |label: &'static str, multisampled: bool| {
        BindGroupLayoutDescriptor::new(
            label,
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    uniform_buffer_sized(false, None),
                    if multisampled { texture_depth_2d_multisampled() } else { texture_depth_2d() },
                    texture_3d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                ),
            ),
        )
    };
    commands.insert_resource(CloudShader {
        mesh_view_layouts: mesh_view_layouts.clone(),
        layouts: [layout("clouds", false), layout("clouds_msaa", true)],
        shader: load_embedded_asset!(asset_server.as_ref(), "clouds.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

#[allow(clippy::too_many_arguments)]
fn clouds(
    view: ViewQuery<(&ViewTarget, &ViewDepthStencilTexture, &ExtractedView, &MeshViewBindGroup, &Msaa, &ViewClouds)>,
    shader: Option<Res<CloudShader>>,
    noise: Option<Res<CloudNoise>>,
    images: Res<RenderAssets<GpuImage>>,
    mut pipelines: ResMut<CloudPipelines>,
    pipeline_cache: Res<PipelineCache>,
    view_keys: Res<ViewKeyCache>,
    mut ctx: RenderContext,
) {
    let (target, depth, extracted, view_bind_group, msaa, clouds) = view.into_inner();
    let Some(shader) = shader else { return };
    let Some(noise) = noise.as_ref().and_then(|n| n.image.as_ref()).and_then(|handle| images.get(handle)) else { return };
    let Some(mesh_key) = view_keys.get(&extracted.retained_view_entity) else { return };
    let view_key = MeshPipelineViewLayoutKey::from(*mesh_key);
    let multisampled = *msaa != Msaa::Off;
    let format = target.main_texture_format();
    let id = *pipelines.0.entry((view_key, format)).or_insert_with(|| {
        let mut defs: Vec<ShaderDefVal> = vec!["SHADOW_FILTER_METHOD_HARDWARE_2X2".into()];
        if multisampled {
            defs.push("MULTISAMPLED".into());
        }
        // Con l'atmosfera di Bevy il sole sulle nuvole ne attraversa la trasmittanza.
        if view_key.contains(MeshPipelineViewLayoutKey::ATMOSPHERE) {
            defs.push("ATMOSPHERE".into());
        }
        let view_layout = shader.mesh_view_layouts.get_view_layout(view_key);
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("clouds".into()),
            layout: vec![view_layout.main_layout.clone(), shader.layouts[usize::from(multisampled)].clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.shader.clone(),
                shader_defs: defs,
                targets: vec![Some(ColorTargetState {
                    format,
                    // Colore premoltiplicato, alpha = quanto le nuvole coprono.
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
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("clouds_params"),
        contents: bytemuck::bytes_of(&clouds.0),
        usage: BufferUsages::UNIFORM,
    });
    let bind_group = device.create_bind_group(
        "clouds",
        &pipeline_cache.get_bind_group_layout(&shader.layouts[usize::from(multisampled)]),
        &BindGroupEntries::sequential((params.as_entire_binding(), depth_view, &noise.texture_view, &noise.sampler)),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("clouds"),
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
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
    pass.set_bind_group(1, &bind_group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i_valori_dello_shader_restano_nei_limiti() {
        let settings = CloudsSettings {
            coverage: 3.0,
            thickness: 0.0,
            shape_size: 0.0,
            steps: 10_000,
            wind_direction: Vec2::ZERO,
            ..default()
        };
        let gpu = GpuClouds::from_settings(&settings);
        assert_eq!(gpu.layer[2], 1.0);
        assert!(gpu.layer[1] >= 10.0);
        assert!(gpu.shape[0].is_finite());
        assert_eq!(gpu.shape[3], 256.0);
        assert_eq!(gpu.lighting[0], 0.0);
        assert_eq!(std::mem::size_of::<GpuClouds>(), 80);
    }

    #[test]
    fn i_sistemi_hanno_accessi_compatibili() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        let mut system = IntoSystem::into_system(extract_clouds);
        system.initialize(&mut world);
        let mut world = World::new();
        let mut system = IntoSystem::into_system(generate_noise);
        system.initialize(&mut world);
    }
}
