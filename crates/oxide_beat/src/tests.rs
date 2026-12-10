//! Synthetic signals with a known answer.

use oxide_protocol::track::SectionKind;

use crate::decode::Audio;

const SR: u32 = 22_050;

struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    }
}

/// Adds a kick (a pitch-dropping sine) at `at` seconds.
fn kick(out: &mut [f32], at: f64, gain: f32) {
    let start = (at * f64::from(SR)) as usize;
    let mut phase = 0.0f32;
    for i in 0..(SR as usize / 4) {
        let t = i as f32 / SR as f32;
        let freq = 50.0 + 90.0 * (-t / 0.03).exp();
        phase += 2.0 * std::f32::consts::PI * freq / SR as f32;
        if let Some(s) = out.get_mut(start + i) {
            *s += gain * phase.sin() * (-t / 0.12).exp();
        }
    }
}

/// Adds a burst of noise (hat, snare) at `at` seconds.
fn hit(out: &mut [f32], at: f64, gain: f32, decay: f32, noise: &mut Noise) {
    let start = (at * f64::from(SR)) as usize;
    let mut previous = 0.0f32;
    for i in 0..(SR as usize / 5) {
        let t = i as f32 / SR as f32;
        let n = noise.next();
        // A first difference: brighter than white noise.
        let bright = n - previous;
        previous = n;
        if let Some(s) = out.get_mut(start + i) {
            *s += gain * bright * (-t / decay).exp();
        }
    }
}

fn silence(seconds: f64) -> Vec<f32> {
    vec![0.0; (seconds * f64::from(SR)) as usize]
}

fn audio(samples: Vec<f32>) -> Audio {
    Audio { samples, sample_rate: SR }
}

#[test]
fn click_track_tempo_and_offset() {
    let (bpm, offset) = (128.0, 0.3);
    let mut out = silence(40.0);
    let mut noise = Noise(1);
    let mut t = offset;
    while t < 39.5 {
        kick(&mut out, t, 0.8);
        hit(&mut out, t, 0.2, 0.01, &mut noise);
        t += 60.0 / bpm;
    }
    let detected = crate::analyze(&audio(out));
    assert!((detected.grid.bpm - bpm).abs() < 0.05, "bpm {}", detected.grid.bpm);
    assert!((detected.grid.first_beat - offset).abs() < 0.015, "first beat {}", detected.grid.first_beat);
    assert!(detected.tempo_confidence > 0.3, "confidence {}", detected.tempo_confidence);
}

#[test]
fn half_and_double_tempo_are_resolved() {
    // Kicks on the beat and hats on every eighth at 140 BPM: the hats must
    // not double the tempo.
    let bpm = 140.0;
    let mut out = silence(30.0);
    let mut noise = Noise(2);
    let mut beat = 0;
    let mut t = 0.11;
    while t < 29.5 {
        kick(&mut out, t, 0.8);
        hit(&mut out, t + 30.0 / bpm, 0.15, 0.015, &mut noise);
        hit(&mut out, t, 0.1, 0.015, &mut noise);
        beat += 1;
        t = 0.11 + f64::from(beat) * 60.0 / bpm;
    }
    let detected = crate::analyze(&audio(out));
    assert!((detected.grid.bpm - bpm).abs() < 0.1, "bpm {}", detected.grid.bpm);
}

