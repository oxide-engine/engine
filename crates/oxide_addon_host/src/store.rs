//! What is installed on this computer.
//!
//! `addons/addons.json` says which add-ons there are, which are on, their settings and their
//! downloads; the packages are in `addons/<id>/<version>/`, or where the user works on them
//! (*linked*). The file is read again when it changes: the editors that are open follow what
//! the command line does, and each other.

use crate::download::{Download, checksum};
use anyhow::{Context as _, Result, bail, ensure};
use oxide_protocol::addon::{API, DownloadDef, MANIFEST_EXTENSION, Manifest, Release, is_addon_id, is_safe_address};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

/// The preferences of the editor, and everything about the add-ons with them.
const ENV_CONFIG_DIR: &str = "OXIDE_EDITOR_CONFIG_DIR";
/// No package gets near this: its large files are downloads.
const MAX_PACKAGE: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folders {
    pub addons: PathBuf,
    pub data: PathBuf,
}

impl Folders {
    pub fn of_user() -> Option<Self> {
        let base = match std::env::var_os(ENV_CONFIG_DIR).filter(|dir| !dir.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("OxideEngine"),
        };
        Some(Self::in_folder(&base))
    }

    pub fn in_folder(base: &Path) -> Self {
        Self { addons: base.join("addons"), data: base.join("addon-data") }
    }
}

/// What `addons.json` says of an add-on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub enabled: bool,
    /// The installed version in use.
    pub version: String,
    /// Used from here instead of from the installed ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<PathBuf>,
    /// The file or the address it came from.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub origin: String,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub settings: Map<String, Value>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub downloads: BTreeMap<String, DownloadEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadEntry {
    /// Chosen by the user; absent: in the data of the add-on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    /// The SHA-256 of the texts of the licences the user accepted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<String>,
    /// The files whose checksum was right, so that gigabytes are not read at every start.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub checked: BTreeMap<String, Stamp>,
}

/// A file as it was when it was checked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub sha256: String,
    pub size: u64,
    /// Milliseconds since 1970.
    pub modified: u64,
}

impl Stamp {
    pub fn of(path: &Path, sha256: &str) -> Option<Self> {
        let file = std::fs::metadata(path).ok().filter(|file| file.is_file())?;
        let modified = file.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_millis() as u64;
        Some(Self { sha256: sha256.to_lowercase(), size: file.len(), modified })
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Registry {
    #[serde(default)]
    addons: BTreeMap<String, Entry>,
}

/// An add-on of this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Addon {
    pub id: String,
    pub folder: PathBuf,
    /// What is wrong with it, if it cannot be used.
    pub manifest: Result<Manifest, String>,
    pub entry: Entry,
}

impl Addon {
    pub fn is_linked(&self) -> bool {
        self.entry.link.is_some()
    }

    /// The name for the user, also of one that cannot be read.
    pub fn name(&self) -> &str {
        self.manifest.as_ref().map_or(self.id.as_str(), |manifest| manifest.name.as_str())
    }

    /// The manifest, if the add-on is on and can be used.
    pub fn active(&self) -> Option<&Manifest> {
        self.manifest.as_ref().ok().filter(|_| self.entry.enabled)
    }

    /// Its settings: those chosen by the user, and the default of the others.
    pub fn settings(&self) -> Map<String, Value> {
        let Ok(manifest) = &self.manifest else { return Map::new() };
        let value = |setting: &oxide_protocol::addon::SettingDef| {
            let chosen = self.entry.settings.get(&setting.id).filter(|value| setting.check(value).is_ok());
            chosen.unwrap_or(&setting.default).clone()
        };
        manifest.settings.iter().map(|setting| (setting.id.clone(), value(setting))).collect()
    }

