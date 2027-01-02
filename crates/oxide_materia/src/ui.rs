//! Colors and small elements shared by the panels. The palette is
//! dark.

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
/// The property labels: lighter than the secondary text, less than the value.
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

/// Flat button for toolbars.
/// How long the pointer rests on a button before its tooltip shows: shorter
/// than GPUI's half second, so a bar of icons can be read by sweeping it.
pub const TOOLTIP_DELAY: std::time::Duration = std::time::Duration::from_millis(250);
/// The widest a tooltip gets: longer texts wrap.
const TOOLTIP_MAX_WIDTH: f32 = 320.;

pub fn tool_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .tooltip_show_delay(TOOLTIP_DELAY)
        .px_2()
        .py(px(2.))
        .rounded(px(3.))
        .text_xs()
        .cursor_pointer()
        .border_1()
        .border_color(rgb(if active { ACCENT } else { 0x3c3c3c }))
        .bg(rgb(if active { 0x1d3d5e } else { 0x2c2c2c }))
        .hover(|style| style.bg(rgb(0x3d3d3d)))
        // No empty text: with a gap it would push an icon off centre.
        .when(!label.is_empty(), |this| this.child(label))
        .on_click(on_click)
}

/// The line that divides the bar above the tabs, from top to bottom: Play and
/// the state of the game on the left, the commands of the viewport on the right.
pub fn bar_divider() -> Div {
    div().flex_none().self_stretch().my(px(-BAR_PADDING_Y)).w(px(3.)).mx_2().bg(rgb(0xbdbdbd))
}

/// The padding above and below the bar above the tabs.
pub const BAR_PADDING_Y: f32 = 3.;

/// The font of code: in a browser there are only the fonts the program brings along.
pub const MONO_FONT: &str = if cfg!(target_arch = "wasm32") { "Lato" } else { "Consolas" };

/// The violet of the Materia Editor, the colour of its logo.
pub const MATERIA_VIOLET: u32 = 0x9d6bff;

/// The ice blue of Facet (virtual geometry) when it is on.
pub const FACET_ICE: u32 = 0xa8e6ff;

/// The switch of virtual geometry: the Facet mark, which turns ice blue
/// when it is on. Everywhere the editor offers virtual geometry.
pub fn facet_switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    tool_button(id, "", false, on_click)
        .flex()
        .items_center()
        .gap_1()
        .when(on, |this| this.border_color(rgb(FACET_ICE)).bg(rgb(0x1b3644)).text_color(rgb(FACET_ICE)))
        .child(crate::icons::icon("facet", if on { FACET_ICE } else { 0x8c8c8c }, 13.))
        .child(label.into())
}

/// Bar button with an icon and, if present, a label. Colored
/// icons (Move/Rotate/Scale) stay as they are, the others take the color
/// of the text.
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

/// A picture that is on its way: see-through, it fades in and out slowly.
/// `moving` is off when nobody is making it yet (no game to draw it), so that
/// the window does not redraw for nothing.
pub fn coming(key: impl Into<gpui::ElementId>, moving: bool, picture: impl IntoElement) -> gpui::AnyElement {
    use gpui::{Animation, AnimationExt as _};
    const FAINT: f32 = 0.2;
    const CLEAR: f32 = 0.55;
    let picture = div().child(picture);
    if !moving {
        return picture.opacity(FAINT).into_any_element();
    }
    picture
        .with_animation(key, Animation::new(std::time::Duration::from_millis(1400)).repeat(), |this, delta| {
            let wave = 0.5 - 0.5 * (delta * std::f32::consts::TAU).cos();
            this.opacity(FAINT + (CLEAR - FAINT) * wave)
        })
        .into_any_element()
}

/// Minimum height of a property row.
pub const ROW_HEIGHT: f32 = 28.;
/// The lines of the property table: between rows and between name and value.
pub const ROW_LINE: u32 = 0x1b1b1b;
/// The background of the section titles.
pub const SECTION_BG: u32 = 0x2d2d2d;

