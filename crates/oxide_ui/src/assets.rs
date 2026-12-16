//! UI assets (`.oxui`, `.oxtheme`, `.oxloc`) and where they are found.
//!
//! The files live in the project's Content: the import copies them as they are and
//! the editor, when they change, asks the game to reload them (hot reload).
//! Each file can also have a copy embedded in the executable
//! ([`UiAppExt::embed_ui_file`]): it applies when the Content does not have it (game
//! launched without a project, tests). Oxide's default theme, fonts and strings
//! and the standard screens are embedded this way.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use bevy::asset::io::Reader;
use bevy::asset::io::embedded::EmbeddedAssetRegistry;
use bevy::asset::{AssetLoader, AssetPath, LoadContext};
use bevy::prelude::*;
use oxide_protocol::ui::{LOCALE_EXTENSION, StringTable, THEME_EXTENSION, Theme, UI_EXTENSION, UiDocument};

/// A `.oxui` that has been read. A syntax error does not make loading fail:
/// it stays in the asset, so the editor preview shows it and the game keeps
/// the last good version.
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

/// Function that says whether a logical path exists in the project's Content.
pub type ContentExists = Arc<dyn Fn(&str) -> bool + Send + Sync>;
/// Function that lists the logical Content paths that start with a prefix.
pub type ContentList = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// Where to get the UI files. `oxide_runtime` connects the project's
/// Content; without a project the embedded copies apply.
#[derive(Resource, Clone, Default)]
pub struct UiContent {
    exists: Option<ContentExists>,
    list: Option<ContentList>,
    embedded: Arc<RwLock<HashSet<String>>>,
}

/// Prefix of the embedded copies in the `embedded://` source.
const EMBEDDED_ROOT: &str = "oxide_ui/content";

impl UiContent {
    /// Connects the project's Content.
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

    /// `true` if the file exists (in the Content or embedded).
    pub fn contains(&self, logical: &str) -> bool {
        self.in_project(logical) || self.is_embedded(logical)
    }

    /// The path to load a Content file from:
    /// - in the project's Content, if present (imported PNG/JPEG images
    ///   become `.ktx2`);
    /// - otherwise the embedded copy;
    /// - otherwise the path as it is (Bevy's `assets` folder).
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

    /// The files of the Content (and embedded) that start with `prefix`.
    pub fn list(&self, prefix: &str) -> Vec<String> {
        let mut out: Vec<String> = self.list.as_ref().map(|list| list(prefix)).unwrap_or_default();
        out.extend(self.embedded.read().unwrap().iter().filter(|p| p.starts_with(prefix)).cloned());
        out.sort();
        out.dedup();
        out
    }

    /// The logical path of an `AssetPath` loaded with [`resolve`](Self::resolve).
    pub fn logical(path: &AssetPath) -> String {
        let text = path.path().to_string_lossy().replace('\\', "/");
        let text = text.strip_prefix(&format!("{EMBEDDED_ROOT}/")).map(str::to_owned).unwrap_or(text);
        // The versions of the reloaded files (`@3/…`) of the project's reader.
        match text.strip_prefix('@').and_then(|rest| rest.split_once('/')) {
            Some((version, rest)) if version.bytes().all(|b| b.is_ascii_digit()) => rest.to_owned(),
            _ => text,
        }
    }
}

/// Embeds UI files in the executable.
pub trait UiAppExt {
    /// `logical` is the path in the Content (`"ui/hud.oxui"`). If the project's
    /// Content has the same file, that one wins (editable live).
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

/// The theme, fonts, strings and screens that Oxide embeds.
pub(crate) fn embed_builtin(app: &mut App) {
    for (path, text) in crate::builtin::TEXT_FILES {
        app.embed_ui_file(path, text.as_bytes().to_vec());
    }
    for (path, bytes) in crate::builtin::BINARY_FILES {
        app.embed_ui_file(path, bytes.to_vec());
    }
}

/// Path with normal slashes, without `./`.
pub fn normalize(path: &str) -> String {
    let path = path.replace('\\', "/");
    Path::new(&path).to_string_lossy().trim_start_matches("./").to_owned()
}
