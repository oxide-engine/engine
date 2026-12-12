//! Il runtime di Oxide: ciò che un gioco importa.
//!
//! ```no_run
//! use bevy::prelude::*;
//! use oxide_runtime::OxidePlugins;
//!
//! App::new().add_plugins(OxidePlugins::new("Il mio gioco")).run();
//! ```

pub mod assets;
pub mod console_commands;
pub mod cvars;
pub mod diagnostics;
pub mod editing;
pub mod folders;
pub mod hot_restart;
pub mod instances;
pub mod level;
pub mod used_assets;
pub mod play;
mod recover;
pub mod primitives;
pub mod profiler;
#[cfg(feature = "render")]
pub mod material;
#[cfg(feature = "render")]
pub mod render;
#[cfg(feature = "render")]
mod editor_quality;
#[cfg(feature = "render")]
pub mod model_preview;
#[cfg(feature = "render")]
pub mod splat;
#[cfg(feature = "render")]
pub mod studio;
#[cfg(feature = "render")]
pub mod thumbnails;
pub mod scene;
#[cfg(feature = "tarsia")]
pub mod tarsia;

use bevy::app::PluginGroupBuilder;
use bevy::log::LogPlugin;
use bevy::prelude::*;
use oxide_protocol::LaunchArgs;
use oxide_remote::OxideRemotePlugin;

pub use oxide_remote::EditorOnly;
/// Editor state seen by the game (selection, Play-In-Editor): `playing` is
/// true during Play; outside the editor the resource does not exist.
pub use oxide_remote::editor::EditorState;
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
#[cfg(feature = "live")]
pub use oxide_live as live;

/// I plugin di Bevy più quelli dell'engine. Lo stesso eseguibile gira sia da
/// solo sia dentro l'editor: la differenza la fanno gli argomenti di avvio.
pub struct OxidePlugins {
    title: String,
}

impl OxidePlugins {
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into() }
    }
}

impl PluginGroup for OxidePlugins {
    fn build(self) -> PluginGroupBuilder {
        let launch = LaunchArgs::from_env();
        #[cfg(feature = "gameplay")]
        let title = self.title.clone();
        #[cfg(feature = "ui")]
        let ui_title = self.title.clone();
        let hosted = launch.parent_hwnd.is_some();
        // Prima di LogPlugin: il layer del file deve trovare il file già aperto.
        diagnostics::init(&self.title, hosted);
        let remote = used_assets::register(recover::register(play::register(instances::register(editing::register(scene::register(OxideRemotePlugin::new(launch)))))));
        let remote = level::register(remote);
        let remote = profiler::register(remote);
        let remote = cvars::register(remote);
        let remote = console_commands::register(remote);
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
        #[cfg(feature = "live")]
        let remote = oxide_live::register_methods(remote);
        let plugins = DefaultPlugins
            .build()
            .set(LogPlugin {
                custom_layer: diagnostics::file_layer,
                // Un gamepad senza mappatura non è un problema del progetto.
                filter: format!("{},gilrs=error", bevy::log::DEFAULT_FILTER),
                ..default()
            })
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: self.title,
                    // Dentro l'editor la finestra nasce nascosta e senza bordi:
                    // diventa visibile solo dopo l'aggancio al viewport.
                    decorations: !hosted,
                    visible: !hosted,
                    ..default()
                }),
                ..default()
            })
            .add(remote)
            .add(OxideCorePlugin)
            .add(cvars::CvarGluePlugin)
            .add(diagnostics::DebugPanicPlugin)
            .add(HotRestartPlugin)
            .add(scene::StartLevelPlugin { hosted })
            .add(profiler::ProfilerPlugin { hosted })
            .add(console_commands::ConsoleCommandsPlugin { hosted });
        #[cfg(feature = "physics")]
        let plugins = plugins
            .set(bevy::app::TaskPoolPlugin { task_pool_options: oxide_physics::task_pool_options() })
            .add(oxide_physics::OxidePhysicsPlugin);
        #[cfg(feature = "render")]
        let plugins = plugins.add(render::RenderGluePlugin);
        // `OXIDE_DISABLE_RAY_QUERY=1`: il device nasce senza ray query, come su
        // una GPU senza ray tracing (per provare Patina con le sole distance field).
        #[cfg(feature = "render")]
        let plugins = if std::env::var_os("OXIDE_DISABLE_RAY_QUERY").is_some_and(|v| v != "0") {
            use bevy::render::settings::{WgpuFeatures, WgpuSettings};
            plugins.set(bevy::render::RenderPlugin {
                render_creation: WgpuSettings { disabled_features: Some(WgpuFeatures::EXPERIMENTAL_RAY_QUERY), ..default() }.into(),
                ..default()
            })
        } else {
            plugins
        };
        #[cfg(feature = "gameplay")]
        let plugins = plugins.add(oxide_gameplay::OxideGameplayPlugin).add(GameplayPathsPlugin { title });
        // L'audio di Oxide prende il posto di quello di Bevy: due uscite sulla
        // scheda audio e due loader per gli stessi file non servono.
        #[cfg(feature = "audio")]
        let plugins = plugins
            .disable::<bevy::audio::AudioPlugin>()
            .add(oxide_audio::OxideAudioPlugin::default())
            .add(AudioContentPlugin);
        #[cfg(feature = "ui")]
        let plugins = plugins.add(oxide_ui::OxideUiPlugin).add(ui_glue::UiGluePlugin { title: ui_title });
        #[cfg(feature = "animation")]
        let plugins = plugins.add(oxide_animation::OxideAnimationPlugin).add(AnimationGluePlugin);
        #[cfg(feature = "tarsia")]
        let plugins = plugins.add(tarsia::TarsiaGluePlugin);
        #[cfg(feature = "terrain")]
        let plugins = plugins.add(oxide_terrain::OxideTerrainPlugin).add(TerrainGluePlugin);
        #[cfg(feature = "live")]
        let plugins = plugins.add(oxide_live::OxideLivePlugin).add(LiveGluePlugin);
        // Gli asset del progetto, se il progetto è indicato (l'editor imposta
        // OXIDE_PROJECT; il gioco distribuito ha il suo `.oxpak`). Un gioco
        // può sostituirlo con `assets::use_project_assets`.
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

