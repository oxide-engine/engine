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
//!   nebbia d'altezza (che le copre se è più vicina), in una texture propria.
//!   Il punto di partenza cambia a ogni frame; `cloud_resolve.wesl` mescola il
//!   frame con la storia riproiettata (accumulo temporale) e mette il
//!   risultato sopra il cielo e la geometria più lontana delle nuvole.
//!
//! - **Ombre a terra**: ogni frame una mappa d'ombra 512² attorno alla camera
//!   (20 km di lato), vista dal sole, con la stessa densità; dopo la luce
//!   deferred `cloud_shadows.wesl` toglie dai pixel la parte di sole che le
//!   nuvole fermano (una "light function" di Unreal). Solo camere deferred.
//!
//! Le impostazioni si risolvono per camera nell'estrazione, come la nebbia
//! d'altezza.

use bevy::asset::{RenderAssetUsages, embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::main_opaque_pass_3d;
use bevy::core_pipeline::prepass::DeferredPrepass;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::pbr::{MeshPipelineSystems, MeshPipelineViewLayoutKey, MeshPipelineViewLayouts, MeshViewBindGroup, ViewKeyCache};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{
    sampler, texture_2d, texture_3d, texture_depth_2d, texture_depth_2d_multisampled, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::sync_world::RenderEntity;
use bevy::render::texture::GpuImage;
use bevy::render::view::{ExtractedView, Msaa, RetainedViewEntity, ViewDepthStencilTexture, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::ShaderDefVal;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use bytemuck::{Pod, Zeroable};

use crate::clouds_noise;
use crate::settings::{CloudsSettings, RenderInternal, RenderSettings, SceneCapture};

pub struct CloudsPlugin;

impl Plugin for CloudsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "clouds.wesl");
        embedded_asset!(app, "cloud_shadows.wesl");
        embedded_asset!(app, "cloud_resolve.wesl");
        app.init_resource::<CloudNoise>()
            .add_plugins(ExtractResourcePlugin::<CloudNoise>::default())
            .add_systems(PostUpdate, generate_noise);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<CloudPipelines>()
            .init_resource::<CloudShadowPipelines>()
            .init_resource::<CloudHistory>()
            .add_systems(RenderStartup, init_clouds.after(MeshPipelineSystems))
            .add_systems(ExtractSchedule, extract_clouds)
            .add_systems(Render, (prepare_shadow_maps, prepare_cloud_textures).in_set(RenderSystems::PrepareResources))
            .add_systems(
                Core3d,
                cloud_shadows
                    .after(crate::patina::gather::patina_composite)
                    .after(bevy::pbr::deferred::deferred_lighting)
                    .before(main_opaque_pass_3d),
            )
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
    layer: Option<Res<crate::sky::SkyLayer>>,
) {
    if noise.image.is_some() {
        return;
    }
    match task.0.as_mut() {
        None => {
            // Anche il meteo di un cielo del livello può accenderle.
            let from_sky = layer.and_then(|layer| layer.0).is_some_and(|state| state.weather.cloud_coverage > 0.01);
            if from_sky || settings.iter().any(|s| s.clouds.enabled) {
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
pub(crate) struct ViewClouds(pub(crate) GpuClouds);

/// `Clouds` in `clouds.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
pub(crate) struct GpuClouds {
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
    /// Lato della mappa d'ombra in metri, forza delle ombre a terra, zw liberi.
    pub(crate) shadow: [f32; 4],
}

/// Lato in texel della mappa d'ombra delle nuvole (`SHADOW_MAP_SIZE` negli shader).
const SHADOW_MAP_SIZE: u32 = 512;
/// Lato in metri della mappa d'ombra, centrata sulla camera.
const SHADOW_MAP_EXTENT: f32 = 20_000.0;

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
            shadow: [SHADOW_MAP_EXTENT, s.shadow_strength.clamp(0.0, 1.0), 0.0, 0.0],
        }
    }
}

fn extract_clouds(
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
        let wanted = crate::sky::layered(own.or(global), crate::sky::layer_for(&layer, style)).filter(|s| {
            camera.is_active && s.clouds.enabled && s.clouds.density > 0.0 && s.clouds.coverage > 0.0
        });
        match wanted {
            Some(settings) => {
                // `r.clouds.*`: passi al massimo e ombre a terra.
                let clouds = match scalability.as_deref() {
                    Some(scalability) => scalability.clouds(&settings.clouds),
                    None => settings.clouds.clone(),
                };
                entity.insert(ViewClouds(GpuClouds::from_settings(&clouds)));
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
    /// Il gruppo 1 di `cloud_shadows.wesl`: parametri, mappa, campionatore, scena.
    shadow_layout: BindGroupLayoutDescriptor,
    shadow_shader: Handle<Shader>,
    shadow_sampler: Sampler,
    /// Il gruppo 1 di `cloud_resolve.wesl`: parametri, frame nuovo, storia, campionatore.
    resolve_layout: BindGroupLayoutDescriptor,
    resolve_shader: Handle<Shader>,
}

/// Le nuvole e la composizione con la storia, per vista e formato della scena.
#[derive(Resource, Default)]
struct CloudPipelines(HashMap<(MeshPipelineViewLayoutKey, TextureFormat), (CachedRenderPipelineId, CachedRenderPipelineId)>);

/// Il formato del frame delle nuvole e della loro storia (colore premoltiplicato, copertura).
const CLOUD_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Quanto della storia resta a ogni frame.
const HISTORY_WEIGHT: f32 = 0.9;

/// Il frame nuovo delle nuvole e le due storie (una si legge, l'altra si scrive).
#[derive(Component)]
struct ViewCloudTextures {
    current: CachedTexture,
    history: [CachedTexture; 2],
}

/// Per ogni vista: dove guardava la camera nel frame prima e quale storia è buona.
#[derive(Resource, Default)]
struct CloudHistory(HashMap<RetainedViewEntity, HistoryState>);

#[derive(Clone, Copy)]
struct HistoryState {
    clip_from_world: Mat4,
    size: UVec2,
    /// La storia da leggere: 0 o 1.
    read: usize,
    /// L'ultimo frame in cui la vista ha disegnato le nuvole.
    frame: u64,
}

/// `CloudHistory` in `cloud_resolve.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuCloudHistory {
    previous_clip_from_world: [f32; 16],
    params: [f32; 4],
}

fn prepare_cloud_textures(
    mut commands: Commands,
    views: Query<(Entity, &ExtractedView), With<ViewClouds>>,
    mut texture_cache: ResMut<TextureCache>,
    device: Res<RenderDevice>,
) {
    for (entity, view) in &views {
        let size = Extent3d { width: view.viewport.z.max(1), height: view.viewport.w.max(1), depth_or_array_layers: 1 };
        let mut texture = |label: &'static str| {
            texture_cache.get(
                &device,
                TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: CLOUD_FORMAT,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
            )
        };
        let current = texture("clouds_current");
        let history = [texture("clouds_history_0"), texture("clouds_history_1")];
        commands.entity(entity).insert(ViewCloudTextures { current, history });
    }
}

fn init_clouds(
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
        shadow_layout: BindGroupLayoutDescriptor::new(
            "cloud_shadows",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    uniform_buffer_sized(false, None),
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_depth_2d(),
                ),
            ),
        ),
        shadow_shader: load_embedded_asset!(asset_server.as_ref(), "cloud_shadows.wesl"),
        resolve_layout: BindGroupLayoutDescriptor::new(
            "cloud_resolve",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    uniform_buffer_sized(false, None),
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                ),
            ),
        ),
        resolve_shader: load_embedded_asset!(asset_server.as_ref(), "cloud_resolve.wesl"),
        shadow_sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("cloud_shadow_map"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
    });
}

