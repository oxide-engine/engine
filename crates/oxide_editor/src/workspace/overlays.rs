//! What the editor draws over the viewport: menus, submenus, notices.
//!
//! The game window is native and covers what GPUI draws, so it must be
//! clipped where there is something of the editor. Nobody has to declare it: after
//! every draw we look at where the viewport is no longer on top (everything above
//! it uses `occlude()`) and the exact rectangles are derived from there.

use super::Workspace;
use gpui::{App, Bounds, Hitbox, HitboxBehavior, Pixels, Window, point, px, size};

/// Search step: smaller than any menu.
const STEP_X: f32 = 40.;
const STEP_Y: f32 = 20.;
/// Step where something is already on top: smaller than the space between two notices.
const FINE_STEP_Y: f32 = 5.;
/// Step along a row inside something on top: smaller than the gaps between the
/// groups of the viewport's toolbar, where the level shows through.
const FINE_STEP_X: f32 = 4.;
/// Precision of the edges, in logical pixels.
const PRECISION: f32 = 0.1;
/// The dock separators stick out a few pixels over the viewport: they do not count.
const MARGIN: f32 = 6.;

type Runs = Vec<(f32, f32)>;

impl Workspace {
    /// To call when a viewport is drawn: marks its place.
    pub fn track_viewport(bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let id = window.window_handle().window_id();
        Self::global(cx).update(cx, |this, _| this.viewports.insert(id, hitbox));
    }

    /// To call at every window draw: as soon as it is done, it clips the
    /// game where something covers it.
    pub(super) fn watch_overlays(window: &Window, cx: &mut App) {
        window.defer(cx, |window, cx| {
            let id = window.window_handle().window_id();
            let Some(hitbox) = Self::global(cx).read(cx).viewports.get(&id).cloned() else { return };
            let Some(hwnd) = crate::win32::hwnd_of(window) else { return };
            let mut area = hitbox.bounds;
            // The Output Log drawer has its own clip, from the moment it opens.
            if let Some(top) = super::OutputDrawer::cover_top(window, cx) {
                area.size.height = area.size.height.min(top - area.origin.y);
            }
            let mut holes = covered(area, &hitbox, window);
            // The picture of a dragged asset: the level stays in view under it.
            if let Some(preview) = crate::panels::content_browser::drag_preview_bounds(cx) {
                let preview = preview.intersect(&area);
                if preview.size.width > px(0.) && preview.size.height > px(0.) {
                    holes.push(preview);
                }
            }
            let viewport = crate::session::Session::global(cx).read(cx).viewport.clone();
            viewport.set_holes(hwnd, holes, window.scale_factor());
        });
    }
}

fn covered(area: Bounds<Pixels>, hitbox: &Hitbox, window: &Window) -> Vec<Bounds<Pixels>> {
    let rect = [area.left(), area.top(), area.right(), area.bottom()].map(f32::from);
    covered_rects(rect, &|x, y| !hitbox.is_hovered_at(point(px(x), px(y)), window))
        .into_iter()
        .map(|[x0, y0, x1, y1]| Bounds::new(point(px(x0), px(y0)), size(px(x1 - x0), px(y1 - y0))))
        .collect()
}

/// The rectangles (left, top, right, bottom) of `area` where `covered` is true.
fn covered_rects(area: [f32; 4], covered: &dyn Fn(f32, f32) -> bool) -> Vec<[f32; 4]> {
    let [left, top, right, bottom] = area;
    let inner = [left + MARGIN, top + MARGIN, right - MARGIN, bottom - MARGIN];
    if inner[2] <= inner[0] || inner[3] <= inner[1] {
        return Vec::new();
    }
    // All of it is behind something, as when a document is in front of the level: that is one
    // rectangle, and looking for its gaps would take longer than drawing the window.
    if !any_open(&inner, covered) {
        return vec![area];
    }
    // Horizontal bands in which the covered runs are the same.
    let mut bands: Vec<(f32, Runs)> = vec![(top, row(&inner, inner[1], covered))];
    let mut y = inner[1];
    while y < inner[3] {
        let covered_here = bands.last().is_some_and(|(_, runs)| !runs.is_empty());
        let next = (y + if covered_here { FINE_STEP_Y } else { STEP_Y }).min(inner[3]);
        let runs = row(&inner, next, covered);
        split(&inner, y, next, runs, covered, &mut bands);
        y = next;
    }
    let mut rects = Vec::new();
    for (index, (start, runs)) in bands.iter().enumerate() {
        let end = bands.get(index + 1).map_or(bottom, |(next, _)| *next);
        for &(x0, x1) in runs {
            let x0 = if x0 <= inner[0] { left } else { x0 };
            let x1 = if x1 >= inner[2] { right } else { x1 };
            rects.push([x0, *start, x1, end]);
        }
    }
    rects
}

