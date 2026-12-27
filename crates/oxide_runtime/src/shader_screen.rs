//! The shaders of the project: where their list is, and the screen of the engine while they are
//! compiled (`docs/shader-preparation.md`).
//!
//! With `[game] compile_shaders_first` a game that runs on its own opens on that screen. The
//! level loads behind it with the time stopped, and is seen when everything it needs is there.
//! Without it the start level opens at once, and the game shows what it wants: how far the
//! shaders are is in [`ShaderCompilation`](oxide_render::shader_preparation::ShaderCompilation).

use bevy::prelude::*;

/// The document of the screen. One with the same path in the Content takes its place.
pub const SCREEN: &str = "oxide/screens/compiling_shaders.oxui";

/// The engine's screen is up, and this is what is written on it.
#[derive(Resource, Reflect, Clone, Debug, Default)]
#[reflect(Resource, Default)]
pub struct ShaderScreen {
    /// The name of the game.
    pub game: String,
    /// The time was running, and will again.
    #[reflect(ignore)]
    stopped_time: bool,
}

pub(crate) struct ShaderScreenPlugin {
    /// Neither inside the editor nor on a server.
    pub alone: bool,
    /// The folder of the player's files is called this.
    pub title: String,
    pub name: String,
}

impl Plugin for ShaderScreenPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ShaderScreen>();
        #[cfg(all(feature = "render", feature = "ui"))]
        if self.alone {
            screen::build(app, &self.name);
        }
    }

    #[cfg(feature = "render")]
    fn finish(&self, app: &mut App) {
        use oxide_render::shader_preparation::{FILE, ShaderFiles};
        // Before the renderer starts: this plugin comes before it.
        if app.world().get_resource::<ShaderFiles>().is_some_and(|files| files.folder.is_some()) {
            return;
        }
        let assets = app.world().get_resource::<crate::assets::ProjectAssets>().cloned();
        let shipped = assets.as_ref().and_then(|assets| assets.read(&format!("oxide/{FILE}")).ok());
        let own = || crate::diagnostics::user_data_dir(&self.title).join("shaders");
        app.insert_resource(ShaderFiles {
            shipped: shipped.map(std::sync::Arc::new),
            folder: Some(assets.as_ref().and_then(|assets| assets.shaders_dir().map(std::path::Path::to_path_buf)).unwrap_or_else(own)),
            game_only: self.alone,
        });
    }
}

