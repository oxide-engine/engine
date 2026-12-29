//! Editor preferences (Edit › Editor Preferences): font size,
//! language, text antialiasing. Saved in
//! `%APPDATA%\OxideEngine\editor_settings.json` (or in `OXIDE_EDITOR_CONFIG_DIR`).

use crate::i18n;
use gpui::{App, Global, TextRenderingMode, px};
use gpui_component::Theme;
use oxide_protocol::editing::{CameraSpeed, ViewQuality};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MIN_FONT_SIZE: f32 = 11.;
pub const MAX_FONT_SIZE: f32 = 18.;
pub const DEFAULT_FONT_SIZE: f32 = 14.;

/// The interface font when the preference has not been read yet.
pub const UI_FONT: &str = "Lato";
/// The log font.
pub const MONO_FONT: &str = "Consolas";
/// The brand font (the "OxideEngine" wordmark), embedded: the splash uses it
/// for version and status.
pub const BRAND_FONT: &str = "Lato";

/// The interface font, among the embedded ones.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum UiFont {
    /// The brand font: softer, semibold headings.
    #[default]
    Lato,
    /// the usual one.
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

/// The interface font chosen in the Preferences.
pub fn ui_font(cx: &App) -> &'static str {
    Settings::global(cx).ui_font.family()
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum TextAntialiasing {
    /// Grayscale: soft edges, the look closest to another engine's.
    #[default]
    Grayscale,
    /// ClearType: sharper on LCD monitors.
    Subpixel,
    /// What Windows chooses.
    System,
}

impl TextAntialiasing {
    pub const ALL: [TextAntialiasing; 3] = [Self::Grayscale, Self::Subpixel, Self::System];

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
    /// Size of the normal text, in logical pixels.
    pub font_size: f32,
    pub ui_font: UiFont,
    pub language: String,
    pub text_antialiasing: TextAntialiasing,
    /// Height of the Output Log drawer, as a fraction of the window.
    pub output_drawer_height: f32,
    /// Custom shortcuts: command id → keys (`ctrl-shift-d`).
    /// An empty string removes the shortcut; a missing command uses the
    /// default one.
    pub keybindings: std::collections::BTreeMap<String, String>,
    /// Recently opened projects, the most recent first (Project Browser).
    pub recent_projects: Vec<RecentProject>,
    /// The Content Browser and Import Settings have already been added to a
    /// layout saved before they existed: if the user closes them, they stay closed.
    pub content_panels_added: bool,
    /// Render Settings and Lights already added to a layout saved before
    /// they existed (like `content_panels_added`).
    pub render_panels_added: bool,
    /// Audio Mixer already added to a layout saved before it existed.
    pub audio_panel_added: bool,
    /// Particles already added to a layout saved before it existed.
    pub particles_panel_added: bool,
    /// Animation already added to a layout saved before it existed.
    pub animation_panel_added: bool,
    /// The splash at startup. `--nosplash` skips it for a single start.
    pub show_splash: bool,
    /// Look for a new version when the editor opens and then every hour.
    pub check_updates: bool,
    /// How many releases the changelog had when it was last shown
    /// (`changelog::count`); `None` for an editor that did not have it.
    pub changelog_seen: Option<usize>,
    /// How many logs of previous sessions each project keeps in
    /// `.oxide/logs/` (`log_files::MIN_KEPT` to `MAX_KEPT`).
    pub kept_logs: u32,
    /// The Output Log shows the time of each line.
    pub log_timestamps: bool,
    /// The dock layout of the asset documents, per type (`texture`,
    /// `gltf`…), as saved by `gpui-component`.
    pub document_layouts: std::collections::BTreeMap<String, serde_json::Value>,
    /// How to compile the game (Debug / Development / Release); a project
    /// can fix it with `[game] profile` in the project file.
    pub game_build: oxide_project::BuildConfiguration,
    /// In materials every node shows its preview (Node Preview).
    pub material_node_previews: bool,
    /// Compiles the game with Tracy (`oxide_runtime/tracy`, that is Bevy's
    /// `trace_tracy`) to connect the Tracy profiler to it.
    pub game_tracy: bool,
    /// Speed of the viewport camera, in meters per second.
    pub camera_speed: f32,
    /// The width of the names column in the properties (Details,
    /// materials, effects…), in pixels: dragged from the divider.
    pub property_label_width: f32,
    /// How the viewport is drawn: antialiasing, quality and resolution.
    pub view_quality: ViewQuality,
    /// The tabs of a pane wrap onto several rows instead of
    /// shrinking on the same row.
    pub wrap_tabs: bool,
    /// The Outliner draws the lines of its tree, from the level down.
    pub outliner_tree_lines: bool,
    /// The map of the Large World panel shows the Player Starts.
    pub map_player_starts: bool,
    /// While the Outliner scrolls, the open parents of the rows in view stay
    /// pinned under the level row.
    pub outliner_sticky_parents: bool,
    /// The side of the Content Browser's thumbnails, in pixels; 0 shows a
    /// list instead of tiles. One of `content_browser::THUMBNAIL_SIZES`.
    pub content_thumbnail_size: u32,
    /// The scale lock of Details: editing one axis of a Transform's scale
    /// scales the other two in proportion.
    pub scale_locked: bool,
    /// The last colours chosen in a colour picker, the most recent first
    /// (linear RGBA), shared by every picker.
    pub recent_colors: Vec<[f32; 4]>,
    /// The viewport snaps (grid, rotation, scale) as they were left, kept
    /// across restarts: `None` is a snap turned off.
    pub snap: oxide_protocol::editing::Snap,
    /// The step of each snap (move, rotate, scale), kept while it is off.
    pub snap_steps: [f32; 3],
    /// The axes the gizmo works along: the world's or the object's.
    pub gizmo_space: oxide_protocol::GizmoSpace,
    /// Colour and width of the selection outline in the viewport.
    pub selection_style: oxide_protocol::editing::SelectionStyle,
    /// The corner of the viewport where the statistics (Stats menu) go.
    pub stats_corner: oxide_protocol::profiler::Corner,
    /// The corner of the Unit Graph's graph; `None` under the values.
    pub stats_graph_corner: Option<oxide_protocol::profiler::Corner>,
    /// The viewport's Show menu, kept across restarts like the snaps: `grid` is
    /// on, `!grid` is off, what is not named has its default.
    pub viewport_show: Option<Vec<String>>,
}

