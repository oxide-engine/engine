//! The fingerprint of this crate's sources, used as the protocol version.
//!
//! Editor, game and CLI are always built from the same engine sources, so
//! instead of a number bumped by hand they compare a hash of
//! `crates/oxide_protocol/src`. Any change to the contract (even a comment)
//! gives a new version; a game built from older sources is rebuilt, never
//! talked to. There is no backward compatibility to keep.
//!
//! Std only: `build.rs` includes this file as a module.

use std::path::Path;

/// FNV-1a (32 bit) over every `.rs` file under `src`, in path order, with the
/// relative path (forward slashes) and the text without `\r`, so checkouts
/// with different line endings agree. `None` if the folder cannot be read.
pub fn source_fingerprint(src: &Path) -> Option<u32> {
    let mut files = Vec::new();
    collect(src, src, &mut files).ok()?;
    if files.is_empty() {
        return None;
    }
    files.sort();
    let mut hash: u32 = 0x811c_9dc5;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            if *byte == b'\r' {
                continue;
            }
            hash ^= u32::from(*byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
    };
    for (relative, path) in &files {
        feed(relative.as_bytes());
        feed(&[0]);
        feed(&std::fs::read(path).ok()?);
        feed(&[0]);
    }
    // 0 means "unknown" to the callers.
    Some(hash.max(1))
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, std::path::PathBuf)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(root, &path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
            out.push((relative, path));
        }
    }
    Ok(())
}

/// Parses the decimal number `build.rs` passes in an environment variable.
pub(crate) const fn parse_u32(text: &str) -> u32 {
    let bytes = text.as_bytes();
    let mut value: u32 = 0;
    let mut i = 0;
    while i < bytes.len() {
        value = value * 10 + (bytes[i] - b'0') as u32;
        i += 1;
    }
    value
}
