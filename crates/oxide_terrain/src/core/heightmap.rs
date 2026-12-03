//! Import (ed export) di heightmap: PNG a 8 o 16 bit e R16 grezzi.

use bevy::math::{UVec2, Vec2};
use oxide_protocol::terrain::{CHUNK_QUADS, MAX_CHUNKS};

#[derive(Debug, Clone, PartialEq)]
pub struct Heightmap {
    pub size: UVec2,
    pub values: Vec<u16>,
}

impl Heightmap {
    /// Legge un file dal suo nome: `.png`, `.r16` o `.raw` (R16 quadrato,
    /// little-endian, come lo esportano World Machine, Gaea e another engine).
    pub fn read(name: &str, bytes: &[u8]) -> Result<Self, String> {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".png") {
            let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).map_err(|e| e.to_string())?;
            let gray = image.into_luma16();
            return Self::checked(UVec2::new(gray.width(), gray.height()), gray.into_raw());
        }
        if lower.ends_with(".r16") || lower.ends_with(".raw") {
            let count = bytes.len() / 2;
            let side = (count as f64).sqrt().round() as u32;
            if bytes.len() % 2 != 0 || (side as usize).pow(2) != count {
                return Err("un file R16 deve essere quadrato, con 2 byte per campione".into());
            }
            return Self::checked(UVec2::splat(side), bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect());
        }
        Err(format!("{name}: formato non supportato (PNG, R16 o RAW)"))
    }

    fn checked(size: UVec2, values: Vec<u16>) -> Result<Self, String> {
        if size.min_element() < 2 {
            return Err("la heightmap è troppo piccola".into());
        }
        Ok(Self { size, values })
    }

    /// I chunk che tengono la heightmap senza perdere campioni.
    pub fn chunks(&self) -> [u32; 2] {
        self.size.to_array().map(|v| (v - 1).div_ceil(CHUNK_QUADS).clamp(1, MAX_CHUNKS))
    }

    /// La heightmap ricampionata alla griglia del terreno.
    pub fn resampled(&self, size: UVec2) -> Vec<u16> {
        if size == self.size {
            return self.values.clone();
        }
        // Una potenza di due esatta (1024 contro 1025) non si stira: si
        // prolunga l'ultimo campione.
        let padded = self.size + UVec2::ONE == size;
        let ratio = if padded { Vec2::ONE } else { (self.size - UVec2::ONE).as_vec2() / (size - UVec2::ONE).as_vec2() };
        let last = self.size - UVec2::ONE;
        let at = |x: u32, y: u32| self.values[(y.min(last.y) * self.size.x + x.min(last.x)) as usize] as f32;
        let mut out = Vec::with_capacity((size.x * size.y) as usize);
        for y in 0..size.y {
            for x in 0..size.x {
                let p = Vec2::new(x as f32, y as f32) * ratio;
                let cell = p.as_uvec2();
                let f = p - cell.as_vec2();
                let top = at(cell.x, cell.y) * (1.0 - f.x) + at(cell.x + 1, cell.y) * f.x;
                let bottom = at(cell.x, cell.y + 1) * (1.0 - f.x) + at(cell.x + 1, cell.y + 1) * f.x;
                out.push((top * (1.0 - f.y) + bottom * f.y).round() as u16);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r16_and_png() {
        let values: Vec<u16> = (0..9).map(|v| v * 7000).collect();
        let raw: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let map = Heightmap::read("a/b.R16", &raw).unwrap();
        assert_eq!((map.size, &map.values), (UVec2::splat(3), &values));
        assert!(Heightmap::read("x.r16", &raw[..7]).is_err());
        assert!(Heightmap::read("x.jpg", &raw).is_err());

        let mut png = Vec::new();
        image::ImageBuffer::<image::Luma<u16>, _>::from_raw(3, 3, values)
            .unwrap()
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert_eq!(Heightmap::read("x.png", &png).unwrap(), map);
    }

    #[test]
    fn resampling() {
        let map = Heightmap { size: UVec2::splat(2), values: vec![0, 100, 200, 300] };
        assert_eq!(map.resampled(UVec2::splat(3)), [0, 100, 100, 200, 300, 300, 200, 300, 300]);
        assert_eq!(map.resampled(UVec2::splat(5))[12], 150);
        assert_eq!(Heightmap { size: UVec2::new(1024, 1025), values: vec![] }.chunks(), [16, 16]);
    }
}
