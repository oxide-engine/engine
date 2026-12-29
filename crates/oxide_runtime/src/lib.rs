//! Oxide's runtime: what a game imports.
//!
//! ```no_run
//! use bevy::prelude::*;
//! use oxide_runtime::OxidePlugins;
//!
//! App::new().add_plugins(OxidePlugins::new("My game")).run();
//! ```

pub mod actors;
pub mod assets;
mod change_mesh;
pub mod console_commands;
pub mod cvars;
pub mod diagnostics;
pub mod editing;
pub mod folders;
mod game_window;
#[cfg(windows)]
mod window_icon;
pub mod hot_restart;
pub mod instances;
pub mod level;
pub mod mosaic;
pub mod numbers;
#[cfg(feature = "net")]
pub mod net;
pub mod used_assets;
pub mod play;
mod recover;
pub mod primitives;
#[cfg(feature = "terrain")]
pub mod procedural;
pub mod profiler;
mod unit_graph;
#[cfg(feature = "physics")]
mod collision;
#[cfg(feature = "render")]
mod gltf_lights;
#[cfg(feature = "render")]
mod lods;
#[cfg(feature = "render")]
pub mod material;
#[cfg(feature = "render")]
pub mod render;
#[cfg(feature = "render")]
mod editor_quality;
#[cfg(feature = "render")]
mod model_pieces;
#[cfg(feature = "render")]
pub mod model_preview;
#[cfg(feature = "render")]
pub mod splat;
#[cfg(feature = "render")]
pub mod spline_edit;
#[cfg(feature = "render")]
pub mod weather;
#[cfg(feature = "render")]
pub mod vertex_paint;
#[cfg(feature = "render")]
pub mod volumes;
#[cfg(feature = "render")]
pub mod zones;
#[cfg(feature = "render")]
pub mod studio;
#[cfg(feature = "render")]
pub mod thumbnails;
pub mod scene;
mod server;
pub mod shader_screen;
pub mod texture_filtering;
mod threads;
#[cfg(feature = "tarsia")]
pub mod tarsia;
#[cfg(feature = "tarsia")]
mod tarsia_actors;

use bevy::app::PluginGroupBuilder;
use bevy::log::LogPlugin;
use bevy::prelude::*;
use oxide_protocol::LaunchArgs;
use oxide_remote::OxideRemotePlugin;

pub use oxide_remote::EditorOnly;
/// Editor state seen by the game (selection, Play-In-Editor): `playing` is
/// true during Play; outside the editor the resource does not exist.
pub use oxide_remote::editor::EditorState;
/// What a game can show and drag in the viewport of the editor for its own components:
/// ghosts, handles, volumes, labels (`templates/showcase`, `src/patrol.rs`).
pub use oxide_remote::editor as editor_tools;
pub use primitives::{BaseColor, Shape};
pub use hot_restart::{HotRestartPlugin, HotRestartPolicy};
#[cfg(feature = "physics")]
pub use oxide_physics as physics;
#[cfg(feature = "render")]
pub use oxide_render as renderer;
/// The axes of the world: X forward, Y right, Z up (docs/axes.md).
#[cfg(feature = "render")]
pub use oxide_render::axes;
#[cfg(not(feature = "render"))]
pub use oxide_axes as axes;
#[cfg(feature = "gameplay")]
pub use oxide_gameplay as gameplay;
/// Several players (docs/multiplayer.md): who decides and what the others see.
pub use oxide_net as multiplayer;
#[cfg(feature = "audio")]
pub use oxide_audio as audio;
#[cfg(feature = "ui")]
pub use oxide_ui as ui;
#[cfg(feature = "ui")]
mod ui_glue;
#[cfg(feature = "animation")]
pub use oxide_animation as animation;
#[cfg(feature = "tarsia")]
pub use oxide_tarsia as tarsia_lang;
#[cfg(feature = "terrain")]
pub use oxide_terrain as terrain;
#[cfg(feature = "water")]
pub use oxide_water as water;
#[cfg(feature = "live")]
pub use oxide_live as live;

/// Bevy's plugins plus the engine's. The same executable runs both on its
/// own and inside the editor: the startup arguments make the difference.
pub struct OxidePlugins {
    title: String,
}

