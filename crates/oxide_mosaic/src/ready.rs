//! A level as a packaged game has it: ready to be played.
//!
//! What is known of its objects is a table, read when the level is opened. Their text is in
//! pieces that are compressed one by one: each has what stands in one of the smallest cells,
//! and the game reads it when somebody comes near. Pieces that are near in the world are near
//! in the file too.
//!
//! [`make`] takes from the file of the last time every piece whose objects are the same: an
//! object that changes costs its piece, and not the world.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::Arc;

use oxide_platform::zstandard;
use serde::{Deserialize, Serialize};

use crate::grid::Cell;
use crate::index::{Index, Object};

pub const EXTENSION: &str = "oxworld";
const MAGIC: [u8; 8] = *b"OXWORLD1";
/// The first bytes of the file: what it is, and how long the table is, packed and not.
pub const HEAD: usize = 16;
/// The side of the squares of which each has its piece, in metres.
const SIDE: f32 = 64.0;
/// How hard the pieces are compressed: it is done once, and reading them costs the same.
const EFFORT: i32 = 12;

/// `levels/city.scn.ron` is ready in `levels/city.oxworld`.
pub fn file_of(level: &str) -> String {
    format!("{}.{EXTENSION}", level.strip_suffix(".scn.ron").unwrap_or(level))
}

/// What tells a text from another one.
pub type Key = [u8; 16];

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Piece {
    key: Key,
    /// From the end of the table.
    at: u64,
    size: u32,
    plain: u32,
}

#[derive(Serialize, Deserialize)]
struct Table {
    words: Vec<String>,
    kinds: Vec<Vec<String>>,
    radii: BTreeMap<String, f32>,
    pieces: Vec<Piece>,
    objects: Vec<Object>,
}

/// A file that was made, and how many of its pieces are those of the last time.
#[derive(Debug)]
pub struct Made {
    pub bytes: Vec<u8>,
    pub pieces: usize,
    pub kept: usize,
}

