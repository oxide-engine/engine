//! Every Editor Preference as data: its key, section, title, description
//! and kind. The window draws from it, and the control API
//! (`preferences.list`, `.get`, `.set`, `.open`, `.reset`) reads and writes
//! the same keys, so an agent can open a precise setting or change it.

use crate::actions;
use crate::i18n;
use crate::log_files::{MAX_KEPT, MIN_KEPT};
use crate::settings::{self, MAX_FONT_SIZE, MIN_FONT_SIZE, Settings, TextAntialiasing, UiFont};
use anyhow::{Context as _, Result, bail};
use gpui::App;
use oxide_project::BuildConfiguration;
use serde_json::{Value, json};

/// A page of the window, in the list on the left.
pub struct Section {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    /// One sentence under the title of the page.
    pub description: &'static str,
}

pub const SECTIONS: &[Section] = &[
    Section { id: "appearance", title: "Appearance", icon: "appearance", description: "How the editor looks: text, font and tabs." },
    Section { id: "viewport", title: "Viewport", icon: "viewport", description: "How the selection and the statistics are drawn over the level." },
    Section { id: "build", title: "Build", icon: "play", description: "How the editor compiles and runs your game." },
    Section { id: "startup", title: "Startup", icon: "startup", description: "What happens when the editor opens." },
    Section { id: "language", title: "Region & Language", icon: "language", description: "The language of the interface." },
    Section {
        id: "keyboard",
        title: "Keyboard Shortcuts",
        icon: "keyboard",
        description: "Every command with its shortcut. Click a box, type the keys (ctrl-shift-d, f2) and press Enter; an empty box removes the shortcut.",
    },
];

/// What kind of control a setting has, and which values it takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// `true` or `false`.
    Toggle,
    /// One of a few values: `(value, label)`.
    Choice(&'static [(&'static str, &'static str)]),
    /// A number between `min` and `max`.
    Range { min: f32, max: f32, step: f32, unit: &'static str },
    /// A colour, `#rrggbb`; the window offers swatches.
    Color,
    /// The editor language: one of `i18n::LANGUAGES`.
    Language,
    /// A state with a button that changes it (project files).
    Action,
    /// The keystroke of a command (`ctrl-shift-d`), `""` for none.
    Shortcut,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Toggle => "toggle",
            Kind::Choice(_) => "choice",
            Kind::Range { .. } => "range",
            Kind::Color => "color",
            Kind::Language => "language",
            Kind::Action => "action",
            Kind::Shortcut => "shortcut",
        }
    }
}

pub struct Setting {
    /// `<section>.<name>`: what the API and `preferences.open` take.
    pub key: &'static str,
    pub section: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub kind: Kind,
}

pub const FONTS: &[(&str, &str)] = &[("lato", "Lato"), ("roboto", "Roboto")];
pub const ANTIALIASING: &[(&str, &str)] = &[("grayscale", "Grayscale"), ("cleartype", "ClearType"), ("system", "System")];
pub const BUILDS: &[(&str, &str)] = &[("debug", "Debug"), ("development", "Development"), ("release", "Release")];
pub const CORNERS: &[(&str, &str)] = &[("top_left", "Top Left"), ("top_right", "Top Right"), ("bottom_left", "Bottom Left"), ("bottom_right", "Bottom Right")];
pub const GRAPH_CORNERS: &[(&str, &str)] =
    &[("with_values", "With the Values"), ("top_left", "Top Left"), ("top_right", "Top Right"), ("bottom_left", "Bottom Left"), ("bottom_right", "Bottom Right")];

