//! The internal resolution of a camera: [`ViewResolution`].
//!
//! The scene is drawn in fewer pixels and the image is upscaled: over time
//! ([`temporal_upscale`](crate::temporal_upscale)) when the camera has temporal
//! antialiasing, else at the end, with a bicubic filter. Only
//! the renderer's copy of the camera is shrunk: in the game world
//! the camera stays as big as the window, so picking, gizmos and projections
//! do not notice. At 1 the picture is not enlarged.

use bevy::anti_alias::taa::{TemporalAntiAliasHistoryTextures, TemporalAntiAliasPipelineId, TemporalAntiAliasing};
use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::{CompositingSpace, NormalizedRenderTarget};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::schedule::{Core2d, Core3d};
use bevy::core_pipeline::upscaling::upscaling;
use bevy::diagnostic::FrameCount;
use bevy::ecs::schedule::ScheduleLabel;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::camera::{ExtractedCamera, MipBias, TemporalJitter};
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::render_resource::binding_types::{sampler, texture_2d};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::view::{ExtractedView, ResolvedCompositingSpace, ViewTarget};
use bevy::render::{ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};

use crate::patina::surface_cache::PatinaInternal;
use crate::scalability::RenderScalability;
use crate::settings::RenderInternal;
use crate::temporal_upscale::{DrawsOnTop, OutputTarget, TemporalUpscale, UpscaleReady, jitter};

/// How much of the window resolution is really drawn, per side:
/// 0.5 means a quarter of the pixels. It applies to all cameras that draw
/// on the same target, but for the 2D ones over a picture that is upscaled over time.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq, ExtractComponent)]
#[reflect(Component, Clone, PartialEq)]
#[extract_app(RenderApp)]
pub struct ViewResolution(pub f32);

/// The image this camera draws into is a part of the window (the picture of a player, when
/// several play at one machine): it is a main view, and follows what is asked of the window.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct ShownInWindow;

/// The antialiasing of this camera rebuilds the picture from fewer pixels (TSR).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct SuperResolution;

/// How much of the window [`SuperResolution`] draws, per side, when nobody says it: less than
/// half the pixels.
const SUPER_RESOLUTION: f32 = 0.67;

/// How much of the window a camera draws, per side: what is asked for, in percent, or with 0
/// what its antialiasing wants.
pub fn drawn_part(percentage: f32, super_resolution: bool) -> f32 {
    match percentage {
        asked if asked > 0.0 => (asked / 100.0).clamp(0.25, 1.0),
        _ if super_resolution => SUPER_RESOLUTION,
        _ => 1.0,
    }
}

pub struct ViewResolutionPlugin;

impl Plugin for ViewResolutionPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "view_resolution.wesl");
        app.register_type::<ViewResolution>()
            .add_plugins(ExtractComponentPlugin::<ViewResolution>::default())
            .add_systems(PostUpdate, follow_screen_percentage);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<EnlargePipelines>()
            .add_systems(RenderStartup, init_layout)
            .init_resource::<TargetScales>()
            .add_systems(ExtractSchedule, extract_scales)
            // The extracted cameras exist only after `ExtractCommands`: before that, those of
            // the previous frame would be touched.
            .add_systems(Render, shrink.after(RenderSystems::ExtractCommands).before(RenderSystems::PrepareAssets))
            .add_systems(Core3d, enlarge.after(upscaling));
    }
}

/// The [`ViewResolution`] of this camera is that of `r.screen_percentage`.
#[derive(Component)]
struct FollowsScreenPercentage;

/// Whether the [`ViewResolution`] of a camera was given to it, and is to be saved with it. The
/// others follow who plays: saved, that of who saved would be the one of everybody.
pub fn is_its_own(camera: EntityRef) -> bool {
    camera.contains::<ViewResolution>() && !camera.contains::<FollowsScreenPercentage>()
}

type WindowCameras<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static bevy::camera::RenderTarget, Option<&'static ViewResolution>, Has<FollowsScreenPercentage>, Has<SuperResolution>, Has<ShownInWindow>),
    (With<Camera3d>, Without<RenderInternal>, Without<PatinaInternal>),
>;

