//! Line-in and microphone input (`docs/live.md`, "Phase 5 decisions").
//!
//! kira only plays sound, so the input comes from cpal (the same crate and
//! version kira uses for its output, through `kira::backend::cpal`):
//!
//! - a **supervisor thread** owns the cpal input stream: it finds the device
//!   by name (or takes the system default), opens it, and opens it again when
//!   it fails, is unplugged or stops delivering sound, every
//!   [`RETRY_SECS`] seconds, so a device that comes back is picked up again;
//! - the cpal callback writes stereo frames into a lock-free ring
//!   ([`InputRing`]): no locks and no allocations on the audio threads;
//! - a kira [`Sound`] on the **Line In** bus reads the ring at the mixer's
//!   rate, with a linear resampler that keeps about [`TARGET_LAG_SECS`]
//!   behind the writer (a slight speed-up or slow-down absorbs the drift
//!   between the two sound cards), and applies the input gain;
//! - the Line In bus has the usual analysis tap before its fader, so levels,
//!   bands, onsets and tempo work as on any bus; the fader is the monitor:
//!   silent unless `a.line_in.monitor` is on (a microphone near speakers
//!   would howl).
//!
//! Settings are the console variables `a.line_in.*` ([`LineInSettings`]),
//! saved per machine in `Saved/cvars.toml`: the devices of one computer mean
//! nothing on another.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use oxide_platform::time::{Duration, Instant};

use bevy::prelude::*;
use kira::Frame;
use kira::backend::cpal::cpal;
use kira::info::Info;
use kira::sound::{Sound, SoundData};
use oxide_cvar::{CvarHelp, CvarRange};
pub use oxide_protocol::live::{LINE_IN_BUS, LineInState, LineInStatus};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Stereo frames kept by the ring (power of two): ~340 ms at 48 kHz.
pub const RING_FRAMES: usize = 1 << 14;
/// How far the mixer reads behind the newest input frame.
pub const TARGET_LAG_SECS: f64 = 0.025;
/// A device that failed or is missing is tried again this often.
pub const RETRY_SECS: f64 = 2.0;
/// The device list is read again this often while the input is on.
const LIST_SECS: f64 = 3.0;
/// No new frames for this long while running: the stream is dead.
const STALL_SECS: f64 = 1.5;
/// Names of output devices captured as loopback start with this.
pub const LOOPBACK_PREFIX: &str = "Loopback: ";

/// The line-in settings, as console variables `a.line_in.*`.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource)]
pub struct LineInSettings {
    #[reflect(@CvarHelp("Capture the line-in or microphone into the \"Line In\" bus (analysis; heard only with monitor)."))]
    pub enabled: bool,
    #[reflect(@CvarHelp("Input device by name or part of it; \"Loopback: <output>\" captures what an output plays; empty = the system default input."))]
    pub device: String,
    #[reflect(@CvarRange::new(-20.0, 40.0), @CvarHelp("Input gain in dB, applied before the analysis."))]
    pub gain_db: f32,
    #[reflect(@CvarHelp("Hear the input through the mixer. Beware of feedback with a microphone and speakers; never with a loopback device."))]
    pub monitor: bool,
}

impl Default for LineInSettings {
    fn default() -> Self {
        Self { enabled: false, device: String::new(), gain_db: 0.0, monitor: false }
    }
}

impl LineInSettings {
    /// Whether the chosen device names the loopback of an output ("Loopback", any case).
    pub fn is_loopback(&self) -> bool {
        self.device.trim().to_lowercase().starts_with("loopback")
    }

    /// Monitoring a loopback would play the output into itself.
    pub fn monitoring(&self) -> bool {
        self.monitor && !self.is_loopback()
    }
}

// ---- Ring ----------------------------------------------------------------------

/// Stereo frames from the input callback to the mixer. One writer (the cpal
/// callback); readers keep their own position, so a new reader (the Line In
/// track built again) can start at any time.
pub struct InputRing {
    left: Box<[AtomicU32]>,
    right: Box<[AtomicU32]>,
    written: AtomicUsize,
    /// The first frame of the stream open now: frames before it came from
    /// another device and are never played again.
    start: AtomicUsize,
    sample_rate: AtomicU32,
}

