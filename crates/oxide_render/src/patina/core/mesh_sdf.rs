//! Bake of the mesh distance fields (ch. 05 §3.1 of the specification).
//!
//! Format: volume of sparse bricks, 8×8×8 8-bit samples per brick of which
//! 7×7×7 unique (the border shared with the neighbouring brick allows the
//! hardware trilinear filter inside the atlas). Narrow band of 4 voxels: bricks that
//! would contain only the maximum distance are not stored, and a missing brick
//! means "far" (`+band`).
//!
//! How far, the wide field says ([`MeshSdf::wide`]): a byte every half brick, up to eight bands. It
//! is for who looks at the mesh from voxels wider than its band.
//!
//! Differences from the specification, noted in `docs/patina.md`:
//! - a single level (the most detailed, the only one the specification traces);
//!   the coarse mips for streaming will arrive with Facet;
//! - sign from the normal of the closest triangle (pseudo-normal on the
//!   edges) instead of from the count of rays on the back faces.

use super::bvh::{Aabb, TriangleBvh, Vec3, add, dot, length_sq, scale, sub};
use rayon::prelude::*;

/// Samples per side of a brick in the atlas.
pub const BRICK_SIZE: u32 = 8;
/// Unique samples per side (the last one coincides with the first of the next brick).
pub const BRICK_UNIQUE: u32 = 7;
/// Width of the narrow band, in voxels.
pub const BAND_VOXELS: f32 = 4.0;
/// Indirection index for a brick that is not stored.
pub const NO_BRICK: u32 = u32::MAX;
/// Samples of the wide field along a brick. With one, a pole half a metre from the point was said
/// to be 20 cm farther than it is; with two, seven.
pub const WIDE_PER_BRICK: u32 = 2;
/// Steps of the wide field in a voxel: a byte goes from the band behind the surface to 32 voxels.
pub const WIDE_STEPS: f32 = 7.0;
/// Format version: it changes the disk cache key.
pub const FORMAT_VERSION: u32 = 4;

#[derive(Clone, Copy, Debug)]
pub struct MeshSdfSettings {
    /// Desired density (`r.DistanceFields.MaxPerMeshResolution` and per-mesh scale,
    /// here in voxels per metre).
    pub voxels_per_meter: f32,
    /// Maximum voxels per axis.
    pub max_voxels_per_axis: u32,
    /// Minimum voxels per axis, even for tiny meshes.
    pub min_voxels_per_axis: u32,
}

impl Default for MeshSdfSettings {
    fn default() -> Self {
        // 10 voxels per metre (10 cm), at most 128 per axis like the specification
        // limit per mesh (`MaxPerMeshResolution`).
        Self { voxels_per_meter: 10.0, max_voxels_per_axis: 128, min_voxels_per_axis: 8 }
    }
}

/// The distance field of a mesh, in the local space of the mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshSdf {
    /// Minimum corner of the volume (sample 0,0,0).
    pub volume_min: Vec3,
    /// Maximum corner of the box of the mesh. (The minimum is `volume_min` and the band; on
    /// this side the volume ends at a whole brick, farther away.)
    pub surface_max: Vec3,
    /// Side of a voxel, in mesh units.
    pub voxel_size: f32,
    /// Bricks per axis.
    pub bricks: [u32; 3],
    /// Per brick (x fastest): index into the `brick_data` block, or [`NO_BRICK`].
    pub indirection: Vec<u32>,
    /// `BRICK_SIZE³` bytes per stored brick, x fastest, then y, then z.
    pub brick_data: Vec<u8>,
    /// The distance once every half brick, beyond the band too: `WIDE_PER_BRICK` samples a brick
    /// along each axis and one more, x fastest. Rounded towards the surface.
    pub wide: Vec<u8>,
    /// Fraction of triangles that have back faces visible from outside: for
    /// now 0 (the specification uses it for "mostly two-sided" meshes).
    pub two_sided_fraction: f32,
}

