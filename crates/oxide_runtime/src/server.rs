//! A dedicated server: the game without anybody in front of it. It has no window, no
//! graphics card and no sound card (`OxidePlugins`); here is what else it does not need.

use bevy::app::{FixedMainScheduleOrder, MainScheduleOrder};
use bevy::asset::{AssetLoader, LoadContext, io::Reader};
use bevy::camera::visibility::VisibilitySystems;
use bevy::ecs::schedule::SingleThreadedExecutor;
use bevy::image::{ImageLoader, ImageLoaderSettings};
use bevy::light::SimulationLightSystems;
use bevy::prelude::*;
use bevy::ui::UiSystems;
use std::convert::Infallible;

/// What Bevy says of a renderer that is not there: that is how it has to be.
pub(crate) const QUIET: &str = ",bevy_extract=off,bevy_gizmos_render=error,bevy_render=error,bevy_gltf=error";

/// Last of all, after the plugins that read pictures.
pub(crate) struct ServerPlugin;

impl Plugin for ServerPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(unix)]
        {
            listen_to_the_machine();
            app.add_systems(Update, stop_when_asked);
        }
        #[cfg(all(feature = "net", feature = "gameplay"))]
        app.add_systems(Last, rest_while_empty);
        let _ = app;
    }

    fn finish(&self, app: &mut App) {
        if !app.world().contains_resource::<crate::assets::ProjectAssets>() {
            warn!("server: the assets of the game are not next to the program (the file .oxpak with its name): there are no levels and no actors");
        }
        // The last loader of a kind of file is the one that is used.
        app.register_asset_loader(NoPictures);
        // What only a picture needs: which objects a camera sees, which light reaches where,
        // the places of the UI.
        app.configure_sets(
            PostUpdate,
            (
                VisibilitySystems::UpdateFrusta,
                VisibilitySystems::CheckVisibility,
                VisibilitySystems::MarkNewlyHiddenEntitiesInvisible,
                SimulationLightSystems::UpdateBounds,
                SimulationLightSystems::AssignLightsToClusters,
                SimulationLightSystems::UpdateDirectionalLightCascades,
                SimulationLightSystems::UpdateLightFrusta,
                SimulationLightSystems::CheckLightVisibility,
                UiSystems::Prepare,
                UiSystems::Propagate,
                UiSystems::Content,
                UiSystems::Layout,
                UiSystems::PostLayout,
                UiSystems::Stack,
            )
                .run_if(|| false),
        );
        // Hundreds of short systems, most with nothing to do: waking the other threads for
        // them costs more than the systems (at rest, 1.4 cores against a fraction of one),
        // and rented machines have one or two. The physics has threads of its own.
        let world = app.world();
        let mut schedules = world.resource::<MainScheduleOrder>().labels.clone();
        schedules.extend(world.resource::<FixedMainScheduleOrder>().labels.iter().copied());
        for schedule in schedules {
            app.edit_schedule(schedule, |schedule| {
                schedule.set_executor(SingleThreadedExecutor::new());
            });
        }
    }
}

/// `kill`, systemd, Docker and Ctrl+C all ask politely: the game ends its frame, saves its
/// world and closes. Bevy listens to Ctrl+C alone, and not at all when the program is
/// started with `nohup`.
#[cfg(unix)]
fn listen_to_the_machine() {
    extern "C" fn stop(signal: libc::c_int) {
        ASKED_TO_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
        // Who asks twice does not want to wait.
        // SAFETY: `signal` may be called from a handler.
        unsafe { libc::signal(signal, libc::SIG_DFL) };
    }
    for signal in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: `stop` has the signature of a handler, and does only what one may do.
        unsafe { libc::signal(signal, stop as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
}

#[cfg(unix)]
static ASKED_TO_STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
fn stop_when_asked(mut exit: MessageWriter<AppExit>) {
    if ASKED_TO_STOP.swap(false, std::sync::atomic::Ordering::Relaxed) {
        info!("the machine asks the server to close");
        exit.write(AppExit::Success);
    }
}

/// Where nobody plays there is nothing to hurry for: ten rounds a second instead of 64, on a
/// machine that is often small and paid by the hour. The first packet of who arrives ends the
/// rest.
#[cfg(all(feature = "net", feature = "gameplay"))]
fn rest_while_empty(world: &mut World, mut empty_since: Local<Option<std::time::Duration>>) {
    use std::time::Duration;
    /// A level that opens and a match that begins are not made to wait.
    const AFTER: Duration = Duration::from_secs(5);
    const REST: Duration = Duration::from_millis(90);
    let now = world.resource::<Time<Real>>().elapsed();
    if !world.run_system_cached(oxide_gameplay::flow::server_is_empty).unwrap_or(false) {
        *empty_since = None;
    } else if now.saturating_sub(*empty_since.get_or_insert(now)) >= AFTER {
        oxide_net::online::wait_for_a_packet(world, REST);
    }
}

/// A picture is one white dot: nobody looks at it, and the pictures are most of what a game
/// has in memory.
#[derive(TypePath)]
struct NoPictures;

impl AssetLoader for NoPictures {
    type Asset = Image;
    type Settings = ImageLoaderSettings;
    type Error = Infallible;

    async fn load(&self, _: &mut dyn Reader, _: &ImageLoaderSettings, _: &mut LoadContext<'_>) -> Result<Image, Infallible> {
        Ok(Image::default())
    }

    fn extensions(&self) -> &[&str] {
        ImageLoader::SUPPORTED_FILE_EXTENSIONS
    }
}

#[cfg(all(test, feature = "net", feature = "gameplay"))]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(rest_while_empty).initialize(&mut world);
        IntoSystem::into_system(oxide_gameplay::flow::server_is_empty).initialize(&mut world);
    }
}
