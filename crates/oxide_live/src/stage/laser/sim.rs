//! What a real laser projector would do with a frame: the galvos and the
//! safety rules (`docs/live.md`, "Sicurezza dei laser"). Pure functions,
//! the same ones the real outputs will use.

use bevy::math::{Affine3A, Vec3, Vec3A};

use super::LaserPoint;

/// The galvos of a projector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Galvo {
    /// Points per second the scanner is rated for (ILDA test pattern).
    pub pps: f32,
}

/// What the galvos make of a frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    /// Where the mirrors actually are at each point.
    pub points: Vec<LaserPoint>,
    /// Redraws per second.
    pub refresh_hz: f32,
    /// Mean distance between target and simulated position on lit points,
    /// as a fraction of the field width (2.0).
    pub error: f32,
}

/// Below this many redraws a second the eye sees flicker.
pub const MIN_REFRESH_HZ: f32 = 20.0;
/// Above this mean error the drawing looks visibly rounded.
pub const MAX_ERROR: f32 = 0.025;
/// A frame whose lit points all fit in this fraction of the field would
/// concentrate the power in one spot: it is blanked.
pub const MIN_SCAN: f32 = 0.01;

/// Simulates the mirrors: each axis follows the target like a first-order
/// system whose bandwidth is about a twelfth of the point rate (a 30 kpps
/// scanner has a small-step bandwidth around 2.5 kHz). The frame is run
/// twice so the second pass starts where the previous redraw ended.
pub fn scan(frame: &[LaserPoint], galvo: Galvo) -> Scan {
    if frame.is_empty() {
        return Scan { points: Vec::new(), refresh_hz: 0.0, error: 0.0 };
    }
    let pps = galvo.pps.max(1000.0);
    let tau = 12.0 / (std::f32::consts::TAU * pps);
    let alpha = 1.0 - (-(1.0 / pps) / tau).exp();
    let mut position = (frame[frame.len() - 1].x, frame[frame.len() - 1].y);
    let mut out = Vec::with_capacity(frame.len());
    let mut error = 0.0;
    let mut lit = 0usize;
    for pass in 0..2 {
        for point in frame {
            position.0 += (point.x - position.0) * alpha;
            position.1 += (point.y - position.1) * alpha;
            if pass == 1 {
                if point.is_lit() {
                    error += ((point.x - position.0).powi(2) + (point.y - position.1).powi(2)).sqrt();
                    lit += 1;
                }
                out.push(LaserPoint { x: position.0, y: position.1, color: point.color });
            }
        }
    }
    Scan { points: out, refresh_hz: pps / frame.len() as f32, error: if lit > 0 { error / lit as f32 / 2.0 } else { 0.0 } }
}

/// The size of the lit part of a frame, as a fraction of the field.
pub fn lit_extent(frame: &[LaserPoint]) -> f32 {
    let mut min = (f32::MAX, f32::MAX);
    let mut max = (f32::MIN, f32::MIN);
    let mut any = false;
    for p in frame.iter().filter(|p| p.is_lit()) {
        any = true;
        min = (min.0.min(p.x), min.1.min(p.y));
        max = (max.0.max(p.x), max.1.max(p.y));
    }
    if !any {
        return 0.0;
    }
    ((max.0 - min.0).max(max.1 - min.1)) / 2.0
}

/// A zone of the stage: a box (the unit cube of its transform).
#[derive(Clone, Copy, Debug)]
pub struct Zone {
    /// World → zone space (the zone is -0.5..0.5 on every axis there).
    pub local_from_world: Affine3A,
    /// `None`: forbidden, the beam is cut. `Some(p)`: power at most `p`.
    pub max_power: Option<f32>,
}

