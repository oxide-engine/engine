//! WAV files with their metadata: markers (`cue ` and their names), regions
//! (`ltxt`), the loop of samplers (`smpl`) and the title (`INFO`). Other audio
//! programs read and write the same chunks.

use serde::{Deserialize, Serialize};

use oxide_protocol::wave::{LoopRegion, Marker, WaveEdit};
use crate::sound::Sound;

/// How samples are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SampleFormat {
    #[default]
    Pcm16,
    Pcm24,
    Float32,
}

impl SampleFormat {
    pub const ALL: [SampleFormat; 3] = [Self::Pcm16, Self::Pcm24, Self::Float32];

    pub fn key(self) -> &'static str {
        match self {
            Self::Pcm16 => "pcm16",
            Self::Pcm24 => "pcm24",
            Self::Float32 => "float32",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|format| format.key() == text)
    }

    fn bytes(self) -> usize {
        match self {
            Self::Pcm16 => 2,
            Self::Pcm24 => 3,
            Self::Float32 => 4,
        }
    }
}

/// What goes in the file besides the samples. Times are in seconds of the
/// written sound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metadata {
    pub title: String,
    pub markers: Vec<Marker>,
    pub loops: Vec<LoopRegion>,
    /// The loop a sampler (and the game) repeats.
    pub play_loop: Option<(f64, f64)>,
}

struct Chunks(Vec<u8>);

impl Chunks {
    fn push(&mut self, id: &[u8; 4], body: &[u8]) {
        self.0.extend_from_slice(id);
        self.0.extend_from_slice(&(body.len() as u32).to_le_bytes());
        self.0.extend_from_slice(body);
        if body.len() % 2 == 1 {
            self.0.push(0);
        }
    }
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|value| value.to_le_bytes()).collect()
}

fn text(id: Option<u32>, text: &str) -> Vec<u8> {
    let mut body: Vec<u8> = id.map(|id| id.to_le_bytes().to_vec()).unwrap_or_default();
    body.extend_from_slice(text.as_bytes());
    body.push(0);
    body
}

