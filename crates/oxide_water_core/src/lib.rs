//! Water without Bevy (`docs/water.md`): what both the game and the tools
//! need and that must give the same numbers on every machine.
//!
//! - [`spectrum`]: the waves of a body as a spectrum (wind, fetch, swell,
//!   depth), turned into the initial amplitudes of each cascade. They are
//!   made here, on the CPU, from a seed, and uploaded as they are: the GPU
//!   FFT and the CPU query start from the same numbers.
//! - [`waves`]: the CPU side of the waves: the largest modes of the spectrum
//!   summed at a point ([`waves::Modes`]) and the simple Gerstner waves.
//!   This is what buoyancy and gameplay ask.
//! - [`sample`]: what the water query answers.
//! - [`grid`]: a height field on a regular grid (the bed under the water).
//! - [`flow`]: the shallow water solver of Flow domains and the `.oxflow`
//!   format of a baked state.
//! - [`hull`]: the forces of the water on the triangles of a hull (the
//!   `Hull` mode of buoyancy).
//! - [`wakes`]: the waves floating bodies make, on a grid that follows the
//!   camera.
//!
//! Axes as in the engine: X forward, Y right, Z up, metres. The water is a
//! height `z` over the ground plane `xy`.

pub mod flow;
pub mod grid;
pub mod hull;
pub mod sample;
pub mod spectrum;
pub mod wakes;
pub mod waves;

pub use grid::Grid;
pub use sample::WaterSample;
pub use spectrum::{Cascade, Spectrum, WaveSettings};
pub use waves::{Gerstner, Modes};

/// Acceleration of gravity, m/s².
pub const GRAVITY: f32 = 9.81;
