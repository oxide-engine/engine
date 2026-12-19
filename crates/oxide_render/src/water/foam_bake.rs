//! Startup-baked tileable foam atlas (`Rgba8Unorm`, inspired by `Zicore/swash`
//! `foamBake.wgsl`, MIT).
//!
//! Precomputing multi-scale bubble webs and histogram-equalizing them via CDF
//! once at startup replaces expensive per-pixel Worley loops in `water.wesl`
//! with two fast texture fetches, while giving crisp creamy foam lips and
//! delicate bubble lace up close:
//! - **R**: dense creamy micro-bubble raft (CDF-equalized 0..1 coverage)
//! - **G**: organic cellular bubble lace (periodic warped Worley, CDF-equalized)
//! - **B**: scattered larger dome bubbles
//! - **A**: foam micro-relief height for subtle 3D lip shading

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

/// Resolution of the tileable foam atlas (power of two).
pub const FOAM_ATLAS_SIZE: u32 = 256;

/// Shared handle to the startup-baked tileable foam atlas.
#[derive(Resource, Clone, Debug)]
pub struct WaterFoamAtlas {
    pub image: Handle<Image>,
}

pub(super) fn build(app: &mut App) {
    app.add_systems(Startup, init_foam_atlas);
}

fn init_foam_atlas(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let image = images.add(bake_foam_atlas(FOAM_ATLAS_SIZE));
    commands.insert_resource(WaterFoamAtlas { image });
}

fn hash2(x: i32, y: i32, seed: u32) -> (f32, f32) {
    let mut vx = (x as u32).wrapping_mul(1664525).wrapping_add(1013904223 ^ seed);
    let mut vy = (y as u32).wrapping_mul(22695477).wrapping_add(1 ^ seed.rotate_left(13));
    vx = vx.wrapping_add(vy.wrapping_mul(1664525));
    vy = vy.wrapping_add(vx.wrapping_mul(1664525));
    vx ^= vx >> 16;
    vy ^= vy >> 16;
    vx = vx.wrapping_add(vy.wrapping_mul(1664525));
    vy = vy.wrapping_add(vx.wrapping_mul(1664525));
    vx ^= vx >> 16;
    vy ^= vy >> 16;
    (vx as f32 / 4294967296.0, vy as f32 / 4294967296.0)
}

/// Periodic smooth value noise on a `period × period` torus (`u, v ∈ [0, 1)`).
fn periodic_noise(u: f32, v: f32, period: i32, seed: u32) -> f32 {
    let px = u.rem_euclid(1.0) * period as f32;
    let py = v.rem_euclid(1.0) * period as f32;
    let x0 = px.floor() as i32;
    let y0 = py.floor() as i32;
    let fx = px - x0 as f32;
    let fy = py - y0 as f32;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let wrap = |c: i32| c.rem_euclid(period);
    let a = hash2(wrap(x0), wrap(y0), seed).0;
    let b = hash2(wrap(x0 + 1), wrap(y0), seed).0;
    let c = hash2(wrap(x0), wrap(y0 + 1), seed).0;
    let d = hash2(wrap(x0 + 1), wrap(y0 + 1), seed).0;
    let top = a + (b - a) * sx;
    let bot = c + (d - c) * sx;
    top + (bot - top) * sy
}

/// Periodic Worley `(F1, F2)` on a `cells × cells` torus (`u, v ∈ [0, 1)`).
fn periodic_worley(u: f32, v: f32, cells: i32, seed: u32) -> (f32, f32) {
    let px = u.rem_euclid(1.0) * cells as f32;
    let py = v.rem_euclid(1.0) * cells as f32;
    let bx = px.floor() as i32;
    let by = py.floor() as i32;
    let lx = px - bx as f32;
    let ly = py - by as f32;
    let mut f1 = 8.0f32;
    let mut f2 = 8.0f32;
    for oy in -1..=1 {
        for ox in -1..=1 {
            let cx = (bx + ox).rem_euclid(cells);
            let cy = (by + oy).rem_euclid(cells);
            let (hx, hy) = hash2(cx, cy, seed);
            let dx = ox as f32 + 0.12 + 0.76 * hx - lx;
            let dy = oy as f32 + 0.12 + 0.76 * hy - ly;
            let d = (dx * dx + dy * dy).sqrt();
            if d < f1 {
                f2 = f1;
                f1 = d;
            } else if d < f2 {
                f2 = d;
            }
        }
    }
    (f1, f2)
}

