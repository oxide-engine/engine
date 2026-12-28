//! Zstandard, for the textures and for the files of the engine. On the desktop it is the library
//! in C. In a browser it is the one in Rust that Bevy uses for its KTX2: slower, and with one
//! level of compression. Each reads what the other writes.

#[cfg(target_arch = "wasm32")]
use browser as system;
#[cfg(not(target_arch = "wasm32"))]
use desktop as system;

pub use system::{compress, compress_with, decompress, reader};

#[cfg(not(target_arch = "wasm32"))]
mod desktop {
    use std::io::{BufRead, Read, Result, Write};

    pub fn compress(bytes: &[u8], level: i32) -> Result<Vec<u8>> {
        zstd::bulk::compress(bytes, level)
    }

    /// Compresses what `write` writes, while it does.
    pub fn compress_with(level: i32, write: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<Vec<u8>> {
        let mut out = zstd::Encoder::new(Vec::new(), level)?;
        write(&mut out)?;
        out.finish()
    }

    /// Something that is `most` bytes long, or less.
    pub fn decompress(bytes: &[u8], most: usize) -> Result<Vec<u8>> {
        zstd::bulk::decompress(bytes, most)
    }

    /// Decompresses while it is read, whatever its length.
    pub fn reader(source: impl BufRead) -> Result<impl Read> {
        zstd::Decoder::with_buffer(source)
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
mod browser {
    use ruzstd::decoding::StreamingDecoder;
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};
    use std::io::{BufRead, Error, ErrorKind, Read, Result, Write};

    pub fn compress(bytes: &[u8], _level: i32) -> Result<Vec<u8>> {
        Ok(compress_to_vec(bytes, CompressionLevel::Fastest))
    }

    /// Compresses what `write` writes.
    pub fn compress_with(level: i32, write: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<Vec<u8>> {
        let mut plain = Vec::new();
        write(&mut plain)?;
        compress(&plain, level)
    }

    /// Something that is `most` bytes long, or less.
    pub fn decompress(bytes: &[u8], most: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(most);
        reader(bytes)?.take(most as u64 + 1).read_to_end(&mut out)?;
        if out.len() > most { Err(Error::new(ErrorKind::InvalidData, "longer than it should be")) } else { Ok(out) }
    }

    /// Decompresses while it is read, whatever its length.
    pub fn reader(source: impl BufRead) -> Result<impl Read> {
        StreamingDecoder::new(source).map_err(Error::other)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{browser, desktop};
    use std::io::{Read, Write};

    /// Nothing, a word, text that repeats and noise: longer than a block of Zstandard.
    fn samples() -> [Vec<u8>; 4] {
        let noise = |k: u32| (k.wrapping_mul(0x9E37_79B1) >> 21) as u8;
        [Vec::new(), b"tile".to_vec(), b"the same tile again, ".repeat(20_000), (0..300_000).map(noise).collect()]
    }

    fn all(mut reader: impl Read) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        reader.read_to_end(&mut out)?;
        Ok(out)
    }

    /// In pieces of a prime length, as whoever writes a file does.
    fn in_pieces(plain: &[u8]) -> impl FnOnce(&mut dyn Write) -> std::io::Result<()> {
        |out| plain.chunks(9973).try_for_each(|piece| out.write_all(piece))
    }

    #[test]
    fn a_browser_reads_what_the_desktop_writes() {
        for plain in samples() {
            for level in [0, 3, 19] {
                let packed = desktop::compress(&plain, level).unwrap();
                assert!(browser::decompress(&packed, plain.len()).unwrap() == plain);
            }
            let packed = desktop::compress_with(3, in_pieces(&plain)).unwrap();
            assert!(all(browser::reader(&packed[..]).unwrap()).unwrap() == plain);
            assert!(all(desktop::reader(&packed[..]).unwrap()).unwrap() == plain);
        }
    }

    #[test]
    fn the_desktop_reads_what_a_browser_writes() {
        for plain in samples() {
            assert!(desktop::decompress(&browser::compress(&plain, 3).unwrap(), plain.len()).unwrap() == plain);
            let packed = browser::compress_with(3, in_pieces(&plain)).unwrap();
            assert!(all(desktop::reader(&packed[..]).unwrap()).unwrap() == plain);
        }
    }

    #[test]
    fn what_is_too_long_or_cut_is_an_error_for_both() {
        let plain = &samples()[2];
        let packed = desktop::compress(plain, 3).unwrap();
        for decompress in [browser::decompress, desktop::decompress] {
            assert!(decompress(&packed, plain.len() - 1).is_err());
            assert!(decompress(&packed[..packed.len() / 2], plain.len()).is_err());
        }
    }
}
