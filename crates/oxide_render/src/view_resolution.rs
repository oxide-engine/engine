//! La risoluzione interna di una camera: [`ViewResolution`].
//!
//! La scena si disegna in meno pixel e l'immagine finale si ingrandisce. Si
//! rimpicciolisce solo la copia della camera nel renderer: nel mondo del gioco
//! la camera resta grande come la finestra, quindi picking, gizmo e proiezioni
//! non se ne accorgono. A 1 non cambia niente, nemmeno un pixel.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::{CompositingSpace, NormalizedRenderTarget};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::schedule::Core3d;
use bevy::core_pipeline::upscaling::upscaling;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::render_resource::binding_types::{sampler, texture_2d};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::view::{ExtractedView, ResolvedCompositingSpace, ViewTarget};
use bevy::render::{ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};

/// Quanta parte della risoluzione della finestra si disegna davvero, per lato:
/// 0,5 vuol dire un quarto dei pixel. Vale per tutte le camere che disegnano
/// sullo stesso bersaglio.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq, ExtractComponent)]
#[reflect(Component, Clone, PartialEq)]
#[extract_app(RenderApp)]
pub struct ViewResolution(pub f32);

pub struct ViewResolutionPlugin;

impl Plugin for ViewResolutionPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "view_resolution.wesl");
        app.register_type::<ViewResolution>().add_plugins(ExtractComponentPlugin::<ViewResolution>::default());
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<EnlargePipelines>()
            .add_systems(RenderStartup, init_layout)
            .init_resource::<TargetScales>()
            .add_systems(ExtractSchedule, extract_scales)
            // Le camere estratte esistono solo dopo `ExtractCommands`: prima si
            // toccherebbero quelle del frame scorso.
            .add_systems(Render, shrink.after(RenderSystems::ExtractCommands).before(RenderSystems::PrepareAssets))
            .add_systems(Core3d, enlarge.after(upscaling));
    }
}

/// Il lato rimpicciolito, mai vuoto.
fn scaled(size: UVec2, scale: f32) -> UVec2 {
    (size.as_vec2() * scale).round().as_uvec2().max(UVec2::ONE)
}

/// Di quanto si rimpicciolisce ogni bersaglio in questo frame.
#[derive(Resource, Default)]
struct TargetScales(HashMap<NormalizedRenderTarget, f32>);

fn extract_scales(
    mut scales: ResMut<TargetScales>,
    wanted: bevy::render::Extract<Query<(&Camera, &bevy::camera::RenderTarget, &ViewResolution)>>,
    primary: bevy::render::Extract<Query<Entity, With<bevy::window::PrimaryWindow>>>,
) {
    let primary = primary.single().ok();
    scales.0 = wanted
        .iter()
        .filter(|(camera, _, resolution)| camera.is_active && resolution.0 > 0.0 && resolution.0 < 1.0)
        .filter_map(|(_, target, resolution)| Some((target.normalize(primary)?, resolution.0)))
        .collect();
}

fn shrink(mut cameras: Query<(&mut ExtractedCamera, &mut ExtractedView)>, scales: Res<TargetScales>) {
    if scales.0.is_empty() {
        return;
    }
    for (mut camera, mut view) in &mut cameras {
        let Some(scale) = camera.target.as_ref().and_then(|target| scales.0.get(target)).copied() else { continue };
        let camera = &mut *camera;
        camera.physical_target_size = camera.physical_target_size.map(|size| scaled(size, scale));
        camera.physical_viewport_size = camera.physical_viewport_size.map(|size| scaled(size, scale));
        let target = camera.physical_target_size.unwrap_or(UVec2::ONE);
        if let Some(viewport) = &mut camera.viewport {
            viewport.physical_position = (viewport.physical_position.as_vec2() * scale).as_uvec2().min(target - UVec2::ONE);
            viewport.physical_size = scaled(viewport.physical_size, scale).min(target - viewport.physical_position);
        }
        let origin = camera.viewport.as_ref().map(|viewport| viewport.physical_position).unwrap_or_default();
        let size = camera.viewport.as_ref().map(|viewport| viewport.physical_size).unwrap_or(target);
        view.viewport = UVec4::from((origin, size));
    }
}

#[derive(Resource)]
struct EnlargeLayout {
    layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

#[derive(Resource, Default)]
struct EnlargePipelines(HashMap<TextureFormat, CachedRenderPipelineId>);

fn init_layout(mut commands: Commands, device: Res<RenderDevice>, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>) {
    commands.insert_resource(EnlargeLayout {
        layout: BindGroupLayoutDescriptor::new(
            "view_resolution",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (texture_2d(TextureSampleType::Float { filterable: true }), sampler(SamplerBindingType::Filtering)),
            ),
        ),
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("view_resolution"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        shader: load_embedded_asset!(asset_server.as_ref(), "view_resolution.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

/// Bevy ingrandisce l'immagine a quadretti: qui si ripassa con un filtro
/// bicubico, che tiene i bordi netti.
fn enlarge(
    view: ViewQuery<(&ViewTarget, &ViewResolution, Option<&ResolvedCompositingSpace>)>,
    layout: Option<Res<EnlargeLayout>>,
    mut pipelines: ResMut<EnlargePipelines>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, resolution, space) = view.into_inner();
    let linear = matches!(ResolvedCompositingSpace::space(space), None | Some(CompositingSpace::Linear));
    if !(resolution.0 > 0.0 && resolution.0 < 1.0) || !linear {
        return;
    }
    let (Some(layout), Some(format)) = (layout, target.out_texture_view_format()) else { return };
    let id = *pipelines.0.entry(format).or_insert_with(|| {
        cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("view_resolution".into()),
            layout: vec![layout.layout.clone()],
            vertex: layout.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: layout.shader.clone(),
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        })
    });
    let (Some(pipeline), Some(output)) = (cache.get_render_pipeline(id), target.out_texture_color_attachment(None)) else {
        return;
    };
    let bind_group = ctx.render_device().create_bind_group(
        "view_resolution",
        &cache.get_bind_group_layout(&layout.layout),
        &BindGroupEntries::sequential((target.main_texture_view(), &layout.sampler)),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("view_resolution"),
        color_attachments: &[Some(output)],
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
    fn half_resolution_never_vanishes() {
        assert_eq!(scaled(UVec2::new(1920, 1081), 0.5), UVec2::new(960, 541));
        assert_eq!(scaled(UVec2::new(1, 1), 0.25), UVec2::ONE);
    }
}