impl MeshSdf {
    /// Maximum represented distance (± `band`).
    pub fn band(&self) -> f32 {
        BAND_VOXELS * self.voxel_size
    }

    pub fn volume_max(&self) -> Vec3 {
        let size = scale(
            [self.bricks[0] as f32, self.bricks[1] as f32, self.bricks[2] as f32],
            BRICK_UNIQUE as f32 * self.voxel_size,
        );
        add(self.volume_min, size)
    }

    pub fn brick_count(&self) -> usize {
        self.brick_data.len() / (BRICK_SIZE * BRICK_SIZE * BRICK_SIZE) as usize
    }

    /// Encoding of a distance: `saturate(d / (2 band) + 0.5)` on 8 bits.
    pub fn encode(distance: f32, band: f32) -> u8 {
        ((distance / (2.0 * band) + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8
    }

    pub fn decode(encoded: u8, band: f32) -> f32 {
        (encoded as f32 / 255.0 - 0.5) * 2.0 * band
    }

    /// Samples of the wide field along each axis, with this many bricks.
    pub fn wide_samples(bricks: [u32; 3]) -> [u32; 3] {
        bricks.map(|bricks| bricks * WIDE_PER_BRICK + 1)
    }

    /// Words of four bytes that the wide field takes, with this many bricks.
    pub fn wide_words(bricks: [u32; 3]) -> u32 {
        Self::wide_samples(bricks).iter().product::<u32>().div_ceil(4)
    }

    /// Encoding of a distance of the wide field, in voxels.
    fn encode_wide(voxels: f32) -> u8 {
        ((voxels + BAND_VOXELS) * WIDE_STEPS).floor().clamp(0.0, 255.0) as u8
    }

    /// Samples the distance field with trilinear interpolation (like the GPU).
    pub fn sample(&self, p: Vec3) -> f32 {
        let band = self.band();
        let u = scale(sub(p, self.volume_min), 1.0 / self.voxel_size);
        let max = [
            (self.bricks[0] * BRICK_UNIQUE) as f32,
            (self.bricks[1] * BRICK_UNIQUE) as f32,
            (self.bricks[2] * BRICK_UNIQUE) as f32,
        ];
        if (0..3).any(|i| u[i] < 0.0 || u[i] > max[i]) {
            return band;
        }
        let brick = [
            ((u[0] / BRICK_UNIQUE as f32) as u32).min(self.bricks[0] - 1),
            ((u[1] / BRICK_UNIQUE as f32) as u32).min(self.bricks[1] - 1),
            ((u[2] / BRICK_UNIQUE as f32) as u32).min(self.bricks[2] - 1),
        ];
        let slot = self.indirection[self.brick_linear(brick)];
        if slot == NO_BRICK {
            return band;
        }
        let local = [
            u[0] - (brick[0] * BRICK_UNIQUE) as f32,
            u[1] - (brick[1] * BRICK_UNIQUE) as f32,
            u[2] - (brick[2] * BRICK_UNIQUE) as f32,
        ];
        let base = [local[0].floor().min(6.0), local[1].floor().min(6.0), local[2].floor().min(6.0)];
        let f = [local[0] - base[0], local[1] - base[1], local[2] - base[2]];
        let at = |x: u32, y: u32, z: u32| {
            let offset = slot as usize * 512 + (z * 64 + y * 8 + x) as usize;
            Self::decode(self.brick_data[offset], band)
        };
        let (x0, y0, z0) = (base[0] as u32, base[1] as u32, base[2] as u32);
        let mut value = 0.0;
        for (dz, wz) in [(0, 1.0 - f[2]), (1, f[2])] {
            for (dy, wy) in [(0, 1.0 - f[1]), (1, f[1])] {
                for (dx, wx) in [(0, 1.0 - f[0]), (1, f[0])] {
                    value += wx * wy * wz * at(x0 + dx, y0 + dy, z0 + dz);
                }
            }
        }
        value
    }

    /// The distance to the surface beyond the band too, and never less than that there: as
    /// `wide_distance` of the shaders has it, in the units of the mesh. Outside the volume it is the
    /// distance to the box of the surface, or what the nearest point of the volume says.
    #[cfg(test)]
    pub fn distance(&self, p: Vec3) -> f32 {
        let (band, low, high) = (self.band(), self.volume_min, self.volume_max());
        let inside = [0, 1, 2].map(|k| p[k].clamp(low[k], high[k]));
        let out = length_sq(sub(p, inside)).sqrt();
        let near = self.sample(inside);
        if out == 0.0 && near < 0.98 * band {
            return near;
        }
        let of_box = [0, 1, 2].map(|k| (low[k] + band - p[k]).max(p[k] - high[k] + band).max(0.0));
        let wide = self.sample_wide(inside).max(0.98 * band);
        (wide * wide + out * (out + 2.0 * band)).sqrt().max(length_sq(of_box).sqrt())
    }

    /// `sample_wide_sdf` of the shaders.
    #[cfg(test)]
    fn sample_wide(&self, p: Vec3) -> f32 {
        let samples = Self::wide_samples(self.bricks);
        let step = BRICK_UNIQUE as f32 / WIDE_PER_BRICK as f32 * self.voxel_size;
        let u = scale(sub(p, self.volume_min), 1.0 / step);
        let base = [0, 1, 2].map(|k| (u[k].max(0.0) as u32).min(samples[k] - 2));
        let f = [0, 1, 2].map(|k| (u[k] - base[k] as f32).clamp(0.0, 1.0));
        let corner = |corner: u32| {
            let o = [corner & 1, corner >> 1 & 1, corner >> 2];
            let at = [0, 1, 2].map(|k| base[k] + o[k]);
            let weight: f32 = (0..3).map(|k| if o[k] == 1 { f[k] } else { 1.0 - f[k] }).product();
            weight * self.wide[((at[2] * samples[1] + at[1]) * samples[0] + at[0]) as usize] as f32
        };
        ((0..8).map(corner).sum::<f32>() / WIDE_STEPS - BAND_VOXELS) * self.voxel_size
    }

    fn brick_linear(&self, b: [u32; 3]) -> usize {
        ((b[2] * self.bricks[1] + b[1]) * self.bricks[0] + b[0]) as usize
    }
}

/// Signed distance from a point to the mesh, limited to `limit`.
fn signed_distance(bvh: &TriangleBvh, p: Vec3, limit: f32, voxel: f32) -> f32 {
    let Some(nearest) = bvh.nearest(p, limit) else {
        return limit;
    };
    let distance = nearest.distance_sq.sqrt();
    let to_point = sub(p, nearest.point);
    // If the closest point is inside the face its normal is enough; on an
    // edge or a vertex the normals of the triangles that touch it are summed.
    let tolerance = (distance * 1e-3).max(1e-6);
    let normal = bvh.normal_sum_within(p, distance + tolerance);
    let side = dot(to_point, normal);
    let side = if side.abs() < 1e-12 { dot(to_point, bvh.face_normal(nearest.triangle)) } else { side };
    if side >= 0.0 {
        return distance;
    }
    // Behind the surface. Inside a solid the distance is negative; behind an
    // open sheet (Sponza: one primitive per material, and the meshes split into
    // chunks) there is nothing. With the sign of the closest face alone, all
    // the space behind the sheet became a ghost shell as thick as the band
    // (4 voxels): rays hit it where there is no geometry. The open sheet
    // instead becomes a slab one voxel thick, which rays see from both sides.
    if distance <= 0.5 * voxel || enclosed(bvh, p) {
        -distance
    } else {
        distance - voxel
    }
}

/// The point is inside a solid: almost all the rays that start from there
/// first hit the back of a face.
fn enclosed(bvh: &TriangleBvh, p: Vec3) -> bool {
    const RAYS: u32 = 12;
    const ESCAPES: u32 = 3;
    let mut escapes = 0;
    for i in 0..RAYS {
        // Fibonacci spiral: uniform directions on the sphere.
        let z = 1.0 - (2 * i + 1) as f32 / RAYS as f32;
        let r = (1.0 - z * z).sqrt();
        let phi = i as f32 * 2.399_963_2;
        let dir = [r * phi.cos(), r * phi.sin(), z];
        let back = bvh
            .ray_closest(p, dir, 0.0, f32::MAX, u32::MAX)
            .is_some_and(|hit| dot(dir, bvh.face_normal(hit.triangle)) > 0.0);
        if !back {
            escapes += 1;
            if escapes > ESCAPES {
                return false;
            }
        }
    }
    true
}

/// Computes the distance field of an indexed triangle mesh, its bricks in parallel.
pub fn bake(positions: &[Vec3], indices: &[u32], settings: &MeshSdfSettings) -> Option<MeshSdf> {
    bake_on(positions, indices, settings, true)
}

/// As [`bake`]. Without `parallel` it stays on the thread that calls it: for who bakes many
/// pieces in parallel already.
pub fn bake_on(positions: &[Vec3], indices: &[u32], settings: &MeshSdfSettings, parallel: bool) -> Option<MeshSdf> {
    let bvh = TriangleBvh::new(positions, indices);
    if bvh.triangle_count() == 0 {
        return None;
    }
    let bounds = bvh.bounds();
    let extent = bounds.extent();
    let largest = extent[0].max(extent[1]).max(extent[2]).max(1e-4);
    let pad = 2.0 * BAND_VOXELS;
    // Desired density, then the limits per axis (counting the band border).
    let mut voxel = 1.0 / settings.voxels_per_meter.max(1e-3);
    voxel = voxel.max(largest / (settings.max_voxels_per_axis as f32 - pad).max(1.0));
    voxel = voxel.min(largest / settings.min_voxels_per_axis.max(1) as f32);
    let band = BAND_VOXELS * voxel;
    let volume_min = sub(bounds.min, [band; 3]);
    let bricks = [0, 1, 2].map(|i| {
        let voxels = ((extent[i] + 2.0 * band) / voxel).ceil() as u32;
        voxels.div_ceil(BRICK_UNIQUE).max(1)
    });
    let brick_world = BRICK_UNIQUE as f32 * voxel;
    let total = (bricks[0] * bricks[1] * bricks[2]) as usize;

    // Each brick is computed on its own, in parallel. A brick farther from the
    // surface than the brick radius plus the band is all "far".
    let half_diagonal = 0.5 * brick_world * 3f32.sqrt();
    let results: Vec<Option<Vec<u8>>> = (0..total)
        .into_par_iter()
        .with_min_len(if parallel { 1 } else { total.max(1) })
        .map(|linear| {
            let b = [
                (linear as u32) % bricks[0],
                (linear as u32 / bricks[0]) % bricks[1],
                linear as u32 / (bricks[0] * bricks[1]),
            ];
            let origin = add(volume_min, scale([b[0] as f32, b[1] as f32, b[2] as f32], brick_world));
            let center = add(origin, [0.5 * brick_world; 3]);
            let reach = half_diagonal + band;
            bvh.nearest(center, reach)?;
            let mut data = vec![0u8; 512];
            let mut any_in_band = false;
            for z in 0..BRICK_SIZE {
                for y in 0..BRICK_SIZE {
                    for x in 0..BRICK_SIZE {
                        let p = add(origin, scale([x as f32, y as f32, z as f32], voxel));
                        let d = signed_distance(&bvh, p, band * 1.01, voxel);
                        let encoded = MeshSdf::encode(d, band);
                        any_in_band |= encoded < 255;
                        data[(z * 64 + y * 8 + x) as usize] = encoded;
                    }
                }
            }
            any_in_band.then_some(data)
        })
        .collect();

    let mut indirection = vec![NO_BRICK; total];
    let mut brick_data = Vec::new();
    for (linear, data) in results.into_iter().enumerate() {
        if let Some(data) = data {
            indirection[linear] = (brick_data.len() / 512) as u32;
            brick_data.extend_from_slice(&data);
        }
    }
    let samples = MeshSdf::wide_samples(bricks);
    let step = brick_world / WIDE_PER_BRICK as f32;
    let most = (255.0 / WIDE_STEPS - BAND_VOXELS) * voxel;
    let wide = (0..samples.iter().product::<u32>())
        .into_par_iter()
        .with_min_len(if parallel { 64 } else { samples.iter().product::<u32>() as usize })
        .map(|linear| {
            let at = [linear % samples[0], linear / samples[0] % samples[1], linear / (samples[0] * samples[1])];
            let p = add(volume_min, scale(at.map(|x| x as f32), step));
            MeshSdf::encode_wide(signed_distance(&bvh, p, most * 1.01, voxel) / voxel)
        })
        .collect();
    Some(MeshSdf { volume_min, surface_max: bounds.max, voxel_size: voxel, bricks, indirection, brick_data, wide, two_sided_fraction: 0.0 })
}

/// Box of the volume (with the band), in mesh space.
pub fn volume_bounds(sdf: &MeshSdf) -> Aabb {
    Aabb { min: sdf.volume_min, max: sdf.volume_max() }
}

// ---- Serialization for the disk cache ------------------------------------------

const MAGIC: &[u8; 4] = b"PSDF";

impl MeshSdf {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.indirection.len() * 4 + self.brick_data.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        for v in self.volume_min.into_iter().chain(self.surface_max) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.voxel_size.to_le_bytes());
        for b in self.bricks {
            out.extend_from_slice(&b.to_le_bytes());
        }
        out.extend_from_slice(&self.two_sided_fraction.to_le_bytes());
        out.extend_from_slice(&(self.brick_data.len() as u64).to_le_bytes());
        for i in &self.indirection {
            out.extend_from_slice(&i.to_le_bytes());
        }
        out.extend_from_slice(&self.brick_data);
        // As many as the bricks say.
        out.extend_from_slice(&self.wide);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut cursor = bytes;
        let mut take = |n: usize| -> Option<&[u8]> {
            if cursor.len() < n {
                return None;
            }
            let (head, tail) = cursor.split_at(n);
            cursor = tail;
            Some(head)
        };
        if take(4)? != MAGIC {
            return None;
        }
        let u32_at = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        let f32_at = |b: &[u8]| f32::from_le_bytes(b.try_into().unwrap());
        if u32_at(take(4)?) != FORMAT_VERSION {
            return None;
        }
        let volume_min = [f32_at(take(4)?), f32_at(take(4)?), f32_at(take(4)?)];
        let surface_max = [f32_at(take(4)?), f32_at(take(4)?), f32_at(take(4)?)];
        let voxel_size = f32_at(take(4)?);
        let bricks = [u32_at(take(4)?), u32_at(take(4)?), u32_at(take(4)?)];
        let two_sided_fraction = f32_at(take(4)?);
        let data_len = u64::from_le_bytes(take(8)?.try_into().unwrap()) as usize;
        let count = (bricks[0] as usize).checked_mul(bricks[1] as usize)?.checked_mul(bricks[2] as usize)?;
        let indirection = take(count.checked_mul(4)?)?.chunks_exact(4).map(u32_at).collect();
        let brick_data = take(data_len)?.to_vec();
        let wide = take(Self::wide_samples(bricks).iter().map(|&count| count as usize).product())?.to_vec();
        Some(MeshSdf { volume_min, surface_max, voxel_size, bricks, indirection, brick_data, wide, two_sided_fraction })
    }
}

