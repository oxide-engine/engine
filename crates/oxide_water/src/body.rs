//! Water bodies (`docs/water.md`, *Surface*): an ocean, a lake or a river,
//! with its waves and its look.
//!
//! - **Ocean**: unbounded, at the height of its entity.
//! - **Lake**: the inside of the closed [`Spline`] of its entity, at the
//!   height of the entity.
//! - **River**: along the open spline of its entity, as wide as each point
//!   says ([`oxide_spline::SplinePoint::width`]) and at each point's height,
//!   flowing from the first point to the last.
//!
//! The waves are a spectrum from wind, fetch and swell (an FFT on the GPU,
//! the largest modes on the CPU for the query) plus up to eight Gerstner
//! waves written by hand. Both are a function of the water clock and of the
//! body's numbers only, so every machine sees the same sea.

use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use oxide_render::water::GpuWaves;
use oxide_spline::Spline;
use oxide_water_core::spectrum::{CASCADES, Cascade, Spectrum, WaveSettings};
use oxide_water_core::waves::{Gerstner, Modes, WaveField};
use oxide_water_core::GRAVITY;
use std::f32::consts::TAU;

use crate::WaterClock;

/// A volume that keeps water out: open boat hulls, submarines, dry underwater
/// rooms (`docs/water.md`, *Shared data* paint inputs).
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Transform, Visibility)]
pub struct WaterExclusion {
    /// Full width, length and height of the dry box in local metres (X forward,
    /// Y right, Z up).
    pub size: Vec3,
}

impl Default for WaterExclusion {
    fn default() -> Self {
        Self { size: Vec3::new(4.0, 1.6, 1.0) }
    }
}

/// A body of water.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Transform, Visibility)]
pub struct WaterBody {
    pub shape: WaterShape,
    pub waves: Waves,
    pub look: WaterLook,
    /// Rivers: how fast the water goes along the path, m/s.
    pub flow_speed: f32,
}

impl Default for WaterBody {
    fn default() -> Self {
        Self::ocean()
    }
}

impl WaterBody {
    pub fn ocean() -> Self {
        Self { shape: WaterShape::Ocean, waves: Waves::default(), look: WaterLook::default(), flow_speed: 0.0 }
    }

    /// A lake: short fetch, small waves.
    pub fn lake() -> Self {
        Self {
            shape: WaterShape::Lake,
            waves: Waves { wind_speed: 5.0, fetch: 2.0, swell_height: 0.0, choppiness: 0.5, quality: WaveQuality::Medium, ..default() },
            look: WaterLook { tint: Color::srgb(0.35, 0.75, 0.7), clarity: 6.0, color: Color::srgb(0.02, 0.09, 0.08), ..default() },
            flow_speed: 0.0,
        }
    }

    /// A river: ripples only, carried by the flow.
    pub fn river() -> Self {
        Self {
            shape: WaterShape::River,
            waves: Waves { wind_speed: 3.0, fetch: 0.5, swell_height: 0.0, choppiness: 0.3, quality: WaveQuality::Low, ..default() },
            look: WaterLook { tint: Color::srgb(0.55, 0.7, 0.55), clarity: 3.0, color: Color::srgb(0.05, 0.09, 0.06), ..default() },
            flow_speed: 1.5,
        }
    }
}

/// What a water body is.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum WaterShape {
    /// Unbounded, at the entity's height.
    #[default]
    Ocean,
    /// The inside of a closed spline, at the entity's height.
    Lake,
    /// Along an open spline, as wide and as high as its points.
    River,
}

/// Where the wind of the waves comes from.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum WindSource {
    /// The weather of the level; the body's own numbers without weather.
    #[default]
    FromWeather,
    /// The body's own wind speed and direction.
    Own,
}

/// How many samples per side the waves of a body have on the GPU.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum WaveQuality {
    /// 64², for small or far water.
    Low,
    /// 128².
    Medium,
    /// 256², the open sea.
    #[default]
    High,
}

