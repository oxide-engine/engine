//! Images from the game to the editor in shared memory, uncompressed: at
//! the rate of the monitor and at the resolution of the panel, JPEG and base64 in
//! the BRP JSON would cost too much. Only the name of the block travels over BRP.
//!
//! A single slot, protected by a counter (odd while the game writes):
//! the reader discards the image if the counter changed during the copy.
//!
//! A [`SharedHand`] goes the other way: where the hand of the user has brought the view,
//! read by the game at every frame. A request for each move of the mouse would be late, and
//! two of them can arrive in the wrong order.

use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW,
    PAGE_READWRITE, UnmapViewOfFile, VirtualQuery,
};
use windows::core::HSTRING;

const HEADER: usize = 64;

#[repr(C)]
struct Header {
    sequence: AtomicU64,
    frame: u64,
    width: u32,
    height: u32,
    drawn_at: u64,
    camera: [f32; 8],
}

const _: () = assert!(size_of::<Header>() <= HEADER);

/// Where an image was taken from, and when.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shot {
    /// [`now`] when the game began to draw it.
    pub drawn_at: u64,
    /// Position, rotation (x, y, z, w), vertical field of view in radians.
    pub camera: [f32; 8],
}

/// Microseconds, on a clock that the game and the editor have in common.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|since| since.as_micros() as u64).unwrap_or_default()
}

struct Mapping {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

// SAFETY: the handle and the view are valid in the whole process.
unsafe impl Send for Mapping {}
// SAFETY: writes go through `&mut SharedImageWriter`.
unsafe impl Sync for Mapping {}

impl Mapping {
    fn new(handle: HANDLE, write: bool) -> io::Result<Self> {
        // SAFETY: `handle` is a file mapping just opened.
        let view = unsafe { MapViewOfFile(handle, if write { FILE_MAP_WRITE } else { FILE_MAP_READ }, 0, 0, 0) };
        if view.Value.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: the handle is ours.
            unsafe { let _ = CloseHandle(handle); }
            return Err(error);
        }
        Ok(Self { handle, view })
    }

    fn base(&self) -> *mut u8 {
        self.view.Value.cast()
    }

    fn header(&self) -> *mut Header {
        self.view.Value.cast()
    }

