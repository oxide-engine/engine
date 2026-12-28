//! The files of the Content, as the documents read and write them: those on the disk, or
//! in a browser, where there is no disk, the ones the page has put in memory.

pub use source::*;

#[cfg(not(target_arch = "wasm32"))]
mod source {
    use std::io;
    use std::path::Path;

    /// Tells two versions of a file apart.
    pub type Stamp = std::time::SystemTime;

    pub fn read(file: &Path) -> io::Result<String> {
        std::fs::read_to_string(file)
    }

    /// Writes the file, with the folders it needs.
    pub fn write(file: &Path, text: &str) -> io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(file, text)
    }

    /// When the file was last written.
    pub fn modified(file: &Path) -> Option<Stamp> {
        std::fs::metadata(file).and_then(|data| data.modified()).ok()
    }
}

#[cfg(target_arch = "wasm32")]
mod source {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::io;
    use std::path::{Path, PathBuf};

    /// Tells two versions of a file apart: how many times it was written.
    pub type Stamp = u64;

    thread_local! {
        static FILES: RefCell<BTreeMap<PathBuf, (String, Stamp)>> = const { RefCell::new(BTreeMap::new()) };
    }

    pub fn read(file: &Path) -> io::Result<String> {
        FILES.with_borrow(|files| files.get(file).map(|(text, _)| text.clone())).ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    /// Puts a file in memory, or changes it.
    pub fn write(file: &Path, text: &str) -> io::Result<()> {
        FILES.with_borrow_mut(|files| {
            let entry = files.entry(file.to_path_buf()).or_default();
            *entry = (text.to_owned(), entry.1 + 1);
        });
        Ok(())
    }

    pub fn modified(file: &Path) -> Option<Stamp> {
        FILES.with_borrow(|files| files.get(file).map(|(_, stamp)| *stamp))
    }

    /// Every file in memory.
    pub fn list() -> Vec<PathBuf> {
        FILES.with_borrow(|files| files.keys().cloned().collect())
    }
}