impl WaveQuality {
    pub fn size(self) -> u32 {
        match self {
            Self::Low => 64,
            Self::Medium => 128,
            Self::High => 256,
        }
    }
}

/// The waves of a body.
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default)]
pub struct Waves {
    pub wind: WindSource,
    /// m/s at 10 m over the water: 3 a ripple, 10 a fresh breeze, 20 a gale.
    pub wind_speed: f32,
    /// Where the wind blows to, degrees from forward (+X) towards right.
    pub wind_direction: f32,
    /// How far the wind has blown over open water, km: a lake 1–5, the
    /// open sea hundreds.
    pub fetch: f32,
    /// 0: waves line up with the wind; 1: a confused sea.
    pub spread: f32,
    /// Height of the swell from far storms, metres.
    pub swell_height: f32,
    pub swell_direction: f32,
    /// Crest to crest, metres.
    pub swell_length: f32,
    /// Sharp crests and flat troughs.
    pub choppiness: f32,
    /// Depth of the water for the shape of the waves, metres.
    pub depth: f32,
    /// Multiplies the height of every wave.
    pub scale: f32,
    /// Seconds the sea takes to follow a change of wind.
    pub response_time: f32,
    /// Foam on breaking crests, 0–2.
    pub foam: f32,
    pub quality: WaveQuality,
    /// The same seed gives the same sea.
    pub seed: u32,
    /// Waves written by hand, added to the spectrum (at most 8).
    pub gerstner: Vec<GerstnerWave>,
}

impl Default for Waves {
    fn default() -> Self {
        let core = WaveSettings::default();
        Self {
            wind: WindSource::FromWeather,
            wind_speed: core.wind_speed,
            wind_direction: core.wind_direction,
            fetch: core.fetch,
            spread: core.spread,
            swell_height: core.swell_height,
            swell_direction: core.swell_direction,
            swell_length: core.swell_length,
            choppiness: core.choppiness,
            depth: core.depth,
            scale: 1.0,
            response_time: 60.0,
            foam: 1.0,
            quality: WaveQuality::High,
            seed: core.seed,
            gerstner: Vec::new(),
        }
    }
}

/// A wave written by hand.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Default)]
pub struct GerstnerWave {
    /// Where it goes, degrees.
    pub direction: f32,
    /// Crest to crest, metres.
    pub length: f32,
    /// Trough to crest, metres.
    pub height: f32,
    /// 0 round, 1 as sharp as it gets.
    pub sharpness: f32,
    /// Shift along the wave, 0–1.
    pub phase: f32,
}

impl Default for GerstnerWave {
    fn default() -> Self {
        let g = Gerstner::default();
        Self { direction: g.direction, length: g.length, height: g.height, sharpness: g.sharpness, phase: g.phase }
    }
}

impl From<&GerstnerWave> for Gerstner {
    fn from(w: &GerstnerWave) -> Self {
        Gerstner { direction: w.direction, length: w.length, height: w.height, sharpness: w.sharpness, phase: w.phase }
    }
}

/// How the water looks.
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default)]
pub struct WaterLook {
    /// The colour light keeps as it goes through the water: blue for the
    /// sea, green for a lake, brown for a muddy river.
    pub tint: Color,
    /// How far you can see through the water, metres.
    pub clarity: f32,
    /// The colour of deep water, from the light it scatters back.
    pub color: Color,
    /// Light through thin crests towards the sun.
    pub glow: f32,
    /// The sunlight the waves focus on what lies under them (the bright net
    /// on a sunny sea floor): 0 none, 1 as the waves make it.
    pub caustics: f32,
    /// Roughness of calm water: 0.02 a mirror.
    pub roughness: f32,
    pub foam_color: Color,
    /// Width of the foam along the shore, metres.
    pub shore_foam: f32,
}

impl Default for WaterLook {
    fn default() -> Self {
        Self {
            tint: Color::srgb(0.2, 0.75, 0.9),
            clarity: 12.0,
            color: Color::srgb(0.0, 0.05, 0.08),
            glow: 0.5,
            caustics: 1.0,
            roughness: 0.03,
            foam_color: Color::srgb(0.92, 0.94, 0.96),
            shore_foam: 1.5,
        }
    }
}

