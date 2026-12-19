//! The scene behind and around the water (`docs/water.md`, *Look*), for the
//! main view (the active 3D camera of the highest order that is not an
//! internal one):
//!
//! - **colour and depth after the opaque objects**, copied before the
//!   transparent pass (Facet's forward pass included, which the prepass does
//!   not have): the water bends what is under it (refraction) and reflects
//!   what is on screen (screen-space reflections) without reading itself;
//! - **the water's depth**, after the transparent pass: where the depth then
//!   differs from the opaque one, the water drew. On the next frame Patina
//!   rebuilds the water's surface from it and sends its reflection rays (the
//!   hardware ray tracing or the distance fields, `patina::gather`), into
//!   [`WaterScene::reflection`], which the water reads reprojected with the
//!   previous frame's camera;
//! - the camera's matrices of this frame and the previous one.
//!
//! The water material binds the images and, from the camera position they
//! were taken at, knows whether the view it is drawing is the main one;
//! other views (Patina's captures, thumbnails) draw the water blended over
//! the scene without bending it.
//!
//! Bevy's `ScreenSpaceTransmission` is not used: its copy and the sky of the
//! atmosphere are not ordered against each other, and on Oxide's cameras the
//! water showed a black sky and no ground. The sky may or may not be in this
//! copy, which does not matter: the water reads it only where the depth has
//! something.

use std::sync::atomic::{AtomicBool, Ordering};

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::{main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{texture_2d, texture_depth_2d};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::texture::GpuImage;
use bevy::render::view::{ViewDepthStencilTexture, ViewTarget};
use bevy::render::{RenderApp, RenderStartup};
use bevy::asset::RenderAssetUsages;

use crate::patina::surface_cache::PatinaInternal;
use crate::scalability::{RenderScalability, WaterScalability};
use crate::settings::RenderInternal;

/// Format of the colour copy: the main texture of an HDR view.
pub const SCENE_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// The images around the water for the main view.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct WaterScene {
    /// Colour after the opaque objects, `Rgba16Float`.
    pub image: Option<Handle<Image>>,
    /// Depth after the opaque objects (NDC, reverse Z), `R32Float`.
    pub depth: Option<Handle<Image>>,
    /// Depth of the water where it drew, 0 elsewhere, `R32Float`.
    pub water_depth: Option<Handle<Image>>,
    /// What Patina's rays add to the water's reflection, in the view's
    /// exposure (rgb), 1 where a water pixel was traced (a), `Rgba16Float`;
    /// at the pixels of the previous frame.
    pub reflection: Option<Handle<Image>>,
    pub size: UVec2,
    /// Where the main camera was: the water uses the images only in the view
    /// with the same eye.
    pub eye: Vec3,
    pub clip_from_world: Mat4,
    pub previous_clip_from_world: Mat4,
    pub previous_world_from_clip: Mat4,
    /// The quality limits of the water (`r.water.*`).
    pub limits: WaterScalability,
}

impl WaterScene {
    /// For the material: the eye of the copied view, 1 when there is a copy.
    pub fn view(&self) -> Vec4 {
        self.eye.extend(if self.image.is_some() { 1.0 } else { 0.0 })
    }

    /// Applies the quality limits to a body's uniform: the cascades drawn,
    /// the caustics, the screen reflections.
    pub fn limit(&self, params: &mut super::WaterUniform) {
        params.counts.y = params.counts.y.min(self.limits.max_cascades.clamp(1, 4));
        if !self.limits.caustics {
            params.caustics.x = 0.0;
        }
        params.caustics.y = if self.limits.screen_reflections { 1.0 } else { 0.0 };
    }
}

/// The camera whose scene is copied.
#[derive(Component, Clone, Copy, Default, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct WaterSceneSource;

/// Set by Patina when it traced the water's reflections this frame; the copy
/// clears [`WaterScene::reflection`] when it did not, so the water never reads
/// a stale one (Patina turned off, a view without it).
#[derive(Resource, Default)]
pub struct WaterReflectionsTraced(pub AtomicBool);

pub struct WaterScenePlugin;

impl Plugin for WaterScenePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "scene.wesl");
        app.init_resource::<WaterScene>()
            .add_plugins((ExtractResourcePlugin::<WaterScene>::default(), ExtractComponentPlugin::<WaterSceneSource>::default()))
            .add_systems(
                PostUpdate,
                follow_main_view
                    .after(bevy::camera::CameraUpdateSystems)
                    .after(bevy::transform::TransformSystems::Propagate),
            );
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app.init_resource::<WaterReflectionsTraced>().add_systems(RenderStartup, init_copy).add_systems(
            Core3d,
            (
                copy_scene
                    .after(main_opaque_pass_3d)
                    .after(crate::facet::render::main_pass::<false>)
                    .after(bevy::pbr::main_transmissive_pass_3d)
                    .before(main_transparent_pass_3d)
                    .in_set(Core3dSystems::MainPass),
                copy_water_depth.after(Core3dSystems::MainPass).before(Core3dSystems::EarlyPostProcess),
            ),
        );
    }
}

