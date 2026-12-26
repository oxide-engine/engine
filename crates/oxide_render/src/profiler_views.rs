//! The cameras beside the main view, in the profiler.
//!
//! Bevy names a pass after what it does, not after the camera it draws for, so the
//! small captures of the indirect light, a preview or a render to texture would mix
//! their times with those of the main view. While the times are measured such a
//! camera has a line of its own, `view: <name>`, with everything it costs, and its
//! passes are not listed one by one.

use std::borrow::Cow;

use bevy::camera::NormalizedRenderTarget;
use bevy::core_pipeline::schedule::RootNonCameraView;
use bevy::ecs::schedule::{InternedScheduleLabel, ScheduleLabel};
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::{DiagnosticsRecorder, RecordDiagnostics};
use bevy::render::render_resource::CommandEncoderDescriptor;
use bevy::render::renderer::{CurrentView, PendingCommandBuffers, RenderDevice};
use bevy::render::sync_world::RenderEntity;
use crate::view_resolution::ShownInWindow;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};

use crate::patina::surface_cache::CardCaptureCamera;

/// How the lines of these views begin.
pub const VIEW_PREFIX: &str = "view: ";

/// The line of the shadow maps of spot and point lights.
pub const LIGHT_SHADOWS: &str = "view: spot and point light shadows";

/// A camera beside the main view, and the schedule it draws with.
#[derive(Component, Clone, Debug, PartialEq)]
struct BesideTheMainView {
    line: Cow<'static, str>,
    /// Known once the camera is extracted and every system had its say.
    schedule: Option<InternedScheduleLabel>,
}

/// Draws a camera beside the main view, as one line of the profiler.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct OneLine;

pub(crate) fn plugin(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_schedule(OneLine)
        .add_systems(OneLine, draw_as_one_line)
        .add_systems(ExtractSchedule, name_the_views)
        // After `CaptureWaits` took the place of the schedule of the cameras that wait.
        .add_systems(Render, (one_line_each, one_line_for_the_lights).after(RenderSystems::PrepareViews).before(RenderSystems::Render));
}

/// The line of a camera that draws into an image: the captures of Patina together, the
/// others by their name.
fn line_of(capture: bool, name: Option<&Name>) -> Cow<'static, str> {
    if capture {
        return Cow::Borrowed("view: Patina card captures");
    }
    match name {
        // `/` would make it a part of another line.
        Some(name) => Cow::Owned(format!("{VIEW_PREFIX}{}", name.as_str().replace('/', "-"))),
        None => Cow::Borrowed("view: render to texture"),
    }
}

/// The picture of each player at this machine is a main view.
type Drawn<'w, 's> = Query<'w, 's, (RenderEntity, &'static Camera, Option<&'static Name>, Has<CardCaptureCamera>), Without<ShownInWindow>>;

fn name_the_views(mut commands: Commands, cameras: Extract<Drawn>) {
    for (entity, camera, name, capture) in &cameras {
        if camera.is_active {
            commands.entity(entity).insert(BesideTheMainView { line: line_of(capture, name), schedule: None });
        }
    }
}

/// The shadow maps of the spot and point lights are views of their own too: one line for
/// all of them, under the `auxiliary_views` of Bevy.
fn one_line_for_the_lights(mut commands: Commands, mut views: Query<(Entity, &mut RootNonCameraView)>) {
    for (entity, mut view) in &mut views {
        // A map that is not drawn again has nothing to measure.
        if view.0 != OneLine.intern() && view.0 != crate::light_shadows::StillShadowMap.intern() {
            commands.entity(entity).insert(BesideTheMainView { line: Cow::Borrowed(LIGHT_SHADOWS), schedule: Some(view.0) });
            view.0 = OneLine.intern();
        }
    }
}

/// Only what draws into an image is beside the main view, and only when there is one: a
/// program that draws into an image and has no window measures that image.
fn one_line_each(mut cameras: Query<(&mut ExtractedCamera, &mut BesideTheMainView)>) {
    let to_a_window = |camera: &ExtractedCamera| matches!(camera.target, Some(NormalizedRenderTarget::Window(_)));
    if !cameras.iter().any(|(camera, _)| to_a_window(camera)) {
        return;
    }
    for (mut camera, mut beside) in &mut cameras {
        if !to_a_window(&camera) && beside.schedule.is_none() {
            beside.schedule = Some(camera.schedule);
            camera.schedule = OneLine.intern();
        }
    }
}

fn draw_as_one_line(world: &mut World) {
    let Some(view) = world.get_resource::<CurrentView>().map(|view| view.0) else { return };
    let Some(BesideTheMainView { line, schedule: Some(schedule) }) = world.get::<BesideTheMainView>(view).cloned() else { return };
    // Without the recorder the passes of this view leave no trace.
    let recorder = world.remove_resource::<DiagnosticsRecorder>();
    let edge = |world: &mut World, write: &dyn Fn(&mut bevy::render::render_resource::CommandEncoder)| {
        let mut encoder = world.resource::<RenderDevice>().create_command_encoder(&CommandEncoderDescriptor { label: Some("profiler_view") });
        write(&mut encoder);
        world.resource_mut::<PendingCommandBuffers>().push_encoder(encoder, "profiler_view");
    };
    if let Some(recorder) = &recorder {
        edge(world, &|encoder| recorder.begin_time_span(encoder, line.clone()));
    }
    world.run_schedule(schedule);
    if let Some(recorder) = recorder {
        edge(world, &|encoder| recorder.end_time_span(encoder));
        world.insert_resource(recorder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(one_line_each).initialize(&mut world);
        IntoSystem::into_system(one_line_for_the_lights).initialize(&mut world);
        IntoSystem::into_system(draw_as_one_line).initialize(&mut world);
    }

    #[test]
    fn a_view_beside_the_main_one_has_a_line_of_its_own() {
        assert_eq!(line_of(true, Some(&Name::new("Patina Card Capture 3"))), "view: Patina card captures");
        assert_eq!(line_of(false, Some(&Name::new("Mirror/Hall"))), "view: Mirror-Hall");
        assert_eq!(line_of(false, None), "view: render to texture");
    }
}
