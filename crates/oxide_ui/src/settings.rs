//! Le impostazioni del giocatore: lingua, video, audio.
//!
//! [`GameSettings`] è una risorsa `Reflect`: le schermate la modificano con i
//! binding (`GameSettings.audio.music`), il gioco la legge. Si salva in RON
//! in [`SettingsFile`] (`oxide_runtime` la mette in
//! `%LOCALAPPDATA%\<titolo>\settings.ron`) con l'azione `SaveSettings`, nel
//! pool di IO, e si rilegge all'avvio.
//!
//! Qui si applicano lingua, finestra (risoluzione, schermo intero, vsync) e
//! scala della UI; volumi dei bus e qualità di Patina li applica
//! `oxide_runtime`, che conosce audio e renderer.

use std::path::PathBuf;

use bevy::prelude::*;
use bevy::tasks::IoTaskPool;
use bevy::window::{MonitorSelection, PresentMode, PrimaryMonitor, PrimaryWindow, WindowMode};
use serde::{Deserialize, Serialize};

use crate::locale::Localization;

#[derive(Resource, Reflect, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[reflect(Resource, Default, Clone)]
#[serde(default)]
pub struct GameSettings {
    /// Codice della lingua (`"en"`, `"it"`).
    pub language: String,
    pub video: VideoSettings,
    pub audio: AudioSettings,
}

impl Default for GameSettings {
    fn default() -> Self {
        Self { language: "en".into(), video: VideoSettings::default(), audio: AudioSettings::default() }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[reflect(Default, Clone)]
#[serde(default)]
pub struct VideoSettings {
    /// `"1920x1080"`; vuoto: quella della finestra all'avvio.
    pub resolution: String,
    /// Schermo intero senza bordi.
    pub fullscreen: bool,
    pub vsync: bool,
    /// Qualità dell'illuminazione globale (Patina).
    pub quality: GraphicsQuality,
    /// Moltiplica la scala della UI (0,5–2).
    pub ui_scale: f32,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self { resolution: String::new(), fullscreen: false, vsync: true, quality: GraphicsQuality::High, ui_scale: 1.0 }
    }
}

/// Livelli di qualità, gli stessi di Patina.
#[derive(Reflect, Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[reflect(Default, Clone)]
pub enum GraphicsQuality {
    Low,
    Medium,
    #[default]
    High,
    Epic,
}

/// Volumi del giocatore, da 0 a 1, per bus del mixer. Si moltiplicano al
/// volume di progetto del bus (quello del `.oxmixer`), che non cambia.
#[derive(Reflect, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[reflect(Default, Clone)]
#[serde(default)]
pub struct AudioSettings {
    pub master: f32,
    pub music: f32,
    pub sfx: f32,
    pub voice: f32,
    pub ui: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self { master: 1.0, music: 0.8, sfx: 1.0, voice: 1.0, ui: 1.0 }
    }
}

impl AudioSettings {
    /// `(bus, volume)` per i bus predefiniti del mixer.
    pub fn buses(&self) -> [(&'static str, f32); 5] {
        [("Master", self.master), ("Music", self.music), ("SFX", self.sfx), ("Voice", self.voice), ("UI", self.ui)]
    }
}

/// Dove si salvano le impostazioni.
#[derive(Resource, Clone, Debug)]
pub struct SettingsFile(pub PathBuf);

/// Chiede di salvare le impostazioni (azione `SaveSettings`).
#[derive(Message, Clone, Copy, Debug)]
pub struct SaveSettingsRequest;

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<GameSettings>()
        .init_resource::<GameSettings>()
        .add_message::<SaveSettingsRequest>()
        .add_systems(PreStartup, load_settings)
        .add_systems(Update, (apply_language, apply_window, save_settings));
}

fn load_settings(file: Option<Res<SettingsFile>>, mut settings: ResMut<GameSettings>) {
    let Some(file) = file else { return };
    let Ok(text) = std::fs::read_to_string(&file.0) else { return };
    match ron::from_str::<GameSettings>(&text) {
        Ok(loaded) => {
            info!("ui: impostazioni da {}", file.0.display());
            *settings = loaded;
        }
        Err(err) => warn!("ui: {} ignorato: {err}", file.0.display()),
    }
}

