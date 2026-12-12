//! Gaussian splats on the CPU: reading `.ply` and `.spz`, and the `.oxsplat`
//! runtime format. No Bevy: import, CLI and editor use it.
//!
//! A splat is a 3D Gaussian: centre, scale (standard deviation per local axis),
//! rotation, base colour, opacity and optional spherical harmonics (degree 1–3)
//! for the view-dependent part of the colour. The readers leave a cloud in the
//! axes of its file; [`SplatCloud::to_engine`] brings it to the engine's
//! (X forward, Y right, Z up), and an `.oxsplat` is always in those.
//!
//! `.oxsplat` (little endian):
//!
//! | Offset | Size | |
//! |---|---|---|
//! | 0 | 8 | `OXSPLAT\0` |
//! | 8 | 4 | version ([`FORMAT_VERSION`]) |
//! | 12 | 4 | splat count |
//! | 16 | 4 | SH degree (0–3) |
//! | 20 | 4 | flags (0) |
//! | 24 | 24 | bounds of the centres: min xyz, max xyz (`f32`) |
//! | 48 | 24 | core bounds: the 2nd–98th percentile of the centres per axis, without the floaters of a capture |
//! | 72 | 8 | reserved |
//! | 80 | 32 · n | [`GpuSplat`] records, the storage buffer layout of the shader |
//! | | 4 · w · n | SH coefficients without the DC term, `f16`, coefficient-major (`c0.r c0.g c0.b c1.r …`), `w` = [`sh_words`] |
//!
//! Splats are stored in Morton order of their centres, so neighbours on screen
//! are neighbours in memory.

use std::io::Read;

use glam::{Mat3, Quat, Vec3, Vec4};
use half::f16;
use oxide_axes::y_up;

/// Magic bytes of an `.oxsplat` file.
pub const MAGIC: &[u8; 8] = b"OXSPLAT\0";
/// Version of the `.oxsplat` layout. Changing it re-imports every splat
/// (the importer version follows it).
pub const FORMAT_VERSION: u32 = 2;
/// Header size in bytes.
pub const HEADER_BYTES: usize = 80;
/// Bytes of a [`GpuSplat`].
pub const SPLAT_BYTES: usize = 32;
/// The zeroth SH basis constant: base colour = 0.5 + `SH_C0` · DC.
pub const SH_C0: f32 = 0.282_094_8;
/// Most splats an `.oxsplat` may hold (the GPU sort indexes with `u32`, the
/// storage buffers stay under 2 GiB).
pub const MAX_SPLATS: usize = 16 << 20;

/// SH coefficients per colour channel without the DC term.
pub fn sh_coefficients(degree: u32) -> usize {
    match degree {
        0 => 0,
        1 => 3,
        2 => 8,
        _ => 15,
    }
}

/// `u32` words of SH data per splat (`f16`, three channels, padded).
pub fn sh_words(degree: u32) -> usize {
    (sh_coefficients(degree) * 3).div_ceil(2)
}

/// Axis convention of a source file (both are right-handed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceAxes {
    /// +Y up and the front towards +Z, as glTF (`.spz`, files exported for engines).
    YUp,
    /// 3DGS training output (COLMAP): +Y down, +Z away from the first camera.
    YDown,
}

/// Where the axes of a source go in the engine: the columns of a reflection.
fn engine_from(source: SourceAxes) -> Mat3 {
    // COLMAP's axes are 180° around X from +Y up.
    let y_up_from_source = match source {
        SourceAxes::YUp => Mat3::IDENTITY,
        SourceAxes::YDown => Mat3::from_diagonal(Vec3::new(1.0, -1.0, -1.0)),
    };
    y_up::MATRIX * y_up_from_source
}

/// The real spherical harmonics of bands 1–3 in the direction `d`, in the order
/// and with the signs of the reference 3DGS (`sh_color` in `splat.wesl`).
fn sh_basis(d: Vec3) -> [f32; 15] {
    let (x, y, z) = (d.x, d.y, d.z);
    let (xx, yy, zz) = (x * x, y * y, z * z);
    [
        -0.488_602_5 * y,
        0.488_602_5 * z,
        -0.488_602_5 * x,
        1.092_548_4 * x * y,
        -1.092_548_4 * y * z,
        0.315_391_6 * (2.0 * zz - xx - yy),
        -1.092_548_4 * x * z,
        0.546_274_2 * (xx - yy),
        -0.590_043_6 * y * (3.0 * xx - yy),
        2.890_611_4 * x * y * z,
        -0.457_045_8 * y * (4.0 * zz - xx - yy),
        0.373_176_3 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
        -0.457_045_8 * x * (4.0 * zz - xx - yy),
        1.445_305_7 * z * (xx - yy),
        -0.590_043_6 * x * (xx - 3.0 * yy),
    ]
}

/// The matrix that turns the SH coefficients of bands 1–3 when the directions
/// go through `m` (a rotation or a reflection): `new[j] = Σ out[j][i] · old[i]`.
/// The products of two functions of band 3 are polynomials of degree 6: the 26
/// points of Lebedev's rule (degree 7) integrate them exactly.
fn sh_transform(m: Mat3) -> [[f32; 15]; 15] {
    let mut out = [[0.0; 15]; 15];
    let back = m.transpose();
    for (x, y, z) in (-1..=1).flat_map(|x| (-1..=1).flat_map(move |y| (-1..=1).map(move |z| (x, y, z)))) {
        let weight = match (x * x + y * y + z * z) as u32 {
            0 => continue,
            1 => 1.0 / 21.0,
            2 => 4.0 / 105.0,
            _ => 9.0 / 280.0,
        };
        let d = Vec3::new(x as f32, y as f32, z as f32).normalize();
        let (new, old) = (sh_basis(d), sh_basis(back * d));
        for j in 0..15 {
            for i in 0..15 {
                out[j][i] += 4.0 * std::f32::consts::PI * weight * new[j] * old[i];
            }
        }
    }
    // The zeros of the exact matrix, without the noise of the sums.
    out.map(|row| row.map(|v| if v.abs() < 1e-4 { 0.0 } else { v }))
}

