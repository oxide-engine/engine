//! The scene behind the water (`docs/water.md`, *Look*): a copy of the main
//! view's colour after the opaque objects and before the transparent pass,
//! so the water can bend what is under it (refraction) and reflect what is
//! on screen (screen-space reflections) without reading itself.
//!
//! One image, for the main camera (the active 3D camera of the highest
//! order that is not an internal one): the water material binds it and,
//! from the camera position it was taken at, knows whether the view it is
//! drawing is that one. Other views (Patina's captures, thumbnails) draw the
//! water as before, blended over the scene without bending it.
//!
//! Bevy's `ScreenSpaceTransmission` is not used: its copy and the sky of the
//! atmosphere are not ordered against each other, and on Oxide's cameras the
//! water showed a black sky and no ground. This copy is ordered after Facet's
//! forward pass; the sky may or may not be in it, which does not matter: the
//! water reads it only where the depth has something (refraction looks at
//! what is under the water, reflections at what a ray hits).

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::{main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::texture_2d;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::texture::GpuImage;
use bevy::render::view::ViewTarget;
use bevy::render::{RenderApp, RenderStartup};
use bevy::asset::RenderAssetUsages;

use crate::patina::surface_cache::PatinaInternal;
use crate::settings::RenderInternal;

/// Format of the copy: the main texture of an HDR view.
pub const SCENE_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// The copy of the main view behind the water.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct WaterScene {
    /// `Rgba16Float`, the size of the main camera's target.
    pub image: Option<Handle<Image>>,
    pub size: UVec2,
    /// Where the main camera was when the copy was taken: the water uses
    /// the copy only in the view with the same eye.
    pub eye: Vec3,
}

impl WaterScene {
    /// For the material: the eye of the copied view, 1 when there is a copy.
    pub fn view(&self) -> Vec4 {
        self.eye.extend(if self.image.is_some() { 1.0 } else { 0.0 })
    }
}

/// The camera whose colour is copied.
#[derive(Component, Clone, Copy, Default, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct WaterSceneSource;

pub struct WaterScenePlugin;

impl Plugin for WaterScenePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "scene.wesl");
        app.init_resource::<WaterScene>()
            .add_plugins((ExtractResourcePlugin::<WaterScene>::default(), ExtractComponentPlugin::<WaterSceneSource>::default()))
            .add_systems(PostUpdate, follow_main_view.after(bevy::camera::CameraUpdateSystems));
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app.add_systems(RenderStartup, init_copy).add_systems(
            Core3d,
            copy_scene
                .after(main_opaque_pass_3d)
                .after(crate::facet::render::main_pass::<false>)
                .before(main_transparent_pass_3d)
                .in_set(Core3dSystems::MainPass),
        );
    }
}

/// Picks the main camera, marks it and keeps the image its size.
fn follow_main_view(
    mut commands: Commands,
    mut scene: ResMut<WaterScene>,
    cameras: Query<(Entity, &Camera, &GlobalTransform, Has<WaterSceneSource>), (With<Camera3d>, Without<RenderInternal>, Without<PatinaInternal>)>,
    mut images: ResMut<Assets<Image>>,
) {
    let main = cameras.iter().filter(|(_, camera, ..)| camera.is_active).max_by_key(|(_, camera, ..)| camera.order).map(|(entity, ..)| entity);
    for (entity, camera, transform, marked) in &cameras {
        if Some(entity) == main {
            if !marked {
                commands.entity(entity).try_insert(WaterSceneSource);
            }
            let size = camera.physical_target_size().unwrap_or(UVec2::ZERO);
            if size.x == 0 || size.y == 0 {
                scene.image = None;
                continue;
            }
            if scene.size != size || scene.image.is_none() {
                scene.image = Some(images.add(scene_image(size)));
                scene.size = size;
            }
            scene.eye = transform.translation();
        } else if marked {
            commands.entity(entity).try_remove::<WaterSceneSource>();
        }
    }
    if main.is_none() {
        scene.image = None;
    }
}

fn scene_image(size: UVec2) -> Image {
    let mut image = Image::new_fill(
        Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
        TextureDimension::D2,
        &[0; 8],
        SCENE_FORMAT,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_DST;
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    image
}

#[derive(Resource)]
struct SceneCopy {
    layout: BindGroupLayoutDescriptor,
    pipeline: CachedRenderPipelineId,
}

fn init_copy(mut commands: Commands, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>, pipeline_cache: Res<PipelineCache>) {
    let layout = BindGroupLayoutDescriptor::new(
        "water_scene_copy",
        &BindGroupLayoutEntries::single(ShaderStages::FRAGMENT, texture_2d(TextureSampleType::Float { filterable: false })),
    );
    let pipeline = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("water_scene_copy".into()),
        layout: vec![layout.clone()],
        vertex: fullscreen.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: load_embedded_asset!(asset_server.as_ref(), "scene.wesl"),
            targets: vec![Some(ColorTargetState { format: SCENE_FORMAT, blend: None, write_mask: ColorWrites::ALL })],
            ..default()
        }),
        ..default()
    });
    commands.insert_resource(SceneCopy { layout, pipeline });
}

/// Copies the main view's colour into the water's image.
fn copy_scene(
    view: ViewQuery<(&ViewTarget, Has<WaterSceneSource>)>,
    scene: Option<Res<WaterScene>>,
    copy: Option<Res<SceneCopy>>,
    images: Res<RenderAssets<GpuImage>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, source) = view.into_inner();
    if !source {
        return;
    }
    let (Some(scene), Some(copy)) = (scene, copy) else { return };
    let Some(image) = scene.image.as_ref().and_then(|handle| images.get(handle)) else { return };
    let Some(pipeline) = pipeline_cache.get_render_pipeline(copy.pipeline) else { return };
    // A frame where the window was resized and the image not yet: skip.
    let main = target.main_texture();
    if main.width() != image.texture_descriptor.size.width || main.height() != image.texture_descriptor.size.height {
        return;
    }
    let device = ctx.render_device().clone();
    let bind_group = device.create_bind_group("water_scene_copy", &pipeline_cache.get_bind_group_layout(&copy.layout), &BindGroupEntries::single(target.main_texture_view()));
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("water_scene_copy"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: &image.texture_view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations { load: LoadOp::Clear(Default::default()), store: StoreOp::Store },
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
    fn systems_have_compatible_access() {
        IntoSystem::into_system(follow_main_view).initialize(&mut World::new());
    }

    #[test]
    fn the_view_flag_says_whether_there_is_a_copy() {
        let mut scene = WaterScene { eye: Vec3::new(1.0, 2.0, 3.0), ..default() };
        assert_eq!(scene.view(), Vec4::new(1.0, 2.0, 3.0, 0.0));
        scene.image = Some(Handle::default());
        assert_eq!(scene.view().w, 1.0);
    }
}
