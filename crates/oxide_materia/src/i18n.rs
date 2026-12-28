//! Interface language.
//!
//! The editor is written in English: the English text is also the key. Every
//! other language is a JSON table in `locales/<code>.json` that maps the
//! English text to its translation; what is missing stays in English. For now
//! only English exists.
//!
//! ```ignore
//! tr("Save Scene")
//! trf("Selection: {name}", &[("name", &name)])
//! ```

use gpui::SharedString;
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::{OnceLock, RwLock};

pub struct Language {
    /// BCP 47 code (`en`, `it`...), the one saved in the settings.
    pub code: &'static str,
    /// The name of the language written in that language.
    pub name: &'static str,
    /// The translations, as JSON `{ "English text": "translation" }`.
    table: &'static str,
}

/// The available languages. To add one: a file in `locales/` and a
/// row here.
pub const LANGUAGES: &[Language] = &[Language {
    code: "en",
    name: "English",
    table: "{}",
}];

pub const DEFAULT_LANGUAGE: &str = "en";

struct Active {
    table: HashMap<String, String>,
}

fn active() -> &'static RwLock<Active> {
    static ACTIVE: OnceLock<RwLock<Active>> = OnceLock::new();
    ACTIVE.get_or_init(|| {
        RwLock::new(Active { table: HashMap::new() })
    })
}

/// Changes language. An unknown code goes back to English.
pub fn set_language(code: &str) {
    let language = LANGUAGES
        .iter()
        .find(|language| language.code == code)
        .unwrap_or(&LANGUAGES[0]);
    let table = serde_json::from_str(language.table).unwrap_or_default();
    *active().write().unwrap() = Active { table };
}

/// The text in the current language.
pub fn tr(text: &'static str) -> SharedString {
    match active().read().unwrap().table.get(text) {
        Some(translated) => SharedString::from(translated.clone()),
        None => SharedString::new_static(text),
    }
}

/// Like [`tr`] for a non-static text (node names, validator
/// messages): translated if the table knows it, otherwise as is.
pub fn tr_dyn(text: &str) -> SharedString {
    match active().read().unwrap().table.get(text) {
        Some(translated) => SharedString::from(translated.clone()),
        None => SharedString::from(text.to_owned()),
    }
}

/// Like [`tr`], then replaces the `{name}` placeholders with the values.
pub fn trf(text: &'static str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = tr(text).to_string();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), &value.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_is_the_identity_and_placeholders_are_filled() {
        set_language("en");
        assert_eq!(tr("Save Scene").as_ref(), "Save Scene");
        assert_eq!(trf("{count} entities", &[("count", &5)]), "5 entities");
    }

    #[test]
    fn unknown_languages_fall_back_to_english() {
        set_language("xx");
        assert_eq!(tr("Save Scene").as_ref(), "Save Scene");
    }

    #[test]
    fn every_language_table_is_valid_json() {
        for language in LANGUAGES {
            assert!(serde_json::from_str::<HashMap<String, String>>(language.table).is_ok(), "{}", language.code);
        }
    }
}
