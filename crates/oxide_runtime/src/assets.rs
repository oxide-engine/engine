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
#[cfg(feature = "render")]
use oxide_render::texture_streaming::StreamedTextures;
#[cfg(feature = "render")]
use oxide_render::virtual_texture::stream::VirtualTextures;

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
    /// `[game] compile_shaders_first`.
    compile_shaders_first: bool,
    /// Where the shaders that the game asks for are written, in development.
    shaders: Option<PathBuf>,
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
            compile_shaders_first: project.config.game.compile_shaders_first == Some(true),
            shaders: Some(project.shaders_dir()),
            content: Some(project.content_dir()),
            backend: Backend::Loose { imported, manifest: Arc::new(RwLock::new(manifest)) },
        })
    }

    /// Opens an archive written by `oxide pack` or `oxide package`.
    pub fn open_pack(path: &Path) -> anyhow::Result<Self> {
        let pack = PackReader::open(path)?;
        Ok(Self { content: None, start_level: pack.index().start_level.clone(), compile_shaders_first: pack.index().compile_shaders_first, shaders: None, backend: Backend::Pack(Arc::new(pack)) })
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
        #[cfg(feature = "render")]
        let (streamed, tiled) = {
            app.init_resource::<StreamedTextures>().init_resource::<VirtualTextures>();
            let tiled = app.world().resource::<VirtualTextures>().clone();
            tiled.set_tiled(tiled_textures(&self.backend));
            (app.world().resource::<StreamedTextures>().clone(), tiled)
        };
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || {
                Box::new(ManifestReader {
                    backend: backend.clone(),
                    #[cfg(feature = "render")]
                    streamed: streamed.clone(),
                    #[cfg(feature = "render")]
                    tiled: tiled.clone(),
                })
            }),
        );
        app.insert_resource(ProjectAssets {
            backend: self.backend.clone(),
            versions: Default::default(),
            content: self.content.clone(),
            start_level: self.start_level.clone(),
            compile_shaders_first: self.compile_shaders_first,
            shaders: self.shaders.clone(),
        });
        #[cfg(feature = "render")]
        if let Some(fields) = ready_fields(&self.backend) {
            app.insert_resource(fields);
        }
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
        let texture = oxide_project::streamed_texture(logical);
        read_range(&self.backend, texture.as_deref().unwrap_or(logical), offset, len)
    }
}

