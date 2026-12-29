//! The file of a saved world: a header that a menu reads by itself, and the world,
//! compressed.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use oxide_platform::zstandard;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The first bytes of a save. The number is the version of the format; the game's data has
/// its own, [`SaveSettings::data_version`](super::SaveSettings::data_version).
const MAGIC: &[u8; 8] = b"OXSAVE2\n";
pub(super) const EXTENSION: &str = "oxsave";

/// Longer than this it is not a header (bytes).
const LONGEST_HEADER: u32 = 1 << 20;

/// Bigger than this a world is not read (bytes, once it is decompressed): a damaged file
/// must not eat the memory of a server.
const BIGGEST_WORLD: u64 = 4 << 30;

/// The values of an entity, by the full name of their type.
pub type SavedValues = BTreeMap<String, Value>;

/// The content of a save file.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SaveFile {
    pub slot: String,
    /// Seconds since 1/1/1970 (UTC).
    pub saved_at: u64,
    /// Free label for menus ("Level 2 - 3 coins").
    pub label: String,
    pub data_version: u32,
    /// The level the world is in, in the Content; empty: the game makes its own.
    pub level: String,
    /// The step of the match: what is a function of time goes on from there.
    pub step: u32,
    /// Who sat at the machine that saved: their identity.
    pub host: String,
    pub entities: Vec<SavedEntity>,
    /// Everybody who has played in this world, by identity. Also who is away.
    pub players: BTreeMap<String, SavedPlayer>,
    /// type path → value.
    pub resources: SavedValues,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SavedEntity {
    /// [`Saveable::id`](super::Saveable::id), the name, or the number of the object (`#00c4…`).
    pub id: String,
    /// It was made during play: the level does not have it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub made: bool,
    /// type path → value.
    pub components: SavedValues,
    /// Types that it had in the level and that play took away.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// How many steps to add to those in its values, to have them as the save counts them:
    /// nobody has been near it since it was saved in another match.
    #[serde(default, skip_serializing_if = "is_none")]
    pub later: u32,
}

fn is_none(steps: &u32) -> bool {
    *steps == 0
}

/// A person, with the character they had.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SavedPlayer {
    pub name: String,
    pub components: SavedValues,
    /// The pieces of their character, by the number they have in its actor; the character
    /// itself has an empty one. Empty: they had none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pawn: Vec<SavedEntity>,
    /// They are here and have their own things back: only the character is still to come.
    #[serde(skip)]
    pub(super) here: bool,
}

/// What a menu and the control API say of a slot.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Reflect)]
#[reflect(Default)]
pub struct SlotInfo {
    pub slot: String,
    pub saved_at: u64,
    pub label: String,
    pub data_version: u32,
    pub level: String,
    pub entities: usize,
    /// The names of who has played in it.
    pub players: Vec<String>,
    /// Size of the file.
    #[serde(default)]
    pub bytes: u64,
}

impl SaveFile {
    fn info(&self) -> SlotInfo {
        SlotInfo {
            slot: self.slot.clone(),
            saved_at: self.saved_at,
            label: self.label.clone(),
            data_version: self.data_version,
            level: self.level.clone(),
            entities: self.entities.len(),
            players: self.players.values().map(|player| player.name.clone()).collect(),
            bytes: 0,
        }
    }
}

pub(super) fn slot_path(directory: &Path, slot: &str) -> Result<PathBuf, String> {
    let valid = !slot.is_empty() && slot.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    if !valid {
        return Err(format!("invalid slot name \"{slot}\" (use letters, digits, - and _)"));
    }
    Ok(directory.join(format!("{slot}.{EXTENSION}")))
}

/// Writes a file atomically: first a temporary file next to it, then the
/// rename. A crash halfway leaves the old file intact.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

pub(super) fn write(directory: &Path, file: &SaveFile) -> Result<SlotInfo, String> {
    let path = slot_path(directory, &file.slot)?;
    let mut info = file.info();
    let header = serde_json::to_vec(&info).map_err(|err| err.to_string())?;
    let mut bytes = MAGIC.to_vec();
    bytes.extend((header.len() as u32).to_le_bytes());
    bytes.extend(header);
    // Fast, and a tenth of the size: the names of the types repeat.
    bytes.extend(zstandard::compress_with(3, |out| serde_json::to_writer(out, file).map_err(Into::into)).map_err(|err| err.to_string())?);
    write_atomic(&path, &bytes).map_err(|err| format!("{}: {err}", path.display()))?;
    info.bytes = bytes.len() as u64;
    Ok(info)
}

/// The header, and the rest of the file still to read.
fn open(path: &Path) -> Result<(SlotInfo, std::io::BufReader<std::fs::File>), String> {
    let wrong = |err: &dyn std::fmt::Display| format!("{}: {err}", path.display());
    let file = std::fs::File::open(path).map_err(|err| wrong(&err))?;
    let bytes = file.metadata().map_err(|err| wrong(&err))?.len();
    let mut file = std::io::BufReader::new(file);
    let mut start = [0; 12];
    file.read_exact(&mut start).map_err(|err| wrong(&err))?;
    if start[..6] != MAGIC[..6] {
        return Err(wrong(&"not an Oxide save"));
    }
    if start[..8] != MAGIC[..] {
        return Err(wrong(&"a save of another version of the engine"));
    }
    let length = u32::from_le_bytes([start[8], start[9], start[10], start[11]]);
    if length > LONGEST_HEADER {
        return Err(wrong(&"the header is damaged"));
    }
    let mut header = vec![0; length as usize];
    file.read_exact(&mut header).map_err(|err| wrong(&err))?;
    let info: SlotInfo = serde_json::from_slice(&header).map_err(|err| wrong(&err))?;
    Ok((SlotInfo { bytes, ..info }, file))
}

pub(super) fn read(path: &Path) -> Result<SaveFile, String> {
    let (_, file) = open(path)?;
    let world = zstandard::reader(file).map_err(|err| format!("{}: {err}", path.display()))?;
    serde_json::from_reader(std::io::BufReader::new(world.take(BIGGEST_WORLD))).map_err(|err| format!("{}: {err}", path.display()))
}

/// The slots on disk, the last one written first. Only the headers are read.
pub(super) fn list(directory: &Path) -> Result<Vec<SlotInfo>, String> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.to_string()),
    };
    let mut slots: Vec<SlotInfo> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|extension| extension == EXTENSION))
        .filter_map(|entry| Some(open(&entry.path()).ok()?.0))
        .collect();
    slots.sort_by_key(|slot| std::cmp::Reverse(slot.saved_at));
    Ok(slots)
}
