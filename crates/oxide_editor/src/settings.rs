//! Preferenze dell'editor (Edit › Editor Preferences): dimensione del font,
//! lingua, antialiasing del testo. Salvate in
//! `%APPDATA%\OxideEngine\editor_settings.json`.

use crate::i18n;
use gpui::{App, Global, TextRenderingMode, px};
use gpui_component::Theme;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MIN_FONT_SIZE: f32 = 11.;
pub const MAX_FONT_SIZE: f32 = 18.;
pub const DEFAULT_FONT_SIZE: f32 = 14.;

/// Il font dell'interfaccia, incorporato nell'eseguibile.
pub const UI_FONT: &str = "Roboto";
/// Il font dei log.
pub const MONO_FONT: &str = "Consolas";
/// Il font del marchio (la scritta "OxideEngine"), incorporato: la splash lo
/// usa per versione e stato.
pub const BRAND_FONT: &str = "Lato";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum TextAntialiasing {
    /// Scala di grigi: bordi morbidi, l'aspetto più vicino a quello di Unreal.
    #[default]
    Grayscale,
    /// ClearType: più nitido sui monitor LCD.
    Subpixel,
    /// Quello che sceglie Windows.
    System,
}

impl TextAntialiasing {
    pub const ALL: [TextAntialiasing; 3] = [Self::Grayscale, Self::Subpixel, Self::System];

    pub fn label(self) -> &'static str {
        match self {
            Self::Grayscale => "Grayscale",
            Self::Subpixel => "ClearType",
            Self::System => "System",
        }
    }

    fn mode(self) -> TextRenderingMode {
        match self {
            Self::Grayscale => TextRenderingMode::Grayscale,
            Self::Subpixel => TextRenderingMode::Subpixel,
            Self::System => TextRenderingMode::PlatformDefault,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Dimensione del testo normale, in pixel logici.
    pub font_size: f32,
    pub language: String,
    pub text_antialiasing: TextAntialiasing,
    /// Altezza del cassetto dell'Output Log, come frazione della finestra.
    pub output_drawer_height: f32,
    /// Scorciatoie personalizzate: id del comando → tasti (`ctrl-shift-d`).
    /// Una stringa vuota toglie la scorciatoia; un comando assente usa la
    /// predefinita.
    pub keybindings: std::collections::BTreeMap<String, String>,
    /// La splash all'avvio. `--nosplash` la salta per un solo avvio.
    pub show_splash: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_FONT_SIZE,
            language: i18n::DEFAULT_LANGUAGE.to_owned(),
            text_antialiasing: TextAntialiasing::default(),
            output_drawer_height: crate::workspace::drawer::DEFAULT_FRACTION,
            keybindings: Default::default(),
            show_splash: true,
        }
    }
}

impl Settings {
    /// Valori fuori dai limiti (file modificato a mano) riportati dentro.
    pub fn sanitized(mut self) -> Self {
        if !self.font_size.is_finite() {
            self.font_size = DEFAULT_FONT_SIZE;
        }
        self.font_size = self.font_size.round().clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        if !self.output_drawer_height.is_finite() {
            self.output_drawer_height = crate::workspace::drawer::DEFAULT_FRACTION;
        }
        // I limiti in pixel li applica il cassetto, che conosce la finestra.
        self.output_drawer_height = self.output_drawer_height.clamp(0.05, crate::workspace::drawer::MAX_FRACTION);
        self
    }

    /// La dimensione del `rem` di GPUI: il testo normale dell'editor è
    /// `text_sm` (0,875 rem), quindi è il `rem` a scalare tutto.
    pub fn rem_size(&self) -> f32 {
        self.font_size / 0.875
    }

    pub fn global(cx: &App) -> &Settings {
        &cx.global::<GlobalSettings>().0
    }
}

struct GlobalSettings(Settings);

impl Global for GlobalSettings {}

fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("OxideEngine").join("editor_settings.json"))
}

fn read() -> Settings {
    settings_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
        .unwrap_or_default()
        .sanitized()
}

fn write(settings: &Settings) {
    let Some(path) = settings_path() else { return };
    let result = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, serde_json::to_string_pretty(settings).unwrap_or_default()));
    if let Err(err) = result {
        eprintln!("salvataggio delle preferenze fallito: {err}");
    }
}

/// Registra i font incorporati, legge le preferenze e le applica.
pub fn init(cx: &mut App) {
    let fonts: Vec<std::borrow::Cow<'static, [u8]>> = vec![
        include_bytes!("../assets/fonts/Roboto-Light.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Roboto-Regular.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Roboto-Italic.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Roboto-Medium.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Roboto-Bold.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Lato-Regular.ttf").as_slice().into(),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("impossibile caricare i font incorporati: {err}");
    }
    let settings = read();
    apply(&settings, cx);
    cx.set_global(GlobalSettings(settings));
}

fn apply(settings: &Settings, cx: &mut App) {
    i18n::set_language(&settings.language);
    cx.set_text_rendering_mode(settings.text_antialiasing.mode());
    let theme = Theme::global_mut(cx);
    theme.font_family = UI_FONT.into();
    theme.mono_font_family = MONO_FONT.into();
    theme.font_size = px(settings.font_size);
}

/// Cambia le preferenze, le salva e ridisegna tutte le finestre.
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let mut settings = Settings::global(cx).clone();
    change(&mut settings);
    let settings = settings.sanitized();
    if &settings == Settings::global(cx) {
        return;
    }
    let keys_changed = settings.keybindings != Settings::global(cx).keybindings;
    apply(&settings, cx);
    write(&settings);
    cx.set_global(GlobalSettings(settings));
    if keys_changed {
        crate::actions::apply_keybindings(cx);
    }
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_size_is_clamped_and_rounded() {
        let settings = Settings { font_size: 40.4, ..Settings::default() }.sanitized();
        assert_eq!(settings.font_size, MAX_FONT_SIZE);
        let settings = Settings { font_size: f32::NAN, ..Settings::default() }.sanitized();
        assert_eq!(settings.font_size, DEFAULT_FONT_SIZE);
    }

    #[test]
    fn missing_fields_take_defaults() {
        let settings: Settings = serde_json::from_str(r#"{ "font_size": 12 }"#).unwrap();
        assert_eq!(settings.language, "en");
        assert_eq!(settings.text_antialiasing, TextAntialiasing::Grayscale);
        assert!(settings.show_splash);
    }

    #[test]
    fn default_size_keeps_the_default_rem() {
        assert_eq!(Settings::default().rem_size(), 16.);
    }
}
