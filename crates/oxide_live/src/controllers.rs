//! MIDI and OSC input, named controls and MIDI learn (`docs/live.md`,
//! "Controller").
//!
//! MIDI ports (midir) and the OSC socket (rosc over UDP) deliver their
//! messages from their own threads into an [`Inbox`]; once a frame
//! (`PreUpdate`) [`pump_controllers`] moves them into [`Controllers`]:
//!
//! - values by number: CC and notes per channel (0..1), pitch bend (−1..1),
//!   the arguments of the last message at each OSC address;
//! - values by name: a [`ControlMapping`] gives a name to a source
//!   (`cc 1/21`, `note 1/60`, `bend 1`, `/fader/1`); MIDI learn makes one
//!   from the next message that arrives;
//! - MIDI clock, Start, Continue and Stop drive the [`MusicClock`].
//!
//! Mappings are saved in the Content (`live/controls.ron`) when the game runs
//! from a project, so they come back at the next start.

use std::collections::{HashMap, VecDeque};
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use oxide_platform::time::{Duration, Instant};

use bevy::prelude::*;
use oxide_audio::MusicClock;
use oxide_protocol::live::{ControlMapping, ControllerMessage, ControllerState};
use serde::{Deserialize, Serialize};

use crate::LiveSettings;

/// How many recent messages the Live panel sees.
const RECENT: usize = 24;
/// Where mappings are saved, inside the Content.
pub const MAPPINGS_FILE: &str = "live/controls.ron";

/// Where a value comes from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    Cc { channel: u8, number: u8 },
    Note { channel: u8, note: u8 },
    Bend { channel: u8 },
    Osc { address: String, index: u32 },
}

impl Source {
    /// `cc 1/21`, `note 1/60`, `bend 1`, `/address` (or `/address 1`).
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.starts_with('/') {
            let (address, index) = match text.split_once(' ') {
                Some((address, index)) => (address, index.trim().parse().ok()?),
                None => (text, 0),
            };
            return Some(Self::Osc { address: address.to_owned(), index });
        }
        let (kind, rest) = text.split_once(' ')?;
        let numbers: Vec<u8> = rest.split('/').map(|n| n.trim().parse().ok()).collect::<Option<_>>()?;
        match (kind.to_ascii_lowercase().as_str(), numbers.as_slice()) {
            ("cc", [channel, number]) => Some(Self::Cc { channel: *channel, number: *number }),
            ("note", [channel, note]) => Some(Self::Note { channel: *channel, note: *note }),
            ("bend", [channel]) => Some(Self::Bend { channel: *channel }),
            _ => None,
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::Cc { channel, number } => format!("cc {channel}/{number}"),
            Self::Note { channel, note } => format!("note {channel}/{note}"),
            Self::Bend { channel } => format!("bend {channel}"),
            Self::Osc { address, index: 0 } => address.clone(),
            Self::Osc { address, index } => format!("{address} {index}"),
        }
    }
}

/// A raw message from a MIDI or OSC thread.
#[derive(Clone, Debug, PartialEq)]
pub enum RawMessage {
    Midi(Vec<u8>),
    Osc { address: String, args: Vec<f32> },
}

/// Filled by the input threads, emptied once a frame. Every message keeps
/// the instant it arrived: MIDI clock needs the time of each pulse, not the
/// time of the frame that read it.
#[derive(Resource, Clone, Default)]
pub struct Inbox(pub Arc<Mutex<Vec<(RawMessage, Instant)>>>);

impl Inbox {
    pub fn push(&self, message: RawMessage) {
        self.push_at(message, Instant::now());
    }

    pub fn push_at(&self, message: RawMessage, at: Instant) {
        if let Ok(mut queue) = self.0.lock() {
            // A flood of messages while the game is stuck must not eat memory.
            if queue.len() < 8192 {
                queue.push((message, at));
            }
        }
    }
}

/// The game time (seconds of `Time<Real>`) of an instant, given the frame's
/// time `now` and its instant `frame`.
pub fn game_time(now: f64, frame: Instant, at: Instant) -> f64 {
    if at <= frame { now - frame.duration_since(at).as_secs_f64() } else { now + at.duration_since(frame).as_secs_f64() }
}

#[derive(Serialize, Deserialize, Default)]
struct MappingsFile {
    controls: Vec<(String, String)>,
}