pub const SETTINGS: &[Setting] = &[
    Setting {
        key: "appearance.font_size",
        section: "appearance",
        title: "Font size",
        description: "The size of the interface text. Larger text also makes rows and buttons taller.",
        kind: Kind::Range { min: MIN_FONT_SIZE, max: MAX_FONT_SIZE, step: 1.0, unit: "px" },
    },
    Setting {
        key: "appearance.font",
        section: "appearance",
        title: "Font",
        description: "Lato is the font of the brand, Roboto the one of another engine.",
        kind: Kind::Choice(FONTS),
    },
    Setting {
        key: "appearance.text_antialiasing",
        section: "appearance",
        title: "Text antialiasing",
        description: "Grayscale is the smoothest; ClearType is sharper on some screens.",
        kind: Kind::Choice(ANTIALIASING),
    },
    Setting {
        key: "appearance.wrap_tabs",
        section: "appearance",
        title: "Tabs on multiple rows",
        description: "When a panel has many tabs, they wrap onto new rows instead of getting narrower.",
        kind: Kind::Toggle,
    },
    Setting {
        key: "appearance.outliner_tree_lines",
        section: "appearance",
        title: "Outliner tree lines",
        description: "The Outliner draws lines from the level to its entities and from every parent to its children.",
        kind: Kind::Toggle,
    },
    Setting {
        key: "appearance.outliner_sticky_parents",
        section: "appearance",
        title: "Outliner sticky parents",
        description: "While the Outliner scrolls, the open parents of the rows in view stay at the top. The level row always does.",
        kind: Kind::Toggle,
    },
    Setting {
        key: "appearance.log_timestamps",
        section: "appearance",
        title: "Output Log timestamps",
        description: "The Output Log shows the time of each line. The log files always have it.",
        kind: Kind::Toggle,
    },
    Setting {
        key: "viewport.selection_color",
        section: "viewport",
        title: "Selection outline colour",
        description: "The main selection takes this colour, the other selected meshes a dimmer shade.",
        kind: Kind::Color,
    },
    Setting {
        key: "viewport.selection_width",
        section: "viewport",
        title: "Selection outline width",
        description: "In pixels, the same at any distance.",
        kind: Kind::Range { min: 1.0, max: 5.0, step: 1.0, unit: "px" },
    },
    Setting {
        key: "viewport.hover_highlight",
        section: "viewport",
        title: "Hover highlight",
        description: "Outlines the mesh under the cursor. Off by default: it casts a ray at every mouse move, which costs on heavy levels.",
        kind: Kind::Toggle,
    },
    Setting {
        key: "viewport.stats_position",
        section: "viewport",
        title: "Statistics position",
        description: "The corner of the viewport where the Stats menu shows its values (FPS, Unit, Unit Graph, GPU).",
        kind: Kind::Choice(CORNERS),
    },
    Setting {
        key: "viewport.stats_graph_position",
        section: "viewport",
        title: "Unit Graph position",
        description: "Where the graph of Unit Graph goes: under the values, or in a corner of its own.",
        kind: Kind::Choice(GRAPH_CORNERS),
    },
    Setting {
        key: "build.configuration",
        section: "build",
        title: "Game build configuration",
        description: "Development is optimized and still quick to rebuild. Changing it recompiles the game; a project can fix it in its project file.",
        kind: Kind::Choice(BUILDS),
    },
    Setting {
        key: "build.tracy",
        section: "build",
        title: "Enable Tracy",
        description: "Recompiles the game so that the Tracy profiler can connect and show every step of a frame.",
        kind: Kind::Toggle,
    },
    Setting {
        key: "startup.splash",
        section: "startup",
        title: "Show splash screen",
        description: "The splash screen while a project opens.",
        kind: Kind::Toggle,
    },
    Setting {
        key: "startup.check_updates",
        section: "startup",
        title: "Check for updates",
        description: "Looks for a new version when the editor opens and then every hour, and for those of the add-ons once a day.",
        kind: Kind::Toggle,
    },
    Setting {
        key: "startup.kept_logs",
        section: "startup",
        title: "Logs to keep",
        description: "How many logs of previous sessions stay in the logs folder of a project. Older ones are deleted when it opens.",
        kind: Kind::Range { min: MIN_KEPT as f32, max: MAX_KEPT as f32, step: 1.0, unit: "" },
    },
    Setting {
        key: "startup.project_files",
        section: "startup",
        title: "Project files",
        description: "Which editor opens a .oxideprj file when you double-click it.",
        kind: Kind::Action,
    },
    Setting {
        key: "language.editor_language",
        section: "language",
        title: "Editor language",
        description: "The language of menus, panels and messages.",
        kind: Kind::Language,
    },
];

