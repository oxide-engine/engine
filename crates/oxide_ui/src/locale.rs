//! Localizzazione: tabelle di stringhe per lingua (`.oxloc`) e testi che le usano.
//!
//! Per ogni lingua ci sono due tabelle, cercate in quest'ordine:
//! - quella del gioco, `ui/locale/<lingua>.oxloc` (cartella in
//!   [`UiConfig::locale_dir`](crate::UiConfig)), con le sue chiavi e quelle
//!   standard che vuole cambiare (per esempio `game.title`);
//! - quella standard di Oxide, `oxide/locale/<lingua>.oxloc` (incorporata):
//!   menu, impostazioni, salvataggi.
//!
//! Si caricano tutte all'avvio. Nei documenti un testo che comincia con `@` è una chiave (`"@menu.play"`);
//! `@@` all'inizio è una `@` letterale. Una chiave che manca nella lingua
//! corrente si cerca nella lingua di riserva (`en`), poi si mostra la chiave.

use std::borrow::Cow;
use std::collections::BTreeMap;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::assets::{StringTableAsset, UiContent};

/// Le lingue e quella corrente. La lingua scelta dal giocatore sta in
/// [`GameSettings::language`](crate::settings::GameSettings); questa risorsa
/// la segue.
#[derive(Resource, Debug, Clone)]
pub struct Localization {
    pub language: String,
    pub fallback: String,
    /// Per lingua, le tabelle in ordine di priorità.
    tables: BTreeMap<String, Vec<Handle<StringTableAsset>>>,
    /// Cresce a ogni cambio di lingua o di tabelle: i testi si rifanno.
    pub generation: u64,
}

impl Default for Localization {
    fn default() -> Self {
        Self { language: "en".into(), fallback: "en".into(), tables: BTreeMap::new(), generation: 1 }
    }
}

impl Localization {
    /// Le lingue con una tabella (codici, in ordine).
    pub fn languages(&self) -> Vec<String> {
        self.tables.keys().cloned().collect()
    }

    pub fn has_language(&self, language: &str) -> bool {
        self.tables.contains_key(language)
    }

    pub fn table_handles(&self, language: &str) -> &[Handle<StringTableAsset>] {
        self.tables.get(language).map_or(&[], Vec::as_slice)
    }

    /// Aggiunge una tabella alla lingua, dopo quelle che ha già.
    pub fn add_table(&mut self, language: &str, handle: Handle<StringTableAsset>) {
        self.tables.entry(language.to_owned()).or_default().push(handle);
        self.generation += 1;
    }
}

/// Per leggere le stringhe dai sistemi.
#[derive(SystemParam)]
pub struct Strings<'w> {
    pub localization: Res<'w, Localization>,
    pub tables: Res<'w, Assets<StringTableAsset>>,
}

impl Strings<'_> {
    pub fn get<'a>(&'a self, raw: &'a str, language: Option<&str>) -> Cow<'a, str> {
        localize(&self.localization, &self.tables, raw, language)
    }
}

/// Il testo da mostrare per `raw` nella lingua data (o in quella corrente).
pub fn localize<'a>(
    localization: &'a Localization,
    tables: &'a Assets<StringTableAsset>,
    raw: &'a str,
    language: Option<&str>,
) -> Cow<'a, str> {
    if let Some(rest) = raw.strip_prefix("@@") {
        return Cow::Owned(format!("@{rest}"));
    }
    let Some(key) = raw.strip_prefix('@') else {
        return Cow::Borrowed(raw);
    };
    lookup(localization, tables, key, language).map_or_else(|| Cow::Owned(humanize(key)), Cow::Borrowed)
}

/// Una chiave senza stringa: l'ultima parte, leggibile (`action.quick_save`
/// → `Quick save`).
pub fn humanize(key: &str) -> String {
    let last = key.rsplit('.').next().unwrap_or(key).replace('_', " ");
    let mut chars = last.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().collect::<String>() + chars.as_str())
}

/// La stringa di una chiave, senza ripiego sulla chiave stessa.
pub fn lookup<'a>(
    localization: &'a Localization,
    tables: &'a Assets<StringTableAsset>,
    key: &str,
    language: Option<&str>,
) -> Option<&'a str> {
    let language = language.unwrap_or(&localization.language);
    for lang in [language, localization.fallback.as_str()] {
        for handle in localization.table_handles(lang) {
            if let Some(text) = tables.get(handle).and_then(|table| table.0.strings.get(key)) {
                return Some(text);
            }
        }
    }
    None
}

