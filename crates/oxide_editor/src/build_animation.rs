//! The looping "building" animation shown while the game compiles: the OE mark
//! filled one small block at a time, each raining from the top into place, row
//! by row from the bottom like a snake (left to right, then right to left); a
//! flash when the mark is complete, then a fade and a new round.
//!
//! The blocks come from the brand mark (`assets/brand/mark.png`) sampled on a
//! 16×16 grid, so the animation follows the logo if the logo changes.

use gpui::{Bounds, Hsla, IntoElement, Pixels, Styled as _, canvas, fill, point, px, size};
use std::sync::OnceLock;
use std::time::Instant;

/// Cells per side of the grid.
const GRID: usize = 16;
/// Seconds to drop every block.
const BUILD: f32 = 4.2;
/// Seconds one block takes to fall from above the top edge into place.
const FALL: f32 = 0.22;
/// The finished mark holds, flashes, then fades out.
const HOLD: f32 = 0.9;
const FADE: f32 = 0.4;
const PERIOD: f32 = BUILD + HOLD + FADE;
/// Blocks start this many cells above the top edge.
const ABOVE: f32 = 1.5;

const ORANGE: u32 = 0xdb4316;
const FLASH: u32 = 0xffb089;

/// The filled cells of the mark, in the order they are placed: row by row
/// from the bottom, alternating left to right and right to left.
fn cells() -> &'static [(usize, usize)] {
    static CELLS: OnceLock<Vec<(usize, usize)>> = OnceLock::new();
    CELLS.get_or_init(|| {
        let Ok(mark) = image::load_from_memory(include_bytes!("../assets/brand/mark.png")) else { return Vec::new() };
        let mark = mark.to_rgba8();
        let cells = sample(mark.width() as usize, mark.height() as usize, |x, y| mark.get_pixel(x as u32, y as u32)[3]);
        let mut cells = cells;
        cells.sort_by_key(|&(column, row)| snake_key(column, row));
        cells
    })
}

/// Order key for the snake: bottom row first; even rows (counted from the
/// bottom) left to right, odd rows right to left.
fn snake_key(column: usize, row: usize) -> (usize, usize) {
    let from_bottom = GRID - 1 - row;
    (from_bottom, if from_bottom % 2 == 0 { column } else { GRID - 1 - column })
}

/// The grid cells whose average alpha is above a threshold.
fn sample(width: usize, height: usize, alpha: impl Fn(usize, usize) -> u8) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if width < GRID || height < GRID {
        return out;
    }
    let (cell_w, cell_h) = (width / GRID, height / GRID);
    for row in 0..GRID {
        for column in 0..GRID {
            let mut sum = 0u32;
            for y in row * cell_h..(row + 1) * cell_h {
                for x in column * cell_w..(column + 1) * cell_w {
                    sum += u32::from(alpha(x, y));
                }
            }
            if sum / (cell_w * cell_h) as u32 > 110 {
                out.push((column, row));
            }
        }
    }
    out
}

fn color(hex: u32, alpha: f32) -> Hsla {
    let mut color: Hsla = gpui::rgb(hex).into();
    color.a = alpha.clamp(0., 1.);
    color
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0., 1.);
    let channel = |shift: u32| {
        let (a, b) = (((a >> shift) & 0xff) as f32, ((b >> shift) & 0xff) as f32);
        ((a + (b - a) * t).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (1. - t).powi(3)
}

/// Where a block of grid row `row` is at time `t` of the loop: vertical
/// offset in cells and opacity; `None` before it starts falling. Blocks start
/// one after the other and fall from above the top edge.
pub fn block_state(index: usize, count: usize, row: usize, t: f32) -> Option<(f32, f32)> {
    let start = index as f32 / count.max(1) as f32 * (BUILD - FALL);
    let progress = (t - start) / FALL;
    if progress < 0. {
        return None;
    }
    let fade = if t > BUILD + HOLD { 1. - (t - BUILD - HOLD) / FADE } else { 1. };
    let drop = row as f32 + ABOVE;
    Some((-(1. - ease_in_out(progress)) * drop, (progress * 3.).clamp(0., 1.) * fade))
}

/// Accelerates like a falling block, with a soft landing.
fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t < 0.75 { (t / 0.75).powi(2) * 0.96 } else { 0.96 + ease_out((t - 0.75) / 0.25) * 0.04 }
}

/// The animation, `side` pixels wide and high. It repaints every frame while
/// it is on screen.
pub fn element(side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _| {
            static START: OnceLock<Instant> = OnceLock::new();
            let t = START.get_or_init(Instant::now).elapsed().as_secs_f32() % PERIOD;
            let cells = cells();
            let cell = f32::from(bounds.size.width) / GRID as f32;
            let gap = (cell * 0.14).max(0.6);
            let block = |column: usize, row: f32, color: Hsla| {
                let origin = point(bounds.origin.x + px(column as f32 * cell + gap / 2.), bounds.origin.y + px(row * cell + gap / 2.));
                fill(Bounds::new(origin, size(px(cell - gap), px(cell - gap))), color).corner_radii(px(cell * 0.18))
            };
            // The silhouette to fill, faint.
            for &(column, row) in cells {
                window.paint_quad(block(column, row as f32, color(0xffffff, 0.06)));
            }
            // A flash runs through the finished mark.
            let flash = if (BUILD..BUILD + HOLD).contains(&t) { ((t - BUILD) / HOLD * std::f32::consts::PI).sin() } else { 0. };
            for (index, &(column, row)) in cells.iter().enumerate() {
                let Some((offset, alpha)) = block_state(index, cells.len(), row, t) else { continue };
                let wave = (flash * (1. - (row as f32 / GRID as f32 - (t - BUILD) / HOLD).abs() * 2.)).max(0.);
                window.paint_quad(block(column, row as f32 + offset, color(mix(ORANGE, FLASH, wave), alpha)));
            }
            window.request_animation_frame();
        },
    )
    .w(px(side))
    .h(px(side))
    .flex_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_becomes_blocks() {
        let cells = cells();
        // A ring with three arms: well over a third of the grid, never all of it.
        assert!(cells.len() > GRID * GRID / 3 && cells.len() < GRID * GRID, "{}", cells.len());
        // Row by row from the bottom, as a snake.
        assert!(cells.first().unwrap().1 >= cells.last().unwrap().1);
        assert!(cells.windows(2).all(|pair| snake_key(pair[0].0, pair[0].1) < snake_key(pair[1].0, pair[1].1)));
        assert_eq!(snake_key(0, GRID - 1), (0, 0));
        assert_eq!(snake_key(0, GRID - 2), (1, GRID - 1), "the second row goes right to left");
    }

    #[test]
    fn blocks_fall_into_place_and_fade_at_the_end() {
        assert_eq!(block_state(10, 10, 4, 0.0), None);
        let (offset, alpha) = block_state(0, 10, 4, FALL).unwrap();
        assert!(offset.abs() < 1e-4 && (alpha - 1.).abs() < 1e-4);
        // At the start it is above the top edge, then it falls.
        let (above, _) = block_state(0, 10, 4, 0.001).unwrap();
        assert!(above < -4.);
        let (halfway, _) = block_state(0, 10, 4, FALL / 2.).unwrap();
        assert!(halfway > above && halfway < 0.);
        let (_, gone) = block_state(0, 10, 4, PERIOD - 0.001).unwrap();
        assert!(gone < 0.05);
    }

    #[test]
    fn colors_mix() {
        assert_eq!(mix(0x000000, 0xffffff, 0.5), 0x808080);
        assert_eq!(mix(ORANGE, FLASH, 0.), ORANGE);
    }
}
