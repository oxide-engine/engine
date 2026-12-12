//! Preview of the sounds of the Content Browser and of the waveform editor,
//! played by the editor itself (also without a game).
//!
//! A thread of its own has the manager of kira and decodes the source file of
//! the Content: the thread of the interface only sends commands and reads what
//! is playing.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use kira::sound::PlaybackState;
use kira::sound::static_sound::{StaticSoundData, StaticSoundHandle, StaticSoundSettings};
use kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle};
use kira::sound::FromFileError;
use kira::{AudioManager, AudioManagerSettings, DefaultBackend, Frame, Tween};

/// Above this size the file is streamed (as in the game).
const STREAM_ABOVE_BYTES: u64 = 1 << 20;

enum Command {
    Play { logical: String, file: PathBuf },
    /// Samples made by the waveform editor: from `at` seconds, repeating `region`.
    PlaySamples { logical: String, sound: oxide_wave::Sound, at: f64, region: Option<(f64, f64)> },
    Stop,
}

/// Cosa suona adesso.
#[derive(Clone, Debug, PartialEq)]
pub struct NowPlaying {
    /// Percorso nel Content.
    pub path: String,
    pub duration: Option<Duration>,
    pub started: Instant,
}

#[derive(Default)]
struct Shared {
    playing: Option<NowPlaying>,
    error: Option<String>,
    /// Where the sound is, in seconds, when it was last read.
    position: Option<(f64, Instant)>,
}

struct Preview {
    commands: Mutex<Sender<Command>>,
    shared: Arc<Mutex<Shared>>,
}

fn preview() -> &'static Preview {
    static PREVIEW: OnceLock<Preview> = OnceLock::new();
    PREVIEW.get_or_init(|| {
        let (sender, receiver) = channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("audio-preview".into())
            .spawn(move || run(receiver, thread_shared))
            .expect("thread dell'anteprima audio");
        Preview { commands: Mutex::new(sender), shared }
    })
}

/// Suona un file del Content (`logical`), fermando l'anteprima precedente.
pub fn play(logical: &str, file: PathBuf) {
    // Subito "in riproduzione" per l'interfaccia; il thread lo corregge se fallisce.
    preview().shared.lock().unwrap().playing = Some(NowPlaying { path: logical.to_owned(), duration: None, started: Instant::now() });
    let _ = preview().commands.lock().unwrap().send(Command::Play { logical: logical.to_owned(), file });
}

/// Plays samples under the name of a clip, stopping the previous preview.
pub fn play_samples(logical: &str, sound: oxide_wave::Sound, at: f64, region: Option<(f64, f64)>) {
    let duration = Some(Duration::from_secs_f64(sound.duration()));
    {
        let mut shared = preview().shared.lock().unwrap();
        shared.playing = Some(NowPlaying { path: logical.to_owned(), duration, started: Instant::now() });
        shared.position = None;
    }
    let _ = preview().commands.lock().unwrap().send(Command::PlaySamples { logical: logical.to_owned(), sound, at, region });
}

/// Where the sound that plays is, in seconds.
pub fn position() -> Option<f64> {
    let shared = preview().shared.lock().unwrap();
    shared.playing.as_ref()?;
    // The thread reads it a few times a second: in between it goes on.
    shared.position.map(|(seconds, read)| seconds + read.elapsed().as_secs_f64().min(0.1))
}

pub fn stop() {
    preview().shared.lock().unwrap().playing = None;
    let _ = preview().commands.lock().unwrap().send(Command::Stop);
}

/// Se sta suonando `logical` lo ferma, altrimenti lo suona.
pub fn toggle(logical: &str, file: PathBuf) {
    if now_playing().is_some_and(|now| now.path == logical) {
        stop();
    } else {
        play(logical, file);
    }
}

pub fn now_playing() -> Option<NowPlaying> {
    preview().shared.lock().unwrap().playing.clone()
}

/// L'ultimo errore (file illeggibile, nessuna uscita audio).
pub fn last_error() -> Option<String> {
    preview().shared.lock().unwrap().error.clone()
}

enum Voice {
    Static(StaticSoundHandle),
    Streaming(StreamingSoundHandle<FromFileError>),
}

impl Voice {
    fn state(&self) -> PlaybackState {
        match self {
            Self::Static(h) => h.state(),
            Self::Streaming(h) => h.state(),
        }
    }

