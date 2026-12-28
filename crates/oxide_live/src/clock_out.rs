//! MIDI clock out (`docs/live.md`, "Phase 5 decisions"): other gear (drum
//! machines, a DAW, a lighting console) follows the engine clock.
//!
//! A thread of its own opens the MIDI output port named by the console
//! variable `live.midi_clock_out` and sends, from a snapshot of the
//! [`MusicClock`] the game writes every frame:
//!
//! - 24 pulses per beat (`F8`) at the clock's position and tempo, while the
//!   clock plays;
//! - Start (`FA`) when the clock starts from the first beat, otherwise Song
//!   Position (`F2`, in sixteenths) and Continue (`FB`) on the next
//!   sixteenth, so receivers land on the same beat;
//! - Stop (`FC`) when the clock stops; a jump of the position is Stop, Song
//!   Position and Continue.
//!
//! Nothing is sent while the clock itself follows MIDI clock: the engine is
//! either the master or a follower, and a port wired back to the input would
//! otherwise start itself in a loop.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use oxide_platform::time::{Duration, Instant};

use bevy::prelude::*;
use oxide_audio::MusicClock;
use oxide_audio::clock::MIDI_PPQN;
use oxide_protocol::live::ClockSource;

use crate::LiveSettings;

const START: u8 = 0xFA;
const CONTINUE: u8 = 0xFB;
const STOP: u8 = 0xFC;
const PULSE: u8 = 0xF8;
const SONG_POSITION: u8 = 0xF2;
/// A missing port is looked for again this often.
const RETRY_SECS: f64 = 3.0;

/// The clock as the game saw it at `at`.
#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub bpm: f64,
    pub beats: f64,
    pub at: Instant,
    pub playing: bool,
    pub jumps: u64,
    /// The clock follows MIDI clock in: nothing is sent.
    pub following: bool,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self { bpm: 120.0, beats: 0.0, at: Instant::now(), playing: false, jumps: 0, following: false }
    }
}

impl Snapshot {
    fn beats_at(&self, now: Instant) -> f64 {
        if self.playing { self.beats + now.saturating_duration_since(self.at).as_secs_f64() * self.bpm / 60.0 } else { self.beats }
    }
}

/// What the sender does with a snapshot: pure, so it is tested without ports.
#[derive(Default, Debug)]
pub struct Sender {
    /// The receivers run (after Start or Continue).
    running: bool,
    /// The last pulse sent, in pulses from the first beat.
    pulse: i64,
    jumps: u64,
}

impl Sender {
    /// Messages to send at `now`, and how long to wait before asking again.
    pub fn step(&mut self, snapshot: &Snapshot, now: Instant, out: &mut Vec<Vec<u8>>) -> Duration {
        let idle = Duration::from_millis(10);
        let wanted = snapshot.playing && !snapshot.following;
        if !wanted {
            if self.running {
                out.push(vec![STOP]);
                self.running = false;
            }
            self.jumps = snapshot.jumps;
            return idle;
        }
        let beats = snapshot.beats_at(now);
        let seconds_per_beat = 60.0 / snapshot.bpm.max(1.0);
        if self.running && snapshot.jumps != self.jumps {
            // The position jumped: receivers stop and start again from there.
            out.push(vec![STOP]);
            self.running = false;
        }
        self.jumps = snapshot.jumps;
        if !self.running {
            // Start on a sixteenth, so the receivers' bar lines match ours.
            let sixteenth = (beats * 4.0 - 1e-6).ceil().max(0.0);
            let wait = (sixteenth / 4.0 - beats) * seconds_per_beat;
            if wait > 0.002 {
                return Duration::from_secs_f64(wait.min(0.01));
            }
            if sixteenth == 0.0 {
                out.push(vec![START]);
            } else {
                let position = (sixteenth as u64 % 16_384) as u16;
                out.push(vec![SONG_POSITION, (position & 0x7F) as u8, (position >> 7) as u8]);
                out.push(vec![CONTINUE]);
            }
            // The first pulse after Start or Continue is the position itself.
            out.push(vec![PULSE]);
            self.pulse = (sixteenth * 6.0) as i64;
            self.running = true;
        }
        let due = (beats * MIDI_PPQN).floor() as i64;
        if due - self.pulse > 48 {
            // Far behind (the game hung): catch up without a burst.
            self.pulse = due;
            out.push(vec![PULSE]);
        }
        while self.pulse < due {
            self.pulse += 1;
            out.push(vec![PULSE]);
        }
        let next = (self.pulse + 1) as f64 / MIDI_PPQN;
        let wait = ((next - beats) * seconds_per_beat).clamp(0.0, 0.01);
        Duration::from_secs_f64(wait)
    }
}

