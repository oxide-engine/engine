//! Recording an output's picture to an `.mp4` file (H.264) with Media
//! Foundation's sink writer: the encoder is part of Windows, so nothing is
//! shipped with the game and nothing needs a licence of ours.
//!
//! Frames come from the GPU readback of the output (the picture before warp
//! and blend, the one a portfolio wants) and are encoded on a thread of their
//! own. Timestamps are the real time they arrived, so the file plays at the
//! speed the show ran even when the frame rate changes. When the encoder
//! falls behind, frames are dropped (and counted), never the game.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSinkWriter, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_VERSION, MFCreateAttributes, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Video, MFSTARTUP_FULL,
    MFShutdown, MFStartup, MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{HSTRING, PCWSTR};

use super::Frame;

/// Nominal frame rate written in the file (timestamps are the real ones).
const FPS: u32 = 60;

struct Stats {
    frames: u64,
    dropped: u64,
    error: Option<String>,
}

pub struct Recorder {
    path: PathBuf,
    frames: Option<SyncSender<(Frame, f64)>>,
    thread: Option<JoinHandle<()>>,
    stats: Arc<Mutex<Stats>>,
    started: f64,
    last: f64,
    size: Option<(u32, u32)>,
}

impl Recorder {
    /// Starts a recording into `path` (made unique if it exists).
    pub fn start(path: &Path, now: f64) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        Ok(Self {
            path: unique(path),
            frames: None,
            thread: None,
            stats: Arc::new(Mutex::new(Stats { frames: 0, dropped: 0, error: None })),
            started: now,
            last: now,
            size: None,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Hands a frame to the encoder. The first frame fixes the size; a frame
    /// of another size (the canvas changed) is dropped.
    pub fn push(&mut self, frame: Frame, now: f64) {
        self.last = now;
        let size = (frame.width, frame.height);
        if self.frames.is_none() && self.size.is_none() {
            let (sender, inbox) = sync_channel(6);
            let path = self.path.clone();
            let stats = self.stats.clone();
            match std::thread::Builder::new().name("oxide-record".into()).spawn(move || encode(path, size, inbox, stats)) {
                Ok(thread) => {
                    self.thread = Some(thread);
                    self.frames = Some(sender);
                }
                Err(err) => self.fail(err.to_string()),
            }
            self.size = Some(size);
        }
        if self.size != Some(size) {
            self.count_drop();
            return;
        }
        if let Some(frames) = &self.frames {
            match frames.try_send((frame, now - self.started)) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => self.count_drop(),
                Err(TrySendError::Disconnected(_)) => self.frames = None,
            }
        }
    }

    fn count_drop(&self) {
        if let Ok(mut stats) = self.stats.lock() {
            stats.dropped += 1;
        }
    }

    fn fail(&self, error: String) {
        if let Ok(mut stats) = self.stats.lock() {
            stats.error = Some(error);
        }
    }

    pub fn row(&self) -> oxide_protocol::outputs::RecordingRow {
        let stats = self.stats.lock();
        let (frames, dropped) = stats.as_ref().map(|s| (s.frames, s.dropped)).unwrap_or_default();
        oxide_protocol::outputs::RecordingRow { path: self.path.display().to_string(), seconds: (self.last - self.started).max(0.0) as f32, frames, dropped }
    }

    pub fn error(&self) -> Option<String> {
        self.stats.lock().ok().and_then(|s| s.error.clone())
    }

    /// Ends the recording and waits for the file to be finished. Returns its
    /// path when something was written.
    pub fn finish(mut self) -> Option<String> {
        self.frames = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let written = self.stats.lock().map(|s| s.frames > 0 && s.error.is_none()).unwrap_or(false);
        written.then(|| self.path.display().to_string())
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.frames = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// `name.mp4`, or `name (2).mp4` when it exists.
fn unique(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "mp4".into());
    (2..).map(|i| path.with_file_name(format!("{stem} ({i}).{ext}"))).find(|p| !p.exists()).unwrap_or_else(|| path.to_path_buf())
}

/// A file name that Windows accepts, from an output name.
pub fn file_name(output: &str, stamp: &str) -> String {
    let clean: String = output.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    format!("{} {stamp}.mp4", clean.trim())
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn video_type(subtype: &windows::core::GUID, (w, h): (u32, u32)) -> windows::core::Result<IMFMediaType> {
    // SAFETY: Media Foundation calls on a fresh media type.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(FPS, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        Ok(t)
    }
}

fn open_writer(path: &Path, (w, h): (u32, u32)) -> windows::core::Result<(IMFSinkWriter, u32)> {
    // SAFETY: Media Foundation calls with valid arguments; COM is initialised
    // on this thread by the caller.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1)?;
        let attributes = attributes.ok_or_else(windows::core::Error::from_win32)?;
        attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        let url = HSTRING::from(path.as_os_str());
        let writer = MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None, &attributes)?;
        let output = video_type(&MFVideoFormat_H264, (w, h))?;
        // About 0.12 bits per pixel at 60 frames a second: 15 Mbit/s at 1080p.
        let bitrate = ((w as u64 * h as u64 * FPS as u64) as f64 * 0.12).clamp(2.0e6, 80.0e6) as u32;
        output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        let stream = writer.AddStream(&output)?;
        let input = video_type(&MFVideoFormat_RGB32, (w, h))?;
        // Rows from the top (a positive stride); RGB32 is bottom-up otherwise.
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)?;
        writer.SetInputMediaType(stream, &input, None)?;
        writer.BeginWriting()?;
        Ok((writer, stream))
    }
}