fn save_settings(mut requests: MessageReader<SaveSettingsRequest>, file: Option<Res<SettingsFile>>, settings: Res<GameSettings>) {
    if requests.read().count() == 0 {
        return;
    }
    let Some(file) = file else { return };
    let path = file.0.clone();
    let text = ron::ser::to_string_pretty(&*settings, ron::ser::PrettyConfig::default()).unwrap_or_default();
    IoTaskPool::get()
        .spawn(async move {
            let result = oxide_gameplay::save::write_atomic(&path, text.as_bytes());
            match result {
                Ok(()) => info!("ui: impostazioni salvate in {}", path.display()),
                Err(err) => error!("ui: impossibile salvare {}: {err}", path.display()),
            }
        })
        .detach();
}

fn apply_language(settings: Res<GameSettings>, mut localization: ResMut<Localization>) {
    if !settings.is_changed() {
        return;
    }
    let language = if settings.language.is_empty() { "en" } else { settings.language.as_str() };
    if localization.language != language {
        localization.language = language.to_owned();
        localization.generation += 1;
        info!("ui: lingua {language}");
    }
}

/// Risoluzione, schermo intero e vsync. Dentro l'editor la finestra è il
/// viewport: si tocca solo il vsync.
fn apply_window(
    settings: Res<GameSettings>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    editor: Option<Res<oxide_remote::editor::EditorState>>,
) {
    if !settings.is_changed() {
        return;
    }
    let Ok(mut window) = windows.single_mut() else { return };
    let present = if settings.video.vsync { PresentMode::AutoVsync } else { PresentMode::AutoNoVsync };
    if window.present_mode != present {
        window.present_mode = present;
    }
    if editor.is_some() {
        return;
    }
    let mode = if settings.video.fullscreen { WindowMode::BorderlessFullscreen(MonitorSelection::Current) } else { WindowMode::Windowed };
    if window.mode != mode {
        window.mode = mode;
    }
    if let Some((w, h)) = parse_resolution(&settings.video.resolution)
        && !settings.video.fullscreen
        && (window.resolution.physical_width(), window.resolution.physical_height()) != (w, h)
    {
        window.resolution.set_physical_resolution(w, h);
    }
}

/// `"1920x1080"` → `(1920, 1080)`.
pub fn parse_resolution(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.trim().split_once(['x', 'X', '×'])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// Le risoluzioni da proporre: quelle comuni che stanno nel monitor
/// principale, più la sua.
pub fn resolutions(world: &mut World) -> Vec<(u32, u32)> {
    let mut monitors = world.query_filtered::<&bevy::window::Monitor, With<PrimaryMonitor>>();
    let native = monitors.iter(world).next().map(|m| (m.physical_width, m.physical_height));
    let common = [(1280, 720), (1366, 768), (1600, 900), (1920, 1080), (2560, 1440), (3440, 1440), (3840, 2160)];
    let mut out: Vec<(u32, u32)> = common.into_iter().filter(|(w, h)| native.is_none_or(|(nw, nh)| *w <= nw && *h <= nh)).collect();
    if let Some(native) = native
        && !out.contains(&native)
    {
        out.push(native);
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_tolerate_missing_fields() {
        let settings = GameSettings { language: "it".into(), ..default() };
        let text = ron::ser::to_string_pretty(&settings, ron::ser::PrettyConfig::default()).unwrap();
        assert_eq!(ron::from_str::<GameSettings>(&text).unwrap(), settings);
        let partial: GameSettings = ron::from_str("(language: \"it\", audio: (music: 0.25))").unwrap();
        assert_eq!(partial.audio.music, 0.25);
        assert_eq!(partial.audio.master, 1.0);
        assert!(partial.video.vsync);
        assert_eq!(parse_resolution("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_resolution("bad"), None);
    }
}