    /// The text of a file of the package, such as a licence.
    pub fn text(&self, file: &str) -> Result<String> {
        let path = self.folder.join(file);
        std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))
    }

    /// The licences of a download that the user has not accepted yet, with their text.
    pub fn licenses_to_accept(&self, download: &DownloadDef) -> Result<Vec<(oxide_protocol::addon::LicenseDef, String)>> {
        let accepted = self.entry.downloads.get(&download.id).map(|entry| entry.accepted.as_slice()).unwrap_or_default();
        let mut missing = Vec::new();
        for license in &download.licenses {
            let text = self.text(&license.file)?;
            if !accepted.contains(&text_sum(&text)) {
                missing.push((license.clone(), text));
            }
        }
        Ok(missing)
    }
}

/// The same text with another end of line is the same licence.
fn text_sum(text: &str) -> String {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(text.replace("\r\n", "\n").as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A package that was unpacked and checked, waiting for the user to accept it.
#[derive(Debug)]
pub struct Staged {
    pub manifest: Manifest,
    pub origin: String,
    /// The version it replaces.
    pub replaces: Option<String>,
    folder: PathBuf,
}

impl Staged {
    /// The licence of the add-on itself.
    pub fn license(&self) -> Option<String> {
        std::fs::read_to_string(self.folder.join(self.manifest.license.as_ref()?)).ok()
    }

    /// How much it weighs on the disk.
    pub fn size(&self) -> u64 {
        folder_size(&self.folder)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        // Its parent too: it was made for this package alone.
        if let Some(own) = self.folder.ancestors().find(|folder| folder.file_name().is_some_and(|name| name.to_string_lossy().starts_with(STAGING))) {
            let _ = std::fs::remove_dir_all(own);
        }
    }
}

const STAGING: &str = ".new-";

#[derive(Debug, Clone)]
pub struct Store {
    pub folders: Folders,
}

impl Store {
    pub fn new(folders: Folders) -> Self {
        Self { folders }
    }

    pub fn of_user() -> Result<Self> {
        Ok(Self::new(Folders::of_user().context("LOCALAPPDATA is not set")?))
    }

    fn registry_path(&self) -> PathBuf {
        self.folders.addons.join("addons.json")
    }

    /// Changes when what is installed changes.
    pub fn stamp(&self) -> Option<SystemTime> {
        std::fs::metadata(self.registry_path()).and_then(|file| file.modified()).ok()
    }

    fn registry(&self) -> Result<Registry> {
        let path = self.registry_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is not readable", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Registry::default()),
            Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    fn write(&self, registry: &Registry) -> Result<()> {
        let path = self.registry_path();
        std::fs::create_dir_all(&self.folders.addons)?;
        // Whoever reads it finds the one of before or the new one, never half of it.
        let new = path.with_extension(format!("{}.new", std::process::id()));
        std::fs::write(&new, serde_json::to_string_pretty(registry)?)?;
        std::fs::rename(&new, &path).with_context(|| format!("cannot write {}", path.display()))
    }

    /// Changes what is written of an add-on that is there.
    pub fn change(&self, id: &str, change: impl FnOnce(&mut Entry)) -> Result<()> {
        let mut registry = self.registry()?;
        let entry = registry.addons.get_mut(id).with_context(|| format!("the add-on \"{id}\" is not installed"))?;
        let before = entry.clone();
        change(entry);
        if *entry == before { Ok(()) } else { self.write(&registry) }
    }

    pub fn list(&self) -> Result<Vec<Addon>> {
        let registry = self.registry()?;
        Ok(registry.addons.into_iter().map(|(id, entry)| self.addon(id, entry)).collect())
    }

    pub fn get(&self, id: &str) -> Result<Addon> {
        let entry = self.registry()?.addons.remove(id).with_context(|| format!("the add-on \"{id}\" is not installed"))?;
        Ok(self.addon(id.to_owned(), entry))
    }

    fn addon(&self, id: String, entry: Entry) -> Addon {
        let folder = entry.link.clone().unwrap_or_else(|| self.folders.addons.join(&id).join(&entry.version));
        let manifest = read_package(&folder).map_err(|error| format!("{error:#}")).and_then(|manifest| {
            if manifest.id == id { Ok(manifest) } else { Err(format!("the folder holds another add-on, \"{}\"", manifest.id)) }
        });
        Addon { id, folder, manifest, entry }
    }

    /// The folder for the data of an add-on.
    pub fn data_folder(&self, id: &str) -> PathBuf {
        self.folders.data.join(id)
    }

    /// The folder of a download: the one the user chose, or its own.
    pub fn download_folder(&self, addon: &Addon, download: &str) -> PathBuf {
        let chosen = addon.entry.downloads.get(download).and_then(|entry| entry.folder.clone());
        chosen.unwrap_or_else(|| self.data_folder(&addon.id).join(download))
    }

    /// Unpacks a zip and checks it. Nothing is installed until [`Store::install`].
    pub fn prepare_zip(&self, zip: &Path, origin: &str) -> Result<Staged> {
        let staging = self.staging()?;
        let unpacked = unpack(zip, &staging).and_then(|()| {
            let folder = package_root(&staging)?;
            let manifest = read_package(&folder)?;
            ensure!(folder.join(&manifest.program).is_file(), "the package does not hold its program, \"{}\"", manifest.program);
            for license in manifest.license.iter().chain(manifest.downloads.iter().flat_map(|download| download.licenses.iter().map(|license| &license.file))) {
                ensure!(folder.join(license).is_file(), "the package does not hold the licence \"{license}\"");
            }
            Ok((folder, manifest))
        });
        match unpacked {
            Ok((folder, manifest)) => {
                let replaces = self.registry()?.addons.get(&manifest.id).filter(|entry| entry.link.is_none()).map(|entry| entry.version.clone());
                Ok(Staged { manifest, origin: origin.to_owned(), replaces, folder })
            }
            Err(error) => {
                let _ = std::fs::remove_dir_all(&staging);
                Err(error)
            }
        }
    }

    /// Reads the `release.json` at an address, downloads its zip and checks it.
    pub fn prepare_address(&self, address: &str, received: &AtomicU64, cancel: &AtomicBool) -> Result<Staged> {
        let release = fetch_release(address)?;
        let url = if release.file.contains("://") { release.file.clone() } else { format!("{}/{}", address.rsplit_once('/').map_or("", |(folder, _)| folder), release.file) };
        ensure!(is_safe_address(&url), "the address \"{url}\" must start with https://");
        let staging = self.staging()?;
        let zip = staging.join("package.zip");
        let result = Download { url: &url, size: release.size, sha256: &release.sha256, path: &zip, received, cancel }.run().and_then(|()| {
            ensure!(checksum(&zip)?.eq_ignore_ascii_case(&release.sha256), "the downloaded file is damaged");
            let staged = self.prepare_zip(&zip, address)?;
            ensure!(staged.manifest.id == release.id, "the address announces \"{}\", but the package is \"{}\"", release.id, staged.manifest.id);
            Ok(staged)
        });
        let _ = std::fs::remove_dir_all(&staging);
        result
    }

    fn staging(&self) -> Result<PathBuf> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let name = format!("{STAGING}{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let staging = self.folders.addons.join(name);
        std::fs::create_dir_all(&staging).with_context(|| format!("cannot make {}", staging.display()))?;
        Ok(staging)
    }

    /// Puts a package in its place, turned on. The program of the version it replaces must not
    /// be running, if it is the same version.
    pub fn install(&self, staged: Staged) -> Result<Addon> {
        let manifest = &staged.manifest;
        let folder = self.folders.addons.join(&manifest.id).join(&manifest.version);
        if folder.exists() {
            std::fs::remove_dir_all(&folder).with_context(|| format!("{} is in use: turn the add-on off first", manifest.name))?;
        }
        std::fs::create_dir_all(folder.parent().expect("it has the folder of the add-on"))?;
        std::fs::rename(&staged.folder, &folder).with_context(|| format!("cannot write {}", folder.display()))?;
        let mut registry = self.registry()?;
        let entry = registry.addons.entry(manifest.id.clone()).or_insert_with(|| self.kept(&manifest.id));
        entry.enabled = true;
        entry.link = None;
        entry.version = manifest.version.clone();
        entry.origin = staged.origin.clone();
        self.write(&registry)?;
        self.sweep(&manifest.id, &manifest.version);
        self.get(&manifest.id)
    }

    /// `false` while a program that runs holds the folder where `staged` goes.
    pub fn is_free(&self, staged: &Staged) -> bool {
        let program = self.folders.addons.join(&staged.manifest.id).join(&staged.manifest.version).join(&staged.manifest.program);
        !program.exists() || std::fs::OpenOptions::new().write(true).open(&program).is_ok()
    }

    /// The versions of before. One that is still running stays, until the next time.
    fn sweep(&self, id: &str, keep: &str) {
        for old in std::fs::read_dir(self.folders.addons.join(id)).into_iter().flatten().flatten() {
            if old.file_name() != keep {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
    }

    /// Uses the package in `folder` as it is.
    pub fn link(&self, folder: &Path) -> Result<Addon> {
        let folder = std::path::absolute(folder)?;
        let manifest = read_package(&folder)?;
        let mut registry = self.registry()?;
        let entry = registry.addons.entry(manifest.id.clone()).or_insert_with(|| self.kept(&manifest.id));
        entry.enabled = true;
        entry.link = Some(folder);
        self.write(&registry)?;
        self.get(&manifest.id)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        self.change(id, |entry| entry.enabled = enabled)
    }

    /// Changes a setting; `None` goes back to the default.
    pub fn set_setting(&self, id: &str, setting: &str, value: Option<Value>) -> Result<()> {
        let addon = self.get(id)?;
        let manifest = addon.manifest.map_err(anyhow::Error::msg)?;
        let known: Vec<&str> = manifest.settings.iter().map(|setting| setting.id.as_str()).collect();
        let Some(def) = manifest.settings.iter().find(|def| def.id == setting) else { bail!("no setting \"{setting}\" (there are: {})", known.join(", ")) };
        if let Some(value) = &value {
            def.check(value).map_err(anyhow::Error::msg)?;
        }
        self.change(id, |entry| match value {
            Some(value) => {
                entry.settings.insert(setting.to_owned(), value);
            }
            None => {
                entry.settings.remove(setting);
            }
        })
    }

    /// The user has read the licences of a download, as they are now, and accepts them.
    pub fn accept(&self, addon: &Addon, download: &DownloadDef) -> Result<()> {
        let mut sums = Vec::new();
        for license in &download.licenses {
            sums.push(text_sum(&addon.text(&license.file)?));
        }
        self.change(&addon.id, |entry| entry.downloads.entry(download.id.clone()).or_default().accepted = sums)
    }

    /// What was left of an add-on that was removed without its data.
    fn kept(&self, id: &str) -> Entry {
        let text = std::fs::read_to_string(self.data_folder(id).join(KEPT)).ok();
        text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    /// How much the data of an add-on takes, downloads included.
    pub fn data_size(&self, id: &str) -> u64 {
        folder_size(&self.data_folder(id))
    }

    /// Removes an add-on; `data`: also its models, caches and settings. A linked one leaves
    /// its folder alone, and so does a download in a folder chosen by the user.
    pub fn remove(&self, id: &str, data: bool) -> Result<()> {
        ensure!(is_addon_id(id), "\"{id}\" is not the id of an add-on");
        let mut registry = self.registry()?;
        let entry = registry.addons.get(id).with_context(|| format!("the add-on \"{id}\" is not installed"))?;
        let packages = self.folders.addons.join(id);
        if packages.exists() {
            std::fs::remove_dir_all(&packages).with_context(|| format!("the files of \"{id}\" are in use: turn it off first"))?;
        }
        let kept = Entry { enabled: false, version: String::new(), link: None, origin: String::new(), ..entry.clone() };
        registry.addons.remove(id);
        if data {
            let folder = self.data_folder(id);
            if folder.exists() {
                std::fs::remove_dir_all(&folder).with_context(|| format!("cannot remove {}", folder.display()))?;
            }
        } else if kept != Entry::default() {
            // Where its models are, and what the user accepted: it finds them if it comes back.
            std::fs::create_dir_all(self.data_folder(id))?;
            std::fs::write(self.data_folder(id).join(KEPT), serde_json::to_string_pretty(&kept)?)?;
        }
        self.write(&registry)
    }
}

/// Next to the data of an add-on that was removed: what `addons.json` said of it.
const KEPT: &str = "addon.json";

/// The manifest of the package in `folder`, checked.
pub fn read_package(folder: &Path) -> Result<Manifest> {
    let path = manifest_path(folder)?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    parse_manifest(&text).with_context(|| name)
}

pub fn parse_manifest(text: &str) -> Result<Manifest> {
    let table: toml::Table = toml::from_str(text.trim_start_matches('\u{feff}'))?;
    // Before the rest: another version may have fields that this one does not know.
    let api = table.get("api").and_then(toml::Value::as_integer).context("`api` is missing")?;
    ensure!(api == i64::from(API), "it is made for {} version of the editor (its api is {api}, this one's is {API})", if api > i64::from(API) { "a newer" } else { "an older" });
    let manifest: Manifest = table.try_into()?;
    let problems = manifest.problems();
    ensure!(problems.is_empty(), "{}", problems.join("; "));
    Ok(manifest)
}

fn manifest_path(folder: &Path) -> Result<PathBuf> {
    let entries = std::fs::read_dir(folder).with_context(|| format!("cannot open the folder {}", folder.display()))?;
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case(MANIFEST_EXTENSION)))
        .collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => bail!("there is no .{MANIFEST_EXTENSION} file in {}", folder.display()),
        _ => bail!("there is more than one .{MANIFEST_EXTENSION} file in {}", folder.display()),
    }
}

/// The folder with the manifest: the zip itself, or the only folder in it.
fn package_root(unpacked: &Path) -> Result<PathBuf> {
    let error = match manifest_path(unpacked) {
        Ok(_) => return Ok(unpacked.to_owned()),
        Err(error) => error,
    };
    let entries: Vec<PathBuf> = std::fs::read_dir(unpacked)?.flatten().map(|entry| entry.path()).collect();
    match entries.as_slice() {
        [only] if only.is_dir() && manifest_path(only).is_ok() => Ok(only.clone()),
        _ => Err(error),
    }
}

fn unpack(zip: &Path, into: &Path) -> Result<()> {
    let file = std::fs::File::open(zip).with_context(|| format!("cannot open {}", zip.display()))?;
    let mut archive = zip::ZipArchive::new(file).with_context(|| format!("{} is not a zip", zip.display()))?;
    let mut written = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        // A name that goes outside of the folder is an attack, or a mistake.
        let said = entry.name().map(|name| name.into_owned()).unwrap_or_default();
        let name = entry.enclosed_name().with_context(|| format!("the zip has a path that is not valid: \"{said}\""))?;
        let path = into.join(name);
        if entry.is_dir() {
            std::fs::create_dir_all(&path)?;
            continue;
        }
        ensure!(entry.is_file(), "the zip has a link: \"{said}\"");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // What it says it weighs may be false: what is written is counted.
        let mut out = std::fs::File::create(&path).with_context(|| format!("cannot write {}", path.display()))?;
        written += std::io::copy(&mut std::io::Read::take(&mut entry, MAX_PACKAGE + 1 - written), &mut out)?;
        ensure!(written <= MAX_PACKAGE, "the package is too large");
    }
    Ok(())
}

pub fn fetch_release(address: &str) -> Result<Release> {
    ensure!(is_safe_address(address), "the address must start with https://");
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(20))).build().into();
    let text = agent.get(address).call()?.body_mut().with_config().limit(1024 * 1024).read_to_string()?;
    let release: Release = serde_json::from_str(&text).context("the address does not give the release of an add-on")?;
    ensure!(release.sha256.len() == 64 && release.sha256.chars().all(|c| c.is_ascii_hexdigit()), "the checksum of the release is not valid");
    ensure!(release.size > 0 && release.size <= MAX_PACKAGE, "the size of the release is not valid");
    Ok(release)
}

