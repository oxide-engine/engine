//! Project assets as the game sees them.
//!
//! [`ProjectAssetsPlugin`] replaces the default source of the `AssetServer`
//! with a reader that resolves logical paths (those of `Content`) through the
//! manifest of the processed files. The game therefore writes
//! `asset_server.load("main_sponza/NewSponza_Main_glTF_003.gltf#Scene0")` and
//! receives the processed glTF, with the textures already in KTX2.
//!
//! The loaders stay Bevy's: it already knows how to read glTF and KTX2.
//!
//! In development the bytes come from the blobs in `.oxide/imported`; in the
//! shipped game from the archive `<executable>.oxpak` next to the executable.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use bevy::asset::io::{
    AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceId, PathStream, Reader,
    VecReader,
};
use bevy::prelude::*;
use oxide_project::manifest::MANIFEST_FILE;
use oxide_project::pack::PackReader;
use oxide_project::{Manifest, Project};

/// Command-line argument with the project folder. Alternatively
/// the environment variable `OXIDE_PROJECT` is used.
pub const PROJECT_ARG: &str = "--oxide-project";
/// Argument with the path of an `.oxpak` archive to use in place of the project.
pub const PACK_ARG: &str = "--oxide-pack";

/// It must be added before `AssetPlugin`:
///
/// ```no_run
/// # use bevy::prelude::*;
/// # use oxide_runtime::{OxidePlugins, assets::ProjectAssetsPlugin};
/// App::new().add_plugins(
///     OxidePlugins::new("Game")
///         .build()
///         .add_before::<AssetPlugin>(ProjectAssetsPlugin::from_env().unwrap()),
/// );
/// ```
pub struct ProjectAssetsPlugin {
    content: Option<PathBuf>,
    backend: Backend,
    /// `[game] start_level` of the project, or the one written in the archive.
    start_level: Option<String>,
}

/// Where the bytes come from. The interface towards Bevy is the same.
#[derive(Clone)]
enum Backend {
    /// Development: blobs in `.oxide/imported` listed in the manifest. The manifest
    /// is read again after a reimport ([`ProjectAssets::reload_manifest`]).
    Loose { imported: PathBuf, manifest: Arc<RwLock<Manifest>> },
    /// Shipped game: ranges inside the `.oxpak` archive.
    Pack(Arc<PackReader>),
}

impl ProjectAssetsPlugin {
    /// Opens the processed files of the project in `root`. `oxide import` must have been run already.
    pub fn open(root: &Path) -> anyhow::Result<Self> {
        let project = Project::discover(root)?;
        let imported = project.imported_dir();
        let manifest = Manifest::read(&imported.join(MANIFEST_FILE))?;
        Ok(Self {
            start_level: project.config.game.start_level.clone(),
            content: Some(project.content_dir()),
            backend: Backend::Loose { imported, manifest: Arc::new(RwLock::new(manifest)) },
        })
    }

    /// Opens an archive written by `oxide pack` or `oxide package`.
    pub fn open_pack(path: &Path) -> anyhow::Result<Self> {
        let pack = PackReader::open(path)?;
        Ok(Self { content: None, start_level: pack.index().start_level.clone(), backend: Backend::Pack(Arc::new(pack)) })
    }

    /// In order: `--oxide-pack <file>`, `--oxide-project <folder>`,
    /// `OXIDE_PROJECT`, `<executable>.oxpak` next to the executable (the shipped
    /// game), finally the project that contains the current folder.
    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_env_or(None)
    }

    /// Like [`from_env`](Self::from_env), but before the current folder it tries
    /// `dev_project`. A game passes `option_env!("OXIDE_PROJECT")` to it: the development
    /// build finds the project even when the editor launches it with no
    /// arguments, while the shipped one still uses its own `.oxpak`.
    pub fn from_env_or(dev_project: Option<&str>) -> anyhow::Result<Self> {
        let args: Vec<String> = std::env::args().collect();
        let arg = |name: &str| {
            args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(PathBuf::from)
        };
        if let Some(pack) = arg(PACK_ARG) {
            return Self::open_pack(&pack);
        }
        if let Some(root) = arg(PROJECT_ARG).or_else(|| std::env::var_os("OXIDE_PROJECT").map(PathBuf::from)) {
            return Self::open(&root);
        }
        if let Ok(exe) = std::env::current_exe() {
            let shipped = exe.with_extension("oxpak");
            if shipped.is_file() {
                return Self::open_pack(&shipped);
            }
        }
        if let Some(root) = dev_project {
            return Self::open(Path::new(root));
        }
        Self::open(&std::env::current_dir()?)
    }

    /// Only if the project is given explicitly: `--oxide-pack`,
    /// `--oxide-project`, `OXIDE_PROJECT` (the editor sets it) or the archive
    /// next to the executable. `OxidePlugins` uses it to turn on the project
    /// assets by itself without touching games that load from `assets/`.
    pub fn from_explicit_env() -> Option<anyhow::Result<Self>> {
        let args: Vec<String> = std::env::args().collect();
        let explicit = args.iter().any(|a| a == PACK_ARG || a == PROJECT_ARG)
            || std::env::var_os("OXIDE_PROJECT").is_some()
            || std::env::current_exe().is_ok_and(|exe| exe.with_extension("oxpak").is_file());
        explicit.then(Self::from_env)
    }

    /// Folder of the sources, development only: needed for comparisons with the
    /// unprocessed loading.
    pub fn content_dir(&self) -> Option<&Path> {
        self.content.as_deref()
    }

    /// `true` if the assets come from an `.oxpak` archive.
    pub fn is_pack(&self) -> bool {
        matches!(self.backend, Backend::Pack(_))
    }
}