/// Il nome di una lingua nella lingua stessa (dalla sua tabella), o il codice.
pub fn language_name(localization: &Localization, tables: &Assets<StringTableAsset>, language: &str) -> String {
    localization
        .table_handles(language)
        .iter()
        .filter_map(|handle| tables.get(handle))
        .map(|table| table.0.name.clone())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| language.to_owned())
}

/// Le tabelle standard di Oxide (incorporate).
pub const BUILTIN_LOCALE_DIR: &str = "oxide/locale";

/// Carica le tabelle delle lingue.
pub(crate) fn load_tables(
    mut localization: ResMut<Localization>,
    config: Res<crate::UiConfig>,
    content: Res<UiContent>,
    server: Res<AssetServer>,
) {
    let dir = config.locale_dir.trim_end_matches('/');
    let languages = |prefix: &str| -> Vec<String> {
        content
            .list(prefix)
            .into_iter()
            .filter(|path| path.ends_with(".oxloc"))
            .filter_map(|path| path.rsplit('/').next().and_then(|f| f.strip_suffix(".oxloc")).map(str::to_owned))
            .collect()
    };
    let mut found = languages(&format!("{dir}/"));
    found.extend(languages(&format!("{BUILTIN_LOCALE_DIR}/")));
    found.sort();
    found.dedup();
    for language in found {
        if localization.tables.contains_key(&language) {
            continue;
        }
        for path in [format!("{dir}/{language}.oxloc"), format!("{BUILTIN_LOCALE_DIR}/{language}.oxloc")] {
            if content.contains(&path) {
                localization.add_table(&language, server.load(content.resolve(&path)));
            }
        }
    }
}

/// Una tabella caricata o ricaricata: i testi si rifanno.
pub(crate) fn watch_tables(mut events: MessageReader<AssetEvent<StringTableAsset>>, mut localization: ResMut<Localization>) {
    if events.read().any(|event| matches!(event, AssetEvent::LoadedWithDependencies { .. } | AssetEvent::Modified { .. })) {
        localization.generation += 1;
    }
}

/// Un testo della UI. `raw` è la chiave (`@…`) o il testo; i binding vi
/// scrivono testi già pronti (`literal`).
#[derive(Component, Debug, Clone, Default)]
pub struct UiText {
    pub raw: String,
    pub literal: bool,
    /// Lingua dell'albero (anteprima dell'editor); `None`: quella del gioco.
    pub language: Option<String>,
}

#[derive(Default)]
pub(crate) struct LastGeneration(u64);

pub(crate) fn update_texts(
    strings: Strings,
    mut last: Local<LastGeneration>,
    mut texts: Query<(Ref<UiText>, &mut Text)>,
) {
    let all = last.0 != strings.localization.generation;
    last.0 = strings.localization.generation;
    for (text, mut out) in &mut texts {
        if !all && !text.is_changed() {
            continue;
        }
        let line = if text.literal { Cow::Borrowed(text.raw.as_str()) } else { strings.get(&text.raw, text.language.as_deref()) };
        if out.0 != line {
            out.0 = line.into_owned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::ui::StringTable;

    #[test]
    fn keys_fall_back_to_english_then_to_the_key() {
        let mut tables = Assets::<StringTableAsset>::default();
        let table = |language: &str, pairs: &[(&str, &str)]| StringTableAsset(StringTable {
            language: language.into(),
            name: language.into(),
            strings: pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
        });
        let en = tables.add(table("en", &[("menu.play", "Play"), ("menu.quit", "Quit")]));
        let it = tables.add(table("it", &[("menu.play", "Gioca")]));
        let mut loc = Localization::default();
        loc.add_table("en", en);
        loc.add_table("it", it);
        loc.language = "it".into();
        assert_eq!(localize(&loc, &tables, "@menu.play", None), "Gioca");
        assert_eq!(localize(&loc, &tables, "@menu.quit", None), "Quit");
        assert_eq!(localize(&loc, &tables, "@menu.missing_key", None), "Missing key");
        assert_eq!(localize(&loc, &tables, "Plain", None), "Plain");
        assert_eq!(localize(&loc, &tables, "@@handle", None), "@handle");
        assert_eq!(localize(&loc, &tables, "@menu.play", Some("en")), "Play");
        assert_eq!(loc.languages(), vec!["en".to_owned(), "it".to_owned()]);
    }
}