/// How many recent colours the pickers remember.
pub const MAX_RECENT_COLORS: usize = 10;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RecentProject {
    /// The folder that contains the `.oxideprj` file.
    pub path: PathBuf,
    pub name: String,
    /// Seconds since the Unix epoch.
    pub opened: u64,
}

/// How many recent projects are remembered.
pub const MAX_RECENT: usize = 12;

impl Settings {
    /// Only what is chosen in the Preferences goes back to how it was: recent
    /// projects and panel arrangements stay.
    pub fn reset_preferences(&mut self) {
        let default = Settings::default();
        self.font_size = default.font_size;
        self.ui_font = default.ui_font;
        self.language = default.language;
        self.text_antialiasing = default.text_antialiasing;
        self.keybindings = default.keybindings;
        self.show_splash = default.show_splash;
        self.check_updates = default.check_updates;
        self.kept_logs = default.kept_logs;
        self.log_timestamps = default.log_timestamps;
        self.game_build = default.game_build;
        self.game_tracy = default.game_tracy;
        self.wrap_tabs = default.wrap_tabs;
        self.outliner_tree_lines = default.outliner_tree_lines;
        self.outliner_sticky_parents = default.outliner_sticky_parents;
        self.selection_style = default.selection_style;
        self.stats_corner = default.stats_corner;
        self.stats_graph_corner = default.stats_graph_corner;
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
            changelog_seen: None,
            kept_logs: crate::log_files::MIN_KEPT,
            log_timestamps: true,
            document_layouts: Default::default(),
            game_build: oxide_project::BuildConfiguration::default(),
            material_node_previews: false,
            game_tracy: false,
            camera_speed: CameraSpeed::DEFAULT,
            property_label_width: crate::ui::DEFAULT_LABEL_WIDTH,
            view_quality: ViewQuality::default(),
            wrap_tabs: false,
            outliner_tree_lines: true,
            map_player_starts: true,
            outliner_sticky_parents: true,
            content_thumbnail_size: crate::panels::content_browser::DEFAULT_THUMBNAIL_SIZE,
            scale_locked: false,
            recent_colors: Vec::new(),
            snap: oxide_protocol::editing::Snap::default(),
            gizmo_space: oxide_protocol::GizmoSpace::World,
            snap_steps: crate::session::SnapKind::ALL.map(crate::session::SnapKind::default_step),
            selection_style: oxide_protocol::editing::SelectionStyle::default(),
            stats_corner: Default::default(),
            stats_graph_corner: None,
            viewport_show: None,
        }
    }
}