/// Le nuvole nel loro frame, poi mescolate con la storia e messe sopra la scena.
#[allow(clippy::too_many_arguments)]
fn clouds(
    view: ViewQuery<(
        &ViewTarget,
        &ViewDepthStencilTexture,
        &ExtractedView,
        &MeshViewBindGroup,
        &Msaa,
        &ViewClouds,
        &ViewCloudTextures,
    )>,
    shader: Option<Res<CloudShader>>,
    noise: Option<Res<CloudNoise>>,
    images: Res<RenderAssets<GpuImage>>,
    mut pipelines: ResMut<CloudPipelines>,
    mut history: ResMut<CloudHistory>,
    pipeline_cache: Res<PipelineCache>,
    view_keys: Res<ViewKeyCache>,
    frame: Res<bevy::diagnostic::FrameCount>,
    mut ctx: RenderContext,
) {
    let (target, depth, extracted, view_bind_group, msaa, clouds, textures) = view.into_inner();
    let Some(shader) = shader else { return };
    let Some(noise) = noise.as_ref().and_then(|n| n.image.as_ref()).and_then(|handle| images.get(handle)) else { return };
    let Some(mesh_key) = view_keys.get(&extracted.retained_view_entity) else { return };
    let view_key = MeshPipelineViewLayoutKey::from(*mesh_key);
    let multisampled = *msaa != Msaa::Off;
    let format = target.main_texture_format();
    let (march_id, resolve_id) = *pipelines.0.entry((view_key, format)).or_insert_with(|| {
        let mut defs: Vec<ShaderDefVal> = vec!["SHADOW_FILTER_METHOD_HARDWARE_2X2".into()];
        if multisampled {
            defs.push("MULTISAMPLED".into());
        }
        // Con l'atmosfera di Bevy il sole sulle nuvole ne attraversa la trasmittanza.
        if view_key.contains(MeshPipelineViewLayoutKey::ATMOSPHERE) {
            defs.push("ATMOSPHERE".into());
        }
        let view_layout = shader.mesh_view_layouts.get_view_layout(view_key);
        let march = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("clouds".into()),
            layout: vec![view_layout.main_layout.clone(), shader.layouts[usize::from(multisampled)].clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.shader.clone(),
                shader_defs: defs,
                // `clouds.wesl` ha anche `shadow_map`.
                entry_point: Some("fragment".into()),
                targets: vec![Some(ColorTargetState { format: CLOUD_FORMAT, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        });
        let resolve = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("cloud_resolve".into()),
            layout: vec![view_layout.main_layout.clone(), shader.resolve_layout.clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.resolve_shader.clone(),
                targets: vec![
                    // La nuova storia.
                    Some(ColorTargetState { format: CLOUD_FORMAT, blend: None, write_mask: ColorWrites::ALL }),
                    // Sopra la scena: colore premoltiplicato, alpha = quanto le nuvole coprono.
                    Some(ColorTargetState {
                        format,
                        blend: Some(BlendState {
                            color: BlendComponent {
                                src_factor: BlendFactor::One,
                                dst_factor: BlendFactor::OneMinusSrcAlpha,
                                operation: BlendOperation::Add,
                            },
                            alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                        }),
                        write_mask: ColorWrites::ALL,
                    }),
                ],
                ..default()
            }),
            ..default()
        });
        (march, resolve)
    });
    let (Some(march_pipeline), Some(resolve_pipeline)) = (pipeline_cache.get_render_pipeline(march_id), pipeline_cache.get_render_pipeline(resolve_id)) else {
        return;
    };
    let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else { return };

    // La storia vale se la vista ha disegnato le nuvole anche nel frame prima,
    // alla stessa grandezza.
    let clip_from_world =
        extracted.clip_from_world.unwrap_or_else(|| extracted.clip_from_view * extracted.world_from_view.to_matrix().inverse());
    let size = extracted.viewport.zw();
    let now = u64::from(frame.0);
    let previous = history.0.get(&extracted.retained_view_entity).copied();
    let valid = previous.filter(|p| p.size == size && p.frame + 1 == now);
    let read = previous.map_or(0, |p| p.read);
    history.0.insert(extracted.retained_view_entity, HistoryState { clip_from_world, size, read: 1 - read, frame: now });
    let history_params = GpuCloudHistory {
        previous_clip_from_world: valid.map_or(clip_from_world, |p| p.clip_from_world).to_cols_array(),
        params: [if valid.is_some() { HISTORY_WEIGHT } else { 0.0 }, 0.0, 0.0, 0.0],
    };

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
    {
        let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("clouds"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &textures.current.default_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(LinearRgba::NONE.into()), store: StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(march_pipeline);
        pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    let history_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("cloud_history_params"),
        contents: bytemuck::bytes_of(&history_params),
        usage: BufferUsages::UNIFORM,
    });
    let resolve_bind_group = device.create_bind_group(
        "cloud_resolve",
        &pipeline_cache.get_bind_group_layout(&shader.resolve_layout),
        &BindGroupEntries::sequential((
            history_buffer.as_entire_binding(),
            &textures.current.default_view,
            &textures.history[read].default_view,
            &shader.shadow_sampler,
        )),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("cloud_resolve"),
        color_attachments: &[
            Some(RenderPassColorAttachment {
                view: &textures.history[1 - read].default_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(LinearRgba::NONE.into()), store: StoreOp::Store },
            }),
            Some(RenderPassColorAttachment {
                view: target.main_texture_view(),
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Load, store: StoreOp::Store },
            }),
        ],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(resolve_pipeline);
    pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
    pass.set_bind_group(1, &resolve_bind_group, &[]);
    pass.draw(0..3, 0..1);
}