/// Prefix of the keys of the keyboard shortcuts: `keyboard.<command id>`.
pub const SHORTCUT_PREFIX: &str = "keyboard.";

/// A setting found by key: one of [`SETTINGS`] or a command's shortcut.
pub enum Found {
    Setting(&'static Setting),
    Shortcut(&'static actions::CommandDef),
}

pub fn find(key: &str) -> Option<Found> {
    if let Some(id) = key.strip_prefix(SHORTCUT_PREFIX) {
        return actions::all().find(|command| command.id == id).map(Found::Shortcut);
    }
    SETTINGS.iter().find(|setting| setting.key == key).map(Found::Setting)
}

pub fn section(id: &str) -> Option<&'static Section> {
    SECTIONS.iter().find(|section| section.id == id)
}

/// The section a key belongs to.
pub fn section_of(key: &str) -> Option<&'static str> {
    match find(key)? {
        Found::Setting(setting) => Some(setting.section),
        Found::Shortcut(_) => Some("keyboard"),
    }
}

/// Every key, in window order: the settings, then one shortcut per command.
pub fn keys() -> Vec<String> {
    SETTINGS.iter().map(|setting| setting.key.to_owned()).chain(actions::all().map(|command| format!("{SHORTCUT_PREFIX}{}", command.id))).collect()
}

/// The keys of a section, in window order.
pub fn keys_in(section: &str) -> Vec<String> {
    keys().into_iter().filter(|key| section_of(key) == Some(section)).collect()
}

/// Title and description of a key (English, translate with `tr`).
pub fn texts(key: &str) -> Option<(&'static str, &'static str)> {
    match find(key)? {
        Found::Setting(setting) => Some((setting.title, setting.description)),
        Found::Shortcut(command) => Some((command.label, command.category)),
    }
}

/// Whether a key matches the words of a search (title, description,
/// section and key; every word must be found).
pub fn matches(key: &str, search: &str) -> bool {
    let words: Vec<String> = search.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return true;
    }
    let Some((title, description)) = texts(key) else { return false };
    let section = section_of(key).and_then(section).map(|section| section.title).unwrap_or_default();
    let haystack = format!(
        "{} {} {} {} {} {}",
        title,
        description,
        section,
        key,
        i18n::tr(title),
        i18n::tr(description)
    )
    .to_lowercase();
    words.iter().all(|word| haystack.contains(word.as_str()))
}

fn hex(color: [f32; 3]) -> String {
    let [r, g, b] = color.map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn choice_key<T: PartialEq + Copy>(value: T, all: &[T], options: &[(&'static str, &'static str)]) -> &'static str {
    all.iter().position(|item| *item == value).map(|index| options[index].0).unwrap_or(options[0].0)
}

fn choice_value<T: Copy>(given: &Value, all: &[T], options: &[(&'static str, &'static str)], key: &str) -> Result<T> {
    let text = given.as_str().with_context(|| format!("`{key}` takes a string"))?.to_lowercase();
    let index = options
        .iter()
        .position(|(value, label)| *value == text || label.to_lowercase() == text)
        .with_context(|| format!("`{key}`: one of {}", options.iter().map(|(value, _)| *value).collect::<Vec<_>>().join(", ")))?;
    Ok(all[index])
}

