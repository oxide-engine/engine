//! Genera i suoni della demo e del template (sintesi, niente file esterni):
//!
//! ```powershell
//! cargo run -p oxide_audio --example gen_sounds -- games/gameplay_demo/Content/audio
//! ```
//!
//! - `music.wav`: un giro di quattro accordi (19 s), in loop (più di 1 MiB: suona in streaming);
//! - `step.wav`: un passo (rumore filtrato con un attacco secco);
//! - `coin.wav`: due note brillanti;
//! - `hurt.wav`: un colpo basso;
//! - `alarm.wav`: il cacciatore che avvista;
//! - `hum.wav`: il ronzio del cacciatore, in loop (spaziale, col doppler si sente passare).

use kira::Frame;
use oxide_audio::clip::encode_wav;
use std::f32::consts::TAU;
use std::path::PathBuf;

const RATE: u32 = 22_050;

struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

fn seconds(s: f32) -> usize {
    (s * RATE as f32) as usize
}

fn note(midi: f32) -> f32 {
    440.0 * 2f32.powf((midi - 69.0) / 12.0)
}

fn mono(samples: Vec<f32>) -> Vec<Frame> {
    samples.into_iter().map(|s| Frame { left: s, right: s }).collect()
}

fn music() -> Vec<Frame> {
    // La minore - Fa - Do - Sol, 100 BPM, 4 battute per accordo, ripetuto.
    let beat = 60.0 / 100.0;
    let chords = [[57.0, 60.0, 64.0], [53.0, 57.0, 60.0], [48.0, 52.0, 55.0], [55.0, 59.0, 62.0]];
    let eighth = beat / 2.0;
    // Un giro completo: 16 ottavi per accordo (19,2 s).
    let total = seconds(eighth * 16.0 * chords.len() as f32);
    let mut out = vec![Frame::ZERO; total];
    let mut t_note = 0.0f32;
    let mut step = 0usize;
    while seconds(t_note) < total {
        let chord = chords[(step / 16) % chords.len()];
        // Arpeggio: radice, terza, quinta, ottava.
        let pitch = match step % 4 {
            0 => chord[0] + 12.0,
            1 => chord[1] + 12.0,
            2 => chord[2] + 12.0,
            _ => chord[1] + 24.0,
        };
        let start = seconds(t_note);
        let length = seconds(eighth * 0.95);
        let frequency = note(pitch);
        let pan = if step % 2 == 0 { -0.35 } else { 0.35 };
        for i in 0..length.min(total - start) {
            let t = i as f32 / RATE as f32;
            let envelope = (1.0 - t / (eighth * 0.95)).max(0.0).powi(2);
            let s = ((t * frequency * TAU).sin() + 0.3 * (t * frequency * 2.0 * TAU).sin()) * envelope * 0.16;
            out[start + i].left += s * (1.0 - pan);
            out[start + i].right += s * (1.0 + pan);
        }
        // Basso sulla prima di ogni battuta.
        if step % 8 == 0 {
            let frequency = note(chord[0] - 12.0);
            for i in 0..seconds(beat * 3.8).min(total - start) {
                let t = i as f32 / RATE as f32;
                let envelope = (1.0 - t / (beat * 3.8)).max(0.0);
                let s = (t * frequency * TAU).sin() * envelope * 0.22;
                out[start + i].left += s;
                out[start + i].right += s;
            }
        }
        t_note += eighth;
        step += 1;
    }
    // Dissolvenze minime agli estremi: il loop non schiocca.
    let fade = seconds(0.01);
    for i in 0..fade {
        let k = i as f32 / fade as f32;
        out[i].left *= k;
        out[i].right *= k;
        let j = total - 1 - i;
        out[j].left *= k;
        out[j].right *= k;
    }
    out
}

fn step() -> Vec<Frame> {
    let mut noise = Noise(0x1234_5678);
    let length = seconds(0.12);
    let mut low = 0.0f32;
    mono(
        (0..length)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                low += (noise.next() - low) * 0.18;
                let envelope = (-t * 45.0).exp();
                let thump = (t * 90.0 * TAU).sin() * (-t * 60.0).exp();
                (low * 2.2 + thump * 0.6) * envelope * 0.7
            })
            .collect(),
    )
}

fn coin() -> Vec<Frame> {
    let length = seconds(0.35);
    mono(
        (0..length)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let frequency = if t < 0.07 { note(83.0) } else { note(88.0) };
                let envelope = (-(t - if t < 0.07 { 0.0 } else { 0.07 }) * 9.0).exp();
                ((t * frequency * TAU).sin() + 0.4 * (t * frequency * 3.0 * TAU).sin()) * envelope * 0.35
            })
            .collect(),
    )
}

fn hurt() -> Vec<Frame> {
    let mut noise = Noise(0xdead_beef);
    let length = seconds(0.4);
    mono(
        (0..length)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let frequency = 140.0 * (1.0 - t * 1.5).max(0.3);
                let tone = (t * frequency * TAU).sin();
                (tone * 0.8 + noise.next() * 0.25) * (-t * 9.0).exp() * 0.7
            })
            .collect(),
    )
}

fn alarm() -> Vec<Frame> {
    let length = seconds(0.6);
    mono(
        (0..length)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let frequency = if (t * 10.0) as u32 % 2 == 0 { 880.0 } else { 660.0 };
                let square = if (t * frequency).fract() < 0.5 { 1.0 } else { -1.0 };
                square * 0.12 * (1.0 - t / 0.6)
            })
            .collect(),
    )
}

fn hum() -> Vec<Frame> {
    // Due secondi esatti di periodi interi: il loop è continuo.
    let length = seconds(2.0);
    mono(
        (0..length)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let wobble = 1.0 + 0.3 * (t * 3.0 * TAU).sin();
                ((t * 110.0 * TAU).sin() * 0.5 + (t * 220.0 * TAU).sin() * 0.25 + (t * 330.0 * TAU).sin() * 0.12) * 0.4 * wobble
            })
            .collect(),
    )
}

fn main() {
    let dir: PathBuf = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&dir).expect("cartella di destinazione");
    for (name, frames) in
        [("music.wav", music()), ("step.wav", step()), ("coin.wav", coin()), ("hurt.wav", hurt()), ("alarm.wav", alarm()), ("hum.wav", hum())]
    {
        let bytes = encode_wav(RATE, &frames);
        let path = dir.join(name);
        std::fs::write(&path, &bytes).expect("scrittura del suono");
        println!("{} ({:.1} s, {} KiB)", path.display(), frames.len() as f32 / RATE as f32, bytes.len() / 1024);
    }
}