/// The names column: the same width in every row of every property
/// table, it widens or narrows by dragging the divider and is remembered in the preferences.
pub const DEFAULT_LABEL_WIDTH: f32 = 144.;
const MIN_LABEL_WIDTH: f32 = 80.;
const MAX_LABEL_WIDTH: f32 = 420.;

thread_local! {
    static LABEL_WIDTH: Cell<f32> = const { Cell::new(DEFAULT_LABEL_WIDTH) };
    /// The dragged divider: mouse x and width at the press.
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

/// The divider between name and value: it is dragged. During the drag
/// the mouse is followed over the whole window; on release the width goes into the
/// preferences.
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
            // The drawing that follows listens to the mouse of the whole window.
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
                            crate::host::get(cx).set_label_width(width, cx);
                        }
                    });
                },
            )
            .size_0(),
        )
}

/// The name cell of a property row:
/// the same width in all the rows (at most 60% of the row),
/// indented by `depth` levels, long text ends with "…".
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

/// A property row: the name cell ([`property_label`]) and the
/// value, with the table lines. Tall rows (colors) keep the
/// name at the top.
pub fn property_row(label: impl IntoElement, editor: impl IntoElement) -> Div {
    div()
        .flex()
        .min_h(px(ROW_HEIGHT))
        .border_b_1()
        .border_color(rgb(ROW_LINE))
        .child(label)
        .child(div().flex().flex_1().min_w(px(0.)).items_center().gap_1().pl(px(8.)).pr(px(8.)).py(px(3.)).child(editor))
}

/// The title of a property section, in bold on a band.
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

/// A yes/no box: dark, blue with a checkmark when on.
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

/// The name of a field or type as the editor writes it: `overlap_proportion`
/// → "Overlap Proportion", `CascadeShadowConfig` → "Cascade Shadow Config".
/// Acronyms stay whole (`FXAA`, `Ssao`), generic parameters too.
pub fn pretty_name(name: &str) -> String {
    if let "Fxaa" | "Smaa" | "Taa" | "Tsr" = name {
        return name.to_uppercase();
    }
    // The antialiasing of AMD: the version says which one.
    if name == "Fsr" {
        return "FSR 3.1".to_owned();
    }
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
        // A capital opens a word after a lowercase one, or at the end of an acronym ("HDRSettings").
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
    let mut out = out.split(' ').map(|word| if let "Ai" | "Ui" = word { word.to_uppercase() } else { word.to_owned() }).collect::<Vec<_>>().join(" ");
    out.push_str(generic);
    out
}

/// A tooltip with a text, for `.tooltip(...)`.
pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text = text.into();
    tooltip_element(move |_, _| div().child(text.clone()).into_any_element())
}

/// An element (usually a gpui-component button, which has its own internal
/// tooltip) with the editor tooltip, which stays above the viewport.
pub fn with_tooltip(id: &'static str, element: impl IntoElement, text: impl Into<SharedString>) -> Stateful<Div> {
    div().id(id).child(element).tooltip_show_delay(TOOLTIP_DELAY).tooltip(tooltip(text))
}

/// A vertical line between the groups of a toolbar.
pub fn bar_separator() -> Div {
    div().flex_none().w(px(3.)).h(px(26.)).mx_2().rounded(px(1.5)).bg(rgb(0x6e6e6e))
}

/// The icons of a big toolbar (the viewport's), in pixels.
pub const BAR_ICON: f32 = 18.;
/// The height of the buttons and menus of a big toolbar.
pub const BAR_HEIGHT: f32 = 32.;