/// The name the player sees: the one of Project Settings, which a packaged game has in
/// its executable and one that is being made in its project file. Else the `title` of
/// the code, which in any case names the folder of the saved games.
fn shown_name(title: &str) -> String {
    #[cfg(windows)]
    if let Some(name) = window_icon::packaged_name() {
        return name;
    }
    let project = cvars::project_root(&std::env::args().collect::<Vec<_>>()).and_then(|root| oxide_project::Project::open(&root).ok());
    project.map(|project| project.name().to_owned()).filter(|name| !name.trim().is_empty()).unwrap_or_else(|| title.to_owned())
}

/// How often a server without a window goes round: once for each step of the game.
const SERVER_FRAME: std::time::Duration = std::time::Duration::from_micros(15_625);

/// How the program was started. A dedicated server (`oxide package --server`) is one
/// without being told.
pub(crate) fn launch_args() -> LaunchArgs {
    if option_env!("OXIDE_DEDICATED").is_none() {
        return LaunchArgs::from_env();
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("A dedicated server.\n\n  --port <n>  --max-players <n>  --password <text>  --world <name>  --data <folder>\n\nREADME.txt says what they do.");
        std::process::exit(0);
    }
    LaunchArgs::parse_server(args)
}

/// What the device is created without, to try on a good graphics card what happens on
/// another: `OXIDE_DISABLE_RAY_QUERY=1` takes away ray tracing (Patina with the distance
/// fields alone), `OXIDE_DISABLE_FACET_FEATURES=1` what only virtual geometry uses (normal
/// meshes everywhere).
#[cfg(feature = "render")]
fn without_features(asked: impl Fn(&str) -> bool) -> Option<bevy::render::settings::WgpuFeatures> {
    use bevy::render::settings::WgpuFeatures;
    let mut without = WgpuFeatures::empty();
    if asked("OXIDE_DISABLE_RAY_QUERY") {
        without |= WgpuFeatures::EXPERIMENTAL_RAY_QUERY;
    }
    if asked("OXIDE_DISABLE_FACET_FEATURES") {
        without |= WgpuFeatures::TEXTURE_INT64_ATOMIC | WgpuFeatures::SHADER_INT64_ATOMIC_ALL_OPS | WgpuFeatures::SHADER_INT64_ATOMIC_MIN_MAX;
    }
    (!without.is_empty()).then_some(without)
}

impl OxidePlugins {
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into() }
    }
}

