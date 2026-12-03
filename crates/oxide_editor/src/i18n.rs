//! Lingua dell'interfaccia.
//!
//! L'editor è scritto in inglese: il testo inglese è anche la chiave. Ogni
//! altra lingua è una tabella JSON in `locales/<codice>.json` che associa al
//! testo inglese la sua traduzione; ciò che manca resta in inglese. Per ora
//! esiste solo l'inglese.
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
    /// Codice BCP 47 (`en`, `it`...), quello salvato nelle impostazioni.
    pub code: &'static str,
    /// Il nome della lingua scritto in quella lingua.
    pub name: &'static str,
    /// Le traduzioni, come JSON `{ "testo inglese": "traduzione" }`.
    table: &'static str,
}

/// Le lingue disponibili. Per aggiungerne una: un file in `locales/` e una
/// riga qui.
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

/// Cambia lingua. Un codice sconosciuto torna all'inglese.
pub fn set_language(code: &str) {
    let language = LANGUAGES
        .iter()
        .find(|language| language.code == code)
        .unwrap_or(&LANGUAGES[0]);
    let table = serde_json::from_str(language.table).unwrap_or_default();
    *active().write().unwrap() = Active { table };
}

/// Il testo nella lingua corrente.
pub fn tr(text: &'static str) -> SharedString {
    match active().read().unwrap().table.get(text) {
        Some(translated) => SharedString::from(translated.clone()),
        None => SharedString::new_static(text),
    }
}

/// Come [`tr`] per un testo non statico (nomi di nodi, messaggi del
/// validatore): tradotto se la tabella lo conosce, altrimenti com'è.
pub fn tr_dyn(text: &str) -> SharedString {
    match active().read().unwrap().table.get(text) {
        Some(translated) => SharedString::from(translated.clone()),
        None => SharedString::from(text.to_owned()),
    }
}

/// Come [`tr`], poi sostituisce i segnaposto `{nome}` con i valori.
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