/// A button of a big toolbar (the viewport's). With only an icon it is a
/// square without a frame, like a text button: it lights up under the pointer
/// and stays lit while its mode is on. With a label it is a framed button.
pub fn bar_button(
    id: impl Into<ElementId>,
    icon: &str,
    label: Option<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let picture: gpui::AnyElement = if crate::icons::is_colored(icon) {
        crate::icons::image(icon, BAR_ICON + 1.).into_any_element()
    } else {
        crate::icons::icon(icon, if active { 0xffffff } else { 0xd8d8d8 }, BAR_ICON).into_any_element()
    };
    let Some(label) = label else {
        return div()
            .id(id)
            .tooltip_show_delay(TOOLTIP_DELAY)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(BAR_HEIGHT))
            .rounded(px(4.))
            .cursor_pointer()
            .when(active, |this| this.bg(rgb(0x1d3d5e)).border_1().border_color(rgb(ACCENT)))
            .when(!active, |this| this.hover(|style| style.bg(rgb(0x3a3a3a))))
            .child(picture)
            .on_click(on_click);
    };
    tool_button(id, "", active, on_click)
        .flex()
        .items_center()
        .gap_1p5()
        .h(px(BAR_HEIGHT))
        .px(px(8.))
        .text_base()
        .child(picture)
        .child(label)
}


/// The Save button of an editor's bar: the shape of Play, green but only
/// outlined. Dimmed when there is nothing to save.
pub fn save_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    dirty: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    const BORDER_GREEN: u32 = 0x4a9a52;
    const TEXT_GREEN: u32 = 0x9ff59f;
    div()
        .id(id)
        .tooltip_show_delay(TOOLTIP_DELAY)
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(BAR_HEIGHT))
        .px(px(12.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(BORDER_GREEN))
        .hover(|style| style.bg(with_alpha(BORDER_GREEN, 0.25)))
        .cursor_pointer()
        .text_base()
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(rgb(TEXT_GREEN))
        .child(crate::icons::icon("save", TEXT_GREEN, BAR_ICON))
        .child(label.into())
        .when(!dirty, |this| this.opacity(0.55))
        .on_click(on_click)
}

/// A tooltip with any content, for `.tooltip(...)`.
pub fn tooltip_element(
    content: impl Fn(&mut Window, &mut App) -> gpui::AnyElement + 'static,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let content = std::rc::Rc::new(content);
    move |_, cx| {
        let content = content.clone();
        cx.new(|_| EditorTooltip { content: Box::new(move |window, cx| content(window, cx)) }).into()
    }
}

/// The box of a tooltip, like the gpui-component one but that *covers*
/// (`occlude`): above the viewport the editor clips the game window
/// where something covers (`workspace/overlays.rs`), otherwise the tooltip
/// would end up underneath. It only covers the box, not the margin around.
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
                .max_w(px(TOOLTIP_MAX_WIDTH))
                .py_1()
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

/// The Reset to Default arrow, yellow.
pub fn reset_button(id: SharedString, hint: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .cursor_pointer()
        .hover(|this| this.bg(rgb(0x3d3d3d)))
        .child(crate::icons::icon("reset-default", RESET_COLOR, 12.))
        .tooltip(tooltip(hint))
}

/// The colour of the Reset to Default arrow.
pub const RESET_COLOR: u32 = 0xe0a526;

#[cfg(test)]
mod tests {
    use super::pretty_name;

    #[test]
    fn names_read_well() {
        assert_eq!(pretty_name("overlap_proportion"), "Overlap Proportion");
        assert_eq!(pretty_name("CascadeShadowConfig"), "Cascade Shadow Config");
        assert_eq!(pretty_name("HDRSettings"), "HDR Settings");
        assert_eq!(pretty_name("translation"), "Translation");
        assert_eq!(pretty_name("AiSenses"), "AI Senses");
        assert_eq!(pretty_name("Aim"), "Aim");
        assert_eq!([pretty_name("Tsr"), pretty_name("Fsr")], ["TSR", "FSR 3.1"]);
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
        // The desktop editor too: this crate has the rule and the elements.
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        visit(&here.join("src"), &mut found);
        visit(&here.join("../oxide_editor/src"), &mut found);
        assert!(
            found.is_empty(),
            "areas that scroll without a scrollbar (use overflow_y_scrollbar() or ui::scroll_column): {found:#?}"
        );
    }
}
