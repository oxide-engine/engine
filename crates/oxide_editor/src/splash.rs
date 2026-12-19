//! The startup splash: a borderless 960×540 window that stays open
//! while the editor starts the game and loads its scene. Meanwhile the editor
//! windows open hidden and appear when the scene is
//! ready (or the game fails, or after a maximum time).
//!
//! The design follows `docs/brand/README.md` (Splash section): background, glow and
//! logo are images exported from EffectCraft (`assets/brand/splash-*.png`),
//! while the breathing glow, streaks, version, status and progress bar
//! are animated and written by the editor. The streaks redo the same numbers as the video
//! (`docs/brand/motion/splash.jsx`): same generator, same seed.
//!
//! It is turned off from Editor Preferences › Startup or, for a single start,
//! with `--nosplash`.

use crate::i18n::{tr, trf};
use crate::session::{Loading, Session};
use crate::settings;
use crate::ui;
use crate::workspace::Workspace;
use gpui::{
    App, AppContext as _, Bounds, Context, Image, ImageFormat, IntoElement, Render, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, img, prelude::*, px, rgb, size,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Size of the window in logical pixels; the images are at double.
const WIDTH: f32 = 960.;
const HEIGHT: f32 = 540.;

const BACKGROUND: u32 = 0x121110;
const ORANGE: u32 = 0xDB4316;
const PAPER: u32 = 0xF2EEEA;
const TEXT_DIM: u32 = 0x8A817A;
const TRACK: u32 = 0x2A2522;

/// Progress bar: x, y, width, height.
const BAR: (f32, f32, f32, f32) = (90., 489., 780., 2.);
/// Status text: x and baseline, size.
const STATUS: (f32, f32, f32) = (90., 478., 13.);
/// The name of the project being opened, in bold over the status: x and baseline, size.
const PROJECT: (f32, f32, f32) = (90., 450., 22.);
/// Version under the wordmark: x and baseline, size.
const VERSION: (f32, f32, f32) = (228., 310., 20.);
/// Lato: ascent and descent in em (hhea 1974 and 426 over 2000). With
/// a line height equal to their sum the baseline falls at `ascent` from the
/// top edge of the row.
const LATO_ASCENT: f32 = 0.987;
const LATO_LINE: f32 = 1.2;

/// Duration of the animation loop, as in the video.
const LOOP: f32 = 4.;
/// The splash stays at least this long, so as not to flash when everything is fast.
const MIN_TIME: Duration = Duration::from_millis(1200);
/// After a game error it stays long enough to read it, then the editor appears
/// (the error is also in the status bar and in the Output Log).
const PROBLEM_TIME: Duration = Duration::from_millis(2500);
/// Beyond this the editor appears anyway.
const MAX_TIME: Duration = Duration::from_secs(90);

/// Opens the splash. Returns false if the window does not open: then the
/// editor windows must be shown right away.
pub fn open(cx: &mut App) -> bool {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx))),
        titlebar: Some(TitlebarOptions {
            title: Some("OxideEngine".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    match cx.open_window(options, |_, cx| cx.new(|cx| SplashView::new(cx))) {
        Ok(handle) => {
            cx.set_global(OpenSplash(handle.into()));
            true
        }
        Err(err) => {
            eprintln!("cannot open the splash screen: {err}");
            false
        }
    }
}

/// The splash window while it is open, for `editor.screenshot window=splash`.
struct OpenSplash(gpui::AnyWindowHandle);

impl gpui::Global for OpenSplash {}

/// The splash's window, if it is open.
pub fn hwnd(cx: &mut App) -> Option<isize> {
    let handle = cx.try_global::<OpenSplash>()?.0;
    handle.update(cx, |_, window, _| crate::win32::hwnd_of(window)).ok().flatten()
}

fn png(bytes: &'static [u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()))
}

struct SplashView {
    background: Arc<Image>,
    glow: Arc<Image>,
    logo: Arc<Image>,
    streaks: Vec<Streak>,
    started: Instant,
    last_frame: Instant,
    /// The drawn progress: it chases the real one with a soft pace.
    shown: f32,
    /// The current step and since when.
    step: Option<(Loading, Instant)>,
    problem_since: Option<Instant>,
    closing: bool,
}

impl SplashView {
    fn new(cx: &mut Context<Self>) -> Self {
        // Redraws right away when loading advances (besides the animation cycle).
        cx.observe(&Session::global(cx), |_, _, cx| cx.notify()).detach();
        let now = Instant::now();
        Self {
            background: png(include_bytes!("../assets/brand/splash-background.png")),
            glow: png(include_bytes!("../assets/brand/splash-glow.png")),
            logo: png(include_bytes!("../assets/brand/splash-logo.png")),
            streaks: streaks(),
            started: now,
            last_frame: now,
            shown: 0.,
            step: None,
            problem_since: None,
            closing: false,
        }
    }

    /// Target progress and status text from the point the session is at.
    fn progress(&mut self, cx: &App) -> (f32, SharedString, bool) {
        let session = Session::global(cx);
        let session = session.read(cx);
        if session.state.is_problem() {
            return (self.shown, session.status().0, true);
        }
        let loading = session.loading;
        let since = match self.step {
            Some((step, since)) if step == loading => since,
            _ => {
                let now = Instant::now();
                self.step = Some((loading, now));
                now
            }
        };
        let (from, to, label) = match loading {
            // Compilation can last minutes: the cargo line says how far along it is.
            Loading::Building => (0.02, 0.45, session.status().0),
            Loading::Assets => (0.45, 0.5, tr("Importing assets…")),
            Loading::Game => (0.5, 0.7, tr("Loading the level…")),
            Loading::Reflection => (0.7, 0.8, tr("Preparing the editor…")),
            Loading::Scene => (0.8, 0.95, tr("Loading the scene…")),
            Loading::Done => (1., 1., tr("Ready")),
        };
        // Within a step the target gets closer to the end without ever reaching it:
        // the bar does not stop while waiting for the game.
        let waited = since.elapsed().as_secs_f32();
        (from + (to - from) * (1. - (-waited / 3.).exp()), label, false)
    }

    /// Closes the splash and shows the editor, only once.
    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.closing = true;
        cx.defer_in(window, |_, window, cx| {
            // First the editor and then the close: the app is never left without windows.
            Workspace::reveal(cx);
            window.remove_window();
        });
    }
}

impl Render for SplashView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        let elapsed = now - self.started;
        let t = elapsed.as_secs_f32();

        let (target, status, problem) = self.progress(cx);
        self.shown += (target - self.shown) * (1. - (-dt * 6.).exp());
        if (target - self.shown).abs() < 0.002 {
            self.shown = target;
        }
        if problem {
            self.problem_since.get_or_insert(now);
        }
        let done = self.shown >= 1. && elapsed >= MIN_TIME;
        let failed = self.problem_since.is_some_and(|since| now - since >= PROBLEM_TIME);
        // While the game compiles the maximum time does not count: the splash
        // closes when the game is ready or on the compilation error.
        let building = Session::global(cx).read(cx).is_building();
        if done || failed || (elapsed >= MAX_TIME && !building) {
            self.finish(window, cx);
        } else {
            window.request_animation_frame();
        }

        let version = if let Some(build) = crate::help::build_number() {
            trf("Version {version} (build {build})", &[("version", &env!("CARGO_PKG_VERSION")), ("build", &build)])
        } else if cfg!(debug_assertions) {
            trf("Version {version} (Debug)", &[("version", &env!("CARGO_PKG_VERSION"))])
        } else {
            trf("Version {version}", &[("version", &env!("CARGO_PKG_VERSION"))])
        };
        let project = crate::project::ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.project.name().to_owned());
        let glow = 0.10 + 0.04 * (std::f32::consts::TAU * t / LOOP).sin();
        let (bar_x, bar_y, bar_w, bar_h) = BAR;

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(BACKGROUND))
            .font_family(settings::BRAND_FONT)
            .window_control_area(gpui::WindowControlArea::Drag)
            .child(img(self.background.clone()).absolute().top_0().left_0().size_full())
            .child(img(self.glow.clone()).absolute().top_0().left_0().size_full().opacity(glow))
            .children(self.streaks.iter().map(|streak| streak.render(t)))
            .child(img(self.logo.clone()).absolute().top_0().left_0().size_full())
            .child(text(VERSION, version, TEXT_DIM))
            .children(project.map(|name| {
                // A long name ends with an ellipsis at the width of the bar.
                text(PROJECT, name, PAPER).font_weight(gpui::FontWeight::BOLD).max_w(px(BAR.2)).overflow_hidden().text_ellipsis()
            }))
            .child(text(STATUS, status.to_string(), TEXT_DIM))
            .child(
                div()
                    .absolute()
                    .left(px(bar_x))
                    .top(px(bar_y))
                    .w(px(bar_w))
                    .h(px(bar_h))
                    .rounded(px(bar_h / 2.))
                    .bg(rgb(TRACK))
                    .child(div().h_full().w(px(bar_w * self.shown.clamp(0., 1.))).rounded(px(bar_h / 2.)).bg(rgb(ORANGE))),
            )
    }
}