#[test]
fn accent_on_beat_one_gives_the_downbeat() {
    // 120 BPM from 0.1 s; the accented beats are the third of the grid
    // (index 2): the bars start there.
    let bpm = 120.0;
    let mut out = silence(40.0);
    let mut noise = Noise(3);
    for k in 0..78 {
        let t = 0.1 + f64::from(k) * 60.0 / bpm;
        let first = k % 4 == 2;
        kick(&mut out, t, if first { 0.9 } else { 0.35 });
        hit(&mut out, t + 0.25, 0.08, 0.02, &mut noise);
        if k % 4 == 0 {
            // Snare on beats 3 of the bar (backbeat), not on beat 1.
            hit(&mut out, t, 0.25, 0.08, &mut noise);
        }
    }
    let audio = audio(out);
    let detected = crate::analyze(&audio);
    {
        let features = crate::features::Features::compute(&audio);
        let cues = crate::downbeat::beat_cues(&features, &detected.grid, audio.duration());
        for (p, c) in crate::downbeat::phase_means(&cues, 4).iter().enumerate() {
            eprintln!("accent phase {p}: kick {:.3} loud {:.3} low {:.3} chord {:.3}", c.kick, c.loud, c.low, c.chord);
        }
    }
    assert!((detected.grid.bpm - bpm).abs() < 0.05, "bpm {}", detected.grid.bpm);
    assert_eq!(detected.grid.downbeat, 2, "confidence {}", detected.downbeat_confidence);
    assert!((detected.grid.first_downbeat() - 1.1).abs() < 0.02);
}

/// A track in the shape of a club tune, 128 BPM, 4-bar phrases:
/// intro 16 bars (kick), break 8 (pad), build 8 (rising noise and a snare
/// roll), drop 16 (kick, bass, hats, noise), break 8, build 8, drop 16,
/// outro 8 (kick).
#[test]
fn build_drop_break_structure() {
    let bpm = 128.0;
    let beat = 60.0 / bpm;
    let bar = beat * 4.0;
    let plan: [(SectionKind, u32); 8] = [
        (SectionKind::Intro, 16),
        (SectionKind::Break, 8),
        (SectionKind::Build, 8),
        (SectionKind::Drop, 16),
        (SectionKind::Break, 8),
        (SectionKind::Build, 8),
        (SectionKind::Drop, 16),
        (SectionKind::Outro, 8),
    ];
    let bars: u32 = plan.iter().map(|(_, n)| n).sum();
    let mut out = silence(f64::from(bars) * bar + 1.0);
    let mut noise = Noise(4);
    let mut start_bar = 0;
    for (kind, length) in plan {
        for b in 0..length {
            let bar_start = f64::from(start_bar + b) * bar;
            let progress = f64::from(b) / f64::from(length);
            for k in 0..4 {
                let t = bar_start + f64::from(k) * beat;
                match kind {
                    SectionKind::Intro | SectionKind::Outro => {
                        kick(&mut out, t, 0.35);
                        hit(&mut out, t + beat / 2.0, 0.04, 0.02, &mut noise);
                    }
                    SectionKind::Drop => {
                        kick(&mut out, t, 0.9);
                        hit(&mut out, t + beat / 2.0, 0.12, 0.03, &mut noise);
                    }
                    SectionKind::Build => {
                        // A snare roll that speeds up, with a noise riser.
                        let hits = if progress < 0.5 { 1 } else { 4 };
                        for h in 0..hits {
                            hit(&mut out, t + f64::from(h) * beat / f64::from(hits), 0.05 + 0.25 * progress as f32, 0.04, &mut noise);
                        }
                    }
                    SectionKind::Break => {}
                }
            }
            // Sustained parts: a pad in breaks and builds, bass and noise in drops.
            let from = (bar_start * f64::from(SR)) as usize;
            let to = ((bar_start + bar) * f64::from(SR)) as usize;
            for i in from..to.min(out.len()) {
                let t = i as f32 / SR as f32;
                let pad = [261.6f32, 329.6, 392.0].iter().map(|f| (2.0 * std::f32::consts::PI * f * t).sin()).sum::<f32>() * 0.03;
                let value = match kind {
                    SectionKind::Break => pad,
                    SectionKind::Build => pad + noise.next() * 0.25 * (progress as f32 + (i - from) as f32 / (to - from) as f32 / length as f32),
                    SectionKind::Drop => {
                        let saw = ((55.0 * t).fract() * 2.0 - 1.0) * 0.25;
                        saw + noise.next() * 0.03
                    }
                    _ => 0.0,
                };
                out[i] += value;
            }
        }
        start_bar += length;
    }
    let audio = audio(out);
    let detected = crate::analyze(&audio);
    {
        let features = crate::features::Features::compute(&audio);
        let bars = crate::sections::bars(&features, &detected.grid, audio.duration());
        let novelty = crate::sections::novelty(&bars);
        let cues = crate::downbeat::beat_cues(&features, &detected.grid, audio.duration());
        for (p, c) in crate::downbeat::phase_means(&cues, 4).iter().enumerate() {
            eprintln!("structure phase {p}: kick {:.3} loud {:.3} low {:.3} chord {:.3}", c.kick, c.loud, c.low, c.chord);
        }
        for (i, bar) in bars.iter().enumerate() {
            eprintln!("{i:3} {:6.1} {:6.1} {:6.1} {:5.3} {:5.2} {:5.2}", bar.loud, bar.low, bar.high, bar.flatness, bar.onsets, novelty[i]);
        }
        eprintln!("boundaries {:?}", crate::sections::boundaries(&novelty));
    }
    assert!((detected.grid.bpm - bpm).abs() < 0.05, "bpm {}", detected.grid.bpm);
    let kinds: Vec<(u32, SectionKind)> = detected.sections.iter().map(|s| (s.bar, s.kind)).collect();
    let expected = vec![
        (0, SectionKind::Intro),
        (16, SectionKind::Break),
        (24, SectionKind::Build),
        (32, SectionKind::Drop),
        (48, SectionKind::Break),
        (56, SectionKind::Build),
        (64, SectionKind::Drop),
        (80, SectionKind::Outro),
    ];
    assert_eq!(kinds, expected, "downbeat {} energy {:?}", detected.grid.downbeat, &detected.energy[..8]);
    // The energy curve: drops louder than breaks.
    let at_bar = |b: usize| detected.energy[detected.grid.downbeat as usize + b * 4 + 1];
    assert!(at_bar(36) > at_bar(50) + 0.2, "drop {} break {}", at_bar(36), at_bar(50));
}

