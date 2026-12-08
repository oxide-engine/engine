//! Synthesises the test track of the Live demo (no external files, free to
//! redistribute):
//!
//! ```powershell
//! cargo run -p oxide_audio --example gen_live_track -- games/live_demo/Content/audio/live_demo_track.wav
//! ```
//!
//! 120 BPM, 4/4, eight bars (16 s) that loop seamlessly: kick on every beat,
//! snare on 2 and 4, off-beat hi-hats, a side-chained saw bass in eighths,
//! pads on Am–F–C–G and, in the second half, a sixteenth-note arpeggio. The
//! parts sit in different bands on purpose: the low band follows the kick
//! and the bass, the mid band the snare and the pads, the high band the hats
//! and the arpeggio.

use kira::Frame;
use oxide_audio::clip::encode_wav;
use std::f32::consts::TAU;
use std::path::PathBuf;

const RATE: u32 = 44_100;
const BPM: f32 = 120.0;
const BARS: usize = 8;

struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

fn note(midi: f32) -> f32 {
    440.0 * 2f32.powf((midi - 69.0) / 12.0)
}

fn saw(phase: f32) -> f32 {
    2.0 * (phase - phase.floor()) - 1.0
}

/// Adds a sound starting at `start` (seconds), wrapping past the end so the loop is seamless.
fn add(track: &mut [[f32; 2]], start: f32, samples: &[[f32; 2]]) {
    let len = track.len();
    let first = (start * RATE as f32) as usize;
    for (i, sample) in samples.iter().enumerate() {
        let at = (first + i) % len;
        track[at][0] += sample[0];
        track[at][1] += sample[1];
    }
}

fn kick() -> Vec<[f32; 2]> {
    let count = (0.45 * RATE as f32) as usize;
    let mut phase = 0.0f32;
    (0..count)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let freq = 45.0 + 80.0 * (-t * 30.0).exp();
            phase += freq / RATE as f32;
            let body = (TAU * phase).sin() * (-t * 7.0).exp();
            let click = if t < 0.004 { (1.0 - t / 0.004) * 0.6 } else { 0.0 };
            let s = (body + click) * 0.95;
            [s, s]
        })
        .collect()
}

fn snare(noise: &mut Noise) -> Vec<[f32; 2]> {
    let count = (0.3 * RATE as f32) as usize;
    let mut previous = 0.0;
    (0..count)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let white = noise.next();
            // A first-order high-pass: the snare wires, not a rumble.
            let bright = white - previous * 0.6;
            previous = white;
            let tone = (TAU * 190.0 * t).sin() * (-t * 30.0).exp() * 0.5;
            let s = (bright * (-t * 16.0).exp() * 0.45 + tone) * 0.8;
            [s * 0.95, s]
        })
        .collect()
}

fn hat(noise: &mut Noise, length: f32, level: f32) -> Vec<[f32; 2]> {
    let count = (length * 4.0 * RATE as f32) as usize;
    let mut previous = 0.0;
    (0..count)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let white = noise.next();
            let bright = white - previous;
            previous = white;
            let s = bright * (-t / length).exp() * level;
            [s * 0.8, s]
        })
        .collect()
}

fn bass(midi: f32, length: f32) -> Vec<[f32; 2]> {
    let count = (length * RATE as f32) as usize;
    let freq = note(midi);
    let mut low = 0.0f32;
    (0..count)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let raw = saw(freq * t) * 0.6 + saw(freq * 1.005 * t) * 0.4;
            // One-pole low-pass that closes during the note.
            let cutoff = 180.0 + 900.0 * (-t * 12.0).exp();
            let a = 1.0 - (-TAU * cutoff / RATE as f32).exp();
            low += (raw - low) * a;
            let envelope = (t / 0.005).min(1.0) * (-t * 3.0).exp() * (1.0 - (t / length).powi(8));
            let s = low * envelope * 0.55;
            [s, s]
        })
        .collect()
}

