//! La splash di avvio: una finestra 960×540 senza bordi che resta aperta
//! mentre l'editor avvia il gioco e ne carica la scena. Le finestre
//! dell'editor intanto si aprono nascoste e compaiono quando la scena è
//! pronta (o il gioco fallisce, o dopo un tempo massimo).
//!
//! Il disegno segue `docs/brand/README.md` (sezione Splash): fondo, bagliore e
//! logo sono immagini esportate da EffectCraft (`assets/brand/splash-*.png`),
//! mentre bagliore che respira, scie, versione, stato e barra di avanzamento
//! li anima e scrive l'editor. Le scie rifanno gli stessi numeri del video
//! (`docs/brand/motion/splash.jsx`): stesso generatore, stesso seme.
//!
//! Si disattiva da Editor Preferences › Startup oppure, per un solo avvio,
//! con `--nosplash`.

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

/// Dimensione della finestra in pixel logici; le immagini sono al doppio.
const WIDTH: f32 = 960.;
const HEIGHT: f32 = 540.;

const BACKGROUND: u32 = 0x121110;
const ORANGE: u32 = 0xDB4316;
const PAPER: u32 = 0xF2EEEA;
const TEXT_DIM: u32 = 0x8A817A;
const TRACK: u32 = 0x2A2522;

/// Barra di avanzamento: x, y, larghezza, altezza.
const BAR: (f32, f32, f32, f32) = (90., 489., 780., 2.);
/// Testo di stato: x e linea di base, corpo.
const STATUS: (f32, f32, f32) = (90., 478., 13.);
/// Versione sotto la scritta: x e linea di base, corpo.
const VERSION: (f32, f32, f32) = (228., 310., 20.);
/// Lato: ascendente e discendente in em (hhea 1974 e 426 su 2000). Con
/// un'interlinea pari alla loro somma la linea di base cade a `ascent` dal
/// bordo superiore della riga.
const LATO_ASCENT: f32 = 0.987;
const LATO_LINE: f32 = 1.2;

/// Durata del loop delle animazioni, come nel video.
const LOOP: f32 = 4.;
/// La splash resta almeno questo, per non lampeggiare quando tutto è veloce.
const MIN_TIME: Duration = Duration::from_millis(1200);
/// Dopo un errore del gioco resta il tempo di leggerlo, poi l'editor compare
/// (l'errore è anche nella barra di stato e nell'Output Log).
const PROBLEM_TIME: Duration = Duration::from_millis(2500);
/// Oltre questo l'editor compare comunque.
const MAX_TIME: Duration = Duration::from_secs(90);

/// Apre la splash. Restituisce falso se la finestra non si apre: allora le
/// finestre dell'editor vanno mostrate subito.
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
        Ok(_) => true,
        Err(err) => {
            eprintln!("cannot open the splash screen: {err}");
            false
        }
    }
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
    /// L'avanzamento disegnato: insegue quello vero con un'andatura morbida.
    shown: f32,
    /// Il passo in corso e da quando.
    step: Option<(Loading, Instant)>,
    problem_since: Option<Instant>,
    closing: bool,
}

impl SplashView {
    fn new(cx: &mut Context<Self>) -> Self {
        // Ridisegna subito quando il caricamento avanza (oltre al ciclo dell'animazione).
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

    /// Avanzamento obiettivo e testo di stato dal punto in cui è la sessione.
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
            // La compilazione può durare minuti: la riga di cargo dice a che punto è.
            Loading::Building => (0.02, 0.45, session.status().0),
            Loading::Assets => (0.45, 0.5, tr("Importing assets…")),
            Loading::Game => (0.5, 0.7, tr("Loading the level…")),
            Loading::Reflection => (0.7, 0.8, tr("Preparing the editor…")),
            Loading::Scene => (0.8, 0.95, tr("Loading the scene…")),
            Loading::Done => (1., 1., tr("Ready")),
        };
        // Dentro un passo l'obiettivo si avvicina alla fine senza mai arrivarci:
        // la barra non si ferma mentre si aspetta il gioco.
        let waited = since.elapsed().as_secs_f32();
        (from + (to - from) * (1. - (-waited / 3.).exp()), label, false)
    }

    /// Chiude la splash e mostra l'editor, una volta sola.
    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.closing = true;
        cx.defer_in(window, |_, window, cx| {
            // Prima l'editor e poi la chiusura: l'app non resta mai senza finestre.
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
        // Mentre si compila il gioco il tempo massimo non conta: la splash si
        // chiude a gioco pronto o all'errore di compilazione.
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

/// Una riga di Lato con la linea di base in `(x, baseline)`.
fn text((x, baseline, size): (f32, f32, f32), content: String, color: u32) -> impl IntoElement {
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

/// Una scia: un rettangolo arrotondato che attraversa la finestra da sinistra
/// a destra e ricomincia, con periodo che divide il loop. Misure in pixel
/// della composizione 1920×1080 (la finestra è a metà).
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

/// Percorso di una scia prima di ripartire: oltre la larghezza più la scia più lunga.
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

/// Le scie del video, con il generatore di `splash.jsx` (Park–Miller, seme 7)
/// e le estrazioni nello stesso ordine.
fn streaks() -> Vec<Streak> {
    let mut seed: u64 = 7;
    let mut random = move || {
        seed = seed * 16807 % 2_147_483_647;
        (seed - 1) as f64 / 2_147_483_646.
    };
    // Le prime quattro righe ricalcano le feritoie del segno fantasma (centro 560, scala 640/237).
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
        // Il terzo livello del video: `var dx = (1938 + 1800 * time) % 2400`
        // (letto da docs/brand/motion/splash.ecproj).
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