/// The test track of the Live demo (120 BPM), if it is in the repository.
#[test]
fn live_demo_track() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../games/live_demo/Content/audio/live_demo_track.wav");
    let Ok(bytes) = std::fs::read(&path) else { return };
    let (analysis, _) = crate::sidecar::analyze_bytes(&bytes).unwrap();
    assert!((analysis.detected.grid.bpm - 120.0).abs() < 0.05, "bpm {}", analysis.detected.grid.bpm);
    assert!(!analysis.detected.sections.is_empty());
}

#[test]
fn sidecar_keeps_manual_corrections() {
    let dir = std::env::temp_dir().join(format!("oxide_beat_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let track = dir.join("click.wav");
    let mut out = silence(20.0);
    let mut noise = Noise(5);
    for k in 0..40 {
        let t = 0.2 + f64::from(k) * 0.5;
        kick(&mut out, t, 0.8);
        hit(&mut out, t, 0.1, 0.01, &mut noise);
    }
    let frames: Vec<kira::Frame> = out.iter().map(|s| kira::Frame { left: *s, right: *s }).collect();
    std::fs::write(&track, wav(SR, &frames)).unwrap();
    let first = crate::refresh(&track, false).unwrap();
    assert!(first.analysed);
    let mut analysis = first.analysis;
    analysis.manual.bpm = Some(121.0);
    crate::sidecar::write(&first.sidecar, &analysis).unwrap();
    // Same bytes: nothing to do.
    assert!(!crate::refresh(&track, false).unwrap().analysed);
    // Forced: analysed again, the correction stays.
    let again = crate::refresh(&track, true).unwrap();
    assert!(again.analysed);
    assert_eq!(again.analysis.manual.bpm, Some(121.0));
    assert!((again.analysis.grid().bpm - 121.0).abs() < 1e-9);
    std::fs::remove_dir_all(&dir).ok();
}

fn wav(sample_rate: u32, frames: &[kira::Frame]) -> Vec<u8> {
    let data_len = (frames.len() * 4) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for frame in frames {
        for sample in [frame.left, frame.right] {
            out.extend_from_slice(&((sample.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
    }
    out
}
