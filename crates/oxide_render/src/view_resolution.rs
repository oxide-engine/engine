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

use crate::fsr::{WantsFsr, constants as fsr_constants};
use crate::patina::surface_cache::PatinaInternal;
use crate::scalability::RenderScalability;
use crate::settings::RenderInternal;
use crate::temporal_upscale::{DrawsOnTop, OutputTarget, Stand, TemporalUpscale, UpscaleReady, jitter};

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

/// The antialiasing of this camera rebuilds the picture from fewer pixels (TSR, FSR).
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

/// `r.screen_percentage`, and what TSR and FSR want without it, are for the cameras that draw in a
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
pub(crate) struct TargetScales(HashMap<NormalizedRenderTarget, f32>);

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

pub(crate) type Shrunk = (
    Entity,
    &'static mut ExtractedCamera,
    &'static mut ExtractedView,
    Option<&'static mut TemporalJitter>,
    Option<&'static mut MipBias>,
    Option<&'static TemporalAntiAliasing>,
    Option<&'static TemporalUpscale>,
    Has<WantsFsr>,
    Has<DrawsOnTop>,
);

/// Whether FSR can put together the frames of this camera: if it cannot, TSR does.
fn fsr_works(ready: &mut UpscaleReady, view: &ExtractedView, render: UVec2, output: UVec2) -> bool {
    if fsr_constants::device_to_view(&view.clip_from_view).is_none() {
        info_once!("FSR 3.1 needs a camera with perspective: the others have TSR");
        return false;
    }
    if !fsr_constants::can_enlarge(render, output) {
        info_once!("a picture of {} by {} pixels is too small for FSR 3.1: it has TSR", render.x, render.y);
        return false;
    }
    ready.fsr(view.target_format)
}

/// Who is upscaled over time on a target.
struct OverTime {
    camera: Entity,
    /// By FSR, and not by TSR.
    fsr: bool,
}

/// The cameras that are upscaled over time, by their target: one with what was drawn before
/// to use, as large as the target, and the only one that draws the world there. The 2D ones
/// that come after it draw over the picture when it is large already: what makes it larger, FSR
/// or TSR, must be there.
fn upscaled_over_time(cameras: &Query<Shrunk>, shrinks: &TargetScales, mut ready: UpscaleReady) -> HashMap<NormalizedRenderTarget, OverTime> {
    let mut found = HashMap::default();
    for (entity, camera, view, _, _, taa, _, wants_fsr, _) in cameras {
        let Some(target) = camera.target.as_ref().filter(|_| taa.is_some() && camera.viewport.is_none()) else { continue };
        let Some(output) = camera.physical_target_size else { continue };
        let (mut alone, mut covered) = (true, false);
        for (_, other, ..) in cameras.iter().filter(|other| other.0 != entity && other.1.target.as_ref() == Some(target)) {
            if other.schedule == Core2d.intern() && other.order > camera.order {
                covered = true;
            } else {
                alone = false;
            }
        }
        if !alone {
            if shrinks.0.contains_key(target) {
                info_once!("temporal upscaling: two cameras draw the world in the same window, and their picture is enlarged at the end instead");
            }
            continue;
        }
        let drawn = shrinks.0.get(target).map_or(output, |scale| scaled(output, *scale));
        let fsr = wants_fsr && fsr_works(&mut ready, view, drawn, output);
        if fsr || !covered || ready.tsr(view.target_format) {
            found.insert(target.clone(), OverTime { camera: entity, fsr });
        }
    }
    found
}