/// One splat, decoded.
#[derive(Clone, Debug, PartialEq)]
pub struct Splat {
    pub position: [f32; 3],
    /// Standard deviation along each local axis, in metres (linear, not log).
    pub scale: [f32; 3],
    /// Unit quaternion `x, y, z, w`.
    pub rotation: [f32; 4],
    /// Linear base colour (0.5 + C0 · DC), may leave 0–1.
    pub color: [f32; 3],
    /// 0–1 (after the sigmoid).
    pub opacity: f32,
}

/// A decoded splat file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SplatCloud {
    pub splats: Vec<Splat>,
    pub sh_degree: u32,
    /// `sh_coefficients(sh_degree) * 3` values per splat, coefficient-major
    /// (`c0.r c0.g c0.b c1.r …`).
    pub sh: Vec<f32>,
}

impl SplatCloud {
    pub fn len(&self) -> usize {
        self.splats.len()
    }

    pub fn is_empty(&self) -> bool {
        self.splats.is_empty()
    }

    /// Bounds of the centres (min, max); zero for an empty cloud.
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        if self.splats.is_empty() {
            return ([0.0; 3], [0.0; 3]);
        }
        let mut min = [f32::MAX; 3];
        let mut max = [f32::MIN; 3];
        for s in &self.splats {
            for a in 0..3 {
                min[a] = min[a].min(s.position[a]);
                max[a] = max[a].max(s.position[a]);
            }
        }
        (min, max)
    }

    /// Bounds of the bulk of the cloud: the 2nd and 98th percentile of the
    /// centres on each axis. Captures leave stray splats ("floaters") far
    /// away; framing and picking use these.
    pub fn core_bounds(&self) -> ([f32; 3], [f32; 3]) {
        let n = self.splats.len();
        if n < 50 {
            return self.bounds();
        }
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        let mut values: Vec<f32> = Vec::with_capacity(n);
        for a in 0..3 {
            values.clear();
            values.extend(self.splats.iter().map(|s| s.position[a]));
            let low = n * 2 / 100;
            let high = n - 1 - low;
            min[a] = *values.select_nth_unstable_by(low, f32::total_cmp).1;
            max[a] = *values.select_nth_unstable_by(high, f32::total_cmp).1;
        }
        (min, max)
    }

    /// Keeps at most `degree` bands of spherical harmonics.
    pub fn limit_sh_degree(&mut self, degree: u32) {
        let degree = degree.min(3);
        if degree >= self.sh_degree {
            return;
        }
        let old = sh_coefficients(self.sh_degree) * 3;
        let new = sh_coefficients(degree) * 3;
        let mut sh = Vec::with_capacity(new * self.splats.len());
        for chunk in self.sh.chunks_exact(old.max(1)).take(self.splats.len()) {
            sh.extend_from_slice(&chunk[..new]);
        }
        self.sh = sh;
        self.sh_degree = degree;
    }

    /// Brings the cloud from the axes of its source to the engine's. It is a
    /// reflection: a Gaussian has no side, so rotation and scale follow with
    /// `M R S Rᵀ Mᵀ` and the SH coefficients with [`sh_transform`].
    pub fn to_engine(&mut self, source: SourceAxes) {
        for s in &mut self.splats {
            let [mut position, mut rotation] = [Vec3::from(s.position).extend(0.0), Vec4::from(s.rotation)];
            if source == SourceAxes::YDown {
                // 180° around X: x and w of the quaternion stay.
                position = position * Vec4::new(1.0, -1.0, -1.0, 0.0);
                rotation = rotation * Vec4::new(1.0, -1.0, -1.0, 1.0);
            }
            s.position = y_up::point(position.truncate()).to_array();
            s.rotation = y_up::rotation(Quat::from_vec4(rotation)).to_array();
            s.scale = y_up::size(Vec3::from(s.scale)).to_array();
        }
        let coefficients = sh_coefficients(self.sh_degree);
        if coefficients == 0 {
            return;
        }
        let matrix = sh_transform(engine_from(source));
        for chunk in self.sh.chunks_exact_mut(coefficients * 3) {
            let old: [f32; 45] = std::array::from_fn(|i| chunk.get(i).copied().unwrap_or(0.0));
            for j in 0..coefficients {
                for channel in 0..3 {
                    chunk[j * 3 + channel] = (0..coefficients).map(|i| matrix[j][i] * old[i * 3 + channel]).sum();
                }
            }
        }
    }

    /// Sorts the splats in Morton order of their centres.
    pub fn sort_morton(&mut self) {
        let n = self.splats.len();
        if n < 2 {
            return;
        }
        let (min, max) = self.bounds();
        let extent: Vec<f32> = (0..3).map(|a| (max[a] - min[a]).max(1e-6)).collect();
        let mut keys: Vec<(u64, u32)> = self
            .splats
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let q = |a: usize| (((s.position[a] - min[a]) / extent[a]).clamp(0.0, 1.0) * 1_048_575.0) as u64;
                (morton3(q(0), q(1), q(2)), i as u32)
            })
            .collect();
        keys.sort_unstable();
        let words = sh_coefficients(self.sh_degree) * 3;
        let splats = keys.iter().map(|&(_, i)| self.splats[i as usize].clone()).collect();
        if words > 0 {
            let mut sh = Vec::with_capacity(self.sh.len());
            for &(_, i) in &keys {
                let start = i as usize * words;
                sh.extend_from_slice(&self.sh[start..start + words]);
            }
            self.sh = sh;
        }
        self.splats = splats;
    }
}

fn spread(mut v: u64) -> u64 {
    v &= 0x1f_ffff;
    v = (v | v << 32) & 0x1f00000000ffff;
    v = (v | v << 16) & 0x1f0000ff0000ff;
    v = (v | v << 8) & 0x100f00f00f00f00f;
    v = (v | v << 4) & 0x10c30c30c30c30c3;
    (v | v << 2) & 0x1249249249249249
}

fn morton3(x: u64, y: u64, z: u64) -> u64 {
    spread(x) | spread(y) << 1 | spread(z) << 2
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if !len.is_finite() || len < 1e-12 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    q.map(|c| c / len)
}

