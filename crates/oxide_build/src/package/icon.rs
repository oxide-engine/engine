//! The icon of a packaged game: a picture of the project becomes the `.ico` of the
//! executable, with every size Windows asks for.

use std::path::Path;

use anyhow::{Context, bail};
use image::RgbaImage;
use image::imageops::FilterType;

/// The sides in the `.ico`: title bar, taskbar, desktop and large Explorer views, at any DPI.
pub const SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];

/// The picture formats a project can use, as file extensions.
pub const EXTENSIONS: [&str; 4] = ["png", "ico", "jpg", "jpeg"];

/// Reads the picture, square: what is not gets transparent bands.
pub fn load(path: &Path) -> anyhow::Result<RgbaImage> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read the icon {}", path.display()))?;
    decode(&bytes).with_context(|| format!("{} is not a picture an icon can be made from (PNG, ICO or JPEG)", path.display()))
}

pub fn decode(bytes: &[u8]) -> anyhow::Result<RgbaImage> {
    let picture = image::load_from_memory(bytes)?.into_rgba8();
    let (width, height) = picture.dimensions();
    if width == 0 || height == 0 {
        bail!("the picture is empty");
    }
    let side = width.max(height);
    if width == height {
        return Ok(picture);
    }
    let mut square = RgbaImage::new(side, side);
    image::imageops::overlay(&mut square, &picture, i64::from((side - width) / 2), i64::from((side - height) / 2));
    Ok(square)
}

/// The `.ico` of the executable. An `.ico` stays as it is: whoever drew it may have drawn
/// each size on its own.
pub fn ico_of(path: &Path) -> anyhow::Result<Vec<u8>> {
    if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("ico")) {
        let bytes = std::fs::read(path).with_context(|| format!("cannot read the icon {}", path.display()))?;
        // ICONDIR: reserved = 0, type = 1 (icon), count > 0.
        if bytes.len() < 6 || bytes[0..4] != [0, 0, 1, 0] || u16::from_le_bytes([bytes[4], bytes[5]]) == 0 {
            bail!("{} is not a valid .ico file", path.display());
        }
        return Ok(bytes);
    }
    encode(&load(path)?)
}

/// An `.ico` with the picture at every size of [`SIZES`], each one a PNG.
pub fn encode(picture: &RgbaImage) -> anyhow::Result<Vec<u8>> {
    let mut entries = Vec::new();
    for side in SIZES {
        let scaled = image::imageops::resize(picture, side, side, FilterType::Lanczos3);
        let mut png = std::io::Cursor::new(Vec::new());
        scaled.write_to(&mut png, image::ImageFormat::Png)?;
        entries.push((side, png.into_inner()));
    }
    let mut ico = Vec::new();
    for value in [0u16, 1, entries.len() as u16] {
        ico.extend(value.to_le_bytes());
    }
    let mut offset = 6 + 16 * entries.len();
    for (side, png) in &entries {
        // 0 stands for 256.
        let side = if *side >= 256 { 0 } else { *side as u8 };
        ico.extend([side, side, 0, 0]);
        // Colour planes, bits per pixel.
        ico.extend(1u16.to_le_bytes());
        ico.extend(32u16.to_le_bytes());
        ico.extend((png.len() as u32).to_le_bytes());
        ico.extend((offset as u32).to_le_bytes());
        offset += png.len();
    }
    for (_, png) in entries {
        ico.extend(png);
    }
    Ok(ico)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_becomes_an_icon_with_every_size() {
        // Wide: 200x100, red.
        let mut wide = RgbaImage::new(200, 100);
        wide.pixels_mut().for_each(|pixel| *pixel = image::Rgba([255, 0, 0, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        wide.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let square = decode(png.get_ref()).unwrap();
        assert_eq!(square.dimensions(), (200, 200));
        assert_eq!(square.get_pixel(100, 5).0[3], 0, "transparent band");
        assert_eq!(square.get_pixel(100, 100).0, [255, 0, 0, 255]);

        let ico = encode(&square).unwrap();
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]) as usize, SIZES.len());
        // The decoder takes the largest one.
        assert_eq!(decode(&ico).unwrap().dimensions(), (256, 256));
    }

    #[test]
    fn the_default_icon_is_a_whole_icon() {
        let ico = oxide_project::DEFAULT_GAME_ICON;
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]) as usize, SIZES.len());
        assert_eq!(decode(ico).unwrap().dimensions(), (256, 256));
    }
}
