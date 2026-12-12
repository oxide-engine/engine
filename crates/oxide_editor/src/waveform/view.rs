//! What part of the clip is in view and how it is drawn.

use super::document::Clip;
use crate::ui;
use gpui::{Bounds, Corners, Hsla, PathBuilder, Pixels, Window, fill, point, px, rgb, size};
use oxide_protocol::wave::WaveEdit;
use oxide_wave::render::envelope;
use oxide_wave::{Gain, peaks::Column};
use std::sync::Arc;

/// Heights of the lanes above the waveform.
pub const RULER: f32 = 20.;
pub const LANE: f32 = 18.;
pub const TOP: f32 = RULER + LANE;
const FULL: u32 = 0x4dabf7;
const CORE: u32 = 0x9ed2ff;
const CUT: u32 = 0x4a4f57;
pub const TRIM: u32 = 0xffa94d;
pub const FADE: u32 = 0xffd43b;
pub const MARKER: u32 = 0x38d9a9;
pub const LOOP: u32 = 0x9775fa;

/// How time is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Units {
    #[default]
    Seconds,
    Frames,
}

impl Units {
    pub fn format(self, seconds: f64, sample_rate: u32) -> String {
        match self {
            Self::Frames => format!("{}", (seconds * f64::from(sample_rate)).round() as i64),
            Self::Seconds if seconds >= 60.0 => format!("{}:{:06.3}", (seconds / 60.0).floor(), seconds % 60.0),
            Self::Seconds => format!("{seconds:.3}"),
        }
    }
}

/// The part of the clip in view, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: f64,
    pub end: f64,
}

/// The closest view: 32 frames across the window.
const CLOSEST_FRAMES: f64 = 32.0;

impl Span {
    pub fn whole(duration: f64) -> Self {
        Self { start: 0.0, end: duration.max(1e-3) }
    }

    pub fn length(self) -> f64 {
        (self.end - self.start).max(1e-9)
    }

    /// Where a time is across the view (0 left, 1 right).
    pub fn share(self, seconds: f64) -> f64 {
        (seconds - self.start) / self.length()
    }

    pub fn at(self, share: f64) -> f64 {
        self.start + self.length() * share
    }

    /// Keeps the view inside the clip.
    pub fn inside(self, duration: f64, sample_rate: u32) -> Self {
        let duration = duration.max(1e-3);
        let length = self.length().clamp((CLOSEST_FRAMES / f64::from(sample_rate.max(1))).min(duration), duration);
        let start = self.start.clamp(0.0, duration - length);
        Self { start, end: start + length }
    }

    /// Closer (`factor` < 1) or further, with the time at `share` still.
    pub fn zoomed(self, factor: f64, share: f64) -> Self {
        let length = self.length() * factor;
        let start = self.at(share) - length * share;
        Self { start, end: start + length }
    }

    pub fn moved(self, seconds: f64) -> Self {
        Self { start: self.start + seconds, end: self.end + seconds }
    }
}

/// The distance between two marks of the ruler: a round number of seconds (or
/// of frames), at least `pixels` apart.
pub fn ruler_step(span: Span, width: f32, pixels: f32, units: Units, sample_rate: u32) -> f64 {
    let rate = f64::from(sample_rate.max(1));
    let per_mark = span.length() * f64::from(pixels) / f64::from(width.max(1.));
    let wanted = if units == Units::Frames { (per_mark * rate).max(1.0) } else { per_mark };
    let power = 10f64.powf(wanted.log10().floor());
    let nice = [1.0, 2.0, 5.0, 10.0].into_iter().map(|n| n * power).find(|step| *step >= wanted * 0.999).unwrap_or(power * 10.0);
    match units {
        Units::Frames => nice / rate,
        // Above a minute, steps of a clock.
        Units::Seconds if nice >= 20.0 => [30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0].into_iter().find(|step| *step >= wanted).unwrap_or(nice),
        Units::Seconds => nice,
    }
}

/// What the painter needs, copied out of the editor.
pub struct Picture {
    pub clip: Arc<Clip>,
    pub edit: WaveEdit,
    pub gain: Gain,
    pub span: Span,
    pub units: Units,
    pub selection: Option<(f64, f64)>,
    pub playhead: f64,
    pub playing: bool,
    pub marker: Option<usize>,
    pub region: Option<usize>,
    pub hover: Option<f64>,
}

fn alpha(color: u32, alpha: f32) -> Hsla {
    ui::with_alpha(color, alpha)
}

