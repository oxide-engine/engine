//! Localisation: string tables per language (`.oxloc`) and the texts that use them.
//!
//! For each language there are two tables, searched in this order:
//! - the game's, `ui/locale/<language>.oxloc` (folder in
//!   [`UiConfig::locale_dir`](crate::UiConfig)), with its own keys and the
//!   standard ones it wants to change (for example `game.title`);
//! - Oxide's standard one, `oxide/locale/<language>.oxloc` (embedded):
//!   menu, settings, saves.
//!
//! All are loaded at startup. In documents a text that starts with `@` is a key (`"@menu.play"`);
//! `@@` at the start is a literal `@`. A key that is missing in the current
//! language is looked up in the fallback language (`en`), then the key is shown.

use std::borrow::Cow;
use std::collections::BTreeMap;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::assets::{StringTableAsset, UiContent};

/// The languages and the current one. The language chosen by the player is in
/// [`GameSettings::language`](crate::settings::GameSettings); this resource
/// follows it.
#[derive(Resource, Debug, Clone)]
pub struct Localization {
    pub language: String,
    pub fallback: String,
    /// Per language, the tables in priority order.
    tables: BTreeMap<String, Vec<Handle<StringTableAsset>>>,
    /// Grows with every change of language or tables: the texts are redone.
    pub generation: u64,
}

impl Default for Localization {
    fn default() -> Self {
        Self { language: "en".into(), fallback: "en".into(), tables: BTreeMap::new(), generation: 1 }
    }
}

impl Localization {
    /// The languages with a table (codes, in order).
    pub fn languages(&self) -> Vec<String> {
        self.tables.keys().cloned().collect()
    }

    pub fn has_language(&self, language: &str) -> bool {
        self.tables.contains_key(language)
    }

    pub fn table_handles(&self, language: &str) -> &[Handle<StringTableAsset>] {
        self.tables.get(language).map_or(&[], Vec::as_slice)
    }

    /// Adds a table to the language, after those it already has.
    pub fn add_table(&mut self, language: &str, handle: Handle<StringTableAsset>) {
        self.tables.entry(language.to_owned()).or_default().push(handle);
        self.generation += 1;
    }
}

/// To read strings from systems.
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

/// The text to show for `raw` in the given language (or in the current one).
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

/// A key without a string: the last part, readable (`action.quick_save`
/// → `Quick save`).
pub fn humanize(key: &str) -> String {
    let last = key.rsplit('.').next().unwrap_or(key).replace('_', " ");
    let mut chars = last.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().collect::<String>() + chars.as_str())
}

/// The string of a key, without falling back to the key itself.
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

/// The name of a language in the language itself (from its table), or the code.
pub fn language_name(localization: &Localization, tables: &Assets<StringTableAsset>, language: &str) -> String {
    localization
        .table_handles(language)
        .iter()
        .filter_map(|handle| tables.get(handle))
        .map(|table| table.0.name.clone())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| language.to_owned())
}

/// Oxide's standard tables (embedded).
pub const BUILTIN_LOCALE_DIR: &str = "oxide/locale";

/// Loads the language tables.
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

/// A table loaded or reloaded: the texts are redone.
pub(crate) fn watch_tables(mut events: MessageReader<AssetEvent<StringTableAsset>>, mut localization: ResMut<Localization>) {
    if events.read().any(|event| matches!(event, AssetEvent::LoadedWithDependencies { .. } | AssetEvent::Modified { .. })) {
        localization.generation += 1;
    }
}

/// A UI text. `raw` is the key (`@…`) or the text; bindings write
/// ready-made texts into it (`literal`).
#[derive(Component, Debug, Clone, Default)]
pub struct UiText {
    pub raw: String,
    pub literal: bool,
    /// Language of the tree (editor preview); `None`: the game's.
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
