//! Asset della UI (`.oxui`, `.oxtheme`, `.oxloc`) e dove si trovano.
//!
//! I file stanno nel Content del progetto: l'import li copia così come sono e
//! l'editor, quando cambiano, chiede al gioco di ricaricarli (hot reload).
//! Ogni file può avere anche una copia incorporata nell'eseguibile
//! ([`UiAppExt::embed_ui_file`]): vale quando il Content non ce l'ha (gioco
//! lanciato senza progetto, test). Il tema, i font e le stringhe predefiniti
//! di Oxide e le schermate standard sono incorporati così.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use bevy::asset::io::Reader;
use bevy::asset::io::embedded::EmbeddedAssetRegistry;
use bevy::asset::{AssetLoader, AssetPath, LoadContext};
use bevy::prelude::*;
use oxide_protocol::ui::{LOCALE_EXTENSION, StringTable, THEME_EXTENSION, Theme, UI_EXTENSION, UiDocument};

/// Un `.oxui` letto. Un errore di sintassi non fa fallire il caricamento:
/// resta nell'asset, così l'anteprima dell'editor lo mostra e il gioco tiene
/// l'ultima versione buona.
#[derive(Asset, TypePath, Debug, Clone)]
pub struct UiDocumentAsset {
    pub document: Result<UiDocument, String>,
}

#[derive(Asset, TypePath, Debug, Clone)]
pub struct UiThemeAsset(pub Theme);

#[derive(Asset, TypePath, Debug, Clone)]
pub struct StringTableAsset(pub StringTable);

fn invalid(err: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, err)
}

async fn read_text(reader: &mut dyn Reader) -> Result<String, std::io::Error> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).await?;
    String::from_utf8(bytes).map_err(invalid)
}

#[derive(Default, TypePath)]
pub struct UiDocumentLoader;

impl AssetLoader for UiDocumentLoader {
    type Asset = UiDocumentAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<UiDocumentAsset, Self::Error> {
        let text = read_text(reader).await?;
        Ok(UiDocumentAsset { document: UiDocument::from_ron(&text) })
    }

    fn extensions(&self) -> &[&str] {
        &[UI_EXTENSION]
    }
}

#[derive(Default, TypePath)]
pub struct UiThemeLoader;

impl AssetLoader for UiThemeLoader {
    type Asset = UiThemeAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<UiThemeAsset, Self::Error> {
        let text = read_text(reader).await?;
        Theme::from_ron(&text).map(UiThemeAsset).map_err(invalid)
    }

    fn extensions(&self) -> &[&str] {
        &[THEME_EXTENSION]
    }
}

#[derive(Default, TypePath)]
pub struct StringTableLoader;

impl AssetLoader for StringTableLoader {
    type Asset = StringTableAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), load: &mut LoadContext<'_>) -> Result<StringTableAsset, Self::Error> {
        let text = read_text(reader).await?;
        let mut table = StringTable::from_ron(&text).map_err(invalid)?;
        if table.language.is_empty() {
            // `ui/locale/it.oxloc` → `it`.
            table.language = load.path().path().file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        }
        Ok(StringTableAsset(table))
    }

    fn extensions(&self) -> &[&str] {
        &[LOCALE_EXTENSION]
    }
}

/// Funzione che dice se un percorso logico esiste nel Content del progetto.
pub type ContentExists = Arc<dyn Fn(&str) -> bool + Send + Sync>;
/// Funzione che elenca i percorsi logici del Content che cominciano con un prefisso.
pub type ContentList = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// Dove prendere i file della UI. `oxide_runtime` collega il Content del
/// progetto; senza progetto valgono le copie incorporate.
#[derive(Resource, Clone, Default)]
pub struct UiContent {
    exists: Option<ContentExists>,
    list: Option<ContentList>,
    embedded: Arc<RwLock<HashSet<String>>>,
}

/// Prefisso delle copie incorporate nella sorgente `embedded://`.
const EMBEDDED_ROOT: &str = "oxide_ui/content";

impl UiContent {
    /// Collega il Content del progetto.
    pub fn set_project(&mut self, exists: ContentExists, list: ContentList) {
        self.exists = Some(exists);
        self.list = Some(list);
    }

