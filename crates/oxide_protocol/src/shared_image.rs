//! Images from the game to the editor in shared memory, uncompressed: at
//! 30 images per second and at the resolution of the panel, JPEG and base64 in
//! the BRP JSON would cost too much. Only the name of the block travels over BRP.
//!
//! A single slot, protected by a counter (odd while the game writes):
//! the reader discards the image if the counter changed during the copy.

use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering, fence};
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
            let pixels = self.mapping.base().add(HEADER);
            for y in 0..rows {
                std::ptr::copy_nonoverlapping(data.as_ptr().add(y * stride), pixels.add(y * row), row);
            }
            (*header).sequence.store(sequence + 2, Ordering::Release);
        }
        true
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct SharedImage {
    pub frame: u64,
    pub width: u32,
    pub height: u32,
    /// Compact rows, 4 bytes per pixel.
    pub data: Vec<u8>,
}

/// The latest image of the block. `None` if there is none yet or if the game is
/// rewriting it: the previous one is kept.
pub fn read(name: &str) -> io::Result<Option<SharedImage>> {
    // SAFETY: read-only access to a block by name.
    let handle = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, &HSTRING::from(name)) }.map_err(io::Error::from)?;
    let mapping = Mapping::new(handle, false)?;
    let len = mapping.len();
    if len < HEADER {
        return Ok(None);
    }
    for _ in 0..3 {
        // SAFETY: sizes checked against the view before copying.
        unsafe {
            let header = mapping.header();
            let before = (*header).sequence.load(Ordering::Acquire);
            if before == 0 {
                return Ok(None);
            }
            if before % 2 == 1 {
                std::thread::yield_now();
                continue;
            }
            let (frame, width, height) = ((*header).frame, (*header).width, (*header).height);
            let bytes = width as usize * height as usize * 4;
            if HEADER + bytes > len {
                continue;
            }
            let mut data = Vec::<u8>::with_capacity(bytes);
            std::ptr::copy_nonoverlapping(mapping.base().add(HEADER), data.as_mut_ptr(), bytes);
            data.set_len(bytes);
            fence(Ordering::SeqCst);
            if (*header).sequence.load(Ordering::Relaxed) == before {
                return Ok(Some(SharedImage { frame, width, height, data }));
            }
        }
    }
    Ok(None)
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
}