pub(crate) fn shrink(mut commands: Commands, mut cameras: Query<Shrunk>, scales: Res<TargetScales>, frame: Res<FrameCount>, ready: UpscaleReady) {
    let over_time_on = upscaled_over_time(&cameras, &scales, ready);
    for (entity, mut camera, mut view, sampled, textures, taa, upscaled, _, was_on_top) in &mut cameras {
        let scale = camera.target.as_ref().and_then(|target| scales.0.get(target)).copied();
        let upscaled_there = camera.target.as_ref().and_then(|target| over_time_on.get(target));
        let own = upscaled_there.filter(|there| there.camera == entity);
        let over_time = taa.zip(camera.physical_target_size).zip(own);
        let on_top = camera.physical_target_size.filter(|_| scale.is_some() && own.is_none() && upscaled_there.is_some());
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
            Some(((taa, output), &OverTime { fsr, .. })) => {
                let scale = scale.unwrap_or(1.0);
                let drawn = if scale < 1.0 { scaled(output, scale) } else { output };
                // TSR and FSR do not read each other's history.
                let last = upscaled.filter(|last| last.output == output && last.fsr == fsr && last.frame.wrapping_add(1) == frame.0);
                let at = view.world_from_view.translation();
                let (stand, cut) = last.map_or((Stand::new(at), true), |last| last.stand.step(at));
                commands
                    .insert(TemporalUpscale { output, frame: frame.0, reset: taa.reset || cut, fsr, stand })
                    // What Bevy made for it in the frames before goes too, or its pass still runs.
                    .remove::<(TemporalAntiAliasing, TemporalAntiAliasHistoryTextures, TemporalAntiAliasPipelineId)>();
                if let Some(mut sampled) = sampled {
                    sampled.offset = if fsr { fsr_constants::jitter(frame.0, drawn.x, output.x) } else { jitter(frame.0, scale) };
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
    use crate::fsr::FsrReady;
    use bevy::ecs::schedule::InternedScheduleLabel;
    use bevy::math::proj as projection;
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

    fn window() -> NormalizedRenderTarget {
        NormalizedRenderTarget::None { width: 1500, height: 900 }
    }

    fn drawing() -> App {
        let mut app = App::new();
        app.add_systems(Update, shrink);
        app
    }

    /// The renderer's copy of a camera that draws in the whole window.
    fn camera_of(app: &mut App, order: isize, schedule: InternedScheduleLabel) -> Entity {
        let size = Some(UVec2::new(1500, 900));
        let camera = ExtractedCamera {
            target: Some(window()),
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
            clip_from_view: projection::perspective_infinite_reverse(1.0, 1500.0 / 900.0, 0.1),
            world_from_view: GlobalTransform::IDENTITY,
            clip_from_world: None,
            target_format: TextureFormat::Rgba16Float,
            viewport: UVec4::new(0, 0, 1500, 900),
            color_grading: default(),
            invert_culling: false,
        };
        app.world_mut().spawn((camera, view, TemporalJitter::default(), MipBias(-1.0))).id()
    }

    /// A frame with temporal antialiasing on this camera, extracted as it is in every frame.
    fn next_frame(app: &mut App, camera: Entity, frame: u32) -> Option<TemporalUpscale> {
        app.insert_resource(FrameCount(frame));
        app.world_mut().get_mut::<ExtractedCamera>(camera).unwrap().physical_target_size = Some(UVec2::new(1500, 900));
        app.world_mut().entity_mut(camera).insert((TemporalAntiAliasing { reset: false }, MipBias(-1.0)));
        app.update();
        app.world().get::<TemporalUpscale>(camera).copied()
    }

    fn go(app: &mut App, camera: Entity, x: f32) {
        app.world_mut().get_mut::<ExtractedView>(camera).unwrap().world_from_view = GlobalTransform::from_xyz(x, 0.0, 0.0);
    }

    #[test]
    fn the_frames_before_are_used_only_with_temporal_antialiasing_and_one_camera_of_the_world() {
        let mut app = drawing();
        app.insert_resource(FrameCount(7));
        app.insert_resource(TargetScales([(window(), 0.5)].into_iter().collect()));
        let camera = |app: &mut App| camera_of(app, 0, Core3d.intern());
        let first = camera(&mut app);
        app.update();
        let size = |app: &App| app.world().get::<ExtractedCamera>(first).unwrap().physical_target_size;
        assert_eq!(size(&app), Some(UVec2::new(750, 450)));
        assert!(app.world().get::<TemporalUpscale>(first).is_none(), "no temporal antialiasing: enlarged at the end");

        let frame = |app: &mut App, frame| next_frame(app, first, frame);
        let output = UVec2::new(1500, 900);
        let tsr = |frame, reset| Some(TemporalUpscale { output, frame, reset, fsr: false, stand: default() });
        assert_eq!(frame(&mut app, 8), tsr(8, true), "nothing before");
        assert_eq!(size(&app), Some(UVec2::new(750, 450)));
        assert_eq!(app.world().get::<MipBias>(first).unwrap().0, -2.0);
        assert!(app.world().get::<TemporalAntiAliasing>(first).is_none(), "Bevy's stays out");
        assert_eq!(frame(&mut app, 9), tsr(9, false));
        assert_eq!(frame(&mut app, 20), tsr(20, true), "after a pause");

        // Drawn as large as the window, the frames before still smooth it.
        app.insert_resource(TargetScales::default());
        assert_eq!(frame(&mut app, 21), tsr(21, false));
        assert_eq!(size(&app), Some(output));
        assert_eq!(app.world().get::<MipBias>(first).unwrap().0, -1.0);
        assert!(app.world().get::<TemporalAntiAliasing>(first).is_none(), "ours at every resolution");

        // Asked for and not compiled yet: nothing of the frame changes.
        app.world_mut().entity_mut(first).insert(WantsFsr);
        assert_eq!(frame(&mut app, 22), tsr(22, false), "TSR until FSR is ready");

        // From FSR back to TSR there is no history that TSR can read.
        app.world_mut().entity_mut(first).insert(TemporalUpscale { output, frame: 22, reset: false, fsr: true, stand: default() });
        assert_eq!(frame(&mut app, 23), tsr(23, true));
        app.world_mut().entity_mut(first).remove::<WantsFsr>();

        // The camera is somewhere else: what was drawn before is of another place.
        go(&mut app, first, 40.0);
        assert!(frame(&mut app, 24).unwrap().reset);
        assert!(!frame(&mut app, 25).unwrap().reset, "and there it goes on");

        // An interface over it does not count, and keeps every pixel of the window.
        app.insert_resource(TargetScales([(window(), 0.5)].into_iter().collect()));
        let interface = camera_of(&mut app, 1, Core2d.intern());
        let upscaled = frame(&mut app, 26).unwrap();
        assert!(upscaled.output == output && !upscaled.reset);
        let of_the_interface = |app: &App| app.world().get::<ExtractedCamera>(interface).unwrap().physical_target_size;
        assert_eq!((size(&app), of_the_interface(&app)), (Some(UVec2::new(750, 450)), Some(output)));
        assert!(app.world().get::<DrawsOnTop>(interface).is_some() && app.world().get::<DrawsOnTop>(first).is_none());
        // Under it, it would be drawn in the small picture.
        app.world_mut().get_mut::<ExtractedCamera>(interface).unwrap().order = -1;
        assert_eq!(frame(&mut app, 27), None);
        assert_eq!(of_the_interface(&app), Some(UVec2::new(750, 450)));
        assert!(app.world().get::<DrawsOnTop>(interface).is_none());
        app.world_mut().despawn(interface);
        assert!(frame(&mut app, 28).is_some());
        camera(&mut app);
        assert_eq!(frame(&mut app, 29), None, "two cameras draw the world on the window");
    }

    /// FSR in the place of TSR: the same cameras, and its own jitter.
    #[test]
    fn fsr_works_where_tsr_does() {
        let mut app = drawing();
        app.insert_resource(TargetScales([(window(), 0.5)].into_iter().collect())).insert_resource(FsrReady::of(TextureFormat::Rgba16Float));
        let first = camera_of(&mut app, 0, Core3d.intern());
        app.world_mut().entity_mut(first).insert(WantsFsr);
        let (output, drawn) = (UVec2::new(1500, 900), UVec2::new(750, 450));
        let fsr = |frame, reset| Some(TemporalUpscale { output, frame, reset, fsr: true, stand: default() });
        let size = |app: &App, camera| app.world().get::<ExtractedCamera>(camera).unwrap().physical_target_size;
        assert_eq!(next_frame(&mut app, first, 8), fsr(8, true), "nothing before");
        assert_eq!(next_frame(&mut app, first, 9), fsr(9, false));
        assert_eq!(size(&app, first), Some(drawn));
        assert_eq!(app.world().get::<TemporalJitter>(first).unwrap().offset, fsr_constants::jitter(9, drawn.x, output.x));

        // An interface over it, in all the pixels of the window.
        let interface = camera_of(&mut app, 1, Core2d.intern());
        assert_eq!(next_frame(&mut app, first, 10), fsr(10, false));
        assert_eq!(size(&app, interface), Some(output));
        assert!(app.world().get::<DrawsOnTop>(interface).is_some());

        // The camera is somewhere else.
        go(&mut app, first, 40.0);
        assert!(next_frame(&mut app, first, 11).unwrap().reset);
        assert!(!next_frame(&mut app, first, 12).unwrap().reset);

        // Its programs are not there any more, or the camera has no perspective: TSR, from nothing.
        app.insert_resource(FsrReady::default());
        let tsr = next_frame(&mut app, first, 13).unwrap();
        assert!(!tsr.fsr && tsr.reset);
        app.insert_resource(FsrReady::of(TextureFormat::Rgba16Float));
        let again = next_frame(&mut app, first, 14).unwrap();
        assert!(again.fsr && again.reset);
        app.world_mut().get_mut::<ExtractedView>(first).unwrap().clip_from_view = Mat4::IDENTITY;
        assert!(!next_frame(&mut app, first, 15).unwrap().fsr);

        camera_of(&mut app, 0, Core3d.intern());
        assert_eq!(next_frame(&mut app, first, 16), None, "two cameras draw the world on the window");
    }

    #[test]
    fn a_cut_is_told_from_a_camera_that_runs() {
        let cuts = |places: &[f32]| {
            let mut stand = Stand::new(Vec3::X * places[0]);
            places[1..]
                .iter()
                .map(|x| {
                    let (next, cut) = stand.step(Vec3::X * x);
                    stand = next;
                    cut
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(cuts(&[0.0, 0.1, 0.2, 60.0, 60.1]), [false, false, true, false]);
        // And back, a moment later.
        assert_eq!(cuts(&[0.0, 60.0, 60.0, 60.0, 60.0, 60.0, 60.0, 60.0, 0.0]), [true, false, false, false, false, false, false, true]);
        // A walk, and a frame of a second in the middle of it.
        assert_eq!(cuts(&[0.0, 0.03, 0.06, 1.8, 1.83]), [false; 4]);
        // Hundreds of metres a second, from one frame to the next or at every fifth of them.
        assert_eq!(cuts(&[0.0, 4.0, 12.0, 22.0, 32.0]), [false; 4]);
        assert_eq!(cuts(&[0.0, 4.0, 4.0, 4.0, 4.0, 4.0, 10.0, 10.0, 10.0, 10.0, 10.0, 16.0]), [false; 11]);
    }

    #[test]
    fn half_resolution_never_vanishes() {
        assert_eq!(scaled(UVec2::new(1920, 1081), 0.5), UVec2::new(960, 541));
        assert_eq!(scaled(UVec2::new(1, 1), 0.25), UVec2::ONE);
    }
}