impl Default for InputRing {
    fn default() -> Self {
        Self {
            left: (0..RING_FRAMES).map(|_| AtomicU32::new(0)).collect(),
            right: (0..RING_FRAMES).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicUsize::new(0),
            start: AtomicUsize::new(0),
            sample_rate: AtomicU32::new(0),
        }
    }
}

impl InputRing {
    /// Writes interleaved samples of `channels` channels (mono is doubled,
    /// channels past the second are dropped). Returns the peak.
    pub fn push_interleaved(&self, samples: &[f32], channels: usize, sample_rate: u32) -> f32 {
        let channels = channels.max(1);
        let mut written = self.written.load(Ordering::Relaxed);
        let mut peak = 0.0f32;
        for frame in samples.chunks_exact(channels) {
            let left = frame[0];
            let right = if channels > 1 { frame[1] } else { left };
            peak = peak.max(left.abs()).max(right.abs());
            let index = written % RING_FRAMES;
            self.left[index].store(left.to_bits(), Ordering::Relaxed);
            self.right[index].store(right.to_bits(), Ordering::Relaxed);
            written = written.wrapping_add(1);
        }
        self.sample_rate.store(sample_rate, Ordering::Relaxed);
        self.written.store(written, Ordering::Release);
        peak
    }

    pub fn written(&self) -> usize {
        self.written.load(Ordering::Acquire)
    }

    /// A new stream begins with the next frame written.
    pub fn mark_stream_start(&self) {
        self.start.store(self.written(), Ordering::Release);
    }

    fn stream_start(&self) -> usize {
        self.start.load(Ordering::Acquire)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate.load(Ordering::Relaxed)
    }

    fn frame(&self, index: usize) -> (f32, f32) {
        let index = index % RING_FRAMES;
        (f32::from_bits(self.left[index].load(Ordering::Relaxed)), f32::from_bits(self.right[index].load(Ordering::Relaxed)))
    }
}

/// Reads the ring at the mixer's rate.
#[derive(Default, Debug, Clone)]
pub struct Resampler {
    /// Absolute position in input frames.
    position: f64,
    started: bool,
    /// Generation of the input stream the position belongs to.
    stream: u64,
    /// Ran dry: silent until the input is again `TARGET_LAG_SECS` ahead.
    waiting: bool,
}

impl Resampler {
    /// Fills `out` from `ring`; `dt` is the duration of an output frame.
    /// Silence when nothing arrives.
    pub fn process(&mut self, ring: &InputRing, stream: u64, out: &mut [Frame], dt: f64, gain: f32) {
        let rate = f64::from(ring.sample_rate());
        let written = ring.written();
        if rate <= 0.0 || dt <= 0.0 || written < 2 {
            out.fill(Frame::ZERO);
            return;
        }
        let step = rate * dt;
        let block = step * out.len() as f64;
        let target = (TARGET_LAG_SECS * rate).max(block * 2.0);
        // Start, a new stream or an overrun: jump to the target lag, never
        // before the first frame of the stream open now.
        let first = ring.stream_start().min(written) as f64;
        let lag = written as f64 - self.position;
        if !self.started || self.stream != stream || lag > (RING_FRAMES / 2) as f64 || self.position < first {
            self.position = (written as f64 - target).max(first);
            self.started = true;
            self.stream = stream;
            self.waiting = false;
        }
        // An underrun (or a stream that has just begun): silence until the input
        // is ahead again, instead of playing the last frames over and over.
        let lag = written as f64 - self.position;
        if lag < block {
            self.waiting = true;
        }
        if self.waiting {
            if lag < target {
                out.fill(Frame::ZERO);
                return;
            }
            self.waiting = false;
        }
        // Drift between the two clocks: up to ±1 % faster or slower.
        let error = (written as f64 - self.position - target) / rate;
        let step = step * (1.0 + (error * 0.5).clamp(-0.01, 0.01));
        let newest = written - 1;
        for frame in out.iter_mut() {
            let index = self.position.floor();
            let at = (index as usize).min(newest);
            let next = (at + 1).min(newest);
            let fraction = (self.position - index) as f32;
            let (l0, r0) = ring.frame(at);
            let (l1, r1) = ring.frame(next);
            *frame = Frame { left: (l0 + (l1 - l0) * fraction) * gain, right: (r0 + (r1 - r0) * fraction) * gain };
            self.position = (self.position + step).min(newest as f64);
        }
    }
}

