//! Le string table di una cartella (`ui/locale/*.oxloc`) come un documento
//! solo: una tabella per lingua, con annulla e salvataggio di tutte insieme.
//! Rinominare una chiave si ricorda fino al salvataggio, quando si aggiornano
//! anche i file che la usano.

use oxide_protocol::ui::StringTable;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAX_UNDO: usize = 200;

/// Il commento in testa a una tabella nuova.
const NEW_HEADER: &str = "// The game texts in one language: keys are the same in every language.\n";

/// La lingua di riserva: un testo che manca si cerca qui.
pub const FALLBACK: &str = "en";

#[derive(Clone, Debug, PartialEq, Default)]
struct State {
    /// La prima è la lingua di riserva, le altre in ordine di codice.
    tables: Vec<StringTable>,
    /// Le chiavi rinominate dall'ultimo salvataggio (vecchia → nuova).
    renames: Vec<(String, String)>,
}

/// Il file di una lingua.
#[derive(Clone, Debug)]
struct LangFile {
    /// Percorso nel Content.
    path: String,
    /// Il testo com'è su disco; `None` per una lingua aggiunta e non ancora salvata.
    saved_text: Option<String>,
}

pub struct Document {
    /// La cartella delle tabelle nel Content (`ui/locale`).
    pub folder: String,
    content: PathBuf,
    files: HashMap<String, LangFile>,
    now: State,
    saved: State,
    undo: Vec<State>,
    redo: Vec<State>,
    /// I file che non si leggono: restano fuori e non si toccano.
    pub errors: Vec<String>,
}

/// Le tabelle standard di Oxide, incorporate: menu, impostazioni, salvataggi.
pub fn builtin() -> &'static BTreeMap<String, StringTable> {
    static TABLES: OnceLock<BTreeMap<String, StringTable>> = OnceLock::new();
    TABLES.get_or_init(|| {
        [include_str!("../../../oxide_ui/builtin/oxide/locale/en.oxloc"), include_str!("../../../oxide_ui/builtin/oxide/locale/it.oxloc")]
            .into_iter()
            .filter_map(|text| StringTable::from_ron(text).ok())
            .map(|table| (table.language.clone(), table))
            .collect()
    })
}

/// Una chiave valida: lettere, cifre, `_`, `-` e `.` fra le parti.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && !key.starts_with('.')
        && !key.ends_with('.')
        && !key.contains("..")
        && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Un codice di lingua: `it`, `pt-BR`, `zh-Hans`.