/// The value of a key in `settings`, as JSON.
pub fn value_in(key: &str, settings: &Settings) -> Result<Value> {
    Ok(match key {
        "appearance.font_size" => json!(settings.font_size),
        "appearance.font" => json!(choice_key(settings.ui_font, &UiFont::ALL, FONTS)),
        "appearance.text_antialiasing" => json!(choice_key(settings.text_antialiasing, &TextAntialiasing::ALL, ANTIALIASING)),
        "appearance.wrap_tabs" => json!(settings.wrap_tabs),
        "appearance.outliner_tree_lines" => json!(settings.outliner_tree_lines),
        "appearance.outliner_sticky_parents" => json!(settings.outliner_sticky_parents),
        "appearance.log_timestamps" => json!(settings.log_timestamps),
        "viewport.selection_color" => json!(hex(settings.selection_style.color)),
        "viewport.selection_width" => json!(settings.selection_style.width),
        "viewport.hover_highlight" => json!(settings.selection_style.hover),
        "viewport.stats_position" => json!(settings.stats_corner.key()),
        "viewport.stats_graph_position" => json!(settings.stats_graph_corner.map_or("with_values", |corner| corner.key())),
        "build.configuration" => json!(choice_key(settings.game_build, &BuildConfiguration::ALL, BUILDS)),
        "build.tracy" => json!(settings.game_tracy),
        "startup.splash" => json!(settings.show_splash),
        "startup.check_updates" => json!(settings.check_updates),
        "startup.kept_logs" => json!(settings.kept_logs),
        "startup.project_files" => json!(project_files_state()),
        "language.editor_language" => json!(settings.language),
        other => match find(other) {
            Some(Found::Shortcut(command)) => {
                let custom = settings.keybindings.get(command.id).cloned();
                json!(custom.unwrap_or_else(|| command.default_key.unwrap_or_default().to_owned()))
            }
            _ => bail!("unknown preference `{other}`: see preferences.list"),
        },
    })
}

pub fn get(key: &str, cx: &App) -> Result<Value> {
    value_in(key, Settings::global(cx))
}

/// The value a key has after Reset to Defaults.
pub fn default_value(key: &str) -> Result<Value> {
    if key == "startup.project_files" {
        return Ok(json!(project_files_state()));
    }
    value_in(key, &Settings::default())
}

/// `this_editor` when double-clicking a `.oxideprj` opens this editor,
/// `other` when it opens another one, `none` when nothing does.
pub fn project_files_state() -> &'static str {
    let me = std::env::current_exe().ok();
    match (crate::file_association::registered_editor(), me) {
        (Some(registered), Some(me)) if registered.to_string_lossy().eq_ignore_ascii_case(&me.to_string_lossy()) => "this_editor",
        (Some(_), _) => "other",
        (None, _) => "none",
    }
}

