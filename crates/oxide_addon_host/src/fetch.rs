//! The large files of an add-on: models, libraries.
//!
//! A download goes on from where it had stopped, also in another editor; a file gets its name
//! only once its checksum is right; files already there, from another program or put there by
//! the user, are checked and used. In a folder chosen by the user a file that is another one is
//! never touched: the download says which it is, and stops. The licences are asked before, by whoever starts it
//! ([`crate::Addon::licenses_to_accept`]).

use crate::download::{Download, checksum_unless, forget_parts, received};
use crate::lock::Lock;
use crate::store::{Addon, DownloadEntry, Stamp, Store};
use anyhow::{Context as _, Result, bail, ensure};
use oxide_protocol::addon::{DownloadDef, DownloadState, DownloadStatus, FileDef};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Room that stays free on the disk.
const MARGIN: u64 = 512 * 1024 * 1024;

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    PathBuf::from(name)
}

/// Names that no other program gives: the folder may be one where the user keeps other files.
fn partial(path: &Path) -> PathBuf {
    with_suffix(path, ".oxide-part")
}

fn lock_path(path: &Path) -> PathBuf {
    with_suffix(path, ".oxide-lock")
}

/// `true` if the file is the one that was checked.
fn is_checked(folder: &Path, file: &FileDef, entry: &DownloadEntry) -> bool {
    let stamp = Stamp::of(&folder.join(&file.path), &file.sha256).filter(|stamp| stamp.size == file.size);
    stamp.is_some() && entry.checked.get(&file.path) == stamp.as_ref()
}

/// How a download is on the disk, without reading its files.
pub fn on_disk(store: &Store, addon: &Addon, def: &DownloadDef) -> DownloadState {
    let folder = store.download_folder(addon, &def.id);
    let entry = addon.entry.downloads.get(&def.id).cloned().unwrap_or_default();
    let ready = def.files.iter().all(|file| is_checked(&folder, file, &entry));
    let here = def.files.iter().map(|file| {
        let path = folder.join(&file.path);
        if std::fs::metadata(&path).is_ok_and(|found| found.len() == file.size) { file.size } else { received(&partial(&path), file.size, &file.sha256) }
    });
    let received = here.sum();
    let state = match received {
        _ if ready => DownloadStatus::Ready,
        0 => DownloadStatus::Missing,
        _ => DownloadStatus::Paused,
    };
    DownloadState { id: def.id.clone(), name: def.name.clone(), size: def.size(), received, folder: folder.to_string_lossy().into_owned(), state, error: None }
}

/// The bytes free for this user on the disk of a folder that may not be there yet.
pub fn free_space(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt as _;
    let there = folder.ancestors().find(|folder| folder.is_dir())?;
    let wide: Vec<u16> = there.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: `wide` ends with a zero and lives for the whole call.
    unsafe { windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(windows::core::PCWSTR(wide.as_ptr()), Some(&mut free), None, None).ok()? };
    Some(free)
}

/// A download that goes on, in a thread of its own.
pub struct Fetch {
    def: DownloadDef,
    folder: PathBuf,
    /// The folder is in the data of the add-on: nothing in it is of the user.
    own_folder: bool,
    /// Of the files that are done, and of the one that is coming.
    done: AtomicU64,
    current: AtomicU64,
    cancel: AtomicBool,
    status: Mutex<(DownloadStatus, Option<String>)>,
}

impl Fetch {
    /// `ended` is called once, from the thread of the download.
    pub fn start(store: Store, addon: &Addon, def: &DownloadDef, ended: impl FnOnce(&Fetch) + Send + 'static) -> Arc<Self> {
        let folder = store.download_folder(addon, &def.id);
        let entry = addon.entry.downloads.get(&def.id).cloned().unwrap_or_default();
        let fetch = Arc::new(Self {
            def: def.clone(),
            own_folder: folder.starts_with(store.data_folder(&addon.id)),
            folder,
            done: AtomicU64::new(0),
            current: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            status: Mutex::new((DownloadStatus::Downloading, None)),
        });
        let (own, id) = (fetch.clone(), addon.id.clone());
        std::thread::spawn(move || {
            let mut checked = BTreeMap::new();
            let result = own.run(&entry, &mut checked);
            // Also when it fails: the files that are right need not be read again. Those it did
            // not get to may have been checked before, or by another editor.
            let written = store.change(&id, |entry| entry.downloads.entry(own.def.id.clone()).or_default().checked.extend(checked));
            *own.status.lock().unwrap() = match result.and(written) {
                Ok(()) => (DownloadStatus::Ready, None),
                Err(_) if own.cancel.load(Ordering::Relaxed) => (DownloadStatus::Paused, None),
                Err(error) => (DownloadStatus::Failed, Some(format!("{error:#}"))),
            };
            ended(&own);
        });
        fetch
    }

