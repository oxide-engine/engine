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

/// Il logo dell'editor (il monogramma OE, `docs/brand`), alto quanto le due
/// righe della testata.
pub fn logo() -> impl IntoElement {
    static MARK: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    let mark = MARK
        .get_or_init(|| {
            let bytes = include_bytes!("../../assets/brand/mark.png");
            std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.to_vec()))
        })
        .clone();
    div()
        .w(px(56.))
        .h(px(ROW_HEIGHT * 2.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(WindowControlArea::Drag)
        .child(gpui::img(mark).size(px(36.)))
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
        // La scheda della scena aperta: icona e bordo nel colore delle scene.
        .border_color(rgb(crate::icons::SCENE_COLOR))
        .text_sm()
        .child(crate::icons::icon("scene", crate::icons::SCENE_COLOR, 14.))
        .child(title)
}
