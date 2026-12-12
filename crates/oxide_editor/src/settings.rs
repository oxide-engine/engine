//! Preferenze dell'editor (Edit › Editor Preferences): dimensione del font,
//! lingua, antialiasing del testo. Salvate in
//! `%APPDATA%\OxideEngine\editor_settings.json` (o in `OXIDE_EDITOR_CONFIG_DIR`).

use crate::i18n;
use gpui::{App, Global, TextRenderingMode, px};
use gpui_component::Theme;
use oxide_protocol::editing::{CameraSpeed, ViewQuality};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MIN_FONT_SIZE: f32 = 11.;
pub const MAX_FONT_SIZE: f32 = 18.;
pub const DEFAULT_FONT_SIZE: f32 = 14.;

/// Il font dell'interfaccia quando non si è ancora letta la preferenza.
pub const UI_FONT: &str = "Lato";
/// Il font dei log.
pub const MONO_FONT: &str = "Consolas";
/// Il font del marchio (la scritta "OxideEngine"), incorporato: la splash lo
/// usa per versione e stato.
pub const BRAND_FONT: &str = "Lato";

/// Il font dell'interfaccia, fra quelli incorporati.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum UiFont {
    /// Il font del marchio: più morbido, titoli in semigrassetto.
    #[default]
    Lato,
    /// Quello di Unreal.
    Roboto,
}

impl UiFont {
    pub const ALL: [UiFont; 2] = [Self::Lato, Self::Roboto];

    pub fn family(self) -> &'static str {
        match self {
            Self::Lato => "Lato",
            Self::Roboto => "Roboto",
        }
    }
}

/// Il font dell'interfaccia scelto nelle Preferenze.
pub fn ui_font(cx: &App) -> &'static str {
    Settings::global(cx).ui_font.family()
}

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
    pub ui_font: UiFont,
    pub language: String,
    pub text_antialiasing: TextAntialiasing,
    /// Altezza del cassetto dell'Output Log, come frazione della finestra.
    pub output_drawer_height: f32,
    /// Scorciatoie personalizzate: id del comando → tasti (`ctrl-shift-d`).
    /// Una stringa vuota toglie la scorciatoia; un comando assente usa la
    /// predefinita.
    pub keybindings: std::collections::BTreeMap<String, String>,
    /// Progetti aperti di recente, il più recente per primo (Project Browser).
    pub recent_projects: Vec<RecentProject>,
    /// Il Content Browser e Import Settings sono già stati aggiunti a un
    /// layout salvato prima che esistessero: se l'utente li chiude, restano chiusi.
    pub content_panels_added: bool,
    /// Render Settings e Lights già aggiunti a un layout salvato prima che
    /// esistessero (come `content_panels_added`).
    pub render_panels_added: bool,
    /// Audio Mixer già aggiunto a un layout salvato prima che esistesse.
    pub audio_panel_added: bool,
    /// Particles già aggiunto a un layout salvato prima che esistesse.
    pub particles_panel_added: bool,
    /// Animation già aggiunto a un layout salvato prima che esistesse.
    pub animation_panel_added: bool,
    /// La splash all'avvio. `--nosplash` la salta per un solo avvio.
    pub show_splash: bool,
    /// Look for a new version when the editor opens and then every hour.
    pub check_updates: bool,
    /// Il layout del dock dei documenti degli asset, per tipo (`texture`,
    /// `gltf`…), come lo salva `gpui-component`.
    pub document_layouts: std::collections::BTreeMap<String, serde_json::Value>,
    /// Come compilare il gioco (Debug / Development / Release); un progetto
    /// può fissarla con `[game] profile` nel file di progetto.
    pub game_build: oxide_project::BuildConfiguration,
    /// Nei materiali ogni nodo mostra la sua anteprima (Node Preview).
    pub material_node_previews: bool,
    /// Compila il gioco con Tracy (`oxide_runtime/tracy`, cioè `trace_tracy`
    /// di Bevy) per collegargli il profiler Tracy.
    pub game_tracy: bool,
    /// Velocità della camera del viewport, in metri al secondo.
    pub camera_speed: f32,
    /// La larghezza della colonna dei nomi nelle proprietà (Details,
    /// materiali, effetti…), in pixel: si trascina dal divisorio.
    pub property_label_width: f32,
    /// Come si disegna il viewport: antialiasing, qualità e risoluzione.
    pub view_quality: ViewQuality,
    /// Le schede di un riquadro vanno a capo su più righe invece di
    /// restringersi sulla stessa riga.
    pub wrap_tabs: bool,
    /// The side of the Content Browser's thumbnails, in pixels; 0 shows a
    /// list instead of tiles. One of `content_browser::THUMBNAIL_SIZES`.
    pub content_thumbnail_size: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RecentProject {
    /// La cartella che contiene il file `.oxideprj`.
    pub path: PathBuf,
    pub name: String,
    /// Secondi dall'epoca Unix.
    pub opened: u64,
}

/// Quanti progetti recenti si ricordano.
pub const MAX_RECENT: usize = 12;

