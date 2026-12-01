//! Asset del progetto visti dal gioco.
//!
//! [`ProjectAssetsPlugin`] sostituisce la sorgente di default dell'`AssetServer`
//! con un lettore che risolve i percorsi logici (quelli di `Content`) tramite il
//! manifest dei processati. Il gioco quindi scrive
//! `asset_server.load("main_sponza/NewSponza_Main_glTF_003.gltf#Scene0")` e
//! riceve il glTF processato, con le texture già in KTX2.
//!
//! I loader restano quelli di Bevy: glTF e KTX2 li sa già leggere.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bevy::asset::io::{
    AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceId, PathStream, Reader,
    VecReader,
};
use bevy::prelude::*;
use oxide_project::manifest::MANIFEST_FILE;
use oxide_project::{Manifest, Project};

/// Argomento da riga di comando con la cartella del progetto. In alternativa
/// si usa la variabile d'ambiente `OXIDE_PROJECT`.
pub const PROJECT_ARG: &str = "--oxide-project";

/// Va aggiunto prima di `AssetPlugin`:
///
/// ```no_run
/// # use bevy::prelude::*;
/// # use oxide_runtime::{OxidePlugins, assets::ProjectAssetsPlugin};
/// App::new().add_plugins(
///     OxidePlugins::new("Gioco")
///         .build()
///         .add_before::<AssetPlugin>(ProjectAssetsPlugin::from_env().unwrap()),
/// );
/// ```
pub struct ProjectAssetsPlugin {
    content: PathBuf,
    imported: PathBuf,
    manifest: Arc<Manifest>,
}

impl ProjectAssetsPlugin {
    /// Apre i processati del progetto in `root`. Serve aver già lanciato `oxide import`.
    pub fn open(root: &Path) -> anyhow::Result<Self> {
        let project = Project::discover(root)?;
        let imported = project.imported_dir();
        let manifest = Manifest::read(&imported.join(MANIFEST_FILE))?;
        Ok(Self { content: project.content_dir(), imported, manifest: Arc::new(manifest) })
    }

    /// Cerca il progetto in `--oxide-project <cartella>`, poi in `OXIDE_PROJECT`,
    /// infine nella cartella corrente.
    pub fn from_env() -> anyhow::Result<Self> {
        let mut args = std::env::args();
        let from_args = args.by_ref().find(|a| a == PROJECT_ARG).and_then(|_| args.next());
        let root = from_args
            .or_else(|| std::env::var("OXIDE_PROJECT").ok())
            .map(PathBuf::from)
            .unwrap_or(std::env::current_dir()?);
        Self::open(&root)
    }

    /// Cartella delle sorgenti: serve solo per confronti con il caricamento non processato.
    pub fn content_dir(&self) -> &Path {
        &self.content
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
}

impl Plugin for ProjectAssetsPlugin {
    fn build(&self, app: &mut App) {
        let imported = self.imported.clone();
        let manifest = self.manifest.clone();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || {
                Box::new(ManifestReader { imported: imported.clone(), manifest: manifest.clone() })
            }),
        );
    }
}

/// Legge i blob elencati nel manifest. In sviluppo sono file nella cache del
/// progetto; nel gioco distribuito lo stesso manifest punterà a intervalli
/// dentro l'archivio.
struct ManifestReader {
    imported: PathBuf,
    manifest: Arc<Manifest>,
}

impl ManifestReader {
    fn logical(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "/")
    }
}

impl AssetReader for ManifestReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        let logical = Self::logical(path);
        let entry =
            self.manifest.get(&logical).ok_or_else(|| AssetReaderError::NotFound(path.into()))?;
        let file = self.imported.join(&entry.blob);
        let bytes = std::fs::read(&file).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => AssetReaderError::NotFound(file),
            _ => AssetReaderError::Io(Arc::new(error)),
        })?;
        Ok(VecReader::new(bytes))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        // I processati non hanno `.meta` di Bevy: le impostazioni sono già applicate.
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
