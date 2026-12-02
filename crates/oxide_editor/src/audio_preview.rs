//! Anteprima dei suoni del Content Browser, suonata dall'editor stesso (anche
//! senza un gioco collegato).
//!
//! Un thread dedicato possiede il manager di kira e decodifica il file
//! sorgente del Content: il thread dell'interfaccia manda solo comandi e legge
//! cosa sta suonando.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use kira::sound::PlaybackState;
use kira::sound::static_sound::{StaticSoundData, StaticSoundHandle};
use kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle};
use kira::sound::FromFileError;
use kira::{AudioManager, AudioManagerSettings, DefaultBackend, Tween};

/// Oltre questa dimensione il file si suona in streaming (come nel gioco).
const STREAM_ABOVE_BYTES: u64 = 1 << 20;

enum Command {
    Play { logical: String, file: PathBuf },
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

    fn stop(&mut self) {
        let tween = Tween { duration: Duration::from_millis(40), ..Default::default() };
        match self {
            Self::Static(h) => h.stop(tween),
            Self::Streaming(h) => h.stop(tween),
        }
    }
}

fn run(commands: Receiver<Command>, shared: Arc<Mutex<Shared>>) {
    let mut manager: Option<AudioManager<DefaultBackend>> = None;
    let mut voice: Option<Voice> = None;
    loop {
        let command = match commands.recv_timeout(Duration::from_millis(100)) {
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
            Some(Command::Play { logical, file }) => {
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
                let manager = manager.as_mut().expect("creato sopra");
                let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                let started = if size > STREAM_ABOVE_BYTES {
                    StreamingSoundData::from_file(&file).map_err(|e| e.to_string()).and_then(|data| {
                        let duration = data.duration();
                        manager.play(data).map(|h| (Voice::Streaming(h), duration)).map_err(|e| e.to_string())
                    })
                } else {
                    StaticSoundData::from_file(&file).map_err(|e| e.to_string()).and_then(|data| {
                        let duration = data.duration();
                        manager.play(data).map(|h| (Voice::Static(h), duration)).map_err(|e| e.to_string())
                    })
                };
                let mut shared = shared.lock().unwrap();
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
        // Finito da solo.
        if voice.as_ref().is_some_and(|v| v.state() == PlaybackState::Stopped) {
            voice = None;
            shared.lock().unwrap().playing = None;
        }
    }
}
