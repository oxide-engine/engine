//! Hashes for the functions of time: the same inputs give the same numbers on every
//! machine and in any order of calls (no running random generator).

/// A 64-bit hash of a seed and a key (SplitMix64 finalizer over both).
pub fn hash_u64(seed: u64, key: u64) -> u64 {
    let mut z = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ key.wrapping_add(0xD1B5_4A32_D192_ED03);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A number in `[0, 1)` from a seed and a key.
pub fn hash01(seed: u64, key: u64) -> f32 {
    ((hash_u64(seed, key) >> 40) as f32) / (1u64 << 24) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_stable_and_spread() {
        assert_eq!(hash_u64(1, 2), hash_u64(1, 2));
        assert_ne!(hash_u64(1, 2), hash_u64(2, 1));
        let mean: f32 = (0..10_000).map(|k| hash01(7, k)).sum::<f32>() / 10_000.0;
        assert!((mean - 0.5).abs() < 0.02, "{mean}");
        assert!((0..10_000).all(|k| (0.0..1.0).contains(&hash01(3, k))));
    }
}
