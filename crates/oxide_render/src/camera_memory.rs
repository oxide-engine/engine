//! A camera that has drawn and draws no more gives back its video memory.
//!
//! What the renderer keeps for a camera (the targets, the history of the frames before, the
//! light of Patina) hangs on the entity that stands for it in the render world, and lives
//! as long as the camera: a game stopped in the editor, or a camera that was used once,
//! would hold hundreds of megabytes. After a while its entity in the render world is
//! replaced with a new one: exactly what a camera that never drew has.

use bevy::camera::Camera;
use bevy::ecs::entity::EntityHashMap;
use bevy::post_process::auto_exposure::AutoExposure;
use bevy::prelude::*;
use bevy::render::sync_world::{RenderEntity, SyncToRenderWorld};
use std::time::Duration;

use crate::settings::RenderInternal;

/// Play and Stop in a row, and two cameras that take turns, do not make everything again.
const AFTER: Duration = Duration::from_secs(5);

/// This camera keeps its memory while others draw: when it comes back its light must be
/// there at once (the one of the editor, after Play).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct KeepsMemory;

pub(crate) struct CameraMemoryPlugin;

impl Plugin for CameraMemoryPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Last, let_go);
    }
}

type Watched = (Without<KeepsMemory>, Without<RenderInternal>);

fn let_go(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut cameras: Query<(Entity, &Camera, Has<RenderEntity>, Option<&mut AutoExposure>), Watched>,
    // The cameras that hold something, and when they last drew.
    mut drew: Local<EntityHashMap<Duration>>,
) {
    let now = time.elapsed();
    for (entity, camera, _, _) in &cameras {
        if camera.is_active {
            drew.insert(entity, now);
        }
    }
    drew.retain(|&entity, last| {
        let Ok((_, _, in_renderer, exposure)) = cameras.get_mut(entity) else { return false };
        if now.saturating_sub(*last) < AFTER {
            return true;
        }
        if in_renderer {
            // Both at once: the entity of the render world goes when the first is taken away,
            // and a new one is only made for who has not the second.
            commands.entity(entity).remove::<(SyncToRenderWorld, RenderEntity)>().insert(SyncToRenderWorld::default());
            // Everything else is given to the renderer every frame, this only when it changes.
            if let Some(mut exposure) = exposure {
                exposure.set_changed();
            }
        }
        false
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::ecs::schedule::ScheduleLabel;
    use bevy::render::{Render, RenderApp, RenderSystems};
    use bevy::render::extract_plugin::ExtractPlugin;
    use bevy::render::sync_world::MainEntity;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(let_go).initialize(&mut World::new());
    }

    /// The worlds of a real app: what stands for a camera in the render world is replaced only
    /// some seconds after it stops drawing, and once.
    #[test]
    fn a_camera_that_draws_no_more_starts_again_from_nothing() {
        #[derive(Component)]
        struct Held;
        let mut app = App::new();
        let extract = ExtractPlugin::<RenderApp>::new(
            |_, _| {},
            Render::base_schedule,
            Render.intern(),
            RenderSystems::ExtractCommands.intern(),
            RenderSystems::PostCleanup.intern(),
        );
        app.add_plugins((MinimalPlugins, extract, CameraMemoryPlugin));
        app.sub_app_mut(RenderApp).update_schedule = Some(Render.intern());
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(Duration::from_secs(1)));
        let camera = |active| (Camera { is_active: active, ..default() }, SyncToRenderWorld::default());
        let [game, never, editor] = [app.world_mut().spawn(camera(true)).id(), app.world_mut().spawn(camera(false)).id(), app.world_mut().spawn((camera(true), KeepsMemory)).id()];
        let run = |app: &mut App, frames: u32| (0..frames).for_each(|_| app.update());
        run(&mut app, 2);
        let stand_in = |app: &App, camera: Entity| app.world().get::<RenderEntity>(camera).unwrap().id();
        let first = [game, never, editor].map(|camera| stand_in(&app, camera));
        for entity in first {
            app.sub_app_mut(RenderApp).world_mut().entity_mut(entity).insert(Held);
        }
        run(&mut app, 20);
        assert_eq!([game, never, editor].map(|camera| stand_in(&app, camera)), first);

        for camera in [game, editor] {
            app.world_mut().get_mut::<Camera>(camera).unwrap().is_active = false;
        }
        run(&mut app, 3);
        assert_eq!(stand_in(&app, game), first[0], "Play again after a moment");
        run(&mut app, 10);
        let second = stand_in(&app, game);
        assert_ne!(second, first[0]);
        assert_eq!([never, editor].map(|camera| stand_in(&app, camera)), [first[1], first[2]]);
        let render = app.sub_app_mut(RenderApp).world_mut();
        assert!(render.get_entity(first[0]).is_err() && render.get::<Held>(second).is_none());
        assert_eq!(render.get::<MainEntity>(second).unwrap().id(), game);
        let held = render.run_system_once(|held: Query<&Held>| held.iter().count()).unwrap();
        assert_eq!(held, 2);
        run(&mut app, 20);
        assert_eq!(stand_in(&app, game), second, "once is enough");
    }
}
