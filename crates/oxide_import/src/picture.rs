//! Pictures of any common format, by what the file holds and not by its name.
//!
//! A `.jpg` saved from the web is often a WebP, and a download that failed leaves a web
//! page called `bird.jpg`. The first is read as it is; for the second the error says what
//! the file really is.

use anyhow::{Context, bail};
use image::{DynamicImage, ImageFormat};

/// Extensions of the pictures that are not assets by themselves: an import turns them
/// into PNG files, which every part of the engine reads.
pub const CONVERTED: [&str; 7] = ["webp", "bmp", "gif", "tif", "tiff", "tga", "jfif"];

/// Whether a file with this name becomes a PNG when it is imported.
pub fn becomes_png(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| CONVERTED.iter().any(|known| extension.eq_ignore_ascii_case(known)))
}

/// Reads a picture, whatever its extension says.
pub fn decode(bytes: &[u8]) -> anyhow::Result<DynamicImage> {
    if bytes.is_empty() {
        bail!("the file is empty: it is still being written, or its download stopped");
    }
    match image::guess_format(bytes) {
        Ok(ImageFormat::Avif) => bail!("it is an AVIF picture, which the engine does not read: save it as PNG or JPEG"),
        Ok(format) => read(bytes, format).with_context(|| format!("the {} picture is damaged or incomplete", name_of(format))),
        Err(_) => match other_kind(bytes) {
            Some(kind) => bail!("it is not a picture but {kind}: download it again, or save it as PNG or JPEG"),
            // A TGA has no mark at its start: it is recognized by reading it.
            None => image::load_from_memory_with_format(bytes, ImageFormat::Tga)
                .ok()
                .context("it is not a picture the engine reads (PNG, JPEG, WebP, BMP, GIF, TIFF, TGA)"),
        },
    }
}

/// Without the limit on the memory that the library sets for unknown files: a picture of
/// 16384 pixels a side is past it.
fn read(bytes: &[u8], format: ImageFormat) -> image::ImageResult<DynamicImage> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    reader.no_limits();
    reader.decode()
}

/// The picture as a PNG file.
pub fn to_png(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut png = std::io::Cursor::new(Vec::new());
    decode(bytes)?.write_to(&mut png, ImageFormat::Png)?;
    Ok(png.into_inner())
}

fn name_of(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::WebP => "WebP",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Gif => "GIF",
        ImageFormat::Tiff => "TIFF",
        ImageFormat::Hdr => "HDR",
        other => other.extensions_str().first().copied().unwrap_or("unknown"),
    }
}

/// What a file that is not a picture seems to be.
fn other_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.get(4..12).is_some_and(|brand| [&b"ftyphei"[..], b"ftypmif", b"ftyphev"].iter().any(|known| brand.starts_with(known))) {
        return Some("an HEIC photo");
    }
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).trim_start_matches(['\u{feff}', ' ', '\r', '\n', '\t']).to_ascii_lowercase();
    if start.contains("<svg") {
        return Some("an SVG drawing");
    }
    if start.starts_with("<!doctype") || start.starts_with("<html") || start.starts_with("<head") || start.starts_with("<?xml") {
        return Some("a web page");
    }
    // Only readable characters: an error message, a pointer of Git LFS.
    let text = std::str::from_utf8(&bytes[..bytes.len().min(64)]).is_ok_and(|text| text.chars().all(|c| !c.is_control() || c.is_ascii_whitespace()));
    text.then_some("a text file")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(format: ImageFormat) -> Vec<u8> {
        let image = DynamicImage::ImageRgb8(image::RgbImage::from_fn(16, 8, |x, y| image::Rgb([x as u8 * 16, y as u8 * 32, 90])));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn the_content_counts_and_not_the_extension() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP, ImageFormat::Bmp, ImageFormat::Gif, ImageFormat::Tiff, ImageFormat::Tga] {
            let decoded = decode(&picture(format)).unwrap_or_else(|error| panic!("{format:?}: {error:#}"));
            assert_eq!((decoded.width(), decoded.height()), (16, 8), "{format:?}");
        }
        let png = to_png(&picture(ImageFormat::WebP)).unwrap();
        assert_eq!(image::guess_format(&png).unwrap(), ImageFormat::Png);
        assert_eq!(decode(&png).unwrap().to_rgb8(), decode(&picture(ImageFormat::Png)).unwrap().to_rgb8());
    }

    #[test]
    fn a_file_that_is_not_a_picture_says_what_it_is() {
        let error = |bytes: &[u8]| format!("{:#}", decode(bytes).unwrap_err());
        assert!(error(b"").contains("empty"));
        assert!(error(b"\n<!DOCTYPE html><html><body>403 Forbidden</body></html>").contains("a web page"));
        assert!(error(b"<?xml version=\"1.0\"?><svg width=\"8\"/>").contains("an SVG drawing"));
        assert!(error(b"Too many requests, please slow down and try again later.").contains("a text file"));
        assert!(error(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic").contains("HEIC"));
        assert!(error(b"\0\0\0\x1cftypavif\0\0\0\0avifmif1").contains("AVIF"));
        assert!(error(&[0xff, 0x01, 0xff, 0x03, 0xff]).contains("PNG, JPEG, WebP"));
        // Half of a file that is still being written.
        let jpeg = picture(ImageFormat::Png);
        assert!(error(&jpeg[..jpeg.len() / 2]).contains("incomplete"));
    }

    #[test]
    fn other_pictures_become_png() {
        assert!(becomes_png("bird.WEBP") && becomes_png("wall.tga"));
        assert!(!becomes_png("bird.jpg") && !becomes_png("bird.png") && !becomes_png("bird"));
    }
}