impl PluginGroup for OxidePlugins {
    fn build(self) -> PluginGroupBuilder {
        let launch = launch_args();
        #[cfg(feature = "gameplay")]
        let title = self.title.clone();
        let name = shown_name(&self.title);
        let hosted = launch.parent_hwnd.is_some();
        // The same program, for a machine where nobody sits: no window, no graphics card, no
        // sound card. The rules, the physics and the animations are the ones of the game.
        let server = matches!(launch.into_match, Some(oxide_protocol::net::MatchLaunch::Serve { .. }));
        // Before LogPlugin: the file layer must find the file already open.
        diagnostics::init(&self.title, hosted || server);
        let remote = change_mesh::register(used_assets::register(recover::register(play::register(actors::methods::register(instances::register(editing::register(scene::register(OxideRemotePlugin::new(launch.clone()).closed_by_default(cvars::shipping())))))))));
        let remote = mosaic::methods::register(level::register(remote));
        #[cfg(feature = "terrain")]
        let remote = procedural::methods::register(remote);
        #[cfg(feature = "net")]
        let remote = net::register(remote);
        let remote = profiler::register(remote);
        let remote = cvars::register(remote);
        let remote = console_commands::register(remote);
        let remote = game_window::register(remote);
        #[cfg(feature = "physics")]
        let remote = oxide_physics::register_methods(remote);
        #[cfg(feature = "gameplay")]
        let remote = oxide_gameplay::register_methods(remote);
        #[cfg(feature = "render")]
        let remote = render::register(remote);
        #[cfg(feature = "audio")]
        let remote = oxide_audio::register_methods(remote);
        #[cfg(feature = "ui")]
        let remote = oxide_ui::register_methods(remote);
        #[cfg(feature = "animation")]
        let remote = oxide_animation::register_methods(remote);
        #[cfg(feature = "tarsia")]
        let remote = tarsia::register(remote);
        #[cfg(feature = "terrain")]
        let remote = oxide_terrain::register_methods(remote);
        #[cfg(feature = "water")]
        let remote = oxide_water::register_methods(remote);
        #[cfg(feature = "live")]
        let remote = oxide_live::register_methods(remote);
        let quiet = if server { server::QUIET } else { "" };
        let plugins = DefaultPlugins
            .build()
            .set(LogPlugin {
                custom_layer: diagnostics::file_layer,
                // A gamepad without a mapping is not a problem of the project.
                filter: format!("{},gilrs=error{quiet}", bevy::log::DEFAULT_FILTER),
                ..default()
            })
            .set(WindowPlugin {
                primary_window: (!server).then(|| Window {
                    // Several players of Play, each with a window: whose is this one.
                    title: if launch.player == 0 { name.clone() } else { format!("{name} - Player {}", launch.player) },
                    // Inside the editor the window is born hidden and borderless:
                    // it becomes visible only after attaching to the viewport.
                    decorations: !hosted,
                    visible: !hosted,
                    ..default()
                }),
                exit_condition: if server { bevy::window::ExitCondition::DontExit } else { bevy::window::ExitCondition::OnAllClosed },
                ..default()
            })
            // Textures without a sampler of their own, and those of the models.
            .set(bevy::image::ImagePlugin { default_sampler: texture_filtering::sampler() })
            .set(bevy::gltf::GltfPlugin { default_sampler: texture_filtering::sampler(), ..default() })
            .add(texture_filtering::TextureFilteringPlugin)
            .add(remote)
            .add(OxideCorePlugin)
            .add(threads::ThreadsPlugin)
            .add(cvars::CvarGluePlugin)
            .add(diagnostics::DebugPanicPlugin)
            .add(HotRestartPlugin)
            .add(scene::StartLevelPlugin { hosted })
            .add(shader_screen::ShaderScreenPlugin { alone: !hosted && !server, title: self.title.clone(), name: name.clone() })
            .add(profiler::ProfilerPlugin { hosted })
            .add(console_commands::ConsoleCommandsPlugin { hosted })
            .add(game_window::GameWindowPlugin { hosted });
        #[cfg(windows)]
        let plugins = if hosted || server { plugins } else { plugins.add(window_icon::WindowIconPlugin) };
        #[cfg(feature = "physics")]
        let plugins = plugins
            .set(bevy::app::TaskPoolPlugin { task_pool_options: oxide_physics::task_pool_options() })
            .add(oxide_physics::OxidePhysicsPlugin);
        #[cfg(feature = "render")]
        let plugins = plugins.add(render::RenderGluePlugin);
        #[cfg(feature = "render")]
        let plugins = match without_features(|name| std::env::var_os(name).is_some_and(|v| v != "0")) {
            Some(features) => plugins.set(bevy::render::RenderPlugin {
                render_creation: bevy::render::settings::WgpuSettings { disabled_features: Some(features), ..default() }.into(),
                ..default()
            }),
            None => plugins,
        };
        let plugins = if server {
            use bevy::render::settings::WgpuSettings;
            plugins
                .set(bevy::render::RenderPlugin { render_creation: WgpuSettings { backends: None, ..default() }.into(), ..default() })
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<bevy::gilrs::GilrsPlugin>()
                .add(bevy::app::ScheduleRunnerPlugin::run_loop(SERVER_FRAME))
                .add(server::ServerPlugin)
        } else {
            plugins
        };
        #[cfg(feature = "gameplay")]
        let plugins = plugins.add(oxide_gameplay::OxideGameplayPlugin).add(GameplayPathsPlugin { title: title.clone() });
        #[cfg(feature = "net")]
        let plugins = plugins.add(net::NetGluePlugin { launch, title });
        // Oxide's audio takes the place of Bevy's: two outputs on the
        // sound card and two loaders for the same files are not needed.
        #[cfg(feature = "audio")]
        let plugins = plugins
            .disable::<bevy::audio::AudioPlugin>()
            .add(oxide_audio::OxideAudioPlugin { silent: server })
            .add(AudioContentPlugin);
        #[cfg(feature = "ui")]
        let plugins = plugins.add(oxide_ui::OxideUiPlugin).add(ui_glue::UiGluePlugin { title: name });
        #[cfg(feature = "animation")]
        let plugins = plugins.add(oxide_animation::OxideAnimationPlugin).add(AnimationGluePlugin);
        #[cfg(feature = "tarsia")]
        let plugins = plugins.add(tarsia::TarsiaGluePlugin);
        #[cfg(feature = "terrain")]
        let plugins = plugins.add(oxide_terrain::OxideTerrainPlugin).add(TerrainGluePlugin);
        #[cfg(feature = "water")]
        let plugins = plugins.add(oxide_water::OxideWaterPlugin).add(WaterGluePlugin);
        #[cfg(feature = "live")]
        let plugins = plugins.add(oxide_live::OxideLivePlugin).add(LiveGluePlugin);
        // The project's assets, if the project is given (the editor sets
        // OXIDE_PROJECT; the shipped game has its own `.oxpak`). A game
        // can replace it with `assets::use_project_assets`.
        match assets::ProjectAssetsPlugin::from_explicit_env() {
            Some(Ok(plugin)) => plugins.add_before::<AssetPlugin>(plugin),
            Some(Err(err)) => {
                eprintln!("project assets unavailable: {err:#}");
                plugins
            }
            None => plugins,
        }
    }
}