/// Does the segment `a → b` cross the zone?
pub fn crosses(zone: &Zone, a: Vec3, b: Vec3) -> bool {
    let a = zone.local_from_world.transform_point3a(Vec3A::from(a));
    let b = zone.local_from_world.transform_point3a(Vec3A::from(b));
    let d = b - a;
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for axis in 0..3 {
        let (origin, dir) = (a[axis], d[axis]);
        if dir.abs() < 1e-9 {
            if !(-0.5..=0.5).contains(&origin) {
                return false;
            }
            continue;
        }
        let (mut near, mut far) = ((-0.5 - origin) / dir, (0.5 - origin) / dir);
        if near > far {
            std::mem::swap(&mut near, &mut far);
        }
        t0 = t0.max(near);
        t1 = t1.min(far);
        if t0 > t1 {
            return false;
        }
    }
    true
}

/// What the safety rules did to one beam.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Clear,
    Cut,
    Limited,
}

/// Applies the zones to a beam from `origin` to `end` with colour `color`
/// (already scaled by the laser's power). Returns the colour that may leave
/// the projector.
pub fn guard(zones: &[Zone], origin: Vec3, end: Vec3, color: [f32; 3]) -> ([f32; 3], Verdict) {
    let mut color = color;
    let mut verdict = Verdict::Clear;
    for zone in zones {
        if !crosses(zone, origin, end) {
            continue;
        }
        match zone.max_power {
            None => return ([0.0; 3], Verdict::Cut),
            Some(limit) => {
                let power = color.iter().copied().fold(0.0, f32::max);
                if power > limit {
                    let k = limit.max(0.0) / power;
                    color = color.map(|c| c * k);
                    verdict = Verdict::Limited;
                }
            }
        }
    }
    (color, verdict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Quat;

    fn circle(n: usize) -> Vec<LaserPoint> {
        (0..n)
            .map(|i| {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                LaserPoint { x: a.cos() * 0.8, y: a.sin() * 0.8, color: [1.0, 0.0, 0.0] }
            })
            .collect()
    }

    #[test]
    fn slow_galvos_round_corners_and_flicker() {
        let frame = circle(300);
        let good = scan(&frame, Galvo { pps: 30000.0 });
        assert!(good.refresh_hz >= 99.0);
        assert!(good.error < MAX_ERROR, "{}", good.error);
        // The same circle with very few points: the mirrors cannot follow.
        let sparse = scan(&circle(12), Galvo { pps: 12000.0 });
        assert!(sparse.error > MAX_ERROR, "{}", sparse.error);
        // Too many points: the redraw rate drops under the flicker limit.
        assert!(scan(&circle(3000), Galvo { pps: 30000.0 }).refresh_hz < MIN_REFRESH_HZ);
    }

    #[test]
    fn a_still_point_is_detected() {
        let dot = vec![LaserPoint { x: 0.1, y: 0.1, color: [1.0; 3] }; 100];
        assert!(lit_extent(&dot) < MIN_SCAN);
        assert!(lit_extent(&circle(50)) > 0.5);
    }

    #[test]
    fn zones_cut_and_limit_beams() {
        // A forbidden box 2 m wide, 10 m in front of the projector (towards -Z).
        let forbidden = Zone {
            local_from_world: Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), Quat::IDENTITY, Vec3::new(0.0, 0.0, -10.0)).inverse(),
            max_power: None,
        };
        let origin = Vec3::ZERO;
        let (color, verdict) = guard(&[forbidden], origin, Vec3::new(0.0, 0.0, -20.0), [1.0; 3]);
        assert_eq!((color, verdict), ([0.0; 3], Verdict::Cut));
        // A beam that stops on a wall before the zone is not cut.
        assert_eq!(guard(&[forbidden], origin, Vec3::new(0.0, 0.0, -5.0), [1.0; 3]).1, Verdict::Clear);
        // A beam beside it is clear.
        assert_eq!(guard(&[forbidden], origin, Vec3::new(10.0, 0.0, -20.0), [1.0; 3]).1, Verdict::Clear);
        let limit = Zone { max_power: Some(0.25), ..forbidden };
        let (color, verdict) = guard(&[limit], origin, Vec3::new(0.0, 0.0, -20.0), [1.0, 0.5, 0.0]);
        assert_eq!(verdict, Verdict::Limited);
        assert!((color[0] - 0.25).abs() < 1e-5 && (color[1] - 0.125).abs() < 1e-5);
    }
}
