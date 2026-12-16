//! The Output Log as a drawer that rises from the bottom of the main
//! window, like the Unreal console drawer.
//!
//! - The "Output Log" button in the status bar opens and closes it; a
//!   double click detaches the Output Log into a floating window.
//! - The height is changed by dragging the top edge and is kept between
//!   sessions (preferences). Esc or a click outside closes it.
//! - There is only one panel: if the Output Log is already in the layout, the button
//!   brings it to the front there instead of opening the drawer; "Dock in Layout"
//!   puts it back in the dock.
//! - The native game window cannot be covered: if the drawer covers the
//!   viewport, the game shrinks to the part that stays uncovered (see
//!   [`OutputDrawer::cover_top`] and the Viewport panel).

use super::Workspace;
use crate::panels::PanelKind;
use crate::settings::{self, Settings};
use gpui::{App, AppContext as _, Context, Entity, Global, Pixels, Window, px};
use std::time::{Duration, Instant};

/// Duration of the open and close animation.
pub const ANIMATION: Duration = Duration::from_millis(150);
pub const MIN_HEIGHT: f32 = 120.;
pub const MAX_FRACTION: f32 = 0.8;
pub const DEFAULT_FRACTION: f32 = 0.33;
/// Height of the status bar, on which the drawer rests.
pub const STATUS_BAR_HEIGHT: f32 = 26.;
/// Height of the main window header, which is always visible.
pub const HEADER_HEIGHT: f32 = 61.;

pub struct OutputDrawer {
    open: bool,
    /// When `open` changed, for the animation.
    changed_at: Option<Instant>,
    /// The top edge is being dragged right now.
    pub resizing: bool,
    /// When a click outside closed it: the click on the button that arrives
    /// right after must not reopen it.
    closed_by_click_at: Option<Instant>,
    /// Warnings and errors already seen (see `LogBuffer::problem_counts`).
    seen: (u64, u64),
}

struct GlobalDrawer(Entity<OutputDrawer>);

impl Global for GlobalDrawer {}

/// The height of the drawer for a window `window_height` tall: the chosen
/// fraction, not less than [`MIN_HEIGHT`], not more than 80% of the window and never
/// above the header and the status bar.
pub fn clamp_height(fraction: f32, window_height: f32) -> f32 {
    let available = (window_height - HEADER_HEIGHT - STATUS_BAR_HEIGHT).max(0.);
    let max = (window_height * MAX_FRACTION).min(available);
    (fraction * window_height).max(MIN_HEIGHT).min(max).max(0.)
}

/// Soft exit: fast at the start, slow at the end.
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
        // Esc closes the drawer, wherever the focus is in the editor.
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

    /// How open it is, from 0 to 1, counting the animation.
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

    /// To draw: open, or still closing.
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
        // At the end of the animation a full redraw is needed: the dock caches
        // the panel views, and without it the viewport would not tell the
        // game its new size.
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(ANIMATION + Duration::from_millis(20)).await;
            cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    }

    /// A click outside the drawer closes it.
    pub fn close_by_click(&mut self, cx: &mut Context<Self>) {
        if self.open && !self.resizing {
            self.closed_by_click_at = Some(Instant::now());
            self.set_open(false, cx);
        }
    }

    pub fn mark_seen(&mut self, counts: (u64, u64)) {
        self.seen = counts;
    }

    /// Warnings and errors that arrived since the Output Log was looked at.
    pub fn unseen(&self, counts: (u64, u64)) -> (u64, u64) {
        (counts.0.saturating_sub(self.seen.0), counts.1.saturating_sub(self.seen.1))
    }

    /// Where the drawer begins (window coordinates, at its full
    /// height), if the window is the main one and the drawer is visible. The viewport uses it to
    /// shrink the game to the uncovered part.
    pub fn cover_top(window: &Window, cx: &App) -> Option<Pixels> {
        let drawer = Self::global(cx);
        // Also while closing: the game returns whole only when the
        // drawer has vanished completely.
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

    /// Click on the "Output Log" button. The first click of a double click opens
    /// (or closes) the drawer; the second cancels it and detaches the panel.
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

    /// Shows the Output Log, wherever it is.
    pub fn reveal(cx: &mut App) {
        let workspace = Workspace::global(cx);
        if workspace.read(cx).locate(PanelKind::OutputLog, cx).is_some() {
            workspace.update(cx, |workspace, cx| workspace.show_panel(PanelKind::OutputLog, cx));
        } else {
            Self::global(cx).update(cx, |drawer, cx| drawer.set_open(true, cx));
        }
    }

    /// Opens or closes the drawer; if the Output Log is in the layout it shows it there.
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

    /// New height, as a fraction of the main window height.
    pub fn set_fraction(fraction: f32, cx: &mut App) {
        settings::update(cx, |settings| settings.output_drawer_height = fraction);
    }

    /// "Dock in Layout": the panel returns to the dock below the viewport.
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
        // A third of 900 px.
        assert_eq!(clamp_height(0.33, 900.), 297.);
        // Never less than 120 px.
        assert_eq!(clamp_height(0.05, 900.), MIN_HEIGHT);
        // Never more than 80%.
        assert_eq!(clamp_height(0.95, 900.), 720.);
        // In a short window the space between header and status bar wins.
        assert_eq!(clamp_height(0.8, 200.), 200. - HEADER_HEIGHT - STATUS_BAR_HEIGHT);
    }

    #[test]
    fn easing_reaches_the_ends() {
        assert_eq!(ease_out(0.), 0.);
        assert_eq!(ease_out(1.), 1.);
        assert!(ease_out(0.5) > 0.5);
    }
}
