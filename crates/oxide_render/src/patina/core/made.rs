//! What Patina makes of a mesh, as files: for each of its pieces the distance field and the
//! cards, and for each group of pieces its coarse cards, named after the triangles they were
//! made from.
//!
//! The game keeps them in a folder of the user's ([`Folder`]), and the second time it reads
//! them. The package of a game brings along those of its models in one file ([`Book`]), so
//! that who plays it has them the first time too.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use oxide_platform::zstandard;
use rayon::prelude::*;

use super::cards::{self, Card, CardSettings};
use super::chunks::{self, Chunk};
use super::mesh_sdf::{self, MeshSdf, MeshSdfSettings};

/// A chunk of a mesh (or the whole mesh): distance field and cards.
pub struct ChunkData {
    pub sdf: MeshSdf,
    pub cards: Vec<Card>,
    /// The cards of its group in [`Made::coarse`].
    pub coarse: Range<usize>,
}

impl ChunkData {
    /// The distances in the bricks are in voxels: changing the measures of the volume is enough.
    pub(crate) fn rescale(&mut self, factor: f32) {
        self.sdf.volume_min = self.sdf.volume_min.map(|x| x * factor);
        self.sdf.surface_max = self.sdf.surface_max.map(|x| x * factor);
        self.sdf.voxel_size *= factor;
        self.cards.iter_mut().for_each(|card| card.rescale(factor));
    }
}

/// All that is made of a mesh.
pub struct Made {
    /// Those of a group one after the other.
    pub chunks: Vec<ChunkData>,
    /// The cards of the groups of chunks, in mesh space too. None for a mesh in one piece:
    /// its own are as large as it is.
    pub coarse: Vec<Card>,
}

/// What is made of a mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Want {
    /// Metres of a unit of the mesh ([`metres`]).
    pub unit: f32,
    /// Vegetation and thin sheets: only the outer cards, as in the specification.
    pub two_sided: bool,
    /// A tree or a bush of the terrain ([`FOLIAGE`]).
    pub foliage: bool,
    /// How many times the voxels are doubled, to make room for the others.
    pub level: u8,
}

/// The distance field of a tree or a bush of the terrain. In pieces of four metres
/// with voxels of ten centimetres, like a building, one pine took thousands of bricks:
/// a wood of eleven kinds of trees filled the atlas, and the ones left out let the sky
/// through. A crown is a cloud of leaves, finer voxels say nothing more about it.
pub const FOLIAGE: MeshSdfSettings = MeshSdfSettings { voxels_per_meter: 4.0, max_voxels_per_axis: 72, min_voxels_per_axis: 8 };

pub(crate) fn coarser(settings: MeshSdfSettings, level: u8) -> MeshSdfSettings {
    MeshSdfSettings {
        voxels_per_meter: settings.voxels_per_meter / (1 << level) as f32,
        max_voxels_per_axis: settings.max_voxels_per_axis >> level,
        ..settings
    }
}

/// How big a mesh unit is in the scene, when it is much less than a metre: `scale` is the
/// largest the mesh is seen with. Many scanned models are in centimetres, with scale 0.01:
/// taken as metres, an aloe became a 100 m building and alone filled the atlases.
///
/// Rounded, because the same scale comes from the file of the model and, multiplied by what
/// it stands on, from the scene.
pub fn metres(scale: f32) -> f32 {
    if !(1e-6..0.5).contains(&scale) {
        return 1.0;
    }
    let power = scale.log2().floor().exp2();
    (scale / power * 256.0).round() / 256.0 * power
}

/// The name of something that was made: the number of what it was made from, and whether it is
/// the cards.
pub type Name = (u64, bool);

/// Things that were made, by name.
pub type Things = BTreeMap<Name, Vec<u8>>;

/// Where what was made is found again. `mesh` is the number of the whole mesh: its pieces are
/// looked for, and kept, together.
pub trait Keep: Sync {
    /// Those of `names` that are there.
    fn get(&self, mesh: u64, names: &[Name]) -> Things;
    /// What was not there and had to be made. `quick`: making it again takes less than reading
    /// it from a file.
    fn put(&self, mesh: u64, things: Things, quick: bool);
}

