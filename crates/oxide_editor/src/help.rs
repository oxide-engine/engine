//! The Help menu: "Keyboard Shortcuts" (all the shortcuts, by area, read
//! from the same table as the customizable commands, so always
//! up to date) and "About OxideEngine" (brand, version, credits).
//!
//! They are windows of their own, like the Editor Preferences: if they are already open
//! they are brought to the front.

use gpui_component::scroll::ScrollableElement as _;
use crate::actions;
use crate::i18n::{tr, trf};
use crate::ui;
use crate::workspace::{display_keystroke, titlebar};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Global, Image, ImageFormat, IntoElement, ObjectFit, Render, SharedString,
    TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, div, img, prelude::*, px, rgb, size,
};
use gpui_component::Root;
use std::sync::Arc;

struct OpenShortcuts(WindowHandle<Root>);
impl Global for OpenShortcuts {}

struct OpenAbout(WindowHandle<Root>);
impl Global for OpenAbout {}

pub(crate) fn window_options(title: SharedString, width: f32, height: f32, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(height)), cx))),
        titlebar: Some(TitlebarOptions { title: Some(title), appears_transparent: true, ..Default::default() }),
        ..Default::default()
    }
}

/// The header of the Help windows: icon, title, dragging, buttons.
pub(crate) fn header(icon: &'static str, title: SharedString, id: &'static str, window: &Window) -> impl IntoElement {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(titlebar::ROW_HEIGHT))
        .bg(rgb(0x151515))
        .child(div().pl_3().flex().items_center().child(crate::icons::icon(icon, ui::TEXT_DIM, 14.)))
        .child(div().pl_2().text_sm().child(title))
        .child(titlebar::drag_area(id))
        .child(titlebar::window_controls(window))
}

// ---- Keyboard Shortcuts ---------------------------------------------------

pub fn open_shortcuts(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenShortcuts>().map(|open| open.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let opened = cx.open_window(window_options(tr("Keyboard Shortcuts"), 640., 720., cx), |window, cx| {
        let view = cx.new(|_| ShortcutsView);
        cx.new(|cx| Root::new(view, window, cx))
    });
    if let Ok(handle) = opened {
        cx.set_global(OpenShortcuts(handle));
    }
}

/// The fixed shortcuts of the viewport (the game handles them, not the table).
const VIEWPORT_KEYS: &[(&str, &str)] = &[
    ("Right mouse button + move", "Look around (fly camera)"),
    ("Right mouse button + W / A / S / D", "Fly forward, left, back, right"),
    ("Right mouse button + Q / E", "Fly down / up"),
    ("Right mouse button + mouse wheel", "Change fly speed"),
    ("Shift (while flying)", "Fly faster"),
    ("Left mouse button + move", "Move forward and back, turn left and right"),
    ("Middle mouse button + move", "Pan up, down, left and right"),
    ("Mouse wheel", "Move forward and back"),
    ("Alt + left mouse button + move", "Orbit around the selection"),
    ("Alt + right mouse button + move", "Dolly towards the selection"),
    ("Alt + middle mouse button + move", "Pan"),
    ("Left click", "Select"),
    ("Ctrl + left click", "Add to or remove from the selection"),
    ("Left click on an actor icon", "Select the light, camera or sound"),
    ("Alt + drag a gizmo handle", "Duplicate the selection and move the copy"),
    ("Shift + drag a move handle", "The camera follows the moved actor"),
];

struct ShortcutsView;

impl Render for ShortcutsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        // Areas in the order of the command table.
        let mut categories: Vec<&'static str> = Vec::new();
        for command in actions::COMMANDS {
            if !categories.contains(&command.category) {
                categories.push(command.category);
            }
        }
        // Help at the bottom, as in the menu.
        categories.sort_by_key(|category| *category == "Help");
        let mut body = div().id("shortcuts-body").flex_1().min_h(px(0.)).overflow_y_scrollbar().flex().flex_col().pb_4();
        for category in categories {
            let rows: Vec<AnyElement> = actions::COMMANDS
                .iter()
                .filter(|command| command.category == category)
                .filter_map(|command| {
                    let key = actions::keystroke_for(command, cx)?;
                    Some(shortcut_row(tr(command.label), display_keystroke(&key).into()))
                })
                .collect();
            if rows.is_empty() {
                continue;
            }
            body = body.child(section(tr(category))).children(rows);
        }
        body = body.child(section(tr("Viewport (mouse)")));
        for (keys, what) in VIEWPORT_KEYS {
            body = body.child(shortcut_row(tr(what), tr(keys)));
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(crate::settings::ui_font(cx))
            .child(header("keyboard", tr("Keyboard Shortcuts"), "shortcuts-drag", window))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(ui::BORDER))
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(div().flex_1().child(tr("Shortcuts in effect, including the ones you customized.")))
                    .child(ui::icon_button("shortcuts-customize", "appearance", Some(tr("Customize…")), false, |_, _, cx| {
                        crate::preferences::open(cx);
                    })),
            )
            .child(body)
    }
}

fn section(title: SharedString) -> impl IntoElement {
    div()
        .px_4()
        .pt_4()
        .pb_1()
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(ui::TEXT_DIM))
        .child(title.to_uppercase())
}

