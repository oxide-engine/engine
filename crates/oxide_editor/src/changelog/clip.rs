//! A short silent MP4 that plays over and over: the clips of the changelog.
//!
//! Windows decodes it (Media Foundation), a frame at a time on a thread of its
//! own, so a clip costs little memory whatever its length. It plays only while
//! it is in view. Media Foundation is loaded when it is needed: some editions
//! of Windows come without it, and there the clip stays on its first picture.

use gpui::{App, Context, Image, IntoElement, ObjectFit, Render, RenderImage, Window, canvas, div, img, prelude::*, px};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFByteStream, IMFMediaType, IMFSample, IMFSourceReader, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_VERSION, MFMediaType_Video, MFSTARTUP_LITE, MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IStream};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Error, GUID, HRESULT, Interface as _, Result, s, w};

/// How often the view looks for a new frame.
const TICK: Duration = Duration::from_millis(16);
/// Out of view for this long, the clip stops.
const OUT_OF_VIEW: Duration = Duration::from_millis(400);

type NextFrame = Arc<Mutex<Option<image::RgbaImage>>>;

pub struct Clip {
    bytes: &'static [u8],
    /// Width over height of the place it fills.
    pub ratio: f32,
    /// Shown until the first frame, and where clips cannot play.
    poster: Arc<Image>,
    frame: Option<Arc<RenderImage>>,
    /// Frames already replaced: they leave the graphics memory at the next draw.
    stale: Vec<Arc<RenderImage>>,
    /// Last drawn inside the visible part of the window.
    seen: Instant,
    /// Set to end the decoding thread; `None` while the clip is still.
    playing: Option<Arc<AtomicBool>>,
}

impl Clip {
    pub fn new(bytes: &'static [u8], poster: Arc<Image>) -> Self {
        Self { bytes, ratio: 16. / 9., poster, frame: None, stale: Vec::new(), seen: Instant::now(), playing: None }
    }

    fn in_view(&mut self, cx: &mut Context<Self>) {
        self.seen = Instant::now();
        if self.playing.is_some() || cx.reduce_motion() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let next = NextFrame::default();
        self.playing = Some(stop.clone());
        let ended = Arc::new(AtomicBool::new(false));
        let thread = {
            let (bytes, next, stop, ended) = (self.bytes, next.clone(), stop.clone(), ended.clone());
            std::thread::Builder::new().name("changelog clip".into()).spawn(move || {
                if let Err(error) = decode(bytes, &next, &stop) {
                    eprintln!("a clip of the changelog does not play: {error}");
                }
                ended.store(true, Ordering::Relaxed);
            })
        };
        if thread.is_err() {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let frame = next.lock().unwrap().take();
                let going = this.update(cx, |this, cx| {
                    if let Some(frame) = frame {
                        let frame = Arc::new(RenderImage::new(vec![image::Frame::new(frame)]));
                        this.stale.extend(this.frame.replace(frame));
                        cx.notify();
                    }
                    if this.seen.elapsed() > OUT_OF_VIEW {
                        this.playing = None;
                        return false;
                    }
                    // Ended by itself: it cannot play here, and `playing` stays, so it is not tried again.
                    !ended.load(Ordering::Relaxed)
                });
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
            stop.store(true, Ordering::Relaxed);
        })
        .detach();
    }

    /// The window closes: nothing of the clip stays in memory.
    pub fn release(&mut self, window: &mut Window) {
        for frame in self.stale.drain(..).chain(self.frame.take()) {
            let _ = window.drop_image(frame);
        }
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        if let Some(stop) = &self.playing {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Render for Clip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for frame in self.stale.drain(..) {
            let _ = window.drop_image(frame);
        }
        let this = cx.weak_entity();
        let watch = canvas(
            move |area, window: &mut Window, cx: &mut App| {
                if !window.content_mask().bounds.intersect(&area).is_empty() {
                    // A new frame is drawn: the clip was in view until now.
                    cx.defer(move |cx| {
                        let _ = this.update(cx, |this, cx| this.in_view(cx));
                    });
                }
            },
            |_, _, _, _| {},
        );
        let picture = match &self.frame {
            Some(frame) => img(frame.clone()),
            None => img(self.poster.clone()),
        };
        div()
            .relative()
            .size_full()
            .child(picture.size_full().aspect_ratio(self.ratio).object_fit(ObjectFit::Cover).rounded(px(super::ROUNDING)))
            .child(watch.absolute().inset_0())
    }
}

// ---- Media Foundation --------------------------------------------------------

/// The functions of Media Foundation the clips use, looked up by name: linked
/// normally, they would keep the editor from starting where they are missing.
struct Api {
    startup: unsafe extern "system" fn(u32, u32) -> HRESULT,
    shutdown: unsafe extern "system" fn() -> HRESULT,
    create_attributes: unsafe extern "system" fn(*mut *mut c_void, u32) -> HRESULT,
    create_media_type: unsafe extern "system" fn(*mut *mut c_void) -> HRESULT,
    byte_stream: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    source_reader: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
}

impl Api {
    fn load() -> Result<Self> {
        // SAFETY: the names and the signatures are those of mfapi.h and mfreadwrite.h.
        unsafe {
            let (plat, readwrite) = (LoadLibraryW(w!("mfplat.dll"))?, LoadLibraryW(w!("mfreadwrite.dll"))?);
            macro_rules! function {
                ($library:expr, $name:literal) => {
                    std::mem::transmute(GetProcAddress($library, s!($name)).ok_or_else(Error::from_win32)?)
                };
            }
            Ok(Self {
                startup: function!(plat, "MFStartup"),
                shutdown: function!(plat, "MFShutdown"),
                create_attributes: function!(plat, "MFCreateAttributes"),
                create_media_type: function!(plat, "MFCreateMediaType"),
                byte_stream: function!(plat, "MFCreateMFByteStreamOnStream"),
                source_reader: function!(readwrite, "MFCreateSourceReaderFromByteStream"),
            })
        }
    }
}