    /// It stops soon; what has come stays for the next time.
    pub fn pause(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// `false` once its thread has nothing more to do with the files.
    pub fn is_going(&self) -> bool {
        matches!(self.status.lock().unwrap().0, DownloadStatus::Downloading | DownloadStatus::Checking)
    }

    pub fn state(&self) -> DownloadState {
        let (state, error) = self.status.lock().unwrap().clone();
        DownloadState {
            id: self.def.id.clone(),
            name: self.def.name.clone(),
            size: self.def.size(),
            received: self.done.load(Ordering::Relaxed) + self.current.load(Ordering::Relaxed),
            folder: self.folder.to_string_lossy().into_owned(),
            state,
            error,
        }
    }

    fn say(&self, status: DownloadStatus) {
        self.status.lock().unwrap().0 = status;
    }

    fn run(&self, entry: &DownloadEntry, checked: &mut BTreeMap<String, Stamp>) -> Result<()> {
        std::fs::create_dir_all(&self.folder).with_context(|| format!("cannot make the folder {}", self.folder.display()))?;
        let mut missing = Vec::new();
        for file in &self.def.files {
            let path = self.folder.join(&file.path);
            let found = Stamp::of(&path, "");
            let right = is_checked(&self.folder, file, entry) || self.has_right_sum(&path, file)?;
            if right {
                self.finish(&path, file, checked);
            } else {
                self.is_free(&path)?;
                missing.push((path, file, found));
            }
        }
        let to_come: u64 = missing.iter().map(|(path, file, _)| file.size - received(&partial(path), file.size, &file.sha256)).sum();
        // A download that was interrupted has its whole size on the disk already.
        let to_write: u64 = missing.iter().filter(|(path, ..)| !partial(path).exists()).map(|(_, file, _)| file.size).sum();
        if let Some(free) = free_space(&self.folder) {
            ensure!(to_come == 0 || free > to_write.saturating_add(MARGIN), "there is not enough room on the disk: it needs {}, and {} are free", gigabytes(to_write + MARGIN), gigabytes(free));
        }
        for (path, file, found) in missing {
            self.fetch(&path, file, found)?;
            self.finish(&path, file, checked);
        }
        Ok(())
    }

    /// An error if a file of the user is where one of the download goes.
    fn is_free(&self, path: &Path) -> Result<()> {
        ensure!(self.own_folder || !path.exists(), "{} is another file, and it is not replaced: move it elsewhere, or choose another folder", path.display());
        Ok(())
    }

    fn finish(&self, path: &Path, file: &FileDef, checked: &mut BTreeMap<String, Stamp>) {
        if let Some(stamp) = Stamp::of(path, &file.sha256) {
            checked.insert(file.path.clone(), stamp);
        }
        self.current.store(0, Ordering::Relaxed);
        self.done.fetch_add(file.size, Ordering::Relaxed);
    }

    fn has_right_sum(&self, path: &Path, file: &FileDef) -> Result<bool> {
        if std::fs::metadata(path).map_or(0, |found| found.len()) != file.size {
            return Ok(false);
        }
        self.say(DownloadStatus::Checking);
        let sum = checksum_unless(path, &self.cancel)?;
        self.say(DownloadStatus::Downloading);
        match sum {
            Some(sum) => Ok(sum.eq_ignore_ascii_case(&file.sha256)),
            None => bail!("canceled"),
        }
    }

    /// `found`: what was in its place when it was looked at.
    fn fetch(&self, path: &Path, file: &FileDef, found: Option<Stamp>) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let part = partial(path);
        let name = &file.path;
        // Two that write the same parts would each spoil those of the other.
        let lock = Lock::take(&lock_path(path), Duration::from_millis(500)).with_context(|| format!("cannot write in {}", self.folder.display()))?;
        let _lock = lock.with_context(|| format!("\"{name}\" is being downloaded already, by another editor"))?;
        // The other one may have finished in the meantime.
        if Stamp::of(path, "") != found && self.has_right_sum(path, file)? {
            return Ok(());
        }
        Download { url: &file.url, size: file.size, sha256: &file.sha256, path: &part, received: &self.current, cancel: &self.cancel }
            .run_and_keep_parts()
            .with_context(|| format!("\"{name}\" did not come"))?;
        if !self.has_right_sum(&part, file)? {
            let _ = std::fs::remove_file(&part);
            forget_parts(&part);
            bail!("\"{name}\" is not the file that was expected: its checksum is another");
        }
        // It took a while: something may have been put there.
        self.is_free(path)?;
        std::fs::rename(&part, path).with_context(|| format!("cannot write {}", path.display()))?;
        forget_parts(&part);
        Ok(())
    }
}

