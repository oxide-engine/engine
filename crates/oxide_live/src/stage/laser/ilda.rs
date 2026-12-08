//! ILDA Image Data Transfer Format (`.ild`): the files laser software
//! exchanges. Formats 0 and 1 (3D/2D with a palette index), 2 (palette),
//! 4 and 5 (3D/2D true colour). Coordinates become -1..1, colours 0..1; the
//! blanking bit becomes a black point.

use super::LaserPoint;

/// The ILDA default palette (64 colours), used by indexed frames until the
/// file brings its own (format 2).
fn default_palette() -> Vec<[u8; 3]> {
    // A rainbow from red through the hues back to magenta, then whites: the
    // layout of the standard palette (red 0, yellow ~16, green ~24, cyan
    // ~31, blue ~40, magenta ~48, white 56..63).
    let mut palette = Vec::with_capacity(64);
    for i in 0..56 {
        let hue = i as f32 / 56.0 * 6.0;
        let x = 1.0 - (hue % 2.0 - 1.0).abs();
        let (r, g, b) = match hue as u32 {
            0 => (1.0, x, 0.0),
            1 => (x, 1.0, 0.0),
            2 => (0.0, 1.0, x),
            3 => (0.0, x, 1.0),
            4 => (x, 0.0, 1.0),
            _ => (1.0, 0.0, x),
        };
        palette.push([(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8]);
    }
    for _ in 56..64 {
        palette.push([255, 255, 255]);
    }
    palette
}

/// A frame of an ILDA file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IldaFrame {
    pub name: String,
    pub points: Vec<LaserPoint>,
}

/// Reads every frame of an ILDA file.
pub fn parse(bytes: &[u8]) -> Result<Vec<IldaFrame>, String> {
    let mut frames = Vec::new();
    let mut palette = default_palette();
    let mut at = 0usize;
    while at + 32 <= bytes.len() {
        let header = &bytes[at..at + 32];
        if &header[..4] != b"ILDA" {
            return Err(format!("not an ILDA header at byte {at}"));
        }
        let format = header[7];
        let name = String::from_utf8_lossy(&header[8..16]).trim_end_matches(['\0', ' ']).to_owned();
        let records = usize::from(u16::from_be_bytes([header[24], header[25]]));
        at += 32;
        if records == 0 {
            break;
        }
        let size = match format {
            0 => 8,
            1 => 6,
            2 => 3,
            4 => 10,
            5 => 8,
            other => return Err(format!("ILDA format {other} is not supported")),
        };
        let end = at + records * size;
        let data = bytes.get(at..end).ok_or_else(|| format!("the file ends inside a section of {records} records"))?;
        at = end;
        if format == 2 {
            palette = data.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            continue;
        }
        let mut points = Vec::with_capacity(records);
        for record in data.chunks_exact(size) {
            let coord = |i: usize| f32::from(i16::from_be_bytes([record[i], record[i + 1]])) / 32767.0;
            let (x, y) = (coord(0), coord(2));
            let rest = match format {
                0 | 4 => &record[6..],
                _ => &record[4..],
            };
            let status = rest[0];
            let blanked = status & 0x40 != 0;
            let rgb = match format {
                0 | 1 => palette.get(usize::from(rest[1])).copied().unwrap_or([255, 255, 255]),
                // True colour is stored blue, green, red.
                _ => [rest[3], rest[2], rest[1]],
            };
            let color = if blanked { [0.0; 3] } else { rgb.map(|c| f32::from(c) / 255.0) };
            points.push(LaserPoint { x, y, color });
        }
        frames.push(IldaFrame { name, points });
    }
    if frames.is_empty() {
        return Err("the file has no frames".into());
    }
    Ok(frames)
}

/// Writes frames as format 5 (2D true colour). For tests and examples.
pub fn write(frames: &[IldaFrame]) -> Vec<u8> {
    let mut out = Vec::new();
    let header = |out: &mut Vec<u8>, format: u8, name: &str, records: usize, number: usize, total: usize| {
        out.extend_from_slice(b"ILDA\0\0\0");
        out.push(format);
        let mut field = [0u8; 8];
        for (slot, byte) in field.iter_mut().zip(name.bytes()) {
            *slot = byte;
        }
        out.extend_from_slice(&field);
        out.extend_from_slice(b"OxideEng");
        out.extend_from_slice(&(records as u16).to_be_bytes());
        out.extend_from_slice(&(number as u16).to_be_bytes());
        out.extend_from_slice(&(total as u16).to_be_bytes());
        out.push(0);
        out.push(0);
    };
    for (n, frame) in frames.iter().enumerate() {
        header(&mut out, 5, &frame.name, frame.points.len(), n, frames.len());
        for (i, point) in frame.points.iter().enumerate() {
            let coord = |v: f32| ((v.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_be_bytes();
            out.extend_from_slice(&coord(point.x));
            out.extend_from_slice(&coord(point.y));
            let blanked = point.color.iter().all(|c| *c <= 0.0);
            let last = i + 1 == frame.points.len();
            out.push(if blanked { 0x40 } else { 0 } | if last { 0x80 } else { 0 });
            let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
            out.extend_from_slice(&[byte(point.color[2]), byte(point.color[1]), byte(point.color[0])]);
        }
    }
    header(&mut out, 5, "", 0, frames.len(), frames.len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_true_colour() {
        let frame = IldaFrame {
            name: "star".into(),
            points: vec![
                LaserPoint { x: -1.0, y: 0.5, color: [0.0; 3] },
                LaserPoint { x: 0.25, y: -0.5, color: [1.0, 0.0, 0.5] },
            ],
        };
        let bytes = write(&[frame.clone(), frame.clone()]);
        let frames = parse(&bytes).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].name, "star");
        let p = &frames[1].points[1];
        assert!((p.x - 0.25).abs() < 1e-4 && (p.y + 0.5).abs() < 1e-4);
        assert!((p.color[0] - 1.0).abs() < 1e-3 && (p.color[2] - 0.5).abs() < 0.01);
        assert_eq!(frames[0].points[0].color, [0.0; 3], "blanked");
    }

    #[test]
    fn indexed_frames_use_the_palette() {
        // A format 1 frame with one point of colour 0 (red in the default palette).
        let mut bytes = b"ILDA\0\0\0\x01".to_vec();
        bytes.extend_from_slice(&[0; 16]);
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&[0; 6]);
        bytes.extend_from_slice(&[0x40, 0x00, 0x00, 0x00, 0x80, 0]);
        let frames = parse(&bytes).unwrap();
        assert_eq!(frames[0].points[0].color, [1.0, 0.0, 0.0]);
        assert!((frames[0].points[0].x - 0.5).abs() < 1e-3);
        assert!(parse(b"nope").is_err());
    }
}
