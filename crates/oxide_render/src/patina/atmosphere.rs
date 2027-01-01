//! What the atmosphere leaves of a directional light on the ground, for the surface cache.
//!
//! Bevy gives every surface it lights the transmittance of the air towards the sun and the part
//! of the disc above the horizon (`ATMOSPHERE` in `pbr_lighting.wesl`). Here are the same two
//! numbers, made on the CPU with the sums of Bevy's shaders, for a point on the ground.
//!
//! Not from Bevy's table on the GPU: that belongs to a view and is drawn with it, after the
//! cache was lit, so the cache would read the one of the frame before, or none in the first;
//! and the limit of the rays and what notices that the lights changed want the number here.
//! For a few lights a frame it is some hundred exponentials.

use bevy::light::Atmosphere;
use bevy::light::atmosphere::ScatteringMedium;
use bevy::math::DVec3;
use bevy::prelude::*;

/// Where in each step of the sum the air is looked at (`MIDPOINT_RATIO` of Bevy's `functions.wesl`).
const MIDPOINT_RATIO: f64 = 0.3;
/// Bevy lights nothing lower than this over the planet, in metres (`EPSILON`, `clamp_to_surface`).
const GROUND: f64 = 1.0;

/// A planet as a camera sees it: its air, and which way is up.
pub(super) struct Air<'a> {
    atmosphere: &'a Atmosphere,
    medium: &'a ScatteringMedium,
    up: Vec3,
    /// Steps of the sum, those of the table of the view.
    samples: u32,
}

impl<'a> Air<'a> {
    /// The air over `viewer`, for the planet whose centre is at `center`.
    pub(super) fn over(viewer: Vec3, center: Vec3, atmosphere: &'a Atmosphere, medium: &'a ScatteringMedium, samples: u32) -> Self {
        Self { atmosphere, medium, up: (viewer - center).try_normalize().unwrap_or(crate::axes::UP), samples }
    }

    /// The share of a light that reaches the ground, per channel. `to_light` is a unit vector;
    /// `disc` is how wide the light is in the sky, in radians.
    pub(super) fn reaches_the_ground(&self, to_light: Vec3, disc: f32) -> Vec3 {
        let cosine = f64::from(to_light.dot(self.up)).clamp(-1.0, 1.0);
        let visible = self.visible_disc(cosine, f64::from(disc));
        if visible <= 0.0 { Vec3::ZERO } else { self.transmittance(cosine) * visible as f32 }
    }

    fn inner(&self) -> f64 {
        f64::from(self.atmosphere.inner_radius)
    }

    /// The cosine from the vertical of the horizon, a little below a level line.
    fn horizon(&self) -> f64 {
        let ratio = self.inner() / (self.inner() + GROUND);
        -(1.0 - ratio * ratio).sqrt()
    }

    /// `calculate_visible_sun_ratio`.
    fn visible_disc(&self, cosine: f64, disc: f64) -> f64 {
        let over_the_horizon = self.horizon().acos() - cosine.acos();
        if over_the_horizon >= 0.5 * disc {
            1.0
        } else if over_the_horizon <= -0.5 * disc {
            0.0
        } else {
            0.5 + over_the_horizon / disc
        }
    }