impl WaterLook {
    /// Light lost per metre, per channel: what the tint does not keep goes
    /// first, all of it fades within the clarity.
    pub fn absorption(&self) -> Vec3 {
        let tint = self.tint.to_linear();
        let k = 3.0 / self.clarity.max(0.1);
        Vec3::new(0.3 + 2.0 * (1.0 - tint.red), 0.3 + 2.0 * (1.0 - tint.green), 0.3 + 2.0 * (1.0 - tint.blue)) * k
    }

    pub fn scattering(&self) -> Vec3 {
        let c = self.color.to_linear();
        Vec3::new(c.red, c.green, c.blue)
    }
}

/// The wind the weather gives the water: speed (m/s) and where it blows to
/// (degrees). The weather writes it; without weather the bodies use their
/// own numbers.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct LevelWind(pub Option<(f32, f32)>);

/// The waves of a body as they are now: the spectrum built from the wanted
/// numbers, the CPU field of the query, the GPU textures. Not saved.
#[derive(Component, Default)]
pub struct BodyWaves {
    /// The settings the current spectrum was made from.
    pub built: Option<WaveSettings>,
    /// The wind followed slowly towards the wanted one.
    pub wind: Option<(f32, f32)>,
    pub field: WaveField,
    pub cascades: Vec<Cascade>,
    pub size: u32,
    pub images: Option<(Handle<Image>, Handle<Image>, Handle<Image>)>,
    task: Option<Task<Built>>,
    /// The significant height and peak period of the current spectrum.
    pub height: f32,
    pub period: f32,
}

struct Built {
    settings: WaveSettings,
    size: u32,
    cascades: Vec<Cascade>,
    h0: Vec<[f32; 4]>,
    modes: Modes,
    height: f32,
    period: f32,
}

/// How fast the foam of a breaking crest goes, per second (the turbulence
/// climbing back to the Jacobian): about two seconds of trail.
pub const FOAM_RECOVERY: f32 = 0.5;

/// How many modes the CPU query sums: the waves a boat feels.
pub const CPU_MODES: usize = 192;

/// The cascades of a shape.
pub fn cascades(shape: WaterShape, size: u32) -> Vec<Cascade> {
    let lengths: &[f32] = match shape {
        WaterShape::Ocean => &[CASCADES[0].length, CASCADES[1].length, CASCADES[2].length, CASCADES[3].length],
        WaterShape::Lake => &[63.0, 17.0, 4.7],
        WaterShape::River => &[17.0, 4.7],
    };
    lengths.iter().map(|length| Cascade { length: *length, size }).collect()
}

impl BodyWaves {
    /// Waves made by hand, for tests and tools: this field and nothing to build.
    pub fn with_field(field: WaveField) -> Self {
        Self { field, ..default() }
    }
}

impl Waves {
    /// The core settings with the wind given.
    pub fn settings(&self, wind: (f32, f32)) -> WaveSettings {
        WaveSettings {
            wind_speed: wind.0.max(0.0),
            wind_direction: wind.1,
            fetch: self.fetch.max(0.1),
            spread: self.spread.clamp(0.0, 1.0),
            swell_height: self.swell_height.max(0.0),
            swell_direction: self.swell_direction,
            swell_length: self.swell_length.max(1.0),
            choppiness: self.choppiness.max(0.0),
            depth: self.depth.max(0.5),
            smallest_wave: 0.02,
            scale: self.scale.max(0.0),
            seed: self.seed,
        }
    }

    /// The wind this body wants now.
    pub fn wanted_wind(&self, weather: &LevelWind) -> (f32, f32) {
        match (self.wind, weather.0) {
            (WindSource::FromWeather, Some(wind)) => wind,
            _ => (self.wind_speed, self.wind_direction),
        }
    }
}

