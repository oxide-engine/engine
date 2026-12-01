//! La barra del titolo disegnata dall'editor, in stile Unreal: le finestre
//! non hanno la barra di Windows, quindi trascinamento e pulsanti
//! riduci/ingrandisci/chiudi sono elementi nostri. GPUI li consegna a
//! Windows come aree non client (`HTCAPTION`, `HTMINBUTTON`, `HTMAXBUTTON`,
//! `HTCLOSE`): così funzionano anche il doppio click per ingrandire, lo snap
//! di Windows 11 sul pulsante ingrandisci e la chiusura passa da
//! `on_window_should_close` come quella nativa.

use crate::ui;
use gpui::{Div, Stateful, Window, WindowControlArea, div, prelude::*, px, rgb};

/// Altezza di una riga della testata.
pub const ROW_HEIGHT: f32 = 30.;
const BUTTON_WIDTH: f32 = 46.;
/// I glifi di Windows 11 per i pulsanti della finestra.
const ICON_FONT: &str = "Segoe Fluent Icons";

/// Spazio vuoto da cui si trascina la finestra.
pub fn drag_area(id: &'static str) -> Stateful<Div> {
    div().id(id).flex_1().h_full().window_control_area(WindowControlArea::Drag)
}

fn control(id: &'static str, glyph: &'static str, area: WindowControlArea, close: bool) -> impl IntoElement {
    div()
        .id(id)
        .w(px(BUTTON_WIDTH))
        .h(px(ROW_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .font_family(ICON_FONT)
        .text_size(px(10.))
        .text_color(rgb(ui::TEXT))
        .when(close, |this| this.hover(|this| this.bg(rgb(0xc42b1c)).text_color(rgb(0xffffff))))
        .when(!close, |this| this.hover(|this| this.bg(rgb(0x3a3a3a))))
        .window_control_area(area)
        .child(glyph)
}

/// − ☐ ✕ in alto a destra.
pub fn window_controls(window: &Window) -> impl IntoElement {
    let maximize_glyph = if window.is_maximized() { "\u{E923}" } else { "\u{E922}" };
    div()
        .flex()
        .flex_shrink_0()
        .child(control("window-min", "\u{E921}", WindowControlArea::Min, false))
        .child(control("window-max", maximize_glyph, WindowControlArea::Max, false))
        .child(control("window-close", "\u{E8BB}", WindowControlArea::Close, true))
}

/// Il logo dell'editor, alto quanto le due righe della testata.
pub fn logo() -> impl IntoElement {
    div()
        .w(px(56.))
        .h(px(ROW_HEIGHT * 2.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(WindowControlArea::Drag)
        .child(
            div()
                .size(px(38.))
                .rounded_full()
                .border_2()
                .border_color(rgb(0xd0d0d0))
                .bg(rgb(0x0e0e0e))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(18.))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(0xe8e8e8))
                .child("O"),
        )
}

/// La scheda del documento aperto (la scena), sotto i menu come in Unreal.
pub fn document_tab(title: String) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .h(px(ROW_HEIGHT - 2.))
        .mt(px(2.))
        .px_3()
        .min_w(px(160.))
        .rounded_t(px(4.))
        .bg(rgb(ui::PANEL_BG))
        .border_t_2()
        .border_color(rgb(ui::ACCENT))
        .text_sm()
        .child(div().size(px(12.)).rounded(px(2.)).border_1().border_color(rgb(ui::TEXT_DIM)).bg(rgb(0x3a5a7a)))
        .child(title)
}