    /// `ray_optical_depth` from the ground to the top of the air. Towards a point below the
    /// horizon it is that of the horizon, where the table ends.
    fn transmittance(&self, cosine: f64) -> Vec3 {
        let (inner, outer) = (self.inner(), f64::from(self.atmosphere.outer_radius));
        let r = inner + GROUND;
        let mu = cosine.max(self.horizon());
        let length = (-r * mu + (r * r * (mu * mu - 1.0) + outer * outer).max(0.0).sqrt()).max(0.0);
        let samples = self.samples.max(1);
        let mut depth = DVec3::ZERO;
        let mut before = 0.0;
        for i in 0..samples {
            let t = length * (f64::from(i) + MIDPOINT_RATIO) / f64::from(samples);
            let altitude = (t * t + 2.0 * r * mu * t + r * r).sqrt() - inner;
            // 1 on the ground, 0 at the top.
            let falloff = (1.0 - altitude / (outer - inner)).clamp(0.0, 1.0) as f32;
            let extinction: Vec3 = self.medium.terms.iter().map(|term| (term.absorption + term.scattering) * term.falloff.sample(falloff)).sum();
            depth += extinction.as_dvec3() * (t - before);
            before = t;
        }
        (-depth).exp().as_vec3()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::axes::{DOWN, UP};
    use bevy::pbr::AtmosphereSettings;

    /// The width of the sun in the settings of the sky.
    const DISC: f32 = 0.53 * std::f32::consts::PI / 180.0;

    /// The sun at `degrees` over a level line, in the clear sky of the engine.
    fn sun(degrees: f32, samples: u32) -> Vec3 {
        let (atmosphere, medium) = (Atmosphere::earth(Handle::default()), ScatteringMedium::default());
        let air = Air::over(Vec3::ZERO, DOWN * atmosphere.inner_radius, &atmosphere, &medium, samples);
        air.reaches_the_ground(Vec3::new(degrees.to_radians().cos(), 0.0, degrees.to_radians().sin()), DISC)
    }

    fn samples() -> u32 {
        AtmosphereSettings::default().transmittance_lut_samples
    }

    /// Straight up, the depth of an exponential layer is its density on the ground times its
    /// height, that of the ozone half the width of its tent: with the numbers that Bevy gives
    /// for the air of the Earth (Rayleigh and Mie 8/60 and 1.2/60 of the 100 km, ozone 30/100).
    #[test]
    fn at_noon_it_is_the_transmittance_of_the_clear_sky() {
        let rayleigh = Vec3::new(5.802e-6, 13.558e-6, 33.1e-6) * (100_000.0 * 8.0 / 60.0);
        let mie = Vec3::splat(3.996e-6 + 0.444e-6) * (100_000.0 * 1.2 / 60.0);
        let ozone = Vec3::new(0.65e-6, 1.881e-6, 0.085e-6) * (0.5 * 30_000.0);
        let published = (-(rayleigh + mie + ozone)).exp();
        let fine = sun(90.0, 4000);
        assert!((fine - published).abs().max_element() < 0.003, "{fine} {published}");
        // With the forty steps of Bevy's table it is a little more, and the cache wants that one:
        // the light of its surfaces is the one of the picture.
        let noon = sun(90.0, samples());
        assert!((noon - published).abs().max_element() < 0.03, "{noon} {published}");
        assert!(noon.x > noon.y && noon.y > noon.z && noon.x < 1.0);
    }

    #[test]
    fn the_sun_reddens_and_dims_as_it_goes_down() {
        let mut before = sun(90.0, samples());
        for degrees in [60.0, 45.0, 30.0, 15.0, 10.0, 5.0, 2.0, 1.0] {
            let now = sun(degrees, samples());
            assert!(now.cmplt(before).all(), "{degrees}: {now} {before}");
            assert!(now.x / now.z > before.x / before.z, "{degrees}: {now} {before}");
            before = now;
        }
        // Near the horizon the blue is gone, and most of the red.
        assert!(before.z < 0.001 && before.x < 0.2 && before.x > 0.1, "{before}");
    }

    #[test]
    fn the_disc_sets_bit_by_bit_and_below_the_horizon_there_is_nothing() {
        let (high, half, low) = (sun(0.3, samples()), sun(-0.03, samples()), sun(-0.2, samples()));
        assert!(high.x > half.x && half.x > low.x && low.x > 0.0, "{high} {half} {low}");
        for degrees in [-0.4, -1.0, -10.0, -90.0] {
            assert_eq!(sun(degrees, samples()), Vec3::ZERO, "{degrees}");
        }
        assert!(sun(0.0, samples()).is_finite());
    }

    #[test]
    fn up_is_away_from_the_planet() {
        let (atmosphere, medium) = (Atmosphere::earth(Handle::default()), ScatteringMedium::default());
        // A planet beside the level: what is over its ground is not what is over the level.
        let center = Vec3::new(-atmosphere.inner_radius, 0.0, 0.0);
        let air = Air::over(Vec3::ZERO, center, &atmosphere, &medium, samples());
        assert_eq!(air.reaches_the_ground(Vec3::X, DISC), sun(90.0, samples()));
        assert_eq!(air.reaches_the_ground(Vec3::NEG_X, DISC), Vec3::ZERO);
        // In the middle of a planet there is no up: that of the world.
        assert_eq!(Air::over(center, center, &atmosphere, &medium, 1).up, UP);
    }

    /// The numbers written here are those of the shaders they copy.
    #[test]
    fn the_sums_are_those_of_bevy() {
        let functions = include_str!("../../../../third_party/bevy_pbr/src/atmosphere/functions.wesl");
        assert!(functions.contains(&format!("const MIDPOINT_RATIO: f32 = {MIDPOINT_RATIO:?};")));
        assert!(functions.contains(&format!("const EPSILON: f32 = {GROUND:?};")));
        let lighting = include_str!("../../../../third_party/bevy_pbr/src/render/pbr_lighting.wesl");
        assert!(lighting.contains("color *= transmittance * sun_visibility;"));
    }
}