/// Stable key of the contents of a mesh, for the bake cache.
pub fn content_key(positions: &[Vec3], indices: &[u32], settings: &MeshSdfSettings) -> u64 {
    // 64-bit FNV-1a: stable across compiler versions, unlike `DefaultHasher`.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(&FORMAT_VERSION.to_le_bytes());
    feed(&settings.voxels_per_meter.to_le_bytes());
    feed(&settings.max_voxels_per_axis.to_le_bytes());
    feed(&settings.min_voxels_per_axis.to_le_bytes());
    for p in positions {
        for v in p {
            feed(&v.to_le_bytes());
        }
    }
    for i in indices {
        feed(&i.to_le_bytes());
    }
    hash
}

#[allow(dead_code)]
fn _assert_send_sync() {
    fn check<T: Send + Sync>() {}
    check::<MeshSdf>();
    let _ = length_sq;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cube of side 1 centred on the origin, faces towards the outside.
    fn cube() -> (Vec<Vec3>, Vec<u32>) {
        let p = vec![
            [-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [-0.5, 0.5, -0.5],
            [-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5],
        ];
        let i = vec![
            0, 2, 1, 0, 3, 2, // -z
            4, 5, 6, 4, 6, 7, // +z
            0, 1, 5, 0, 5, 4, // -y
            3, 6, 2, 3, 7, 6, // +y
            0, 4, 7, 0, 7, 3, // -x
            1, 2, 6, 1, 6, 5, // +x
        ];
        (p, i)
    }

    fn box_sdf(p: Vec3) -> f32 {
        let q = [p[0].abs() - 0.5, p[1].abs() - 0.5, p[2].abs() - 0.5];
        let outside = length_sq([q[0].max(0.0), q[1].max(0.0), q[2].max(0.0)]).sqrt();
        outside + q[0].max(q[1]).max(q[2]).min(0.0)
    }

    #[test]
    fn cube_distance_field_matches_analytic_within_band() {
        let (p, i) = cube();
        let sdf = bake(&p, &i, &MeshSdfSettings { voxels_per_meter: 32.0, ..Default::default() }).unwrap();
        let band = sdf.band();
        let tolerance = sdf.voxel_size * 0.6;
        for k in 0..400 {
            let q = [
                (k as f32 * 0.618).fract() * 1.4 - 0.7,
                (k as f32 * 0.414).fract() * 1.4 - 0.7,
                (k as f32 * 0.732).fract() * 1.4 - 0.7,
            ];
            let exact = box_sdf(q);
            if exact.abs() > band * 0.8 {
                continue;
            }
            let got = sdf.sample(q);
            assert!((got - exact).abs() < tolerance, "p {q:?}: {got} vs {exact}");
        }
        // Far from the surface (inside or outside) the band is read: no brick.
        assert!(sdf.brick_count() < sdf.indirection.len());
    }

    /// Beyond the band the distance is that of the surface: inside the volume never more than half a
    /// voxel nearer, and nowhere a voxel farther.
    #[test]
    fn the_wide_field_says_how_far_the_surface_is() {
        let (p, i) = cube();
        let p: Vec<Vec3> = p.into_iter().map(|[x, y, z]| [x, y, 4.0 * z]).collect();
        let sdf = bake(&p, &i, &MeshSdfSettings::default()).unwrap();
        assert_eq!(sdf.wide.len().div_ceil(4) as u32, MeshSdf::wide_words(sdf.bricks));
        let exact = |p: Vec3| {
            let q = [p[0].abs() - 0.5, p[1].abs() - 0.5, p[2].abs() - 2.0];
            length_sq(q.map(|x| x.max(0.0))).sqrt() + q[0].max(q[1]).max(q[2]).min(0.0)
        };
        let (mut nearer, mut farther) = (0.0f32, 0.0f32);
        for k in 0..4000 {
            let at = [0.618f32, 0.414, 0.732].map(|step| (k as f32 * step).fract() * 2.0 - 1.0);
            let q = [at[0] * 1.3, at[1] * 1.3, at[2] * 2.8];
            if exact(q) < 0.9 * sdf.band() {
                continue;
            }
            let inside = (0..3).all(|k| q[k] >= sdf.volume_min[k] && q[k] <= sdf.volume_max()[k]);
            let by = (sdf.distance(q) - exact(q)) / sdf.voxel_size;
            farther = farther.max(by);
            nearer = if inside { nearer.max(-by) } else { nearer };
        }
        assert!(nearer < 0.5 && farther < 1.0, "{nearer} {farther}");
    }

    #[test]
    fn open_sheets_have_no_phantom_shell_behind_them() {
        // A horizontal sheet looking up, like the floor of a chunk.
        let p = vec![[-2.0, 0.0, -2.0], [2.0, 0.0, -2.0], [2.0, 0.0, 2.0], [-2.0, 0.0, 2.0]];
        let sdf = bake(&p, &[0, 2, 1, 0, 3, 2], &MeshSdfSettings::default()).unwrap();
        let v = sdf.voxel_size;
        // In front the distance is the true one.
        assert!((sdf.sample([0.1, 2.0 * v, 0.1]) - 2.0 * v).abs() < 0.6 * v);
        // Behind, beyond the one-voxel slab, it is outside: no shell.
        assert!(sdf.sample([0.1, -2.5 * v, 0.1]) > 0.9 * v, "{}", sdf.sample([0.1, -2.5 * v, 0.1]));
        // Inside the slab the distance is below the trace threshold (a quarter of a
        // voxel), however the grid falls: a ray sees it from both sides.
        for offset in 0..10 {
            let lift = offset as f32 * 0.1 * v;
            let shifted: Vec<Vec3> = p.iter().map(|q| [q[0], q[1] + lift, q[2]]).collect();
            let sdf = bake(&shifted, &[0, 2, 1, 0, 3, 2], &MeshSdfSettings::default()).unwrap();
            let lowest = (0..20).map(|k| sdf.sample([0.1, lift - 0.05 * k as f32 * v, 0.1])).fold(f32::MAX, f32::min);
            assert!(lowest < 0.25 * v, "grid shifted by {lift}: {lowest}");
        }
    }

    #[test]
    fn solids_open_at_the_cuts_stay_solid_inside() {
        // A square column cut above and below (only the side faces).
        let (h, w) = (2.0, 0.4);
        let p = vec![
            [-w, -h, -w], [w, -h, -w], [w, h, -w], [-w, h, -w],
            [-w, -h, w], [w, -h, w], [w, h, w], [-w, h, w],
        ];
        let i = vec![0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 4, 7, 0, 7, 3, 1, 2, 6, 1, 6, 5];
        let sdf = bake(&p, &i, &MeshSdfSettings::default()).unwrap();
        let v = sdf.voxel_size;
        assert!(sdf.sample([w - 2.0 * v, 0.0, 0.0]) < -1.0 * v, "{}", sdf.sample([w - 2.0 * v, 0.0, 0.0]));
        assert!(sdf.sample([w + 2.0 * v, 0.0, 0.0]) > 1.0 * v);
    }

    #[test]
    fn bytes_round_trip() {
        let (p, i) = cube();
        let sdf = bake(&p, &i, &MeshSdfSettings::default()).unwrap();
        assert_eq!(MeshSdf::from_bytes(&sdf.to_bytes()), Some(sdf));
    }

    #[test]
    fn resolution_respects_limits() {
        // A 100 m long mesh: at most 128 voxels per axis.
        let p = vec![[0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let sdf = bake(&p, &[0, 1, 2], &MeshSdfSettings::default()).unwrap();
        assert!(sdf.bricks[0] * BRICK_UNIQUE <= 128 + BRICK_UNIQUE);
        let _ = volume_bounds(&sdf);
    }
}