/// Cartelle per utente del gameplay framework: salvataggi e binding stanno
/// accanto ai log, in `%LOCALAPPDATA%\<titolo>\`.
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

/// Il Content del progetto per l'audio: dove salvare il mixer e quali file ci sono.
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

/// L'animazione con il resto del runtime: dove scrivere i `.oxanim`, suoni
/// degli eventi delle clip, camera dell'anteprima fuori dalle impostazioni di
/// rendering della scena.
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

/// Il Content del progetto per il terreno: dove si salva e come si chiamano le mesh.
#[cfg(feature = "terrain")]
struct TerrainGluePlugin;

#[cfg(feature = "terrain")]
impl Plugin for TerrainGluePlugin {
    fn build(&self, _app: &mut App) {}

    fn finish(&self, app: &mut App) {
        let Some(assets) = app.world().get_resource::<assets::ProjectAssets>().cloned() else { return };
        if let Some(content) = assets.content_dir() {
            app.insert_resource(oxide_terrain::TerrainContent(content.to_path_buf()));
        }
        app.insert_resource(oxide_terrain::foliage::AssetPaths(std::sync::Arc::new(move |path| assets.versioned(path))));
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

/// Gli eventi delle clip con un suono lo suonano dove sta il personaggio.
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

/// La camera dell'anteprima dell'Asset Editor non prende cielo, nebbia, GI e
/// post-processing della scena.
#[cfg(all(feature = "animation", feature = "render"))]
fn preview_camera_internal(added: On<Add<oxide_animation::AnimPreviewCamera>>, mut commands: Commands) {
    commands.entity(added.entity).insert(oxide_render::settings::RenderInternal);
}

/// I tipi e i sistemi dell'engine che non dipendono dall'editor.
pub struct OxideCorePlugin;

impl Plugin for OxideCorePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((primitives::plugin, instances::plugin, folders::plugin, level::plugin));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::entity::EntityHashMap;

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
            .register_type::<EditorOnly>();
        std::mem::take(app.world_mut())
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
        assert_eq!(saved.entities, 2, "la camera dell'editor non va salvata");

        let mut target = world();
        let scene = scene::deserialize(&target, &text).unwrap();
        scene.write_to_world(&mut target, &mut EntityHashMap::default()).unwrap();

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
        // Anche il lato del genitore: senza, la propagazione di trasformazioni
        // e visibilità non raggiunge i figli.
        let (cube, children) = target.query::<(&Name, &Children)>().single(&target).unwrap();
        assert_eq!(cube.as_str(), "Cube");
        assert_eq!(children.len(), 1);
        let shape = target.query::<&Shape>().single(&target).unwrap();
        assert_eq!(*shape, Shape::Cuboid { size: Vec3::splat(2.0) });
    }
}