/// Some bytes of a file, without reading the rest of it.
fn read_range(backend: &Backend, logical: &str, offset: u64, len: u64) -> std::io::Result<Vec<u8>> {
    let not_found = || std::io::Error::new(std::io::ErrorKind::NotFound, logical.to_owned());
    match backend {
        Backend::Loose { imported, manifest } => {
            let blob = {
                let manifest = manifest.read().map_err(|_| std::io::Error::other("manifest"))?;
                manifest.get(logical).ok_or_else(not_found)?.blob.clone()
            };
            let file = std::fs::File::open(imported.join(blob))?;
            let mut bytes = vec![0; len as usize];
            let mut done = 0;
            while done < bytes.len() {
                let n = oxide_project::pack::read_at(&file, &mut bytes[done..], offset + done as u64)?;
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

/// glTFs that the import also converted to virtualized geometry: their
/// primitives are drawn by Facet.
#[cfg(feature = "render")]
fn facet_sources(backend: &Backend) -> oxide_render::facet::FacetSources {
    oxide_render::facet::FacetSources(
        processed_paths(backend).iter().filter_map(|p| p.strip_suffix(".facet")).map(str::to_owned).collect(),
    )
}

/// The distance fields of the models that came with a packaged game.
#[cfg(feature = "render")]
fn ready_fields(backend: &Backend) -> Option<oxide_render::patina::sdf::ReadyFields> {
    let Backend::Pack(pack) = backend else { return None };
    let entry = pack.get(oxide_project::pack::FIELDS_ASSET)?.clone();
    let pack = pack.clone();
    let book = oxide_render::patina::core::made::Book::open(move |at, len| pack.read_range(&entry, at, len).ok())?;
    Some(oxide_render::patina::sdf::ReadyFields(Arc::new(book)))
}

/// The textures whose large levels the import cut into tiles.
#[cfg(feature = "render")]
fn tiled_textures(backend: &Backend) -> Vec<String> {
    let paths = processed_paths(backend);
    paths.iter().filter_map(|path| path.strip_suffix(oxide_project::VIRTUAL_TEXTURE)).map(|stem| format!("{stem}.ktx2")).collect()
}

/// The logical paths of all the processed files.
#[cfg(feature = "render")]
fn processed_paths(backend: &Backend) -> Vec<String> {
    match backend {
        Backend::Loose { manifest, .. } => {
            manifest.read().map(|m| m.entries.keys().cloned().collect()).unwrap_or_default()
        }
        Backend::Pack(pack) => pack.index().entries.keys().cloned().collect(),
    }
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
    compile_shaders_first: bool,
    shaders: Option<PathBuf>,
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

    /// The textures (`a.ktx2`) that have tiles in the manifest as it is now.
    #[cfg(feature = "render")]
    pub fn tiled_textures(&self) -> Vec<String> {
        tiled_textures(&self.backend)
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

    /// The names under which the textures in `paths` are loaded by the models that use
    /// them: a texture that changed is to be loaded again under those too.
    #[cfg(feature = "render")]
    pub(crate) fn streamed_names(streamed: &StreamedTextures, tiled: Vec<String>, paths: &[String]) -> Vec<String> {
        streamed.paths().into_iter().chain(tiled).filter(|name| paths.contains(&logical(Path::new(name)))).collect()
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

    /// The shaders are compiled before the start level is seen (`[game] compile_shaders_first`).
    pub fn compile_shaders_first(&self) -> bool {
        self.compile_shaders_first
    }

    /// The folder of the shaders that the game asks for, in development.
    pub fn shaders_dir(&self) -> Option<&Path> {
        self.shaders.as_deref()
    }

    /// The project's console variables, for every quality level and for each, if the assets
    /// come from an archive: a shipped game has no project file.
    pub(crate) fn packed_cvars(&self) -> (Vec<(String, String)>, oxide_project::cvars::LevelValues) {
        match &self.backend {
            Backend::Loose { .. } => default(),
            Backend::Pack(pack) => (pack.index().cvars.clone(), pack.index().scalability.clone()),
        }
    }

    /// The processed bytes of an asset, right away (without the `AssetServer`).
    pub fn read(&self, logical: &str) -> anyhow::Result<Vec<u8>> {
        read_whole(&self.backend, Path::new(logical)).map_err(|error| anyhow::anyhow!("{logical}: {error}"))
    }

    /// `len` bytes of a file from `offset`.
    pub fn read_range(&self, logical: &str, offset: u64, len: u64) -> std::io::Result<Vec<u8>> {
        read_range(&self.backend, logical, offset, len)
    }

    /// The text of a level. In a project it is the file in the Content, where its tiles are read
    /// too, and not its last import: after a `git pull` the two would not go together.
    pub fn read_level(&self, level: &str) -> anyhow::Result<String> {
        let bytes = match &self.content {
            Some(content) => std::fs::read(content.join(level)).map_err(|error| anyhow::anyhow!("{level}: {error}"))?,
            None => self.read(level)?,
        };
        Ok(String::from_utf8(bytes)?)
    }

    /// `true` if the logical path is among the project's assets.
    pub fn contains(&self, logical: &str) -> bool {
        match &self.backend {
            Backend::Loose { manifest, .. } => manifest.read().unwrap().get(logical).is_some(),
            Backend::Pack(pack) => pack.get(logical).is_some(),
        }
    }
}

/// The largest side of a texture that any GPU of ours takes: of a larger virtual texture, who
/// does not read the tiles gets the first level that fits.
#[cfg(feature = "render")]
const MAX_TEXTURE_SIDE: u32 = 16384;

/// Resolves logical paths with the manifest (development) or with the TOC
/// of the archive (shipped game).
struct ManifestReader {
    backend: Backend,
    /// The textures that load with their small mips alone.
    #[cfg(feature = "render")]
    streamed: StreamedTextures,
    /// The ones whose large mips are in tiles.
    #[cfg(feature = "render")]
    tiled: VirtualTextures,
}

/// The logical path of an asset, whatever version of it is asked for.
fn logical(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let path = strip_version(&path);
    oxide_project::streamed_texture(path).unwrap_or_else(|| path.to_owned())
}

const PREVIEW_PREFIX: &str = ".preview/";

fn read_whole(backend: &Backend, path: &Path) -> Result<Vec<u8>, AssetReaderError> {
    let logical = logical(path);
    let not_found = || AssetReaderError::NotFound(path.into());
    let io = |error: std::io::Error| AssetReaderError::Io(Arc::new(error));
    match backend {
        Backend::Loose { imported, manifest } => {
            // A clip that the editor prepared for the preview: it is no asset of the project.
            if let Some(file) = logical.strip_prefix(PREVIEW_PREFIX) {
                let folder = imported.parent().unwrap_or(imported).join("preview");
                return std::fs::read(folder.join(file)).map_err(io);
            }
            let blob = manifest.read().unwrap().get(&logical).ok_or_else(not_found)?.blob.clone();
            std::fs::read(imported.join(blob)).map_err(io)
        }
        Backend::Pack(pack) => pack.read(pack.get(&logical).ok_or_else(not_found)?).map_err(io),
    }
}

impl ManifestReader {
    fn bytes(&self, path: &Path) -> Result<Vec<u8>, AssetReaderError> {
        #[cfg(feature = "render")]
        if let Some(bytes) = self.virtual_texture(path) {
            return bytes;
        }
        #[cfg(feature = "render")]
        if let Some(bytes) = self.small_mips(path) {
            return Ok(bytes);
        }
        read_whole(&self.backend, path)
    }

    /// A texture with tiles. For the materials, that read them, only the small levels; for
    /// anybody else (terrains, decals, the UI, scripts) all of them, put together again.
    /// `None` for any other file.
    #[cfg(feature = "render")]
    fn virtual_texture(&self, path: &Path) -> Option<Result<Vec<u8>, AssetReaderError>> {
        use oxide_render::facet::FacetPageReader;
        use oxide_render::texture_files::tiles::TileFile;
        let logical = logical(path);
        if !self.tiled.is_tiled(&logical) {
            return None;
        }
        let tiles = oxide_project::texture_tiles(&logical)?;
        let reader = ProjectPageReader { backend: self.backend.clone() };
        let read = |offset, bytes| reader.read_range(&tiles, offset, bytes);
        let name = path.to_string_lossy().replace('\\', "/");
        let small = match read_whole(&self.backend, path) {
            Ok(small) => small,
            Err(error) => return Some(Err(error)),
        };
        if oxide_project::streamed_texture(strip_version(&name)).is_some() {
            // Without its tiles it stays blurred, but it is there.
            if let Err(error) = self.tiled.open(&name, read) {
                warn!("the tiles of {logical} cannot be read, only its small levels are seen: {error}");
            }
            return Some(Ok(small));
        }
        let whole = TileFile::open(read).and_then(|file| file.whole(&small, MAX_TEXTURE_SIDE, read));
        Some(whole.map_err(|error| AssetReaderError::Io(Arc::new(error))))
    }

    /// The small mips of a texture that streams. `None` for any other file, and for a
    /// texture that cannot stream.
    #[cfg(feature = "render")]
    fn small_mips(&self, path: &Path) -> Option<Vec<u8>> {
        use oxide_render::facet::FacetPageReader;
        let name = path.to_string_lossy().replace('\\', "/");
        let texture = oxide_project::streamed_texture(strip_version(&name))?;
        let size = match &self.backend {
            Backend::Loose { manifest, .. } => manifest.read().unwrap().get(&texture)?.size,
            Backend::Pack(pack) => pack.get(&texture)?.size,
        };
        let reader = ProjectPageReader { backend: self.backend.clone() };
        match self.streamed.open(&name, size, |offset, bytes| reader.read_range(&texture, offset, bytes)) {
            Ok(bytes) => bytes,
            Err(error) => {
                warn!("{texture} is loaded whole: {error}");
                None
            }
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

    #[cfg(feature = "render")]
    #[test]
    fn a_texture_that_changed_is_loaded_again_for_its_models() {
        let streamed = StreamedTextures::default();
        let file = streamed_sample();
        let read = |offset: u64, bytes: u64| Ok(file[offset as usize..(offset + bytes) as usize].to_vec());
        for name in ["oak.stream.ktx2", "@2/oak.stream.ktx2", "pine.stream.ktx2"] {
            let small = streamed.open(name, file.len() as u64, read).unwrap().expect("large enough to stream");
            assert!(small.len() < file.len());
        }
        let mut names = ProjectAssets::streamed_names(&streamed, vec!["wall.stream.ktx2".to_owned()], &["oak.ktx2".to_owned()]);
        names.sort();
        assert_eq!(names, ["@2/oak.stream.ktx2", "oak.stream.ktx2"]);
    }

    /// A KTX2 of 512 texels a side without compression, BC7.
    #[cfg(feature = "render")]
    fn streamed_sample() -> Vec<u8> {
        let bytes = |level: u32| u64::from((512u32 >> level).max(1).div_ceil(4)).pow(2) * 16;
        let mut out = b"\xABKTX 20\xBB\r\n\x1A\n".to_vec();
        [145u32, 1, 512, 512, 0, 0, 1, 10, 0, 320, 0, 0, 0, 0, 0, 0, 0].iter().for_each(|word| out.extend_from_slice(&word.to_le_bytes()));
        for level in 0..10 {
            let offset = 320 + (level + 1..10).map(bytes).sum::<u64>();
            [offset, bytes(level), bytes(level)].iter().for_each(|word| out.extend_from_slice(&word.to_le_bytes()));
        }
        out.resize(320 + (0..10).map(bytes).sum::<u64>() as usize, 0);
        out
    }

    #[test]
    fn the_textures_of_a_model_are_the_assets_they_come_from() {
        assert_eq!(logical(Path::new("@3/props/oak.stream.ktx2")), "props/oak.ktx2");
        assert_eq!(logical(Path::new("props\\oak.ktx2")), "props/oak.ktx2");
    }

    /// The level was imported, then Git brought another one: its tiles are those of now, and so
    /// is it.
    #[test]
    fn a_level_is_read_where_its_tiles_are() {
        let folder = std::env::temp_dir().join(format!("oxide-read-level-{}", std::process::id()));
        let (imported, content) = (folder.join("imported"), folder.join("Content"));
        std::fs::create_dir_all(&imported).unwrap();
        std::fs::create_dir_all(content.join("levels")).unwrap();
        std::fs::write(imported.join("city.ron"), "imported").unwrap();
        std::fs::write(content.join("levels/city.scn.ron"), "pulled").unwrap();
        let mut manifest = Manifest::new();
        let entry = oxide_project::manifest::ManifestEntry { source: default(), blob: "city.ron".into(), size: 8 };
        manifest.entries.insert("levels/city.scn.ron".into(), entry);
        let assets = ProjectAssets {
            backend: Backend::Loose { imported, manifest: Arc::new(RwLock::new(manifest)) },
            versions: default(),
            content: Some(content),
            start_level: None,
            compile_shaders_first: false,
            shaders: None,
        };
        assert_eq!(assets.read("levels/city.scn.ron").unwrap(), b"imported");
        assert_eq!(assets.read_level("levels/city.scn.ron").unwrap(), "pulled");
        assert!(assets.read_level("levels/none.scn.ron").unwrap_err().to_string().contains("none.scn.ron"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn versions_are_stripped() {
        assert_eq!(strip_version("@3/props/chair.gltf"), "props/chair.gltf");
        assert_eq!(strip_version("props/chair.gltf"), "props/chair.gltf");
        assert_eq!(strip_version("@x/props/a.gltf"), "@x/props/a.gltf");
        assert_eq!(strip_version("@/a.gltf"), "@/a.gltf");
    }
}
