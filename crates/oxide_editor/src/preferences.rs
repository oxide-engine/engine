//! La finestra Editor Preferences (Edit › Editor Preferences…).
//!
//! Non fa parte del dock né del layout salvato: è una finestra a sé, come
//! quella di Unreal, e se è già aperta viene portata in primo piano.

use crate::i18n::{self, tr, trf};
use crate::settings::{self, MAX_FONT_SIZE, MIN_FONT_SIZE, Settings, TextAntialiasing};
use crate::ui;
use crate::workspace::titlebar;
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Global, IntoElement, Render, SharedString, TitlebarOptions,
    Window, WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_component::Root;

struct OpenPreferences(WindowHandle<Root>);

impl Global for OpenPreferences {}

pub fn open(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenPreferences>().map(|open| open.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(640.), px(460.)), cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(tr("Editor Preferences")),
            appears_transparent: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        let view = cx.new(|_| PreferencesView);
        cx.new(|cx| Root::new(view, window, cx))
    });
    match opened {
        Ok(handle) => cx.set_global(OpenPreferences(handle)),
        Err(err) => eprintln!("impossibile aprire le preferenze: {err}"),
    }
}

struct PreferencesView;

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

fn row(label: SharedString, hint: Option<String>, control: AnyElement) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_4()
        .mx_2()
        .px_2()
        .py_2()
        .rounded(px(4.))
        .bg(rgb(0x2a2a2a))
        .child(
            div()
                .w(px(220.))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .child(div().text_sm().child(label))
                .children(hint.map(|hint| div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(hint))),
        )
        .child(div().flex().flex_1().items_center().gap_1().child(control))
}

impl Render for PreferencesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Settings::global(cx).clone();
        window.set_rem_size(px(current.rem_size()));

        let font_size = current.font_size;
        let step = |id: &'static str, label: &'static str, delta: f32, enabled: bool| {
            ui::tool_button(id, label, false, move |_, _, cx| {
                if enabled {
                    settings::update(cx, |settings| settings.font_size += delta);
                }
            })
            .when(!enabled, |this| this.opacity(0.4))
        };
        // Barra con i valori possibili: un click sceglie quella dimensione.
        let mut scale = div().flex().gap(px(2.));
        let mut value = MIN_FONT_SIZE;
        while value <= MAX_FONT_SIZE {
            let size = value;
            scale = scale.child(
                div()
                    .id(("font-size", size as usize))
                    .w(px(14.))
                    .h(px(18.))
                    .rounded(px(2.))
                    .cursor_pointer()
                    .bg(rgb(if size <= font_size { ui::ACCENT } else { 0x3a3a3a }))
                    .on_click(move |_, _, cx| settings::update(cx, |settings| settings.font_size = size)),
            );
            value += 1.;
        }
        let font_control = div()
            .flex()
            .items_center()
            .gap_2()
            .child(step("font-smaller", "−", -1., font_size > MIN_FONT_SIZE))
            .child(div().w(px(44.)).text_center().text_sm().child(format!("{font_size} px")))
            .child(step("font-larger", "+", 1., font_size < MAX_FONT_SIZE))
            .child(scale)
            .into_any_element();

        let mut antialiasing = div().flex().gap_1();
        for mode in TextAntialiasing::ALL {
            antialiasing = antialiasing.child(ui::tool_button(
                SharedString::from(format!("aa-{}", mode.label())),
                tr(mode.label()),
                current.text_antialiasing == mode,
                move |_, _, cx| settings::update(cx, |settings| settings.text_antialiasing = mode),
            ));
        }

        let mut languages = div().flex().gap_1().flex_wrap();
        for language in i18n::LANGUAGES {
            let code = language.code;
            languages = languages.child(ui::tool_button(
                SharedString::from(format!("lang-{code}")),
                language.name,
                current.language == code,
                move |_, _, cx| settings::update(cx, |settings| settings.language = code.to_owned()),
            ));
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(settings::UI_FONT)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(titlebar::ROW_HEIGHT))
                    .bg(rgb(0x151515))
                    .child(div().pl_3().text_sm().child(tr("Editor Preferences")))
                    .child(titlebar::drag_area("preferences-drag"))
                    .child(titlebar::window_controls(window)),
            )
            .child(
                div()
                    .id("preferences-body")
                    .flex_1()
                    .overflow_y_scroll()
                    .pb_4()
                    .child(section(tr("Appearance")))
                    .child(row(
                        tr("Font size"),
                        Some(trf("Interface text, from {min} to {max} px", &[("min", &MIN_FONT_SIZE), ("max", &MAX_FONT_SIZE)])),
                        font_control,
                    ))
                    .child(div().h_1())
                    .child(row(
                        tr("Text antialiasing"),
                        Some(tr("Grayscale is the smoothest").to_string()),
                        antialiasing.into_any_element(),
                    ))
                    .child(section(tr("Region & Language")))
                    .child(row(tr("Editor language"), None, languages.into_any_element())),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .p_3()
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .child(ui::tool_button("preferences-reset", tr("Reset to Defaults"), false, |_, _, cx| {
                        settings::update(cx, |settings| *settings = Settings::default())
                    })),
            )
    }
}