/// Per-user folders of the gameplay framework: saves and bindings sit
/// next to the logs, in `%LOCALAPPDATA%\<title>\`.
#[cfg(feature = "gameplay")]
struct GameplayPathsPlugin {
    title: String,
}

#[cfg(feature = "gameplay")]
impl Plugin for GameplayPathsPlugin {
    fn build(&self, app: &mut App) {
        let base = diagnostics::user_data_dir(&self.title);
        app.world_mut().get_resource_or_init::<oxide_gameplay::save::SaveSettings>().directory = base.join("saves");
        if !app.world().contains_resource::<oxide_gameplay::input::BindingsFile>() {
            app.insert_resource(oxide_gameplay::input::BindingsFile(base.join("input.ron")));
        }
    }
}

/// The project's Content for audio: where to save the mixer and which files there are.
#[cfg(feature = "audio")]
struct AudioContentPlugin;

#[cfg(feature = "audio")]
impl Plugin for AudioContentPlugin {
    fn build(&self, _app: &mut App) {}

    fn finish(&self, app: &mut App) {
        let Some(assets) = app.world().get_resource::<assets::ProjectAssets>().cloned() else { return };
        let content_dir = assets.content_dir().map(std::path::Path::to_path_buf);
        let exists = std::sync::Arc::new(move |logical: &str| assets.contains(logical));
        app.insert_resource(oxide_audio::AudioContent { content_dir, exists: Some(exists) });
    }
}

/// Animation with the rest of the runtime: where to write the `.oxanim`, the sounds
/// of clip events, the preview camera outside the scene's rendering
/// settings.
#[cfg(feature = "animation")]
struct AnimationGluePlugin;

#[cfg(feature = "animation")]
impl Plugin for AnimationGluePlugin {
    fn build(&self, app: &mut App) {
        #[cfg(feature = "audio")]
        app.add_systems(PostUpdate, notify_sounds.after(oxide_animation::AnimationControlSystems::Post));
        #[cfg(feature = "render")]
        app.add_observer(preview_camera_internal);
    }

    fn finish(&self, app: &mut App) {
        let content_dir = app.world().get_resource::<assets::ProjectAssets>().and_then(|a| a.content_dir().map(std::path::Path::to_path_buf));
        app.insert_resource(oxide_animation::AnimationContent { content_dir });
    }
}

/// The project's Content for the terrain: where it is saved and what the meshes are called.
#[cfg(feature = "terrain")]
struct TerrainGluePlugin;

#[cfg(feature = "terrain")]
impl Plugin for TerrainGluePlugin {
    fn build(&self, app: &mut App) {
        procedural::plugin(app);
    }

    fn finish(&self, app: &mut App) {
        let Some(assets) = app.world().get_resource::<assets::ProjectAssets>().cloned() else { return };
        if let Some(content) = assets.content_dir() {
            app.insert_resource(oxide_terrain::TerrainContent(content.to_path_buf()));
        }
        app.insert_resource(oxide_terrain::foliage::AssetPaths(std::sync::Arc::new(move |path| assets.versioned(path))));
    }
}

/// The project's Content for the water: where baked Flow states are.
#[cfg(feature = "water")]
struct WaterGluePlugin;

#[cfg(feature = "water")]
impl Plugin for WaterGluePlugin {
    fn build(&self, _app: &mut App) {}