struct Shared {
    port: Mutex<String>,
    snapshot: Mutex<Snapshot>,
    /// The port open and the last error.
    status: Mutex<(Option<String>, Option<String>)>,
    stop: AtomicBool,
}

/// MIDI clock out. The thread starts the first time a port is chosen.
#[derive(Resource, Default)]
pub struct ClockOut {
    shared: Option<Arc<Shared>>,
}

impl Drop for ClockOut {
    fn drop(&mut self) {
        if let Some(shared) = &self.shared {
            shared.stop.store(true, Ordering::Relaxed);
        }
    }
}

impl ClockOut {
    fn set_port(&mut self, port: &str) {
        let port = port.trim();
        if port.is_empty() && self.shared.is_none() {
            return;
        }
        let shared = self.shared.get_or_insert_with(|| {
            let shared = Arc::new(Shared {
                port: Mutex::new(String::new()),
                snapshot: Mutex::new(Snapshot::default()),
                status: Mutex::new((None, None)),
                stop: AtomicBool::new(false),
            });
            let thread = shared.clone();
            if let Err(err) = std::thread::Builder::new().name("oxide-midi-clock-out".into()).spawn(move || run(thread)) {
                error!("MIDI clock out thread not started: {err}");
            }
            shared
        });
        if let Ok(mut wanted) = shared.port.lock() {
            *wanted = port.to_owned();
        }
    }

    fn publish(&self, snapshot: Snapshot) {
        if let Some(shared) = &self.shared
            && let Ok(mut current) = shared.snapshot.lock()
        {
            *current = snapshot;
        }
    }

    /// The port open and the last error.
    pub fn status(&self) -> (Option<String>, Option<String>) {
        self.shared.as_ref().and_then(|shared| shared.status.lock().ok().map(|s| s.clone())).unwrap_or_default()
    }
}

/// Names of the MIDI output ports of this computer.
pub fn midi_output_names() -> Result<Vec<String>, String> {
    let output = midir::MidiOutput::new("OxideEngine").map_err(|err| err.to_string())?;
    Ok(output.ports().iter().filter_map(|port| output.port_name(port).ok()).collect())
}

fn connect(wanted: &str) -> Result<(midir::MidiOutputConnection, String), String> {
    let output = midir::MidiOutput::new("OxideEngine").map_err(|err| err.to_string())?;
    let ports: Vec<(String, midir::MidiOutputPort)> =
        output.ports().into_iter().filter_map(|port| Some((output.port_name(&port).ok()?, port))).collect();
    let names: Vec<String> = ports.iter().map(|(name, _)| name.clone()).collect();
    let chosen = oxide_audio::line_in::pick_device(&names, wanted).cloned().ok_or_else(|| format!("MIDI output \"{wanted}\" is not connected."))?;
    let port = ports.into_iter().find(|(name, _)| *name == chosen).map(|(_, port)| port).ok_or("port gone")?;
    let connection = output.connect(&port, "oxide-clock-out").map_err(|err| format!("{chosen}: {err}"))?;
    Ok((connection, chosen))
}