/// A mesh with fewer triangles and fewer bricks than these is made in a few milliseconds:
/// opening a file that was not read for a while takes ten.
const QUICK_TRIANGLES: usize = 1000;
const QUICK_BRICKS: usize = 64;

/// A mesh of more pieces than these has each worked out on one thread.
const PIECES_WITH_PARALLEL_BRICKS: usize = 4;

/// Distance field and cards of every piece of a mesh, and the coarse cards of its groups, in
/// the units of the mesh. `None` if the mesh has no surface.
pub fn make(mut positions: Vec<[f32; 3]>, indices: &[u32], want: Want, keep: &dyn Keep) -> Option<Made> {
    // Chunks, voxels and cards are decided in metres, then go back to the mesh units.
    let settings = coarser(if want.foliage { FOLIAGE } else { MeshSdfSettings::default() }, want.level);
    if want.unit != 1.0 {
        positions.iter_mut().flatten().for_each(|x| *x *= want.unit);
    }
    // A tree is one piece: see `FOLIAGE`.
    let pieces = if want.foliage { vec![Chunk { positions, indices: indices.to_vec(), group: 0 }] } else { chunks::split(&positions, indices) };
    let split = pieces.len() > 1;
    // Many pieces keep the threads busy by themselves: a thread that waits for the bricks of
    // one would begin another in the meantime, and another inside that one.
    let parallel = pieces.len() <= PIECES_WITH_PARALLEL_BRICKS;
    let names: Vec<[Name; 2]> = pieces.par_iter().map(|piece| names_of(piece, want.two_sided, split, &settings)).collect();
    let mesh = number_of(&names);
    let groups = if split { groups_of(&pieces, &names, want.two_sided) } else { Vec::new() };
    let wanted: Vec<Name> = names.as_flattened().iter().copied().chain(groups.iter().map(|group| group.name)).collect();
    let there = keep.get(mesh, &wanted);
    let made: Option<Vec<(ChunkData, Things)>> = pieces
        .par_iter()
        .zip(&names)
        .map(|(piece, names)| make_piece(piece, *names, want.two_sided, split, parallel, &settings, &there))
        .collect();
    let (chunks, new): (Vec<ChunkData>, Vec<Things>) = made.filter(|made| !made.is_empty())?.into_iter().unzip();
    let mut new: Things = new.into_iter().flatten().collect();
    let mut made = Made { chunks, coarse: Vec::new() };
    let coarse: Vec<(Vec<Card>, Things)> = groups
        .par_iter()
        .map(|group| {
            cards_of(group.name, &there, || {
                let (positions, indices) = chunks::together(group.pieces.iter().map(|&piece| &pieces[piece]));
                cards::generate(&positions, &indices, &CardSettings { two_sided: want.two_sided, max_cards: cards::DEFAULT_MAX_CARDS, facing: cards::COARSE_NORMAL_THRESHOLD })
            })
        })
        .collect();
    for (group, (cards, things)) in groups.iter().zip(coarse) {
        let range = made.coarse.len()..made.coarse.len() + cards.len();
        group.pieces.iter().for_each(|&piece| made.chunks[piece].coarse = range.clone());
        made.coarse.extend(cards);
        new.extend(things);
    }
    // The shaders meet the objects in this order, and a group is to be met once.
    let mut order: Vec<(u32, ChunkData)> = pieces.iter().map(|piece| piece.group).zip(std::mem::take(&mut made.chunks)).collect();
    order.sort_by_key(|(group, _)| *group);
    made.chunks.extend(order.into_iter().map(|(_, chunk)| chunk));
    if !new.is_empty() {
        let bricks: usize = made.chunks.iter().map(|piece| piece.sdf.brick_count()).sum();
        keep.put(mesh, new, indices.len() / 3 < QUICK_TRIANGLES && bricks < QUICK_BRICKS);
    }
    if want.unit != 1.0 {
        made.chunks.iter_mut().for_each(|piece| piece.rescale(1.0 / want.unit));
        made.coarse.iter_mut().for_each(|card| card.rescale(1.0 / want.unit));
    }
    Some(made)
}