/// Picks the main camera, marks it, keeps the images its size and the
/// matrices of this frame and the last.
pub fn follow_main_view(
    mut commands: Commands,
    mut scene: ResMut<WaterScene>,
    cameras: Query<(Entity, &Camera, &GlobalTransform, Has<WaterSceneSource>), (With<Camera3d>, Without<RenderInternal>, Without<PatinaInternal>)>,
    mut images: ResMut<Assets<Image>>,
    scalability: Option<Res<RenderScalability>>,
) {
    let limits = scalability.map(|s| s.water.clone()).unwrap_or_default();
    let main = cameras.iter().filter(|(_, camera, ..)| camera.is_active).max_by_key(|(_, camera, ..)| camera.order).map(|(entity, ..)| entity);
    for (entity, camera, transform, marked) in &cameras {
        if Some(entity) == main {
            if !marked {
                commands.entity(entity).try_insert(WaterSceneSource);
            }
            let size = camera.physical_target_size().unwrap_or(UVec2::ZERO);
            if size.x == 0 || size.y == 0 {
                *scene = WaterScene::default();
                continue;
            }
            if scene.size != size || scene.image.is_none() {
                scene.image = Some(images.add(scene_image(size, SCENE_FORMAT, TextureUsages::RENDER_ATTACHMENT)));
                scene.depth = Some(images.add(scene_image(size, TextureFormat::R32Float, TextureUsages::RENDER_ATTACHMENT)));
                scene.water_depth = Some(images.add(scene_image(size, TextureFormat::R32Float, TextureUsages::RENDER_ATTACHMENT)));
                scene.reflection =
                    Some(images.add(scene_image(size, TextureFormat::Rgba16Float, TextureUsages::RENDER_ATTACHMENT | TextureUsages::STORAGE_BINDING)));
                scene.size = size;
            }
            let clip_from_world = camera.clip_from_view() * transform.affine().inverse();
            scene.previous_clip_from_world = if scene.clip_from_world == Mat4::ZERO { clip_from_world } else { scene.clip_from_world };
            scene.previous_world_from_clip = scene.previous_clip_from_world.inverse();
            scene.clip_from_world = clip_from_world;
            scene.eye = transform.translation();
        } else if marked {
            commands.entity(entity).try_remove::<WaterSceneSource>();
        }
    }
    if main.is_none() {
        *scene = WaterScene::default();
    }
    if scene.limits != limits {
        scene.limits = limits;
    }
}

fn scene_image(size: UVec2, format: TextureFormat, usage: TextureUsages) -> Image {
    let pixel = format.block_copy_size(None).unwrap_or(4) as usize;
    let mut image = Image::new_fill(
        Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
        TextureDimension::D2,
        &vec![0; pixel],
        format,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST | usage;
    let filter = if format == SCENE_FORMAT { ImageFilterMode::Linear } else { ImageFilterMode::Nearest };
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        mag_filter: filter,
        min_filter: filter,
        ..default()
    });
    image
}

#[derive(Resource)]
struct SceneCopy {
    copy_layout: BindGroupLayoutDescriptor,
    copy: CachedRenderPipelineId,
    water_layout: BindGroupLayoutDescriptor,
    water: CachedRenderPipelineId,
}

fn init_copy(mut commands: Commands, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>, pipeline_cache: Res<PipelineCache>) {
    let shader = load_embedded_asset!(asset_server.as_ref(), "scene.wesl");
    let layout = |label: &'static str| {
        BindGroupLayoutDescriptor::new(
            label,
            &BindGroupLayoutEntries::sequential(ShaderStages::FRAGMENT, (texture_2d(TextureSampleType::Float { filterable: false }), texture_depth_2d())),
        )
    };
    let copy_layout = layout("water_scene_copy");
    let water_layout = layout("water_scene_water_depth");
    let pipeline = |label: &'static str, layout: &BindGroupLayoutDescriptor, entry: &'static str, targets: Vec<Option<ColorTargetState>>| {
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout.clone()],
            vertex: fullscreen.to_vertex_state(),
            fragment: Some(FragmentState { shader: shader.clone(), entry_point: Some(entry.into()), targets, ..default() }),
            ..default()
        })
    };
    let target = |format| Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL });
    let copy = pipeline("water_scene_copy", &copy_layout, "copy", vec![target(SCENE_FORMAT), target(TextureFormat::R32Float)]);
    let water = pipeline("water_scene_water_depth", &water_layout, "water_depth", vec![target(TextureFormat::R32Float)]);
    commands.insert_resource(SceneCopy { copy_layout, copy, water_layout, water });
}

