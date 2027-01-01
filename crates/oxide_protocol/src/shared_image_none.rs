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

    pub fn write_shot(&mut self, _: u64, _: u32, _: u32, _: usize, _: &[u8], _: Shot) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shot {
    pub drawn_at: u64,
    pub camera: [f32; 8],
}

pub fn now() -> u64 {
    0
}

pub struct SharedHand;

impl SharedHand {
    pub fn new(_: &str) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn take(&mut self) -> Option<[f32; 4]> {
        None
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

pub fn read(_: &str) -> io::Result<Option<SharedImage>> {
    Err(io::ErrorKind::Unsupported.into())
}