#[cfg(all(feature = "render", feature = "ui"))]
mod screen {
    use super::*;
    use bevy::input::InputSystems;
    use bevy::input::gamepad::Gamepad;
    use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll};
    use oxide_remote::EditorOnly;
    use oxide_render::settings::RenderInternal;
    use oxide_render::shader_preparation::ShaderCompilation;
    use oxide_ui::root::UiRoot;

    /// What is on stage only for the screen.
    #[derive(Component)]
    pub(super) struct OfTheScreen;

    /// Over whatever the game shows meanwhile.
    const LAYER: i32 = 900_000;

    #[derive(Resource, Clone)]
    struct Name(String);

    pub(super) fn build(app: &mut App, name: &str) {
        app.insert_resource(Name(name.to_owned()))
            .add_systems(PostStartup, open.before(crate::scene::StartLevelSystems))
            .add_systems(PreUpdate, (advance, no_input.after(InputSystems)).chain().run_if(resource_exists::<ShaderScreen>));
    }

    fn open(world: &mut World) {
        let wanted = world.get_resource::<crate::assets::ProjectAssets>().is_some_and(crate::assets::ProjectAssets::compile_shaders_first);
        let ready = world.get_resource::<ShaderCompilation>().is_none_or(|compilation| compilation.ready);
        if !wanted || ready || crate::hot_restart::is_restoring(world) {
            return;
        }
        // Who joins a match does not choose the level, and time does not stop for the others.
        let joins = matches!(crate::launch_args().into_match, Some(oxide_protocol::net::MatchLaunch::Join { .. }));
        let mut stopped_time = false;
        if !joins {
            world.resource_mut::<ShaderCompilation>().level_to_come = true;
            let mut time = world.resource_mut::<Time<Virtual>>();
            stopped_time = !time.is_paused();
            time.pause();
        }
        let game = world.resource::<Name>().0.clone();
        world.insert_resource(ShaderScreen { game, stopped_time });
        // A camera of its own: the level has not one yet, and then it is under this.
        world.spawn((
            OfTheScreen,
            EditorOnly,
            RenderInternal,
            bevy::prelude::Name::new("Shader Screen Camera"),
            Camera2d,
            Camera { order: 10_000, clear_color: ClearColorConfig::Custom(Color::srgb_u8(8, 9, 13)), ..default() },
        ));
        world.spawn((OfTheScreen, EditorOnly, bevy::prelude::Name::new("Shader Screen"), UiRoot::new(SCREEN).with_layer(LAYER)));
    }

    /// The level when what was known is compiled; the game when the level has everything.
    fn advance(world: &mut World) {
        let compilation = world.resource::<ShaderCompilation>().clone();
        if compilation.level_to_come && compilation.known_ready {
            crate::scene::load_start_level(world);
            world.resource_mut::<ShaderCompilation>().level_to_come = false;
        }
        if !compilation.ready {
            return;
        }
        if world.remove_resource::<ShaderScreen>().is_some_and(|screen| screen.stopped_time) {
            world.resource_mut::<Time<Virtual>>().unpause();
        }
        let screen: Vec<Entity> = world.query_filtered::<Entity, With<OfTheScreen>>().iter(world).collect();
        for entity in screen {
            world.despawn(entity);
        }
    }

    /// Nobody plays what cannot be seen.
    fn no_input(
        keys: Option<ResMut<ButtonInput<KeyCode>>>,
        buttons: Option<ResMut<ButtonInput<MouseButton>>>,
        motion: Option<ResMut<AccumulatedMouseMotion>>,
        scroll: Option<ResMut<AccumulatedMouseScroll>>,
        mut gamepads: Query<&mut Gamepad>,
    ) {
        if let Some(mut keys) = keys {
            keys.reset_all();
        }
        if let Some(mut buttons) = buttons {
            buttons.reset_all();
        }
        if let Some(mut motion) = motion {
            *motion = default();
        }
        if let Some(mut scroll) = scroll {
            *scroll = default();
        }
        for mut gamepad in &mut gamepads {
            gamepad.digital_mut().reset_all();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_systems_can_run() {
            let mut world = World::new();
            IntoSystem::into_system(open).initialize(&mut world);
            IntoSystem::into_system(advance).initialize(&mut world);
            IntoSystem::into_system(no_input).initialize(&mut world);
        }

        #[test]
        fn the_game_starts_when_the_shaders_are_ready() {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins).init_resource::<ShaderCompilation>();
            app.world_mut().resource_mut::<Time<Virtual>>().pause();
            app.insert_resource(ShaderScreen { game: "Game".into(), stopped_time: true })
                .add_systems(PreUpdate, advance.run_if(resource_exists::<ShaderScreen>));
            let screen = app.world_mut().spawn(OfTheScreen).id();
            app.world_mut().resource_mut::<ShaderCompilation>().level_to_come = true;
            app.update();
            assert!(app.world().resource::<ShaderCompilation>().level_to_come, "not everything known is compiled");
            app.world_mut().resource_mut::<ShaderCompilation>().known_ready = true;
            app.update();
            assert!(!app.world().resource::<ShaderCompilation>().level_to_come, "the level is loading");
            assert!(app.world().resource::<Time<Virtual>>().is_paused() && app.world().get_entity(screen).is_ok());
            app.world_mut().resource_mut::<ShaderCompilation>().ready = true;
            app.update();
            assert!(!app.world().resource::<Time<Virtual>>().is_paused());
            assert!(app.world().get_entity(screen).is_err());
            assert!(!app.world().contains_resource::<ShaderScreen>());
        }

        /// The packager writes it with the name the game looks for.
        #[test]
        fn the_file_has_one_name() {
            assert_eq!(oxide_project::pack::SHADERS_FILE, oxide_render::shader_preparation::FILE);
            assert_eq!(oxide_project::pack::SHADERS_ASSET, format!("oxide/{}", oxide_render::shader_preparation::FILE));
        }
    }
}