/// Writes a key; `null` puts its default back. Returns the new value.
pub fn set(key: &str, value: &Value, cx: &mut App) -> Result<Value> {
    let found = find(key).with_context(|| format!("unknown preference `{key}`: see preferences.list"))?;
    let value = if value.is_null() && key != "startup.project_files" { default_value(key)? } else { value.clone() };
    let flag = |value: &Value| value.as_bool().with_context(|| format!("`{key}` takes true or false"));
    match key {
        "appearance.font_size" => {
            let size = value.as_f64().context("`appearance.font_size` takes a number")? as f32;
            if !(MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&size) {
                bail!("`appearance.font_size`: {MIN_FONT_SIZE} to {MAX_FONT_SIZE}");
            }
            settings::update(cx, |settings| settings.font_size = size.round());
        }
        "appearance.font" => {
            let font = choice_value(&value, &UiFont::ALL, FONTS, key)?;
            settings::update(cx, |settings| settings.ui_font = font);
        }
        "appearance.text_antialiasing" => {
            let mode = choice_value(&value, &TextAntialiasing::ALL, ANTIALIASING, key)?;
            settings::update(cx, |settings| settings.text_antialiasing = mode);
        }
        "appearance.wrap_tabs" => {
            let on = flag(&value)?;
            settings::update(cx, |settings| settings.wrap_tabs = on);
        }
        "appearance.outliner_tree_lines" => {
            let on = flag(&value)?;
            settings::update(cx, |settings| settings.outliner_tree_lines = on);
        }
        "appearance.outliner_sticky_parents" => {
            let on = flag(&value)?;
            settings::update(cx, |settings| settings.outliner_sticky_parents = on);
        }
        "appearance.log_timestamps" => {
            let on = flag(&value)?;
            settings::update(cx, |settings| settings.log_timestamps = on);
        }
        "viewport.selection_color" => {
            let text = value.as_str().context("`viewport.selection_color` takes \"#rrggbb\"")?;
            let color = crate::control::parse_hex_color(text).with_context(|| format!("`viewport.selection_color`: \"#rrggbb\", not `{text}`"))?;
            super::set_selection_style(oxide_protocol::editing::SelectionStyle { color, ..Settings::global(cx).selection_style }, cx);
        }
        "viewport.selection_width" => {
            let width = value.as_f64().context("`viewport.selection_width` takes a number of pixels")? as f32;
            if !(1.0..=5.0).contains(&width) {
                bail!("`viewport.selection_width`: 1 to 5 pixels");
            }
            super::set_selection_style(oxide_protocol::editing::SelectionStyle { width: width.round(), ..Settings::global(cx).selection_style }, cx);
        }
        "viewport.hover_highlight" => {
            let hover = flag(&value)?;
            super::set_selection_style(oxide_protocol::editing::SelectionStyle { hover, ..Settings::global(cx).selection_style }, cx);
        }
        "viewport.stats_position" => {
            use oxide_protocol::profiler::Corner;
            let corner = choice_value(&value, &Corner::ALL, CORNERS, key)?;
            settings::update(cx, |settings| settings.stats_corner = corner);
            crate::session::refresh_stats_overlay(cx);
        }
        "viewport.stats_graph_position" => {
            use oxide_protocol::profiler::Corner;
            let all = [None, Some(Corner::TopLeft), Some(Corner::TopRight), Some(Corner::BottomLeft), Some(Corner::BottomRight)];
            let corner = choice_value(&value, &all, GRAPH_CORNERS, key)?;
            settings::update(cx, |settings| settings.stats_graph_corner = corner);
            crate::session::refresh_stats_overlay(cx);
        }
        "build.configuration" => {
            let config = choice_value(&value, &BuildConfiguration::ALL, BUILDS, key)?;
            super::set_build_configuration(config, cx);
        }
        "build.tracy" => super::set_tracy(flag(&value)?, cx),
        "startup.splash" => {
            let on = flag(&value)?;
            settings::update(cx, |settings| settings.show_splash = on);
        }
        "startup.check_updates" => {
            let on = flag(&value)?;
            settings::update(cx, |settings| settings.check_updates = on);
        }
        "startup.kept_logs" => {
            let kept = value.as_f64().context("`startup.kept_logs` takes a number of sessions")?.round();
            if !(MIN_KEPT as f64..=MAX_KEPT as f64).contains(&kept) {
                bail!("`startup.kept_logs`: {MIN_KEPT} to {MAX_KEPT}");
            }
            settings::update(cx, |settings| settings.kept_logs = kept as u32);
            if let Some(folder) = crate::log_files::folder(cx) {
                crate::log_files::prune(&folder, kept as u32, crate::log_files::current().as_deref());
            }
        }
        "startup.project_files" => {
            if value.as_str() != Some("this_editor") {
                bail!("`startup.project_files` can only be set to \"this_editor\" (it registers this editor for .oxideprj files)");
            }
            let exe = std::env::current_exe().context("the path of this editor")?;
            crate::file_association::register(&exe)?;
        }
        "language.editor_language" => {
            let code = value.as_str().context("`language.editor_language` takes a language code")?;
            if !i18n::LANGUAGES.iter().any(|language| language.code == code) {
                bail!("`language.editor_language`: one of {}", i18n::LANGUAGES.iter().map(|language| language.code).collect::<Vec<_>>().join(", "));
            }
            let code = code.to_owned();
            settings::update(cx, |settings| settings.language = code);
        }
        _ => {
            let Found::Shortcut(command) = found else { bail!("`{key}` cannot be set") };
            let id = command.id;
            if value.is_null() {
                settings::update(cx, |settings| {
                    settings.keybindings.remove(id);
                });
            } else {
                let text = value.as_str().context("a shortcut is a string like \"ctrl-shift-d\" (\"\" removes it)")?.trim().to_lowercase();
                if !text.is_empty() && !actions::is_valid_keystroke(&text) {
                    bail!("`{text}` is not a keystroke: write it like \"ctrl-shift-d\" or \"f2\"");
                }
                settings::update(cx, |settings| {
                    if command.default_key == Some(text.as_str()) {
                        settings.keybindings.remove(id);
                    } else {
                        settings.keybindings.insert(id.to_owned(), text);
                    }
                });
            }
        }
    }
    get(key, cx)
}