/// `r.screen_percentage`, and what TSR wants without it, are for the cameras that draw in a
/// window and have no [`ViewResolution`] of their own.
fn follow_screen_percentage(mut commands: Commands, limits: Option<Res<RenderScalability>>, cameras: WindowCameras) {
    let percentage = limits.map_or(0.0, |limits| limits.screen_percentage);
    for (camera, target, current, follows, super_resolution, part) in &cameras {
        let scale = drawn_part(percentage, super_resolution);
        let wanted = (scale < 1.0).then_some(ViewResolution(scale));
        if !(part || matches!(target, bevy::camera::RenderTarget::Window(_))) || current.is_some() != follows || current.copied() == wanted {
            continue;
        }
        match wanted {
            Some(wanted) => commands.entity(camera).insert((wanted, FollowsScreenPercentage)),
            None => commands.entity(camera).remove::<(ViewResolution, FollowsScreenPercentage)>(),
        };
    }
}

/// The shrunk side, never empty.
fn scaled(size: UVec2, scale: f32) -> UVec2 {
    (size.as_vec2() * scale).round().as_uvec2().max(UVec2::ONE)
}

/// By how much each target is shrunk in this frame.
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

type Shrunk = (
    Entity,
    &'static mut ExtractedCamera,
    &'static mut ExtractedView,
    Option<&'static mut TemporalJitter>,
    Option<&'static mut MipBias>,
    Option<&'static TemporalAntiAliasing>,
    Option<&'static TemporalUpscale>,
    Has<DrawsOnTop>,
);

/// The cameras that are upscaled over time, by their target: one with what was drawn before
/// to use, as large as the target, and the only one that draws the world there. The 2D ones
/// that come after it draw over the picture when it is large already.
fn upscaled_over_time(cameras: &Query<Shrunk>, shrinks: &TargetScales, mut ready: UpscaleReady) -> HashMap<NormalizedRenderTarget, Entity> {
    let mut found = HashMap::default();
    for (entity, camera, view, _, _, taa, ..) in cameras {
        let Some(target) = camera.target.as_ref().filter(|_| taa.is_some() && camera.viewport.is_none() && camera.physical_target_size.is_some()) else {
            continue;
        };
        let (mut alone, mut covered) = (true, false);
        for (_, other, ..) in cameras.iter().filter(|other| other.0 != entity && other.1.target.as_ref() == Some(target)) {
            if other.schedule == Core2d.intern() && other.order > camera.order {
                covered = true;
            } else {
                alone = false;
            }
        }
        if !alone && shrinks.0.contains_key(target) {
            info_once!("temporal upscaling: two cameras draw the world in the same window, and their picture is enlarged at the end instead");
        }
        if alone && (!covered || ready.ready(view.target_format)) {
            found.insert(target.clone(), entity);
        }
    }
    found
}

