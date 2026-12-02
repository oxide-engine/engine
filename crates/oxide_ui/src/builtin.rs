//! I file della UI incorporati in Oxide: tema, font, stringhe e schermate
//! standard. Sono gli stessi che il template di gioco copia nel Content.

use std::sync::OnceLock;

use oxide_protocol::ui::Theme;

/// File di testo: (percorso nel Content, contenuto).
pub(crate) const TEXT_FILES: &[(&str, &str)] = &[
    ("ui/theme.oxtheme", include_str!("../builtin/ui/theme.oxtheme")),
    ("oxide/locale/en.oxloc", include_str!("../builtin/oxide/locale/en.oxloc")),
    ("oxide/locale/it.oxloc", include_str!("../builtin/oxide/locale/it.oxloc")),
    ("ui/screens/main_menu.oxui", include_str!("../builtin/ui/screens/main_menu.oxui")),
    ("ui/screens/pause.oxui", include_str!("../builtin/ui/screens/pause.oxui")),
    ("ui/screens/settings.oxui", include_str!("../builtin/ui/screens/settings.oxui")),
    ("ui/screens/save_load.oxui", include_str!("../builtin/ui/screens/save_load.oxui")),
    ("ui/screens/match_over.oxui", include_str!("../builtin/ui/screens/match_over.oxui")),
    ("ui/screens/hud.oxui", include_str!("../builtin/ui/screens/hud.oxui")),
];

/// File binari (font).
pub(crate) const BINARY_FILES: &[(&str, &[u8])] = &[
    ("ui/fonts/Roboto-Regular.ttf", include_bytes!("../builtin/ui/fonts/Roboto-Regular.ttf")),
    ("ui/fonts/Roboto-Bold.ttf", include_bytes!("../builtin/ui/fonts/Roboto-Bold.ttf")),
];

/// Il tema predefinito: la base sotto ogni tema dei documenti, così le
/// classi delle parti interne dei widget ci sono sempre.
pub fn base_theme() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(|| Theme::from_ron(TEXT_FILES[0].1).expect("il tema predefinito è valido"))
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
            assert_eq!(keys(&tables[0]), keys(table), "{} e {}", tables[0].language, table.language);
        }
    }
}