impl Settings {
    /// Values outside the limits (hand-edited file) brought back inside.
    pub fn sanitized(mut self) -> Self {
        if !self.font_size.is_finite() {
            self.font_size = DEFAULT_FONT_SIZE;
        }
        self.font_size = self.font_size.round().clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        if !self.output_drawer_height.is_finite() {
            self.output_drawer_height = crate::workspace::drawer::DEFAULT_FRACTION;
        }
        // The limits in pixels are applied by the drawer, which knows the window.
        self.output_drawer_height = self.output_drawer_height.clamp(0.05, crate::workspace::drawer::MAX_FRACTION);
        self.camera_speed = CameraSpeed::clamp(self.camera_speed);
        self.property_label_width = crate::ui::clamp_label_width(self.property_label_width);
        self.view_quality = self.view_quality.sanitized();
        self.content_thumbnail_size = crate::panels::content_browser::snap_thumbnail_size(self.content_thumbnail_size);
        self.recent_colors.retain(|color| color.iter().all(|c| c.is_finite()));
        self.recent_colors.truncate(MAX_RECENT_COLORS);
        for kind in crate::session::SnapKind::ALL {
            let valid = |step: f32| step.is_finite() && step > 0.0;
            if !valid(self.snap_steps[kind as usize]) {
                self.snap_steps[kind as usize] = kind.default_step();
            }
            let step = kind.get(&self.snap).filter(|step| valid(*step));
            kind.set(&mut self.snap, step);
        }
        self
    }

    /// The size of GPUI's `rem`: the normal text of the editor is
    /// `text_sm` (0.875 rem), so it is the `rem` that scales everything.
    pub fn rem_size(&self) -> f32 {
        self.font_size / 0.875
    }

    pub fn global(cx: &App) -> &Settings {
        &cx.global::<GlobalSettings>().0
    }
}

struct GlobalSettings(Settings);

impl Global for GlobalSettings {}

/// Environment variable with a folder in place of `%APPDATA%\OxideEngine`
/// for preferences and layout: a test editor (or an agent) does not touch the
/// user's.
pub const ENV_CONFIG_DIR: &str = "OXIDE_EDITOR_CONFIG_DIR";

/// The preferences and layout folder.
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

/// Registers the embedded fonts, reads the preferences and applies them.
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
    let mut settings = read();
    if settings_path().is_some_and(|path| !path.exists()) {
        // The first start of a new installation: nothing changed for this user.
        settings.changelog_seen = Some(crate::changelog::count());
        // Saved now: the next version must find it, also if no preference ever changes.
        write(&settings);
    }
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
    // Menus and popups a step above the panels, not black: they read as
    // floating over the editor.
    let surface: gpui::Hsla = gpui::rgb(MENU_BACKGROUND).into();
    theme.popover = surface;
    theme.tokens.popover = surface.into();
}

/// The background of menus, popups and tooltips.
const MENU_BACKGROUND: u32 = 0x2f2f33;

/// Puts the project at the top of the recents.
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

/// Removes a project from the recents (for example a folder that no longer exists).
pub fn forget_project(path: &std::path::Path, cx: &mut App) {
    update(cx, |settings| settings.recent_projects.retain(|existing| existing.path != path));
}

/// Puts `color` first among the recent colours (once), in place of
/// `replacing` (the colour the same picker added before, if any).
pub fn remember_color(color: [f32; 4], replacing: Option<[f32; 4]>, cx: &mut App) {
    if !color.iter().all(|c| c.is_finite()) {
        return;
    }
    update(cx, |settings| {
        let same = |a: &[f32; 4], b: &[f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
        settings.recent_colors.retain(|other| !same(other, &color) && replacing.is_none_or(|old| !same(other, &old)));
        settings.recent_colors.insert(0, color);
        settings.recent_colors.truncate(MAX_RECENT_COLORS);
    });
}

/// Changes the preferences, saves them and redraws all the windows.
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
    fn snap_is_kept_and_cleaned() {
        use oxide_protocol::editing::Snap;
        let snap = Snap { translate: Some(0.5), rotate: None, scale: Some(0.125) };
        let settings = Settings { snap, snap_steps: [0.5, 45.0, 0.125], ..Settings::default() };
        let text = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str::<Settings>(&text).unwrap().sanitized();
        assert_eq!((back.snap, back.snap_steps), (snap, [0.5, 45.0, 0.125]));
        // A hand-edited file: a step of 0 or below goes back to the default.
        let broken = Settings {
            snap: Snap { translate: Some(0.0), rotate: Some(-5.0), scale: Some(f32::NAN) },
            snap_steps: [0.0, f32::INFINITY, -1.0],
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(broken.snap, Snap::default());
        assert_eq!(broken.snap_steps, Settings::default().snap_steps);
        // An older file without the snap: the snaps start off with their default steps.
        let old: Settings = serde_json::from_str(r#"{ "font_size": 12 }"#).unwrap();
        assert_eq!((old.snap, old.snap_steps), (Snap::default(), [0.1, 15.0, 0.25]));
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