impl Settings {
    /// Solo ciò che si sceglie nelle Preferenze torna com'era: progetti
    /// recenti e disposizioni dei pannelli restano.
    pub fn reset_preferences(&mut self) {
        let default = Settings::default();
        self.font_size = default.font_size;
        self.ui_font = default.ui_font;
        self.language = default.language;
        self.text_antialiasing = default.text_antialiasing;
        self.keybindings = default.keybindings;
        self.show_splash = default.show_splash;
        self.check_updates = default.check_updates;
        self.game_build = default.game_build;
        self.game_tracy = default.game_tracy;
        self.wrap_tabs = default.wrap_tabs;
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_FONT_SIZE,
            ui_font: UiFont::default(),
            language: i18n::DEFAULT_LANGUAGE.to_owned(),
            text_antialiasing: TextAntialiasing::default(),
            output_drawer_height: crate::workspace::drawer::DEFAULT_FRACTION,
            keybindings: Default::default(),
            recent_projects: Vec::new(),
            content_panels_added: false,
            render_panels_added: false,
            audio_panel_added: false,
            particles_panel_added: false,
            animation_panel_added: false,
            show_splash: true,
            check_updates: true,
            document_layouts: Default::default(),
            game_build: oxide_project::BuildConfiguration::default(),
            material_node_previews: false,
            game_tracy: false,
            camera_speed: CameraSpeed::DEFAULT,
            property_label_width: crate::ui::DEFAULT_LABEL_WIDTH,
            view_quality: ViewQuality::default(),
            wrap_tabs: false,
            content_thumbnail_size: crate::panels::content_browser::DEFAULT_THUMBNAIL_SIZE,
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
        self.camera_speed = CameraSpeed::clamp(self.camera_speed);
        self.property_label_width = crate::ui::clamp_label_width(self.property_label_width);
        self.view_quality = self.view_quality.sanitized();
        self.content_thumbnail_size = crate::panels::content_browser::snap_thumbnail_size(self.content_thumbnail_size);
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

/// Variabile d'ambiente con una cartella al posto di `%APPDATA%\OxideEngine`
/// per preferenze e layout: un editor di prova (o un agente) non tocca quelli
/// dell'utente.
pub const ENV_CONFIG_DIR: &str = "OXIDE_EDITOR_CONFIG_DIR";

/// La cartella di preferenze e layout.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(ENV_CONFIG_DIR) {
        return Some(PathBuf::from(dir));
    }
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("OxideEngine"))
}

fn settings_path() -> Option<PathBuf> {
    Some(config_dir()?.join("editor_settings.json"))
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
        eprintln!("cannot save the preferences: {err}");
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
        include_bytes!("../assets/fonts/Lato-Semibold.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Lato-Bold.ttf").as_slice().into(),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("cannot load the embedded fonts: {err}");
    }
    let settings = read();
    apply(&settings, cx);
    cx.set_global(GlobalSettings(settings));
}

fn apply(settings: &Settings, cx: &mut App) {
    crate::ui::set_label_width(settings.property_label_width);
    i18n::set_language(&settings.language);
    cx.set_text_rendering_mode(settings.text_antialiasing.mode());
    let theme = Theme::global_mut(cx);
    theme.font_family = settings.ui_font.family().into();
    theme.mono_font_family = MONO_FONT.into();
    theme.font_size = px(settings.font_size);
}

/// Mette il progetto in cima ai recenti.
pub fn remember_project(root: &std::path::Path, name: &str, cx: &mut App) {
    let opened = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
    update(cx, |settings| push_recent(&mut settings.recent_projects, RecentProject { path: root, name: name.to_owned(), opened }));
}

fn push_recent(list: &mut Vec<RecentProject>, project: RecentProject) {
    let same = |a: &std::path::Path, b: &std::path::Path| a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase();
    list.retain(|existing| !same(&existing.path, &project.path));
    list.insert(0, project);
    list.truncate(MAX_RECENT);
}

/// Toglie un progetto dai recenti (per esempio una cartella che non esiste più).
pub fn forget_project(path: &std::path::Path, cx: &mut App) {
    update(cx, |settings| settings.recent_projects.retain(|existing| existing.path != path));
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
    fn recent_projects_move_to_the_top_without_duplicates() {
        let project = |path: &str, opened| RecentProject { path: PathBuf::from(path), name: path.into(), opened };
        let mut list = Vec::new();
        push_recent(&mut list, project("C:/A", 1));
        push_recent(&mut list, project("C:/B", 2));
        push_recent(&mut list, project("c:/a", 3));
        assert_eq!(list.iter().map(|p| p.opened).collect::<Vec<_>>(), [3, 2]);
        for i in 0..20 {
            push_recent(&mut list, project(&format!("C:/P{i}"), 10 + i));
        }
        assert_eq!(list.len(), MAX_RECENT);
    }

    #[test]
    fn default_size_keeps_the_default_rem() {
        assert_eq!(Settings::default().rem_size(), 16.);
    }
}
