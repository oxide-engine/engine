//! The UI files embedded in Oxide: theme, fonts, strings and standard
//! screens. They are the same ones the game template copies into the Content.

use std::sync::OnceLock;

use oxide_protocol::ui::Theme;

/// Text files: (path in the Content, content).
pub(crate) const TEXT_FILES: &[(&str, &str)] = &[
    ("ui/theme.oxtheme", include_str!("../builtin/ui/theme.oxtheme")),
    ("oxide/locale/en.oxloc", include_str!("../builtin/oxide/locale/en.oxloc")),
    ("oxide/locale/it.oxloc", include_str!("../builtin/oxide/locale/it.oxloc")),
    ("oxide/screens/compiling_shaders.oxui", include_str!("../builtin/oxide/screens/compiling_shaders.oxui")),
    ("ui/screens/main_menu.oxui", include_str!("../builtin/ui/screens/main_menu.oxui")),
    ("ui/screens/pause.oxui", include_str!("../builtin/ui/screens/pause.oxui")),
    ("ui/screens/settings.oxui", include_str!("../builtin/ui/screens/settings.oxui")),
    ("ui/screens/save_load.oxui", include_str!("../builtin/ui/screens/save_load.oxui")),
    ("ui/screens/match_over.oxui", include_str!("../builtin/ui/screens/match_over.oxui")),
    ("ui/screens/camera_tour.oxui", include_str!("../builtin/ui/screens/camera_tour.oxui")),
    ("ui/screens/hud.oxui", include_str!("../builtin/ui/screens/hud.oxui")),
];

/// Binary files (fonts).
pub(crate) const BINARY_FILES: &[(&str, &[u8])] = &[
    ("ui/fonts/Roboto-Regular.ttf", include_bytes!("../builtin/ui/fonts/Roboto-Regular.ttf")),
    ("ui/fonts/Roboto-Bold.ttf", include_bytes!("../builtin/ui/fonts/Roboto-Bold.ttf")),
];

/// The default theme: the base under every document theme, so the
/// classes of the widgets' internal parts are always there.
pub fn base_theme() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(|| Theme::from_ron(TEXT_FILES[0].1).expect("the default theme is valid"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::ui::{StringTable, UiDocument};

    #[test]
    fn builtin_files_parse_and_tables_have_the_same_keys() {
        let theme = base_theme();
        for class in ["button", "slider", "toggle", "dropdown_option", "tab", "window_title", "window_body"] {
            assert!(theme.styles.contains_key(class), "{class}");
        }
        let mut tables = Vec::new();
        for (path, text) in TEXT_FILES {
            if path.ends_with(".oxui") {
                UiDocument::from_ron(text).unwrap_or_else(|err| panic!("{path}: {err}"));
            }
            if path.ends_with(".oxloc") {
                tables.push(StringTable::from_ron(text).unwrap_or_else(|err| panic!("{path}: {err}")));
            }
        }
        let keys = |t: &StringTable| t.strings.keys().cloned().collect::<Vec<_>>();
        for table in &tables[1..] {
            assert_eq!(keys(&tables[0]), keys(table), "{} and {}", tables[0].language, table.language);
        }
    }
}