// ---- Shared state ----------------------------------------------------------------

/// What the game wants from the supervisor thread.
#[derive(Default, Clone, Debug, PartialEq)]
struct Wanted {
    enabled: bool,
    device: String,
}

/// What the supervisor thread reports.
#[derive(Default, Clone, Debug)]
struct Report {
    status: LineInStatus,
    message: Option<String>,
    active_device: Option<String>,
    devices: Vec<String>,
    default_device: Option<String>,
    sample_rate: u32,
    channels: u16,
}

/// Shared by the game, the supervisor thread, the cpal callback and the
/// kira sound.
pub struct LineInShared {
    pub ring: InputRing,
    /// Linear gain (f32 bits), read by the kira sound.
    gain: AtomicU32,
    /// Peak of the last callback before the gain (f32 bits), with a release.
    peak: AtomicU32,
    /// Time of the last full-scale sample, in ms since `epoch`.
    clipped_at: AtomicU64,
    /// Grows every time a stream opens: readers jump to the new stream.
    stream: AtomicU64,
    /// Set by the cpal error callback: the stream must be opened again.
    failed: AtomicBool,
    failure: Mutex<Option<String>>,
    stop: AtomicBool,
    refresh: AtomicBool,
    wanted: Mutex<Wanted>,
    report: Mutex<Report>,
    epoch: Instant,
}

impl Default for LineInShared {
    fn default() -> Self {
        Self {
            ring: InputRing::default(),
            gain: AtomicU32::new(1.0f32.to_bits()),
            peak: AtomicU32::new(0),
            clipped_at: AtomicU64::new(u64::MAX),
            stream: AtomicU64::new(0),
            failed: AtomicBool::new(false),
            failure: Mutex::new(None),
            stop: AtomicBool::new(false),
            refresh: AtomicBool::new(true),
            wanted: Mutex::new(Wanted::default()),
            report: Mutex::new(Report::default()),
            epoch: Instant::now(),
        }
    }
}

impl LineInShared {
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }

    pub fn stream(&self) -> u64 {
        self.stream.load(Ordering::Acquire)
    }

    fn millis(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    /// Called by the input callback with interleaved samples.
    fn deliver(&self, samples: &[f32], channels: usize, sample_rate: u32) {
        let peak = self.ring.push_interleaved(samples, channels, sample_rate);
        // About 300 ms of release per 10 ms block.
        let held = f32::from_bits(self.peak.load(Ordering::Relaxed)) * 0.97;
        self.peak.store(peak.max(held).to_bits(), Ordering::Relaxed);
        if peak >= 0.999 {
            self.clipped_at.store(self.millis(), Ordering::Relaxed);
        }
    }

    fn fail(&self, message: String) {
        if let Ok(mut failure) = self.failure.lock() {
            *failure = Some(message);
        }
        self.failed.store(true, Ordering::Release);
    }
}

/// The kira sound that plays the input on the Line In bus.
pub(crate) struct LineInSound {
    shared: Arc<LineInShared>,
    resampler: Resampler,
}

impl LineInSound {
    pub fn new(shared: Arc<LineInShared>) -> Self {
        Self { shared, resampler: Resampler::default() }
    }
}

impl SoundData for LineInSound {
    type Error = ();
    type Handle = ();

    fn into_sound(self) -> Result<(Box<dyn Sound>, Self::Handle), Self::Error> {
        Ok((Box::new(self), ()))
    }
}

impl Sound for LineInSound {
    fn process(&mut self, out: &mut [Frame], dt: f64, _info: &Info) {
        let shared = &self.shared;
        self.resampler.process(&shared.ring, shared.stream(), out, dt, shared.gain());
    }

    fn finished(&self) -> bool {
        self.shared.stop.load(Ordering::Relaxed)
    }
}

// ---- Resource --------------------------------------------------------------------

/// The line-in of the game. The thread starts the first time the input is
/// turned on or its state is asked for (the device list), never in a game
/// that does not use it.
#[derive(Resource, Default)]
pub struct LineIn {
    shared: Option<Arc<LineInShared>>,
}

