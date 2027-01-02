//! The game UI (`oxide_ui`) connected to the rest of the runtime:
//!
//! - the UI files come from the project's Content (or from the `.oxpak`);
//! - the player's settings live in `%LOCALAPPDATA%\<title>\settings.ron`;
//! - the settings volumes go to the mixer buses (`oxide_audio`);
//! - quality goes to global illumination (Patina, `oxide_render`).

use bevy::prelude::*;
use oxide_ui::settings::{GameSettings, SettingsFile};

pub(crate) struct UiGluePlugin {
    pub title: String,
}

impl Plugin for UiGluePlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<SettingsFile>() {
            let path = crate::diagnostics::user_data_dir(&self.title).join("settings.ron");
            app.insert_resource(SettingsFile(path));
        }
        #[cfg(feature = "audio")]
        app.add_systems(Update, apply_volumes);
        #[cfg(feature = "render")]
        app.add_systems(Update, apply_quality);
    }

    fn finish(&self, app: &mut App) {
        let Some(assets) = app.world().get_resource::<crate::assets::ProjectAssets>().cloned() else { return };
        let exists_assets = assets.clone();
        let exists = std::sync::Arc::new(move |logical: &str| exists_assets.contains(logical));
        let list = std::sync::Arc::new(move |prefix: &str| assets.list(prefix));
        app.world_mut().resource_mut::<oxide_ui::UiContent>().set_project(exists, list);
    }
}

#[cfg(feature = "audio")]
fn apply_volumes(settings: Res<GameSettings>, mixer: Option<ResMut<oxide_audio::mixer::AudioMixer>>) {
    let Some(mut mixer) = mixer else { return };
    if !settings.is_changed() && !mixer.user_volumes.is_empty() {
        return;
    }
    for (bus, volume) in settings.audio.buses() {
        let volume = volume.clamp(0.0, 1.0);
        if mixer.user_volumes.get(bus) != Some(&volume) {
            mixer.user_volumes.insert(bus.to_owned(), volume);
        }
    }
}

#[cfg(feature = "render")]
fn apply_quality(
    settings: Res<GameSettings>,
    mut targets: Query<
        (Option<Mut<oxide_render::settings::RenderSettings>>, Option<Mut<oxide_render::patina::Patina>>),
        Or<(With<oxide_render::settings::RenderSettings>, With<oxide_render::patina::Patina>)>,
    >,
    editor: Option<Res<oxide_remote::editor::EditorState>>,
    mut commands: Commands,
    mut lifted: Local<bool>,
) {
    let editing = editor.is_some_and(|e| !e.playing);
    // A game starts at High, which holds global illumination back too: a player
    // who picks Ultra gets it. A quality set by hand still wins.
    let ultra = !editing && settings.video.quality == oxide_ui::GraphicsQuality::Ultra;
    if *lifted != ultra {
        *lifted = ultra;
        commands.queue(move |world: &mut World| {
            use oxide_render::scalability_groups::{ScalabilityLevel, pick_global_illumination};
            pick_global_illumination(world, ultra.then_some(ScalabilityLevel::Ultra));
        });
    }
    // In the editor, outside Play, quality is the scene's (Render
    // Settings panel): the player's settings do not touch it.
    if editing {
        return;
    }
    use oxide_render::patina::PatinaQuality;
    let quality = match settings.video.quality {
        oxide_ui::GraphicsQuality::Low => PatinaQuality::Low,
        oxide_ui::GraphicsQuality::Medium => PatinaQuality::Medium,
        oxide_ui::GraphicsQuality::High => PatinaQuality::High,
        oxide_ui::GraphicsQuality::Ultra => PatinaQuality::Ultra,
    };
    let changed = settings.is_changed();
    for (render, patina) in &mut targets {
        // Only when the settings change or a new camera/scene arrives.
        if let Some(mut render) = render
            && (changed || render.is_added())
            && render.global_illumination.quality != quality
        {
            render.global_illumination.quality = quality;
        }
        if let Some(mut patina) = patina
            && (changed || patina.is_added())
            && patina.quality != quality
        {
            patina.quality = quality;
        }
    }
}

#[cfg(all(test, feature = "render"))]
mod tests {
    use super::*;
    use bevy::ecs::system::IntoSystem;
    use oxide_cvar::CvarAppExt;
    use oxide_cvar::{CvarSource, set_cvar};
    use oxide_render::scalability_groups::{ProjectLevels, ScalabilityGroups, ScalabilityLevel, apply_groups};

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(oxide_cvar::CvarPlugin)
            .init_resource::<GameSettings>()
            .register_cvars::<ScalabilityGroups>("sg")
            .add_systems(PreUpdate, apply_groups)
            .add_systems(Update, apply_quality);
        app
    }

    /// The level of global illumination once the player has picked a quality.
    fn picks(app: &mut App, quality: oxide_ui::GraphicsQuality) -> ScalabilityLevel {
        app.world_mut().resource_mut::<GameSettings>().video.quality = quality;
        app.update();
        app.world().resource::<ScalabilityGroups>().gi
    }

    /// What the project says for every level, and for one, holds for the player's choice too.
    #[test]
    fn a_player_who_picks_ultra_does_not_go_beyond_the_project() {
        use ScalabilityLevel::*;
        use oxide_ui::GraphicsQuality as Picked;
        let mut app_ = app();
        set_cvar(app_.world_mut(), "sg.gi", "Medium", CvarSource::Project).unwrap();
        assert_eq!([Picked::High, Picked::Ultra, Picked::High].map(|quality| picks(&mut app_, quality)), [Medium; 3]);
        // Leaving Ultra gives back what the level had given, and not the default.
        let gi = |level: &str| vec![("sg.gi".to_owned(), level.to_owned())];
        let mut app_ = app();
        app_.insert_resource(ProjectLevels([vec![], vec![], gi("Medium"), vec![]]));
        assert_eq!([Picked::High, Picked::Ultra, Picked::High].map(|quality| picks(&mut app_, quality)), [Medium, Ultra, Medium]);
        let mut app_ = app();
        app_.insert_resource(ProjectLevels([vec![], vec![], vec![], gi("High")]));
        assert_eq!([Picked::Medium, Picked::Ultra].map(|quality| picks(&mut app_, quality)), [High; 2]);
        // The same where the project starts at another level.
        let mut app_ = app();
        set_cvar(app_.world_mut(), "sg.overall", "Medium", CvarSource::Project).unwrap();
        assert_eq!([Picked::High, Picked::Ultra, Picked::High].map(|quality| picks(&mut app_, quality)), [Medium, Ultra, Medium]);
    }

    #[test]
    fn a_player_who_picks_ultra_gets_it() {
        let mut app = app();
        for (picked, expected) in [
            (oxide_ui::GraphicsQuality::High, ScalabilityLevel::High),
            (oxide_ui::GraphicsQuality::Ultra, ScalabilityLevel::Ultra),
            (oxide_ui::GraphicsQuality::Medium, ScalabilityLevel::High),
        ] {
            assert_eq!(picks(&mut app, picked), expected, "{picked:?}");
        }
    }

    #[test]
    fn systems_initialize_without_conflicts() {
        IntoSystem::into_system(apply_quality).initialize(&mut World::new());
    }
}
