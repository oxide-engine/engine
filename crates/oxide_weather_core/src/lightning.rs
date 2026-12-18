//! When and where lightning strikes: a schedule that is a function of the level's time
//! and a seed, so every player sees the same storm and the order of calls never matters.

use serde::{Deserialize, Serialize};

use crate::noise::{hash_u64, hash01};

/// Length of a slot of the schedule, in seconds: at most one strike per slot.
const SLOT: f64 = 0.25;
/// The ring around the camera where lightning falls, in metres.
pub const NEAREST: f32 = 500.0;
pub const FARTHEST: f32 = 8000.0;

/// One strike of the schedule.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct LightningStrike {
    /// When it strikes, seconds of the level's time.
    pub time: f64,
    /// Where on the ground, relative to the camera, metres `[x, y]`.
    pub offset: [f32; 2],
    /// Distance from the camera, metres.
    pub distance: f32,
    /// Restrikes after the first flash along the same path (1–3 flashes in all).
    pub flashes: u32,
    /// The seed of the path of the bolt.
    pub seed: u64,
}

/// The mean time between strikes for `thunder` (0–1): about 6 s at 1, a minute at 0.2,
/// none at 0.
pub fn mean_strike_interval(thunder: f32) -> Option<f32> {
    if thunder <= 0.01 {
        return None;
    }
    let thunder = thunder.min(1.0);
    Some(6.0 * 10f32.powf((1.0 - thunder) / 0.8))
}

/// The strikes in `[from, to)` seconds of the level's time, with the storm at `thunder`.
pub fn strikes_between(from: f64, to: f64, seed: u64, thunder: f32) -> Vec<LightningStrike> {
    let Some(interval) = mean_strike_interval(thunder) else { return Vec::new() };
    if to <= from {
        return Vec::new();
    }
    let chance = (SLOT as f32 / interval).min(1.0);
    let first = (from / SLOT).floor() as i64;
    let last = (to / SLOT).ceil() as i64;
    let mut strikes = Vec::new();
    for slot in first..last {
        let key = slot as u64;
        let slot_seed = hash_u64(seed, key);
        if hash01(slot_seed, 0) >= chance {
            continue;
        }
        let time = (slot as f64 + hash01(slot_seed, 1) as f64) * SLOT;
        if time < from || time >= to {
            continue;
        }
        let angle = hash01(slot_seed, 2) * std::f32::consts::TAU;
        // Uniform in the logarithm of the distance: more strikes near than far, as heard.
        let distance = NEAREST * (FARTHEST / NEAREST).powf(hash01(slot_seed, 3));
        let flashes = 1 + (hash01(slot_seed, 4) * 3.0) as u32;
        strikes.push(LightningStrike {
            time,
            offset: [angle.cos() * distance, angle.sin() * distance],
            distance,
            flashes: flashes.min(3),
            seed: hash_u64(slot_seed, 5),
        });
    }
    strikes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interval_follows_thunder() {
        assert!((mean_strike_interval(1.0).unwrap() - 6.0).abs() < 1e-4);
        assert!((mean_strike_interval(0.2).unwrap() - 60.0).abs() < 1e-3);
        assert!(mean_strike_interval(0.0).is_none());
    }

    #[test]
    fn the_schedule_is_the_same_in_any_order_of_calls() {
        let whole = strikes_between(0.0, 600.0, 42, 1.0);
        let mut pieces = Vec::new();
        let mut t = 0.0;
        while t < 600.0 {
            pieces.extend(strikes_between(t, t + 1.0 / 60.0, 42, 1.0));
            t += 1.0 / 60.0;
        }
        assert_eq!(whole.len(), pieces.len());
        assert_eq!(whole, pieces);
        // About one every six seconds.
        assert!((70..=130).contains(&whole.len()), "{}", whole.len());
        for strike in &whole {
            assert!((NEAREST..=FARTHEST).contains(&strike.distance) && (1..=3).contains(&strike.flashes));
        }
        assert_ne!(whole, strikes_between(0.0, 600.0, 43, 1.0));
        assert!(strikes_between(0.0, 600.0, 42, 0.0).is_empty());
    }
}