fn shortcut_row(label: SharedString, keys: SharedString) -> AnyElement {
    div()
        .flex()
        .items_center()
        .mx_2()
        .px_2()
        .py(px(5.))
        .rounded(px(3.))
        .hover(|this| this.bg(rgb(0x2c2c2c)))
        .child(div().flex_1().text_sm().child(label))
        .child(
            div()
                .px_2()
                .py(px(1.))
                .rounded(px(3.))
                .border_1()
                .border_color(rgb(0x4a4a4a))
                .bg(rgb(0x1e1e1e))
                .text_xs()
                .font_family(crate::settings::MONO_FONT)
                .child(keys),
        )
        .into_any_element()
}

// ---- About ------------------------------------------------------------------

pub fn open_about(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenAbout>().map(|open| open.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let opened = cx.open_window(window_options(tr("About OxideEngine"), 640., 560., cx), |window, cx| {
        let wordmark = Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/brand/wordmark.png").to_vec()));
        let view = cx.new(|cx| {
            cx.observe(&crate::updates::Updates::global(cx), |_, _, cx| cx.notify()).detach();
            AboutView { wordmark }
        });
        cx.new(|cx| Root::new(view, window, cx))
    });
    if let Ok(handle) = opened {
        cx.set_global(OpenAbout(handle));
    }
}

/// The build number of a released editor (`YYYYMMDDHH`), set through the
/// `OXIDE_BUILD` environment variable by `tools/release/stage.ps1`. `None` for
/// builds made while developing.
pub fn build_number() -> Option<&'static str> {
    option_env!("OXIDE_BUILD").filter(|build| !build.is_empty())
}

/// "Version 0.1.0 (build 2026121115)" for a release, otherwise
/// "Version 0.1.0 (Debug)" or "(Release)", as on the splash screen.
pub fn version_label() -> String {
    if let Some(build) = build_number() {
        return trf("Version {version} (build {build})", &[("version", &env!("CARGO_PKG_VERSION")), ("build", &build)]);
    }
    let build = if cfg!(debug_assertions) { "Debug" } else { "Release" };
    trf("Version {version} ({build})", &[("version", &env!("CARGO_PKG_VERSION")), ("build", &build)])
}

/// Third-party libraries and resources, with license and site.
const CREDITS: &[(&str, &str, &str)] = &[
    ("Bevy", "MIT / Apache-2.0", "https://bevy.org"),
    ("GPUI", "Apache-2.0", "https://www.gpui.rs"),
    ("gpui-component", "Apache-2.0", "https://github.com/longbridge/gpui-component"),
    ("Lucide icons", "ISC", "https://lucide.dev"),
    ("Roboto", "Apache-2.0", "https://fonts.google.com/specimen/Roboto"),
    ("Lato", "SIL Open Font License", "https://www.latofonts.com"),
];

/// What is known about new versions, with the button for the next step.
fn update_row(cx: &App) -> impl IntoElement {
    let state = &crate::updates::Updates::global(cx).read(cx).state;
    div()
        .flex()
        .items_center()
        .gap_3()
        .text_xs()
        .text_color(rgb(ui::TEXT_DIM))
        .children(crate::updates::status_text(state).map(|text| div().child(text)))
        .children(crate::updates::status_action(state).map(|(label, run)| {
            ui::icon_button("about-update", "update", Some(label), false, move |_, _, cx| run(cx))
        }))
        .child(
            ui::icon_button("about-changelog", "changelog", Some(tr("Changelog")), false, |_, _, cx| crate::changelog::open_or_log(cx))
                .tooltip(ui::tooltip(tr("What changed in this version and in the previous ones"))),
        )
}

struct AboutView {
    wordmark: Arc<Image>,
}

impl Render for AboutView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        let versions = [
            ("Bevy", env!("OXIDE_BEVY_VERSION")),
            ("GPUI", env!("OXIDE_GPUI_VERSION")),
            ("gpui-component", env!("OXIDE_GPUI_COMPONENT_VERSION")),
        ];
        let mut credits = div().flex().flex_col().gap_1();
        for (index, (name, license, url)) in CREDITS.iter().enumerate() {
            let link = SharedString::from(*url);
            credits = credits.child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(div().w(px(140.)).flex_shrink_0().text_color(rgb(ui::TEXT)).child(*name))
                    .child(div().w(px(150.)).flex_shrink_0().text_color(rgb(ui::TEXT_DIM)).child(*license))
                    .child(
                        div()
                            .id(("credit-link", index))
                            .text_color(rgb(ui::ACCENT))
                            .cursor_pointer()
                            .hover(|this| this.underline())
                            .child(*url)
                            .on_click(move |_, _, cx| cx.open_url(&link)),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x121110))
            .text_color(rgb(ui::TEXT))
            .font_family(crate::settings::ui_font(cx))
            .child(header("info", tr("About OxideEngine"), "about-drag", window))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .pt_6()
                    .child(img(self.wordmark.clone()).w(px(360.)).h(px(72.)).object_fit(ObjectFit::Contain))
                    .child(div().text_sm().text_color(rgb(0x8a817a)).child(version_label()))
                    .child(update_row(cx))
                    .child(
                        div().flex().gap_4().text_xs().text_color(rgb(ui::TEXT_DIM)).children(
                            versions.iter().map(|(name, version)| div().child(format!("{name} {version}"))),
                        ),
                    )
                    .child(div().w_full().h(px(1.)).my_2().bg(rgb(0x2a2522)))
                    .child(div().w_full().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Built with")))
                    .child(div().w_full().child(credits)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .p_3()
                    .child(ui::tool_button("about-close", tr("Close"), false, |_, window, _| window.remove_window())),
            )
    }
}