    fn finish(&self, app: &mut App) {
        let Some(assets) = app.world().get_resource::<assets::ProjectAssets>().cloned() else { return };
        if let Some(content) = assets.content_dir() {
            app.insert_resource(oxide_water::WaterContent(content.to_path_buf()));
        }
    }
}

/// The Content of the project for the Live module: where MIDI learn and the
/// GUIDs of the destinations are saved.
#[cfg(feature = "live")]
struct LiveGluePlugin;

#[cfg(feature = "live")]
impl Plugin for LiveGluePlugin {
    fn build(&self, _app: &mut App) {}

    fn finish(&self, app: &mut App) {
        let content = app.world().get_resource::<assets::ProjectAssets>().and_then(|a| a.content_dir().map(std::path::Path::to_path_buf));
        oxide_live::set_content_dir(app.world_mut(), content);
    }
}

/// Clip events with a sound play it where the character is.
#[cfg(all(feature = "animation", feature = "audio"))]
fn notify_sounds(
    mut notifies: MessageReader<oxide_animation::AnimNotify>,
    mut sounds: MessageWriter<oxide_audio::PlaySound>,
    server: Res<AssetServer>,
) {
    for notify in notifies.read() {
        if notify.sound.is_empty() {
            continue;
        }
        let clip = server.load::<oxide_audio::AudioClip>(notify.sound.clone());
        sounds.write(oxide_audio::PlaySound::new(clip, "SFX").at(notify.position));
    }
}

/// The Asset Editor preview camera does not take the scene's sky, fog, GI and
/// post-processing.
#[cfg(all(feature = "animation", feature = "render"))]
fn preview_camera_internal(added: On<Add<oxide_animation::AnimPreviewCamera>>, mut commands: Commands) {
    commands.entity(added.entity).insert(oxide_render::settings::RenderInternal);
}

/// The engine's types and systems that do not depend on the editor.
pub struct OxideCorePlugin;