impl Drop for LineIn {
    fn drop(&mut self) {
        if let Some(shared) = &self.shared {
            shared.stop.store(true, Ordering::Relaxed);
        }
    }
}

impl LineIn {
    /// A line-in fed by code instead of a device (tests, generated input):
    /// no thread, the caller writes into `shared.ring`.
    pub fn with_shared(shared: Arc<LineInShared>) -> Self {
        Self { shared: Some(shared) }
    }

    /// The shared state, starting the supervisor thread if needed.
    pub fn shared(&mut self) -> Arc<LineInShared> {
        if let Some(shared) = &self.shared {
            return shared.clone();
        }
        let shared = Arc::new(LineInShared::default());
        let thread = shared.clone();
        if let Err(err) = std::thread::Builder::new().name("oxide-line-in".into()).spawn(move || supervise(thread)) {
            error!("line-in thread not started: {err}");
        }
        self.shared = Some(shared.clone());
        shared
    }

    /// The shared state only if it exists.
    pub fn existing(&self) -> Option<&Arc<LineInShared>> {
        self.shared.as_ref()
    }

    /// Applies the settings: what to open and the gain.
    pub fn apply(&mut self, settings: &LineInSettings) {
        if !settings.enabled && self.shared.is_none() {
            return;
        }
        let shared = self.shared();
        let gain = 10f32.powf(settings.gain_db.clamp(-20.0, 40.0) / 20.0);
        shared.gain.store(gain.to_bits(), Ordering::Relaxed);
        if let Ok(mut wanted) = shared.wanted.lock() {
            *wanted = Wanted { enabled: settings.enabled, device: settings.device.trim().to_owned() };
        }
    }

    /// Whether the device open now is the loopback of an output (a name typed
    /// without "Loopback" can still pick one).
    pub fn active_is_loopback(&self) -> bool {
        self.existing()
            .and_then(|shared| shared.report.lock().ok().and_then(|r| r.active_device.clone()))
            .is_some_and(|name| name.starts_with(LOOPBACK_PREFIX))
    }

    /// The state for the editor. `refresh` lists the devices again.
    pub fn state(&mut self, settings: &LineInSettings, refresh: bool) -> LineInState {
        let shared = self.shared();
        if refresh {
            shared.refresh.store(true, Ordering::Relaxed);
        }
        let report = shared.report.lock().map(|r| r.clone()).unwrap_or_default();
        let running = report.status == LineInStatus::Running;
        let loopback = report.active_device.as_deref().is_some_and(|name| name.starts_with(LOOPBACK_PREFIX));
        // After the gain: the meter shows what the analysis hears.
        let gain = f32::from_bits(shared.gain.load(Ordering::Relaxed));
        let peak = if running { f32::from_bits(shared.peak.load(Ordering::Relaxed)) * gain } else { 0.0 };
        let clipped = shared.clipped_at.load(Ordering::Relaxed);
        LineInState {
            enabled: settings.enabled,
            device: settings.device.clone(),
            active_device: report.active_device,
            devices: report.devices,
            default_device: report.default_device,
            gain_db: settings.gain_db,
            monitor: settings.monitoring() && !loopback,
            status: if settings.enabled { report.status } else { LineInStatus::Off },
            message: if settings.enabled { report.message } else { None },
            sample_rate: report.sample_rate,
            channels: report.channels,
            input_peak_db: crate::engine::amplitude_to_db(peak),
            clipping: running && clipped != u64::MAX && shared.millis().saturating_sub(clipped) < 1000,
        }
    }
}

/// `PostUpdate`, before the mixer: settings into the line-in.
pub(crate) fn apply_line_in(settings: Res<LineInSettings>, mut line_in: ResMut<LineIn>) {
    if settings.is_changed() || line_in.existing().is_none() {
        line_in.apply(&settings);
    }
}

// ---- Supervisor thread -----------------------------------------------------------

/// An input device found by name.
struct Found {
    device: cpal::Device,
    name: String,
    loopback: bool,
}

fn device_name(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_owned())
}

/// Input devices, then outputs as loopback, and the default input.
fn list_devices(host: &cpal::Host) -> (Vec<String>, Option<String>) {
    let mut names = Vec::new();
    if let Ok(devices) = host.input_devices() {
        names.extend(devices.filter_map(|d| device_name(&d)));
    }
    if let Ok(devices) = host.output_devices() {
        names.extend(devices.filter_map(|d| device_name(&d)).map(|name| format!("{LOOPBACK_PREFIX}{name}")));
    }
    let default = host.default_input_device().as_ref().and_then(device_name);
    (names, default)
}