    fn position(&self) -> f64 {
        match self {
            Self::Static(h) => h.position(),
            Self::Streaming(h) => h.position(),
        }
    }

    fn stop(&mut self) {
        let tween = Tween { duration: Duration::from_millis(40), ..Default::default() };
        match self {
            Self::Static(h) => h.stop(tween),
            Self::Streaming(h) => h.stop(tween),
        }
    }
}

type Started = Result<(Voice, Duration), String>;

/// Starts what a command asks for; the name is the one of the clip.
fn start(manager: &mut AudioManager<DefaultBackend>, command: Command) -> (String, Started) {
    let play_static = |manager: &mut AudioManager<DefaultBackend>, data: StaticSoundData| -> Started {
        let duration = data.duration();
        manager.play(data).map(|handle| (Voice::Static(handle), duration)).map_err(|error| error.to_string())
    };
    match command {
        Command::Play { logical, file } => {
            // With the edits of the waveform editor, as the game plays it.
            let edit = oxide_wave::sidecar::read(&file).ok().flatten().filter(|edit| edit.changes_sound());
            if let Some(edit) = edit
                && let Ok(bytes) = std::fs::read(&file)
                && let Ok(sound) = oxide_wave::Sound::decode(&bytes)
            {
                return start(manager, Command::PlaySamples { logical, sound: oxide_wave::render(&sound, &edit), at: 0.0, region: None });
            }
            let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
            let started = if size > STREAM_ABOVE_BYTES {
                StreamingSoundData::from_file(&file).map_err(|error| error.to_string()).and_then(|data| {
                    let duration = data.duration();
                    manager.play(data).map(|handle| (Voice::Streaming(handle), duration)).map_err(|error| error.to_string())
                })
            } else {
                StaticSoundData::from_file(&file).map_err(|error| error.to_string()).and_then(|data| play_static(manager, data))
            };
            (logical, started)
        }
        Command::PlaySamples { logical, sound, at, region } => {
            let frames: Vec<Frame> = sound.frames.iter().map(|[left, right]| Frame::new(*left, *right)).collect();
            let mut settings = StaticSoundSettings::new().start_position(at);
            if let Some((from, to)) = region {
                settings = settings.loop_region(from..to);
            }
            let data = StaticSoundData { sample_rate: sound.sample_rate, frames: frames.into(), settings, slice: None };
            (logical, play_static(manager, data))
        }
        Command::Stop => unreachable!("handled by the caller"),
    }
}

fn run(commands: Receiver<Command>, shared: Arc<Mutex<Shared>>) {
    let mut manager: Option<AudioManager<DefaultBackend>> = None;
    let mut voice: Option<Voice> = None;
    loop {
        let command = match commands.recv_timeout(Duration::from_millis(if voice.is_some() { 15 } else { 100 })) {
            Ok(command) => Some(command),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        };
        match command {
            Some(Command::Stop) => {
                if let Some(voice) = &mut voice {
                    voice.stop();
                }
                voice = None;
                shared.lock().unwrap().playing = None;
            }
            Some(play) => {
                if let Some(old) = &mut voice {
                    old.stop();
                }
                voice = None;
                if manager.is_none() {
                    match AudioManager::<DefaultBackend>::new(AudioManagerSettings::default()) {
                        Ok(created) => manager = Some(created),
                        Err(err) => {
                            let mut shared = shared.lock().unwrap();
                            shared.error = Some(format!("no audio output: {err}"));
                            shared.playing = None;
                            continue;
                        }
                    }
                }
                let (logical, started) = start(manager.as_mut().expect("made above"), play);
                let mut shared = shared.lock().unwrap();
                shared.position = None;
                match started {
                    Ok((handle, duration)) => {
                        voice = Some(handle);
                        shared.playing = Some(NowPlaying { path: logical, duration: Some(duration), started: Instant::now() });
                        shared.error = None;
                    }
                    Err(err) => {
                        shared.playing = None;
                        shared.error = Some(format!("{logical}: {err}"));
                    }
                }
            }
            None => {}
        }
        match &voice {
            // It ended by itself.
            Some(playing) if playing.state() == PlaybackState::Stopped => {
                voice = None;
                let mut shared = shared.lock().unwrap();
                (shared.playing, shared.position) = (None, None);
            }
            Some(playing) => shared.lock().unwrap().position = Some((playing.position(), Instant::now())),
            None => {}
        }
    }
}
