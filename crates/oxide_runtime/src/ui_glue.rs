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
) {
    // In the editor, outside Play, quality is the scene's (Render
    // Settings panel): the player's settings do not touch it.
    if editor.is_some_and(|e| !e.playing) {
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