/// Writes a WAV file. `channels`: 1 mixes to mono, 2 is stereo.
pub fn write(sound: &Sound, channels: u16, format: SampleFormat, metadata: &Metadata) -> anyhow::Result<Vec<u8>> {
    let channels = channels.clamp(1, 2);
    let width = format.bytes();
    let block = width * usize::from(channels);
    anyhow::ensure!(sound.frames.len() as u64 * (block as u64) < u64::from(u32::MAX) - (1 << 20), "the clip is too long for a WAV file (4 GB)");
    let mut data = Vec::with_capacity(sound.frames.len() * block);
    for &[left, right] in &sound.frames {
        let samples = if channels == 1 { [(left + right) * 0.5, 0.0] } else { [left, right] };
        for sample in &samples[..usize::from(channels)] {
            match format {
                SampleFormat::Pcm16 => data.extend_from_slice(&((sample * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes()),
                SampleFormat::Pcm24 => {
                    data.extend_from_slice(&((sample * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32).to_le_bytes()[..3]);
                }
                SampleFormat::Float32 => data.extend_from_slice(&sample.to_le_bytes()),
            }
        }
    }
    let rate = sound.sample_rate;
    let mut header = Vec::new();
    header.extend_from_slice(&(if format == SampleFormat::Float32 { 3u16 } else { 1u16 }).to_le_bytes());
    header.extend_from_slice(&channels.to_le_bytes());
    header.extend_from_slice(&rate.to_le_bytes());
    header.extend_from_slice(&(rate * block as u32).to_le_bytes());
    header.extend_from_slice(&(block as u16).to_le_bytes());
    header.extend_from_slice(&(width as u16 * 8).to_le_bytes());

    let mut chunks = Chunks(b"WAVE".to_vec());
    chunks.push(b"fmt ", &header);
    chunks.push(b"data", &data);
    drop(data);

    // Cue points: the markers, then the start of each region.
    let frame = |seconds: f64| sound.frame_at(seconds) as u32;
    let points: Vec<(u32, u32, &str, u32)> = metadata
        .markers
        .iter()
        .map(|marker| (frame(marker.at), &marker.name, 0))
        .chain(metadata.loops.iter().map(|region| (frame(region.start), &region.name, frame(region.end) - frame(region.start))))
        .enumerate()
        .map(|(index, (at, name, length))| (index as u32 + 1, at, name.as_str(), length))
        .collect();
    if !points.is_empty() {
        let mut cue = words(&[points.len() as u32]);
        for (id, at, _, _) in &points {
            cue.extend_from_slice(&words(&[*id, *at, u32::from_le_bytes(*b"data"), 0, 0, *at]));
        }
        chunks.push(b"cue ", &cue);
        let mut names = Chunks(b"adtl".to_vec());
        for (id, _, name, length) in &points {
            names.push(b"labl", &text(Some(*id), name));
            if *length > 0 {
                let mut region = words(&[*id, *length, u32::from_le_bytes(*b"rgn ")]);
                region.extend_from_slice(&[0; 8]);
                names.push(b"ltxt", &region);
            }
        }
        chunks.push(b"LIST", &names.0);
    }
    if let Some((start, end)) = metadata.play_loop {
        let (start, end) = (frame(start), frame(end));
        let id = points.iter().find(|(_, at, _, length)| *at == start && *length == end - start).map_or(0, |point| point.0);
        let period = (1_000_000_000u64 / u64::from(rate.max(1))) as u32;
        // Middle C, no SMPTE, one loop, forwards, forever. The end is the last
        // frame that plays.
        chunks.push(b"smpl", &words(&[0, 0, period, 60, 0, 0, 0, 1, 0, id, 0, start, end.saturating_sub(1), 0, 0]));
    }
    let mut info = Chunks(b"INFO".to_vec());
    if !metadata.title.is_empty() {
        info.push(b"INAM", &text(None, &metadata.title));
    }
    info.push(b"ISFT", &text(None, "OxideEngine"));
    chunks.push(b"LIST", &info.0);

    let mut file = Vec::with_capacity(chunks.0.len() + 8);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(chunks.0.len() as u32).to_le_bytes());
    file.extend_from_slice(&chunks.0);
    Ok(file)
}

/// The chunks of a RIFF body.
fn chunks(mut bytes: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    while bytes.len() >= 8 {
        let id = [bytes[0], bytes[1], bytes[2], bytes[3]];
        let size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        let end = (8 + size).min(bytes.len());
        out.push((id, &bytes[8..end]));
        bytes = &bytes[(end + size % 2).min(bytes.len())..];
    }
    out
}

fn word(body: &[u8], index: usize) -> Option<u32> {
    body.get(index * 4..index * 4 + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn string(body: &[u8]) -> String {
    String::from_utf8_lossy(body.split(|b| *b == 0).next().unwrap_or_default()).trim().to_owned()
}

/// The markers and the loops written in a WAV file, as edits of the clip.
/// `None` if it is not a WAV or has none.
pub fn read_cues(file: &[u8]) -> Option<WaveEdit> {
    if file.len() < 12 || &file[..4] != b"RIFF" || &file[8..12] != b"WAVE" {
        return None;
    }
    let mut rate = None;
    let mut points: Vec<(u32, u32)> = Vec::new();
    let mut names: Vec<(u32, String)> = Vec::new();
    let mut lengths: Vec<(u32, u32)> = Vec::new();
    let mut sampler: Vec<(u32, u32, u32)> = Vec::new();
    for (id, body) in chunks(&file[12..]) {
        match &id {
            b"fmt " => rate = word(body, 1).filter(|rate| *rate > 0),
            b"cue " => {
                for index in 0..word(body, 0).unwrap_or(0).min(100_000) as usize {
                    if let (Some(id), Some(at)) = (word(body, 1 + index * 6), word(body, 6 + index * 6)) {
                        points.push((id, at));
                    }
                }
            }
            b"LIST" if body.starts_with(b"adtl") => {
                for (id, body) in chunks(&body[4..]) {
                    match (&id, word(body, 0)) {
                        (b"labl", Some(point)) => names.push((point, string(&body[4..]))),
                        (b"ltxt", Some(point)) => lengths.extend(word(body, 1).map(|length| (point, length))),
                        _ => {}
                    }
                }
            }
            b"smpl" => {
                for index in 0..word(body, 7).unwrap_or(0).min(1000) as usize {
                    if let (Some(id), Some(start), Some(end)) = (word(body, 9 + index * 6), word(body, 11 + index * 6), word(body, 12 + index * 6)) {
                        sampler.push((id, start, end.saturating_add(1)));
                    }
                }
            }
            _ => {}
        }
    }
    let seconds = |frame: u32| f64::from(frame) / f64::from(rate.unwrap_or(44_100));
    let mut edit = WaveEdit::default();
    for (id, at) in points {
        let name = names.iter().find(|(point, _)| *point == id).map(|(_, name)| name.clone()).filter(|name| !name.is_empty());
        match lengths.iter().find(|(point, length)| *point == id && *length > 0) {
            Some((_, length)) => {
                let name = name.unwrap_or_else(|| WaveEdit::free_name(edit.loops.iter().map(|r| r.name.as_str()), "Loop"));
                edit.loops.push(LoopRegion { name, start: seconds(at), end: seconds(at.saturating_add(*length)) });
            }
            None => {
                let name = name.unwrap_or_else(|| WaveEdit::free_name(edit.markers.iter().map(|m| m.name.as_str()), "Marker"));
                edit.markers.push(Marker { name, at: seconds(at) });
            }
        }
    }
    for (index, (_, start, end)) in sampler.into_iter().enumerate() {
        let (start, end) = (seconds(start), seconds(end));
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let name = match edit.loops.iter().find(|region| close(region.start, start) && close(region.end, end)) {
            Some(region) => region.name.clone(),
            None => {
                let name = WaveEdit::free_name(edit.loops.iter().map(|r| r.name.as_str()), "Loop");
                edit.loops.push(LoopRegion { name: name.clone(), start, end });
                name
            }
        };
        if index == 0 {
            edit.play_loop = Some(name);
        }
    }
    (!edit.is_empty()).then_some(edit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::sine;

    fn metadata() -> Metadata {
        Metadata {
            title: "Hit è".into(),
            markers: vec![Marker { name: "Impact".into(), at: 0.1 }, Marker { name: "Tail".into(), at: 0.35 }],
            loops: vec![LoopRegion { name: "Body".into(), start: 0.125, end: 0.25 }],
            play_loop: Some((0.125, 0.25)),
        }
    }

    #[test]
    fn every_format_plays_back_the_same_samples() {
        let mut tone = sine(440.0, 0.8, 0.5, 48_000);
        for frame in &mut tone.frames {
            frame[1] *= -0.5;
        }
        tone.mono = false;
        for format in SampleFormat::ALL {
            let sound = Sound::decode(&write(&tone, 2, format, &metadata()).unwrap()).unwrap();
            assert_eq!((sound.frames.len(), sound.sample_rate, sound.mono), (24_000, 48_000, false), "{format:?}");
            let worst = sound.frames.iter().zip(&tone.frames).map(|(a, b)| (a[0] - b[0]).abs().max((a[1] - b[1]).abs())).fold(0.0, f32::max);
            assert!(worst <= 1.0 / 32768.0, "{format:?}: {worst}");
        }
        let mono = Sound::decode(&write(&tone, 1, SampleFormat::Pcm16, &Metadata::default()).unwrap()).unwrap();
        assert!(mono.mono);
        assert!((mono.frames[30][0] - tone.frames[30][0] * 0.25).abs() < 1e-4);
    }

    #[test]
    fn markers_and_loops_come_back() {
        let tone = sine(440.0, 0.8, 0.5, 48_000);
        let edit = read_cues(&write(&tone, 1, SampleFormat::Pcm24, &metadata()).unwrap()).unwrap();
        assert_eq!((edit.markers, edit.loops), (metadata().markers, metadata().loops));
        assert_eq!(edit.play_loop.as_deref(), Some("Body"));
        assert_eq!(read_cues(&write(&tone, 1, SampleFormat::Pcm16, &Metadata::default()).unwrap()), None);
        assert_eq!(read_cues(b"OggS and so on"), None);
    }

    #[test]
    fn a_damaged_file_does_not_panic() {
        let file = write(&sine(440.0, 0.8, 0.01, 48_000), 2, SampleFormat::Pcm16, &metadata()).unwrap();
        for cut in (0..file.len()).step_by(7) {
            let _ = read_cues(&file[..cut]);
        }
        let mut wrong = file.clone();
        for index in (40..wrong.len()).step_by(5) {
            wrong[index] = 0xff;
        }
        let _ = read_cues(&wrong);
    }
}