/// Errors of the splat readers.
#[derive(Debug, thiserror::Error)]
pub enum SplatError {
    #[error("not a Gaussian splat file: {0}")]
    Format(String),
    #[error("file ends too early")]
    Truncated,
    #[error("too many splats: {0} (at most {MAX_SPLATS})")]
    TooMany(usize),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

fn format(msg: impl Into<String>) -> SplatError {
    SplatError::Format(msg.into())
}

/// Reads a splat source by extension (`ply`, `spz`).
pub fn read_source(extension: &str, bytes: &[u8]) -> Result<SplatCloud, SplatError> {
    match extension.to_ascii_lowercase().as_str() {
        "ply" => read_ply(bytes),
        "spz" => read_spz(bytes),
        other => Err(format(format!("unknown splat extension .{other}"))),
    }
}

/// The axes a source format uses unless the import settings say otherwise.
pub fn default_axes(extension: &str) -> SourceAxes {
    if extension.eq_ignore_ascii_case("ply") { SourceAxes::YDown } else { SourceAxes::YUp }
}

// ---------------------------------------------------------------------------
// PLY (the 3DGS layout: x y z, f_dc_*, f_rest_*, opacity, scale_*, rot_*).

#[derive(Clone, Copy, Debug, PartialEq)]
enum PlyType {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl PlyType {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "char" | "int8" => Self::I8,
            "uchar" | "uint8" => Self::U8,
            "short" | "int16" => Self::I16,
            "ushort" | "uint16" => Self::U16,
            "int" | "int32" => Self::I32,
            "uint" | "uint32" => Self::U32,
            "float" | "float32" => Self::F32,
            "double" | "float64" => Self::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    fn read(self, b: &[u8], big_endian: bool) -> f32 {
        macro_rules! num {
            ($t:ty, $n:expr) => {{
                let a: [u8; $n] = b[..$n].try_into().expect("size checked");
                (if big_endian { <$t>::from_be_bytes(a) } else { <$t>::from_le_bytes(a) }) as f32
            }};
        }
        match self {
            Self::I8 => b[0] as i8 as f32,
            Self::U8 => b[0] as f32,
            Self::I16 => num!(i16, 2),
            Self::U16 => num!(u16, 2),
            Self::I32 => num!(i32, 4),
            Self::U32 => num!(u32, 4),
            Self::F32 => num!(f32, 4),
            Self::F64 => num!(f64, 8),
        }
    }
}

struct PlyElement {
    name: String,
    count: usize,
    properties: Vec<(String, PlyType)>,
}

/// Reads a 3DGS `.ply` (binary little/big endian or ASCII).
pub fn read_ply(bytes: &[u8]) -> Result<SplatCloud, SplatError> {
    if !bytes.starts_with(b"ply") {
        return Err(format("missing the `ply` header"));
    }
    let header_end = find(bytes, b"end_header").ok_or_else(|| format("missing `end_header`"))?;
    let mut body = header_end + b"end_header".len();
    // The line ends with \n or \r\n.
    if bytes.get(body) == Some(&b'\r') {
        body += 1;
    }
    if bytes.get(body) == Some(&b'\n') {
        body += 1;
    }
    let header = std::str::from_utf8(&bytes[..header_end]).map_err(|_| format("header is not text"))?;
    let mut encoding = None;
    let mut elements: Vec<PlyElement> = Vec::new();
    for line in header.lines().map(str::trim) {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["format", kind, ..] => encoding = Some(kind.to_string()),
            ["element", name, count] => elements.push(PlyElement {
                name: name.to_string(),
                count: count.parse().map_err(|_| format(format!("bad element count in `{line}`")))?,
                properties: Vec::new(),
            }),
            ["property", "list", ..] => {
                let element = elements.last().map_or("", |e| e.name.as_str());
                if element == "vertex" {
                    return Err(format("list properties on vertices are not supported"));
                }
                // A list (faces) after the vertices is never read; before them it
                // would have no fixed size.
                if let Some(e) = elements.last_mut() {
                    e.properties.push(("list".into(), PlyType::U8));
                }
            }
            ["property", ty, name] => {
                let ty = PlyType::parse(ty).ok_or_else(|| format(format!("unknown PLY type in `{line}`")))?;
                elements.last_mut().ok_or_else(|| format("property before any element"))?.properties.push((name.to_string(), ty));
            }
            _ => {}
        }
    }
    let encoding = encoding.ok_or_else(|| format("missing `format`"))?;
    let (ascii, big_endian) = match encoding.as_str() {
        "binary_little_endian" => (false, false),
        "binary_big_endian" => (false, true),
        "ascii" => (true, false),
        other => return Err(format(format!("unknown PLY format {other}"))),
    };
    let vertex_index = elements.iter().position(|e| e.name == "vertex").ok_or_else(|| format("no `vertex` element"))?;
    if elements.iter().any(|e| e.name == "chunk") {
        return Err(format("compressed PLY (SuperSplat) is not supported: export a standard PLY or SPZ"));
    }
    // Elements before the vertices (rare) are skipped by size.
    let mut offset = body;
    let mut ascii_lines = if ascii { Some(std::str::from_utf8(&bytes[body..]).map_err(|_| format("ASCII body is not text"))?.lines()) } else { None };
    for e in &elements[..vertex_index] {
        if e.properties.iter().any(|(n, _)| n == "list") {
            return Err(format("list properties before the vertices are not supported"));
        }
        match ascii_lines.as_mut() {
            Some(lines) => {
                for _ in 0..e.count {
                    lines.next();
                }
            }
            None => offset += e.count * e.properties.iter().map(|(_, t)| t.size()).sum::<usize>(),
        }
    }
    let vertex = &elements[vertex_index];
    let count = vertex.count;
    if count > MAX_SPLATS {
        return Err(SplatError::TooMany(count));
    }
    let find_prop = |name: &str| vertex.properties.iter().position(|(n, _)| n == name);
    let required = |name: &str| find_prop(name).ok_or_else(|| format(format!("vertex property `{name}` missing")));
    let pos = [required("x")?, required("y")?, required("z")?];
    let scale = [find_prop("scale_0"), find_prop("scale_1"), find_prop("scale_2")];
    if scale.iter().any(Option::is_none) {
        return Err(format("no `scale_0..2`: this PLY is a point cloud, not Gaussian splats"));
    }
    let scale = scale.map(|s| s.expect("checked"));
    let rot = [find_prop("rot_0"), find_prop("rot_1"), find_prop("rot_2"), find_prop("rot_3")];
    let dc = [find_prop("f_dc_0"), find_prop("f_dc_1"), find_prop("f_dc_2")];
    let rgb = [find_prop("red"), find_prop("green"), find_prop("blue")];
    let opacity = find_prop("opacity");
    let mut rest = Vec::new();
    while let Some(i) = find_prop(&format!("f_rest_{}", rest.len())) {
        rest.push(i);
    }
    let sh_degree = match rest.len() {
        0 => 0,
        9 => 1,
        24 => 2,
        45 => 3,
        n => return Err(format(format!("{n} `f_rest` coefficients: expected 0, 9, 24 or 45"))),
    };
    let coefficients = sh_coefficients(sh_degree);

