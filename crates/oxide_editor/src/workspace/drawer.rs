//! L'Output Log come cassetto (drawer) che sale dal basso nella finestra
//! principale, come il drawer della console di Unreal.
//!
//! - Il pulsante "Output Log" nella barra di stato lo apre e lo chiude; il
//!   doppio click stacca l'Output Log in una finestra flottante.
//! - L'altezza si cambia trascinando il bordo superiore e resta fra una
//!   sessione e l'altra (preferenze). Esc o un click fuori lo chiudono.
//! - Il pannello è uno solo: se l'Output Log è già nel layout, il pulsante lo
//!   porta in primo piano lì invece di aprire il cassetto; "Dock in Layout"
//!   lo rimette nel dock.
//! - La finestra nativa del gioco non si può coprire: se il cassetto copre il
//!   viewport, il gioco si restringe alla parte che resta scoperta (vedi
//!   [`OutputDrawer::cover_top`] e il pannello Viewport).

use super::Workspace;
use crate::panels::PanelKind;
use crate::settings::{self, Settings};
use gpui::{App, AppContext as _, Context, Entity, Global, Pixels, Window, px};
use std::time::{Duration, Instant};

/// Durata dell'animazione di apertura e chiusura.
pub const ANIMATION: Duration = Duration::from_millis(150);
pub const MIN_HEIGHT: f32 = 120.;
pub const MAX_FRACTION: f32 = 0.8;
pub const DEFAULT_FRACTION: f32 = 0.33;
/// Altezza della barra di stato, sopra cui il cassetto si appoggia.
pub const STATUS_BAR_HEIGHT: f32 = 26.;
/// Altezza della testata della finestra principale, che resta sempre visibile.
pub const HEADER_HEIGHT: f32 = 61.;

pub struct OutputDrawer {
    open: bool,
    /// Quando è cambiato `open`, per l'animazione.
    changed_at: Option<Instant>,
    /// Il bordo superiore è trascinato in questo momento.
    pub resizing: bool,
    /// Quando un click fuori l'ha chiuso: il click sul pulsante che arriva
    /// subito dopo non deve riaprirlo.
    closed_by_click_at: Option<Instant>,
    /// Avvisi ed errori già visti (vedi `LogBuffer::problem_counts`).
    seen: (u64, u64),
}

struct GlobalDrawer(Entity<OutputDrawer>);

impl Global for GlobalDrawer {}

/// L'altezza del cassetto per una finestra alta `window_height`: la frazione
/// scelta, non meno di [`MIN_HEIGHT`], non più dell'80% della finestra e mai
/// sopra la testata e la barra di stato.
pub fn clamp_height(fraction: f32, window_height: f32) -> f32 {
    let available = (window_height - HEADER_HEIGHT - STATUS_BAR_HEIGHT).max(0.);
    let max = (window_height * MAX_FRACTION).min(available);
    (fraction * window_height).max(MIN_HEIGHT).min(max).max(0.)
}

