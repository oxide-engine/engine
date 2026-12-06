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
/// La larghezza del logo a sinistra delle due righe della testata.
pub const LOGO_WIDTH: f32 = 56.;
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

/// Il progetto aperto, in alto a destra accanto ai pulsanti della finestra:
/// una linguetta appesa al bordo, col nome in grassetto e la cartella che
/// apre il progetto in Esplora risorse.
pub fn project_tab(name: &str, root: &std::path::Path) -> impl IntoElement {
    let folder = root.to_owned();
    div()
        .flex()
        .flex_shrink_0()
        .self_start()
        .items_center()
        .gap(px(4.))
        .mr_2()
        .pl(px(12.))
        .pr(px(4.))
        .h(px(ROW_HEIGHT - 3.))
        .bg(rgb(0x262626))
        .border_l_1()
        .border_r_1()
        .border_b_1()
        .border_color(rgb(0x3a3a3a))
        .rounded_bl(px(6.))
        .rounded_br(px(6.))
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(0xf0f0f0))
                .whitespace_nowrap()
                .child(name.to_owned()),
        )
        .child(
            div()
                .id("titlebar-project-folder")
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|this| this.bg(rgb(0x3a3a3a)))
                .child(crate::icons::icon("folder-open", 0xe0b84a, 14.))
                .tooltip(ui::tooltip(format!("{}
{}", crate::i18n::tr("Open the project folder in Explorer"), root.display())))
                .on_click(move |_, _, cx| cx.open_with_system(&folder)),
        )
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
        .w(px(LOGO_WIDTH))
        .h(px(ROW_HEIGHT * 2.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(WindowControlArea::Drag)
        .child(gpui::img(mark).size(px(36.)))
}

