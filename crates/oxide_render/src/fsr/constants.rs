// The numbers of the first part come from AMD FidelityFX SDK 2.4.0, MIT: see NOTICE.txt.

//! The numbers that the programs of FSR get from a frame: how far the picture is shifted in
//! its pixel, how the depth goes back to metres, how the sizes stand to each other.
//!
//! No GPU and no world here: each of them is checked against what the documentation of AMD
//! gives.

use bevy::math::{Mat4, UVec2, Vec2, Vec4};
use bytemuck::{Pod, Zeroable};

/// `FsrConstants` in `common.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(super) struct GpuConstants {
    render_size: [i32; 2],
    previous_render_size: [i32; 2],
    output_size: [i32; 2],
    device_to_view: Vec2,
    jitter: Vec2,
    previous_jitter: Vec2,
    motion_scale: Vec2,
    downscale: Vec2,
    jitter_phases: f32,
    exposure_change: f32,
    reactive_scale: f32,
    reset: u32,
}

/// What a frame leaves to the next one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sampled {
    /// The pixels drawn.
    pub render: UVec2,
    /// The offset of the camera ([`TemporalJitter`](bevy::render::camera::TemporalJitter)).
    pub offset: Vec2,
    /// What the light was multiplied by before the picture was written.
    pub exposure: f32,
}

/// FSR wants the motion from now to the frame before, in UV. Bevy writes, in UV too and
/// without jitter, the one from the frame before to now.
const MOTION_SCALE: Vec2 = Vec2::NEG_ONE;

impl GpuConstants {
    /// `before`: the frame before, when its history can be used.
    pub fn new(now: Sampled, before: Option<Sampled>, output: UVec2, device_to_view: Vec2, reactive_scale: f32) -> Self {
        let size = |size: UVec2| size.as_ivec2().to_array();
        let last = before.unwrap_or(now);
        Self {
            render_size: size(now.render),
            previous_render_size: size(last.render),
            output_size: size(output),
            device_to_view,
            jitter: image_shift(now.offset),
            previous_jitter: image_shift(last.offset),
            motion_scale: MOTION_SCALE,
            downscale: now.render.as_vec2() / output.as_vec2(),
            jitter_phases: jitter_phases(now.render.x, output.x) as f32,
            exposure_change: exposure_change(now.exposure, last.exposure),
            reactive_scale,
            reset: before.is_none() as u32,
        }
    }
}

/// How far the offset of a camera moves the picture, in pixels drawn, right and down: what
/// AMD calls jitter. Bevy's offset is the place in the pixel where the scene is sampled, so
/// the picture goes the other way.
fn image_shift(offset: Vec2) -> Vec2 {
    -offset
}

fn exposure_change(now: f32, before: f32) -> f32 {
    let change = now / before;
    if change.is_finite() && change > 0.0 { change } else { 1.0 }
}

/// After how many frames the jitter starts again: `8 * (output / render)²`, cut to a whole
/// number, as `ffxFsr3UpscalerGetJitterPhaseCount` does.
pub(crate) fn jitter_phases(render_width: u32, output_width: u32) -> u32 {
    let ratio = output_width as f32 / render_width.max(1) as f32;
    ((8.0 * ratio * ratio) as u32).max(1)
}

/// Where in its pixel the scene is sampled in a frame, from -0.5 to 0.5: bases 2 and 3 of
/// Halton, from the second number on (`ffxFsr3UpscalerGetJitterOffset`).
pub(crate) fn jitter(frame: u32, render_width: u32, output_width: u32) -> Vec2 {
    let index = frame % jitter_phases(render_width, output_width) + 1;
    crate::temporal_upscale::halton(index) - 0.5
}

/// What takes a depth to metres from the camera, `y / (depth - x)`, from the projection of the
/// camera without jitter; nothing for a camera without perspective, whose depth does not go
/// that way.
///
/// For the projection of the engine, reversed and without an end, they are the smallest step
/// of a float and the near plane (`setupDeviceDepthToViewSpaceDepthParams`): the sky, at 0,
/// is then very far and not at infinity.
pub(crate) fn device_to_view(clip_from_view: &Mat4) -> Option<Vec2> {
    let perspective = clip_from_view.row(3) == Vec4::new(0.0, 0.0, -1.0, 0.0);
    let (scale, offset) = (clip_from_view.z_axis.z, clip_from_view.w_axis.z);
    // `offset` is the near plane, and more than nothing only when the depth is reversed.
    (perspective && offset > 0.0 && scale >= 0.0).then(|| Vec2::new(-scale.max(f32::EPSILON), offset))
}