/// Values of the controllers and the named controls.
#[derive(Resource, Default)]
pub struct Controllers {
    cc: HashMap<(u8, u8), f32>,
    notes: HashMap<(u8, u8), f32>,
    bend: HashMap<u8, f32>,
    osc: HashMap<String, Vec<f32>>,
    pub mappings: Vec<(String, Source)>,
    /// MIDI learn waits for this name.
    pub learning: Option<String>,
    pub recent: VecDeque<ControllerMessage>,
    pub midi_ports: Vec<String>,
    pub midi_connected: Vec<String>,
    /// MIDI output ports (MIDI clock out), listed with the inputs.
    pub midi_outputs: Vec<String>,
    pub osc_port: Option<u16>,
    pub error: Option<String>,
    /// Where the mappings are saved (the project's Content), if anywhere.
    pub content_dir: Option<PathBuf>,
    mappings_dirty: bool,
    /// Laser frames from the network (`/laser/<name> x y r g b …`), with the
    /// time they arrived. They are not controls: no MIDI learn, not in the
    /// recent messages.
    pub laser_frames: HashMap<String, (Vec<f32>, f64)>,
}

impl Controllers {
    pub fn cc(&self, channel: u8, number: u8) -> f32 {
        self.cc.get(&(channel, number)).copied().unwrap_or(0.0)
    }

    pub fn note(&self, channel: u8, note: u8) -> f32 {
        self.notes.get(&(channel, note)).copied().unwrap_or(0.0)
    }

    pub fn bend(&self, channel: u8) -> f32 {
        self.bend.get(&channel).copied().unwrap_or(0.0)
    }

    pub fn osc(&self, address: &str, index: u32) -> f32 {
        self.osc.get(address).and_then(|args| args.get(index as usize)).copied().unwrap_or(0.0)
    }

    pub fn source(&self, source: &Source) -> f32 {
        match source {
            Source::Cc { channel, number } => self.cc(*channel, *number),
            Source::Note { channel, note } => self.note(*channel, *note),
            Source::Bend { channel } => self.bend(*channel),
            Source::Osc { address, index } => self.osc(address, *index),
        }
    }

    /// Copies of the raw values (CC, notes, bend, OSC).
    #[allow(clippy::type_complexity)]
    pub fn raw_values(&self) -> (HashMap<(u8, u8), f32>, HashMap<(u8, u8), f32>, HashMap<u8, f32>, HashMap<String, Vec<f32>>) {
        (self.cc.clone(), self.notes.clone(), self.bend.clone(), self.osc.clone())
    }

    /// A named control (MIDI learn), 0 if unknown.
    pub fn control(&self, name: &str) -> f32 {
        self.mappings.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or(0.0, |(_, source)| self.source(source))
    }