/// A group of pieces ([`Chunk::group`]), and the name of its cards.
struct Group {
    pieces: Vec<usize>,
    name: Name,
}

/// In the numbers of the coarse cards, to tell them from the others. To change with how the
/// pieces are put in groups.
const COARSE: u64 = 0x6f43_7273_6543_0001;

fn groups_of(pieces: &[Chunk], names: &[[Name; 2]], two_sided: bool) -> Vec<Group> {
    let mut groups: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (index, piece) in pieces.iter().enumerate() {
        groups.entry(piece.group).or_default().push(index);
    }
    let named = |pieces: Vec<usize>| {
        let fields: Vec<[Name; 2]> = pieces.iter().map(|&piece| names[piece]).collect();
        let name = (cards_number(number_of(&fields) ^ COARSE, cards::DEFAULT_MAX_CARDS, two_sided), true);
        Group { pieces, name }
    };
    groups.into_values().map(named).collect()
}

/// The number of some cards, from that of the surface they are of.
fn cards_number(surface: u64, max_cards: usize, two_sided: bool) -> u64 {
    surface ^ ((cards::FORMAT_VERSION as u64) << 48) ^ ((max_cards as u64) << 40) ^ ((two_sided as u64) << 63)
}

/// The cards with this name, those that are `there` or made now, and what is new.
fn cards_of(name: Name, there: &Things, make: impl FnOnce() -> Option<Vec<Card>>) -> (Vec<Card>, Things) {
    if let Some(cards) = there.get(&name).and_then(|bytes| cards::from_bytes(bytes)) {
        return (cards, Things::new());
    }
    let cards = make().unwrap_or_default();
    let new = Things::from([(name, cards::to_bytes(&cards))]);
    (cards, new)
}

/// Keeps nothing, for the tests.
#[cfg(test)]
pub(crate) struct Nowhere;

#[cfg(test)]
impl Keep for Nowhere {
    fn get(&self, _: u64, _: &[Name]) -> Things {
        Things::new()
    }
    fn put(&self, _: u64, _: Things, _: bool) {}
}

fn max_cards(split: bool) -> usize {
    if split { cards::MAX_CARDS } else { cards::DEFAULT_MAX_CARDS }
}

/// The names of the field of a piece and of its cards.
fn names_of(Chunk { positions, indices, .. }: &Chunk, two_sided: bool, split: bool, settings: &MeshSdfSettings) -> [Name; 2] {
    let field = mesh_sdf::content_key(positions, indices, settings);
    [(field, false), (cards_number(field, max_cards(split), two_sided), true)]
}

/// The number of a mesh: that of the fields of its pieces, one after the other. The cards do
/// not count, so that a mesh seen with two materials has one file.
fn number_of(names: &[[Name; 2]]) -> u64 {
    names.iter().fold(0xcbf2_9ce4_8422_2325, |hash, [(field, _), _]| (hash ^ field).rotate_left(23).wrapping_mul(0x9e37_79b9_7f4a_7c15))
}

/// A piece, and what of it was not `there`.
///
/// `split`: the chunk comes from a split mesh. Those chunks are dense (arches,
/// columns and walls together in 4 m): 12 cards are not enough to cover them and the points
/// stay outside the card boxes, so they take up to 32.
/// `parallel`: its bricks too are divided among the threads.
fn make_piece(
    Chunk { positions, indices, .. }: &Chunk,
    [field, card]: [Name; 2],
    two_sided: bool,
    split: bool,
    parallel: bool,
    settings: &MeshSdfSettings,
    there: &Things,
) -> Option<(ChunkData, Things)> {
    let mut new = Things::new();
    let sdf = match there.get(&field).and_then(|bytes| MeshSdf::from_bytes(bytes)) {
        Some(sdf) => sdf,
        None => {
            let sdf = mesh_sdf::bake_on(positions, indices, settings, parallel)?;
            new.insert(field, sdf.to_bytes());
            sdf
        }
    };
    let (cards, new_cards) = cards_of(card, there, || cards::generate(positions, indices, &CardSettings { two_sided, max_cards: max_cards(split), ..Default::default() }));
    new.extend(new_cards);
    Some((ChunkData { sdf, cards, coarse: 0..0 }, new))
}

