//! Where an entity is, as it travels: small and always the same on both sides.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Millimetres: finer than anybody sees, and a level of a thousand kilometres fits.
const PER_METRE: f32 = 1000.0;
/// The three smallest components of a quaternion are within ±1/√2.
const ROTATION_RANGE: f32 = std::f32::consts::FRAC_1_SQRT_2;
const ROTATION_STEPS: f32 = 16383.0;

/// The position and the rotation of an entity relative to its parent, rounded.
///
/// Rounding once, on the server, is what lets two machines compare them: what arrives is
/// exactly what was sent.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    position: [i32; 3],
    /// Which component was left out (2 bits) and the other three (14 bits each).
    rotation: [u8; 6],
    /// Changes each time the entity is put somewhere else instead of moving there: the
    /// picture must not sweep across the level.
    jump: u8,
}

impl Place {
    pub fn new(transform: &Transform) -> Self {
        Self { position: (transform.translation * PER_METRE).round().as_ivec3().to_array(), rotation: pack(transform.rotation), jump: 0 }
    }

    pub fn translation(&self) -> Vec3 {
        IVec3::from_array(self.position).as_vec3() / PER_METRE
    }

    pub fn rotation(&self) -> Quat {
        unpack(self.rotation)
    }

    pub fn jump(&self) -> u8 {
        self.jump
    }

    /// The next place of the same entity.
    pub fn moved_to(&self, transform: &Transform, jumped: bool) -> Self {
        Self { jump: self.jump.wrapping_add(jumped as u8), ..Self::new(transform) }
    }
}

fn pack(rotation: Quat) -> [u8; 6] {
    let rotation = if rotation.is_finite() && rotation.length_squared() > 0.0 { rotation.normalize() } else { Quat::IDENTITY };
    let all = rotation.to_array();
    let largest = (0..4).max_by(|a, b| all[*a].abs().total_cmp(&all[*b].abs())).unwrap_or(3);
    // A rotation and its opposite are the same one: the largest is always positive.
    let sign = if all[largest] < 0.0 { -1.0 } else { 1.0 };
    let mut bits = largest as u64;
    for (_, value) in all.iter().enumerate().filter(|(index, _)| *index != largest) {
        let step = ((value * sign / ROTATION_RANGE * 0.5 + 0.5) * ROTATION_STEPS).round().clamp(0.0, ROTATION_STEPS);
        bits = bits << 14 | step as u64;
    }
    let bytes = bits.to_le_bytes();
    std::array::from_fn(|index| bytes[index])
}

fn unpack(bytes: [u8; 6]) -> Quat {
    let mut bits = bytes.iter().rev().fold(0u64, |bits, byte| bits << 8 | *byte as u64);
    let mut three = [0.0f32; 3];
    for value in three.iter_mut().rev() {
        *value = ((bits & 0x3fff) as f32 / ROTATION_STEPS - 0.5) * 2.0 * ROTATION_RANGE;
        bits >>= 14;
    }
    let largest = (bits & 3) as usize;
    let mut all = [0.0f32; 4];
    all[largest] = (1.0 - three.iter().map(|value| value * value).sum::<f32>()).max(0.0).sqrt();
    for (value, index) in three.iter().zip((0..4).filter(|index| *index != largest)) {
        all[index] = *value;
    }
    Quat::from_array(all).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_comes_back_within_a_millimetre() {
        for index in 0..500 {
            let i = index as f32;
            let sent = Transform::from_xyz(i * 13.37 - 3000.0, i * -7.7, (i * 0.31).sin() * 90.0)
                .with_rotation(Quat::from_euler(EulerRot::XYZ, i * 0.7, i * 1.3, i * 2.1));
            let place = Place::new(&sent);
            assert!((place.translation() - sent.translation).abs().max_element() <= 0.0011, "{sent:?}");
            assert!(place.rotation().angle_between(sent.rotation) < 0.001, "{sent:?} {}", place.rotation().angle_between(sent.rotation));
            // What was rounded once stays as it is.
            let again = Place::new(&Transform::from_translation(place.translation()).with_rotation(place.rotation()));
            assert_eq!(again.translation(), place.translation());
        }
    }

    #[test]
    fn nonsense_is_not_sent() {
        let place = Place::new(&Transform::from_rotation(Quat::from_xyzw(f32::NAN, 0.0, 0.0, 0.0)));
        assert!(place.rotation().is_finite());
    }

    #[test]
    fn a_jump_is_told_apart() {
        let place = Place::new(&Transform::IDENTITY);
        assert_eq!(place.moved_to(&Transform::from_xyz(1.0, 0.0, 0.0), false).jump(), 0);
        assert_eq!(place.moved_to(&Transform::from_xyz(1.0, 0.0, 0.0), true).jump(), 1);
    }
}