fn run(shared: Arc<Shared>) {
    let mut connection: Option<(midir::MidiOutputConnection, String)> = None;
    let mut sender = Sender::default();
    let mut next_try = Instant::now();
    let mut messages = Vec::new();
    let set_status = |open: Option<String>, error: Option<String>| {
        if let Ok(mut status) = shared.status.lock() {
            *status = (open, error);
        }
    };
    while !shared.stop.load(Ordering::Relaxed) {
        let wanted = shared.port.lock().map(|p| p.clone()).unwrap_or_default();
        if connection.as_ref().is_some_and(|(_, name)| wanted.is_empty() || !name.to_lowercase().contains(&wanted.to_lowercase())) {
            if let Some((mut open, name)) = connection.take() {
                if sender.running {
                    let _ = open.send(&[STOP]);
                }
                info!("MIDI clock out closed ({name})");
            }
            sender = Sender::default();
            set_status(None, None);
            next_try = Instant::now();
        }
        if wanted.is_empty() {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if connection.is_none() {
            if Instant::now() < next_try {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            match connect(&wanted) {
                Ok((open, name)) => {
                    info!("MIDI clock out: {name}");
                    set_status(Some(name.clone()), None);
                    connection = Some((open, name));
                    sender = Sender::default();
                }
                Err(err) => {
                    set_status(None, Some(err));
                    next_try = Instant::now() + Duration::from_secs_f64(RETRY_SECS);
                    continue;
                }
            }
        }
        let snapshot = shared.snapshot.lock().map(|s| *s).unwrap_or_default();
        messages.clear();
        let wait = sender.step(&snapshot, Instant::now(), &mut messages);
        let mut failed = None;
        if let Some((open, name)) = &mut connection {
            for message in &messages {
                if let Err(err) = open.send(message) {
                    failed = Some(format!("{name}: {err}"));
                    break;
                }
            }
        }
        if let Some(error) = failed {
            warn!("MIDI clock out {error}");
            set_status(None, Some(error));
            connection = None;
            next_try = Instant::now() + Duration::from_secs_f64(RETRY_SECS);
        }
        std::thread::sleep(wait.max(Duration::from_micros(500)));
    }
}

/// `PreUpdate`, after the clock: the port from the settings and the clock's
/// snapshot for the thread.
pub fn publish_clock(settings: Res<LiveSettings>, mut out: ResMut<ClockOut>, clock: Option<Res<MusicClock>>, time: Res<Time<Real>>) {
    if settings.is_changed() || (out.shared.is_none() && !settings.midi_clock_out.trim().is_empty()) {
        out.set_port(&settings.midi_clock_out);
    }
    if out.shared.is_none() {
        return;
    }
    let Some(clock) = clock else { return };
    out.publish(Snapshot {
        bpm: clock.bpm,
        beats: clock.beats(),
        at: time.last_update().unwrap_or_else(Instant::now),
        playing: clock.playing,
        jumps: clock.jumps,
        following: clock.source == ClockSource::MidiClock,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the sender for `seconds` from `start`, returning each message with its time.
    fn play(sender: &mut Sender, snapshot: &Snapshot, start: Instant, seconds: f64) -> Vec<(f64, Vec<u8>)> {
        let mut now = start;
        let mut sent = Vec::new();
        let mut out = Vec::new();
        while now.duration_since(start).as_secs_f64() < seconds {
            out.clear();
            let wait = sender.step(snapshot, now, &mut out);
            let t = now.duration_since(snapshot.at).as_secs_f64();
            sent.extend(out.drain(..).map(|m| (t, m)));
            now += wait.max(Duration::from_micros(500));
        }
        sent
    }

    #[test]
    fn starts_on_the_first_beat_and_pulses_at_the_tempo() {
        let at = Instant::now();
        let snapshot = Snapshot { bpm: 120.0, beats: 0.0, at, playing: true, jumps: 0, following: false };
        let mut sender = Sender::default();
        let sent = play(&mut sender, &snapshot, at, 2.0);
        assert_eq!(sent[0].1, vec![START]);
        let pulses: Vec<f64> = sent.iter().filter(|(_, m)| m[0] == PULSE).map(|(t, _)| *t).collect();
        // 120 BPM: 48 pulses a second, plus the one at the start.
        assert!((pulses.len() as i64 - 97).abs() <= 1, "{} pulses", pulses.len());
        for (i, t) in pulses.iter().enumerate() {
            assert!((t - i as f64 / 48.0).abs() < 0.002, "pulse {i} at {t}");
        }
    }

    #[test]
    fn continues_from_a_sixteenth_and_stops() {
        let at = Instant::now();
        // Beat 10.1: the next sixteenth is 10.25 (sixteenth 41).
        let snapshot = Snapshot { bpm: 120.0, beats: 10.1, at, playing: true, jumps: 3, following: false };
        let mut sender = Sender::default();
        let sent = play(&mut sender, &snapshot, at, 0.2);
        assert_eq!(sent[0].1, vec![SONG_POSITION, 41, 0]);
        assert_eq!(sent[1].1, vec![CONTINUE]);
        assert!((sent[0].0 - 0.075).abs() < 0.003, "waits for the sixteenth: {}", sent[0].0);
        // A jump: stop, then the new position.
        let jumped = Snapshot { beats: 0.0, jumps: 4, at: at + Duration::from_millis(200), ..snapshot };
        let sent = play(&mut sender, &jumped, jumped.at, 0.05);
        assert_eq!(sent[0].1, vec![STOP]);
        assert_eq!(sent[1].1, vec![START]);
        // Stopped clock: Stop once, then silence.
        let stopped = Snapshot { playing: false, ..jumped };
        let sent = play(&mut sender, &stopped, jumped.at, 0.1);
        assert_eq!(sent.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>(), vec![vec![STOP]]);
    }

    #[test]
    fn silent_while_following_midi_clock() {
        let at = Instant::now();
        let snapshot = Snapshot { bpm: 120.0, beats: 0.0, at, playing: true, jumps: 0, following: true };
        assert!(play(&mut Sender::default(), &snapshot, at, 0.5).is_empty());
    }
}
