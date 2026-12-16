//! The scrollbar of the Output Log with a preview of the whole log:
//! one dash per line, yellow or red for warnings and errors, so you can see
//! at once where they are. It is clicked and dragged like a normal bar.

use crate::log::Level;
use crate::ui;
use gpui::{Bounds, Pixels, Window, fill, point, px, rgb, size};
use gpui_component::scroll::ScrollbarHandle;

/// Width of the preview and of the bar to its right.
pub const WIDTH: f32 = 74.;
const BAR: f32 = 10.;
/// Height of a line when they all fit.
const LINE: f32 = 3.;
/// Step used to draw when there are too many.
const STEP: f32 = 2.;
const MIN_THUMB: f32 = 16.;
/// Characters of a line that fills the preview.
const FULL_LINE: f32 = 160.;

/// A log line in the preview.
#[derive(Debug, Clone, Copy)]
pub struct Mark {
    pub level: Level,
    pub length: u32,
    pub divider: bool,
}

/// The part in view: where it starts and how tall it is, in pixels of the bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thumb {
    pub top: f32,
    pub height: f32,
}

/// How tall the preview of `count` lines is in a bar `height` tall.
fn map_height(count: usize, height: f32) -> f32 {
    (count as f32 * LINE).min(height)
}

/// `None` if everything is already in view.
pub fn thumb(count: usize, height: f32, view: f32, content: f32, scrolled: f32) -> Option<Thumb> {
    if view <= 0. || content <= view + 1. {
        return None;
    }
    let map = map_height(count, height);
    let tall = (view / content * map).max(MIN_THUMB).min(map);
    let progress = (scrolled / (content - view)).clamp(0., 1.);
    Some(Thumb { top: progress * (map - tall), height: tall })
}

/// How far to scroll so that the part in view starts at `top`.
pub fn scroll_for(top: f32, count: usize, height: f32, view: f32, content: f32) -> f32 {
    let Some(thumb) = thumb(count, height, view, content, 0.) else { return 0. };
    let free = map_height(count, height) - thumb.height;
    if free <= 0. { 0. } else { (top / free).clamp(0., 1.) * (content - view) }
}

/// View, content and how far it has already been scrolled.
pub fn measure(handle: &dyn ScrollbarHandle) -> (f32, f32, f32) {
    (f32::from(handle.viewport_bounds().size.height), f32::from(handle.content_size().height), -f32::from(handle.offset().y))
}

pub fn paint(bounds: Bounds<Pixels>, marks: &[Mark], handle: &dyn ScrollbarHandle, dragging: bool, window: &mut Window) {
    let height = f32::from(bounds.size.height);
    let inner = WIDTH - BAR - 6.;
    let map = map_height(marks.len(), height);
    let left = bounds.left() + px(4.);
    let bar = bounds.right() - px(BAR);
    window.paint_quad(fill(Bounds::new(point(bar, bounds.top()), size(px(BAR), bounds.size.height)), rgb(0x1c1c1c)));
    if !marks.is_empty() {
        let rows = (map / STEP.max(map / marks.len() as f32)).round().max(1.) as usize;
        let tall = map / rows as f32;
        for row in 0..rows {
            let from = row * marks.len() / rows;
            let to = ((row + 1) * marks.len() / rows).max(from + 1).min(marks.len());
            let Some(worst) = marks[from..to].iter().max_by_key(|mark| mark.level) else { continue };
            let length = marks[from..to].iter().map(|mark| mark.length).max().unwrap_or(0);
            let y = bounds.top() + px(row as f32 * tall);
            let divider = marks[from..to].iter().any(|mark| mark.divider);
            let (color, wide) = match worst.level {
                Level::Error => (ui::with_alpha(ui::ERROR, 1.), inner),
                Level::Warn => (ui::with_alpha(ui::WARN, 0.85), inner),
                _ if divider => (ui::with_alpha(ui::ACCENT, 0.9), inner),
                _ => (ui::with_alpha(ui::TEXT, 0.28), (length as f32 / FULL_LINE).clamp(0.05, 1.) * inner),
            };
            let stroke = px((tall - 1.).max(1.));
            window.paint_quad(fill(Bounds::new(point(left, y), size(px(wide), stroke)), color));
            if worst.level >= Level::Warn {
                window.paint_quad(fill(Bounds::new(point(bar, y), size(px(BAR), px(tall.max(2.)))), color));
            }
        }
    }
    let (view, content, scrolled) = measure(handle);
    if let Some(thumb) = thumb(marks.len(), height, view, content, scrolled) {
        let top = bounds.top() + px(thumb.top);
        let color = |alpha: f32| ui::with_alpha(0xffffff, if dragging { alpha * 1.6 } else { alpha });
        window.paint_quad(fill(Bounds::new(point(bounds.left(), top), size(bounds.size.width, px(thumb.height))), color(0.08)));
        window.paint_quad(fill(Bounds::new(point(bar + px(1.), top), size(px(BAR - 2.), px(thumb.height))), color(0.28)).corner_radii(px(3.)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_log_fits() {
        assert_eq!(thumb(10, 400., 400., 180., 0.), None);
        assert_eq!(scroll_for(50., 10, 400., 400., 180.), 0.);
    }

    #[test]
    fn dragging_matches_what_is_drawn() {
        let (count, height, view, content) = (5000, 400., 400., 90_000.);
        for scrolled in [0., 12_000., 89_600.] {
            let drawn = thumb(count, height, view, content, scrolled).unwrap();
            assert!(drawn.top >= 0. && drawn.top + drawn.height <= height + 0.01);
            assert!((scroll_for(drawn.top, count, height, view, content) - scrolled).abs() < 1.);
        }
    }
}