/// A row of Lato with the baseline at `(x, baseline)`.
fn text((x, baseline, size): (f32, f32, f32), content: String, color: u32) -> gpui::Div {
    div()
        .absolute()
        .left(px(x))
        .top(px(baseline - LATO_ASCENT * size))
        .text_size(px(size))
        .line_height(px(LATO_LINE * size))
        .whitespace_nowrap()
        .text_color(rgb(color))
        .child(content)
}

/// A streak: a rounded rectangle that crosses the window from left
/// to right and starts over, with a period that divides the loop. Measures in pixels
/// of the 1920×1080 composition (the window is half).
#[derive(Debug, Clone, PartialEq)]
struct Streak {
    row: f32,
    len: f32,
    height: f32,
    color: u32,
    opacity: f32,
    speed: f32,
    x0: f32,
}

/// Path of a streak before restarting: beyond the width plus the longest streak.
const STREAK_TRAVEL: f32 = 2400.;

impl Streak {
    fn left(&self, t: f32) -> f32 {
        (self.x0 + self.speed * t).rem_euclid(STREAK_TRAVEL) - self.len
    }

    fn render(&self, t: f32) -> impl IntoElement {
        let scale = WIDTH / 1920.;
        div()
            .absolute()
            .left(px(self.left(t) * scale))
            .top(px((self.row - self.height / 2.).round() * scale))
            .w(px(self.len * scale))
            .h(px(self.height * scale))
            .rounded_full()
            .bg(ui::with_alpha(self.color, self.opacity))
    }
}