    let offsets: Vec<usize> = vertex
        .properties
        .iter()
        .scan(0usize, |acc, (_, t)| {
            let o = *acc;
            *acc += t.size();
            Some(o)
        })
        .collect();
    let stride: usize = vertex.properties.iter().map(|(_, t)| t.size()).sum();
    if !ascii && bytes.len() < offset + stride * count {
        return Err(SplatError::Truncated);
    }

    let mut cloud = SplatCloud { splats: Vec::with_capacity(count), sh_degree, sh: Vec::with_capacity(count * coefficients * 3) };
    let mut values = vec![0f32; vertex.properties.len()];
    for v in 0..count {
        match ascii_lines.as_mut() {
            Some(lines) => {
                let line = lines.next().ok_or(SplatError::Truncated)?;
                let mut words = line.split_whitespace();
                for value in values.iter_mut() {
                    *value = words.next().and_then(|w| w.parse().ok()).ok_or_else(|| format(format!("bad vertex line {v}")))?;
                }
            }
            None => {
                let record = &bytes[offset + v * stride..];
                for (p, (_, ty)) in vertex.properties.iter().enumerate() {
                    values[p] = ty.read(&record[offsets[p]..], big_endian);
                }
            }
        }
        let get = |i: usize| values[i];
        let color = match (dc, rgb) {
            ([Some(r), Some(g), Some(b)], _) => [0.5 + SH_C0 * get(r), 0.5 + SH_C0 * get(g), 0.5 + SH_C0 * get(b)],
            (_, [Some(r), Some(g), Some(b)]) => {
                let unit = |i: usize| if vertex.properties[i].1 == PlyType::U8 { get(i) / 255.0 } else { get(i) };
                [unit(r), unit(g), unit(b)]
            }
            _ => [1.0; 3],
        };
        let rotation = match rot {
            // PLY stores w x y z.
            [Some(w), Some(x), Some(y), Some(z)] => normalize_quat([get(x), get(y), get(z), get(w)]),
            _ => [0.0, 0.0, 0.0, 1.0],
        };
        cloud.splats.push(Splat {
            position: pos.map(get),
            scale: scale.map(|i| get(i).exp()),
            rotation,
            color,
            opacity: opacity.map_or(1.0, |i| sigmoid(get(i))),
        });
        // f_rest is channel-major (all red coefficients, then green, then blue).
        for c in 0..coefficients {
            for channel in 0..3 {
                cloud.sh.push(get(rest[channel * coefficients + c]));
            }
        }
    }
    Ok(cloud)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ---------------------------------------------------------------------------
// SPZ (Niantic, gzip): versions 1–3.

const SPZ_MAGIC: u32 = 0x5053_474e;
const SPZ_COLOR_SCALE: f32 = 0.15;

/// Reads an `.spz` file.
pub fn read_spz(bytes: &[u8]) -> Result<SplatCloud, SplatError> {
    let mut data = Vec::new();
    flate2::read::GzDecoder::new(bytes).read_to_end(&mut data).map_err(|e| format(format!("not a gzip stream: {e}")))?;
    let u32_at = |o: usize| data.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")));
    if u32_at(0) != Some(SPZ_MAGIC) {
        return Err(format("missing the SPZ magic"));
    }
    let version = u32_at(4).ok_or(SplatError::Truncated)?;
    if !(1..=3).contains(&version) {
        return Err(format(format!("SPZ version {version} is not supported (1–3)")));
    }
    let count = u32_at(8).ok_or(SplatError::Truncated)? as usize;
    if count > MAX_SPLATS {
        return Err(SplatError::TooMany(count));
    }
    let (sh_degree, fractional_bits) = match data.get(12..16) {
        Some(h) => (h[0] as u32, h[1] as u32),
        None => return Err(SplatError::Truncated),
    };
    if sh_degree > 3 {
        return Err(format(format!("SH degree {sh_degree} is not supported")));
    }
    let coefficients = sh_coefficients(sh_degree);
    let position_bytes = if version == 1 { 6 } else { 9 };
    let rotation_bytes = if version >= 3 { 4 } else { 3 };
    let sizes = [position_bytes, 1, 3, 3, rotation_bytes, coefficients * 3];
    let needed = 16 + count * sizes.iter().sum::<usize>();
    if data.len() < needed {
        return Err(SplatError::Truncated);
    }
    let mut starts = [16usize; 6];
    for i in 1..6 {
        starts[i] = starts[i - 1] + count * sizes[i - 1];
    }
    let [positions, alphas, colors, scales, rotations, sh] = starts;
    let scale = 1.0 / (1u32 << fractional_bits.min(31)) as f32;

    let mut cloud = SplatCloud { splats: Vec::with_capacity(count), sh_degree, sh: Vec::with_capacity(count * coefficients * 3) };
    for i in 0..count {
        let position = if version == 1 {
            let p = &data[positions + i * 6..];
            [0, 1, 2].map(|a| f16::from_le_bytes([p[a * 2], p[a * 2 + 1]]).to_f32())
        } else {
            let p = &data[positions + i * 9..];
            [0, 1, 2].map(|a| {
                let b = &p[a * 3..a * 3 + 3];
                let mut v = b[0] as i32 | (b[1] as i32) << 8 | (b[2] as i32) << 16;
                if v & 0x80_0000 != 0 {
                    v |= !0xff_ffff;
                }
                v as f32 * scale
            })
        };
        let r = &data[rotations + i * rotation_bytes..];
        let rotation = if version >= 3 {
            // Smallest three: the index of the largest component in the top two
            // bits, then three 10-bit values (9 bits of magnitude and a sign).
            let mut packed = u32::from_le_bytes([r[0], r[1], r[2], r[3]]);
            let largest = (packed >> 30) as usize;
            let mut q = [0f32; 4];
            let mut sum = 0.0;
            for c in (0..4).rev() {
                if c == largest {
                    continue;
                }
                let magnitude = packed & 0x1ff;
                let negative = (packed >> 9) & 1 == 1;
                packed >>= 10;
                let v = std::f32::consts::FRAC_1_SQRT_2 * magnitude as f32 / 511.0;
                q[c] = if negative { -v } else { v };
                sum += q[c] * q[c];
            }
            q[largest] = (1.0 - sum).max(0.0).sqrt();
            normalize_quat(q)
        } else {
            let xyz = [0, 1, 2].map(|a| r[a] as f32 / 127.5 - 1.0);
            let w = (1.0 - xyz.iter().map(|v| v * v).sum::<f32>()).max(0.0).sqrt();
            normalize_quat([xyz[0], xyz[1], xyz[2], w])
        };
        let c = &data[colors + i * 3..];
        let s = &data[scales + i * 3..];
        cloud.splats.push(Splat {
            position,
            scale: [0, 1, 2].map(|a| (s[a] as f32 / 16.0 - 10.0).exp()),
            rotation,
            color: [0, 1, 2].map(|a| 0.5 + SH_C0 * ((c[a] as f32 / 255.0 - 0.5) / SPZ_COLOR_SCALE)),
            opacity: data[alphas + i] as f32 / 255.0,
        });
        // SPZ stores SH coefficient-major with the channel inner, like us.
        let h = &data[sh + i * coefficients * 3..sh + (i + 1) * coefficients * 3];
        cloud.sh.extend(h.iter().map(|&b| (b as f32 - 128.0) / 128.0));
    }
    Ok(cloud)
}

// ---------------------------------------------------------------------------
// `.oxsplat`.

/// The 32-byte record of a splat in the storage buffer (`Splat` in
/// `splat.wesl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuSplat {
    pub position: [f32; 3],
    /// Quaternion, smallest three: the index of the largest component in the
    /// top two bits, the others as 10-bit unorm of [−1/√2, 1/√2] (x, y, z, w
    /// order with the largest skipped).
    pub rotation: u32,
    /// `f16` r, g | b, opacity.
    pub color: [u32; 2],
    /// `f16` scale x, y | z, 0.
    pub scale: [u32; 2],
}

fn pack_f16(a: f32, b: f32) -> u32 {
    f16::from_f32(a).to_bits() as u32 | (f16::from_f32(b).to_bits() as u32) << 16
}

fn unpack_f16(v: u32) -> (f32, f32) {
    (f16::from_bits(v as u16).to_f32(), f16::from_bits((v >> 16) as u16).to_f32())
}

/// Packs a unit quaternion (x, y, z, w) as smallest three.
pub fn pack_rotation(q: [f32; 4]) -> u32 {
    let q = normalize_quat(q);
    let largest = (0..4).max_by(|&a, &b| q[a].abs().total_cmp(&q[b].abs())).unwrap_or(3);
    // q and −q are the same rotation: the largest component goes positive.
    let sign = if q[largest] < 0.0 { -1.0 } else { 1.0 };
    let mut packed = largest as u32;
    for (c, &v) in q.iter().enumerate() {
        if c == largest {
            continue;
        }
        let unit = (v * sign * std::f32::consts::SQRT_2 * 0.5 + 0.5).clamp(0.0, 1.0);
        packed = packed << 10 | (unit * 1023.0).round() as u32;
    }
    packed
}

/// The inverse of [`pack_rotation`] (the shader does the same).
pub fn unpack_rotation(packed: u32) -> [f32; 4] {
    let largest = (packed >> 30) as usize;
    let mut q = [0f32; 4];
    let mut shift = 20;
    let mut sum = 0.0;
    for (c, slot) in q.iter_mut().enumerate() {
        if c == largest {
            continue;
        }
        let unit = ((packed >> shift) & 1023) as f32 / 1023.0;
        shift -= 10;
        *slot = (unit * 2.0 - 1.0) * std::f32::consts::FRAC_1_SQRT_2;
        sum += *slot * *slot;
    }
    q[largest] = (1.0 - sum).max(0.0).sqrt();
    q
}

impl GpuSplat {
    pub fn encode(s: &Splat) -> Self {
        Self {
            position: s.position,
            rotation: pack_rotation(s.rotation),
            color: [pack_f16(s.color[0], s.color[1]), pack_f16(s.color[2], s.opacity.clamp(0.0, 1.0))],
            // f16 tops at 65504 m; below 6e-8 it rounds to zero (an invisible splat).
            scale: [pack_f16(s.scale[0].min(60000.0), s.scale[1].min(60000.0)), pack_f16(s.scale[2].min(60000.0), 0.0)],
        }
    }

