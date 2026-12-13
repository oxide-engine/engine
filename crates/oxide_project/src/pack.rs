//! Archivio `.oxpak` del gioco distribuito (design: `docs/asset-pipeline.md` §7).
//!
//! ```text
//! header   32 byte: "OXPK", versione u32, offset u64 e dimensione u64 del TOC, 8 riservati
//! blob...  ognuno allineato a 4 KiB
//! TOC      JSON: percorso logico → (sorgente, offset, dimensione)
//! ```
//!
//! Il TOC è il [`Manifest`](crate::Manifest) con intervalli al posto dei file:
//! il runtime cambia backend, non interfaccia. I blob sono salvati così come
//! sono (i KTX2 sono già zstd); i frame zstd per glTF e buffer arriveranno con
//! lo streaming.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::{AssetGuid, ContentPath};

pub const PACK_MAGIC: &[u8; 4] = b"OXPK";
pub const PACK_VERSION: u32 = 1;
pub const PACK_ALIGN: u64 = 4096;
const HEADER_SIZE: u64 = 32;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PackIndex {
    pub entries: BTreeMap<ContentPath, PackEntry>,
    /// Il livello con cui parte il gioco (`[game] start_level`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_level: Option<ContentPath>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackEntry {
    pub source: AssetGuid,
    pub offset: u64,
    pub size: u64,
}

/// Una voce da scrivere: percorso logico, sorgente e file da cui leggere i byte.
pub struct PackInput<'a> {
    pub path: &'a str,
    pub source: AssetGuid,
    pub file: &'a Path,
}

#[derive(Clone, Debug, Default)]
pub struct PackStats {
    pub entries: u64,
    /// Byte dei blob, senza padding né TOC.
    pub payload: u64,
    /// Dimensione del file scritto.
    pub file_size: u64,
}

/// Scrive l'archivio in `out` (passando da un file temporaneo).
pub fn write_pack<'a>(
    out: &Path,
    inputs: impl IntoIterator<Item = PackInput<'a>>,
    start_level: Option<&str>,
) -> anyhow::Result<PackStats> {
    let tmp = out.with_extension("oxpak.tmp");
    let mut writer = BufWriter::with_capacity(1 << 20, File::create(&tmp)?);
    writer.write_all(&[0; HEADER_SIZE as usize])?;
    let mut position = HEADER_SIZE;
    let mut index = PackIndex { start_level: start_level.map(str::to_owned), ..Default::default() };
    let mut stats = PackStats::default();

    for input in inputs {
        let padding = position.next_multiple_of(PACK_ALIGN) - position;
        writer.write_all(&vec![0; padding as usize])?;
        position += padding;
        let mut source = File::open(input.file)
            .with_context(|| format!("opening {}", input.file.display()))?;
        let size = std::io::copy(&mut source, &mut writer)?;
        let entry = PackEntry { source: input.source, offset: position, size };
        if index.entries.insert(input.path.to_owned(), entry).is_some() {
            bail!("duplicate path in the package: {}", input.path);
        }
        position += size;
        stats.entries += 1;
        stats.payload += size;
    }

    let toc = serde_json::to_vec(&index)?;
    writer.write_all(&toc)?;
    let mut file = writer.into_inner().map_err(|e| e.into_error())?;
    file.seek(SeekFrom::Start(0))?;
    let mut header = Vec::with_capacity(HEADER_SIZE as usize);
    header.extend_from_slice(PACK_MAGIC);
    header.extend_from_slice(&PACK_VERSION.to_le_bytes());
    header.extend_from_slice(&position.to_le_bytes());
    header.extend_from_slice(&(toc.len() as u64).to_le_bytes());
    header.extend_from_slice(&[0; 8]);
    file.write_all(&header)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, out)?;
    stats.file_size = position + toc.len() as u64;
    Ok(stats)
}

/// Archivio aperto: legge il TOC una volta, poi intervalli su richiesta.
/// Le letture posizionali non spostano il cursore, quindi è usabile da più
/// thread insieme.
pub struct PackReader {
    file: File,
    index: PackIndex,
}

impl PackReader {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut header = [0u8; HEADER_SIZE as usize];
        file.read_exact(&mut header).context("truncated package")?;
        ensure!(&header[..4] == PACK_MAGIC, "{} is not an .oxpak", path.display());
        let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
        ensure!(version == PACK_VERSION, "unsupported package version {version}");
        let toc_offset = u64::from_le_bytes(header[8..16].try_into().unwrap());
        let toc_size = u64::from_le_bytes(header[16..24].try_into().unwrap());
        let mut toc = vec![0; toc_size as usize];
        file.seek(SeekFrom::Start(toc_offset))?;
        file.read_exact(&mut toc).context("truncated TOC")?;
        let index = serde_json::from_slice(&toc).context("invalid TOC")?;
        Ok(Self { file, index })
    }

    pub fn index(&self) -> &PackIndex {
        &self.index
    }

    pub fn get(&self, path: &str) -> Option<&PackEntry> {
        self.index.entries.get(path)
    }

    pub fn read(&self, entry: &PackEntry) -> std::io::Result<Vec<u8>> {
        self.read_range(entry, 0, entry.size)
    }

    /// `len` byte della voce a partire da `offset` (relativo alla voce): serve
    /// a chi legge a pezzi, come le pagine di streaming di Facet.
    pub fn read_range(&self, entry: &PackEntry, offset: u64, len: u64) -> std::io::Result<Vec<u8>> {
        if offset.checked_add(len).is_none_or(|end| end > entry.size) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let mut bytes = vec![0; len as usize];
        let mut done = 0;
        while done < bytes.len() {
            let n = read_at(&self.file, &mut bytes[done..], entry.offset + offset + done as u64)?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            done += n;
        }
        Ok(bytes)
    }
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrittura_e_lettura() {
        let dir = std::env::temp_dir().join(format!("oxide_pack_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        std::fs::write(&a, b"data").unwrap();
        std::fs::write(&b, vec![7u8; 5000]).unwrap();
        let (ga, gb) = (AssetGuid::new(), AssetGuid::new());
        let out = dir.join("game.oxpak");
        let stats = write_pack(
            &out,
            [
                PackInput { path: "x/a.gltf", source: ga, file: &a },
                PackInput { path: "x/b.ktx2", source: gb, file: &b },
            ],
            Some("x/a.gltf"),
        )
        .unwrap();
        assert_eq!(stats.entries, 2);
        assert_eq!(stats.payload, 5004);
        assert_eq!(std::fs::metadata(&out).unwrap().len(), stats.file_size);

        let pack = PackReader::open(&out).unwrap();
        assert_eq!(pack.index().start_level.as_deref(), Some("x/a.gltf"));
        let ea = pack.get("x/a.gltf").unwrap();
        let eb = pack.get("x/b.ktx2").unwrap();
        assert_eq!(ea.offset % PACK_ALIGN, 0);
        assert_eq!(eb.offset % PACK_ALIGN, 0);
        assert_eq!(ea.source, ga);
        assert_eq!(pack.read(ea).unwrap(), b"data");
        assert_eq!(pack.read(eb).unwrap(), vec![7u8; 5000]);
        assert!(pack.get("missing").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