    pub fn set_mapping(&mut self, name: &str, source: Source) {
        match self.mappings.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            Some(entry) => entry.1 = source,
            None => self.mappings.push((name.to_owned(), source)),
        }
        self.mappings_dirty = true;
    }

    pub fn rename_mapping(&mut self, name: &str, to: &str) -> bool {
        let Some(entry) = self.mappings.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) else { return false };
        entry.0 = to.to_owned();
        self.mappings_dirty = true;
        true
    }

    pub fn remove_mapping(&mut self, name: &str) -> bool {
        let before = self.mappings.len();
        self.mappings.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        self.mappings_dirty |= before != self.mappings.len();
        before != self.mappings.len()
    }

    /// Applies one message: values, MIDI learn, clock. `now` in seconds.
    pub fn receive(&mut self, message: &RawMessage, now: f64, clock: Option<&mut MusicClock>) {
        let mut learned: Option<Source> = None;
        match message {
            RawMessage::Midi(bytes) => {
                let Some(&status) = bytes.first() else { return };
                match status {
                    0xF8 => {
                        if let Some(clock) = clock {
                            clock.midi_pulse(now);
                        }
                        return;
                    }
                    0xFA => {
                        if let Some(clock) = clock {
                            clock.midi_start();
                        }
                    }
                    0xFB => {
                        if let Some(clock) = clock {
                            clock.midi_continue();
                        }
                    }
                    0xFC => {
                        if let Some(clock) = clock {
                            clock.midi_stop();
                        }
                    }
                    0xF2 => {
                        let position = u16::from(bytes.get(1).copied().unwrap_or(0) & 0x7F) | (u16::from(bytes.get(2).copied().unwrap_or(0) & 0x7F) << 7);
                        if let Some(clock) = clock {
                            clock.midi_song_position(position);
                        }
                        self.remember(ControllerMessage { kind: "midi".into(), source: format!("song position {position}"), value: 0.0, time: now });
                        return;
                    }
                    0xFE | 0xFF => return,
                    _ => {}
                }
                if let Some(name) = match status {
                    0xFA => Some("start"),
                    0xFB => Some("continue"),
                    0xFC => Some("stop"),
                    _ => None,
                } {
                    self.remember(ControllerMessage { kind: "midi".into(), source: name.into(), value: 0.0, time: now });
                    return;
                }
                if status >= 0xF0 {
                    return;
                }
                let channel = (status & 0x0F) + 1;
                let data = |i: usize| bytes.get(i).copied().unwrap_or(0);
                let (source, value) = match status & 0xF0 {
                    0xB0 => {
                        let value = f32::from(data(2)) / 127.0;
                        self.cc.insert((channel, data(1)), value);
                        (Some(Source::Cc { channel, number: data(1) }), value)
                    }
                    0x90 if data(2) > 0 => {
                        let value = f32::from(data(2)) / 127.0;
                        self.notes.insert((channel, data(1)), value);
                        (Some(Source::Note { channel, note: data(1) }), value)
                    }
                    0x80 | 0x90 => {
                        self.notes.insert((channel, data(1)), 0.0);
                        (Some(Source::Note { channel, note: data(1) }), 0.0)
                    }
                    0xE0 => {
                        let raw = i32::from(data(1)) | (i32::from(data(2)) << 7);
                        let value = ((raw - 8192) as f32 / 8192.0).clamp(-1.0, 1.0);
                        self.bend.insert(channel, value);
                        (Some(Source::Bend { channel }), value)
                    }
                    _ => (None, 0.0),
                };
                let label = match &source {
                    Some(source) => source.text(),
                    None => format!("{:02X}", status),
                };
                self.remember(ControllerMessage { kind: "midi".into(), source: label, value, time: now });
                // Learn from moves and presses, not from releases.
                if value != 0.0 || matches!(source, Some(Source::Cc { .. })) {
                    learned = source;
                }
            }
            RawMessage::Osc { address, args } if address.starts_with("/laser/") => {
                let name = address.trim_start_matches("/laser/").to_owned();
                self.laser_frames.insert(name, (args.clone(), now));
                return;
            }
            RawMessage::Osc { address, args } => {
                self.osc.insert(address.clone(), args.clone());
                let value = args.first().copied().unwrap_or(0.0);
                self.remember(ControllerMessage { kind: "osc".into(), source: address.clone(), value, time: now });
                learned = Some(Source::Osc { address: address.clone(), index: 0 });
            }
        }
        if let (Some(name), Some(source)) = (self.learning.clone(), learned) {
            info!("MIDI learn: control {name:?} is {}", source.text());
            self.set_mapping(&name, source);
            self.learning = None;
        }
    }

    fn remember(&mut self, message: ControllerMessage) {
        self.recent.push_front(message);
        self.recent.truncate(RECENT);
    }

    pub fn state(&self) -> ControllerState {
        ControllerState {
            available: true,
            midi_ports: self.midi_ports.clone(),
            midi_connected: self.midi_connected.clone(),
            osc_port: self.osc_port,
            recent: self.recent.iter().cloned().collect(),
            mappings: self
                .mappings
                .iter()
                .map(|(name, source)| ControlMapping { name: name.clone(), source: source.text(), value: self.source(source) })
                .collect(),
            learning: self.learning.clone(),
            error: self.error.clone(),
            midi_outputs: self.midi_outputs.clone(),
            ..Default::default()
        }
    }

    pub fn load_mappings(&mut self) {
        let Some(dir) = &self.content_dir else { return };
        let Ok(text) = std::fs::read_to_string(dir.join(MAPPINGS_FILE)) else { return };
        match ron::from_str::<MappingsFile>(&text) {
            Ok(file) => {
                self.mappings = file.controls.iter().filter_map(|(name, source)| Some((name.clone(), Source::parse(source)?))).collect();
            }
            Err(err) => warn!("{MAPPINGS_FILE}: {err}"),
        }
    }

    fn save_mappings(&mut self) {
        self.mappings_dirty = false;
        let Some(dir) = &self.content_dir else { return };
        let file = MappingsFile { controls: self.mappings.iter().map(|(name, source)| (name.clone(), source.text())).collect() };
        let text = ron::ser::to_string_pretty(&file, ron::ser::PrettyConfig::default()).unwrap_or_default();
        let path = dir.join(MAPPINGS_FILE);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(err) = std::fs::write(&path, text) {
            warn!("{}: {err}", path.display());
        }
    }
}