impl Plugin for ProjectAssetsPlugin {
    fn build(&self, app: &mut App) {
        let backend = self.backend.clone();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || Box::new(ManifestReader { backend: backend.clone() })),
        );
        app.insert_resource(ProjectAssets {
            backend: self.backend.clone(),
            versions: Default::default(),
            content: self.content.clone(),
            start_level: self.start_level.clone(),
        });
        #[cfg(feature = "render")]
        app.insert_resource(facet_sources(&self.backend)).insert_resource(oxide_render::facet::FacetPageSource(
            std::sync::Arc::new(ProjectPageReader { backend: self.backend.clone() }),
        ));
    }
}

/// Range reads for Facet's streaming pages: from the blob in the
/// processed folder or from the `.oxpak` entry, without loading the file.
#[cfg(feature = "render")]
struct ProjectPageReader {
    backend: Backend,
}

#[cfg(feature = "render")]
impl oxide_render::facet::FacetPageReader for ProjectPageReader {
    fn read_range(&self, path: &str, offset: u64, len: u64) -> std::io::Result<Vec<u8>> {
        let logical = strip_version(path);
        let not_found = || std::io::Error::new(std::io::ErrorKind::NotFound, logical.to_owned());
        match &self.backend {
            Backend::Loose { imported, manifest } => {
                let blob = {
                    let manifest = manifest.read().map_err(|_| std::io::Error::other("manifest"))?;
                    manifest.get(logical).ok_or_else(not_found)?.blob.clone()
                };
                let file = std::fs::File::open(imported.join(blob))?;
                let mut bytes = vec![0; len as usize];
                let mut done = 0;
                while done < bytes.len() {
                    let n = std::os::windows::fs::FileExt::seek_read(&file, &mut bytes[done..], offset + done as u64)?;
                    if n == 0 {
                        return Err(std::io::ErrorKind::UnexpectedEof.into());
                    }
                    done += n;
                }
                Ok(bytes)
            }
            Backend::Pack(pack) => pack.read_range(pack.get(logical).ok_or_else(not_found)?, offset, len),
        }
    }
}

/// glTFs that the import also converted to virtualized geometry: their
/// primitives are drawn by Facet.
#[cfg(feature = "render")]
fn facet_sources(backend: &Backend) -> oxide_render::facet::FacetSources {
    let paths: Vec<String> = match backend {
        Backend::Loose { manifest, .. } => {
            manifest.read().map(|m| m.entries.keys().cloned().collect()).unwrap_or_default()
        }
        Backend::Pack(pack) => pack.index().entries.keys().cloned().collect(),
    };
    oxide_render::facet::FacetSources(
        paths.iter().filter_map(|p| p.strip_suffix(".facet")).map(str::to_owned).collect(),
    )
}

/// Puts `plugin` in place of the `ProjectAssetsPlugin` that `OxidePlugins` may
/// have added by itself (without Bevy's warning about replaced plugins); with
/// `None` it removes it, to load from the sources.
pub fn use_project_assets(
    group: bevy::app::PluginGroupBuilder,
    plugin: Option<ProjectAssetsPlugin>,
) -> bevy::app::PluginGroupBuilder {
    let group = if group.contains::<ProjectAssetsPlugin>() { group.disable::<ProjectAssetsPlugin>() } else { group };
    match plugin {
        Some(plugin) => group.add_before::<AssetPlugin>(plugin),
        None => group,
    }
}

/// The project assets as the game's systems see them (for reloading after
/// a reimport). It exists only if [`ProjectAssetsPlugin`] is present.
#[derive(Resource, Clone)]
pub struct ProjectAssets {
    backend: Backend,
    /// Version of every reloaded glTF: instances load it from
    /// `@<version>/<path>`, a new path for the `AssetServer`, so
    /// glTF, buffers and textures (relative to the glTF) arrive fresh and not from the
    /// cache. The reader strips the prefix.
    versions: Arc<RwLock<std::collections::HashMap<String, u64>>>,
    /// Content folder of the project (development only): the
    /// bakes (probe cubemaps) are written there.
    content: Option<PathBuf>,
    start_level: Option<String>,
}

/// `@3/props/chair.gltf` → `props/chair.gltf`.
pub fn strip_version(path: &str) -> &str {
    path.strip_prefix('@')
        .and_then(|rest| rest.split_once('/'))
        .filter(|(version, _)| !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()))
        .map_or(path, |(_, rest)| rest)
}