    pub fn has_project(&self) -> bool {
        self.exists.is_some()
    }

    fn in_project(&self, logical: &str) -> bool {
        self.exists.as_ref().is_some_and(|exists| exists(logical))
    }

    pub fn is_embedded(&self, logical: &str) -> bool {
        self.embedded.read().unwrap().contains(logical)
    }

    /// `true` se il file c'è (nel Content o incorporato).
    pub fn contains(&self, logical: &str) -> bool {
        self.in_project(logical) || self.is_embedded(logical)
    }

    /// Il percorso da cui caricare un file del Content:
    /// - nel Content del progetto, se c'è (le immagini PNG/JPEG importate
    ///   diventano `.ktx2`);
    /// - altrimenti la copia incorporata;
    /// - altrimenti il percorso così com'è (cartella `assets` di Bevy).
    pub fn resolve(&self, logical: &str) -> AssetPath<'static> {
        let logical = logical.trim_start_matches('/');
        if self.in_project(logical) {
            return AssetPath::from(logical.to_owned());
        }
        if let Some((stem, ext)) = logical.rsplit_once('.')
            && matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg")
        {
            let ktx2 = format!("{stem}.ktx2");
            if self.in_project(&ktx2) {
                return AssetPath::from(ktx2);
            }
        }
        if self.is_embedded(logical) {
            return AssetPath::from(format!("embedded://{EMBEDDED_ROOT}/{logical}"));
        }
        AssetPath::from(logical.to_owned())
    }

    /// I file del Content (e incorporati) che cominciano con `prefix`.
    pub fn list(&self, prefix: &str) -> Vec<String> {
        let mut out: Vec<String> = self.list.as_ref().map(|list| list(prefix)).unwrap_or_default();
        out.extend(self.embedded.read().unwrap().iter().filter(|p| p.starts_with(prefix)).cloned());
        out.sort();
        out.dedup();
        out
    }

    /// Il percorso logico di un `AssetPath` caricato con [`resolve`](Self::resolve).
    pub fn logical(path: &AssetPath) -> String {
        let text = path.path().to_string_lossy().replace('\\', "/");
        let text = text.strip_prefix(&format!("{EMBEDDED_ROOT}/")).map(str::to_owned).unwrap_or(text);
        // Le versioni dei file ricaricati (`@3/…`) del lettore del progetto.
        match text.strip_prefix('@').and_then(|rest| rest.split_once('/')) {
            Some((version, rest)) if version.bytes().all(|b| b.is_ascii_digit()) => rest.to_owned(),
            _ => text,
        }
    }
}

/// Incorpora file della UI nell'eseguibile.
pub trait UiAppExt {
    /// `logical` è il percorso nel Content (`"ui/hud.oxui"`). Se il Content
    /// del progetto ha lo stesso file, vince quello (modificabile dal vivo).
    fn embed_ui_file(&mut self, logical: &str, bytes: impl Into<Vec<u8>>) -> &mut Self;
}

impl UiAppExt for App {
    fn embed_ui_file(&mut self, logical: &str, bytes: impl Into<Vec<u8>>) -> &mut Self {
        let registry = self.world_mut().get_resource_or_init::<EmbeddedAssetRegistry>();
        let asset_path = PathBuf::from(EMBEDDED_ROOT).join(logical);
        registry.insert_asset(PathBuf::from(logical), &asset_path, bytes.into());
        let content = self.world_mut().get_resource_or_init::<UiContent>();
        content.embedded.write().unwrap().insert(logical.to_owned());
        self
    }
}

/// Il tema, i font, le stringhe e le schermate che Oxide incorpora.
pub(crate) fn embed_builtin(app: &mut App) {
    for (path, text) in crate::builtin::TEXT_FILES {
        app.embed_ui_file(path, text.as_bytes().to_vec());
    }
    for (path, bytes) in crate::builtin::BINARY_FILES {
        app.embed_ui_file(path, bytes.to_vec());
    }
}

/// Percorso con le barre normali, senza `./`.
pub fn normalize(path: &str) -> String {
    let path = path.replace('\\', "/");
    Path::new(&path).to_string_lossy().trim_start_matches("./").to_owned()
}
