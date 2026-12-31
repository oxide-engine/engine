//! A file that says that somebody is at work, for the editors and the command lines of this
//! computer, and for the threads of each.
//!
//! The file is there only while it is held: Windows removes it with its last handle, also when
//! the process is killed.

use std::fs::File;
use std::io;
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

const GENERIC_WRITE: u32 = 0x4000_0000;
const DELETE: u32 = 0x0001_0000;
/// Nobody else can write it, so nobody else can take it; the folder it is in can still be deleted.
const FILE_SHARE_DELETE: u32 = 4;
const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;

const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_SHARING_VIOLATION: i32 = 32;

#[derive(Debug)]
pub struct Lock(#[expect(dead_code, reason = "it holds the lock while it is open")] File);

impl Lock {
    /// `None` if somebody else still holds it after `patience`.
    pub fn take(path: &Path, patience: Duration) -> io::Result<Option<Self>> {
        let until = Instant::now() + patience;
        loop {
            let file = File::options()
                .write(true)
                .create(true)
                .access_mode(GENERIC_WRITE | DELETE)
                .share_mode(FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
                .open(path);
            match file {
                Ok(file) => return Ok(Some(Self(file))),
                // The access is denied also while the file of before is going away.
                Err(error) if matches!(error.raw_os_error(), Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED)) && Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => return Ok(None),
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_at_a_time_holds_it_and_it_leaves_no_file() {
        let folder = std::env::temp_dir().join(format!("oxide_addon_lock_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.lock");
        let first = Lock::take(&path, Duration::ZERO).unwrap().unwrap();
        assert!(Lock::take(&path, Duration::from_millis(20)).unwrap().is_none());
        let waiting = std::thread::spawn({
            let path = path.clone();
            move || Lock::take(&path, Duration::from_secs(30)).unwrap().is_some()
        });
        drop(first);
        assert!(waiting.join().unwrap());
        assert!(!path.exists());

        let _held = Lock::take(&path, Duration::ZERO).unwrap().unwrap();
        std::fs::remove_dir_all(&folder).expect("a lock does not hold the folder it is in");
    }
}