/// An interface returned through a pointer.
///
/// # Safety
/// `create` writes an owned `T`, or fails.
unsafe fn created<T: windows::core::Interface>(create: impl FnOnce(*mut *mut c_void) -> HRESULT) -> Result<T> {
    let mut raw = std::ptr::null_mut();
    create(&mut raw).ok()?;
    Ok(unsafe { T::from_raw(raw) })
}

/// Plays the clip in a loop, at its own pace, until `stop`.
fn decode(bytes: &[u8], next: &Mutex<Option<image::RgbaImage>>, stop: &AtomicBool) -> Result<()> {
    let api = Api::load()?;
    // SAFETY: plain COM calls on this thread; every interface is dropped, at
    // the end of `play`, before what it needs is shut down.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let result = (api.startup)(MF_VERSION, MFSTARTUP_LITE).ok().and_then(|()| {
            let played = play(&api, bytes, next, stop);
            let _ = (api.shutdown)();
            played
        });
        CoUninitialize();
        result
    }
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// # Safety
/// COM and Media Foundation are started on this thread.
unsafe fn play(api: &Api, bytes: &[u8], next: &Mutex<Option<image::RgbaImage>>, stop: &AtomicBool) -> Result<()> {
    unsafe {
        let memory: IStream = SHCreateMemStream(Some(bytes)).ok_or_else(Error::from_win32)?;
        let stream: IMFByteStream = created(|out| (api.byte_stream)(memory.as_raw(), out))?;
        let options: IMFAttributes = created(|out| (api.create_attributes)(out, 1))?;
        options.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader: IMFSourceReader = created(|out| (api.source_reader)(stream.as_raw(), options.as_raw(), out))?;
        let wanted: IMFMediaType = created(|out| (api.create_media_type)(out))?;
        wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(VIDEO, None, &wanted)?;
        let format = reader.GetCurrentMediaType(VIDEO)?;
        let size = format.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (width, height) = ((size >> 32) as u32, size as u32);
        // Negative: the rows go from the bottom up.
        let stride = format.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(width as i32 * 4, |stride| stride as i32);
        let mut started = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None::<IMFSample>);
            reader.ReadSample(VIDEO, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            if let Some(sample) = sample {
                let frame = picture(&sample, width, height, stride)?;
                let due = Duration::from_nanos(time.max(0) as u64 * 100);
                std::thread::sleep(due.saturating_sub(started.elapsed()));
                *next.lock().unwrap() = Some(frame);
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0i64))?;
                started = Instant::now();
            }
        }
        Ok(())
    }
}

/// The pixels of a frame, in the order GPUI wants them (BGRA, as Windows has them).
///
/// # Safety
/// `sample` holds an RGB32 picture of that size.
unsafe fn picture(sample: &IMFSample, width: u32, height: u32, stride: i32) -> Result<image::RgbaImage> {
    let (row, pitch) = (width as usize * 4, stride.unsigned_abs() as usize);
    let mut pixels = Vec::with_capacity(row * height as usize);
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut data, mut length) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut data, None, Some(&mut length))?;
        let source = std::slice::from_raw_parts(data, length as usize);
        for y in 0..height as usize {
            let y = if stride < 0 { height as usize - 1 - y } else { y };
            if let Some(line) = source.get(y * pitch..y * pitch + row) {
                pixels.extend_from_slice(line);
            }
        }
        buffer.Unlock()?;
    }
    // The fourth byte of RGB32 is not an opacity.
    pixels.iter_mut().skip(3).step_by(4).for_each(|alpha| *alpha = 255);
    image::RgbaImage::from_raw(width, height, pixels).ok_or_else(|| Error::new(windows::Win32::Foundation::E_UNEXPECTED, "a frame of the wrong size"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every clip gives frames of its size that change, and goes on after its end.
    #[test]
    fn clips_play() {
        if Api::load().is_err() {
            return;
        }
        for (name, bytes) in super::super::MEDIA.iter().filter(|(name, _)| name.ends_with(".mp4")) {
            let (next, stop) = (NextFrame::default(), Arc::new(AtomicBool::new(false)));
            let thread = {
                let (next, stop) = (next.clone(), stop.clone());
                std::thread::spawn(move || decode(bytes, &next, &stop))
            };
            let started = Instant::now();
            let mut frames: Vec<image::RgbaImage> = Vec::new();
            while frames.len() < 5 && started.elapsed() < Duration::from_secs(20) && !thread.is_finished() {
                frames.extend(next.lock().unwrap().take());
                std::thread::sleep(Duration::from_millis(5));
            }
            stop.store(true, Ordering::Relaxed);
            thread.join().unwrap().unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(frames.len(), 5, "{name}");
            assert!(frames[0].width() >= 640 && frames[0].width() * 9 == frames[0].height() * 16, "{name}: {:?}", frames[0].dimensions());
            assert!(frames.iter().any(|frame| frame != &frames[0]), "{name} is still");
            assert!(frames[4].pixels().any(|pixel| pixel.0[..3] != [0, 0, 0]), "{name} is black");
        }
    }
}