/// Uscita morbida: veloce all'inizio, lenta alla fine.
fn ease_out(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

impl OutputDrawer {
    pub fn init(cx: &mut App) {
        let drawer = cx.new(|_| Self {
            open: false,
            changed_at: None,
            resizing: false,
            closed_by_click_at: None,
            seen: (0, 0),
        });
        cx.set_global(GlobalDrawer(drawer.clone()));
        // Esc chiude il cassetto, ovunque sia il focus nell'editor.
        cx.observe_keystrokes(move |event, _, cx| {
            if event.keystroke.key == "escape" && drawer.read(cx).open {
                drawer.update(cx, |drawer, cx| drawer.set_open(false, cx));
            }
        })
        .detach();
    }

    pub fn global(cx: &App) -> Entity<OutputDrawer> {
        cx.global::<GlobalDrawer>().0.clone()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Quanto è aperto, da 0 a 1, contando l'animazione.
    pub fn progress(&self) -> f32 {
        let t = self
            .changed_at
            .map(|at| at.elapsed().as_secs_f32() / ANIMATION.as_secs_f32())
            .unwrap_or(1.);
        let t = ease_out(t);
        if self.open { t } else { 1. - t }
    }

    pub fn is_animating(&self) -> bool {
        self.changed_at.is_some_and(|at| at.elapsed() < ANIMATION)
    }

    /// Da disegnare: aperto, o ancora in chiusura.
    pub fn is_visible(&self) -> bool {
        self.open || self.is_animating()
    }

    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.open == open {
            return;
        }
        self.open = open;
        self.changed_at = Some(Instant::now());
        self.resizing = false;
        cx.notify();
        cx.refresh_windows();
        // A fine animazione serve un ridisegno completo: il dock tiene in
        // cache le viste dei pannelli, e senza il viewport non ridirebbe al
        // gioco la sua nuova dimensione.
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(ANIMATION + Duration::from_millis(20)).await;
            cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    }

    /// Un click fuori dal cassetto lo chiude.
    pub fn close_by_click(&mut self, cx: &mut Context<Self>) {
        if self.open && !self.resizing {
            self.closed_by_click_at = Some(Instant::now());
            self.set_open(false, cx);
        }
    }

    pub fn mark_seen(&mut self, counts: (u64, u64)) {
        self.seen = counts;
    }

    /// Avvisi ed errori arrivati da quando l'Output Log è stato guardato.
    pub fn unseen(&self, counts: (u64, u64)) -> (u64, u64) {
        (counts.0.saturating_sub(self.seen.0), counts.1.saturating_sub(self.seen.1))
    }

    /// Dove comincia il cassetto (coordinate della finestra, alla sua altezza
    /// piena), se la finestra è la principale e il cassetto è visibile. Il viewport la usa per
    /// restringere il gioco alla parte scoperta.
    pub fn cover_top(window: &Window, cx: &App) -> Option<Pixels> {
        let drawer = Self::global(cx);
        // Anche durante la chiusura: il gioco torna intero solo quando il
        // cassetto è sparito del tutto.
        if !drawer.read(cx).is_visible() {
            return None;
        }
        let window_id = window.window_handle().window_id();
        let workspace = Workspace::global(cx);
        if !workspace.read(cx).entry(window_id).is_some_and(|entry| entry.main) {
            return None;
        }
        let window_height = f32::from(window.viewport_size().height);
        let height = clamp_height(Settings::global(cx).output_drawer_height, window_height);
        Some(px(window_height - STATUS_BAR_HEIGHT - height))
    }

    /// Click sul pulsante "Output Log". Il primo click di un doppio click apre
    /// (o chiude) il cassetto; il secondo lo annulla e stacca il pannello.
    pub fn on_button_click(click_count: usize, cx: &mut App) {
        let drawer = Self::global(cx);
        let workspace = Workspace::global(cx);
        if click_count >= 2 {
            drawer.update(cx, |drawer, cx| drawer.set_open(false, cx));
            Workspace::float_panel(&workspace, PanelKind::OutputLog, cx);
            return;
        }
        Self::toggle(cx);
    }

    /// Mostra l'Output Log, dov'è.
    pub fn reveal(cx: &mut App) {
        let workspace = Workspace::global(cx);
        if workspace.read(cx).locate(PanelKind::OutputLog, cx).is_some() {
            workspace.update(cx, |workspace, cx| workspace.show_panel(PanelKind::OutputLog, cx));
        } else {
            Self::global(cx).update(cx, |drawer, cx| drawer.set_open(true, cx));
        }
    }

    /// Apre o chiude il cassetto; se l'Output Log è nel layout lo mostra lì.
    pub fn toggle(cx: &mut App) {
        let drawer = Self::global(cx);
        let workspace = Workspace::global(cx);
        if workspace.read(cx).locate(PanelKind::OutputLog, cx).is_some() {
            workspace.update(cx, |workspace, cx| workspace.show_panel(PanelKind::OutputLog, cx));
            return;
        }
        let just_closed = drawer
            .read(cx)
            .closed_by_click_at
            .is_some_and(|at| at.elapsed() < Duration::from_millis(300));
        let open = !drawer.read(cx).open && !just_closed;
        drawer.update(cx, |drawer, cx| drawer.set_open(open, cx));
    }

    /// Nuova altezza, come frazione dell'altezza della finestra principale.
    pub fn set_fraction(fraction: f32, cx: &mut App) {
        settings::update(cx, |settings| settings.output_drawer_height = fraction);
    }

    /// "Dock in Layout": il pannello torna nel dock sotto il viewport.
    pub fn dock_in_layout(cx: &mut App) {
        let drawer = Self::global(cx);
        drawer.update(cx, |drawer, cx| drawer.set_open(false, cx));
        let workspace = Workspace::global(cx);
        workspace.update(cx, |workspace, cx| workspace.dock_below_viewport(PanelKind::OutputLog, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_respects_the_limits() {
        // Un terzo di 900 px.
        assert_eq!(clamp_height(0.33, 900.), 297.);
        // Mai meno di 120 px.
        assert_eq!(clamp_height(0.05, 900.), MIN_HEIGHT);
        // Mai più dell'80%.
        assert_eq!(clamp_height(0.95, 900.), 720.);
        // In una finestra bassa vince lo spazio fra testata e barra di stato.
        assert_eq!(clamp_height(0.8, 200.), 200. - HEADER_HEIGHT - STATUS_BAR_HEIGHT);
    }

    #[test]
    fn easing_reaches_the_ends() {
        assert_eq!(ease_out(0.), 0.);
        assert_eq!(ease_out(1.), 1.);
        assert!(ease_out(0.5) > 0.5);
    }
}