/// Exact name first (case ignored), then the first name that contains it.
pub fn pick_device<'a>(names: &'a [String], wanted: &str) -> Option<&'a String> {
    let wanted = wanted.trim().to_lowercase();
    names.iter().find(|name| name.to_lowercase() == wanted).or_else(|| names.iter().find(|name| name.to_lowercase().contains(&wanted)))
}

fn find_device(host: &cpal::Host, wanted: &str) -> Option<Found> {
    if wanted.is_empty() {
        // The device that is the default now, opened as itself: cpal's "follow the
        // default" stream goes through ActivateAudioInterfaceAsync, which was seen
        // failing for good (RPC_E_CHANGED_MODE) after a few device changes, while
        // the same device opened by itself kept working. The supervisor follows a
        // change of the default by opening again.
        let default = host.default_input_device()?;
        let name = device_name(&default).unwrap_or_else(|| "Default input".to_owned());
        let device = host
            .input_devices()
            .ok()
            .and_then(|mut devices| devices.find(|d| device_name(d).as_deref() == Some(name.as_str())))
            .unwrap_or(default);
        return Some(Found { device, name, loopback: false });
    }
    let (loopback, wanted) = match wanted.strip_prefix(LOOPBACK_PREFIX) {
        Some(rest) => (true, rest),
        None => (false, wanted),
    };
    let devices: Vec<(String, cpal::Device)> = if loopback {
        host.output_devices().ok()?.filter_map(|d| Some((device_name(&d)?, d))).collect()
    } else {
        host.input_devices().ok()?.filter_map(|d| Some((device_name(&d)?, d))).collect()
    };
    let names: Vec<String> = devices.iter().map(|(name, _)| name.clone()).collect();
    let Some(chosen) = pick_device(&names, wanted).cloned() else {
        // No input by that name: "Loopback" or "Loopback: Speak" without the full prefix.
        let outputs: Vec<String> = host.output_devices().ok()?.filter_map(|d| device_name(&d)).map(|n| format!("{LOOPBACK_PREFIX}{n}")).collect();
        return if loopback { None } else { pick_device(&outputs, wanted).and_then(|name| find_device(host, name)) };
    };
    let device = devices.into_iter().find(|(name, _)| *name == chosen)?.1;
    let name = if loopback { format!("{LOOPBACK_PREFIX}{chosen}") } else { chosen };
    Some(Found { device, name, loopback })
}

fn open_typed<T>(device: &cpal::Device, config: cpal::StreamConfig, shared: &Arc<LineInShared>) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample + 'static,
    f32: cpal::FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let rate = config.sample_rate;
    let data = shared.clone();
    let errors = shared.clone();
    let mut buffer: Vec<f32> = Vec::with_capacity(4096);
    device.build_input_stream::<T, _, _>(
        config,
        move |samples: &[T], _| {
            buffer.clear();
            buffer.extend(samples.iter().map(|s| <f32 as cpal::FromSample<T>>::from_sample_(*s)));
            data.deliver(&buffer, channels, rate);
        },
        move |err: cpal::Error| match err.kind() {
            // The default device changed and the stream followed it.
            cpal::ErrorKind::DeviceChanged => {}
            // A glitch (a block lost or late): the stream goes on, the resampler catches up.
            cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied => {}
            cpal::ErrorKind::DeviceNotAvailable => errors.fail("The input device was disconnected.".to_owned()),
            _ => errors.fail(format!("The input stopped: {err}")),
        },
        Some(Duration::from_secs(3)),
    )
}