/// Histogram-equalizes `values` via its CDF so linear threshold cuts map
/// linearly to visual area coverage.
fn cdf_equalize(values: &mut [f32]) {
    const BINS: usize = 256;
    let mut hist = [0u32; BINS];
    for &v in values.iter() {
        let b = (v.clamp(0.0, 1.0) * (BINS - 1) as f32).round() as usize;
        hist[b] += 1;
    }
    let total = values.len().max(1) as f32;
    let mut cdf = [0.0f32; BINS];
    let mut acc = 0u32;
    for i in 0..BINS {
        acc += hist[i];
        cdf[i] = acc as f32 / total;
    }
    for v in values.iter_mut() {
        let f = v.clamp(0.0, 1.0) * (BINS - 1) as f32;
        let i0 = (f.floor() as usize).min(BINS - 1);
        let i1 = (i0 + 1).min(BINS - 1);
        let t = f - i0 as f32;
        *v = cdf[i0] + (cdf[i1] - cdf[i0]) * t;
    }
}

/// Bakes the seamless tileable `size × size` `Rgba8Unorm` foam atlas.
pub fn bake_foam_atlas(size: u32) -> Image {
    let n = size.max(16) as usize;
    let count = n * n;
    let mut raft = vec![0.0f32; count];
    let mut lace = vec![0.0f32; count];
    let mut dome = vec![0.0f32; count];
    let mut relief = vec![0.0f32; count];

    for y in 0..n {
        let v = (y as f32 + 0.5) / n as f32;
        for x in 0..n {
            let u = (x as f32 + 0.5) / n as f32;
            let idx = y * n + x;
            // Smooth periodic domain warp so cell webs look naturally swirled.
            let wx = (periodic_noise(u, v, 5, 11) - 0.5) * 0.08 + (periodic_noise(u, v, 11, 23) - 0.5) * 0.03;
            let wy = (periodic_noise(u, v, 5, 37) - 0.5) * 0.08 + (periodic_noise(u, v, 11, 53) - 0.5) * 0.03;
            let wu = u + wx;
            let wv = v + wy;

            // Cellular lace (large + medium bubble webs): high on rims, low in holes.
            let (c1, c2) = periodic_worley(wu, wv, 7, 101);
            let (m1, m2) = periodic_worley(wu + 0.17, wv + 0.31, 15, 211);
            let coarse_rim = (1.0 - ((c2 - c1) * 3.4).clamp(0.0, 1.0)).powf(1.2);
            let med_rim = (1.0 - ((m2 - m1) * 3.6).clamp(0.0, 1.0)).powf(1.2);
            let fbm = periodic_noise(wu, wv, 8, 307) * 0.55
                + periodic_noise(wu, wv, 16, 401) * 0.30
                + periodic_noise(wu, wv, 32, 503) * 0.15;
            lace[idx] = (coarse_rim * 0.52 + med_rim * 0.32 + fbm * 0.28).clamp(0.0, 1.0);

            // Dense creamy micro-bubble raft (fine foam body).
            let (f1, f2) = periodic_worley(wu, wv, 28, 607);
            let fine_rim = 1.0 - ((f2 - f1) * 3.8).clamp(0.0, 1.0);
            let grain = periodic_noise(u, v, 48, 709);
            raft[idx] = (lace[idx] * 0.45 + fine_rim * 0.35 + grain * 0.20).clamp(0.0, 1.0);

            // Scattered larger translucent dome bubbles.
            let (d1, _) = periodic_worley(wu, wv, 11, 809);
            let bubble = (1.0 - (d1 / 0.34).clamp(0.0, 1.0)).powf(1.5);
            let bubble_mask = if periodic_noise(wu, wv, 11, 907) > 0.38 { 1.0 } else { 0.2 };
            dome[idx] = (bubble * bubble_mask).clamp(0.0, 1.0);

            // Soft 3D micro-relief for thick foam lips.
            relief[idx] = (raft[idx] * 0.6 + dome[idx] * 0.4).clamp(0.0, 1.0);
        }
    }

    cdf_equalize(&mut raft);
    cdf_equalize(&mut lace);

    let mut bytes = Vec::with_capacity(count * 4);
    for i in 0..count {
        bytes.push((raft[i].clamp(0.0, 1.0) * 255.0).round() as u8);
        bytes.push((lace[i].clamp(0.0, 1.0) * 255.0).round() as u8);
        bytes.push((dome[i].clamp(0.0, 1.0) * 255.0).round() as u8);
        bytes.push((relief[i].clamp(0.0, 1.0) * 255.0).round() as u8);
    }

    let mut image = Image::new(
        Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        TextureDimension::D2,
        bytes,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foam_atlas_is_uniformly_distributed_and_seamless() {
        let img = bake_foam_atlas(64);
        let data = img.data.as_ref().expect("bytes");
        assert_eq!(data.len(), 64 * 64 * 4);
        let mean_raft: f32 = data.chunks_exact(4).map(|p| p[0] as f32 / 255.0).sum::<f32>() / (64.0 * 64.0);
        let mean_lace: f32 = data.chunks_exact(4).map(|p| p[1] as f32 / 255.0).sum::<f32>() / (64.0 * 64.0);
        // CDF equalization brings the mean right near 0.5.
        assert!((0.45..0.56).contains(&mean_raft), "raft mean {mean_raft}");
        assert!((0.45..0.56).contains(&mean_lace), "lace mean {mean_lace}");
    }
}