fn block(left: Pixels, top: Pixels, width: Pixels, height: Pixels) -> Bounds<Pixels> {
    Bounds::new(point(left, top), size(width, height))
}

/// The times of the ruler marks in view.
pub fn marks(span: Span, step: f64) -> impl Iterator<Item = f64> {
    let first = (span.start / step).ceil() as i64;
    let last = (span.end / step).floor() as i64;
    (first..=last).map(move |index| index as f64 * step)
}

pub fn paint(bounds: Bounds<Pixels>, picture: &Picture, window: &mut Window) {
    let sound = &picture.clip.sound;
    let duration = sound.duration();
    let rate = f64::from(sound.sample_rate);
    let width = f32::from(bounds.size.width).max(1.);
    let span = picture.span;
    let x_of = |seconds: f64| bounds.origin.x + px((span.share(seconds) * f64::from(width)).clamp(-4.0, f64::from(width) + 4.0) as f32);
    let (left, right) = (bounds.origin.x, bounds.origin.x + bounds.size.width);
    let wave_top = bounds.origin.y + px(TOP);
    let wave_height = (f32::from(bounds.size.height) - TOP).max(8.);
    let (start, end) = picture.edit.range(duration);

    window.paint_quad(fill(bounds, rgb(0x141518)));
    window.paint_quad(fill(block(left, bounds.origin.y, bounds.size.width, px(RULER)), rgb(0x232427)));
    window.paint_quad(fill(block(left, bounds.origin.y + px(RULER), bounds.size.width, px(LANE)), rgb(0x1b1c1f)));

    let step = ruler_step(span, width, 90., picture.units, sound.sample_rate);
    for time in marks(span, step) {
        window.paint_quad(fill(block(x_of(time), bounds.origin.y, px(1.), bounds.size.height), alpha(0xffffff, 0.08)));
    }
    for time in marks(span, step / 5.0) {
        window.paint_quad(fill(block(x_of(time), bounds.origin.y + px(RULER - 5.), px(1.), px(5.)), alpha(0xffffff, 0.22)));
    }

    // The selection and the loops, under the waveform.
    if let Some((from, to)) = picture.selection {
        window.paint_quad(fill(block(x_of(from), wave_top, x_of(to) - x_of(from), px(wave_height)), alpha(ui::ACCENT, 0.28)));
    }
    for (index, region) in picture.edit.loops.iter().enumerate() {
        let plays = picture.edit.play_loop.as_deref() == Some(region.name.as_str());
        let chosen = picture.region == Some(index);
        let (from, to) = (x_of(region.start), x_of(region.end));
        let bar = block(from, bounds.origin.y + px(RULER + 2.), (to - from).max(px(2.)), px(LANE - 4.));
        window.paint_quad(fill(bar, alpha(LOOP, if chosen { 0.95 } else if plays { 0.7 } else { 0.35 })).corner_radii(Corners::all(px(2.))));
        window.paint_quad(fill(block(from, wave_top, to - from, px(wave_height)), alpha(LOOP, if chosen { 0.14 } else { 0.06 })));
        for edge in [from, to] {
            window.paint_quad(fill(block(edge, wave_top, px(1.), px(wave_height)), alpha(LOOP, 0.6)));
        }
    }

    // One band per channel.
    let channels = picture.clip.peaks.channels().max(1);
    let band = wave_height / channels as f32;
    let columns = width.ceil() as usize;
    let frames = (span.start * rate, span.end * rate);
    let close = (frames.1 - frames.0) < f64::from(width) * 0.75;
    for channel in 0..channels {
        let middle = wave_top + px(band * (channel as f32 + 0.5));
        let half = band * 0.46;
        // Full scale and half scale.
        for (level, strength) in [(0.0, 0.28), (0.5, 0.06), (-0.5, 0.06), (1.0, 0.12), (-1.0, 0.12)] {
            window.paint_quad(fill(block(left, middle - px(level * half), bounds.size.width, px(1.)), alpha(0xffffff, strength)));
        }
        let gain_at = |seconds: f64| envelope(&picture.edit, picture.gain, duration, seconds);
        if close {
            // Samples apart: the line through them and, closer still, a dot each.
            let first = frames.0.floor().max(0.0) as usize;
            let last = (frames.1.ceil() as usize + 1).min(sound.frames.len());
            let at = |frame: usize| {
                let seconds = frame as f64 / rate;
                let inside = seconds >= start && seconds <= end;
                let value = sound.frames[frame][channel.min(1)] * if inside { gain_at(seconds) } else { 1.0 };
                (point(x_of(seconds), middle - px(value.clamp(-1., 1.) * half)), inside)
            };
            let mut line = PathBuilder::stroke(px(1.5));
            let mut drawn = 0;
            for frame in first..last {
                let (place, _) = at(frame);
                if drawn == 0 { line.move_to(place) } else { line.line_to(place) }
                drawn += 1;
            }
            if drawn > 1
                && let Ok(path) = line.build()
            {
                window.paint_path(path, rgb(FULL));
            }
            if f64::from(width) / (frames.1 - frames.0) > 6.0 {
                for frame in first..last {
                    let (place, inside) = at(frame);
                    let dot = block(place.x - px(2.), place.y - px(2.), px(4.), px(4.));
                    window.paint_quad(fill(dot, rgb(if inside { CORE } else { CUT })).corner_radii(Corners::all(px(2.))));
                }
            }
        } else {
            let found = picture.clip.peaks.columns(sound, channel, frames.0, frames.1, columns);
            for (x, Column { low, high, rms }) in found.into_iter().enumerate() {
                let seconds = span.at((x as f64 + 0.5) / columns as f64);
                let inside = seconds >= start && seconds <= end;
                let gain = if inside { gain_at(seconds) } else { 1.0 };
                let (low, high, rms) = ((low * gain).clamp(-1., 1.), (high * gain).clamp(-1., 1.), (rms * gain).min(1.));
                let x = left + px(x as f32);
                let bar = block(x, middle - px(high * half), px(1.), px(((high - low) * half).max(1.)));
                window.paint_quad(fill(bar, rgb(if inside { FULL } else { CUT })));
                if inside && rms > 0.01 {
                    let core = block(x, middle - px(rms * half), px(1.), px(rms * half * 2.));
                    window.paint_quad(fill(core, rgb(CORE)));
                }
            }
        }
        if channel > 0 {
            window.paint_quad(fill(block(left, wave_top + px(band * channel as f32), bounds.size.width, px(1.)), rgb(0x2c2d31)));
        }
    }

    // What the trim cuts away.
    for (from, to) in [(left, x_of(start).max(left)), (x_of(end).min(right), right)] {
        if to > from {
            window.paint_quad(fill(block(from, wave_top, to - from, px(wave_height)), alpha(0x000000, 0.45)));
        }
    }
    // The fades as a curve over the waveform, with a handle where they end.
    for (fade, from, direction) in [(picture.edit.fade_in, start, 1.0), (picture.edit.fade_out, end, -1.0)] {
        let loud = from + fade.seconds * direction;
        if fade.seconds > 0.0 {
            let mut line = PathBuilder::stroke(px(1.5));
            for step in 0..=48 {
                let t = f64::from(step) / 48.0;
                let place = point(
                    bounds.origin.x + px((span.share(from + (loud - from) * t) * f64::from(width)) as f32),
                    wave_top + px(wave_height * (1. - fade.curve.gain(t as f32))),
                );
                if step == 0 { line.move_to(place) } else { line.line_to(place) }
            }
            if let Ok(path) = line.build() {
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| window.paint_path(path, rgb(FADE)));
            }
        }
        if (0.0..=1.0).contains(&span.share(loud)) {
            let handle = block(x_of(loud) - px(4.), wave_top, px(8.), px(8.));
            window.paint_quad(fill(handle, rgb(FADE)).corner_radii(Corners::all(px(2.))));
        }
    }
    // The trim: a line with a tab towards the inside.
    for (time, direction) in [(start, 1.0f32), (end, -1.0)] {
        if !(-1e-9..=1.0 + 1e-9).contains(&span.share(time)) {
            continue;
        }
        let x = (x_of(time)).clamp(left, right - px(2.));
        window.paint_quad(fill(block(x, wave_top, px(2.), px(wave_height)), rgb(TRIM)));
        let tab = block(if direction > 0. { x } else { x - px(8.) }, wave_top + px(wave_height - 18.), px(10.), px(18.));
        window.paint_quad(fill(tab, rgb(TRIM)).corner_radii(Corners::all(px(2.))));
    }
    // Markers: a flag on the ruler.
    for (index, marker) in picture.edit.markers.iter().enumerate() {
        if !(0.0..=1.0).contains(&span.share(marker.at)) {
            continue;
        }
        let x = x_of(marker.at);
        let color = if picture.marker == Some(index) { 0xffffff } else { MARKER };
        window.paint_quad(fill(block(x, bounds.origin.y + px(4.), px(1.), bounds.size.height - px(4.)), alpha(color, 0.8)));
        let mut flag = PathBuilder::fill();
        let top = bounds.origin.y + px(3.);
        flag.move_to(point(x, top));
        flag.line_to(point(x + px(9.), top + px(4.)));
        flag.line_to(point(x, top + px(9.)));
        flag.close();
        if let Ok(path) = flag.build() {
            window.paint_path(path, rgb(color));
        }
    }
    if let Some(time) = picture.hover {
        window.paint_quad(fill(block(x_of(time), wave_top, px(1.), px(wave_height)), alpha(0xffffff, 0.18)));
    }
    if (0.0..=1.0).contains(&span.share(picture.playhead)) {
        let x = x_of(picture.playhead);
        let color = if picture.playing { 0xff5c5c } else { 0xffffff };
        window.paint_quad(fill(block(x, bounds.origin.y, px(1.5), bounds.size.height), rgb(color)));
    }
}