/// La mappa d'ombra delle nuvole di una vista deferred (R16F, quanta luce del
/// sole passa), rigenerata a ogni frame.
#[derive(Component)]
pub(crate) struct ViewCloudShadowMap(pub(crate) CachedTexture);

/// Le pipeline della mappa e della sottrazione, per vista e formato della scena.
#[derive(Resource, Default)]
struct CloudShadowPipelines(HashMap<(MeshPipelineViewLayoutKey, TextureFormat), (CachedRenderPipelineId, CachedRenderPipelineId)>);

/// Solo le viste deferred con nuvole e ombre accese hanno la mappa.
fn prepare_shadow_maps(
    mut commands: Commands,
    views: Query<(Entity, Option<&ViewClouds>, Has<DeferredPrepass>, Has<ViewCloudShadowMap>), With<ExtractedView>>,
    mut texture_cache: ResMut<TextureCache>,
    device: Res<RenderDevice>,
) {
    for (entity, clouds, deferred, has_map) in &views {
        let wanted = deferred && clouds.is_some_and(|c| c.0.shadow[1] > 0.0);
        if !wanted {
            if has_map {
                commands.entity(entity).remove::<ViewCloudShadowMap>();
            }
            continue;
        }
        let texture = texture_cache.get(
            &device,
            TextureDescriptor {
                label: Some("cloud_shadow_map"),
                size: Extent3d { width: SHADOW_MAP_SIZE, height: SHADOW_MAP_SIZE, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R16Float,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );
        commands.entity(entity).insert(ViewCloudShadowMap(texture));
    }
}

/// La mappa d'ombra vista dal sole, poi la sottrazione del sole coperto dalla
/// scena illuminata (prima delle mesh forward, che hanno la loro luce).
#[allow(clippy::too_many_arguments)]
fn cloud_shadows(
    view: ViewQuery<(
        &ViewTarget,
        &ViewDepthStencilTexture,
        &ExtractedView,
        &MeshViewBindGroup,
        &ViewClouds,
        &ViewCloudShadowMap,
    )>,
    shader: Option<Res<CloudShader>>,
    noise: Option<Res<CloudNoise>>,
    images: Res<RenderAssets<GpuImage>>,
    mut pipelines: ResMut<CloudShadowPipelines>,
    pipeline_cache: Res<PipelineCache>,
    view_keys: Res<ViewKeyCache>,
    mut ctx: RenderContext,
) {
    let (target, depth, extracted, view_bind_group, clouds, map) = view.into_inner();
    let Some(shader) = shader else { return };
    let Some(noise) = noise.as_ref().and_then(|n| n.image.as_ref()).and_then(|handle| images.get(handle)) else { return };
    let Some(mesh_key) = view_keys.get(&extracted.retained_view_entity) else { return };
    let view_key = MeshPipelineViewLayoutKey::from(*mesh_key);
    // Il G-buffer serve per ricalcolare il sole; senza MSAA (deferred).
    if !view_key.contains(MeshPipelineViewLayoutKey::DEFERRED_PREPASS) || view_key.contains(MeshPipelineViewLayoutKey::MULTISAMPLED) {
        return;
    }
    let format = target.main_texture_format();
    let (map_id, apply_id) = *pipelines.0.entry((view_key, format)).or_insert_with(|| {
        let mut defs: Vec<ShaderDefVal> = vec!["SHADOW_FILTER_METHOD_HARDWARE_2X2".into(), "DEFERRED_PREPASS".into()];
        if view_key.contains(MeshPipelineViewLayoutKey::ATMOSPHERE) {
            defs.push("ATMOSPHERE".into());
        }
        let view_layout = shader.mesh_view_layouts.get_view_layout(view_key);
        let fullscreen = shader.fullscreen.to_vertex_state();
        let pass = |label: &'static str, layout: BindGroupLayoutDescriptor, shader: Handle<Shader>, entry: &'static str, format: TextureFormat| {
            pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some(label.into()),
                layout: vec![view_layout.main_layout.clone(), layout],
                vertex: fullscreen.clone(),
                fragment: Some(FragmentState {
                    shader,
                    shader_defs: defs.clone(),
                    entry_point: Some(entry.into()),
                    targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                    ..default()
                }),
                ..default()
            })
        };
        let map = pass("cloud_shadow_map", shader.layouts[0].clone(), shader.shader.clone(), "shadow_map", TextureFormat::R16Float);
        let apply = pass("cloud_shadows", shader.shadow_layout.clone(), shader.shadow_shader.clone(), "fragment", format);
        (map, apply)
    });
    let (Some(map_pipeline), Some(apply_pipeline)) = (pipeline_cache.get_render_pipeline(map_id), pipeline_cache.get_render_pipeline(apply_id)) else {
        return;
    };
    let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else { return };
    let device = ctx.render_device().clone();
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("cloud_shadows_params"),
        contents: bytemuck::bytes_of(&clouds.0),
        usage: BufferUsages::UNIFORM,
    });

    // 1. La mappa: stesso gruppo 1 delle nuvole.
    let map_bind_group = device.create_bind_group(
        "cloud_shadow_map",
        &pipeline_cache.get_bind_group_layout(&shader.layouts[0]),
        &BindGroupEntries::sequential((params.as_entire_binding(), depth_view, &noise.texture_view, &noise.sampler)),
    );
    {
        let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("cloud_shadow_map"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &map.0.default_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(LinearRgba::WHITE.into()), store: StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(map_pipeline);
        pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
        pass.set_bind_group(1, &map_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    // 2. La scena meno il sole coperto: si legge la scena e se ne scrive una nuova.
    let post = target.post_process_write();
    let apply_bind_group = device.create_bind_group(
        "cloud_shadows",
        &pipeline_cache.get_bind_group_layout(&shader.shadow_layout),
        &BindGroupEntries::sequential((
            params.as_entire_binding(),
            &map.0.default_view,
            &shader.shadow_sampler,
            post.source,
            depth_view,
        )),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("cloud_shadows"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations { load: LoadOp::Load, store: StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(apply_pipeline);
    pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
    pass.set_bind_group(1, &apply_bind_group, &[]);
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
        assert_eq!(std::mem::size_of::<GpuClouds>(), 96);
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
        let mut world = World::new();
        let mut system = IntoSystem::into_system(prepare_shadow_maps);
        system.initialize(&mut world);
        let mut world = World::new();
        let mut system = IntoSystem::into_system(prepare_cloud_textures);
        system.initialize(&mut world);
    }
}
