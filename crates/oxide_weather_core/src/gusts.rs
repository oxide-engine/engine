//! Gusts: a function of the level's time, the same for grass, rain, clouds and sound
//! and for every player of a multiplayer game.

use crate::noise::hash01;

/// The factor on the steady wind speed at `time` seconds: 1 on average, swinging by
/// up to `gusts` around it (never below zero). A few sine waves of different periods
/// with phases from `seed`, shaped so that gusts are short and lulls are long.
pub fn gust(time: f64, seed: u64, gusts: f32) -> f32 {
    let gusts = gusts.clamp(0.0, 1.0);
    if gusts <= 0.0 {
        return 1.0;
    }
    // Periods in seconds: a slow swell and quicker puffs on it.
    const WAVES: [(f64, f32); 4] = [(23.0, 0.45), (9.7, 0.3), (4.3, 0.17), (1.9, 0.08)];
    let mut sum = 0.0f32;
    for (index, (period, weight)) in WAVES.iter().enumerate() {
        let phase = hash01(seed, index as u64) as f64 * std::f64::consts::TAU;
        sum += weight * ((time / period * std::f64::consts::TAU + phase).sin() as f32);
    }
    // `sum` is in [-1, 1] and mostly near 0. Raising the positive side makes the gusts
    // peaky: most of the time a little under the mean, now and then well above it.
    let shaped = if sum > 0.0 { sum.powf(0.7) * 1.4 } else { sum * 0.6 };
    (1.0 + gusts * shaped).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_gusts_is_a_steady_wind() {
        assert_eq!(gust(12.3, 1, 0.0), 1.0);
    }

    #[test]
    fn gusts_are_a_function_of_time_and_seed() {
        assert_eq!(gust(100.5, 9, 0.7), gust(100.5, 9, 0.7));
        assert_ne!(gust(100.5, 9, 0.7), gust(100.5, 10, 0.7));
        let samples: Vec<f32> = (0..6000).map(|i| gust(i as f64 * 0.1, 4, 0.8)).collect();
        let mean = samples.iter().sum::<f32>() / samples.len() as f32;
        let max = samples.iter().cloned().fold(0.0, f32::max);
        let min = samples.iter().cloned().fold(10.0, f32::min);
        assert!((mean - 1.0).abs() < 0.2, "mean {mean}");
        assert!(max > 1.5 && min >= 0.0 && min < 0.9, "{min} {max}");
    }
}