/// The whole clip, small, with the part in view.
pub fn paint_overview(bounds: Bounds<Pixels>, picture: &Picture, window: &mut Window) {
    let sound = &picture.clip.sound;
    let duration = sound.duration().max(1e-6);
    let width = f32::from(bounds.size.width).max(1.);
    let height = f32::from(bounds.size.height);
    window.paint_quad(fill(bounds, rgb(0x101114)));
    let columns = width.ceil() as usize;
    let (start, end) = picture.edit.range(duration);
    let middle = bounds.origin.y + px(height / 2.);
    for (x, column) in picture.clip.peaks.columns(sound, 0, 0.0, sound.frames.len() as f64, columns).into_iter().enumerate() {
        let seconds = duration * (x as f64 + 0.5) / columns as f64;
        let inside = seconds >= start && seconds <= end;
        let half = height * 0.45;
        let bar = block(bounds.origin.x + px(x as f32), middle - px(column.high * half), px(1.), px(((column.high - column.low) * half).max(1.)));
        window.paint_quad(fill(bar, rgb(if inside { 0x3a7fb5 } else { CUT })));
    }
    let x_of = |seconds: f64| bounds.origin.x + px((seconds / duration * f64::from(width)) as f32);
    let (from, to) = (x_of(picture.span.start), x_of(picture.span.end));
    window.paint_quad(fill(block(from, bounds.origin.y, (to - from).max(px(3.)), bounds.size.height), alpha(0xffffff, 0.12)));
    for edge in [from, to - px(1.)] {
        window.paint_quad(fill(block(edge, bounds.origin.y, px(1.), bounds.size.height), alpha(0xffffff, 0.6)));
    }
    window.paint_quad(fill(block(x_of(picture.playhead), bounds.origin.y, px(1.), bounds.size.height), rgb(0xff5c5c)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_the_time_under_the_mouse_and_stays_in_the_clip() {
        let view = Span { start: 2.0, end: 6.0 };
        let closer = view.zoomed(0.5, 0.25);
        assert_eq!(closer.length(), 2.0);
        assert!((closer.at(0.25) - view.at(0.25)).abs() < 1e-12);
        assert_eq!(view.zoomed(10.0, 0.5).inside(10.0, 48_000), Span::whole(10.0));
        assert_eq!(view.moved(100.0).inside(10.0, 48_000), Span { start: 6.0, end: 10.0 });
        let closest = view.zoomed(1e-9, 0.5).inside(10.0, 48_000);
        assert!((closest.length() * 48_000.0 - 32.0).abs() < 1e-6);
    }

    #[test]
    fn the_ruler_has_round_steps() {
        let second = ruler_step(Span { start: 0.0, end: 10.0 }, 900., 90., Units::Seconds, 48_000);
        assert!((second - 1.0).abs() < 1e-9, "{second}");
        assert_eq!(ruler_step(Span { start: 0.0, end: 300.0 }, 900., 90., Units::Seconds, 48_000), 30.0);
        let frames = ruler_step(Span { start: 0.0, end: 0.01 }, 900., 90., Units::Frames, 48_000) * 48_000.0;
        assert!((frames - 50.0).abs() < 1e-6, "{frames}");
        assert_eq!(marks(Span { start: 0.5, end: 2.5 }, 1.0).collect::<Vec<_>>(), [1.0, 2.0]);
        assert_eq!(Units::Seconds.format(75.25, 48_000), "1:15.250");
        assert_eq!(Units::Frames.format(0.5, 48_000), "24000");
    }
}
