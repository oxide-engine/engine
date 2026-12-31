//! What is installed on this computer.
//!
//! `addons/addons.json` says which add-ons there are, which are on, their settings and their
//! downloads; the packages are in `addons/<id>/<version>/`, or where the user works on them
//! (*linked*). The file is read again when it changes: the editors that are open follow what
//! the command line does, and each other. They change it one at a time ([`Lock`]).
//!
//! The files of a package go away whole or not at all: its folder is first moved aside, if no
//! program in it runs, and only then deleted.

use crate::download::{Download, agent, checksum};
use crate::lock::Lock;
use anyhow::{Context as _, Result, bail, ensure};
use oxide_protocol::addon::{API, DownloadDef, MANIFEST_EXTENSION, LicenseDef, Manifest, Release, is_addon_id, is_safe_address, is_version};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// The preferences of the editor, and everything about the add-ons with them.
const ENV_CONFIG_DIR: &str = "OXIDE_EDITOR_CONFIG_DIR";
/// No package gets near this: its large files are downloads.
const MAX_PACKAGE: u64 = 4 * 1024 * 1024 * 1024;
/// How long files that are in use are waited for. An editor sees within a second that an
/// add-on was turned off, and gives its program three to end.
const PATIENCE: Duration = Duration::from_secs(6);
/// `addons.json` is held for a moment only.
const REGISTRY_PATIENCE: Duration = Duration::from_secs(5);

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
    pub fn licenses_to_accept(&self, download: &DownloadDef) -> Result<Vec<(LicenseDef, String)>> {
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
    /// Deleted with it.
    _staging: Staging,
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

/// A folder next to the packages, on the same disk: to unpack one, or to put one that goes
/// away. It is deleted with this; if the process ends before, by [`Store::clean`].
#[derive(Debug)]
struct Staging {
    folder: PathBuf,
    /// Next to the folder: it says that somebody is using it.
    _lock: Lock,
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

const STAGING: &str = ".new-";
const STAGING_LOCK: &str = ".lock";

#[derive(Debug, Clone)]
pub struct Store {
    pub folders: Folders,
    patience: Duration,
}

impl Store {
    pub fn new(folders: Folders) -> Self {
        Self { folders, patience: PATIENCE }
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

    /// To hold from the reading of the registry to its writing: what another editor, or a
    /// download, writes in between would be lost.
    fn lock(&self) -> Result<Lock> {
        std::fs::create_dir_all(&self.folders.addons).with_context(|| format!("cannot make {}", self.folders.addons.display()))?;
        let lock = Lock::take(&self.folders.addons.join("addons.lock"), REGISTRY_PATIENCE);
        lock.with_context(|| format!("cannot write in {}", self.folders.addons.display()))?.context("another editor is changing the add-ons: try again")
    }

    /// Whoever calls it holds the [`Store::lock`].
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
        let _lock = self.lock()?;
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
        self.clean();
        let staging = self.staging()?;
        let (folder, manifest) = unpack(zip, &staging.folder).and_then(|()| {
            let folder = package_root(&staging.folder)?;
            let manifest = read_package(&folder)?;
            ensure!(folder.join(&manifest.program).is_file(), "the package does not hold its program, \"{}\"", manifest.program);
            for license in manifest.license.iter().chain(manifest.downloads.iter().flat_map(|download| download.licenses.iter().map(|license| &license.file))) {
                ensure!(folder.join(license).is_file(), "the package does not hold the licence \"{license}\"");
            }
            Ok((folder, manifest))
        })?;
        let replaces = self.registry()?.addons.get(&manifest.id).filter(|entry| entry.link.is_none()).map(|entry| entry.version.clone());
        Ok(Staged { manifest, origin: origin.to_owned(), replaces, folder, _staging: staging })
    }

    /// Reads the `release.json` at an address, downloads its zip and checks it.
    pub fn prepare_address(&self, address: &str, received: &AtomicU64, cancel: &AtomicBool) -> Result<Staged> {
        let release = fetch_release(address)?;
        let url = zip_address(address, &release)?;
        let staging = self.staging()?;
        let zip = staging.folder.join("package.zip");
        Download { url: &url, size: release.size, sha256: &release.sha256, path: &zip, received, cancel }.run()?;
        ensure!(checksum(&zip)?.eq_ignore_ascii_case(&release.sha256), "the downloaded file is damaged");
        let staged = self.prepare_zip(&zip, address)?;
        ensure!(staged.manifest.id == release.id, "the address announces \"{}\", but the package is \"{}\"", release.id, staged.manifest.id);
        let version = &staged.manifest.version;
        ensure!(*version == release.version, "the address announces version {}, but the package is version {version}", release.version);
        Ok(staged)
    }

    fn staging(&self) -> Result<Staging> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(&self.folders.addons).with_context(|| format!("cannot make {}", self.folders.addons.display()))?;
        loop {
            let name = format!("{STAGING}{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
            let folder = self.folders.addons.join(&name);
            let lock = Lock::take(&self.folders.addons.join(name + STAGING_LOCK), Duration::ZERO);
            // One that is there is of a process that had the same number.
            if let Some(lock) = lock.with_context(|| format!("cannot write in {}", self.folders.addons.display()))?
                && !folder.exists()
            {
                std::fs::create_dir(&folder).with_context(|| format!("cannot make {}", folder.display()))?;
                return Ok(Staging { folder, _lock: lock });
            }
        }
    }

    /// Deletes what was left by a process that ended before its time: closed at the question,
    /// or in the middle of a download.
    pub fn clean(&self) {
        for left in std::fs::read_dir(&self.folders.addons).into_iter().flatten().flatten() {
            let name = left.file_name().to_string_lossy().into_owned();
            if name.starts_with(STAGING)
                && !name.ends_with(STAGING_LOCK)
                && let Ok(Some(_lock)) = Lock::take(&self.folders.addons.join(name + STAGING_LOCK), Duration::ZERO)
            {
                let _ = std::fs::remove_dir_all(left.path());
            }
        }
    }

    /// Does something with the files of an add-on that may be in use, and tries for a while. In
    /// the meantime the add-on is off, for the editors that are open to let go of its program;
    /// if it does not work out, it is as it was.
    fn when_free<T>(&self, id: &str, mut act: impl FnMut() -> Result<T>) -> Result<T> {
        let until = Instant::now() + self.patience;
        let mut was_on = None;
        loop {
            let error = match act() {
                Ok(done) => return Ok(done),
                Err(error) => error,
            };
            if Instant::now() >= until {
                if was_on == Some(true) {
                    let _ = self.set_enabled(id, true);
                }
                return Err(error);
            }
            if was_on.is_none() {
                let entry = self.registry()?.addons.remove(id).unwrap_or_default();
                was_on = (!entry.enabled || self.set_enabled(id, false).is_ok()).then_some(entry.enabled);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Puts a package in its place, turned on. It may wait for a program that runs from there:
    /// not for the thread of an interface.
    pub fn install(&self, staged: Staged) -> Result<Addon> {
        let manifest = &staged.manifest;
        let versions = self.folders.addons.join(&manifest.id);
        let folder = versions.join(&manifest.version);
        self.when_free(&manifest.id, || {
            // Deleted once the lock is released: it takes longer than the rest.
            let aside = self.staging()?;
            let _lock = self.lock()?;
            let mut registry = self.registry()?;
            let entry = registry.addons.entry(manifest.id.clone()).or_insert_with(|| self.kept(&manifest.id));
            entry.enabled = true;
            entry.link = None;
            entry.version = manifest.version.clone();
            entry.origin = staged.origin.clone();

            std::fs::create_dir_all(&versions)?;
            let old = aside.folder.join(&manifest.version);
            if folder.exists() {
                move_aside(&folder, &old).with_context(|| format!("{} is in use: turn the add-on off first", manifest.name))?;
            }
            let placed = std::fs::rename(&staged.folder, &folder).with_context(|| format!("cannot write {}", folder.display()));
            if let Err(error) = placed.and_then(|()| self.write(&registry)) {
                let _ = std::fs::rename(&folder, &staged.folder);
                let _ = std::fs::rename(&old, &folder);
                return Err(error);
            }
            Ok(())
        })?;
        // The versions of before: the program of the last one may still be ending. What is in
        // use after that stays, until the next time.
        let until = Instant::now() + self.patience;
        while !self.sweep(&versions, &folder)? && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.get(&manifest.id)
    }

    /// Deletes the other versions of an add-on: `false` if one is in use.
    fn sweep(&self, versions: &Path, keep: &Path) -> Result<bool> {
        let aside = self.staging()?;
        let _lock = self.lock()?;
        let mut gone = true;
        for old in std::fs::read_dir(versions).into_iter().flatten().flatten() {
            if old.path() != keep {
                gone &= move_aside(&old.path(), &aside.folder.join(old.file_name())).is_ok();
            }
        }
        Ok(gone)
    }

    /// `true` if this add-on is used from this folder already.
    pub fn is_linked_to(&self, id: &str, folder: &Path) -> Result<bool> {
        let link = self.registry()?.addons.remove(id).and_then(|entry| entry.link);
        Ok(link.is_some_and(|link| std::fs::canonicalize(link).is_ok_and(|link| std::fs::canonicalize(folder).is_ok_and(|folder| folder == link))))
    }

    /// Uses the package in `folder` as it is. Whoever calls it has asked the user, unless
    /// [`Store::is_linked_to`] says that it is so already.
    pub fn link(&self, folder: &Path) -> Result<Addon> {
        let folder = std::path::absolute(folder)?;
        let manifest = read_package(&folder)?;
        let lock = self.lock()?;
        let mut registry = self.registry()?;
        let entry = registry.addons.entry(manifest.id.clone()).or_insert_with(|| self.kept(&manifest.id));
        entry.enabled = true;
        entry.link = Some(folder);
        self.write(&registry)?;
        drop(lock);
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

    /// The user has read these licences of a download and accepts them. The texts are those that
    /// were on the screen: the ones on the disk may have changed since.
    pub fn accept(&self, id: &str, download: &str, shown: &[(LicenseDef, String)]) -> Result<()> {
        self.change(id, |entry| {
            let accepted = &mut entry.downloads.entry(download.to_owned()).or_default().accepted;
            for sum in shown.iter().map(|(_, text)| text_sum(text)) {
                if !accepted.contains(&sum) {
                    accepted.push(sum);
                }
            }
        })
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
    /// its folder alone, and so does a download in a folder chosen by the user. It may wait for
    /// a program that runs: not for the thread of an interface.
    pub fn remove(&self, id: &str, data: bool) -> Result<()> {
        ensure!(is_addon_id(id), "\"{id}\" is not the id of an add-on");
        self.get(id)?;
        let packages = self.folders.addons.join(id);
        self.when_free(id, || {
            let aside = self.staging()?;
            let _lock = self.lock()?;
            let mut registry = self.registry()?;
            let entry = registry.addons.get_mut(id).with_context(|| format!("the add-on \"{id}\" is not installed"))?;
            entry.enabled = false;
            let old = aside.folder.join(id);
            if packages.exists() {
                move_aside(&packages, &old).with_context(|| format!("the files of \"{id}\" are in use: turn it off first"))?;
            }
            self.write(&registry).inspect_err(|_| {
                let _ = std::fs::rename(&old, &packages);
            })
        })?;
        let folder = self.data_folder(id);
        if data && folder.exists() {
            // It can be gigabytes, and nobody is held back meanwhile. If it stops halfway the
            // add-on is still in the list, to try again.
            self.when_free(id, || std::fs::remove_dir_all(&folder).with_context(|| format!("cannot remove {}", folder.display())))?;
        }
        let _lock = self.lock()?;
        let mut registry = self.registry()?;
        // One that is on was installed again in the meantime.
        let Some(entry) = registry.addons.get(id).filter(|entry| !entry.enabled) else { return Ok(()) };
        let kept = Entry { version: String::new(), link: None, origin: String::new(), ..entry.clone() };
        if !data && kept != Entry::default() {
            // Where its models are, and what the user accepted: it finds them if it comes back.
            std::fs::create_dir_all(&folder)?;
            std::fs::write(folder.join(KEPT), serde_json::to_string_pretty(&kept)?)?;
        }
        registry.addons.remove(id);
        self.write(&registry)
    }
}

/// Moves the folder of a package, whole, unless something in it is in use.
fn move_aside(folder: &Path, to: &Path) -> Result<()> {
    if let Some(program) = running(folder) {
        bail!("{} is running", program.display());
    }
    Ok(std::fs::rename(folder, to)?)
}

/// A program or a library of the folder that is in use. Windows lets the folder of a program
/// that runs be renamed, unless the program works in it, and then deletes all but that file.
fn running(folder: &Path) -> Option<PathBuf> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    std::fs::read_dir(folder).ok()?.flatten().map(|entry| entry.path()).find_map(|path| {
        if path.is_dir() {
            return running(&path);
        }
        let code = path.extension().is_some_and(|extension| ["exe", "dll"].iter().any(|code| extension.eq_ignore_ascii_case(code)));
        let opened = code.then(|| std::fs::File::options().write(true).open(&path))?;
        (opened.err()?.raw_os_error() == Some(ERROR_SHARING_VIOLATION)).then_some(path)
    })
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
    let text = agent(address, Duration::from_secs(20)).get(address).call()?.body_mut().with_config().limit(1024 * 1024).read_to_string()?;
    let release: Release = serde_json::from_str(&text).context("the address does not give the release of an add-on")?;
    ensure!(is_version(&release.version), "the version of the release is not valid");
    ensure!(release.sha256.len() == 64 && release.sha256.chars().all(|c| c.is_ascii_hexdigit()), "the checksum of the release is not valid");
    ensure!(release.size > 0 && release.size <= MAX_PACKAGE, "the size of the release is not valid");
    zip_address(address, &release)?;
    Ok(release)
}

/// Where the zip of a release is: next to its `release.json`, or at an address of its own.
fn zip_address(address: &str, release: &Release) -> Result<String> {
    let folder = address.rsplit_once('/').map_or("", |(folder, _)| folder);
    let url = if release.file.contains("://") { release.file.clone() } else { format!("{folder}/{}", release.file) };
    ensure!(is_safe_address(&url), "the address \"{url}\" must start with https://");
    Ok(url)
}

/// The version that takes the place of this one, if its address ([`Manifest::update`])
/// announces one that this editor can run.
pub fn find_update(manifest: &Manifest) -> Result<Option<Release>> {
    let Some(address) = &manifest.update else { return Ok(None) };
    let release = fetch_release(address)?;
    ensure!(release.id == manifest.id, "{address} is for another add-on, \"{}\"", release.id);
    Ok(Some(release).filter(|release| release.updates(&manifest.version)))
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
    use crate::download::tests::{Fault, server};
    use serde_json::json;
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;

    struct Place(PathBuf);

    /// The program of an installed add-on, that runs until this is dropped. It is one of
    /// Windows: what matters is that its file is in use.
    struct Runs(Child);

    impl Runs {
        fn from(folder: &Path, works_in: &Path) -> Self {
            let program = folder.join("bin/sway.exe");
            std::fs::copy(Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe"), &program).unwrap();
            Self(Command::new(program).current_dir(works_in).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap())
        }
    }

    impl Drop for Runs {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The names in the folder of the add-ons.
    fn left(store: &Store) -> Vec<String> {
        std::fs::read_dir(&store.folders.addons).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()
    }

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
        assert_eq!(left(&store), ["addons.json"], "no leftovers");
    }

    #[test]
    fn an_addon_that_runs_loses_no_file_when_it_cannot_be_replaced_or_removed() {
        let place = Place::new("in_use");
        let store = Store { patience: Duration::ZERO, ..place.store() };
        let zip = place.zip("1.0.0");
        let addon = store.install(store.prepare_zip(&zip, "a file").unwrap()).unwrap();
        let program = Runs::from(&addon.folder, &place.0);
        let error = store.install(store.prepare_zip(&zip, "a file").unwrap()).unwrap_err().to_string();
        assert!(error.contains("in use"), "{error}");
        assert!(store.remove("acme.sway", true).unwrap_err().to_string().contains("in use"));
        assert!(addon.folder.join("licenses/models.txt").exists() && addon.folder.join("Sway.oxideplugin").exists());
        assert!(store.get("acme.sway").unwrap().active().is_some(), "it is as it was");
        // Another version goes next to it, and the one that runs stays whole until it can go.
        let newer = store.install(store.prepare_zip(&place.zip("1.1.0"), "a file").unwrap()).unwrap();
        assert!(newer.folder.exists() && addon.folder.join("licenses/models.txt").exists());
        drop(program);
        store.remove("acme.sway", true).unwrap();
        assert_eq!(left(&store), ["addons.json"]);
    }

    #[test]
    fn the_editors_let_go_of_a_program_to_replace_it() {
        let place = Place::new("let_go");
        let store = Store { patience: Duration::from_secs(10), ..place.store() };
        let zip = place.zip("1.0.0");
        let addon = store.install(store.prepare_zip(&zip, "a file").unwrap()).unwrap();
        for remove in [false, true] {
            let program = Runs::from(&addon.folder, &addon.folder);
            let editor = std::thread::spawn({
                let store = store.clone();
                move || {
                    let until = Instant::now() + Duration::from_secs(20);
                    let mut on = true;
                    while on && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(10));
                        on = store.get("acme.sway").unwrap().active().is_some();
                    }
                    drop(program);
                    assert!(!on, "it was not turned off");
                }
            });
            if remove {
                store.remove("acme.sway", true).unwrap();
                assert!(store.list().unwrap().is_empty());
            } else {
                let back = store.install(store.prepare_zip(&zip, "a file").unwrap()).unwrap();
                assert!(back.active().is_some(), "it is on again");
                assert_eq!(std::fs::read_to_string(back.folder.join("bin/sway.exe")).unwrap(), "1.0.0");
            }
            editor.join().unwrap();
        }
    }

    #[test]
    fn the_version_of_before_goes_when_its_program_has_ended() {
        let place = Place::new("before");
        let store = Store { patience: Duration::from_secs(10), ..place.store() };
        let old = store.install(store.prepare_zip(&place.zip("1.0.0"), "a file").unwrap()).unwrap();
        let program = Runs::from(&old.folder, &place.0);
        let ends = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(program);
        });
        let new = store.install(store.prepare_zip(&place.zip("1.1.0"), "a file").unwrap()).unwrap();
        ends.join().unwrap();
        assert!(new.folder.exists() && !old.folder.exists());
    }

    #[test]
    fn what_a_dead_process_left_goes_away_and_what_is_in_use_stays() {
        let place = Place::new("left");
        let store = place.store();
        let dead = store.folders.addons.join(format!("{STAGING}1-0"));
        std::fs::create_dir_all(dead.join("bin")).unwrap();
        std::fs::write(dead.join("package.zip"), "half of it").unwrap();
        let first = store.prepare_zip(&place.zip("1.0.0"), "a file").unwrap();
        assert!(!dead.exists());
        let second = store.prepare_zip(&place.zip("1.1.0"), "a file").unwrap();
        assert!(first.size() > 0 && second.size() > 0, "two questions at once do not disturb each other");
        drop((first, second));
        assert!(left(&store).is_empty());
    }

    #[test]
    fn changes_made_together_are_all_kept() {
        let place = Place::new("together");
        let store = place.store();
        store.link(&place.package("1.0.0")).unwrap();
        std::thread::scope(|scope| {
            for thread in 0..6 {
                let store = store.clone();
                scope.spawn(move || {
                    for count in 0..15 {
                        store.change("acme.sway", |entry| drop(entry.settings.insert(format!("{thread}-{count}"), json!(true)))).unwrap();
                    }
                });
            }
        });
        assert_eq!(store.get("acme.sway").unwrap().entry.settings.len(), 6 * 15);
    }

    #[test]
    fn a_package_not_accepted_leaves_nothing() {
        let place = Place::new("refused");
        let store = place.store();
        drop(store.prepare_zip(&place.zip("1.0.0"), "a file").unwrap());
        assert_eq!(std::fs::read_dir(&store.folders.addons).unwrap().count(), 0);
    }

    #[test]
    fn an_update_is_found_at_its_address() {
        let place = Place::new("update");
        let mut manifest = read_package(&place.package("0.9.0")).unwrap();
        assert_eq!(find_update(&manifest).unwrap(), None, "it has no address");
        let mut find = |id: &str, version: &str, api: u32, fault: Fault| {
            let release = json!({ "id": id, "version": version, "api": api, "file": "sway.zip", "size": 1, "sha256": "0".repeat(64) });
            manifest.update = Some(server(Arc::new(release.to_string().into_bytes()), fault).0);
            find_update(&manifest)
        };
        let version = |found: Result<Option<Release>>| found.unwrap().map(|release| release.version);
        assert_eq!(version(find("acme.sway", "0.10.0", API, Fault::None)).as_deref(), Some("0.10.0"));
        assert_eq!(version(find("acme.sway", "0.9.0", API, Fault::None)), None);
        assert_eq!(version(find("acme.sway", "1.0.0", API + 1, Fault::None)), None, "for another version of the editor");
        assert!(find("acme.other", "1.0.0", API, Fault::None).unwrap_err().to_string().contains("acme.other"));
        assert!(find("acme.sway", "../1", API, Fault::None).is_err());
        assert!(find("acme.sway", "1.0.0", API, Fault::Dies(0)).unwrap_err().is::<ureq::Error>(), "a server that does not answer");
    }

    #[test]
    fn the_zip_of_a_release_is_next_to_it_or_at_a_safe_address() {
        let release = |file: &str| Release { id: "acme.sway".into(), version: "1.0.0".into(), api: API, file: file.into(), size: 1, sha256: "0".repeat(64) };
        let at = |file: &str| zip_address("https://acme.com/sway/release.json", &release(file));
        assert_eq!(at("sway.zip").unwrap(), "https://acme.com/sway/sway.zip");
        assert_eq!(at("https://cdn.acme.com/sway.zip").unwrap(), "https://cdn.acme.com/sway.zip");
        assert!(at("http://cdn.acme.com/sway.zip").is_err());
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
        assert!(store.is_linked_to("acme.sway", &folder.join("../package-1.0.0/")).unwrap());
        assert!(!store.is_linked_to("acme.sway", &place.package("1.1.0")).unwrap(), "from elsewhere it is another program");
        store.set_enabled("acme.sway", false).unwrap();
        assert!(store.get("acme.sway").unwrap().active().is_none());
        store.remove("acme.sway", true).unwrap();
        assert!(folder.join("Sway.oxideplugin").exists());
        assert!(!store.is_linked_to("acme.sway", &folder).unwrap());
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
        let shown = addon.licenses_to_accept(&download).unwrap();
        assert_eq!(shown.len(), 1);
        store.accept("acme.sway", "models", &shown).unwrap();
        assert!(store.get("acme.sway").unwrap().licenses_to_accept(&download).unwrap().is_empty());
        std::fs::write(folder.join("licenses/models.txt"), "be better").unwrap();
        assert_eq!(store.get("acme.sway").unwrap().licenses_to_accept(&download).unwrap().len(), 1);
    }

    #[test]
    fn a_licence_that_changes_while_it_is_read_is_not_accepted() {
        let place = Place::new("licence_shown");
        let (store, folder) = (place.store(), place.package("1.0.0"));
        let addon = store.link(&folder).unwrap();
        let download = addon.manifest.as_ref().unwrap().downloads[0].clone();
        let shown = addon.licenses_to_accept(&download).unwrap();
        std::fs::write(folder.join("licenses/models.txt"), "give us everything").unwrap();
        store.accept("acme.sway", "models", &shown).unwrap();
        let missing = store.get("acme.sway").unwrap().licenses_to_accept(&download).unwrap();
        assert_eq!(missing[0].1, "give us everything");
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
