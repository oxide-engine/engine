//! The audio engine: the kira manager and the level meters.
//!
//! Mixing runs in kira's audio thread (cpal/WASAPI), never in the game
//! frame: from the ECS side only commands (positions, volumes, starts) are sent on
//! lock-free queues. Without a sound card (servers, tests, virtual machines) kira's
//! fake backend is used, advanced every frame by the game: the mixer, the
//! VU meters and the end of voices work the same, only nothing is heard.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use kira::backend::mock::{MockBackend, MockBackendSettings};
use kira::effect::{Effect, EffectBuilder};
use kira::info::Info;
use kira::listener::ListenerHandle;
use kira::track::{MainTrackHandle, TrackBuilder, TrackHandle};
use kira::{AudioManager, AudioManagerSettings, DefaultBackend, Frame, ResourceLimitReached};

/// Frequency of the fake backend: low, because nobody listens.
const SILENT_SAMPLE_RATE: u32 = 8_000;
const INTERNAL_BUFFER: usize = 128;

pub(crate) enum Manager {
    Device(AudioManager<DefaultBackend>),
    Silent { manager: AudioManager<MockBackend>, owed_frames: f64 },
}

impl Manager {
    /// The default sound card, or the fake backend. `OXIDE_AUDIO=silent`
    /// forces the latter (tests, servers).
    pub fn new() -> Self {
        let forced_silent = std::env::var("OXIDE_AUDIO").is_ok_and(|v| v.eq_ignore_ascii_case("silent"));
        if !forced_silent {
            let settings = AudioManagerSettings::<DefaultBackend> { internal_buffer_size: INTERNAL_BUFFER, ..Default::default() };
            match AudioManager::<DefaultBackend>::new(settings) {
                Ok(manager) => return Self::Device(manager),
                Err(err) => bevy::log::warn!("no audio output, audio runs silent: {err}"),
            }
        }
        Self::silent()
    }

    pub fn silent() -> Self {
        let settings = AudioManagerSettings::<MockBackend> {
            internal_buffer_size: INTERNAL_BUFFER,
            backend_settings: MockBackendSettings { sample_rate: SILENT_SAMPLE_RATE },
            ..Default::default()
        };
        let mut manager = AudioManager::<MockBackend>::new(settings).expect("the mock backend does not fail");
        manager.backend_mut().on_start_processing();
        Self::Silent { manager, owed_frames: 0.0 }
    }

    pub fn is_device(&self) -> bool {
        matches!(self, Self::Device(_))
    }

    pub fn sample_rate(&self) -> u32 {
        match self {
            // The cpal backend does not expose the frequency: it is that of the
            // default device (usually 48 kHz on Windows).
            Self::Device(_) => default_output_rate().unwrap_or(48_000),
            Self::Silent { .. } => SILENT_SAMPLE_RATE,
        }
    }

    pub fn add_sub_track(&mut self, builder: TrackBuilder) -> Result<TrackHandle, ResourceLimitReached> {
        match self {
            Self::Device(m) => m.add_sub_track(builder),
            Self::Silent { manager, .. } => manager.add_sub_track(builder),
        }
    }

    pub fn add_listener(&mut self) -> Result<ListenerHandle, ResourceLimitReached> {
        let origin = mint::Vector3 { x: 0.0f32, y: 0.0, z: 0.0 };
        let identity = mint::Quaternion { v: mint::Vector3 { x: 0.0f32, y: 0.0, z: 0.0 }, s: 1.0 };
        match self {
            Self::Device(m) => m.add_listener(origin, identity),
            Self::Silent { manager, .. } => manager.add_listener(origin, identity),
        }
    }

    pub fn main_track(&mut self) -> &mut MainTrackHandle {
        match self {
            Self::Device(m) => m.main_track(),
            Self::Silent { manager, .. } => manager.main_track(),
        }
    }

    /// Advances the fake backend by the real time elapsed. With a sound
    /// card it does nothing: it advances by itself.
    pub fn advance(&mut self, seconds: f32) {
        if let Self::Silent { manager, owed_frames } = self {
            *owed_frames += f64::from(seconds.clamp(0.0, 0.25)) * f64::from(SILENT_SAMPLE_RATE);
            let backend = manager.backend_mut();
            while *owed_frames >= INTERNAL_BUFFER as f64 {
                backend.on_start_processing();
                backend.process();
                *owed_frames -= INTERNAL_BUFFER as f64;
            }
        }
    }
}

fn default_output_rate() -> Option<u32> {
    use kira::backend::cpal::cpal::traits::{DeviceTrait, HostTrait};
    let device = kira::backend::cpal::cpal::default_host().default_output_device()?;
    Some(device.default_output_config().ok()?.sample_rate())
}

/// Levels of a bus written by the audio thread and read by the game (VU meter).
/// Peak and RMS per channel, in linear amplitude, with a
/// release of about 300 ms like the VU meters of audio editors.
#[derive(Default, Debug)]
pub struct Meter {
    peak: [AtomicU32; 2],
    rms: [AtomicU32; 2],
}

impl Meter {
    /// `(peak, rms)` per channel, in dBFS (-60 = silence).
    pub fn read_db(&self) -> ([f32; 2], [f32; 2]) {
        let load = |a: &AtomicU32| amplitude_to_db(f32::from_bits(a.load(Ordering::Relaxed)));
        ([load(&self.peak[0]), load(&self.peak[1])], [load(&self.rms[0]), load(&self.rms[1])])
    }
}

pub fn amplitude_to_db(amplitude: f32) -> f32 {
    if amplitude <= 0.001 { -60.0 } else { (20.0 * amplitude.log10()).max(-60.0) }
}

/// The effect that measures: lets the signal through and updates the [`Meter`].
pub(crate) struct MeterBuilder(pub Arc<Meter>);

impl EffectBuilder for MeterBuilder {
    type Handle = ();

    fn build(self) -> (Box<dyn Effect>, Self::Handle) {
        (Box::new(MeterEffect { meter: self.0, peak: [0.0; 2], mean_square: [0.0; 2] }), ())
    }
}

struct MeterEffect {
    meter: Arc<Meter>,
    peak: [f32; 2],
    mean_square: [f32; 2],
}

/// Release time constant, in seconds.
const RELEASE_SECS: f64 = 0.3;

impl Effect for MeterEffect {
    fn process(&mut self, input: &mut [Frame], dt: f64, _info: &Info) {
        if input.is_empty() {
            return;
        }
        let block = dt * input.len() as f64;
        let decay = (-block / RELEASE_SECS).exp() as f32;
        let mut block_peak = [0.0f32; 2];
        let mut sum = [0.0f32; 2];
        for frame in input.iter() {
            block_peak[0] = block_peak[0].max(frame.left.abs());
            block_peak[1] = block_peak[1].max(frame.right.abs());
            sum[0] += frame.left * frame.left;
            sum[1] += frame.right * frame.right;
        }
        for channel in 0..2 {
            self.peak[channel] = block_peak[channel].max(self.peak[channel] * decay);
            let mean = sum[channel] / input.len() as f32;
            self.mean_square[channel] = mean + (self.mean_square[channel] - mean) * decay;
            self.meter.peak[channel].store(self.peak[channel].to_bits(), Ordering::Relaxed);
            self.meter.rms[channel].store(self.mean_square[channel].sqrt().to_bits(), Ordering::Relaxed);
        }
    }
}
