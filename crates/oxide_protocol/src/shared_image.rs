//! Immagini dal gioco all'editor in memoria condivisa, senza compressione: a
//! 30 immagini al secondo e alla risoluzione del pannello, JPEG e base64 nel
//! JSON di BRP costerebbero troppo. Su BRP viaggia solo il nome del blocco.
//!
//! Un solo posto, protetto da un contatore (dispari mentre il gioco scrive):
//! chi legge scarta l'immagine se il contatore è cambiato durante la copia.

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

// SAFETY: handle e vista valgono in tutto il processo.
unsafe impl Send for Mapping {}
// SAFETY: le scritture passano da `&mut SharedImageWriter`.
unsafe impl Sync for Mapping {}

impl Mapping {
    fn new(handle: HANDLE, write: bool) -> io::Result<Self> {
        // SAFETY: `handle` è un file mapping appena aperto.
        let view = unsafe { MapViewOfFile(handle, if write { FILE_MAP_WRITE } else { FILE_MAP_READ }, 0, 0, 0) };
        if view.Value.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: l'handle è nostro.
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

    /// Byte della vista: la dimensione vera, non quella scritta nel blocco.
    fn len(&self) -> usize {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: la vista è valida e `info` ha la dimensione dichiarata.
        unsafe { VirtualQuery(Some(self.view.Value as *const c_void), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        info.RegionSize
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: vista e handle sono nostri e non si usano più.
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Il lato del gioco. Il blocco esiste finché vive questo valore.
pub struct SharedImageWriter {
    name: String,
    mapping: Mapping,
    capacity: usize,
}

impl SharedImageWriter {
    /// Un blocco per immagini fino a `width`×`height`, 4 byte per pixel.
    pub fn new(name: &str, width: u32, height: u32) -> io::Result<Self> {
        let capacity = width as usize * height as usize * 4;
        let total = (HEADER + capacity) as u64;
        // SAFETY: senza file sotto (pagefile), con un nome nello spazio della sessione.
        let handle = unsafe {
            CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, (total >> 32) as u32, total as u32, &HSTRING::from(name))
        }
        .map_err(io::Error::from)?;
        Ok(Self { name: name.to_owned(), mapping: Mapping::new(handle, true)?, capacity })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Scrive un'immagine; `stride` sono i byte per riga di `data`.
    /// `false` se non ci sta o se i dati sono pochi.
    pub fn write(&mut self, frame: u64, width: u32, height: u32, stride: usize, data: &[u8]) -> bool {
        let row = width as usize * 4;
        let rows = height as usize;
        if rows == 0 || stride < row || row * rows > self.capacity || data.len() < stride * (rows - 1) + row {
            return false;
        }
        let header = self.mapping.header();
        // SAFETY: il blocco è lungo HEADER + capacity e scriviamo solo noi.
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
    /// Righe compatte, 4 byte per pixel.
    pub data: Vec<u8>,
}

/// L'ultima immagine del blocco. `None` se non c'è ancora o se il gioco la sta
/// riscrivendo: si tiene quella di prima.
pub fn read(name: &str) -> io::Result<Option<SharedImage>> {
    // SAFETY: sola lettura di un blocco per nome.
    let handle = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, &HSTRING::from(name)) }.map_err(io::Error::from)?;
    let mapping = Mapping::new(handle, false)?;
    let len = mapping.len();
    if len < HEADER {
        return Ok(None);
    }
    for _ in 0..3 {
        // SAFETY: dimensioni controllate contro la vista prima di copiare.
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
        // 2×2 con righe da 12 byte (4 di riempimento).
        let data: Vec<u8> = (0..24).collect();
        assert!(writer.write(7, 2, 2, 12, &data));
        let image = read(&name).unwrap().unwrap();
        assert_eq!((image.frame, image.width, image.height), (7, 2, 2));
        assert_eq!(image.data, [0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19]);
        assert!(!writer.write(8, 5, 5, 20, &[0; 100]), "più grande del blocco");
        drop(writer);
        assert!(read(&name).is_err());
    }
}