fn pad(chord: &[f32], length: f32) -> Vec<[f32; 2]> {
    let count = (length * RATE as f32) as usize;
    (0..count)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let swell = (t / 0.6).min(1.0) * (1.0 - ((t - (length - 0.3)) / 0.3).clamp(0.0, 1.0));
            let mut left = 0.0;
            let mut right = 0.0;
            for (k, midi) in chord.iter().enumerate() {
                let f = note(*midi);
                // Two detuned triangles per note, one on each side.
                let tri = |phase: f32| 1.0 - 4.0 * ((phase - phase.floor()) - 0.5).abs();
                left += tri(f * 0.997 * t + k as f32 * 0.13);
                right += tri(f * 1.003 * t + k as f32 * 0.29);
            }
            let s = 0.07 * swell;
            [left * s, right * s]
        })
        .collect()
}

fn pluck(midi: f32) -> Vec<[f32; 2]> {
    let count = (0.25 * RATE as f32) as usize;
    let f = note(midi);
    (0..count)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let tone = (TAU * f * t).sin() + 0.4 * (TAU * 2.0 * f * t).sin() + 0.2 * (TAU * 3.0 * f * t).sin();
            let s = tone * (-t * 14.0).exp() * 0.09;
            [s * 0.7, s]
        })
        .collect()
}

fn main() {
    let path = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("games/live_demo/Content/audio/live_demo_track.wav"));
    let beat = 60.0 / BPM;
    let beats = BARS * 4;
    let length = beats as f32 * beat;
    let mut track = vec![[0.0f32; 2]; (length * RATE as f32) as usize];
    let mut kicks = vec![[0.0f32; 2]; track.len()];
    let mut noise = Noise(0x1234_5678);

    // Am, F, C, G: two bars each (root for the bass, voicing for the pads).
    let progression: [(f32, [f32; 3]); 4] = [(45.0, [57.0, 60.0, 64.0]), (41.0, [57.0, 60.0, 65.0]), (48.0, [55.0, 60.0, 64.0]), (43.0, [55.0, 59.0, 62.0])];

    let kick = kick();
    let snare = snare(&mut noise);
    for b in 0..beats {
        let t = b as f32 * beat;
        add(&mut kicks, t, &kick);
        if b % 4 == 1 || b % 4 == 3 {
            add(&mut track, t, &snare);
        }
        // Off-beat hats, an open one at the end of every bar.
        let open = b % 4 == 3;
        let hat = hat(&mut noise, if open { 0.09 } else { 0.03 }, if open { 0.16 } else { 0.12 });
        add(&mut track, t + beat * 0.5, &hat);
        let closed = crate::hat(&mut noise, 0.015, 0.05);
        add(&mut track, t, &closed);
    }
    for bar in 0..BARS {
        let (root, chord) = progression[(bar / 2) % 4];
        let start = bar as f32 * 4.0 * beat;
        // Eighth-note bass, an octave jump on the off-beats.
        for eighth in 0..8 {
            let midi = if eighth % 2 == 1 { root + 12.0 } else { root };
            add(&mut track, start + eighth as f32 * beat * 0.5, &bass(midi, beat * 0.45));
        }
        if bar % 2 == 0 {
            add(&mut track, start, &pad(&chord, 8.0 * beat));
        }
        // Arpeggio in the second half.
        if bar >= BARS / 2 {
            for sixteenth in 0..16 {
                let midi = chord[sixteenth % 3] + if sixteenth % 6 >= 3 { 12.0 } else { 0.0 };
                add(&mut track, start + sixteenth as f32 * beat * 0.25, &pluck(midi));
            }
        }
    }
    // Side-chain: everything but the kick ducks a little on each beat (it is
    // what makes "music that pumps"); the kick is added again on top.
    for (i, frame) in track.iter_mut().enumerate() {
        let t = i as f32 / RATE as f32;
        let in_beat = t % beat;
        let duck = 1.0 - 0.35 * (-in_beat * 9.0).exp();
        frame[0] = frame[0] * duck + kicks[i][0];
        frame[1] = frame[1] * duck + kicks[i][1];
    }
    let peak = track.iter().flat_map(|f| [f[0].abs(), f[1].abs()]).fold(0.0f32, f32::max).max(1e-6);
    let gain = 0.89 / peak;
    let frames: Vec<Frame> = track.iter().map(|f| Frame { left: (f[0] * gain).tanh(), right: (f[1] * gain).tanh() }).collect();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("output folder");
    }
    std::fs::write(&path, encode_wav(RATE, &frames)).expect("write the track");
    println!("{}: {:.1} s, {BPM} BPM, {BARS} bars", path.display(), length);
}