impl Plugin for OxideCorePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((numbers::plugin, mosaic::plugin, change_mesh::plugin, primitives::plugin, instances::plugin, actors::plugin, folders::plugin, level::plugin));
        #[cfg(feature = "physics")]
        app.add_plugins(collision::plugin);
        #[cfg(feature = "render")]
        app.add_plugins(lods::plugin);
        // Alt + gizmo drag in the editor copies through the scene format.
        app.insert_resource(oxide_remote::editor::DuplicateHook(editing::duplicate));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Component, Reflect, Default, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct Spin(f32);

    fn world() -> World {
        let mut app = App::new();
        app.add_plugins(TransformPlugin);
        app.register_type::<Spin>()
            .register_type::<Shape>()
            .register_type::<BaseColor>()
            .register_type::<Name>()
            .register_type::<EditorOnly>()
            .register_type::<Target>();
        numbers::plugin(&mut app);
        std::mem::take(app.world_mut())
    }

    /// Each person has a window of their own.
    #[test]
    fn the_shape_of_the_window_is_not_saved() {
        let text = |aspect_ratio: f32, side: f32| {
            let mut world = world();
            world.resource::<AppTypeRegistry>().write().register::<Projection>();
            let seen = PerspectiveProjection { fov: 0.8, aspect_ratio, ..default() };
            let flat = OrthographicProjection { area: Rect::new(-side, -1.0, side, 1.0), scale: 2.5, ..OrthographicProjection::default_3d() };
            world.spawn((numbers::LevelObject(1), Transform::default(), Projection::Perspective(seen)));
            world.spawn((numbers::LevelObject(2), Transform::default(), Projection::Orthographic(flat)));
            scene::serialize(&mut world).unwrap().0
        };
        let one = text(2.1, 3.0);
        assert_eq!(one, text(1.3, 5.0));
        assert!(one.contains("fov: 0.8") && one.contains("scale: 2.5"), "{one}");
    }

    #[test]
    fn scene_round_trip_keeps_entities_hierarchy_and_values() {
        let mut source = world();
        let parent = source
            .spawn((
                Name::new("Cube"),
                Transform::from_xyz(1.0, 2.0, 3.0),
                Shape::Cuboid { size: Vec3::splat(2.0) },
                BaseColor(Color::srgb(1.0, 0.5, 0.0)),
                Spin(0.8),
            ))
            .id();
        source.spawn((Name::new("Child"), Transform::from_xyz(0.0, 1.0, 0.0), ChildOf(parent)));
        source.spawn((Name::new("Editor Camera"), Transform::default(), EditorOnly));

        let (text, saved) = scene::serialize(&mut source).unwrap();
        assert_eq!(saved.entities, 2, "the editor camera must not be saved");

        let mut target = world();
        scene::spawn_from_text(&mut target, &text).unwrap();

        let mut query = target.query::<(&Name, &Transform, Option<&Spin>, Option<&ChildOf>)>();
        let mut rows: Vec<_> = query
            .iter(&target)
            .map(|(name, transform, spin, child_of)| {
                (name.as_str().to_owned(), transform.translation, spin.map(|s| s.0), child_of.is_some())
            })
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            rows,
            vec![
                ("Child".to_owned(), Vec3::new(0.0, 1.0, 0.0), None, true),
                ("Cube".to_owned(), Vec3::new(1.0, 2.0, 3.0), Some(0.8), false),
            ]
        );
        // The parent's side too: without it, the propagation of transforms
        // and visibility does not reach the children.
        let (cube, children) = target.query::<(&Name, &Children)>().single(&target).unwrap();
        assert_eq!(cube.as_str(), "Cube");
        assert_eq!(children.len(), 1);
        let shape = target.query::<&Shape>().single(&target).unwrap();
        assert_eq!(*shape, Shape::Cuboid { size: Vec3::splat(2.0) });
    }

    #[derive(Component, Reflect, Default, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct Target {
        #[entities]
        entity: Option<Entity>,
    }

    fn named(world: &mut World, name: &str) -> Entity {
        world.query::<(Entity, &Name)>().iter(world).find(|(_, n)| n.as_str() == name).unwrap_or_else(|| panic!("no {name}")).0
    }

    /// The same level saved from another process, where the entities are others, is the same
    /// file.
    #[test]
    fn a_level_does_not_change_with_who_saves_it() {
        let mut first = world();
        let house = first.spawn((Name::new("House"), Transform::default())).id();
        let door = first.spawn((Name::new("Door"), Transform::default(), ChildOf(house))).id();
        first.spawn((Name::new("Bell"), Transform::default(), Target { entity: Some(door) }));
        let (text, _) = scene::serialize(&mut first).unwrap();
        assert!(!text.contains("Children") && !text.contains("LevelObject"), "{text}");
        assert_eq!(scene::serialize(&mut first).unwrap().0, text);

        let mut second = world();
        // The entities of this one start from elsewhere.
        for _ in 0..37 {
            second.spawn_empty();
        }
        scene::replace_scene(&mut second, &text, "levels/town.scn.ron").unwrap();
        assert_eq!(scene::serialize(&mut second).unwrap().0, text);
        let (bell, door) = (named(&mut second, "Bell"), named(&mut second, "Door"));
        assert_eq!(second.get::<Target>(bell).unwrap().entity, Some(door), "references find their object");
        assert_eq!(second.get::<ChildOf>(door).map(ChildOf::parent), Some(named(&mut second, "House")));

        // What is added comes besides what there was.
        let house = named(&mut second, "House");
        second.spawn((Name::new("Window"), Transform::default(), ChildOf(house)));
        let (more, _) = scene::serialize(&mut second).unwrap();
        let mut rest = more.lines();
        assert!(text.lines().all(|line| rest.any(|other| other == line)), "only lines more: {more}");
    }

    /// Undo of a deletion gives back the object, a paste makes another.
    #[test]
    fn what_comes_back_is_the_same_object_and_a_copy_is_not() {
        let mut world = world();
        let lamp = world.spawn((Name::new("Lamp"), Transform::default())).id();
        scene::serialize(&mut world).unwrap();
        let number = world.get::<numbers::LevelObject>(lamp).unwrap().0;
        let (copied, _) = scene::write_entities(&mut world, vec![lamp], &Default::default(), scene::Keys::Objects).unwrap();
        let copy = scene::spawn_from_text(&mut world, &copied).unwrap()[&lamp];
        assert!(world.get::<numbers::LevelObject>(copy).is_none());
        world.despawn(lamp);
        let back = scene::spawn_from_text(&mut world, &copied).unwrap()[&lamp];
        assert_eq!(world.get::<numbers::LevelObject>(back).unwrap().0, number);
        scene::serialize(&mut world).unwrap();
        assert_ne!(world.get::<numbers::LevelObject>(copy).unwrap().0, number);
    }
}
