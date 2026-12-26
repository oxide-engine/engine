//! Where there is no editor that looks at the game's images (a server on Linux). The same
//! types as `shared_image`; no block can be made.

use std::io;

pub struct SharedImageWriter;

impl SharedImageWriter {
    pub fn new(_: &str, _: u32, _: u32) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn name(&self) -> &str {
        ""
    }

    pub fn write(&mut self, _: u64, _: u32, _: u32, _: usize, _: &[u8]) -> bool {
        false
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

pub fn read(_: &str) -> io::Result<Option<SharedImage>> {
    Err(io::ErrorKind::Unsupported.into())
}
