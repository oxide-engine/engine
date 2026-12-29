//! What Patina makes of a mesh, as files: for each of its pieces the distance field and the
//! cards, named after the triangles they were made from.
//!
//! The game keeps them in a folder of the user's, and the second time it reads them. The
//! package of a game brings along those of its models in one file ([`Book`]), so that who
//! plays it has them the first time too.

use std::collections::BTreeMap;
use std::path::PathBuf;

use oxide_platform::zstandard;
use rayon::prelude::*;

use super::cards::{self, Card, CardSettings};
use super::chunks::{self, Chunk};
use super::mesh_sdf::{self, MeshSdf, MeshSdfSettings};

/// A chunk of a mesh (or the whole mesh): distance field and cards.
pub struct ChunkData {
    pub sdf: MeshSdf,
    pub cards: Vec<Card>,
}

impl ChunkData {
    /// The distances in the bricks are in voxels: changing the measures of the volume is enough.
    pub(crate) fn rescale(&mut self, factor: f32) {
        self.sdf.volume_min = self.sdf.volume_min.map(|x| x * factor);
        self.sdf.voxel_size *= factor;
        for card in &mut self.cards {
            card.center = card.center.map(|x| x * factor);
            card.extent = card.extent.map(|x| x * factor);
        }
    }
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
/// largest the mesh is seen with. Megascans models are in centimetres, with scale 0.01:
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

/// Where what was made is found again.
pub trait Keep: Sync {
    fn get(&self, name: Name) -> Option<Vec<u8>>;
    fn put(&self, name: Name, bytes: &[u8]);
}

/// A mesh of more pieces than these has each worked out on one thread.
const PIECES_WITH_PARALLEL_BRICKS: usize = 4;

/// Distance field and cards of every piece of a mesh, in the units of the mesh. `None` if the
/// mesh has no surface.
pub fn make(mut positions: Vec<[f32; 3]>, indices: &[u32], want: Want, keep: &dyn Keep) -> Option<Vec<ChunkData>> {
    // Chunks, voxels and cards are decided in metres, then go back to the mesh units.
    let settings = coarser(if want.foliage { FOLIAGE } else { MeshSdfSettings::default() }, want.level);
    if want.unit != 1.0 {
        positions.iter_mut().flatten().for_each(|x| *x *= want.unit);
    }
    // A tree is one piece: see `FOLIAGE`.
    let pieces = if want.foliage { vec![Chunk { positions, indices: indices.to_vec() }] } else { chunks::split(&positions, indices) };
    let split = pieces.len() > 1;
    // Many pieces keep the threads busy by themselves: a thread that waits for the bricks of
    // one would begin another in the meantime, and another inside that one.
    let parallel = pieces.len() <= PIECES_WITH_PARALLEL_BRICKS;
    let made: Option<Vec<ChunkData>> = pieces.par_iter().map(|piece| make_piece(piece, want.two_sided, split, parallel, &settings, keep)).collect();
    let mut made = made.filter(|made| !made.is_empty())?;
    if want.unit != 1.0 {
        made.iter_mut().for_each(|piece| piece.rescale(1.0 / want.unit));
    }
    Some(made)
}

/// `split`: the chunk comes from a split mesh. Those chunks are dense (arches,
/// columns and walls together in 4 m): 12 cards are not enough to cover them and the points
/// stay outside the card boxes, so they take up to 32.
/// `parallel`: its bricks too are divided among the threads.
fn make_piece(Chunk { positions, indices }: &Chunk, two_sided: bool, split: bool, parallel: bool, settings: &MeshSdfSettings, keep: &dyn Keep) -> Option<ChunkData> {
    let max_cards = if split { cards::MAX_CARDS } else { cards::DEFAULT_MAX_CARDS };
    let field = mesh_sdf::content_key(positions, indices, settings);
    let card = field ^ ((cards::FORMAT_VERSION as u64) << 48) ^ ((max_cards as u64) << 40) ^ ((two_sided as u64) << 63);
    let sdf = match keep.get((field, false)).and_then(|bytes| MeshSdf::from_bytes(&bytes)) {
        Some(sdf) => sdf,
        None => {
            let sdf = mesh_sdf::bake_on(positions, indices, settings, parallel)?;
            keep.put((field, false), &sdf.to_bytes());
            sdf
        }
    };
    let cards = match keep.get((card, true)).and_then(|bytes| cards::from_bytes(&bytes)) {
        Some(cards) => cards,
        None => {
            let cards = cards::generate(positions, indices, &CardSettings { two_sided, max_cards }).unwrap_or_default();
            keep.put((card, true), &cards::to_bytes(&cards));
            cards
        }
    };
    Some(ChunkData { sdf, cards })
}

/// A folder with one file for each thing that was made.
pub struct Folder(pub PathBuf);

impl Folder {
    fn file(&self, (number, cards): Name) -> PathBuf {
        self.0.join(format!("{number:016x}.{}", if cards { "pcard" } else { "psdf" }))
    }
}

impl Keep for Folder {
    fn get(&self, name: Name) -> Option<Vec<u8>> {
        std::fs::read(self.file(name)).ok()
    }

    /// A game closed halfway does not leave broken files.
    fn put(&self, name: Name, bytes: &[u8]) {
        let file = self.file(name);
        let _ = std::fs::create_dir_all(&self.0);
        let new = file.with_extension("tmp");
        if std::fs::write(&new, bytes).is_ok() {
            let _ = std::fs::rename(&new, &file);
        }
    }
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
    pub fn write(things: &BTreeMap<Name, Vec<u8>>) -> std::io::Result<Vec<u8>> {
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
        made: Mutex<BTreeMap<Name, Vec<u8>>>,
    }

    impl Keep for Shelf {
        fn get(&self, name: Name) -> Option<Vec<u8>> {
            self.book.as_ref()?.get(name)
        }
        fn put(&self, name: Name, bytes: &[u8]) {
            self.made.lock().unwrap().insert(name, bytes.to_vec());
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
        assert!(made[0].len() == 1 && made[1].len() > 1, "a large mesh is in pieces");
        let things = first.made.into_inner().unwrap();
        assert_eq!(things.len(), 2 * (made[0].len() + made[1].len()));

        let bytes = Book::write(&things).unwrap();
        assert!(bytes.len() < things.values().map(Vec::len).sum::<usize>() / 3, "compressed");
        let book = Book::open(move |at, len| bytes.get(at as usize..(at + len) as usize).map(<[u8]>::to_vec)).unwrap();
        assert_eq!(book.len(), things.len());
        assert!(things.iter().all(|(name, bytes)| book.get(*name).as_ref() == Some(bytes)));
        assert_eq!(book.get((1, false)), None);

        let second = Shelf { book: Some(book), ..Default::default() };
        for ((positions, indices), made) in meshes.iter().zip(&made) {
            let again = make(positions.clone(), indices, want, &second).unwrap();
            assert!(again.iter().zip(made).all(|(a, b)| a.sdf.to_bytes() == b.sdf.to_bytes() && a.cards.len() == b.cards.len()));
        }
        assert!(second.made.lock().unwrap().is_empty());
        // Another detail is another field.
        make(meshes[0].0.clone(), &meshes[0].1, Want { level: 1, ..want }, &second).unwrap();
        assert!(!second.made.lock().unwrap().is_empty());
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
}