/// `9.2 GB`, `340 MB`.
pub fn gigabytes(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{} MB", bytes.div_ceil(1_000_000)),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::tests::{Fault, sample, server};
    use crate::store::Folders;
    use sha2::{Digest as _, Sha256};
    use std::sync::mpsc::channel;

    struct Place {
        folder: PathBuf,
        store: Store,
        data: Arc<Vec<u8>>,
    }

    impl Place {
        /// An add-on whose download is one file, on a server that does `fault`.
        fn new(name: &str, size: u64, fault: Fault) -> (Self, Arc<AtomicU64>) {
            let folder = std::env::temp_dir().join(format!("oxide_addon_fetch_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(folder.join("package")).unwrap();
            let data = sample(size);
            let place = Self { store: Store::new(Folders::in_folder(&folder)), folder, data };
            let (url, sent) = server(place.data.clone(), fault);
            place.serve(&url);
            place.store.link(&place.folder.join("package")).unwrap();
            (place, sent)
        }

        fn serve(&self, url: &str) {
            let sum: String = Sha256::digest(&*self.data).iter().map(|byte| format!("{byte:02x}")).collect();
            let manifest = format!(
                "id = \"acme.sway\"\nname = \"Sway\"\nversion = \"1\"\napi = 1\nprogram = \"a.exe\"\n[[download]]\nid = \"models\"\nname = \"Models\"\n\
                 files = [{{ url = \"{url}\", path = \"sub/model.bin\", size = {}, sha256 = \"{sum}\" }}]\n",
                self.data.len()
            );
            std::fs::write(self.folder.join("package/a.oxideplugin"), manifest).unwrap();
        }

        fn addon(&self) -> (Addon, DownloadDef) {
            let addon = self.store.get("acme.sway").unwrap();
            let def = addon.manifest.as_ref().unwrap().downloads[0].clone();
            (addon, def)
        }

        fn on_disk(&self) -> DownloadState {
            let (addon, def) = self.addon();
            on_disk(&self.store, &addon, &def)
        }

        fn fetch(&self) -> DownloadState {
            let (addon, def) = self.addon();
            let (sender, receiver) = channel();
            Fetch::start(self.store.clone(), &addon, &def, move |fetch| sender.send(fetch.state()).unwrap());
            receiver.recv_timeout(Duration::from_secs(60)).unwrap()
        }

        /// The user chooses a folder, with this file in it.
        fn choose_folder(&self, content: &[u8]) -> PathBuf {
            let own = self.folder.join("my models");
            std::fs::create_dir_all(own.join("sub")).unwrap();
            std::fs::write(own.join("sub/model.bin"), content).unwrap();
            self.store.change("acme.sway", |entry| entry.downloads.entry("models".into()).or_default().folder = Some(own.clone())).unwrap();
            own.join("sub/model.bin")
        }

        fn model(&self) -> PathBuf {
            self.folder.join("addon-data/acme.sway/models/sub/model.bin")
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    #[test]
    fn a_download_comes_and_is_remembered() {
        let (place, sent) = Place::new("comes", 300_000, Fault::None);
        assert_eq!(place.on_disk().state, DownloadStatus::Missing);
        let state = place.fetch();
        assert_eq!((state.state, state.error), (DownloadStatus::Ready, None));
        assert_eq!(state.received, 300_000);
        assert_eq!(std::fs::read(place.model()).unwrap(), *place.data);
        assert_eq!(place.on_disk().state, DownloadStatus::Ready);
        assert_eq!(place.fetch().state, DownloadStatus::Ready);
        assert_eq!(sent.load(Ordering::Relaxed), 300_000, "it is downloaded once");
    }

    #[test]
    fn a_file_of_the_user_is_checked_and_used() {
        let (place, sent) = Place::new("own", 100_000, Fault::None);
        place.choose_folder(&place.data);
        assert_eq!(place.on_disk().state, DownloadStatus::Paused, "it is there, not checked yet");
        assert_eq!(place.fetch().state, DownloadStatus::Ready);
        assert_eq!(sent.load(Ordering::Relaxed), 0);
        place.store.remove("acme.sway", true).unwrap();
    }

    #[test]
    fn a_file_that_changed_is_not_ready() {
        let (place, _) = Place::new("changed", 100_000, Fault::None);
        place.fetch();
        std::fs::write(place.model(), vec![0; 100_000]).unwrap();
        assert_ne!(place.on_disk().state, DownloadStatus::Ready);
        assert_eq!(place.fetch().state, DownloadStatus::Ready);
        assert_eq!(std::fs::read(place.model()).unwrap(), *place.data);
    }

    #[test]
    fn another_file_of_the_user_is_never_replaced() {
        let (place, sent) = Place::new("theirs", 100_000, Fault::None);
        for content in [vec![7; 100_000], b"a short one".to_vec()] {
            let theirs = place.choose_folder(&content);
            let state = place.fetch();
            assert_eq!(state.state, DownloadStatus::Failed);
            let error = state.error.unwrap();
            assert!(error.contains(&*theirs.to_string_lossy()), "it says which file: {error}");
            assert_eq!(std::fs::read(&theirs).unwrap(), content);
        }
        assert_eq!(sent.load(Ordering::Relaxed), 0, "it stops before downloading");
    }

    #[test]
    fn a_check_that_was_interrupted_does_not_download_again() {
        let (place, sent) = Place::new("check", 100_000, Fault::None);
        // As it is when the editor closes between the last byte and the end of the check.
        let part = partial(&place.model());
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        let file = place.addon().1.files[0].clone();
        let (received, cancel) = (AtomicU64::new(0), AtomicBool::new(false));
        Download { url: &file.url, size: file.size, sha256: &file.sha256, path: &part, received: &received, cancel: &cancel }.run_and_keep_parts().unwrap();
        assert_eq!((place.on_disk().state, place.on_disk().received), (DownloadStatus::Paused, 100_000));
        assert_eq!(place.fetch().state, DownloadStatus::Ready);
        assert_eq!(sent.load(Ordering::Relaxed), 100_000);
        let left: Vec<_> = std::fs::read_dir(place.model().parent().unwrap()).unwrap().flatten().map(|entry| entry.file_name()).collect();
        assert_eq!(left, ["model.bin"], "no leftovers");
    }

    #[test]
    fn two_editors_do_not_write_the_same_file() {
        let (place, sent) = Place::new("two", 100_000, Fault::None);
        std::fs::create_dir_all(place.model().parent().unwrap()).unwrap();
        std::fs::write(partial(&place.model()), "what the other one has written").unwrap();
        let other = Lock::take(&lock_path(&place.model()), Duration::ZERO).unwrap().unwrap();
        let state = place.fetch();
        assert!(state.error.unwrap().contains("another editor"));
        assert_eq!(std::fs::read(partial(&place.model())).unwrap(), b"what the other one has written");
        assert_eq!(sent.load(Ordering::Relaxed), 0);
        drop(other);
        assert_eq!(place.fetch().state, DownloadStatus::Ready);
    }

    #[test]
    fn a_download_that_fails_keeps_what_was_checked_before() {
        let (place, _) = Place::new("stamps", 100_000, Fault::None);
        assert_eq!(place.fetch().state, DownloadStatus::Ready);
        let (addon, def) = place.addon();
        // Another editor, that started before and knows nothing of it.
        let mut before = addon.clone();
        before.entry.downloads.clear();
        let (sender, receiver) = channel();
        let fetch = Fetch::start(place.store.clone(), &before, &def, move |fetch| sender.send(fetch.state()).unwrap());
        fetch.pause();
        receiver.recv_timeout(Duration::from_secs(60)).unwrap();
        assert!(!fetch.is_going());
        assert_eq!(place.on_disk().state, DownloadStatus::Ready);
    }

    #[test]
    fn a_wrong_file_never_gets_its_name() {
        let (place, _) = Place::new("wrong", 100_000, Fault::None);
        let other = Arc::new(vec![7; 100_000]);
        place.serve(&server(other, Fault::None).0);
        let state = place.fetch();
        assert_eq!(state.state, DownloadStatus::Failed);
        assert!(state.error.unwrap().contains("checksum"));
        assert!(!place.model().exists());
    }

    #[test]
    fn a_pause_keeps_what_has_come() {
        let (place, _) = Place::new("pause", 100_000, Fault::None);
        let (addon, def) = place.addon();
        let (sender, receiver) = channel();
        let fetch = Fetch::start(place.store.clone(), &addon, &def, move |fetch| sender.send(fetch.state()).unwrap());
        fetch.pause();
        let state = receiver.recv_timeout(Duration::from_secs(60)).unwrap();
        // So small that it may have come before the pause.
        assert!(matches!(state.state, DownloadStatus::Paused | DownloadStatus::Ready), "{state:?}");
        assert_eq!(place.fetch().state, DownloadStatus::Ready);
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!([gigabytes(9_180_000_000), gigabytes(340_000_000), gigabytes(1200)], ["9.2 GB", "340 MB", "2 KB"]);
    }

    #[test]
    fn this_disk_has_room() {
        assert!(free_space(&std::env::temp_dir().join("not/there")).unwrap() > 0);
    }
}
