//! A dedicated server: the game without anybody in front of it. It has no window, no
//! graphics card and no sound card (`OxidePlugins`); here is what else it does not need.

use bevy::app::{FixedMainScheduleOrder, MainScheduleOrder};
use bevy::asset::{AssetLoader, LoadContext, io::Reader};
use bevy::ecs::schedule::SingleThreadedExecutor;
use bevy::image::{ImageLoader, ImageLoaderSettings};
use bevy::prelude::*;
use std::convert::Infallible;

/// What Bevy says of a renderer that is not there: that is how it has to be.
pub(crate) const QUIET: &str = ",bevy_extract=off,bevy_gizmos_render=error,bevy_render=error,bevy_gltf=error";

/// Last of all, after the plugins that read pictures.
pub(crate) struct ServerPlugin;

impl Plugin for ServerPlugin {
    fn build(&self, _: &mut App) {}

    fn finish(&self, app: &mut App) {
        // The last loader of a kind of file is the one that is used.
        app.register_asset_loader(NoPictures);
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