/// Open MIDI connections and the OSC thread. Not `Send`-safe everywhere, so
/// kept behind a mutex.
#[derive(Resource, Default)]
pub struct InputPorts {
    midi: Mutex<Vec<(String, MidiConnection)>>,
    osc: Option<OscThread>,
}

/// An open MIDI input. midir delivers messages on its own thread; the game
/// only keeps the connection to close it.
struct MidiConnection(#[allow(dead_code)] midir::MidiInputConnection<()>);

// SAFETY: the connection is only dropped (closed) by the game, behind the
// mutex of `InputPorts`; WinMM input handles can be closed from any thread.
unsafe impl Send for MidiConnection {}

struct OscThread {
    port: u16,
    stop: Arc<AtomicBool>,
}

impl Drop for OscThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Names of the MIDI input ports of the machine.
pub fn midi_port_names() -> Result<Vec<String>, String> {
    let input = midir::MidiInput::new("OxideEngine").map_err(|err| err.to_string())?;
    Ok(input.ports().iter().filter_map(|port| input.port_name(port).ok()).collect())
}

impl InputPorts {
    /// Opens the ports whose name contains one of `wanted` (all of them with
    /// `all`), closing the others.
    pub fn connect_midi(&mut self, wanted: &[String], all: bool, inbox: &Inbox) -> Result<Vec<String>, String> {
        let mut connections = self.midi.lock().map_err(|_| "MIDI lock poisoned".to_owned())?;
        connections.clear();
        let names = midi_port_names()?;
        let mut errors = Vec::new();
        for name in names {
            let lower = name.to_ascii_lowercase();
            if !all && !wanted.iter().any(|w| !w.is_empty() && lower.contains(&w.to_ascii_lowercase())) {
                continue;
            }
            let mut input = match midir::MidiInput::new("OxideEngine") {
                Ok(input) => input,
                Err(err) => {
                    errors.push(err.to_string());
                    continue;
                }
            };
            // MIDI clock is needed; active sensing is noise.
            input.ignore(midir::Ignore::ActiveSense);
            let Some(port) = input.ports().into_iter().find(|port| input.port_name(port).is_ok_and(|n| n == name)) else { continue };
            let sink = inbox.clone();
            match input.connect(&port, "oxide-live", move |_, bytes, _| sink.push_at(RawMessage::Midi(bytes.to_vec()), Instant::now()), ()) {
                Ok(connection) => connections.push((name.clone(), MidiConnection(connection))),
                Err(err) => errors.push(format!("{name}: {err}")),
            }
        }
        let connected = connections.iter().map(|(name, _)| name.clone()).collect();
        if errors.is_empty() { Ok(connected) } else { Err(errors.join("; ")) }
    }

    pub fn connected_midi(&self) -> Vec<String> {
        self.midi.lock().map(|c| c.iter().map(|(name, _)| name.clone()).collect()).unwrap_or_default()
    }

    /// Listens for OSC on `port` (0 closes). `lan` listens on every network
    /// interface (phones, other computers) instead of this machine only.
    pub fn listen_osc(&mut self, port: u16, lan: bool, inbox: &Inbox) -> Result<Option<u16>, String> {
        if self.osc.as_ref().is_some_and(|osc| osc.port == port) {
            return Ok(Some(port));
        }
        self.osc = None;
        if port == 0 {
            return Ok(None);
        }
        let address = if lan { ("0.0.0.0", port) } else { ("127.0.0.1", port) };
        let socket = UdpSocket::bind(address).map_err(|err| format!("OSC port {port}: {err}"))?;
        socket.set_read_timeout(Some(Duration::from_millis(100))).map_err(|err| err.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let sink = inbox.clone();
        std::thread::Builder::new()
            .name("oxide-osc".into())
            .spawn(move || {
                let mut buffer = vec![0u8; rosc::decoder::MTU];
                while !flag.load(Ordering::Relaxed) {
                    let Ok((size, _)) = socket.recv_from(&mut buffer) else { continue };
                    if let Ok((_, packet)) = rosc::decoder::decode_udp(&buffer[..size]) {
                        deliver(packet, &sink);
                    }
                }
            })
            .map_err(|err| err.to_string())?;
        self.osc = Some(OscThread { port, stop });
        Ok(Some(port))
    }
}

fn deliver(packet: rosc::OscPacket, inbox: &Inbox) {
    match packet {
        rosc::OscPacket::Message(message) => {
            let args = message
                .args
                .iter()
                .filter_map(|arg| match arg {
                    rosc::OscType::Float(v) => Some(*v),
                    rosc::OscType::Double(v) => Some(*v as f32),
                    rosc::OscType::Int(v) => Some(*v as f32),
                    rosc::OscType::Long(v) => Some(*v as f32),
                    rosc::OscType::Bool(v) => Some(if *v { 1.0 } else { 0.0 }),
                    _ => None,
                })
                .collect();
            inbox.push(RawMessage::Osc { address: message.addr, args });
        }
        rosc::OscPacket::Bundle(bundle) => {
            for packet in bundle.content {
                deliver(packet, inbox);
            }
        }
    }
}

/// `PreUpdate`: messages of the frame into the values, MIDI learn, clock.
pub fn pump_controllers(
    inbox: Res<Inbox>,
    mut controllers: ResMut<Controllers>,
    clock: Option<ResMut<MusicClock>>,
    time: Res<Time<Real>>,
    mut last_save: Local<Option<Instant>>,
) {
    let messages = inbox.0.lock().map(|mut queue| std::mem::take(&mut *queue)).unwrap_or_default();
    let now = time.elapsed_secs_f64();
    let frame = time.last_update().unwrap_or_else(Instant::now);
    let mut clock = clock;
    for (message, at) in &messages {
        controllers.receive(message, game_time(now, frame, *at), clock.as_deref_mut());
    }
    // Mappings reach the disk at most twice a second.
    if controllers.mappings_dirty && last_save.is_none_or(|last| last.elapsed() > Duration::from_millis(500)) {
        controllers.save_mappings();
        *last_save = Some(Instant::now());
    }
}

/// `Startup`: loads the mappings, opens OSC and (if asked) the MIDI ports.
pub fn open_inputs(world: &mut World) {
    let settings = world.get_resource::<LiveSettings>().cloned().unwrap_or_default();
    let inbox = world.resource::<Inbox>().clone();
    let mut errors = Vec::new();
    let ports = midi_port_names().unwrap_or_else(|err| {
        errors.push(err);
        Vec::new()
    });
    let mut inputs = world.remove_resource::<InputPorts>().unwrap_or_default();
    let osc = match inputs.listen_osc(settings.osc_port, settings.osc_lan, &inbox) {
        Ok(port) => port,
        Err(err) => {
            errors.push(err);
            None
        }
    };
    if settings.midi_autoconnect
        && let Err(err) = inputs.connect_midi(&[], true, &inbox)
    {
        errors.push(err);
    }
    let connected = inputs.connected_midi();
    world.insert_resource(inputs);
    let outputs = crate::clock_out::midi_output_names().unwrap_or_default();
    let mut controllers = world.resource_mut::<Controllers>();
    controllers.load_mappings();
    controllers.midi_ports = ports;
    controllers.midi_outputs = outputs;
    controllers.midi_connected = connected;
    controllers.osc_port = osc;
    if !errors.is_empty() {
        let error = errors.join("; ");
        warn!("live inputs: {error}");
        controllers.error = Some(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_round_trip() {
        for text in ["cc 1/21", "note 10/60", "bend 2", "/fader/1", "/xy 1"] {
            assert_eq!(Source::parse(text).unwrap().text(), text);
        }
        assert!(Source::parse("cc 1").is_none());
        assert!(Source::parse("pad 1/2").is_none());
    }

    #[test]
    fn midi_values_and_learn() {
        let mut controllers = Controllers::default();
        controllers.receive(&RawMessage::Midi(vec![0xB0, 21, 127]), 1.0, None);
        assert_eq!(controllers.cc(1, 21), 1.0);
        controllers.receive(&RawMessage::Midi(vec![0x91, 60, 64]), 1.1, None);
        assert!((controllers.note(2, 60) - 64.0 / 127.0).abs() < 1e-6);
        controllers.receive(&RawMessage::Midi(vec![0x81, 60, 0]), 1.2, None);
        assert_eq!(controllers.note(2, 60), 0.0);
        controllers.receive(&RawMessage::Midi(vec![0xE0, 0x00, 0x40]), 1.3, None);
        assert_eq!(controllers.bend(1), 0.0);
        // Learn: the next CC becomes "Filter".
        controllers.learning = Some("Filter".into());
        controllers.receive(&RawMessage::Midi(vec![0xB2, 74, 32]), 2.0, None);
        assert!(controllers.learning.is_none());
        assert!((controllers.control("filter") - 32.0 / 127.0).abs() < 1e-6);
        assert_eq!(controllers.state().mappings[0].source, "cc 3/74");
        assert_eq!(controllers.recent.front().unwrap().source, "cc 3/74");
    }

    #[test]
    fn osc_values_and_learn() {
        let mut controllers = Controllers { learning: Some("xfade".into()), ..default() };
        controllers.receive(&RawMessage::Osc { address: "/mix/x".into(), args: vec![0.25, 0.75] }, 0.0, None);
        assert_eq!(controllers.osc("/mix/x", 1), 0.75);
        assert_eq!(controllers.control("xfade"), 0.25);
    }

    #[test]
    fn midi_clock_drives_the_clock() {
        let mut controllers = Controllers::default();
        let mut clock = MusicClock::default();
        controllers.receive(&RawMessage::Midi(vec![0xFA]), 0.0, Some(&mut clock));
        assert_eq!(clock.source, oxide_protocol::live::ClockSource::MidiClock);
        // The first pulse after Start is the first beat.
        for i in 0..25 {
            controllers.receive(&RawMessage::Midi(vec![0xF8]), 0.02 * f64::from(i + 1), Some(&mut clock));
        }
        clock.advance(0.0, 0.5, None, None);
        assert!((clock.beats() - 1.0).abs() < 1e-6, "{}", clock.beats());
        assert!((clock.bpm - 125.0).abs() < 0.5, "{}", clock.bpm);
        // Stop, Song Position (bar 2 = 16 sixteenths), Continue.
        controllers.receive(&RawMessage::Midi(vec![0xFC]), 0.6, Some(&mut clock));
        assert!(!clock.playing);
        controllers.receive(&RawMessage::Midi(vec![0xF2, 16, 0]), 0.61, Some(&mut clock));
        assert!((clock.beats() - 4.0).abs() < 1e-9, "{}", clock.beats());
        controllers.receive(&RawMessage::Midi(vec![0xFB]), 0.62, Some(&mut clock));
        assert!(clock.playing);
        let labels: Vec<&str> = controllers.recent.iter().map(|m| m.source.as_str()).collect();
        assert_eq!(labels, ["continue", "song position 16", "stop", "start"]);
    }

    #[test]
    fn messages_keep_their_arrival_time() {
        let frame = Instant::now();
        let before = frame - Duration::from_millis(10);
        assert!((game_time(5.0, frame, before) - 4.99).abs() < 1e-6);
        assert!((game_time(5.0, frame, frame + Duration::from_millis(3)) - 5.003).abs() < 1e-6);
        // Pulses that arrive during one frame keep their spacing.
        let inbox = Inbox::default();
        inbox.push_at(RawMessage::Midi(vec![0xF8]), before);
        inbox.push_at(RawMessage::Midi(vec![0xF8]), frame);
        let times: Vec<f64> = inbox.0.lock().unwrap().iter().map(|(_, at)| game_time(1.0, frame, *at)).collect();
        assert!((times[1] - times[0] - 0.01).abs() < 1e-6);
    }

    #[test]
    fn osc_socket_delivers() {
        let inbox = Inbox::default();
        let mut ports = InputPorts::default();
        // A free port chosen by the system, then reused.
        let port = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        ports.listen_osc(port, false, &inbox).unwrap();
        let packet = rosc::OscPacket::Message(rosc::OscMessage { addr: "/live/knob".into(), args: vec![rosc::OscType::Float(0.5)] });
        let bytes = rosc::encoder::encode(&packet).unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut received = false;
        for _ in 0..50 {
            sender.send_to(&bytes, ("127.0.0.1", port)).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            if inbox.0.lock().unwrap().iter().any(|(m, _)| matches!(m, RawMessage::Osc { address, .. } if address == "/live/knob")) {
                received = true;
                break;
            }
        }
        assert!(received);
    }
}