    pub fn decode(&self) -> Splat {
        let (r, g) = unpack_f16(self.color[0]);
        let (b, opacity) = unpack_f16(self.color[1]);
        let (sx, sy) = unpack_f16(self.scale[0]);
        let (sz, _) = unpack_f16(self.scale[1]);
        Splat { position: self.position, scale: [sx, sy, sz], rotation: unpack_rotation(self.rotation), color: [r, g, b], opacity }
    }
}

/// The header of an `.oxsplat`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OxSplatHeader {
    pub count: u32,
    pub sh_degree: u32,
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// See [`SplatCloud::core_bounds`].
    pub core_min: [f32; 3],
    pub core_max: [f32; 3],
}

impl OxSplatHeader {
    /// Byte range of the [`GpuSplat`] records.
    pub fn splats_range(&self) -> std::ops::Range<usize> {
        HEADER_BYTES..HEADER_BYTES + self.count as usize * SPLAT_BYTES
    }

    /// Byte range of the SH words.
    pub fn sh_range(&self) -> std::ops::Range<usize> {
        let start = self.splats_range().end;
        start..start + self.count as usize * sh_words(self.sh_degree) * 4
    }
}

/// Encodes a cloud as `.oxsplat`.
pub fn write_oxsplat(cloud: &SplatCloud) -> Vec<u8> {
    let (min, max) = cloud.bounds();
    let (core_min, core_max) = cloud.core_bounds();
    let degree = cloud.sh_degree.min(3);
    let words = sh_words(degree);
    let mut out = Vec::with_capacity(HEADER_BYTES + cloud.len() * (SPLAT_BYTES + words * 4));
    out.extend_from_slice(MAGIC);
    for v in [FORMAT_VERSION, cloud.len() as u32, degree, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in min.iter().chain(&max).chain(&core_min).chain(&core_max) {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.resize(HEADER_BYTES, 0);
    for s in &cloud.splats {
        out.extend_from_slice(bytemuck::bytes_of(&GpuSplat::encode(s)));
    }
    let values = sh_coefficients(degree) * 3;
    if values > 0 {
        for chunk in cloud.sh.chunks_exact(values) {
            let mut halves: Vec<f32> = chunk.to_vec();
            halves.resize(words * 2, 0.0);
            for pair in halves.chunks_exact(2) {
                out.extend_from_slice(&pack_f16(pair[0], pair[1]).to_le_bytes());
            }
        }
    }
    out
}

/// Reads and checks the header of an `.oxsplat`.
pub fn read_oxsplat_header(bytes: &[u8]) -> Result<OxSplatHeader, SplatError> {
    if bytes.len() < HEADER_BYTES || &bytes[..8] != MAGIC {
        return Err(format("not an .oxsplat file"));
    }
    let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().expect("4 bytes"));
    let f32_at = |o: usize| f32::from_le_bytes(bytes[o..o + 4].try_into().expect("4 bytes"));
    let version = u32_at(8);
    if version != FORMAT_VERSION {
        return Err(format(format!(".oxsplat version {version}, expected {FORMAT_VERSION}: import again")));
    }
    let header = OxSplatHeader {
        count: u32_at(12),
        sh_degree: u32_at(16).min(3),
        min: [f32_at(24), f32_at(28), f32_at(32)],
        max: [f32_at(36), f32_at(40), f32_at(44)],
        core_min: [f32_at(48), f32_at(52), f32_at(56)],
        core_max: [f32_at(60), f32_at(64), f32_at(68)],
    };
    if header.count as usize > MAX_SPLATS {
        return Err(SplatError::TooMany(header.count as usize));
    }
    if bytes.len() < header.sh_range().end {
        return Err(SplatError::Truncated);
    }
    Ok(header)
}

/// Decodes a whole `.oxsplat` (tests, CLI).
pub fn read_oxsplat(bytes: &[u8]) -> Result<SplatCloud, SplatError> {
    let header = read_oxsplat_header(bytes)?;
    let records: &[GpuSplat] = bytemuck::try_cast_slice(&bytes[header.splats_range()]).map_err(|_| format("misaligned records"))?;
    let splats = records.iter().map(GpuSplat::decode).collect();
    let values = sh_coefficients(header.sh_degree) * 3;
    let words = sh_words(header.sh_degree);
    let mut sh = Vec::with_capacity(header.count as usize * values);
    for record in bytes[header.sh_range()].chunks_exact(words * 4.max(1)).take(header.count as usize) {
        let mut row = Vec::with_capacity(words * 2);
        for w in record.chunks_exact(4) {
            let (a, b) = unpack_f16(u32::from_le_bytes(w.try_into().expect("4 bytes")));
            row.push(a);
            row.push(b);
        }
        sh.extend_from_slice(&row[..values]);
    }
    Ok(SplatCloud { splats, sh_degree: header.sh_degree, sh })
}

/// Import options of a splat (the `splat` entry of the asset registry line).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConvertOptions {
    pub axes: SourceAxes,
    /// Bands of spherical harmonics kept (0–3).
    pub max_sh_degree: u32,
}