fn open_stream(found: &Found, shared: &Arc<LineInShared>) -> Result<(cpal::Stream, u32, u16), String> {
    let supported = if found.loopback { found.device.default_output_config() } else { found.device.default_input_config() };
    let supported = supported.map_err(|err| friendly(&err))?;
    let format = supported.sample_format();
    let config = supported.config();
    let (rate, channels) = (config.sample_rate, config.channels);
    let stream = match format {
        cpal::SampleFormat::F32 => open_typed::<f32>(&found.device, config, shared),
        cpal::SampleFormat::F64 => open_typed::<f64>(&found.device, config, shared),
        cpal::SampleFormat::I16 => open_typed::<i16>(&found.device, config, shared),
        cpal::SampleFormat::I32 => open_typed::<i32>(&found.device, config, shared),
        cpal::SampleFormat::I8 => open_typed::<i8>(&found.device, config, shared),
        cpal::SampleFormat::U8 => open_typed::<u8>(&found.device, config, shared),
        cpal::SampleFormat::U16 => open_typed::<u16>(&found.device, config, shared),
        cpal::SampleFormat::U32 => open_typed::<u32>(&found.device, config, shared),
        other => return Err(format!("The device uses a sample format the engine does not read ({other}).")),
    }
    .map_err(|err| friendly(&err))?;
    stream.play().map_err(|err| friendly(&err))?;
    Ok((stream, rate, channels))
}

/// cpal errors in words for the user.
fn friendly(err: &cpal::Error) -> String {
    match err.kind() {
        cpal::ErrorKind::DeviceNotAvailable => "The input device is not connected.".to_owned(),
        cpal::ErrorKind::DeviceBusy => "The input device is busy (another program uses it exclusively).".to_owned(),
        cpal::ErrorKind::PermissionDenied => {
            "Windows does not let the game use the microphone: Settings > Privacy & security > Microphone.".to_owned()
        }
        _ => format!("The input device could not be opened: {err}"),
    }
}

fn set_report(shared: &LineInShared, change: impl FnOnce(&mut Report)) {
    if let Ok(mut report) = shared.report.lock() {
        change(&mut report);
    }
}

