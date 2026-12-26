//! Zip of the distribution folder.

use super::cancel::{Cancel, Stoppable};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::Context;
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

/// Compresses `dir` into `zip_path`. Inside the zip the files sit under a
/// folder named like `dir`, so extracting does not scatter files.
pub fn zip_dir(dir: &Path, zip_path: &Path, cancel: &Cancel) -> anyhow::Result<u64> {
    let root = dir.file_name().context("folder without a name")?.to_string_lossy().into_owned();
    let file = File::create(zip_path).with_context(|| format!("cannot create {}", zip_path.display()))?;
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(9));
    add(&mut zip, dir, &root, options, cancel)?;
    let mut inner = zip.finish()?;
    inner.flush()?;
    drop(inner);
    Ok(std::fs::metadata(zip_path)?.len())
}

fn add<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    dir: &Path,
    prefix: &str,
    options: SimpleFileOptions,
    cancel: &Cancel,
) -> anyhow::Result<()> {
    zip.add_directory(format!("{prefix}/"), options)?;
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = format!("{prefix}/{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            add(zip, &entry.path(), &name, options, cancel)?;
        } else {
            // Zip64 only for files over 4 GiB (large packed assets).
            let large = entry.metadata()?.len() >= u32::MAX as u64;
            // On Linux the zip says which file is a program.
            let mode = if is_elf(&entry.path()) { 0o755 } else { 0o644 };
            zip.start_file(name, options.large_file(large).unix_permissions(mode))?;
            std::io::copy(&mut Stoppable(File::open(entry.path())?, cancel), zip)?;
        }
    }
    Ok(())
}

fn is_elf(path: &Path) -> bool {
    use std::io::Read;
    let mut start = [0; 4];
    File::open(path).is_ok_and(|mut file| file.read_exact(&mut start).is_ok()) && start == *b"\x7fELF"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_with_root_folder() {
        let root = std::env::temp_dir().join(format!("oxide-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("Game-1.0.0-win64");
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("Game.exe"), vec![7u8; 10_000]).unwrap();
        std::fs::write(dir.join("assets/a.txt"), "text").unwrap();
        let zip_path = root.join("out.zip");
        let size = zip_dir(&dir, &zip_path, &Cancel::default()).unwrap();
        assert!(size > 0 && size < 10_000, "compresses: {size}");

        let mut archive = zip::ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
        let names: Vec<_> = archive.file_names().map(|n| n.unwrap().into_owned()).collect();
        assert!(names.contains(&"Game-1.0.0-win64/Game.exe".to_owned()), "{names:?}");
        assert!(names.contains(&"Game-1.0.0-win64/assets/a.txt".to_owned()));
        let mut text = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("Game-1.0.0-win64/assets/a.txt").unwrap(), &mut text)
            .unwrap();
        assert_eq!(text, "text");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