/// Two sets of settings close enough not to rebuild the spectrum.
fn close(a: &WaveSettings, b: &WaveSettings) -> bool {
    let rel = |x: f32, y: f32| (x - y).abs() <= 0.02 * x.abs().max(y.abs()).max(0.05);
    rel(a.wind_speed, b.wind_speed)
        && (a.wind_direction - b.wind_direction).abs() < 2.0
        && rel(a.fetch, b.fetch)
        && rel(a.spread, b.spread)
        && rel(a.swell_height, b.swell_height)
        && (a.swell_direction - b.swell_direction).abs() < 2.0
        && rel(a.swell_length, b.swell_length)
        && a.choppiness == b.choppiness
        && rel(a.depth, b.depth)
        && a.scale == b.scale
        && a.seed == b.seed
}

/// Builds the spectrum of each body when its numbers change (in the
/// background), follows the weather's wind, and gives the GPU its waves.
pub(crate) fn update_waves(
    mut commands: Commands,
    mut bodies: Query<
        (Entity, Option<&WaterBody>, Option<&crate::FlowDomain>, Option<&mut BodyWaves>, Option<&mut GpuWaves>),
        Or<(With<WaterBody>, With<crate::FlowDomain>)>,
    >,
    clock: Res<WaterClock>,
    weather: Res<LevelWind>,
    time: Res<Time<Real>>,
    mut images: ResMut<Assets<Image>>,
) {
    let dt = time.delta_secs();
    for (entity, body, domain, waves, gpu) in &mut bodies {
        // A Flow domain has ripples, as a river.
        let (shape, wave_numbers) = match (body, domain) {
            (Some(body), _) => (body.shape, &body.waves),
            (None, Some(domain)) => (WaterShape::River, &domain.ripples),
            (None, None) => continue,
        };
        let Some(mut waves) = waves else {
            commands.entity(entity).try_insert(BodyWaves::default());
            continue;
        };
        let waves = &mut *waves;
        // The sea follows the wind slowly.
        let wanted = wave_numbers.wanted_wind(&weather);
        let wind = match waves.wind {
            None => wanted,
            Some((speed, direction)) => {
                let t = (dt / wave_numbers.response_time.max(0.01)).clamp(0.0, 1.0);
                let turn = ((wanted.1 - direction + 180.0).rem_euclid(360.0)) - 180.0;
                (speed + (wanted.0 - speed) * t, direction + turn * t)
            }
        };
        waves.wind = Some(wind);
        let settings = wave_numbers.settings(wind);
        let size = wave_numbers.quality.size();
        let cascade_list = cascades(shape, size);

        // A finished spectrum replaces the current one.
        if let Some(task) = waves.task.as_mut()
            && let Some(built) = block_on(future::poll_once(task))
        {
            waves.task = None;
            let layers = built.cascades.len() as u32;
            let fresh = waves.images.as_ref().is_none_or(|_| waves.size != built.size || waves.cascades.len() != built.cascades.len());
            if fresh {
                waves.images = Some(GpuWaves::images(&mut images, built.size, layers, &built.h0));
            } else if let Some((h0, _, _)) = &waves.images
                && let Some(mut image) = images.get_mut(h0)
            {
                image.data = Some(bytemuck_cast(&built.h0));
            }
            waves.built = Some(built.settings);
            waves.size = built.size;
            waves.cascades = built.cascades;
            waves.field = WaveField::new(built.modes, Vec::new(), built.settings.choppiness);
            waves.height = built.height;
            waves.period = built.period;
        }

        // Numbers changed: a new spectrum, in the background.
        let stale = match &waves.built {
            None => true,
            Some(built) => !close(built, &settings) || waves.size != size || waves.cascades.len() != cascade_list.len(),
        };
        if stale && waves.task.is_none() {
            waves.task = Some(AsyncComputeTaskPool::get().spawn(async move { build(settings, size, cascades(shape, size)) }));
        }

        // The hand-written waves and the clock apply at once.
        waves.field.gerstner = wave_numbers.gerstner.iter().take(oxide_render::water::MAX_GERSTNER).map(Gerstner::from).collect();
        waves.field.choppiness = waves.built.map_or(settings.choppiness, |b| b.choppiness);
        let Some((h0, displacement, normals)) = waves.images.clone() else { continue };
        let mut lengths = [1.0; 4];
        for (i, cascade) in waves.cascades.iter().take(4).enumerate() {
            lengths[i] = cascade.length;
        }
        // Water time since the last frame: nothing while the clock stands,
        // and nothing when it wraps.
        let delta = gpu.as_ref().map_or(0.0, |gpu| (clock.seconds() - gpu.time).clamp(0.0, 0.25));
        let next = GpuWaves {
            h0,
            displacement,
            normals,
            size: waves.size,
            cascades: waves.cascades.len() as u32,
            lengths,
            time: clock.seconds(),
            depth: settings.depth,
            choppiness: waves.field.choppiness,
            scale: 1.0,
            foam_recovery: FOAM_RECOVERY,
            delta,
        };
        match gpu {
            Some(mut gpu) => *gpu = next,
            None => {
                commands.entity(entity).try_insert(next);
            }
        }
    }
}

