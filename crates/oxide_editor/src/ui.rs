//! Colori e piccoli elementi condivisi dai pannelli. La tavolozza imita
//! quella scura di Unreal Engine.

use gpui::{App, ClickEvent, Div, ElementId, Hsla, Rgba, SharedString, Stateful, Window, div, prelude::*, px, rgb};

pub const PANEL_BG: u32 = 0x242424;
pub const DARK_BG: u32 = 0x161616;
pub const HEADER_BG: u32 = 0x2f2f2f;
pub const ROW_HOVER: u32 = 0x353535;
pub const SELECTED: u32 = 0x0d5ea6;
pub const BORDER: u32 = 0x0e0e0e;
pub const TEXT: u32 = 0xd0d0d0;
pub const TEXT_DIM: u32 = 0x8c8c8c;
pub const ACCENT: u32 = 0x2f8ae5;
pub const WARN: u32 = 0xe0b84a;
pub const ERROR: u32 = 0xe05a4a;
pub const OK: u32 = 0x5ab85a;
pub const INPUT_BG: u32 = 0x0f0f0f;
pub const AXIS_X: u32 = 0xc83a3a;
pub const AXIS_Y: u32 = 0x4aa83a;
pub const AXIS_Z: u32 = 0x3a6ad8;

pub fn axis_color(index: usize) -> Rgba {
    match index {
        0 => rgb(AXIS_X),
        1 => rgb(AXIS_Y),
        2 => rgb(AXIS_Z),
        _ => rgb(TEXT_DIM),
    }
}

/// Pulsante piatto per barre degli strumenti.
pub fn tool_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .py(px(2.))
        .rounded(px(3.))
        .text_xs()
        .cursor_pointer()
        .border_1()
        .border_color(rgb(if active { ACCENT } else { 0x3c3c3c }))
        .bg(rgb(if active { 0x1d3d5e } else { 0x2c2c2c }))
        .hover(|style| style.bg(rgb(0x3d3d3d)))
        .child(label.into())
        .on_click(on_click)
}

pub fn with_alpha(color: u32, alpha: f32) -> Hsla {
    let mut color: Hsla = rgb(color).into();
    color.a = alpha;
    color
}