/// A folder with a [`Book`] for each mesh. It is shared by all the games of a user, and more
/// than one may be running.
///
/// The date of a file is the last day somebody read it: when the folder is too big those that
/// nobody read for longest go first ([`Folder::tidy`]).
#[derive(Clone, Debug)]
pub struct Folder(pub PathBuf);

/// The date of a file that is read is moved at most this often.
const READ_AGAIN_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// What a small file takes on the disk.
const CLUSTER: u64 = 4096;

impl Folder {
    fn file(&self, mesh: u64) -> PathBuf {
        self.0.join(format!("{mesh:016x}.fields"))
    }

    fn book(&self, mesh: u64) -> Option<Book> {
        Book::of(std::fs::read(self.file(mesh)).ok()?)
    }

    /// Those of `names` that are there.
    pub fn get(&self, mesh: u64, names: &[Name]) -> Things {
        let Some(book) = self.book(mesh) else { return Things::new() };
        let things: Things = names.iter().filter_map(|name| Some((*name, book.get(*name)?))).collect();
        if !things.is_empty() {
            self.was_read(mesh);
        }
        things
    }

    fn was_read(&self, mesh: u64) {
        let file = self.file(mesh);
        let now = SystemTime::now();
        let date = std::fs::metadata(&file).and_then(|about| about.modified());
        if date.is_ok_and(|date| now.duration_since(date).is_ok_and(|since| since > READ_AGAIN_AFTER)) {
            // Another game may be replacing it: then it has a new date already.
            let _ = OpenOptions::new().write(true).open(file).and_then(|file: File| file.set_modified(now));
        }
    }

    /// Adds what was made of a mesh, as [`Book::write`] gives it, to what is there of it, and
    /// says how many bytes it wrote. A game closed halfway does not leave broken files, and two
    /// that write the same mesh do not write in the same one.
    pub fn put(&self, mesh: u64, mut bytes: Vec<u8>) -> std::io::Result<u64> {
        if let Some(there) = self.book(mesh) {
            let mut things = there.things();
            let before = things.len();
            things.extend(Book::of(bytes.clone()).map(|new| new.things()).unwrap_or_default());
            if things.len() == before && before == there.len() {
                return Ok(0);
            }
            bytes = Book::write(&things)?;
        }
        std::fs::create_dir_all(&self.0)?;
        let file = self.file(mesh);
        let new = file.with_extension(format!("{}.new", oxide_platform::process_id()));
        let written = std::fs::write(&new, &bytes).and_then(|()| std::fs::rename(&new, &file));
        if written.is_err() {
            let _ = std::fs::remove_file(&new);
        }
        written.map(|()| bytes.len() as u64)
    }

    /// Takes files away until what is left is well under `limit` bytes, if it is more than
    /// that: first those that nobody read for longest. Files of any kind, because those that an
    /// earlier format left there are read by nobody.
    pub fn tidy(&self, limit: u64) -> Tidied {
        let mut files: Vec<(SystemTime, u64, PathBuf)> = std::fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let about = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
                Some((about.modified().unwrap_or(SystemTime::UNIX_EPOCH), about.len().next_multiple_of(CLUSTER), entry.path()))
            })
            .collect();
        let mut left: u64 = files.iter().map(|(_, size, _)| size).sum();
        let mut tidied = Tidied { before: left, left, files: 0 };
        if left <= limit {
            return tidied;
        }
        files.sort_unstable();
        // Some room, or every start would have a few files to take away.
        let enough = limit - limit / 8;
        for (_, size, file) in files {
            if left <= enough {
                break;
            }
            // One that does not go is in use, or another game took it away.
            if std::fs::remove_file(file).is_ok() {
                left -= size;
                tidied.files += 1;
            }
        }
        tidied.left = left;
        tidied
    }
}