/// The supervisor: opens, watches and reopens the input stream.
fn supervise(shared: Arc<LineInShared>) {
    let host = cpal::default_host();
    let mut stream: Option<cpal::Stream> = None;
    let mut opened = Wanted::default();
    let mut next_try = Instant::now();
    let mut next_list = Instant::now();
    let mut last_written = 0usize;
    let mut last_progress = Instant::now();
    let mut opened_loopback = false;
    while !shared.stop.load(Ordering::Relaxed) {
        let wanted = shared.wanted.lock().map(|w| w.clone()).unwrap_or_default();
        let now = Instant::now();
        // The device list: on request, and every few seconds while the input is on.
        if shared.refresh.swap(false, Ordering::Relaxed) || (wanted.enabled && now >= next_list) {
            let (devices, default) = list_devices(&host);
            set_report(&shared, |report| {
                report.devices = devices;
                report.default_device = default;
            });
            next_list = now + Duration::from_secs_f64(LIST_SECS);
        }
        if !wanted.enabled {
            if stream.take().is_some() {
                info!("line-in closed");
            }
            set_report(&shared, |report| {
                report.status = LineInStatus::Off;
                report.message = None;
                report.active_device = None;
            });
            opened = wanted;
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        // Reasons to open again: another device chosen, an error, no sound, a new default.
        let mut reopen = wanted != opened && stream.is_some();
        if stream.is_some() && wanted.device.is_empty() {
            let report = shared.report.lock().map(|r| (r.default_device.clone(), r.active_device.clone())).unwrap_or_default();
            if let (Some(default), Some(active)) = report {
                if default != active {
                    info!("line-in: the default input is now {default}");
                    reopen = true;
                    next_try = now;
                }
            }
        }
        if stream.is_some() && shared.failed.swap(false, Ordering::AcqRel) {
            let message = shared.failure.lock().ok().and_then(|mut f| f.take()).unwrap_or_else(|| "The input stopped.".to_owned());
            warn!("line-in: {message}");
            set_report(&shared, |report| {
                report.status = LineInStatus::NoDevice;
                report.message = Some(message);
            });
            reopen = true;
            next_try = now + Duration::from_secs_f64(RETRY_SECS);
        }
        // A loopback sends nothing while the computer is silent: that is not a fault.
        if stream.is_some() && !opened_loopback {
            let written = shared.ring.written();
            if written != last_written {
                last_written = written;
                last_progress = now;
            } else if now.duration_since(last_progress).as_secs_f64() > STALL_SECS {
                warn!("line-in: no sound from the device, opening it again");
                set_report(&shared, |report| {
                    report.status = LineInStatus::Error;
                    report.message = Some("The input device stopped sending sound.".to_owned());
                });
                reopen = true;
                next_try = now + Duration::from_secs_f64(RETRY_SECS);
            }
        }
        if reopen {
            stream = None;
        }
        // Another device chosen: open it now, even while waiting to retry the old one.
        if wanted != opened {
            next_try = now;
        }
        if stream.is_none() && now >= next_try {
            set_report(&shared, |report| {
                if report.status == LineInStatus::Off {
                    report.status = LineInStatus::Opening;
                }
            });
            opened = wanted.clone();
            match find_device(&host, &wanted.device) {
                None => {
                    let message = if wanted.device.is_empty() {
                        "This computer has no audio input.".to_owned()
                    } else {
                        format!("\"{}\" is not connected.", wanted.device)
                    };
                    set_report(&shared, |report| {
                        report.status = LineInStatus::NoDevice;
                        report.message = Some(message);
                        report.active_device = None;
                    });
                }
                Some(found) => {
                    shared.failed.store(false, Ordering::Release);
                    shared.ring.mark_stream_start();
                    match open_stream(&found, &shared) {
                        Ok((opened_stream, rate, channels)) => {
                            info!("line-in: {} ({rate} Hz, {channels} channels)", found.name);
                            shared.stream.fetch_add(1, Ordering::AcqRel);
                            // The meter starts from this device, not the last one.
                            shared.peak.store(0f32.to_bits(), Ordering::Relaxed);
                            stream = Some(opened_stream);
                            opened_loopback = found.loopback;
                            last_written = shared.ring.written();
                            last_progress = now;
                            set_report(&shared, |report| {
                                report.status = LineInStatus::Running;
                                report.message = None;
                                report.active_device = Some(found.name.clone());
                                report.sample_rate = rate;
                                report.channels = channels;
                            });
                        }
                        Err(message) => {
                            warn!("line-in {}: {message}", found.name);
                            set_report(&shared, |report| {
                                report.status = LineInStatus::Error;
                                report.message = Some(message);
                                report.active_device = None;
                            });
                        }
                    }
                }
            }
            next_try = now + Duration::from_secs_f64(RETRY_SECS);
            // A missing device may be plugged in: list again with the next try.
            if stream.is_none() {
                next_list = now;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, freq: f32, frames: usize, start: usize) -> Vec<f32> {
        (start..start + frames)
            .flat_map(|i| {
                let v = (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5;
                [v, v]
            })
            .collect()
    }

    #[test]
    fn ring_keeps_stereo_and_doubles_mono() {
        let ring = InputRing::default();
        let peak = ring.push_interleaved(&[0.1, 0.2, 0.3, 0.4], 2, 44_100);
        assert_eq!(ring.written(), 2);
        assert_eq!(ring.frame(1), (0.3, 0.4));
        assert!((peak - 0.4).abs() < 1e-6);
        ring.push_interleaved(&[0.5], 1, 44_100);
        assert_eq!(ring.frame(2), (0.5, 0.5));
        // Channels past the second are dropped.
        ring.push_interleaved(&[0.1, 0.2, 0.9, 0.9], 4, 44_100);
        assert_eq!(ring.frame(3), (0.1, 0.2));
        assert_eq!(ring.sample_rate(), 44_100);
    }

    #[test]
    fn resampler_converts_rate_and_keeps_lag() {
        // 44.1 kHz in, 48 kHz out, in 10 ms input blocks and 128-frame output blocks.
        let ring = InputRing::default();
        let mut resampler = Resampler::default();
        let (in_rate, out_rate) = (44_100u32, 48_000u32);
        let dt = 1.0 / f64::from(out_rate);
        let mut fed = 0usize;
        let mut out = vec![Frame::ZERO; 128];
        let mut produced = Vec::new();
        let mut lags = Vec::new();
        for block in 0..2000 {
            // Input arrives as fast as it is played.
            let due = ((block + 1) as f64 * 128.0 * f64::from(in_rate) * dt) as usize;
            while fed < due {
                ring.push_interleaved(&sine(in_rate, 440.0, 441, fed), 2, in_rate);
                fed += 441;
            }
            resampler.process(&ring, 1, &mut out, dt, 1.0);
            lags.push(ring.written() as f64 - resampler.position);
            if block > 1000 {
                produced.extend(out.iter().map(|f| f.left));
            }
        }
        // The lag settles near the target and never runs dry.
        let late = &lags[1500..];
        let mean = late.iter().sum::<f64>() / late.len() as f64;
        let target = TARGET_LAG_SECS * f64::from(in_rate);
        assert!((mean - target).abs() < target * 0.5, "lag {mean} target {target}");
        // A 440 Hz sine at 48 kHz: count zero crossings over the produced part.
        let crossings = produced.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f64;
        let seconds = produced.len() as f64 / f64::from(out_rate);
        let freq = crossings / seconds;
        assert!((freq - 440.0).abs() < 5.0, "frequency after resampling {freq}");
        let peak = produced.iter().fold(0.0f32, |p, v| p.max(v.abs()));
        assert!((peak - 0.5).abs() < 0.02, "amplitude {peak}");
    }

    #[test]
    fn resampler_is_silent_without_input_and_applies_gain() {
        let ring = InputRing::default();
        let mut resampler = Resampler::default();
        let mut out = vec![Frame { left: 1.0, right: 1.0 }; 64];
        resampler.process(&ring, 0, &mut out, 1.0 / 48_000.0, 1.0);
        assert!(out.iter().all(|f| f.left == 0.0 && f.right == 0.0));
        ring.push_interleaved(&vec![0.25; 4096], 2, 48_000);
        resampler.process(&ring, 0, &mut out, 1.0 / 48_000.0, 2.0);
        assert!(out.iter().all(|f| (f.left - 0.5).abs() < 1e-6));
    }

    #[test]
    fn resampler_never_replays_old_input() {
        let ring = InputRing::default();
        let mut resampler = Resampler::default();
        let dt = 1.0 / 48_000.0;
        let mut out = vec![Frame::ZERO; 128];
        ring.push_interleaved(&vec![0.5; 2 * 4096], 2, 48_000);
        resampler.process(&ring, 1, &mut out, dt, 1.0);
        assert!(out.iter().all(|f| (f.left - 0.5).abs() < 1e-6));
        // The input stops: once the buffer is used up, silence, not a loop.
        for _ in 0..40 {
            resampler.process(&ring, 1, &mut out, dt, 1.0);
        }
        assert!(out.iter().all(|f| f.left == 0.0), "an underrun is silent");
        // Another device opens and sends a little: nothing of the old one.
        ring.mark_stream_start();
        ring.push_interleaved(&vec![-0.25; 2 * 300], 2, 48_000);
        resampler.process(&ring, 2, &mut out, dt, 1.0);
        assert!(out.iter().all(|f| f.left == 0.0 || (f.left + 0.25).abs() < 1e-6), "old input after a new stream");
        ring.push_interleaved(&vec![-0.25; 2 * 2000], 2, 48_000);
        resampler.process(&ring, 2, &mut out, dt, 1.0);
        assert!(out.iter().all(|f| (f.left + 0.25).abs() < 1e-6));
    }

    #[test]
    fn devices_are_picked_by_name() {
        let names = vec!["Microphone (Blue Snowball)".to_owned(), "Line In (Realtek)".to_owned(), "Microphone".to_owned()];
        assert_eq!(pick_device(&names, "microphone").unwrap(), "Microphone");
        assert_eq!(pick_device(&names, "snowball").unwrap(), "Microphone (Blue Snowball)");
        assert!(pick_device(&names, "Focusrite").is_none());
    }

    #[test]
    fn monitoring_a_loopback_is_refused() {
        let settings = LineInSettings { monitor: true, device: format!("{LOOPBACK_PREFIX}Speakers"), ..default() };
        assert!(!settings.monitoring());
        assert!(LineInSettings { monitor: true, ..default() }.monitoring());
        // Typed in part, any case.
        assert!(!LineInSettings { monitor: true, device: "loopback".into(), ..default() }.monitoring());
        // A device opened as a loopback is never monitored, whatever was typed.
        let shared = Arc::new(LineInShared::default());
        shared.report.lock().unwrap().active_device = Some(format!("{LOOPBACK_PREFIX}Speakers"));
        let line_in = LineIn::with_shared(shared);
        assert!(line_in.active_is_loopback());
    }
}