fn write_frame(writer: &IMFSinkWriter, stream: u32, frame: &Frame, seconds: f64, duration: i64, bgra: &mut Vec<u8>) -> windows::core::Result<()> {
    bgra.clear();
    bgra.extend(frame.rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]));
    // SAFETY: the buffer is locked for exactly its length.
    unsafe {
        let buffer = MFCreateMemoryBuffer(bgra.len() as u32)?;
        let mut data = std::ptr::null_mut();
        buffer.Lock(&mut data, None, None)?;
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), data, bgra.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bgra.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime((seconds * 1e7) as i64)?;
        sample.SetSampleDuration(duration)?;
        writer.WriteSample(stream, &sample)
    }
}

fn encode(path: PathBuf, size: (u32, u32), inbox: Receiver<(Frame, f64)>, stats: Arc<Mutex<Stats>>) {
    let fail = |error: String| {
        if let Ok(mut s) = stats.lock() {
            s.error = Some(error);
        }
    };
    // SAFETY: COM and Media Foundation are started and stopped on this thread.
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            fail("COM did not start".into());
            return;
        }
        if let Err(err) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
            fail(format!("Media Foundation: {err}"));
            CoUninitialize();
            return;
        }
    }
    match open_writer(&path, size) {
        Ok((writer, stream)) => {
            let mut bgra = Vec::new();
            let mut last: Option<f64> = None;
            let frame_time = 1e7 as i64 / FPS as i64;
            while let Ok((frame, seconds)) = inbox.recv() {
                // Strictly increasing timestamps.
                let seconds = match last {
                    Some(previous) if seconds <= previous => previous + 1.0 / 1000.0,
                    _ => seconds,
                };
                let duration = last.map_or(frame_time, |previous| ((seconds - previous) * 1e7) as i64).max(1);
                last = Some(seconds);
                match write_frame(&writer, stream, &frame, seconds, duration, &mut bgra) {
                    Ok(()) => {
                        if let Ok(mut s) = stats.lock() {
                            s.frames += 1;
                        }
                    }
                    Err(err) => {
                        fail(format!("encoder: {err}"));
                        break;
                    }
                }
            }
            // SAFETY: the writer is ours; Finalize writes the file's index.
            if let Err(err) = unsafe { writer.Finalize() } {
                fail(format!("finishing the file: {err}"));
            }
        }
        Err(err) => fail(format!("cannot record {}x{} to {}: {err}", size.0, size.1, path.display())),
    }
    // SAFETY: started above on this thread.
    unsafe {
        let _ = MFShutdown();
        CoUninitialize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_name("Left: wall/1", "2026-12-08 21-00-00"), "Left_ wall_1 2026-12-08 21-00-00.mp4");
    }

    /// Encodes half a second of frames and checks an MP4 came out.
    #[test]
    fn records_an_mp4() {
        let dir = std::env::temp_dir().join(format!("oxide-record-test-{}", std::process::id()));
        let path = dir.join("test.mp4");
        let mut recorder = Recorder::start(&path, 0.0).unwrap();
        for i in 0..30 {
            let mut rgba = vec![0u8; 320 * 180 * 4];
            for p in rgba.chunks_exact_mut(4) {
                p.copy_from_slice(&[(i * 8) as u8, 64, 200, 255]);
            }
            recorder.push(Frame { width: 320, height: 180, rgba: Arc::new(rgba) }, i as f64 / 60.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let error = recorder.error();
        let written = recorder.finish();
        assert_eq!(error, None);
        let written = written.expect("a file");
        let bytes = std::fs::read(&written).unwrap();
        assert!(bytes.len() > 1000, "{} bytes", bytes.len());
        // An ISO media file starts with a `ftyp` box.
        assert_eq!(&bytes[4..8], b"ftyp");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