/// Shortcut keys are the only ones whose `null` means "remove the custom
/// one": for them [`set`] handles it, for the others `null` is the default.
pub fn reset(key: &str, cx: &mut App) -> Result<Value> {
    if key.starts_with(SHORTCUT_PREFIX) {
        return set(key, &Value::Null, cx);
    }
    if key == "startup.project_files" {
        return get(key, cx);
    }
    let default = default_value(key)?;
    set(key, &default, cx)
}

/// The description of a key for `preferences.list`.
pub fn describe(key: &str, cx: &App) -> Result<Value> {
    let (title, description) = texts(key).context("unknown preference")?;
    let section = section_of(key).unwrap_or_default();
    let value = get(key, cx)?;
    let default = default_value(key)?;
    let mut entry = json!({
        "key": key,
        "section": section,
        "title": i18n::tr(title).to_string(),
        "description": i18n::tr(description).to_string(),
        "value": value,
        "default": default,
        "modified": value != default,
    });
    let kind = match find(key) {
        Some(Found::Setting(setting)) => setting.kind,
        _ => Kind::Shortcut,
    };
    entry["kind"] = json!(kind.name());
    match kind {
        Kind::Choice(options) => entry["options"] = json!(options.iter().map(|(value, label)| json!({ "value": value, "label": label })).collect::<Vec<_>>()),
        Kind::Range { min, max, step, unit } => {
            entry["min"] = json!(min);
            entry["max"] = json!(max);
            entry["step"] = json!(step);
            entry["unit"] = json!(unit);
        }
        Kind::Color => entry["options"] = json!(super::SELECTION_COLORS.iter().map(|(name, color)| json!({ "value": hex(*color), "label": name })).collect::<Vec<_>>()),
        Kind::Language => entry["options"] = json!(i18n::LANGUAGES.iter().map(|language| json!({ "value": language.code, "label": language.name })).collect::<Vec<_>>()),
        Kind::Action => entry["options"] = json!([{ "value": "this_editor", "label": "Use This Editor" }]),
        Kind::Toggle | Kind::Shortcut => {}
    }
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_has_a_known_section_and_a_unique_key() {
        let mut seen = std::collections::HashSet::new();
        for setting in SETTINGS {
            assert!(section(setting.section).is_some(), "{}", setting.key);
            assert!(setting.key.starts_with(&format!("{}.", setting.section)), "{}", setting.key);
            assert!(seen.insert(setting.key), "duplicate {}", setting.key);
            assert!(!setting.title.is_empty() && !setting.description.is_empty(), "{}", setting.key);
        }
        for section in SECTIONS {
            assert!(!keys_in(section.id).is_empty(), "section {} is empty", section.id);
        }
    }

    #[test]
    fn every_key_reads_its_default() {
        let settings = Settings::default();
        for key in keys() {
            if key == "startup.project_files" {
                continue;
            }
            value_in(&key, &settings).unwrap_or_else(|err| panic!("{key}: {err}"));
        }
        assert_eq!(value_in("viewport.hover_highlight", &settings).unwrap(), json!(false));
        assert_eq!(value_in("viewport.selection_color", &settings).unwrap(), json!("#ff8f1f"));
        assert!(value_in("viewport.nothing", &settings).is_err());
    }

    #[test]
    fn choices_follow_the_enums() {
        assert_eq!(BUILDS.len(), BuildConfiguration::ALL.len());
        for (config, (key, label)) in BuildConfiguration::ALL.iter().zip(BUILDS) {
            assert_eq!(config.key(), *key);
            assert_eq!(config.label(), *label);
        }
        for (font, (_, label)) in UiFont::ALL.iter().zip(FONTS) {
            assert_eq!(font.family(), *label);
        }
        assert_eq!(TextAntialiasing::ALL.len(), ANTIALIASING.len());
    }

    #[test]
    fn search_finds_by_title_description_and_section() {
        assert!(matches("viewport.hover_highlight", "hover"));
        assert!(matches("viewport.hover_highlight", "VIEWPORT mouse"));
        assert!(!matches("viewport.hover_highlight", "font"));
        assert!(matches("appearance.font_size", "font size"));
        assert_eq!(section_of("keyboard.file.open_project"), Some("keyboard"));
    }
}