/// The streaks of the video, with the generator of `splash.jsx` (Park–Miller, seed 7)
/// and the draws in the same order.
fn streaks() -> Vec<Streak> {
    let mut seed: u64 = 7;
    let mut random = move || {
        seed = seed * 16807 % 2_147_483_647;
        (seed - 1) as f64 / 2_147_483_646.
    };
    // The first four rows retrace the slits of the ghost sign (center 560, scale 640/237).
    let ghost_k = 640. / 237.;
    let slot_rows = [-113., -44., 44., 113.];
    let mut rows: Vec<f64> = slot_rows.iter().map(|s| 560. + s * ghost_k).collect();
    for _ in 0..10 {
        rows.push(80. + random() * 920.);
    }
    rows.iter()
        .enumerate()
        .map(|(i, &row)| {
            let slot = i < slot_rows.len();
            let len = 140. + (random() * 320.).round();
            let height = if slot { 8. } else { 2. + (random() * 6.).round() };
            let color = if random() < 0.2 { PAPER } else { ORANGE };
            let opacity = if slot { 45. } else { 8. + (random() * 30.).round() };
            let speed = (1. + (random() * 3.).floor()) * STREAK_TRAVEL as f64 / LOOP as f64;
            let x0 = (random() * STREAK_TRAVEL as f64).round();
            Streak {
                row: row as f32,
                len: len as f32,
                height: height as f32,
                color,
                opacity: opacity as f32 / 100.,
                speed: speed as f32,
                x0: x0 as f32,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaks_match_the_video() {
        let streaks = streaks();
        assert_eq!(streaks.len(), 14);
        // The third level of the video: `var dx = (1938 + 1800 * time) % 2400`
        // (read from docs/brand/motion/splash.ecproj).
        assert_eq!(streaks[2].x0, 1938.);
        assert_eq!(streaks[2].speed, 1800.);
    }

    #[test]
    fn streaks_loop_seamlessly() {
        for streak in streaks() {
            assert!((streak.left(0.) - streak.left(LOOP)).abs() < 0.01, "{streak:?}");
        }
    }
}
