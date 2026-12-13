//! Asset del progetto visti dal gioco.
//!
//! [`ProjectAssetsPlugin`] sostituisce la sorgente di default dell'`AssetServer`
//! con un lettore che risolve i percorsi logici (quelli di `Content`) tramite il
//! manifest dei processati. Il gioco quindi scrive
//! `asset_server.load("main_sponza/NewSponza_Main_glTF_003.gltf#Scene0")` e
//! riceve il glTF processato, con le texture già in KTX2.
//!
//! I loader restano quelli di Bevy: glTF e KTX2 li sa già leggere.
//!
//! In sviluppo i byte arrivano dai blob in `.oxide/imported`; nel gioco
//! distribuito dall'archivio `<eseguibile>.oxpak` accanto all'eseguibile.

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

/// Argomento da riga di comando con la cartella del progetto. In alternativa
/// si usa la variabile d'ambiente `OXIDE_PROJECT`.
pub const PROJECT_ARG: &str = "--oxide-project";
/// Argomento con il percorso di un archivio `.oxpak` da usare al posto del progetto.
pub const PACK_ARG: &str = "--oxide-pack";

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
    content: Option<PathBuf>,
    backend: Backend,
    /// `[game] start_level` del progetto, o quello scritto nell'archivio.
    start_level: Option<String>,
}

/// Da dove arrivano i byte. L'interfaccia verso Bevy è la stessa.
#[derive(Clone)]
enum Backend {
    /// Sviluppo: blob in `.oxide/imported` elencati nel manifest. Il manifest
    /// si rilegge dopo un reimport ([`ProjectAssets::reload_manifest`]).
    Loose { imported: PathBuf, manifest: Arc<RwLock<Manifest>> },
    /// Gioco distribuito: intervalli dentro l'archivio `.oxpak`.
    Pack(Arc<PackReader>),
}

impl ProjectAssetsPlugin {
    /// Apre i processati del progetto in `root`. Serve aver già lanciato `oxide import`.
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

    /// Apre un archivio scritto da `oxide pack` o `oxide package`.
    pub fn open_pack(path: &Path) -> anyhow::Result<Self> {
        let pack = PackReader::open(path)?;
        Ok(Self { content: None, start_level: pack.index().start_level.clone(), backend: Backend::Pack(Arc::new(pack)) })
    }

    /// In ordine: `--oxide-pack <file>`, `--oxide-project <cartella>`,
    /// `OXIDE_PROJECT`, `<eseguibile>.oxpak` accanto all'eseguibile (il gioco
    /// distribuito), infine il progetto che contiene la cartella corrente.
    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_env_or(None)
    }

    /// Come [`from_env`](Self::from_env), ma prima della cartella corrente prova
    /// `dev_project`. Un gioco ci passa `option_env!("OXIDE_PROJECT")`: la build
    /// di sviluppo trova il progetto anche quando la lancia l'editor senza
    /// argomenti, mentre quella distribuita usa comunque il suo `.oxpak`.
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

    /// Solo se il progetto è indicato in modo esplicito: `--oxide-pack`,
    /// `--oxide-project`, `OXIDE_PROJECT` (l'editor lo imposta) o l'archivio
    /// accanto all'eseguibile. `OxidePlugins` lo usa per attivare da solo gli
    /// asset del progetto senza toccare i giochi che caricano da `assets/`.
    pub fn from_explicit_env() -> Option<anyhow::Result<Self>> {
        let args: Vec<String> = std::env::args().collect();
        let explicit = args.iter().any(|a| a == PACK_ARG || a == PROJECT_ARG)
            || std::env::var_os("OXIDE_PROJECT").is_some()
            || std::env::current_exe().is_ok_and(|exe| exe.with_extension("oxpak").is_file());
        explicit.then(Self::from_env)
    }

    /// Cartella delle sorgenti, solo in sviluppo: serve per confronti con il
    /// caricamento non processato.
    pub fn content_dir(&self) -> Option<&Path> {
        self.content.as_deref()
    }

    /// `true` se gli asset arrivano da un archivio `.oxpak`.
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