/// The file of a level, without what is in the file of the level itself: that is always
/// loaded, and stays as it is. `radii`: how far every model goes from its origin (m).
pub fn make(index: &Index, radii: &BTreeMap<String, f32>, old: Option<&[u8]>, key: impl Fn(&str) -> Key + Sync) -> Result<Made, String> {
    let reach = |model: &str| radii.get(model).copied().unwrap_or(0.0);
    let mut squares: BTreeMap<(u8, u64, i32, i32), Vec<u64>> = BTreeMap::new();
    for root in index.roots().filter(|root| root.tile.is_some()) {
        let at = [root.place.translation[0], root.place.translation[1]];
        let cell = Cell::of(at, index.reach(root.number, &reach, &|_| 0.0), SIDE);
        // The largest first: they are seen from the farthest away.
        squares.entry((Cell::LAST_STEP - cell.step, along_the_world(cell), cell.x, cell.y)).or_default().push(root.number);
    }
    let mut texts: Vec<String> = Vec::with_capacity(squares.len());
    let mut objects = Vec::with_capacity(index.len());
    for (piece, mut roots) in squares.into_values().enumerate() {
        roots.sort_unstable();
        let mut text = String::new();
        for object in roots.iter().flat_map(|root| index.with_descendants(*root)).filter_map(|number| index.get(number)) {
            let start = text.len() as u32;
            text.push_str(index.body(object));
            objects.push(Object { tile: None, piece: Some(piece as u32), body: start..text.len() as u32, ..object.clone() });
        }
        texts.push(text);
    }

    let known: HashMap<Key, (&[u8], u32)> = old.and_then(|old| pieces_of(old).ok()).unwrap_or_default();
    let packed = in_parallel(&texts, |text| {
        let key = key(text);
        match known.get(&key).filter(|(_, plain)| *plain as usize == text.len()) {
            Some((bytes, _)) => Ok((key, bytes.to_vec(), true)),
            None => zstandard::compress(text.as_bytes(), EFFORT).map(|bytes| (key, bytes, false)).map_err(|err| err.to_string()),
        }
    });
    let (mut pieces, mut all, mut kept) = (Vec::with_capacity(texts.len()), Vec::new(), 0);
    for (packed, text) in packed.into_iter().zip(&texts) {
        let (key, bytes, was_there) = packed?;
        pieces.push(Piece { key, at: all.len() as u64, size: bytes.len() as u32, plain: text.len() as u32 });
        all.extend_from_slice(&bytes);
        kept += usize::from(was_there);
    }
    let count = pieces.len();
    let table = Table {
        words: index.words().map(str::to_owned).collect(),
        kinds: index.kinds().map(|kind| kind.iter().map(|path| path.to_string()).collect()).collect(),
        radii: radii.clone(),
        pieces,
        objects,
    };
    let table = postcard::to_stdvec(&table).map_err(|err| err.to_string())?;
    let packed = zstandard::compress(&table, EFFORT).map_err(|err| err.to_string())?;
    let mut bytes = Vec::with_capacity(HEAD + packed.len() + all.len());
    bytes.extend_from_slice(&MAGIC);
    bytes.extend_from_slice(&(packed.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(table.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&packed);
    bytes.extend_from_slice(&all);
    Ok(Made { bytes, pieces: count, kept })
}

/// Squares with near numbers are near on the ground: the bits of X and Y in turn.
fn along_the_world(cell: Cell) -> u64 {
    let spread = |index: i32| (0..32).fold(0u64, |out, bit| out | (u64::from((index as u32 ^ 0x8000_0000) >> bit & 1) << (2 * bit)));
    spread(cell.x) | spread(cell.y) << 1
}

/// The order is kept.
fn in_parallel<A: Sync, B: Send>(items: &[A], work: impl Fn(&A) -> B + Sync) -> Vec<B> {
    let threads = std::thread::available_parallelism().map_or(1, |threads| threads.get().min(16));
    let share = items.len().div_ceil(threads).max(1);
    if threads == 1 || items.len() < 16 {
        return items.iter().map(work).collect();
    }
    std::thread::scope(|scope| {
        let workers: Vec<_> = items.chunks(share).map(|some| scope.spawn(|| some.iter().map(&work).collect::<Vec<B>>())).collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    })
}

/// How many bytes from the beginning of a file are needed to [`open`] it.
pub fn table_end(head: &[u8]) -> Result<u64, String> {
    let head = head.get(..HEAD).ok_or("it is cut")?;
    if head[..8] != MAGIC {
        return Err("it is not a level of this version of the engine".to_owned());
    }
    Ok(HEAD as u64 + u64::from(number(head, 8)))
}

fn number(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn table(bytes: &[u8]) -> Result<(Table, u64), String> {
    let end = table_end(bytes)?;
    let packed = bytes.get(HEAD..end as usize).ok_or("it is cut")?;
    let plain = zstandard::decompress(packed, number(bytes, 12) as usize).map_err(|err| err.to_string())?;
    Ok((postcard::from_bytes(&plain).map_err(|err| err.to_string())?, end))
}

fn pieces_of(file: &[u8]) -> Result<HashMap<Key, (&[u8], u32)>, String> {
    let (table, end) = table(file)?;
    let bytes = |piece: &Piece| file.get((end + piece.at) as usize..(end + piece.at) as usize + piece.size as usize);
    Ok(table.pieces.iter().filter_map(|piece| Some((piece.key, (bytes(piece)?, piece.plain)))).collect())
}

/// Where the text of the objects is in the file.
#[derive(Clone, Debug)]
pub struct Pieces {
    start: u64,
    all: Arc<[Piece]>,
}

impl Pieces {
    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// The bytes of a piece in the file.
    pub fn place(&self, piece: u32) -> Option<Range<u64>> {
        let piece = self.all.get(piece as usize)?;
        Some(self.start + piece.at..self.start + piece.at + u64::from(piece.size))
    }

    /// What is in a piece, from its bytes.
    pub fn text(&self, piece: u32, bytes: &[u8]) -> Result<String, String> {
        let piece = self.all.get(piece as usize).ok_or("there is no such piece")?;
        let plain = zstandard::decompress(bytes, piece.plain as usize).map_err(|err| err.to_string())?;
        String::from_utf8(plain).map_err(|err| err.to_string())
    }
}

/// A level that was opened. The objects have no text: it is in the pieces.
#[derive(Debug)]
pub struct Ready {
    pub index: Index,
    /// How far every model goes from its origin (m).
    pub radii: BTreeMap<String, f32>,
    pub pieces: Pieces,
}

/// From the first bytes of a file, as many as [`table_end`] says.
pub fn open(bytes: &[u8]) -> Result<Ready, String> {
    let (table, start) = table(bytes)?;
    let kinds = table.kinds.into_iter().map(|kind| kind.into_iter().map(Arc::from).collect()).collect();
    let mut index = Index::with_words(table.words.into_iter().map(Arc::from).collect(), kinds);
    for object in table.objects {
        index.add(object);
    }
    Ok(Ready { index, radii: table.radii, pieces: Pieces { start, all: table.pieces.into() } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::Tile;
    use crate::index::{MODEL, NAME, PARENT, SHAPE, TRANSFORM};
    use crate::text;

    /// Good enough to tell the texts of a test apart.
    fn key(text: &str) -> Key {
        let mut hash = 0xcbf2_9ce4_8422_2325_u128;
        text.bytes().for_each(|byte| hash = (hash ^ u128::from(byte)).wrapping_mul(0x0000_0100_0000_01b3_0000_0100_0000_01b3));
        hash.to_le_bytes()
    }

    fn body(name: &str, x: f32, more: &str) -> String {
        format!("(components: {{\"{NAME}\": {name:?}, \"{TRANSFORM}\": (translation: ({x:?}, 5.0, 0.0)), {more}}})")
    }

    /// Lamps every 20 m, each with a bulb, and a mountain; what is of the whole level apart.
    fn world(changed: Option<u64>) -> Index {
        let mut index = Index::default();
        let sky = body("Sky", 0.0, "");
        index.set(None, text::join("{}", [(1, sky.as_str())]).into()).unwrap();
        let mut bodies: Vec<(u64, String)> = Vec::new();
        for i in 0..100u64 {
            let model = if changed == Some(i) { "new.gltf" } else { "lamp.gltf" };
            bodies.push((100 + i * 2, body(&format!("Lamp {i}"), i as f32 * 20.0, &format!("\"{MODEL}\": (path: {model:?})"))));
            bodies.push((101 + i * 2, body("Bulb", 0.0, &format!("\"{PARENT}\": ({})", 100 + i * 2))));
        }
        bodies.push((9, body("Mountain", 700.0, &format!("\"{SHAPE}\": Cone(height: 900.0)"))));
        bodies.sort();
        index.set(Some(Tile { x: 0, y: 0 }), text::join("{}", bodies.iter().map(|(number, body)| (*number, body.as_str()))).into()).unwrap();
        index
    }

    fn read(file: &[u8], ready: &Ready, number: u64) -> String {
        let object = ready.index.get(number).unwrap();
        let place = ready.pieces.place(object.piece.unwrap()).unwrap();
        let text = ready.pieces.text(object.piece.unwrap(), &file[place.start as usize..place.end as usize]).unwrap();
        text[object.body.start as usize..object.body.end as usize].to_owned()
    }

    #[test]
    fn a_level_that_is_ready_is_the_same_level() {
        let index = world(None);
        let radii = BTreeMap::from([("lamp.gltf".to_owned(), 2.0)]);
        let made = make(&index, &radii, None, key).unwrap();
        let end = table_end(&made.bytes[..HEAD]).unwrap() as usize;
        let ready = open(&made.bytes[..end]).unwrap();
        assert_eq!((ready.index.len(), &ready.radii), (201, &radii), "without the sky, which is in the file of the level");
        for object in index.objects().filter(|object| object.tile.is_some()) {
            let same = ready.index.get(object.number).unwrap();
            assert_eq!(read(&made.bytes, &ready, object.number), index.body(object));
            assert_eq!((&same.name, same.place, same.parent, ready.index.types(same)), (&object.name, object.place, object.parent, index.types(object)));
            assert_eq!(same.look.map(|look| ready.index.word(look)), object.look.map(|look| index.word(look)));
        }
        assert_eq!(ready.index.with_descendants(100), [100, 101]);
        // A bulb is with its lamp, and what is large is read without the small things around.
        assert_eq!(ready.index.get(100).unwrap().piece, ready.index.get(101).unwrap().piece);
        let mountain = ready.index.get(9).unwrap().piece.unwrap();
        assert_eq!((mountain, ready.index.objects().filter(|object| object.piece == Some(mountain)).count()), (0, 1));
        assert!(made.pieces > 30 && made.pieces < 34, "2 km in squares of 64 m: {}", made.pieces);

        // What is written in the file of the level goes in the same index.
        let mut index = ready.index;
        index.set(None, text::join("{}", [(1, body("Sky", 0.0, "").as_str())]).into()).unwrap();
        assert_eq!(index.len(), 202);
        assert!(open(&made.bytes[..end - 1]).is_err() && table_end(b"something else 1").is_err());
    }

    #[test]
    fn what_did_not_change_is_not_made_again() {
        let first = make(&world(None), &BTreeMap::new(), None, key).unwrap();
        assert_eq!(first.kept, 0);
        let same = make(&world(None), &BTreeMap::new(), Some(&first.bytes), key).unwrap();
        assert_eq!((same.kept, same.bytes == first.bytes), (same.pieces, true));
        let second = make(&world(Some(50)), &BTreeMap::new(), Some(&first.bytes), key).unwrap();
        assert_eq!(second.kept, second.pieces - 1, "one object, one piece");
        assert_eq!(second.bytes, make(&world(Some(50)), &BTreeMap::new(), None, key).unwrap().bytes);
        let end = table_end(&second.bytes).unwrap() as usize;
        assert!(read(&second.bytes, &open(&second.bytes[..end]).unwrap(), 200).contains("new.gltf"));
        // A file that is not one is worth nothing, and stops nothing.
        assert_eq!(make(&world(None), &BTreeMap::new(), Some(b"broken"), key).unwrap().bytes, first.bytes);
    }

    #[test]
    fn near_in_the_world_is_near_in_the_file() {
        let at = |x, y| along_the_world(Cell { step: 0, x, y });
        assert!(at(-1, 0) < at(0, 0) && at(0, 0) < at(1, 1) && at(1, 1) < at(2, 2) && at(3, 3) < at(4, 0));
        let mut all: Vec<u64> = (-8..8).flat_map(|x| (-8..8).map(move |y| at(x, y))).collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 256);
    }
}
