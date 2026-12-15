//! Colori e piccoli elementi condivisi dai pannelli. La tavolozza imita
//! quella scura di Unreal Engine.

use gpui::{
    App, ClickEvent, CursorStyle, DispatchPhase, Div, ElementId, FontWeight, Hsla, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Rgba, ScrollHandle,
    SharedString, Stateful, Window, canvas, div, prelude::*, px, relative, rgb,
};
use std::cell::Cell;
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

/// Fills what is left of a column and scrolls vertically, with the bar
/// always in view. `content` is what scrolls.
///
/// Every area that scrolls shows its scrollbar: use this when the code keeps
/// its own [`ScrollHandle`] (to scroll to a row), otherwise
/// `overflow_y_scrollbar()` / `overflow_x_scrollbar()` of gpui-component
/// instead of GPUI's `overflow_*_scroll()`. The test
/// `every_scroll_area_has_a_scrollbar` checks it.
pub fn scroll_column(id: impl Into<ElementId>, scroll: &ScrollHandle, content: impl FnOnce(Stateful<Div>) -> Stateful<Div>) -> Div {
    div()
        .relative()
        .flex_1()
        .min_h(px(0.))
        .child(content(div().id(id).size_full().overflow_y_scroll().track_scroll(scroll)))
        .vertical_scrollbar(scroll)
}

/// Two blinks over a row or a tile that was just found ("Show in Content
/// Browser", "Select in Outliner"). Put it as the last child of a
/// `.relative()` element; `serial` restarts the animation.
pub fn flash(key: &'static str, serial: u64) -> gpui::AnyElement {
    use gpui::{Animation, AnimationExt as _};
    const BLINKS: f32 = 2.;
    div()
        .absolute()
        .inset_0()
        .rounded(px(4.))
        .border_2()
        .border_color(rgb(0xffffff))
        .bg(with_alpha(ACCENT, 0.55))
        .with_animation((key, serial as usize), Animation::new(std::time::Duration::from_millis(1500)), |this, delta| {
            let blink = 0.5 - 0.5 * (delta * BLINKS * std::f32::consts::TAU).cos();
            this.opacity(if delta >= 1. { 0. } else { blink })
        })
        .into_any_element()
}

/// Altezza minima di una riga di proprietà.
pub const ROW_HEIGHT: f32 = 28.;
/// Le linee della tabella delle proprietà: fra le righe e fra nome e valore.
pub const ROW_LINE: u32 = 0x1b1b1b;
/// Lo sfondo dei titoli di sezione.
pub const SECTION_BG: u32 = 0x2d2d2d;

/// La colonna dei nomi: larga uguale in ogni riga di ogni tabella di
/// proprietà, si allarga o si stringe trascinando il divisorio (come lo
/// splitter dei Details di Unreal) e si ricorda nelle preferenze.
pub const DEFAULT_LABEL_WIDTH: f32 = 144.;
const MIN_LABEL_WIDTH: f32 = 80.;
const MAX_LABEL_WIDTH: f32 = 420.;

thread_local! {
    static LABEL_WIDTH: Cell<f32> = const { Cell::new(DEFAULT_LABEL_WIDTH) };
    /// Il divisorio trascinato: x del mouse e larghezza alla pressione.
    static LABEL_DRAG: Cell<Option<(Pixels, f32)>> = const { Cell::new(None) };
}

pub fn clamp_label_width(width: f32) -> f32 {
    if width.is_finite() { width.clamp(MIN_LABEL_WIDTH, MAX_LABEL_WIDTH) } else { DEFAULT_LABEL_WIDTH }
}

pub fn set_label_width(width: f32) {
    LABEL_WIDTH.with(|cell| cell.set(clamp_label_width(width)));
}

fn label_width() -> f32 {
    LABEL_WIDTH.with(Cell::get)
}

/// Il divisorio fra nome e valore: si trascina. Durante il trascinamento
/// il mouse si segue in tutta la finestra; al rilascio la larghezza va nelle
/// preferenze.
fn label_splitter() -> impl IntoElement {
    div()
        .id("property-splitter")
        .absolute()
        .top_0()
        .bottom_0()
        .right(px(-3.))
        .w(px(6.))
        .cursor(CursorStyle::ResizeLeftRight)
        .hover(|this| this.bg(with_alpha(ACCENT, 0.5)))
        .on_mouse_down(MouseButton::Left, |event, _, cx| {
            cx.stop_propagation();
            LABEL_DRAG.with(|drag| drag.set(Some((event.position.x, label_width()))));
            // Il disegno che segue mette in ascolto il mouse di tutta la finestra.
            cx.refresh_windows();
        })
        .child(
            canvas(
                |_, _, _| {},
                |_, _, window, _| {
                    if LABEL_DRAG.with(Cell::get).is_none() {
                        return;
                    }
                    window.on_mouse_event(|event: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        if let Some((start, width)) = LABEL_DRAG.with(Cell::get) {
                            let wanted = clamp_label_width(width + f32::from(event.position.x - start));
                            if wanted != label_width() {
                                set_label_width(wanted);
                                cx.refresh_windows();
                            }
                        }
                    });
                    window.on_mouse_event(|event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && event.button == MouseButton::Left && LABEL_DRAG.with(|drag| drag.take()).is_some() {
                            let width = label_width();
                            crate::settings::update(cx, |settings| settings.property_label_width = width);
                        }
                    });
                },
            )
            .size_0(),
        )
}