/// The picture can be put together from this one: not so small that its averages over eight
/// pixels have nothing to say, and not larger than the window.
pub(crate) fn can_enlarge(render: UVec2, output: UVec2) -> bool {
    render.cmpge(UVec2::splat(SMALLEST)).all() && render.cmple(output).all()
}

const SMALLEST: u32 = 32;

/// Half a picture, or less: never empty.
pub(super) fn part(size: UVec2, divisor: u32) -> UVec2 {
    (size / divisor).max(UVec2::ONE)
}

/// The groups of a program for a picture of this size, with groups of this many pixels a side.
pub(super) fn groups(size: UVec2, side: u32) -> UVec2 {
    UVec2::new(size.x.div_ceil(side), size.y.div_ceil(side))
}

/// The bytes of a depth for each pixel drawn, and of a lock for each pixel of the window.
pub(super) fn buffer_bytes(render: UVec2, output: UVec2) -> [u64; 2] {
    let pixels = |size: UVec2| size.x as u64 * size.y as u64;
    [pixels(render) * 4, pixels(output).div_ceil(4) * 4]
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::proj as projection;
    use bevy::math::{Vec3, Vec4Swizzles};
    use bevy::render::camera::TemporalJitter;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-5 * b.abs().max(1.0)
    }

    /// The table of the documentation of AMD ("Camera jitter"), with the sizes it gives for
    /// each quality mode at 1080, 1440 and 2160 rows.
    #[test]
    fn the_jitter_is_as_long_as_amd_says() {
        // Native, Quality (1.5), Balanced (1.7), Performance (2), Ultra Performance (3).
        assert_eq!(jitter_phases(1920, 1920), 8);
        assert_eq!([jitter_phases(1280, 1920), jitter_phases(1706, 2560), jitter_phases(2560, 3840)], [18, 18, 18]);
        // 8 * 1.7² = 23.12; the sizes are cut to whole pixels: 8 * (1920 / 1129)² = 23.14.
        assert_eq!([jitter_phases(1129, 1920), jitter_phases(2258, 3840)], [23, 23]);
        assert_eq!(jitter_phases(960, 1920), 32);
        assert_eq!(jitter_phases(640, 1920), 72);
        // The part that the engine draws by itself: 8 * (1920 / 1286)² = 17.83.
        assert_eq!(jitter_phases(1286, 1920), 17);
    }

    /// Halton by hand: 1, 2, 3, 4 in base 2 are 1/2, 1/4, 3/4, 1/8; in base 3 1/3, 2/3, 1/9, 4/9.
    #[test]
    fn the_samples_are_those_of_halton() {
        let by_hand = [(1.0 / 2.0, 1.0 / 3.0), (1.0 / 4.0, 2.0 / 3.0), (3.0 / 4.0, 1.0 / 9.0), (1.0 / 8.0, 4.0 / 9.0)];
        for (frame, (x, y)) in by_hand.into_iter().enumerate() {
            let at = jitter(frame as u32, 1280, 1920);
            assert!(near(at.x, x - 0.5) && near(at.y, y - 0.5), "frame {frame}: {at}");
        }
        assert_eq!(jitter(18, 1280, 1920), jitter(0, 1280, 1920), "then it starts again");
        assert!((0..72).all(|frame| jitter(frame, 640, 1920).abs().max_element() <= 0.5));
    }

    /// `log2(render / output) - 1`, the bias of the documentation: 1.5 times gives -1.58, 2 times
    /// -2. Bevy's own for temporal antialiasing is that -1 (`MipBias`), and `view_resolution`
    /// adds the logarithm.
    #[test]
    fn the_textures_are_as_sharp_as_amd_wants() {
        let bias = |scale: f32| bevy::render::camera::MipBias::default().0 + scale.log2();
        assert!(near(bias(1280.0 / 1920.0), -1.584_962_5));
        assert!(near(bias(0.5), -2.0));
        assert!(near(bias(1.0), -1.0));
    }

    /// The case "reversed, infinite" of AMD, with the near plane of Bevy, 10 cm: [-ε, near].
    #[test]
    fn a_depth_goes_back_to_metres() {
        let camera = projection::perspective_infinite_reverse(1.0, 16.0 / 9.0, 0.1);
        let to_view = device_to_view(&camera).unwrap();
        assert_eq!(to_view, Vec2::new(-f32::EPSILON, 0.1));
        let metres = |depth: f32| to_view.y / (depth - to_view.x);
        // At 2 m the depth is 0.1 / 2; at the near plane it is 1.
        assert!(near(metres(0.05), 2.0) && near(metres(1.0), 0.1));
        let clip = camera * Vec3::new(0.0, 0.0, -250.0).extend(1.0);
        assert!((metres(clip.z / clip.w) - 250.0).abs() < 0.1, "a quarter of a kilometre");
        // 0.1 / 1.19e-7: the sky.
        assert!((metres(0.0) - 838_860.8).abs() < 1.0);
        // The views of the engine mirror the picture, which changes nothing of the depth.
        assert_eq!(device_to_view(&(Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0)) * camera)), Some(to_view));
    }

    /// The case "reversed, finite": with 0.1 and 100 m, q = 0.1 / 99.9, [-q, q * 100].
    #[test]
    fn a_camera_with_an_end_too() {
        let to_view = device_to_view(&projection::perspective(1.0, 1.0, 100.0, 0.1)).unwrap();
        assert!((to_view.x + 0.001_001_001).abs() < 1e-7 && (to_view.y - 0.100_100_1).abs() < 1e-6, "{to_view}");
        let metres = |depth: f32| to_view.y / (depth - to_view.x);
        assert!(near(metres(1.0), 0.1) && (metres(0.0) - 100.0).abs() < 0.01);
    }

    #[test]
    fn a_camera_without_perspective_has_none() {
        assert_eq!(device_to_view(&projection::orthographic(-1.0, 1.0, -1.0, 1.0, 100.0, 0.1)), None);
        assert_eq!(device_to_view(&projection::perspective_infinite(1.0, 1.0, 0.1)), None, "not reversed");
    }

    /// AMD's jitter is how far the picture goes, right and down: found here by drawing a point
    /// with the camera that Bevy shifts.
    #[test]
    fn the_shift_is_that_of_the_picture() {
        let size = Vec2::new(1280.0, 720.0);
        let straight = projection::perspective_infinite_reverse(1.0, size.x / size.y, 0.1);
        let offset = Vec2::new(0.25, -0.375);
        let mut shifted = straight;
        TemporalJitter { offset }.jitter_projection(&mut shifted, size);
        let pixel = |camera: Mat4| {
            let clip = camera * Vec3::new(0.7, -0.4, -5.0).extend(1.0);
            (clip.xy() / clip.w * Vec2::new(0.5, -0.5) + 0.5) * size
        };
        let moved = pixel(shifted) - pixel(straight);
        assert!((moved - image_shift(offset)).length() < 1e-3, "{moved}");
    }

    #[test]
    fn what_a_frame_says() {
        let render = UVec2::new(1280, 720);
        let output = UVec2::new(1920, 1080);
        let now = Sampled { render, offset: Vec2::new(0.25, -0.125), exposure: 0.002 };
        let to_view = Vec2::new(-f32::EPSILON, 0.1);
        let first = GpuConstants::new(now, None, output, to_view, 1.0);
        assert_eq!((first.reset, first.exposure_change), (1, 1.0));
        assert_eq!(first.previous_jitter, first.jitter);
        assert_eq!(first.jitter, Vec2::new(-0.25, 0.125));
        assert!(near(first.downscale.x, 2.0 / 3.0) && near(first.downscale.y, 2.0 / 3.0));
        assert_eq!(first.jitter_phases, 18.0);
        let before = Sampled { render: UVec2::new(960, 540), offset: Vec2::ZERO, exposure: 0.001 };
        let next = GpuConstants::new(now, Some(before), output, to_view, 1.0);
        assert_eq!((next.reset, next.previous_render_size), (0, [960, 540]));
        assert!(near(next.exposure_change, 2.0), "twice as bright as the history");
        assert_eq!(exposure_change(1.0, 0.0), 1.0);
        // A point that went right by a tenth of the picture was a tenth to the left.
        assert_eq!(Vec2::new(0.1, 0.0) * next.motion_scale, Vec2::new(-0.1, 0.0));
    }

    #[test]
    fn sizes() {
        // 1440p at 67 %, by hand: ceil(1715 / 16), ceil(965 / 16).
        let (render, output) = (UVec2::new(1715, 965), UVec2::new(2560, 1440));
        assert_eq!(part(render, 2), UVec2::new(857, 482));
        assert_eq!(part(UVec2::new(3, 9), 8), UVec2::ONE);
        assert_eq!([groups(render, 16), groups(output, 8)], [UVec2::new(108, 61), UVec2::new(320, 180)]);
        assert_eq!(buffer_bytes(render, output), [1715 * 965 * 4, 2560 * 1440]);
        assert_eq!(buffer_bytes(UVec2::ONE, UVec2::new(5, 1)), [4, 8], "five locks are two words");
        assert!(can_enlarge(render, output) && can_enlarge(output, output));
        assert!(!can_enlarge(output, render) && !can_enlarge(UVec2::new(16, 900), output));
    }
}
