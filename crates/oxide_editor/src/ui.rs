//! Colori e piccoli elementi condivisi dai pannelli. La tavolozza imita
//! quella scura di Unreal Engine.

use gpui::{App, ClickEvent, Div, ElementId, Hsla, Rgba, ScrollHandle, SharedString, Stateful, Window, div, prelude::*, px, rgb};
use gpui_component::scroll::ScrollableElement as _;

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

/// Pulsante della barra con un'icona e, se c'è, un'etichetta. Le icone a
/// colori (Move/Rotate/Scale) restano come sono, le altre prendono il colore
/// del testo.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: &str,
    label: Option<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let picture: gpui::AnyElement = if crate::icons::is_colored(icon) {
        crate::icons::image(icon, 14.).into_any_element()
    } else {
        crate::icons::icon(icon, if active { 0xffffff } else { 0xc8c8c8 }, 13.).into_any_element()
    };
    tool_button(id, "", active, on_click).flex().items_center().gap_1().child(picture).children(label)
}

/// Riempie lo spazio che resta in una colonna e scorre in verticale, con la
/// barra sempre in vista. `content` è ciò che scorre.
pub fn scroll_column(id: impl Into<ElementId>, scroll: &ScrollHandle, content: impl FnOnce(Stateful<Div>) -> Stateful<Div>) -> Div {
    div()
        .relative()
        .flex_1()
        .min_h(px(0.))
        .child(content(div().id(id).size_full().overflow_y_scroll().track_scroll(scroll)))
        .vertical_scrollbar(scroll)
}

/// Un tooltip con un testo, per `.tooltip(...)`.
pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text = text.into();
    move |window, cx| gpui_component::tooltip::Tooltip::new(text.clone()).build(window, cx)
}

pub fn with_alpha(color: u32, alpha: f32) -> Hsla {
    let mut color: Hsla = rgb(color).into();
    color.a = alpha;
    color
}