fn bytemuck_cast(h0: &[[f32; 4]]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(h0.len() * 16);
    for value in h0 {
        for f in value {
            bytes.extend_from_slice(&f.to_le_bytes());
        }
    }
    bytes
}

fn build(settings: WaveSettings, size: u32, cascades: Vec<Cascade>) -> Built {
    let spectrum = Spectrum::new(settings, &cascades);
    let modes = Modes::largest(&spectrum, CPU_MODES);
    let mut h0 = Vec::with_capacity((size * size) as usize * cascades.len());
    for cascade in &spectrum.cascades {
        h0.extend_from_slice(&cascade.h0);
    }
    let height = settings.significant_height();
    // The peak period: the mode with the most energy.
    let period = modes.omega.first().map_or(0.0, |w| if *w > 0.0 { TAU / w } else { 0.0 });
    Built { settings, size, cascades, h0, modes, height, period }
}

/// The Gerstner waves of a body as the shader adds them.
pub fn shader_gerstner(waves: &[GerstnerWave]) -> Vec<oxide_render::water::ShaderGerstner> {
    waves
        .iter()
        .take(oxide_render::water::MAX_GERSTNER)
        .map(|w| {
            let length = w.length.max(0.01);
            let k = TAU / length;
            let amplitude = w.height * 0.5;
            oxide_render::water::ShaderGerstner {
                direction: Vec2::from_angle(w.direction.to_radians()),
                k,
                amplitude,
                reach: w.sharpness.clamp(0.0, 1.0) / k,
                omega: (GRAVITY * k).sqrt(),
                phase: w.phase * TAU,
            }
        })
        .collect()
}

/// The outline of a lake on the ground, in world space.
pub fn lake_outline(spline: &Spline, transform: &GlobalTransform) -> Vec<Vec2> {
    spline.polyline(8).into_iter().map(|p| transform.transform_point(p).truncate()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_changes_do_not_rebuild_the_sea() {
        let waves = Waves::default();
        let a = waves.settings((10.0, 0.0));
        assert!(close(&a, &waves.settings((10.1, 0.5))));
        assert!(!close(&a, &waves.settings((12.0, 0.0))));
        assert!(!close(&a, &waves.settings((10.0, 15.0))));
    }

    #[test]
    fn murky_water_absorbs_more() {
        let clear = WaterLook::default();
        let murky = WaterLook { clarity: 2.0, ..default() };
        assert!(murky.absorption().min_element() > clear.absorption().max_element() * 0.9);
        // The sea keeps blue: red goes first.
        let a = clear.absorption();
        assert!(a.x > a.y && a.y > a.z);
    }

    #[test]
    fn a_built_spectrum_has_its_layers() {
        let built = build(WaveSettings::default(), 16, cascades(WaterShape::Lake, 16));
        assert_eq!(built.h0.len(), 16 * 16 * 3);
        assert!(built.height > 0.0 && built.period > 0.0);
    }

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(update_waves).initialize(&mut World::new());
    }
}