/// A colour attachment that clears to zero or writes over.
fn attachment(view: &TextureView, clear: bool) -> Option<RenderPassColorAttachment<'_>> {
    Some(RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: Operations { load: if clear { LoadOp::Clear(Default::default()) } else { LoadOp::Load }, store: StoreOp::Store },
    })
}

/// Copies the main view's colour and depth for the water; clears a stale
/// reflection.
fn copy_scene(
    view: ViewQuery<(&ViewTarget, &ViewDepthStencilTexture, Has<WaterSceneSource>)>,
    scene: Option<Res<WaterScene>>,
    copy: Option<Res<SceneCopy>>,
    traced: Res<WaterReflectionsTraced>,
    images: Res<RenderAssets<GpuImage>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, depth, source) = view.into_inner();
    if !source {
        return;
    }
    let (Some(scene), Some(copy)) = (scene, copy) else { return };
    let get = |handle: &Option<Handle<Image>>| handle.as_ref().and_then(|h| images.get(h));
    let (Some(color), Some(opaque), Some(reflection)) = (get(&scene.image), get(&scene.depth), get(&scene.reflection)) else { return };
    let Some(pipeline) = pipeline_cache.get_render_pipeline(copy.copy) else { return };
    let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else { return };
    // A frame where the window was resized and the images not yet, or a
    // multisampled view: skip.
    let main = target.main_texture();
    let size = color.texture_descriptor.size;
    if main.width() != size.width || main.height() != size.height || main.sample_count() != 1 || depth.texture().sample_count() != 1 {
        return;
    }
    // Patina did not trace the water this frame: no reflection to read.
    if !traced.0.swap(false, Ordering::Relaxed) {
        ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("water_reflection_clear"),
            color_attachments: &[attachment(&reflection.texture_view, true)],
            ..default()
        });
    }
    let device = ctx.render_device().clone();
    let bind_group = device.create_bind_group(
        "water_scene_copy",
        &pipeline_cache.get_bind_group_layout(&copy.copy_layout),
        &BindGroupEntries::sequential((target.main_texture_view(), depth_view)),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("water_scene_copy"),
        color_attachments: &[attachment(&color.texture_view, true), attachment(&opaque.texture_view, true)],
        ..default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
}

/// After the transparent pass: the depth of the water where it drew.
fn copy_water_depth(
    view: ViewQuery<(&ViewTarget, &ViewDepthStencilTexture, Has<WaterSceneSource>)>,
    scene: Option<Res<WaterScene>>,
    copy: Option<Res<SceneCopy>>,
    images: Res<RenderAssets<GpuImage>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, depth, source) = view.into_inner();
    if !source {
        return;
    }
    let (Some(scene), Some(copy)) = (scene, copy) else { return };
    let get = |handle: &Option<Handle<Image>>| handle.as_ref().and_then(|h| images.get(h));
    let (Some(opaque), Some(water)) = (get(&scene.depth), get(&scene.water_depth)) else { return };
    let Some(pipeline) = pipeline_cache.get_render_pipeline(copy.water) else { return };
    let Some(depth_view) = depth.attachment.depth_stencil_views().depth_only_view() else { return };
    let main = target.main_texture();
    let size = water.texture_descriptor.size;
    if main.width() != size.width || main.height() != size.height || depth.texture().sample_count() != 1 {
        return;
    }
    let device = ctx.render_device().clone();
    let bind_group = device.create_bind_group(
        "water_scene_water_depth",
        &pipeline_cache.get_bind_group_layout(&copy.water_layout),
        &BindGroupEntries::sequential((&opaque.texture_view, depth_view)),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("water_scene_water_depth"),
        color_attachments: &[attachment(&water.texture_view, true)],
        ..default()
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

    #[test]
    fn images_have_the_usages_their_passes_need() {
        let image = scene_image(UVec2::new(4, 2), TextureFormat::R32Float, TextureUsages::RENDER_ATTACHMENT);
        assert!(image.texture_descriptor.usage.contains(TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT));
        assert_eq!(image.data.as_ref().map(Vec::len), Some(4 * 2 * 4));
        let reflection = scene_image(UVec2::ONE, TextureFormat::Rgba16Float, TextureUsages::RENDER_ATTACHMENT | TextureUsages::STORAGE_BINDING);
        assert!(reflection.texture_descriptor.usage.contains(TextureUsages::STORAGE_BINDING));
        assert_eq!(reflection.data.as_ref().map(Vec::len), Some(8));
    }
}
