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
/// Le etichette delle proprietà: più chiare del testo secondario, meno del valore.
pub const LABEL: u32 = 0xb4b4b4;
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

/// Una casella sì/no, come quelle di Unreal: scura, azzurra con la spunta quando è accesa.
pub fn checkbox(id: impl Into<ElementId>, checked: bool) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .border_color(rgb(if checked { ACCENT } else { 0x4a4a4a }))
        .bg(rgb(if checked { ACCENT } else { INPUT_BG }))
        .hover(|this| this.border_color(rgb(if checked { 0x6aaef0 } else { 0x6a6a6a })))
        .cursor_pointer()
        .when(checked, |this| this.child(gpui_component::Sizable::with_size(gpui_component::Icon::new(gpui_component::IconName::Check), px(12.)).text_color(rgb(0xffffff))))
}

/// Il nome di un campo o di un tipo come lo scrive Unreal: `overlap_proportion`
/// → "Overlap Proportion", `CascadeShadowConfig` → "Cascade Shadow Config".
/// Le sigle restano intere (`FXAA`, `Ssao`), i parametri generici pure.
pub fn pretty_name(name: &str) -> String {
    let (base, generic) = match name.find('<') {
        Some(at) => name.split_at(at),
        None => (name, ""),
    };
    let chars: Vec<char> = base.chars().collect();
    let mut out = String::with_capacity(base.len() + 4);
    let mut start_word = true;
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' || c == ' ' {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            start_word = true;
            continue;
        }
        let previous = i.checked_sub(1).map(|j| chars[j]);
        let next = chars.get(i + 1).copied();
        // Una maiuscola apre una parola dopo una minuscola, o alla fine di una sigla ("HDRSettings").
        let boundary = c.is_uppercase()
            && previous.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit() || (p.is_uppercase() && next.is_some_and(char::is_lowercase)));
        if boundary && !out.ends_with(' ') {
            out.push(' ');
        }
        if start_word {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
        start_word = false;
    }
    out.push_str(generic);
    out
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

#[cfg(test)]
mod tests {
    use super::pretty_name;

    #[test]
    fn names_read_like_unreal() {
        assert_eq!(pretty_name("overlap_proportion"), "Overlap Proportion");
        assert_eq!(pretty_name("CascadeShadowConfig"), "Cascade Shadow Config");
        assert_eq!(pretty_name("HDRSettings"), "HDR Settings");
        assert_eq!(pretty_name("translation"), "Translation");
        assert_eq!(pretty_name("0"), "0");
        assert_eq!(pretty_name("MeshMaterial3d<bevy_pbr::StandardMaterial>"), "Mesh Material3d<bevy_pbr::StandardMaterial>");
    }
}