/// Checks the package in `folder` and makes its zip. The hidden files, and those that the
/// editor puts there while it is linked, stay out.
pub fn pack(folder: &Path, zip: &Path) -> Result<Manifest> {
    let manifest = read_package(folder)?;
    ensure!(folder.join(&manifest.program).is_file(), "the program \"{}\" is not there: build it first", manifest.program);
    let mut files = Vec::new();
    collect(folder, folder, &mut files)?;
    files.sort();
    if let Some(parent) = zip.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut writer = zip::ZipWriter::new(std::fs::File::create(zip).with_context(|| format!("cannot write {}", zip.display()))?);
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(true);
    for (name, path) in files {
        if std::path::absolute(&path)? == std::path::absolute(zip)? {
            continue;
        }
        writer.start_file(name, options)?;
        std::io::copy(&mut std::fs::File::open(&path)?, &mut writer)?;
    }
    writer.finish()?;
    Ok(manifest)
}

fn collect(root: &Path, folder: &Path, files: &mut Vec<(String, PathBuf)>) -> Result<()> {
    for entry in std::fs::read_dir(folder)?.flatten() {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        if name.starts_with('.') || crate::program::is_staged(&name) {
            continue;
        }
        if path.is_dir() {
            collect(root, &path, files)?;
        } else if let Ok(inside) = path.strip_prefix(root) {
            files.push((inside.to_string_lossy().replace('\\', "/"), path.clone()));
        }
    }
    Ok(())
}