/// La cella del nome di una riga di proprietà, come la colonna dei nomi di
/// Unreal: la stessa larghezza in tutte le righe (al più 60% della riga),
/// rientrata di `depth` livelli, il testo lungo finisce con "…".
pub fn property_label(label: impl IntoElement, depth: usize) -> Div {
    div()
        .relative()
        .w(px(label_width()))
        .max_w(relative(0.6))
        .flex_shrink_0()
        .pl(px(12. + depth as f32 * 12.))
        .pr(px(6.))
        .py(px(3.))
        .border_r_1()
        .border_color(rgb(ROW_LINE))
        .child(label_splitter())
        .child(
            div()
                .h(px(crate::number_box::FIELD_HEIGHT))
                .line_height(px(crate::number_box::FIELD_HEIGHT))
                .text_xs()
                .text_color(rgb(LABEL))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(label),
        )
}

/// Una riga di proprietà: la cella del nome ([`property_label`]) e il
/// valore, con le linee della tabella. Le righe alte (i colori) tengono il
/// nome in cima.
pub fn property_row(label: impl IntoElement, editor: impl IntoElement) -> Div {
    div()
        .flex()
        .min_h(px(ROW_HEIGHT))
        .border_b_1()
        .border_color(rgb(ROW_LINE))
        .child(label)
        .child(div().flex().flex_1().min_w(px(0.)).items_center().gap_1().pl(px(8.)).pr(px(8.)).py(px(3.)).child(editor))
}

/// Il titolo di una sezione di proprietà, in grassetto su una fascia.
pub fn section_title(title: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .h(px(28.))
        .bg(rgb(SECTION_BG))
        .border_b_1()
        .border_color(rgb(ROW_LINE))
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(0xe8e8e8))
        .child(title.into())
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
    tooltip_element(move |_, _| div().child(text.clone()).into_any_element())
}

/// Un elemento (di solito un pulsante di gpui-component, che ha il suo
/// tooltip interno) con il tooltip dell'editor, che resta sopra il viewport.
pub fn with_tooltip(id: &'static str, element: impl IntoElement, text: impl Into<SharedString>) -> Stateful<Div> {
    div().id(id).child(element).tooltip(tooltip(text))
}

/// Un tooltip con un contenuto qualunque, per `.tooltip(...)`.
pub fn tooltip_element(
    content: impl Fn(&mut Window, &mut App) -> gpui::AnyElement + 'static,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let content = std::rc::Rc::new(content);
    move |_, cx| {
        let content = content.clone();
        cx.new(|_| EditorTooltip { content: Box::new(move |window, cx| content(window, cx)) }).into()
    }
}

/// Il riquadro di un tooltip, come quello di gpui-component ma che *copre*
/// (`occlude`): sopra il viewport l'editor ritaglia la finestra del gioco
/// dove qualcosa copre (`workspace/overlays.rs`), altrimenti il tooltip
/// finirebbe sotto. Copre solo il riquadro, non il margine attorno.
struct EditorTooltip {
    content: Box<dyn Fn(&mut Window, &mut App) -> gpui::AnyElement>,
}

impl Render for EditorTooltip {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        use gpui_component::ActiveTheme as _;
        let theme = cx.theme();
        let (font, background, foreground, border, radius) =
            (theme.font_family.clone(), theme.tokens.popover, theme.popover_foreground, theme.border, theme.radius);
        div().child(
            div()
                .id("editor-tooltip")
                .occlude()
                .m_3()
                .font_family(font)
                .bg(background)
                .text_color(foreground)
                .border_1()
                .border_color(border)
                .shadow_md()
                .rounded(radius)
                .py_0p5()
                .px_2()
                .text_sm()
                .child((self.content)(window, cx)),
        )
    }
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

#[cfg(test)]
mod scroll_tests {
    use std::path::Path;

    /// GPUI's `overflow_*_scroll()` scrolls without drawing a bar. Allowed
    /// only in `ui.rs` (which adds the bar) or under a comment that starts
    /// with "No scrollbar:" and says why (tab bars, for example).
    #[test]
    fn every_scroll_area_has_a_scrollbar() {
        fn visit(dir: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, found);
                    continue;
                }
                if path.extension().is_none_or(|ext| ext != "rs") || path.file_name().is_some_and(|name| name == "ui.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let lines: Vec<&str> = text.lines().collect();
                for (index, line) in lines.iter().enumerate() {
                    let raw = [".overflow_y_scroll()", ".overflow_x_scroll()", ".overflow_scroll()"].iter().any(|call| line.contains(call));
                    let explained = line.contains("No scrollbar:") || index.checked_sub(1).is_some_and(|before| lines[before].contains("No scrollbar:"));
                    if raw && !explained {
                        found.push(format!("{}:{}", path.display(), index + 1));
                    }
                }
            }
        }
        let mut found = Vec::new();
        visit(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
        assert!(
            found.is_empty(),
            "areas that scroll without a scrollbar (use overflow_y_scrollbar() or ui::scroll_column): {found:#?}"
        );
    }
}