/// What [`Folder::tidy`] did: bytes before and after, and files it took away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tidied {
    pub before: u64,
    pub left: u64,
    pub files: usize,
}

const MAGIC: [u8; 4] = *b"PTB2";
const HEAD: usize = 8;
/// Number, kind, length, length in the file, nothing, place.
const LINE: usize = 32;
/// A field is mostly the same distances over and over: a fourteenth of it stays.
const LEVEL: i32 = 3;

type Read = Box<dyn Fn(u64, u64) -> Option<Vec<u8>> + Send + Sync>;

/// Many of them in one file: a table in order of name, then their bytes, each compressed on its
/// own. Of the file only the table is read, and then what is asked for.
pub struct Book {
    table: Vec<(Name, Line)>,
    read: Read,
}

#[derive(Clone, Copy)]
struct Line {
    len: u32,
    packed: u32,
    at: u64,
}

impl Book {
    pub fn write(things: &Things) -> std::io::Result<Vec<u8>> {
        let mut at = (HEAD + things.len() * LINE) as u64;
        let (mut head, mut rest) = (Vec::with_capacity(at as usize), Vec::new());
        head.extend_from_slice(&MAGIC);
        head.extend_from_slice(&(things.len() as u32).to_le_bytes());
        for ((number, cards), bytes) in things {
            let packed = zstandard::compress(bytes, LEVEL)?;
            head.extend_from_slice(&number.to_le_bytes());
            for word in [u32::from(*cards), bytes.len() as u32, packed.len() as u32, 0] {
                head.extend_from_slice(&word.to_le_bytes());
            }
            head.extend_from_slice(&at.to_le_bytes());
            at += packed.len() as u64;
            rest.extend_from_slice(&packed);
        }
        head.append(&mut rest);
        Ok(head)
    }

    /// `read` gives some bytes of the file: from where, and how many.
    pub fn open(read: impl Fn(u64, u64) -> Option<Vec<u8>> + Send + Sync + 'static) -> Option<Self> {
        let head = read(0, HEAD as u64)?;
        let count = u32::from_le_bytes(head.get(4..8)?.try_into().ok()?);
        if head[..4] != MAGIC {
            return None;
        }
        let lines = read(HEAD as u64, u64::from(count) * LINE as u64)?;
        let table: Vec<_> = lines
            .chunks_exact(LINE)
            .map(|line| {
                let word = |at: usize| u32::from_le_bytes([line[at], line[at + 1], line[at + 2], line[at + 3]]);
                let long = |at: usize| u64::from(word(at)) | u64::from(word(at + 4)) << 32;
                ((long(0), word(8) != 0), Line { len: word(12), packed: word(16), at: long(24) })
            })
            .collect();
        (table.len() == count as usize && table.is_sorted_by_key(|line| line.0)).then(|| Self { table, read: Box::new(read) })
    }