pub fn valid_language(code: &str) -> bool {
    let mut parts = code.split('-');
    let first = parts.next().unwrap_or_default();
    (2..=3).contains(&first.len())
        && first.chars().all(|c| c.is_ascii_lowercase())
        && parts.all(|part| (2..=4).contains(&part.len()) && part.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// I commenti in testa al file: restano quando si riscrive.
fn header(text: &str) -> &str {
    let end = text.split_inclusive('\n').take_while(|line| line.trim_start().starts_with("//") || line.trim().is_empty()).map(str::len).sum();
    &text[..end]
}

fn order(tables: &mut [StringTable]) {
    tables.sort_by(|a, b| (a.language != FALLBACK, &a.language).cmp(&(b.language != FALLBACK, &b.language)));
}

impl Document {
    /// Le tabelle della cartella di `path` (un `.oxloc` nel Content).
    pub fn open(path: &str, content: &Path) -> anyhow::Result<Self> {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder).to_owned();
        let dir = content.join(&folder);
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let file = entry?.path();
            if file.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("oxloc")) {
                let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                let logical = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                found.push((logical, std::fs::read_to_string(&file)?));
            }
        }
        Ok(Self::from_files(&folder, content.to_path_buf(), found))
    }

    pub fn from_files(folder: &str, content: PathBuf, found: Vec<(String, String)>) -> Self {
        let mut tables = Vec::new();
        let mut files = HashMap::new();
        let mut errors = Vec::new();
        for (path, text) in found {
            match StringTable::from_ron(&text) {
                Ok(mut table) => {
                    if table.language.is_empty() {
                        table.language = path.rsplit('/').next().and_then(|name| name.strip_suffix(".oxloc")).unwrap_or_default().to_owned();
                    }
                    if files.contains_key(&table.language) {
                        errors.push(format!("{path}: the language {} has another table in this folder", table.language));
                        continue;
                    }
                    files.insert(table.language.clone(), LangFile { path, saved_text: Some(text) });
                    tables.push(table);
                }
                Err(error) => errors.push(format!("{path}: {error}")),
            }
        }
        order(&mut tables);
        let now = State { tables, renames: Vec::new() };
        Self { folder: folder.to_owned(), content, files, saved: now.clone(), now, undo: Vec::new(), redo: Vec::new(), errors }
    }

    pub fn tables(&self) -> &[StringTable] {
        &self.now.tables
    }

    pub fn languages(&self) -> Vec<String> {
        self.now.tables.iter().map(|table| table.language.clone()).collect()
    }

    pub fn table(&self, language: &str) -> Option<&StringTable> {
        self.now.tables.iter().find(|table| table.language == language)
    }

    /// Il file di una lingua nel Content.
    pub fn file_of(&self, language: &str) -> String {
        self.files.get(language).map_or_else(
            || if self.folder.is_empty() { format!("{language}.oxloc") } else { format!("{}/{language}.oxloc", self.folder) },
            |file| file.path.clone(),
        )
    }

    /// Le chiavi scritte in almeno una tabella del progetto.
    pub fn keys(&self) -> BTreeSet<String> {
        self.now.tables.iter().flat_map(|table| table.strings.keys().cloned()).collect()
    }

    pub fn get(&self, key: &str, language: &str) -> Option<&str> {
        self.table(language).and_then(|table| table.strings.get(key)).map(String::as_str)
    }

    /// Il testo che il gioco mostrerebbe in questa lingua senza la tabella
    /// del progetto: quello standard di Oxide.
    pub fn inherited(key: &str, language: &str) -> Option<&'static str> {
        builtin().get(language).and_then(|table| table.strings.get(key)).map(String::as_str)
    }

    pub fn renames(&self) -> &[(String, String)] {
        &self.now.renames
    }

    pub fn is_dirty(&self) -> bool {
        self.now != self.saved
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Una modifica con il suo passo di annulla, se ha cambiato qualcosa.
    fn change(&mut self, edit: impl FnOnce(&mut State) -> Result<(), String>) -> Result<(), String> {
        let before = self.now.clone();
        edit(&mut self.now).inspect_err(|_| self.now = before.clone())?;
        if before != self.now {
            self.undo.push(before);
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        Ok(())
    }

    /// Il testo di una chiave in una lingua; `None` lo toglie.
    pub fn set(&mut self, key: &str, language: &str, text: Option<String>) -> Result<(), String> {
        if !valid_key(key) {
            return Err(format!("'{key}' is not a valid key: letters, digits, '_', '-' and '.' between parts"));
        }
        if self.table(language).is_none() {
            return Err(format!("there is no table for the language '{language}'"));
        }
        self.change(|state| {
            let table = state.tables.iter_mut().find(|table| table.language == language).expect("checked");
            match text {
                Some(text) => table.strings.insert(key.to_owned(), text),
                None => table.strings.remove(key),
            };
            Ok(())
        })
    }

    /// Una chiave nuova, con il testo nella lingua di riserva.
    pub fn add_key(&mut self, key: &str, text: &str) -> Result<(), String> {
        if !valid_key(key) {
            return Err(format!("'{key}' is not a valid key: letters, digits, '_', '-' and '.' between parts"));
        }
        if self.keys().contains(key) {
            return Err(format!("the key '{key}' already exists"));
        }
        let language = self.now.tables.first().map(|table| table.language.clone()).ok_or("there is no language yet: add one first")?;
        self.set(key, &language, Some(text.to_owned()))
    }

    /// Cambia nome alla chiave in tutte le lingue. Al salvataggio cambia
    /// anche nei file che la usano.
    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), String> {
        if old == new {
            return Ok(());
        }
        if !valid_key(new) {
            return Err(format!("'{new}' is not a valid key: letters, digits, '_', '-' and '.' between parts"));
        }
        if self.keys().contains(new) {
            return Err(format!("the key '{new}' already exists"));
        }
        self.change(|state| {
            for table in &mut state.tables {
                // Il testo standard di Oxide non segue il nome nuovo da solo:
                // si copia, così chi usa la chiave vede lo stesso testo.
                let text = table.strings.remove(old).or_else(|| Self::inherited(old, &table.language).map(str::to_owned));
                if let Some(text) = text {
                    table.strings.insert(new.to_owned(), text);
                }
            }
            // Una catena (a → b → c) resta un passo solo, e tornare al nome
            // di partenza non lascia niente da aggiornare.
            match state.renames.iter().position(|(_, to)| to == old) {
                Some(index) if state.renames[index].0 == new => {
                    state.renames.remove(index);
                }
                Some(index) => state.renames[index].1 = new.to_owned(),
                None => state.renames.push((old.to_owned(), new.to_owned())),
            }
            Ok(())
        })
    }

    /// Toglie le chiavi da tutte le lingue, in un passo solo.
    pub fn remove(&mut self, keys: &[String]) -> Result<(), String> {
        self.change(|state| {
            for table in &mut state.tables {
                for key in keys {
                    table.strings.remove(key);
                }
            }
            Ok(())
        })
    }

    /// Una lingua nuova, vuota: il suo file nasce al salvataggio.
    pub fn add_language(&mut self, code: &str, name: &str) -> Result<(), String> {
        if !valid_language(code) {
            return Err(format!("'{code}' is not a language code: for example it, fr, pt-BR"));
        }
        if self.table(code).is_some() {
            return Err(format!("the language '{code}' already has a table"));
        }
        let name = if name.trim().is_empty() { code.to_owned() } else { name.trim().to_owned() };
        self.change(|state| {
            state.tables.push(StringTable { language: code.to_owned(), name, strings: BTreeMap::new() });
            order(&mut state.tables);
            Ok(())
        })
    }

    /// Le righe di un foglio dei traduttori (vedi [`super::csv`]): una
    /// colonna nuova è una lingua nuova, una cella vuota non cambia niente.
    /// Restituisce quante celle sono cambiate.
    pub fn import(&mut self, sheet: &super::csv::Sheet) -> Result<usize, String> {
        let mut changed = 0;
        self.change(|state| {
            for (code, name) in &sheet.languages {
                if !valid_language(code) {
                    return Err(format!("the column '{code}' is not a language code"));
                }
                if !state.tables.iter().any(|table| table.language == *code) {
                    state.tables.push(StringTable { language: code.clone(), name: name.clone(), strings: BTreeMap::new() });
                }
            }
            order(&mut state.tables);
            for (key, texts) in &sheet.rows {
                if !valid_key(key) {
                    return Err(format!("'{key}' is not a valid key"));
                }
                for ((code, _), text) in sheet.languages.iter().zip(texts) {
                    if text.is_empty() {
                        continue;
                    }
                    let table = state.tables.iter_mut().find(|table| table.language == *code).expect("added above");
                    // Il testo standard rimandato com'era non diventa del progetto.
                    let standard = !table.strings.contains_key(key) && Self::inherited(key, code) == Some(text.as_str());
                    if !standard && table.strings.get(key) != Some(text) {
                        table.strings.insert(key.clone(), text.clone());
                        changed += 1;
                    }
                }
            }
            Ok(())
        })?;
        Ok(changed)
    }

    /// Il foglio per i traduttori: una riga per chiave, una colonna per lingua.
    /// Oltre alle chiavi del progetto, `used` (quelle usate, anche standard):
    /// con i testi standard dove il progetto non ne ha, così una lingua nuova
    /// si traduce tutta.
    pub fn export(&self, used: &BTreeSet<String>) -> super::csv::Sheet {
        let languages: Vec<(String, String)> = self.now.tables.iter().map(|table| (table.language.clone(), table.name.clone())).collect();
        let mut keys = self.keys();
        keys.extend(used.iter().cloned());
        let rows = keys
            .into_iter()
            .map(|key| {
                let texts = languages
                    .iter()
                    .map(|(code, _)| self.get(&key, code).or_else(|| Self::inherited(&key, code)).unwrap_or_default().to_owned())
                    .collect();
                (key, texts)
            })
            .collect();
        super::csv::Sheet { languages, rows }
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.now, previous));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.now, next));
        true
    }

    /// Torna ai file salvati (si può annullare).
    pub fn revert(&mut self) {
        let saved = self.saved.clone();
        let _ = self.change(|state| {
            *state = saved;
            Ok(())
        });
    }

    /// Il testo da scrivere per ogni tabella cambiata: (percorso nel Content, testo).
    pub fn changed_files(&self) -> Vec<(String, String)> {
        self.now
            .tables
            .iter()
            .filter_map(|table| {
                let file = self.files.get(&table.language);
                let saved = self.saved.tables.iter().find(|saved| saved.language == table.language);
                if saved == Some(table) && file.is_some_and(|file| file.saved_text.is_some()) {
                    return None;
                }
                let head = file.and_then(|file| file.saved_text.as_deref()).map_or(NEW_HEADER, header);
                Some((self.file_of(&table.language), format!("{head}{}\n", table.to_ron().trim_end())))
            })
            .collect()
    }

    /// I file sono stati scritti: ora sono loro il punto di partenza.
    pub fn mark_saved(&mut self, written: &[(String, String)]) {
        for (path, text) in written {
            if let Some(table) = self.now.tables.iter().find(|table| self.file_of(&table.language) == *path) {
                let language = table.language.clone();
                self.files.insert(language, LangFile { path: path.clone(), saved_text: Some(text.clone()) });
            }
        }
        self.now.renames.clear();
        self.saved = self.now.clone();
        // I passi di annulla tengono i nomi da aggiornare: dopo il salvataggio
        // non c'è più niente da aggiornare.
        for state in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            state.renames.clear();
        }
    }

    /// Le tabelle sono cambiate su disco: senza modifiche in corso si seguono.
    pub fn follow_files(&mut self) -> bool {
        if self.is_dirty() {
            return false;
        }
        let Ok(fresh) = Self::open(&format!("{}/x.oxloc", self.folder), &self.content.clone()) else { return false };
        if fresh.saved == self.saved && fresh.errors == self.errors {
            return false;
        }
        *self = fresh;
        true
    }

    pub fn content(&self) -> &Path {
        &self.content
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document() -> Document {
        Document::from_files(
            "ui/locale",
            PathBuf::new(),
            vec![
                ("ui/locale/it.oxloc".into(), "// Italiano.\n(language: \"it\", name: \"Italiano\", strings: {\"a.b\": \"Ciao\"})".into()),
                ("ui/locale/en.oxloc".into(), "// English.\n(language: \"en\", name: \"English\", strings: {\"a.b\": \"Hello\", \"c\": \"C\"})".into()),
            ],
        )
    }

    #[test]
    fn english_comes_first_and_edits_undo() {
        let mut doc = document();
        assert_eq!(doc.languages(), ["en", "it"]);
        doc.set("c", "it", Some("Ci".into())).unwrap();
        assert!(doc.is_dirty() && doc.get("c", "it") == Some("Ci"));
        assert!(doc.undo() && !doc.is_dirty() && doc.redo());
        let files = doc.changed_files();
        assert_eq!(files.len(), 1, "only the Italian table changes");
        assert!(files[0].1.starts_with("// Italiano.\n(") && files[0].1.contains("\"c\": \"Ci\""), "{}", files[0].1);
        doc.mark_saved(&files);
        assert!(!doc.is_dirty() && doc.changed_files().is_empty());
    }

    #[test]
    fn renames_chain_and_come_back() {
        let mut doc = document();
        doc.rename("a.b", "a.x").unwrap();
        doc.rename("a.x", "a.y").unwrap();
        assert_eq!(doc.renames(), [("a.b".to_owned(), "a.y".to_owned())]);
        assert_eq!((doc.get("a.y", "en"), doc.get("a.y", "it")), (Some("Hello"), Some("Ciao")));
        assert!(doc.rename("a.y", "c").is_err(), "taken");
        assert!(doc.rename("a.y", "bad key").is_err());
        doc.rename("a.y", "a.b").unwrap();
        assert!(doc.renames().is_empty() && !doc.is_dirty());
        // Una chiave standard rinominata porta con sé i testi standard.
        doc.rename("pause.title", "pause.heading").unwrap();
        assert_eq!(doc.get("pause.heading", "en"), Document::inherited("pause.title", "en"));
        assert!(doc.get("pause.heading", "it").is_some());
    }

    #[test]
    fn languages_and_keys_are_checked() {
        let mut doc = document();
        assert!(doc.add_language("fr", "Français").is_ok());
        assert_eq!(doc.languages(), ["en", "fr", "it"]);
        assert!(doc.add_language("fr", "").is_err() && doc.add_language("French", "").is_err());
        assert_eq!(doc.file_of("fr"), "ui/locale/fr.oxloc");
        assert!(doc.changed_files().iter().any(|(path, text)| path == "ui/locale/fr.oxloc" && text.starts_with(NEW_HEADER)));
        assert!(doc.add_key("c", "").is_err());
        doc.add_key("menu.new", "New").unwrap();
        assert_eq!(doc.get("menu.new", "en"), Some("New"));
        doc.remove(&["menu.new".into(), "c".into()]).unwrap();
        assert!(!doc.keys().contains("c"));
        assert!(valid_language("pt-BR") && valid_language("zh-Hans") && !valid_language("e"));
        assert!(!valid_key("a..b") && !valid_key(".a") && valid_key("hud.ammo_2"));
    }

    #[test]
    fn oxide_strings_are_inherited() {
        assert_eq!(Document::inherited("menu.play", "en"), Some("Play"));
        assert!(Document::inherited("menu.play", "it").is_some());
        assert_eq!(Document::inherited("menu.play", "fr"), None);
    }

    #[test]
    fn unreadable_tables_stay_out() {
        let doc = Document::from_files("l", PathBuf::new(), vec![("l/en.oxloc".into(), "(language: ".into())]);
        assert!(doc.tables().is_empty() && doc.errors.len() == 1);
    }
}