/// Source bytes to `.oxsplat`: decode, axes, SH bands, Morton order.
pub fn convert(extension: &str, bytes: &[u8], options: ConvertOptions) -> Result<(Vec<u8>, SplatCloud), SplatError> {
    let mut cloud = read_source(extension, bytes)?;
    cloud.to_engine(options.axes);
    cloud.limit_sh_degree(options.max_sh_degree);
    // Splats that would never show (NaN, zero opacity) are dropped.
    let keep: Vec<bool> = cloud
        .splats
        .iter()
        .map(|s| s.position.iter().chain(&s.scale).all(|v| v.is_finite()) && s.opacity > 1.0 / 255.0)
        .collect();
    if keep.iter().any(|k| !k) {
        let values = sh_coefficients(cloud.sh_degree) * 3;
        let mut splats = Vec::with_capacity(cloud.len());
        let mut sh = Vec::with_capacity(cloud.sh.len());
        for (i, s) in cloud.splats.iter().enumerate() {
            if keep[i] {
                splats.push(s.clone());
                sh.extend_from_slice(&cloud.sh[i * values..(i + 1) * values]);
            }
        }
        cloud.splats = splats;
        cloud.sh = sh;
    }
    cloud.sort_morton();
    Ok((write_oxsplat(&cloud), cloud))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: usize, degree: u32) -> SplatCloud {
        let values = sh_coefficients(degree) * 3;
        let splats = (0..n)
            .map(|i| {
                let t = i as f32;
                Splat {
                    position: [t * 0.5 - 3.0, (t * 0.7).sin(), t * -0.25],
                    scale: [0.01 + t * 0.001, 0.02, 0.05],
                    rotation: normalize_quat([0.1 * t, -0.3, 0.2, 0.9]),
                    color: [0.2, 0.5 + 0.01 * t, 0.9],
                    opacity: 0.05 + 0.9 * t / n as f32,
                }
            })
            .collect();
        let sh = (0..n * values).map(|i| ((i % 17) as f32 - 8.0) / 16.0).collect();
        SplatCloud { splats, sh_degree: degree, sh }
    }

    fn close(a: f32, b: f32, tolerance: f32) -> bool {
        (a - b).abs() <= tolerance * b.abs().max(1.0)
    }

    fn same_rotation(a: [f32; 4], b: [f32; 4]) -> bool {
        let dot: f32 = (0..4).map(|i| a[i] * b[i]).sum();
        dot.abs() > 0.999
    }

    fn write_ply(cloud: &SplatCloud) -> Vec<u8> {
        let coefficients = sh_coefficients(cloud.sh_degree);
        let mut header = String::from("ply\nformat binary_little_endian 1.0\ncomment test\n");
        header += &format!("element vertex {}\n", cloud.len());
        for name in ["x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2"] {
            header += &format!("property float {name}\n");
        }
        for i in 0..coefficients * 3 {
            header += &format!("property float f_rest_{i}\n");
        }
        for name in ["opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3"] {
            header += &format!("property float {name}\n");
        }
        header += "end_header\n";
        let mut out = header.into_bytes();
        for (i, s) in cloud.splats.iter().enumerate() {
            let mut v = vec![s.position[0], s.position[1], s.position[2], 0.0, 0.0, 0.0];
            v.extend(s.color.iter().map(|c| (c - 0.5) / SH_C0));
            for channel in 0..3 {
                for c in 0..coefficients {
                    v.push(cloud.sh[i * coefficients * 3 + c * 3 + channel]);
                }
            }
            v.push((s.opacity / (1.0 - s.opacity)).ln());
            v.extend(s.scale.iter().map(|x| x.ln()));
            v.extend([s.rotation[3], s.rotation[0], s.rotation[1], s.rotation[2]]);
            for x in v {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn ply_reads_back() {
        let cloud = sample(20, 3);
        let read = read_ply(&write_ply(&cloud)).expect("valid ply");
        assert_eq!(read.sh_degree, 3);
        assert_eq!(read.len(), 20);
        for (a, b) in read.splats.iter().zip(&cloud.splats) {
            assert!((0..3).all(|i| close(a.position[i], b.position[i], 1e-5)));
            assert!((0..3).all(|i| close(a.scale[i], b.scale[i], 1e-4)));
            assert!((0..3).all(|i| close(a.color[i], b.color[i], 1e-4)));
            assert!(close(a.opacity, b.opacity, 1e-4));
            assert!(same_rotation(a.rotation, b.rotation));
        }
        assert!(read.sh.iter().zip(&cloud.sh).all(|(a, b)| close(*a, *b, 1e-6)));
    }

    #[test]
    fn ascii_ply_and_point_clouds() {
        let text = "ply\nformat ascii 1.0\nelement vertex 2\nproperty float x\nproperty float y\nproperty float z\n\
                    property float scale_0\nproperty float scale_1\nproperty float scale_2\nproperty uchar red\n\
                    property uchar green\nproperty uchar blue\nend_header\n1 2 3 0 0 0 255 0 0\n4 5 6 -1 -1 -1 0 255 0\n";
        let cloud = read_ply(text.as_bytes()).expect("ascii ply");
        assert_eq!(cloud.len(), 2);
        assert_eq!(cloud.splats[1].position, [4.0, 5.0, 6.0]);
        assert_eq!(cloud.splats[0].color, [1.0, 0.0, 0.0]);
        assert!(close(cloud.splats[1].scale[0], (-1f32).exp(), 1e-6));

        let points = "ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nend_header\n1 2 3\n";
        assert!(matches!(read_ply(points.as_bytes()), Err(SplatError::Format(_))));
        assert!(matches!(read_ply(b"not a ply"), Err(SplatError::Format(_))));
    }

    /// An SPZ written as the reference implementation does.
    fn write_spz(cloud: &SplatCloud, version: u32, fractional_bits: u8) -> Vec<u8> {
        let n = cloud.len();
        let coefficients = sh_coefficients(cloud.sh_degree);
        let mut d = Vec::new();
        d.extend_from_slice(&SPZ_MAGIC.to_le_bytes());
        d.extend_from_slice(&version.to_le_bytes());
        d.extend_from_slice(&(n as u32).to_le_bytes());
        d.extend_from_slice(&[cloud.sh_degree as u8, fractional_bits, 0, 0]);
        let to_u8 = |x: f32| x.round().clamp(0.0, 255.0) as u8;
        for s in &cloud.splats {
            for p in s.position {
                let v = (p * (1 << fractional_bits) as f32).round() as i32;
                d.extend_from_slice(&v.to_le_bytes()[..3]);
            }
        }
        d.extend(cloud.splats.iter().map(|s| to_u8(s.opacity * 255.0)));
        for s in &cloud.splats {
            d.extend(s.color.iter().map(|c| to_u8((c - 0.5) / SH_C0 * SPZ_COLOR_SCALE * 255.0 + 127.5)));
        }
        for s in &cloud.splats {
            d.extend(s.scale.iter().map(|x| to_u8((x.ln() + 10.0) * 16.0)));
        }
        for s in &cloud.splats {
            let q = normalize_quat(s.rotation);
            if version >= 3 {
                let largest = (0..4).max_by(|&a, &b| q[a].abs().total_cmp(&q[b].abs())).expect("4");
                let negate = q[largest] < 0.0;
                let mut comp = largest as u32;
                for (c, &v) in q.iter().enumerate() {
                    if c == largest {
                        continue;
                    }
                    let v = if negate { -v } else { v };
                    let negbit = (v < 0.0) as u32;
                    let mag = ((v.abs() / std::f32::consts::FRAC_1_SQRT_2) * 511.0 + 0.5).min(511.0) as u32;
                    comp = comp << 10 | negbit << 9 | mag;
                }
                d.extend_from_slice(&comp.to_le_bytes());
            } else {
                let q = if q[3] < 0.0 { q.map(|v| -v) } else { q };
                d.extend(q[..3].iter().map(|v| to_u8(v * 127.5 + 127.5)));
            }
        }
        for i in 0..n {
            for v in &cloud.sh[i * coefficients * 3..(i + 1) * coefficients * 3] {
                d.push(to_u8(v * 128.0 + 128.0));
            }
        }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &d).expect("in memory");
        gz.finish().expect("in memory")
    }

    #[test]
    fn spz_reads_back() {
        let cloud = sample(12, 1);
        for version in [2, 3] {
            let read = read_spz(&write_spz(&cloud, version, 12)).expect("valid spz");
            assert_eq!(read.len(), 12);
            assert_eq!(read.sh_degree, 1);
            for (a, b) in read.splats.iter().zip(&cloud.splats) {
                assert!((0..3).all(|i| (a.position[i] - b.position[i]).abs() < 1.0 / 4096.0));
                assert!((0..3).all(|i| close(a.scale[i], b.scale[i], 0.04)), "{:?} {:?}", a.scale, b.scale);
                assert!((0..3).all(|i| (a.color[i] - b.color[i]).abs() < 0.02), "{:?} {:?}", a.color, b.color);
                assert!((a.opacity - b.opacity).abs() < 0.005);
                assert!(same_rotation(a.rotation, b.rotation), "v{version} {:?} {:?}", a.rotation, b.rotation);
            }
            assert!(read.sh.iter().zip(&cloud.sh).all(|(a, b)| (a - b).abs() <= 1.0 / 128.0));
        }
        assert!(read_spz(b"not gzip").is_err());
    }

    #[test]
    fn rotation_packing() {
        for q in [[0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0, -1.0], [1.0, 0.0, 0.0, 0.0], [0.5, -0.5, 0.5, 0.5], [0.1, 0.7, -0.2, 0.3]] {
            let q = normalize_quat(q);
            assert!(same_rotation(unpack_rotation(pack_rotation(q)), q), "{q:?}");
        }
    }

    #[test]
    fn oxsplat_round_trip() {
        let mut cloud = sample(50, 2);
        cloud.sort_morton();
        let bytes = write_oxsplat(&cloud);
        let header = read_oxsplat_header(&bytes).expect("header");
        assert_eq!((header.count, header.sh_degree), (50, 2));
        assert_eq!(bytes.len(), header.sh_range().end);
        let read = read_oxsplat(&bytes).expect("oxsplat");
        for (a, b) in read.splats.iter().zip(&cloud.splats) {
            assert_eq!(a.position, b.position);
            assert!((0..3).all(|i| close(a.scale[i], b.scale[i], 1e-3)));
            assert!(same_rotation(a.rotation, b.rotation));
            assert!(close(a.opacity, b.opacity, 1e-3));
        }
        assert!(read.sh.iter().zip(&cloud.sh).all(|(a, b)| (a - b).abs() < 1e-3));


        let mut limited = cloud.clone();
        limited.limit_sh_degree(1);
        assert_eq!(limited.sh.len(), 50 * 9);
        assert_eq!(limited.sh[9..18], cloud.sh[24..33]);
        assert!(read_oxsplat_header(b"OXSPLAT\0").is_err());
    }

    /// Covariance of a splat: `R S² Rᵀ`.
    fn covariance(s: &Splat) -> Mat3 {
        let r = Mat3::from_quat(Quat::from_array(s.rotation));
        let scale = Vec3::from(s.scale);
        r * Mat3::from_diagonal(scale * scale) * r.transpose()
    }

    fn sh_value(sh: &[f32], d: Vec3) -> f32 {
        sh_basis(d).iter().zip(sh.chunks_exact(3)).map(|(b, c)| b * c[0]).sum()
    }

    #[test]
    fn sources_end_in_the_engine_axes() {
        // What is up, in front (towards who looks at the capture) and on the
        // left of that person, in the two conventions.
        let cases = [(SourceAxes::YUp, Vec3::Y, Vec3::Z, Vec3::X), (SourceAxes::YDown, Vec3::NEG_Y, Vec3::NEG_Z, Vec3::X)];
        for (source, up, front, right_of_picture) in cases {
            let m = engine_from(source);
            assert_eq!(m * up, oxide_axes::UP, "{source:?}");
            assert_eq!(m * front, oxide_axes::FORWARD, "{source:?}");
            // Who looks at the front sees the engine's left on the right.
            assert_eq!(m * right_of_picture, oxide_axes::LEFT, "{source:?}");

            let cloud = sample(12, 3);
            let mut engine = cloud.clone();
            engine.to_engine(source);
            for (i, (old, new)) in cloud.splats.iter().zip(&engine.splats).enumerate() {
                assert!((m * Vec3::from(old.position)).abs_diff_eq(Vec3::from(new.position), 1e-5));
                let expected = m * covariance(old) * m.transpose();
                assert!(expected.abs_diff_eq(covariance(new), 1e-6), "{source:?} {i}: {expected} {}", covariance(new));
                let (a, b) = (&cloud.sh[i * 45..][..45], &engine.sh[i * 45..][..45]);
                for d in [Vec3::new(0.3, 0.8, -0.5), Vec3::new(-0.9, 0.1, 0.4), Vec3::new(0.2, -0.6, 0.7)].map(Vec3::normalize) {
                    let (old, new) = (sh_value(a, d), sh_value(b, m * d));
                    assert!((old - new).abs() < 1e-3, "{source:?} {i}: {old} {new}");
                }
            }
        }
    }

    #[test]
    fn convert_drops_invisible_splats() {
        let mut cloud = sample(10, 0);
        cloud.splats[4].opacity = 0.001;
        let ply = write_ply(&cloud);
        let (bytes, converted) = convert("ply", &ply, ConvertOptions { axes: SourceAxes::YDown, max_sh_degree: 3 }).expect("convert");
        assert_eq!(converted.len(), 9);
        assert_eq!(read_oxsplat_header(&bytes).expect("header").count, 9);
        // Z up, against the source's Y: the bounds follow.
        let (min, max) = converted.bounds();
        let (smin, smax) = cloud.bounds();
        assert!(close(min[2], -smax[1], 1e-5) && close(max[2], -smin[1], 1e-5));
    }
}
