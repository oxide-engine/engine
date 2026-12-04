//! I disegni dell'editor degli effetti: la barra dei colori e la curva della
//! dimensione, lungo la vita di una particella.

use crate::material::fields::linear_to_srgb;
use crate::ui;
use gpui::{Bounds, PathBuilder, Pixels, Rgba, Window, fill, point, px, rgb, size};
use oxide_render::effect_model::EffectModel;

/// Il colore a `t` (0..1) della vita, come lo calcola lo shader.
pub fn color_at(model: &EffectModel, t: f32) -> [f32; 4] {
    let mid = model.color_mid_time.clamp(0.001, 0.999);
    let (a, b, x) = if t < mid { (model.color_start.0, model.color_mid.0, t / mid) } else { (model.color_mid.0, model.color_end.0, (t - mid) / (1. - mid)) };
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * x)
}

fn checker(bounds: Bounds<Pixels>, window: &mut Window) {
    const CELL: f32 = 6.;
    window.paint_quad(fill(bounds, rgb(0x4a4a4a)));
    let (columns, rows) = ((f32::from(bounds.size.width) / CELL).ceil() as i32, (f32::from(bounds.size.height) / CELL).ceil() as i32);
    for row in 0..rows {
        for column in (row % 2..columns).step_by(2) {
            let corner = point(bounds.origin.x + px(column as f32 * CELL), bounds.origin.y + px(row as f32 * CELL));
            let cell = Bounds::new(corner, size(px(CELL), px(CELL))).intersect(&bounds);
            window.paint_quad(fill(cell, rgb(0x686868)));
        }
    }
}

/// La barra dei colori, sulla scacchiera che mostra l'opacità.
pub fn paint_gradient(bounds: Bounds<Pixels>, model: &EffectModel, window: &mut Window) {
    const STRIPS: usize = 72;
    checker(bounds, window);
    let width = bounds.size.width / STRIPS as f32;
    for strip in 0..STRIPS {
        let [r, g, b, a] = color_at(model, (strip as f32 + 0.5) / STRIPS as f32);
        let color = Rgba { r: linear_to_srgb(r), g: linear_to_srgb(g), b: linear_to_srgb(b), a: a.clamp(0., 1.) };
        let left = bounds.origin.x + width * strip as f32;
        window.paint_quad(fill(Bounds::new(point(left, bounds.origin.y), size(width, bounds.size.height)), color));
    }
}

/// La dimensione massima del grafico: un po' di aria sopra la curva.
pub fn size_top(model: &EffectModel) -> f32 {
    (model.size_start.max(model.size_end) * (1. + model.size_random.clamp(0., 1.)) * 1.1).max(0.02)
}

/// La curva della dimensione, con la fascia della variazione casuale.
pub fn paint_size(bounds: Bounds<Pixels>, model: &EffectModel, top: f32, window: &mut Window) {
    let at = |t: f32, value: f32| point(bounds.origin.x + bounds.size.width * t, bounds.origin.y + bounds.size.height * (1. - (value / top).clamp(0., 1.)));
    for line in 1..4 {
        let y = bounds.origin.y + bounds.size.height * (line as f32 / 4.);
        window.paint_quad(fill(Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, px(1.))), rgb(0x232323)));
    }
    let random = model.size_random.clamp(0., 1.);
    let (start, end) = (model.size_start, model.size_end);
    let mut band = PathBuilder::fill();
    band.move_to(at(0., start * (1. + random)));
    band.line_to(at(1., end * (1. + random)));
    band.line_to(at(1., end * (1. - random)));
    band.line_to(at(0., start * (1. - random)));
    band.close();
    if random > 0.001
        && let Ok(path) = band.build()
    {
        window.paint_path(path, ui::with_alpha(ui::ACCENT, 0.18));
    }
    let mut line = PathBuilder::stroke(px(2.));
    line.move_to(at(0., start));
    line.line_to(at(1., end));
    if let Ok(path) = line.build() {
        window.paint_path(path, rgb(ui::ACCENT));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::effect_model::LinearColor;

    #[test]
    fn the_bar_shows_the_colors_of_the_shader() {
        let model = EffectModel {
            color_start: LinearColor([1., 0., 0., 1.]),
            color_mid: LinearColor([0., 1., 0., 1.]),
            color_end: LinearColor([0., 0., 1., 0.]),
            color_mid_time: 0.25,
            ..Default::default()
        };
        assert_eq!(color_at(&model, 0.), [1., 0., 0., 1.]);
        assert_eq!(color_at(&model, 0.25), [0., 1., 0., 1.]);
        assert_eq!(color_at(&model, 1.), [0., 0., 1., 0.]);
    }
}