/// Letture a intervalli per le pagine di streaming di Facet: dal blob nella
/// cartella dei processati o dalla voce dell'`.oxpak`, senza caricare il file.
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

/// glTF che l'import ha convertito anche in geometria virtualizzata: le loro
/// primitive le disegna Facet.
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

/// Mette `plugin` al posto del `ProjectAssetsPlugin` che `OxidePlugins` può
/// aver aggiunto da solo (senza l'avviso di Bevy sui plugin sostituiti); con
/// `None` lo toglie, per caricare dalle sorgenti.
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

/// Gli asset del progetto visti dai sistemi del gioco (per la ricarica dopo
/// un reimport). Esiste solo se c'è [`ProjectAssetsPlugin`].
#[derive(Resource, Clone)]
pub struct ProjectAssets {
    backend: Backend,
    /// Versione di ogni glTF ricaricato: le istanze lo caricano da
    /// `@<versione>/<percorso>`, un percorso nuovo per l'`AssetServer`, così
    /// glTF, buffer e texture (relative al glTF) arrivano freschi e non dalla
    /// cache. Il lettore toglie il prefisso.
    versions: Arc<RwLock<std::collections::HashMap<String, u64>>>,
    /// Cartella del Content del progetto (solo in sviluppo): ci scrivono i
    /// bake (cubemap delle probe).
    content: Option<PathBuf>,
    start_level: Option<String>,
}

/// `@3/props/sedia.gltf` → `props/sedia.gltf`.
pub fn strip_version(path: &str) -> &str {
    path.strip_prefix('@')
        .and_then(|rest| rest.split_once('/'))
        .filter(|(version, _)| !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()))
        .map_or(path, |(_, rest)| rest)
}

impl ProjectAssets {
    /// Cartella del Content, se il progetto è aperto in sviluppo (non da un `.oxpak`).
    pub fn content_dir(&self) -> Option<&Path> {
        self.content.as_deref()
    }

    /// Rilegge `manifest.json` dopo un reimport. `false` per un archivio
    /// `.oxpak`, che non cambia.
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

    /// Il percorso da cui caricare `logical` adesso: con la versione, se è
    /// stato ricaricato.
    pub fn versioned(&self, logical: &str) -> String {
        match self.versions.read().unwrap().get(logical) {
            Some(version) => format!("@{version}/{logical}"),
            None => logical.to_owned(),
        }
    }

    /// Una versione nuova per `logical`: il prossimo caricamento lo rilegge da disco.
    pub fn bump(&self, logical: &str) {
        *self.versions.write().unwrap().entry(logical.to_owned()).or_default() += 1;
    }

    /// I percorsi logici degli asset che cominciano con `prefix`.
    pub fn list(&self, prefix: &str) -> Vec<String> {
        match &self.backend {
            Backend::Loose { manifest, .. } => {
                manifest.read().unwrap().entries.keys().filter(|p| p.starts_with(prefix)).cloned().collect()
            }
            Backend::Pack(pack) => pack.index().entries.keys().filter(|p| p.starts_with(prefix)).cloned().collect(),
        }
    }

    /// Il livello con cui parte il gioco fuori dall'editor (`[game] start_level`).
    pub fn start_level(&self) -> Option<&str> {
        self.start_level.as_deref()
    }

    /// I byte processati di un asset, subito (senza l'`AssetServer`).
    pub fn read(&self, logical: &str) -> anyhow::Result<Vec<u8>> {
        ManifestReader { backend: self.backend.clone() }.bytes(Path::new(logical)).map_err(|error| anyhow::anyhow!("{logical}: {error}"))
    }

    /// `true` se il percorso logico è fra gli asset del progetto.
    pub fn contains(&self, logical: &str) -> bool {
        match &self.backend {
            Backend::Loose { manifest, .. } => manifest.read().unwrap().get(logical).is_some(),
            Backend::Pack(pack) => pack.get(logical).is_some(),
        }
    }
}

/// Risolve i percorsi logici con il manifest (sviluppo) o con il TOC
/// dell'archivio (gioco distribuito).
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