impl ProjectAssets {
    /// Content folder, if the project is open in development (not from an `.oxpak`).
    pub fn content_dir(&self) -> Option<&Path> {
        self.content.as_deref()
    }

    /// The glTFs that have Facet data in the manifest as it is now.
    #[cfg(feature = "render")]
    pub fn facet_sources(&self) -> oxide_render::facet::FacetSources {
        facet_sources(&self.backend)
    }

    /// Reads `manifest.json` again after a reimport. `false` for an `.oxpak`
    /// archive, which does not change.
    pub fn reload_manifest(&self) -> anyhow::Result<bool> {
        match &self.backend {
            Backend::Loose { imported, manifest } => {
                let fresh = Manifest::read(&imported.join(MANIFEST_FILE))?;
                *manifest.write().unwrap() = fresh;
                Ok(true)
            }
            Backend::Pack(_) => Ok(false),
        }
    }

    /// The path to load `logical` from now: with the version, if it
    /// was reloaded.
    pub fn versioned(&self, logical: &str) -> String {
        match self.versions.read().unwrap().get(logical) {
            Some(version) => format!("@{version}/{logical}"),
            None => logical.to_owned(),
        }
    }

    /// A new version for `logical`: the next load reads it again from disk.
    pub fn bump(&self, logical: &str) {
        *self.versions.write().unwrap().entry(logical.to_owned()).or_default() += 1;
    }

    /// The processed file behind a logical path: another name means other
    /// bytes. In an archive, which does not change, it is the path itself.
    pub fn blob(&self, logical: &str) -> Option<String> {
        match &self.backend {
            Backend::Loose { manifest, .. } => manifest.read().unwrap().get(logical).map(|entry| entry.blob.clone()),
            Backend::Pack(pack) => pack.get(logical).map(|_| logical.to_owned()),
        }
    }

    /// The logical paths of the assets that begin with `prefix`.
    pub fn list(&self, prefix: &str) -> Vec<String> {
        match &self.backend {
            Backend::Loose { manifest, .. } => {
                manifest.read().unwrap().entries.keys().filter(|p| p.starts_with(prefix)).cloned().collect()
            }
            Backend::Pack(pack) => pack.index().entries.keys().filter(|p| p.starts_with(prefix)).cloned().collect(),
        }
    }

    /// The level the game starts with outside the editor (`[game] start_level`).
    pub fn start_level(&self) -> Option<&str> {
        self.start_level.as_deref()
    }

    /// The project's console variables, if the assets come from an archive: a shipped game
    /// has no project file.
    pub(crate) fn packed_cvars(&self) -> Vec<(String, String)> {
        match &self.backend {
            Backend::Loose { .. } => Vec::new(),
            Backend::Pack(pack) => pack.index().cvars.clone(),
        }
    }

    /// The processed bytes of an asset, right away (without the `AssetServer`).
    pub fn read(&self, logical: &str) -> anyhow::Result<Vec<u8>> {
        ManifestReader { backend: self.backend.clone() }.bytes(Path::new(logical)).map_err(|error| anyhow::anyhow!("{logical}: {error}"))
    }

    /// `true` if the logical path is among the project's assets.
    pub fn contains(&self, logical: &str) -> bool {
        match &self.backend {
            Backend::Loose { manifest, .. } => manifest.read().unwrap().get(logical).is_some(),
            Backend::Pack(pack) => pack.get(logical).is_some(),
        }
    }
}

/// Resolves logical paths with the manifest (development) or with the TOC
/// of the archive (shipped game).
struct ManifestReader {
    backend: Backend,
}

impl ManifestReader {
    fn logical(path: &Path) -> String {
        strip_version(&path.to_string_lossy().replace('\\', "/")).to_owned()
    }

    fn bytes(&self, path: &Path) -> Result<Vec<u8>, AssetReaderError> {
        let logical = Self::logical(path);
        let not_found = || AssetReaderError::NotFound(path.into());
        let io = |error: std::io::Error| AssetReaderError::Io(Arc::new(error));
        match &self.backend {
            Backend::Loose { imported, manifest } => {
                let blob = manifest.read().unwrap().get(&logical).ok_or_else(not_found)?.blob.clone();
                std::fs::read(imported.join(blob)).map_err(io)
            }
            Backend::Pack(pack) => pack.read(pack.get(&logical).ok_or_else(not_found)?).map_err(io),
        }
    }
}

impl AssetReader for ManifestReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        Ok(VecReader::new(self.bytes(path)?))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        // The processed files have no Bevy `.meta`: the settings are already applied.
        Err::<VecReader, _>(AssetReaderError::NotFound(path.into()))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        Err(AssetReaderError::NotFound(path.into()))
    }

    async fn is_directory<'a>(&'a self, _path: &'a Path) -> Result<bool, AssetReaderError> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_stripped() {
        assert_eq!(strip_version("@3/props/chair.gltf"), "props/chair.gltf");
        assert_eq!(strip_version("props/chair.gltf"), "props/chair.gltf");
        assert_eq!(strip_version("@x/props/a.gltf"), "@x/props/a.gltf");
        assert_eq!(strip_version("@/a.gltf"), "@/a.gltf");
    }
}