pub fn folder_size(folder: &Path) -> u64 {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => folder_size(&entry.path()),
            _ => entry.metadata().map_or(0, |file| file.len()),
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("oxide_addons_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }

        fn store(&self) -> Store {
            Store::new(Folders::in_folder(&self.0.join("user")))
        }

        fn package(&self, version: &str) -> PathBuf {
            let folder = self.0.join(format!("package-{version}"));
            std::fs::create_dir_all(folder.join("bin")).unwrap();
            std::fs::create_dir_all(folder.join("licenses")).unwrap();
            std::fs::write(folder.join("bin/sway.exe"), version).unwrap();
            std::fs::write(folder.join("bin/sway.oxide-run-1.exe"), "a copy that runs").unwrap();
            std::fs::write(folder.join("licenses/models.txt"), "be good").unwrap();
            let manifest = format!(
                r#"
id = "acme.sway"
name = "Sway"
version = "{version}"
api = 1
program = "bin/sway.exe"

[[setting]]
id = "memory"
label = "Memory"
type = "choice"
default = "low"
options = [{{ id = "low", label = "Low" }}, {{ id = "high", label = "High" }}]

[[download]]
id = "models"
name = "Models"
licenses = [{{ name = "Good", file = "licenses/models.txt" }}]
files = [{{ url = "https://example.com/a", path = "a", size = 1, sha256 = "{}" }}]
"#,
                "0".repeat(64)
            );
            std::fs::write(folder.join("Sway.oxideplugin"), manifest).unwrap();
            folder
        }

        fn zip(&self, version: &str) -> PathBuf {
            let zip = self.0.join(format!("sway-{version}.zip"));
            pack(&self.package(version), &zip).unwrap();
            zip
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_package_is_installed_updated_and_removed() {
        let place = Place::new("install");
        let store = place.store();
        let staged = store.prepare_zip(&place.zip("1.0.0"), "a file").unwrap();
        assert_eq!(staged.replaces, None);
        assert!(store.list().unwrap().is_empty(), "nothing is installed before the user accepts");
        let addon = store.install(staged).unwrap();
        assert!(addon.active().is_some());
        assert_eq!(std::fs::read_to_string(addon.folder.join("bin/sway.exe")).unwrap(), "1.0.0");
        assert!(!addon.folder.join("bin/sway.oxide-run-1.exe").exists(), "the copies of a linked add-on are not packed");

        store.set_setting("acme.sway", "memory", Some(json!("high"))).unwrap();
        let staged = store.prepare_zip(&place.zip("1.1.0"), "a file").unwrap();
        assert_eq!(staged.replaces.as_deref(), Some("1.0.0"));
        let updated = store.install(staged).unwrap();
        assert_eq!(updated.settings()["memory"], "high", "an update keeps the settings");
        assert!(!addon.folder.exists(), "the old version goes away");

        store.remove("acme.sway", false).unwrap();
        let back = store.install(store.prepare_zip(&place.zip("1.1.0"), "a file").unwrap()).unwrap();
        assert_eq!(back.settings()["memory"], "high", "its data was kept");

        store.remove("acme.sway", true).unwrap();
        assert!(store.list().unwrap().is_empty());
        assert!(!updated.folder.exists());
        let left: Vec<_> = std::fs::read_dir(&store.folders.addons).unwrap().flatten().map(|entry| entry.file_name()).collect();
        assert_eq!(left, ["addons.json"], "no leftovers");
    }

    #[test]
    fn a_package_not_accepted_leaves_nothing() {
        let place = Place::new("refused");
        let store = place.store();
        drop(store.prepare_zip(&place.zip("1.0.0"), "a file").unwrap());
        assert_eq!(std::fs::read_dir(&store.folders.addons).unwrap().count(), 0);
    }

    #[test]
    fn a_zip_that_writes_elsewhere_is_refused() {
        let place = Place::new("outside");
        let zip = place.0.join("bad.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
        writer.start_file("../../out.txt", zip::write::SimpleFileOptions::default()).unwrap();
        writer.finish().unwrap();
        assert!(place.store().prepare_zip(&zip, "").is_err());
        assert!(!place.0.join("out.txt").exists());
    }

    #[test]
    fn a_folder_is_linked_and_left_alone() {
        let place = Place::new("link");
        let (store, folder) = (place.store(), place.package("1.0.0"));
        let addon = store.link(&folder).unwrap();
        assert!(addon.is_linked());
        assert_eq!(addon.folder, folder);
        store.set_enabled("acme.sway", false).unwrap();
        assert!(store.get("acme.sway").unwrap().active().is_none());
        store.remove("acme.sway", true).unwrap();
        assert!(folder.join("Sway.oxideplugin").exists());
    }

    #[test]
    fn settings_are_checked() {
        let place = Place::new("settings");
        let store = place.store();
        store.link(&place.package("1.0.0")).unwrap();
        assert!(store.set_setting("acme.sway", "memory", Some(json!("huge"))).is_err());
        assert!(store.set_setting("acme.sway", "other", None).unwrap_err().to_string().contains("there are: memory"));
        store.set_setting("acme.sway", "memory", Some(json!("high"))).unwrap();
        store.set_setting("acme.sway", "memory", None).unwrap();
        assert_eq!(store.get("acme.sway").unwrap().settings()["memory"], "low");
    }

    #[test]
    fn a_licence_is_asked_again_when_its_text_changes() {
        let place = Place::new("licences");
        let (store, folder) = (place.store(), place.package("1.0.0"));
        let addon = store.link(&folder).unwrap();
        let download = addon.manifest.as_ref().unwrap().downloads[0].clone();
        assert_eq!(addon.licenses_to_accept(&download).unwrap().len(), 1);
        store.accept(&addon, &download).unwrap();
        assert!(store.get("acme.sway").unwrap().licenses_to_accept(&download).unwrap().is_empty());
        std::fs::write(folder.join("licenses/models.txt"), "be better").unwrap();
        assert_eq!(store.get("acme.sway").unwrap().licenses_to_accept(&download).unwrap().len(), 1);
    }

    #[test]
    fn another_api_is_told_before_anything_else() {
        let newer = parse_manifest("api = 99\nsomething_new = 3").unwrap_err().to_string();
        assert!(newer.contains("a newer version of the editor"), "{newer}");
        assert!(parse_manifest("id = \"a.b\"").unwrap_err().to_string().contains("`api` is missing"));
    }

    #[test]
    fn an_addon_that_cannot_be_read_is_still_in_the_list() {
        let place = Place::new("broken");
        let (store, folder) = (place.store(), place.package("1.0.0"));
        store.link(&folder).unwrap();
        std::fs::write(folder.join("Sway.oxideplugin"), "api = 1\nid = 3").unwrap();
        let addons = store.list().unwrap();
        assert!(addons[0].manifest.as_ref().unwrap_err().contains("Sway.oxideplugin"));
        assert_eq!(addons[0].name(), "acme.sway");
    }
}