    /// Bytes of the view: the real size, not the one written in the block.
    fn len(&self) -> usize {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: the view is valid and `info` has the declared size.
        unsafe { VirtualQuery(Some(self.view.Value as *const c_void), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        info.RegionSize
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: view and handle are ours and are not used any more.
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}

/// The game side. The block exists as long as this value lives.
pub struct SharedImageWriter {
    name: String,
    mapping: Mapping,
    capacity: usize,
}

impl SharedImageWriter {
    /// A block for images up to `width`×`height`, 4 bytes per pixel.
    pub fn new(name: &str, width: u32, height: u32) -> io::Result<Self> {
        let capacity = width as usize * height as usize * 4;
        let total = (HEADER + capacity) as u64;
        // SAFETY: no file underneath (pagefile), with a name in the session namespace.
        let handle = unsafe {
            CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, (total >> 32) as u32, total as u32, &HSTRING::from(name))
        }
        .map_err(io::Error::from)?;
        Ok(Self { name: name.to_owned(), mapping: Mapping::new(handle, true)?, capacity })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Writes an image; `stride` is the bytes per row of `data`.
    /// `false` if it does not fit or if the data is too short.
    pub fn write(&mut self, frame: u64, width: u32, height: u32, stride: usize, data: &[u8]) -> bool {
        self.write_shot(frame, width, height, stride, data, Shot::default())
    }

    /// As [`Self::write`], with where the image was taken from.
    pub fn write_shot(&mut self, frame: u64, width: u32, height: u32, stride: usize, data: &[u8], shot: Shot) -> bool {
        let row = width as usize * 4;
        let rows = height as usize;
        if rows == 0 || stride < row || row * rows > self.capacity || data.len() < stride * (rows - 1) + row {
            return false;
        }
        let header = self.mapping.header();
        // SAFETY: the block is HEADER + capacity long and only we write.
        unsafe {
            let sequence = (*header).sequence.load(Ordering::Relaxed);
            (*header).sequence.store(sequence + 1, Ordering::Relaxed);
            fence(Ordering::SeqCst);
            (*header).frame = frame;
            (*header).width = width;
            (*header).height = height;
            (*header).drawn_at = shot.drawn_at;
            (*header).camera = shot.camera;
            let pixels = self.mapping.base().add(HEADER);
            for y in 0..rows {
                std::ptr::copy_nonoverlapping(data.as_ptr().add(y * stride), pixels.add(y * row), row);
            }
            (*header).sequence.store(sequence + 2, Ordering::Release);
        }
        true
    }
}

#[derive(Debug, PartialEq)]
pub struct SharedImage {
    pub frame: u64,
    pub width: u32,
    pub height: u32,
    pub shot: Shot,
    /// Compact rows, 4 bytes per pixel.
    pub data: Vec<u8>,
}

/// The latest image of the block. `None` if there is none yet or if the game is
/// rewriting it: the previous one is kept.
pub fn read(name: &str) -> io::Result<Option<SharedImage>> {
    Ok(SharedImageReader::open(name)?.read(0))
}

/// The editor side, for who looks at the block again and again.
pub struct SharedImageReader {
    mapping: Mapping,
    len: usize,
}

impl SharedImageReader {
    pub fn open(name: &str) -> io::Result<Self> {
        // SAFETY: read-only access to a block by name.
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, &HSTRING::from(name)) }.map_err(io::Error::from)?;
        let mapping = Mapping::new(handle, false)?;
        let len = mapping.len();
        if len < HEADER { Err(io::ErrorKind::InvalidData.into()) } else { Ok(Self { mapping, len }) }
    }

    /// The image, unless it is the one `known` already (0: none is).
    pub fn read(&self, known: u64) -> Option<SharedImage> {
        let (mapping, len) = (&self.mapping, self.len);
        for _ in 0..3 {
            // SAFETY: sizes checked against the view before copying.
            unsafe {
                let header = mapping.header();
                let before = (*header).sequence.load(Ordering::Acquire);
                if before == 0 {
                    return None;
                }
                if before % 2 == 1 {
                    std::thread::yield_now();
                    continue;
                }
                let (frame, width, height) = ((*header).frame, (*header).width, (*header).height);
                if known != 0 && frame == known {
                    return None;
                }
                let shot = Shot { drawn_at: (*header).drawn_at, camera: (*header).camera };
                let bytes = width as usize * height as usize * 4;
                if HEADER + bytes > len {
                    continue;
                }
                let mut data = Vec::<u8>::with_capacity(bytes);
                std::ptr::copy_nonoverlapping(mapping.base().add(HEADER), data.as_mut_ptr(), bytes);
                data.set_len(bytes);
                fence(Ordering::SeqCst);
                if (*header).sequence.load(Ordering::Relaxed) == before {
                    return Some(SharedImage { frame, width, height, shot, data });
                }
            }
        }
        None
    }
}

#[repr(C)]
struct Hand {
    sequence: AtomicU64,
    values: [AtomicU32; 4],
}

/// A few numbers that the editor writes and the game reads at every frame: where the hand of
/// the user has brought the view of an image.
pub struct SharedHand {
    mapping: Mapping,
    /// The last move that [`Self::take`] has given.
    seen: u64,
}

impl SharedHand {
    fn name(image: &str) -> HSTRING {
        HSTRING::from(format!("{image}-hand"))
    }