/// Something of `area` shows, looking at every [`STEP_X`] and [`STEP_Y`].
fn any_open(area: &[f32; 4], covered: &dyn Fn(f32, f32) -> bool) -> bool {
    let [left, top, right, bottom] = *area;
    let steps = |from: f32, to: f32, step: f32| (0..=((to - from) / step).ceil() as usize).map(move |index| (from + step * index as f32).min(to));
    steps(top, bottom, STEP_Y).any(|y| steps(left, right, STEP_X).any(|x| !covered(x, y)))
}

/// Adds the bands that begin between `y0` and `y1`.
fn split(area: &[f32; 4], y0: f32, y1: f32, last: Runs, covered: &dyn Fn(f32, f32) -> bool, bands: &mut Vec<(f32, Runs)>) {
    if bands.last().is_some_and(|(_, runs)| same(runs, &last)) {
        return;
    }
    if y1 - y0 <= PRECISION {
        bands.push((y1, last));
        return;
    }
    let middle = (y0 + y1) / 2.;
    split(area, y0, middle, row(area, middle, covered), covered, bands);
    split(area, middle, y1, last, covered, bands);
}

fn same(a: &Runs, b: &Runs) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a.0 - b.0).abs() <= PRECISION * 2. && (a.1 - b.1).abs() <= PRECISION * 2.)
}

/// The covered runs of row `y`.
fn row(area: &[f32; 4], y: f32, covered: &dyn Fn(f32, f32) -> bool) -> Runs {
    let [left, _, right, _] = *area;
    let mut runs = Runs::new();
    let mut x = left;
    let mut inside = covered(x, y);
    let mut start = left;
    while x < right {
        let next = (x + if inside { FINE_STEP_X } else { STEP_X }).min(right);
        if covered(next, y) != inside {
            let (mut a, mut b) = (x, next);
            while b - a > PRECISION {
                let middle = (a + b) / 2.;
                if covered(middle, y) == inside { a = middle } else { b = middle }
            }
            if inside {
                runs.push((start, b));
            }
            start = b;
            inside = !inside;
        }
        x = next;
    }
    if inside {
        runs.push((start, right));
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: [f32; 4] = [100., 50., 1300., 850.];

    fn check(menus: &[[f32; 4]]) {
        let inside = |rects: &[[f32; 4]], x: f32, y: f32| rects.iter().any(|r| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]);
        let found = covered_rects(AREA, &|x, y| inside(menus, x, y));
        // Every pixel of the area is covered if and only if there is a menu, except the edges.
        for y in (50..850).step_by(3) {
            for x in (100..1300).step_by(3) {
                let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
                let near = menus.iter().any(|r| [r[0], r[2]].iter().any(|e| (e - x).abs() < 1.) || [r[1], r[3]].iter().any(|e| (e - y).abs() < 1.));
                if !near {
                    assert_eq!(inside(&found, x, y), inside(menus, x, y), "{x},{y}: {found:?}");
                }
            }
        }
    }

    /// The groups of the viewport's toolbar, a few pixels apart: the level
    /// shows between them, so they are holes of their own.
    #[test]
    fn narrow_gaps_between_toolbar_groups() {
        let groups = [[20., 20., 120., 52.], [126., 20., 300., 52.], [306., 20., 420., 52.]];
        let inside = |x: f32, y: f32| groups.iter().any(|[x0, y0, x1, y1]| x >= *x0 && x <= *x1 && y >= *y0 && y <= *y1);
        let rects = covered_rects([0., 0., 1600., 900.], &inside);
        assert_eq!(rects.len(), 3, "{rects:?}");
        for (rect, group) in rects.iter().zip(groups) {
            for (a, b) in rect.iter().zip(group) {
                assert!((a - b).abs() <= 1., "{rects:?}");
            }
        }
    }

    /// It is asked at every draw of the window: with a document in front of the level it took
    /// four fifths of the time of the interface.
    #[test]
    fn a_hidden_viewport_costs_little() {
        let asked = std::cell::Cell::new(0);
        let count = |covered: bool| {
            asked.set(0);
            let rects = covered_rects(AREA, &|_, _| {
                asked.set(asked.get() + 1);
                covered
            });
            (rects, asked.get())
        };
        let (rects, points) = count(true);
        assert_eq!(rects, [AREA]);
        assert!(points < 1500, "{points}");
        let (rects, points) = count(false);
        assert!(rects.is_empty() && points < 1500, "{points}");
    }

    #[test]
    fn niente_sopra_il_viewport() {
        check(&[]);
    }

    #[test]
    fn un_menu_e_il_suo_sottomenu() {
        check(&[[300., 0., 520., 400.], [516., 221., 700., 333.]]);
    }

    #[test]
    fn menu_e_avvisi_agli_angoli() {
        check(&[[100., 50., 260., 90.], [940., 600., 1300., 700.], [940., 708., 1300., 850.]]);
    }

    #[test]
    fn i_separatori_del_dock_non_contano() {
        assert!(covered_rects(AREA, &|x, y| x < 104. || y > 847.).is_empty());
    }
}