    pub fn len(&self) -> usize {
        self.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// One that is all in memory.
    pub fn of(bytes: Vec<u8>) -> Option<Self> {
        Self::open(move |at, len| bytes.get(at as usize..at.checked_add(len)? as usize).map(<[u8]>::to_vec))
    }

    /// All that can be read of it.
    fn things(&self) -> Things {
        self.table.iter().filter_map(|(name, _)| Some((*name, self.get(*name)?))).collect()
    }

    pub fn get(&self, name: Name) -> Option<Vec<u8>> {
        let Line { len, packed, at } = self.table[self.table.binary_search_by_key(&name, |line| line.0).ok()?].1;
        let bytes = (self.read)(at, u64::from(packed)).filter(|bytes| bytes.len() == packed as usize)?;
        zstandard::decompress(&bytes, len as usize).ok().filter(|bytes| bytes.len() == len as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Shelf {
        book: Option<Book>,
        made: Mutex<Things>,
        /// The numbers of the meshes, and whether they were quick to make.
        meshes: Mutex<Vec<(u64, bool)>>,
    }

    impl Keep for Shelf {
        fn get(&self, _: u64, names: &[Name]) -> Things {
            names.iter().filter_map(|name| Some((*name, self.book.as_ref()?.get(*name)?))).collect()
        }
        fn put(&self, mesh: u64, things: Things, quick: bool) {
            self.made.lock().unwrap().extend(things);
            self.meshes.lock().unwrap().push((mesh, quick));
        }
    }

    /// A folder of its own for a test, that goes away with it.
    struct Own(Folder);

    impl Own {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("oxide-fields-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            Self(Folder(path))
        }

        fn age(&self, file: PathBuf, days: u64) {
            let date = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
            OpenOptions::new().write(true).open(file).unwrap().set_modified(date).unwrap();
        }

        fn files(&self) -> Vec<String> {
            let mut names: Vec<_> = std::fs::read_dir(&self.0.0).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    impl Drop for Own {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.0);
        }
    }

    /// A box of `size`, with its corner in the origin.
    fn a_box(size: [f32; 3]) -> (Vec<[f32; 3]>, Vec<u32>) {
        let positions = (0..8).map(|corner| std::array::from_fn(|axis| if corner >> axis & 1 == 1 { size[axis] } else { 0.0 })).collect();
        let sides = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        (positions, sides.iter().flat_map(|[a, b, c, d]| [*a, *b, *c, *a, *c, *d]).collect())
    }

    #[test]
    fn what_is_in_the_book_is_not_made_again() {
        let want = Want { unit: 1.0, two_sided: false, foliage: false, level: 0 };
        let meshes = [a_box([1.0, 2.0, 0.5]), a_box([9.0, 3.0, 3.0])];
        let first = Shelf::default();
        let made: Vec<_> = meshes.iter().map(|(positions, indices)| make(positions.clone(), indices, want, &first).unwrap()).collect();
        assert!(made[0].chunks.len() == 1 && made[1].chunks.len() > 1, "a large mesh is in pieces");
        assert!(made[0].coarse.is_empty() && made[1].coarse.len() == 6, "{:?}", made[1].coarse);
        assert!(made[1].chunks.iter().all(|chunk| chunk.coarse == (0..6)), "one group");
        let things = first.made.into_inner().unwrap();
        assert_eq!(things.len(), 2 * (made[0].chunks.len() + made[1].chunks.len()) + 1);

        let bytes = Book::write(&things).unwrap();
        assert!(bytes.len() < things.values().map(Vec::len).sum::<usize>() / 3, "compressed");
        let book = Book::open(move |at, len| bytes.get(at as usize..(at + len) as usize).map(<[u8]>::to_vec)).unwrap();
        assert_eq!(book.len(), things.len());
        assert!(things.iter().all(|(name, bytes)| book.get(*name).as_ref() == Some(bytes)));
        assert_eq!(book.get((1, false)), None);

        let second = Shelf { book: Some(book), ..Default::default() };
        for ((positions, indices), made) in meshes.iter().zip(&made) {
            let again = make(positions.clone(), indices, want, &second).unwrap();
            assert!(again.chunks.iter().zip(&made.chunks).all(|(a, b)| a.sdf.to_bytes() == b.sdf.to_bytes() && a.cards == b.cards));
            assert_eq!(again.coarse, made.coarse);
        }
        assert!(second.made.lock().unwrap().is_empty());
        // Another detail is another field.
        make(meshes[0].0.clone(), &meshes[0].1, Want { level: 1, ..want }, &second).unwrap();
        assert!(!second.made.lock().unwrap().is_empty());
    }

    /// A file of before the coarse cards: what is there serves, and only they are made.
    #[test]
    fn a_book_without_coarse_cards_gets_them() {
        let want = Want { unit: 1.0, two_sided: false, foliage: false, level: 0 };
        let (positions, indices) = a_box([9.0, 3.0, 3.0]);
        let first = Shelf::default();
        let made = make(positions.clone(), &indices, want, &first).unwrap();
        let mut things = first.made.into_inner().unwrap();
        let pieces = chunks::split(&positions, &indices);
        let names: Vec<_> = pieces.iter().map(|piece| names_of(piece, false, true, &MeshSdfSettings::default())).collect();
        things.retain(|name, _| names.as_flattened().contains(name));
        assert_eq!(things.len(), 2 * pieces.len());
        let second = Shelf { book: Book::of(Book::write(&things).unwrap()), ..Default::default() };
        assert_eq!(make(positions, &indices, want, &second).unwrap().coarse, made.coarse);
        assert_eq!(second.made.into_inner().unwrap().len(), 1);
        assert_eq!(second.meshes.into_inner().unwrap()[0].0, number_of(&names), "in the same file");
    }

    /// A plane in units of a centimetre: chunks and groups are those of its metres, and the
    /// chunks of a group are one after the other.
    #[test]
    fn groups_are_decided_in_metres_and_stay_together() {
        let want = Want { unit: 0.01, two_sided: false, foliage: false, level: 3 };
        let positions = vec![[0.0; 3], [4000.0, 0.0, 0.0], [4000.0, 1000.0, 0.0], [0.0, 1000.0, 0.0]];
        let made = make(positions, &[0, 1, 2, 0, 2, 3], want, &Shelf::default()).unwrap();
        assert!(made.chunks.len() >= 20, "{}", made.chunks.len());
        assert!(made.chunks.is_sorted_by_key(|chunk| chunk.coarse.start));
        let up: Vec<&Card> = made.coarse.iter().filter(|card| card.direction == 5).collect();
        assert_eq!(up.len(), 2);
        for chunk in &made.chunks {
            let card = made.coarse[chunk.coarse.clone()].iter().find(|card| card.direction == 5).unwrap();
            let own = chunk.cards.iter().find(|card| card.direction == 5).unwrap();
            assert!((0..2).all(|k| (own.center[k] - card.center[k]).abs() < card.extent[k]), "{own:?} {card:?}");
        }
    }

    #[test]
    fn a_book_that_is_cut_short_is_not_one() {
        let bytes = Book::write(&BTreeMap::from([((7, false), vec![1, 2, 3]), ((7, true), vec![4])])).unwrap();
        let open = |bytes: Vec<u8>| Book::open(move |at, len| bytes.get(at as usize..(at + len) as usize).map(<[u8]>::to_vec));
        assert_eq!(open(bytes.clone()).unwrap().get((7, true)), Some(vec![4]));
        assert!(open(bytes[..20].to_vec()).is_none());
        assert_eq!(open(bytes[..bytes.len() - 1].to_vec()).unwrap().get((7, true)), None);
        assert!(open(b"something else".to_vec()).is_none());
    }

    #[test]
    fn centimetres_are_the_same_wherever_they_are_read() {
        assert_eq!(metres(0.01), metres(0.009_999_99));
        assert!((metres(0.01) - 0.01).abs() < 0.0001);
        assert_eq!((metres(1.0), metres(0.7), metres(0.0), metres(30.0), metres(f32::NAN)), (1.0, 1.0, 1.0, 1.0, 1.0));
    }

    #[test]
    fn a_mesh_is_one_file_whatever_it_is_seen_with() {
        let own = Own::new("one-file");
        let want = Want { unit: 1.0, two_sided: false, foliage: false, level: 0 };
        let (positions, indices) = a_box([9.0, 3.0, 3.0]);
        let made = |want: Want| {
            let shelf = Shelf::default();
            make(positions.clone(), &indices, want, &shelf).unwrap();
            let mesh = shelf.meshes.into_inner().unwrap()[0].0;
            (mesh, shelf.made.into_inner().unwrap())
        };
        let ((mesh, one), (same, other)) = (made(want), made(Want { two_sided: true, ..want }));
        assert_eq!(mesh, same);
        assert_ne!(mesh, made(Want { level: 1, ..want }).0);
        assert!(one.len() > 2, "a large mesh is in pieces");
        own.0.put(mesh, Book::write(&one).unwrap()).unwrap();
        // The other material has the same fields and other cards: they go with the first.
        let cards: Things = other.into_iter().filter(|((_, cards), _)| *cards).collect();
        own.0.put(mesh, Book::write(&cards).unwrap()).unwrap();
        assert_eq!(own.0.put(mesh, Book::write(&cards).unwrap()).unwrap(), 0, "it is all there");
        assert_eq!(own.files().len(), 1);
        let all: Things = one.into_iter().chain(cards).collect();
        let names: Vec<Name> = all.keys().copied().collect();
        assert!(own.0.get(mesh, &names) == all);
        assert!(own.0.get(mesh, &[(1, false)]).is_empty());
        assert!(own.0.get(mesh + 1, &names).is_empty());
        // One that is broken is as if it was not there, and is written again.
        std::fs::write(own.0.file(mesh), b"PTB2").unwrap();
        assert!(own.0.get(mesh, &names).is_empty());
        own.0.put(mesh, Book::write(&all).unwrap()).unwrap();
        assert!(own.0.get(mesh, &names) == all);
    }

    #[test]
    fn small_and_simple_meshes_are_quick_to_make() {
        let quick = |size: f32| {
            let shelf = Shelf::default();
            let (positions, indices) = a_box([size, size, size * 0.5]);
            make(positions, &indices, Want { unit: 1.0, two_sided: false, foliage: false, level: 0 }, &shelf).unwrap();
            shelf.meshes.into_inner().unwrap()[0].1
        };
        assert!(quick(0.5));
        assert!(!quick(5.0));
    }

    #[test]
    fn the_folder_loses_what_nobody_read_for_longest() {
        let own = Own::new("tidy");
        let thing = |number: u64| Things::from([((number, false), (0..9000u32).map(|x| (x.wrapping_mul(2_654_435_761) >> 13) as u8).collect())]);
        for mesh in 0..8 {
            own.0.put(mesh, Book::write(&thing(mesh)).unwrap()).unwrap();
            own.age(own.0.file(mesh), 30 - mesh);
        }
        // What an earlier format left there.
        std::fs::write(own.0.0.join("old.psdf"), [0; 100]).unwrap();
        own.age(own.0.0.join("old.psdf"), 90);
        // Read today: it is the last to go.
        assert_eq!(own.0.get(0, &[(0, false)]).len(), 1);

        let before = own.0.tidy(u64::MAX);
        assert_eq!((before.files, before.left), (0, before.before));
        assert_eq!(own.files().len(), 9);
        let each = (before.before - CLUSTER) / 8;
        let after = own.0.tidy(each * 4);
        assert_eq!(after.left, each * 3, "some room is left");
        assert_eq!(after.files, 6);
        assert_eq!(own.files(), ["0000000000000000.fields", "0000000000000006.fields", "0000000000000007.fields"]);
        // Nothing to do the second time.
        assert_eq!(own.0.tidy(each * 4).files, 0);
        assert_eq!(own.0.tidy(0).left, 0);
        assert!(own.files().is_empty());
        assert_eq!(Folder(own.0.0.join("nowhere")).tidy(0), Tidied { before: 0, left: 0, files: 0 });
    }

    #[test]
    fn a_file_read_twice_in_a_day_keeps_its_date() {
        let own = Own::new("date");
        own.0.put(3, Book::write(&Things::from([((3, false), vec![1])])).unwrap()).unwrap();
        let date = || std::fs::metadata(own.0.file(3)).unwrap().modified().unwrap();
        let written = date();
        own.0.get(3, &[(3, false)]);
        assert_eq!(date(), written);
        own.age(own.0.file(3), 2);
        let old = date();
        own.0.get(3, &[(3, false)]);
        assert!(date() > old);
    }
}