    /// The game side, next to the block of an image.
    pub fn new(image: &str) -> io::Result<Self> {
        // SAFETY: no file underneath (pagefile), with a name in the session namespace.
        let handle = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, HEADER as u32, &Self::name(image)) }.map_err(io::Error::from)?;
        Ok(Self { mapping: Mapping::new(handle, true)?, seen: 0 })
    }

    /// The editor side.
    pub fn open(image: &str) -> io::Result<Self> {
        // SAFETY: access to a block by name; the game made it for this.
        let handle = unsafe { OpenFileMappingW(FILE_MAP_WRITE.0, false, &Self::name(image)) }.map_err(io::Error::from)?;
        let mapping = Mapping::new(handle, true)?;
        if mapping.len() < size_of::<Hand>() { Err(io::ErrorKind::InvalidData.into()) } else { Ok(Self { mapping, seen: 0 }) }
    }

    fn hand(&self) -> &Hand {
        // SAFETY: the view is at least as long as `Hand` and made of atomics only.
        unsafe { &*self.mapping.base().cast::<Hand>() }
    }

    /// Only one of the two sides writes.
    pub fn put(&mut self, values: [f32; 4]) {
        let hand = self.hand();
        let sequence = hand.sequence.load(Ordering::Relaxed);
        hand.sequence.store(sequence + 1, Ordering::SeqCst);
        for (place, value) in hand.values.iter().zip(values) {
            place.store(value.to_bits(), Ordering::SeqCst);
        }
        hand.sequence.store(sequence + 2, Ordering::SeqCst);
    }

    /// Where it is, if it has moved since the last time. While it is being written: at the
    /// next frame.
    pub fn take(&mut self) -> Option<[f32; 4]> {
        let hand = self.hand();
        let sequence = hand.sequence.load(Ordering::SeqCst);
        if sequence == self.seen || sequence % 2 == 1 {
            return None;
        }
        let values = std::array::from_fn(|index| f32::from_bits(hand.values[index].load(Ordering::SeqCst)));
        if hand.sequence.load(Ordering::SeqCst) != sequence {
            return None;
        }
        self.seen = sequence;
        Some(values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn andata_e_ritorno_con_righe_allineate() {
        let name = format!("Local\\OxideTest-{}", std::process::id());
        let mut writer = SharedImageWriter::new(&name, 4, 4).unwrap();
        assert_eq!(read(&name).unwrap(), None);
        // 2×2 with 12-byte rows (4 of padding).
        let data: Vec<u8> = (0..24).collect();
        assert!(writer.write(7, 2, 2, 12, &data));
        let image = read(&name).unwrap().unwrap();
        assert_eq!((image.frame, image.width, image.height), (7, 2, 2));
        assert_eq!(image.data, [0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19]);
        assert!(!writer.write(8, 5, 5, 20, &[0; 100]), "larger than the block");
        drop(writer);
        assert!(read(&name).is_err());
    }

    #[test]
    fn an_image_that_is_known_is_not_read_again() {
        let name = format!("Local\\OxideTestKnown-{}", std::process::id());
        let mut writer = SharedImageWriter::new(&name, 2, 1).unwrap();
        let reader = SharedImageReader::open(&name).unwrap();
        assert_eq!(reader.read(0), None, "nothing was written");
        let shot = Shot { drawn_at: now(), camera: [1., 2., 3., 0., 0., 0., 1., 0.8] };
        assert!(writer.write_shot(5, 2, 1, 8, &[9; 8], shot));
        assert_eq!(reader.read(4).unwrap().shot, shot);
        assert_eq!(reader.read(5), None);
    }

    #[test]
    fn the_game_reads_where_the_hand_is_and_only_when_it_moves() {
        let name = format!("Local\\OxideTestHand-{}", std::process::id());
        let mut game = SharedHand::new(&name).unwrap();
        let mut editor = SharedHand::open(&name).unwrap();
        assert_eq!(game.take(), None);
        editor.put([1., 2., 3., 0.]);
        editor.put([4., 5., 6., 0.]);
        assert_eq!(game.take(), Some([4., 5., 6., 0.]), "the last one");
        assert_eq!(game.take(), None);
    }
}