fn shrink(mut commands: Commands, mut cameras: Query<Shrunk>, scales: Res<TargetScales>, frame: Res<FrameCount>, ready: UpscaleReady) {
    let over_time_on = upscaled_over_time(&cameras, &scales, ready);
    for (entity, mut camera, mut view, sampled, textures, taa, upscaled, was_on_top) in &mut cameras {
        let scale = camera.target.as_ref().and_then(|target| scales.0.get(target)).copied();
        let upscaled_there = camera.target.as_ref().and_then(|target| over_time_on.get(target)).copied();
        let over_time = taa.zip(camera.physical_target_size).filter(|_| upscaled_there == Some(entity));
        let on_top = camera.physical_target_size.filter(|_| scale.is_some() && upscaled_there.is_some_and(|under| under != entity));
        // The picture of the window must be let go before the window changes size.
        let mut commands = commands.entity(entity);
        if upscaled.is_some() {
            commands.remove::<OutputTarget>();
        }
        match on_top {
            // In all the pixels of the window.
            Some(size) => {
                commands.insert(DrawsOnTop::new(size));
                continue;
            }
            None if was_on_top => {
                commands.remove::<DrawsOnTop>();
            }
            None => {}
        }
        match over_time {
            Some((taa, output)) => {
                let scale = scale.unwrap_or(1.0);
                let goes_on = upscaled.is_some_and(|last| last.output == output && last.frame.wrapping_add(1) == frame.0);
                commands
                    .insert(TemporalUpscale { output, frame: frame.0, reset: taa.reset || !goes_on })
                    // What Bevy made for it in the frames before goes too, or its pass still runs.
                    .remove::<(TemporalAntiAliasing, TemporalAntiAliasHistoryTextures, TemporalAntiAliasPipelineId)>();
                if let Some(mut sampled) = sampled {
                    sampled.offset = jitter(frame.0, scale);
                }
                // The textures as sharp as the window wants them.
                if let Some(mut textures) = textures {
                    textures.0 += scale.log2();
                }
            }
            None if upscaled.is_some() => {
                commands.remove::<TemporalUpscale>();
            }
            None => {}
        }
        let Some(scale) = scale else { continue };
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

/// Bevy upscales the image in blocks: here it is passed again with a bicubic
/// filter, which keeps the edges sharp.
fn enlarge(
    view: ViewQuery<(&ViewTarget, &ExtractedCamera, &ViewResolution, Option<&ResolvedCompositingSpace>), Without<DrawsOnTop>>,
    layout: Option<Res<EnlargeLayout>>,
    mut pipelines: ResMut<EnlargePipelines>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, camera, resolution, space) = view.into_inner();
    // Upscaled already, over time.
    let size = target.main_texture().size();
    if camera.physical_target_size != Some(UVec2::new(size.width, size.height)) {
        return;
    }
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
    use bevy::render::view::RetainedViewEntity;

    #[test]
    fn view_resolution_systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(shrink).initialize(&mut world);
        IntoSystem::into_system(enlarge).initialize(&mut world);
        IntoSystem::into_system(follow_screen_percentage).initialize(&mut world);
    }

    #[test]
    fn the_screen_percentage_is_for_the_cameras_of_the_window_without_a_resolution_of_their_own() {
        let mut app = App::new();
        app.insert_resource(RenderScalability { screen_percentage: 67.0, ..default() }).add_systems(Update, follow_screen_percentage);
        let game = app.world_mut().spawn(Camera3d::default()).id();
        let editor = app.world_mut().spawn((Camera3d::default(), ViewResolution(1.0))).id();
        let picture = app.world_mut().spawn((Camera3d::default(), bevy::camera::RenderTarget::None { size: UVec2::ONE })).id();
        let of = |app: &App, camera| app.world().get::<ViewResolution>(camera).map(|resolution| resolution.0);
        app.update();
        app.update();
        assert_eq!([of(&app, game), of(&app, editor), of(&app, picture)], [Some(0.67), Some(1.0), None]);
        // Only what somebody gave it is saved with a camera.
        assert_eq!([game, editor, picture].map(|camera| is_its_own(app.world().entity(camera))), [false, true, false]);
        app.world_mut().resource_mut::<RenderScalability>().screen_percentage = 100.0;
        app.update();
        assert_eq!([of(&app, game), of(&app, editor)], [None, Some(1.0)]);
    }

    #[test]
    fn tsr_draws_two_thirds_unless_it_is_told_how_much() {
        let mut app = App::new();
        app.init_resource::<RenderScalability>().add_systems(Update, follow_screen_percentage);
        let camera = app.world_mut().spawn((Camera3d::default(), SuperResolution)).id();
        let mut drawn = |percentage: f32| {
            app.world_mut().resource_mut::<RenderScalability>().screen_percentage = percentage;
            app.update();
            app.world().get::<ViewResolution>(camera).map(|resolution| resolution.0)
        };
        let nobody_says = RenderScalability::default().screen_percentage;
        assert_eq!([drawn(nobody_says), drawn(50.0), drawn(100.0), drawn(0.0)], [Some(0.67), Some(0.5), None, Some(0.67)]);
        app.world_mut().entity_mut(camera).remove::<SuperResolution>();
        app.update();
        assert!(app.world().get::<ViewResolution>(camera).is_none(), "the others draw every pixel");
    }

    #[test]
    fn the_frames_before_are_used_only_with_temporal_antialiasing_and_one_camera_of_the_world() {
        let window = NormalizedRenderTarget::None { width: 1500, height: 900 };
        let mut app = App::new();
        app.insert_resource(FrameCount(7)).add_systems(Update, shrink);
        app.insert_resource(TargetScales([(window.clone(), 0.5)].into_iter().collect()));
        let camera_of = |app: &mut App, order, schedule| {
            let size = Some(UVec2::new(1500, 900));
            let camera = ExtractedCamera {
                target: Some(window.clone()),
                physical_viewport_size: size,
                physical_target_size: size,
                viewport: None,
                schedule,
                order,
                output_mode: default(),
                msaa_writeback: default(),
                clear_color: default(),
                sorted_camera_index_for_target: 0,
                exposure: 1.0,
                hdr: true,
            };
            let view = ExtractedView {
                retained_view_entity: RetainedViewEntity::new(Entity::PLACEHOLDER.into(), None, 0),
                clip_from_view: Mat4::IDENTITY,
                world_from_view: GlobalTransform::IDENTITY,
                clip_from_world: None,
                target_format: TextureFormat::Rgba16Float,
                viewport: UVec4::new(0, 0, 1500, 900),
                color_grading: default(),
                invert_culling: false,
            };
            app.world_mut().spawn((camera, view, TemporalJitter::default(), MipBias(-1.0))).id()
        };
        let camera = |app: &mut App| camera_of(app, 0, Core3d.intern());
        let first = camera(&mut app);
        app.update();
        let size = |app: &App| app.world().get::<ExtractedCamera>(first).unwrap().physical_target_size;
        assert_eq!(size(&app), Some(UVec2::new(750, 450)));
        assert!(app.world().get::<TemporalUpscale>(first).is_none(), "no temporal antialiasing: enlarged at the end");

        // As the extraction does in every frame.
        let frame = |app: &mut App, frame| {
            app.insert_resource(FrameCount(frame));
            app.world_mut().get_mut::<ExtractedCamera>(first).unwrap().physical_target_size = Some(UVec2::new(1500, 900));
            app.world_mut().entity_mut(first).insert((TemporalAntiAliasing { reset: false }, MipBias(-1.0)));
            app.update();
            app.world().get::<TemporalUpscale>(first).copied()
        };
        let output = UVec2::new(1500, 900);
        assert_eq!(frame(&mut app, 8), Some(TemporalUpscale { output, frame: 8, reset: true }), "nothing before");
        assert_eq!(size(&app), Some(UVec2::new(750, 450)));
        assert_eq!(app.world().get::<MipBias>(first).unwrap().0, -2.0);
        assert!(app.world().get::<TemporalAntiAliasing>(first).is_none(), "Bevy's stays out");
        assert_eq!(frame(&mut app, 9), Some(TemporalUpscale { output, frame: 9, reset: false }));
        assert_eq!(frame(&mut app, 20), Some(TemporalUpscale { output, frame: 20, reset: true }), "after a pause");

        // Drawn as large as the window, the frames before still smooth it.
        app.insert_resource(TargetScales::default());
        assert_eq!(frame(&mut app, 21), Some(TemporalUpscale { output, frame: 21, reset: false }));
        assert_eq!(size(&app), Some(output));
        assert_eq!(app.world().get::<MipBias>(first).unwrap().0, -1.0);
        assert!(app.world().get::<TemporalAntiAliasing>(first).is_none(), "ours at every resolution");

        // An interface over it does not count, and keeps every pixel of the window.
        app.insert_resource(TargetScales([(window.clone(), 0.5)].into_iter().collect()));
        let interface = camera_of(&mut app, 1, Core2d.intern());
        assert_eq!(frame(&mut app, 22), Some(TemporalUpscale { output, frame: 22, reset: false }));
        let of_the_interface = |app: &App| app.world().get::<ExtractedCamera>(interface).unwrap().physical_target_size;
        assert_eq!((size(&app), of_the_interface(&app)), (Some(UVec2::new(750, 450)), Some(output)));
        assert!(app.world().get::<DrawsOnTop>(interface).is_some() && app.world().get::<DrawsOnTop>(first).is_none());
        // Under it, it would be drawn in the small picture.
        app.world_mut().get_mut::<ExtractedCamera>(interface).unwrap().order = -1;
        assert_eq!(frame(&mut app, 23), None);
        assert_eq!(of_the_interface(&app), Some(UVec2::new(750, 450)));
        assert!(app.world().get::<DrawsOnTop>(interface).is_none());
        app.world_mut().despawn(interface);
        assert!(frame(&mut app, 24).is_some());
        camera(&mut app);
        assert_eq!(frame(&mut app, 25), None, "two cameras draw the world on the window");
    }

    #[test]
    fn half_resolution_never_vanishes() {
        assert_eq!(scaled(UVec2::new(1920, 1081), 0.5), UVec2::new(960, 541));
        assert_eq!(scaled(UVec2::new(1, 1), 0.25), UVec2::ONE);
    }
}
