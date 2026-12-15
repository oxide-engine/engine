//! La finestra Editor Preferences (Edit › Editor Preferences…).
//!
//! Non fa parte del dock né del layout salvato: è una finestra a sé, come
//! quella di Unreal, e se è già aperta viene portata in primo piano.

use gpui_component::scroll::ScrollableElement as _;
use crate::actions;
use crate::i18n::{self, tr, trf};
use crate::settings::{self, MAX_FONT_SIZE, MIN_FONT_SIZE, Settings, TextAntialiasing, UiFont};
use crate::ui;
use crate::workspace::titlebar;
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, Focusable as _, Global, IntoElement, Render, SharedString,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_component::Root;
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use std::collections::HashMap;

struct OpenPreferences(WindowHandle<Root>);

impl Global for OpenPreferences {}

pub fn open(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenPreferences>().map(|open| open.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(720.), px(640.)), cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(tr("Editor Preferences")),
            appears_transparent: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        let view = cx.new(|_| PreferencesView { shortcuts: HashMap::new(), project_files: crate::file_association::registered_editor() });
        cx.new(|cx| Root::new(view, window, cx))
    });
    match opened {
        Ok(handle) => cx.set_global(OpenPreferences(handle)),
        Err(err) => eprintln!("cannot open the preferences: {err}"),
    }
}

struct PreferencesView {
    /// Una casella per comando, creata al primo disegno.
    shortcuts: HashMap<&'static str, (Entity<InputState>, Subscription)>,
    /// L'editor che apre i file `.oxideprj` (letto all'apertura).
    project_files: Option<std::path::PathBuf>,
}

impl PreferencesView {
    /// Chi apre i file di progetto con un doppio clic, e il pulsante per
    /// prenderne il posto.
    fn project_files(&self, cx: &mut Context<Self>) -> (String, AnyElement) {
        let me = std::env::current_exe().ok();
        let is_me = match (&self.project_files, &me) {
            (Some(registered), Some(me)) => registered.to_string_lossy().eq_ignore_ascii_case(&me.to_string_lossy()),
            _ => false,
        };
        let hint = match &self.project_files {
            _ if is_me => tr("Double-clicking a .oxideprj file opens it in this editor.").to_string(),
            Some(other) => trf("Double-clicking a .oxideprj file opens it with {path}", &[("path", &other.display())]),
            None => tr("Double-clicking a .oxideprj file does not open the editor yet.").to_string(),
        };
        let view = cx.entity().downgrade();
        let control = if is_me {
            div().text_sm().text_color(rgb(ui::OK)).child(tr("This editor")).into_any_element()
        } else {
            ui::tool_button("project-files-use", tr("Use This Editor"), false, move |_, _, cx| {
                let Some(exe) = std::env::current_exe().ok() else { return };
                match crate::file_association::register(&exe) {
                    Ok(()) => {
                        let _ = view.update(cx, |view, cx| {
                            view.project_files = Some(exe);
                            cx.notify();
                        });
                    }
                    Err(err) => {
                        crate::toasts::Toast::error(tr("Cannot associate project files")).text(format!("{err:#}")).show(cx);
                    }
                }
            })
            .into_any_element()
        };
        (hint, control)
    }
}

fn section(icon: &'static str, title: SharedString) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .pt_4()
        .pb_1()
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(ui::TEXT_DIM))
        .child(crate::icons::icon(icon, ui::TEXT_DIM, 13.))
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

        let mut fonts = div().flex().gap_1();
        for font in UiFont::ALL {
            fonts = fonts.child(
                ui::tool_button(
                    SharedString::from(format!("font-{}", font.family())),
                    font.family(),
                    current.ui_font == font,
                    move |_, _, cx| settings::update(cx, |settings| settings.ui_font = font),
                )
                .font_family(font.family()),
            );
        }

        let mut splash = div().flex().gap_1();
        for (label, value) in [("On", true), ("Off", false)] {
            splash = splash.child(ui::tool_button(
                SharedString::from(format!("splash-{label}")),
                tr(label),
                current.show_splash == value,
                move |_, _, cx| settings::update(cx, |settings| settings.show_splash = value),
            ));
        }

        let mut check_updates = div().flex().gap_1();
        for (label, value) in [("On", true), ("Off", false)] {
            check_updates = check_updates.child(ui::tool_button(
                SharedString::from(format!("check-updates-{label}")),
                tr(label),
                current.check_updates == value,
                move |_, _, cx| settings::update(cx, |settings| settings.check_updates = value),
            ));
        }

        let mut wrap_tabs = div().flex().gap_1();
        for (label, value) in [("On", true), ("Off", false)] {
            wrap_tabs = wrap_tabs.child(ui::tool_button(
                SharedString::from(format!("wrap-tabs-{label}")),
                tr(label),
                current.wrap_tabs == value,
                move |_, _, cx| settings::update(cx, |settings| settings.wrap_tabs = value),
            ));
        }

        let mut tracy = div().flex().gap_1();
        for (label, value) in [("On", true), ("Off", false)] {
            tracy = tracy.child(ui::tool_button(
                SharedString::from(format!("tracy-{label}")),
                tr(label),
                current.game_tracy == value,
                move |_, _, cx| set_tracy(value, cx),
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
            .font_family(settings::ui_font(cx))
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
                    .overflow_y_scrollbar()
                    .pb_4()
                    .child(section("appearance", tr("Appearance")))
                    .child(row(
                        tr("Font size"),
                        Some(trf("Interface text, from {min} to {max} px", &[("min", &MIN_FONT_SIZE), ("max", &MAX_FONT_SIZE)])),
                        font_control,
                    ))
                    .child(div().h_1())
                    .child(row(tr("Font"), Some(tr("Lato is the font of the brand, Roboto the one of Unreal").to_string()), fonts.into_any_element()))
                    .child(div().h_1())
                    .child(row(
                        tr("Text antialiasing"),
                        Some(tr("Grayscale is the smoothest").to_string()),
                        antialiasing.into_any_element(),
                    ))
                    .child(div().h_1())
                    .child(row(
                        tr("Tabs on multiple rows"),
                        Some(tr("When a panel has many tabs, they wrap onto new rows instead of getting narrower").to_string()),
                        wrap_tabs.into_any_element(),
                    ))
                    .child(section("play", tr("Build")))
                    .child(row(
                        tr("Game build configuration"),
                        Some(build_hint(cx)),
                        build_configuration(cx).into_any_element(),
                    ))
                    .child(div().h_1())
                    .child(row(
                        tr("Enable Tracy"),
                        Some(tr("Recompiles the project so that the Tracy profiler can connect and show every step of a frame").to_string()),
                        tracy.into_any_element(),
                    ))
                    .child(section("startup", tr("Startup")))
                    .child(row(
                        tr("Show splash screen"),
                        None,
                        splash.into_any_element(),
                    ))
                    .child(div().h_1())
                    .child(row(
                        tr("Check for updates"),
                        Some(tr("Looks for a new version when the editor opens and then every hour").to_string()),
                        check_updates.into_any_element(),
                    ))
                    .child(div().h_1())
                    .child({
                        let (hint, control) = self.project_files(cx);
                        row(tr("Project files"), Some(hint), control)
                    })
                    .child(section("language", tr("Region & Language")))
                    .child(row(tr("Editor language"), None, languages.into_any_element()))
                    .child(section("keyboard", tr("Keyboard Shortcuts")))
                    .child(self.render_shortcuts(window, cx)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .p_3()
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .child(ui::tool_button("preferences-reset", tr("Reset to Defaults"), false, |_, _, cx| {
                        settings::update(cx, |settings| settings.reset_preferences())
                    })),
            )
    }
}

/// Debug / Development / Release: come l'editor compila il gioco. Cambiarla
/// ricompila e riavvia il gioco, a meno che il progetto non la fissi.
fn build_configuration(cx: &App) -> impl IntoElement {
    let current = Settings::global(cx).game_build;
    let mut buttons = div().flex().gap_1();
    for config in oxide_project::BuildConfiguration::ALL {
        buttons = buttons.child(ui::tool_button(
            SharedString::from(format!("build-{}", config.key())),
            tr(config.label()),
            current == config,
            move |_, _, cx| {
                if Settings::global(cx).game_build == config {
                    return;
                }
                settings::update(cx, |settings| settings.game_build = config);
                let (_, source) = crate::session::Session::wanted_build_config(cx);
                if source == "preferences" && crate::workspace::Workspace::try_global(cx).is_some() {
                    crate::session::Session::global(cx).update(cx, |session, cx| session.compile(cx));
                }
            },
        ));
    }
    buttons
}

/// Accende o spegne Tracy: il gioco si ricompila (la prima volta ricompila
/// Bevy con la feature `trace_tracy`).
pub fn set_tracy(enabled: bool, cx: &mut App) {
    if Settings::global(cx).game_tracy == enabled {
        return;
    }
    settings::update(cx, |settings| settings.game_tracy = enabled);
    if crate::workspace::Workspace::try_global(cx).is_some() {
        crate::session::Session::global(cx).update(cx, |session, cx| session.compile(cx));
    }
}

fn build_hint(cx: &App) -> String {
    match crate::session::Session::wanted_build_config(cx) {
        (config, "project") => trf("This project always uses {config}", &[("config", &tr(config.label()))]),
        _ => tr("Development is optimized and still quick to rebuild; changing it recompiles the project").to_string(),
    }
}

impl PreferencesView {
    /// La tabella delle scorciatoie: ogni comando con la sua casella. Invio
    /// salva (sintassi di GPUI: `ctrl-shift-d`, `f2`); una casella vuota toglie
    /// la scorciatoia; "Default" torna alla predefinita.
    fn render_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut table = div().flex().flex_col().mx_2().gap(px(2.));
        for command in actions::COMMANDS {
            let current = actions::keystroke_for(command, cx).unwrap_or_default();
            let input = match self.shortcuts.get(command.id) {
                Some((input, _)) => {
                    let input = input.clone();
                    let focused = input.focus_handle(cx).is_focused(window);
                    if !focused && input.read(cx).value().as_ref() != current {
                        input.update(cx, |input, cx| input.set_value(current.clone(), window, cx));
                    }
                    input
                }
                None => {
                    let input = cx.new(|cx| {
                        let mut input = InputState::new(window, cx);
                        input.set_value(current.clone(), window, cx);
                        input
                    });
                    let id = command.id;
                    let subscription = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::PressEnter { .. }) {
                            let text = input.read(cx).value().trim().to_lowercase();
                            if text.is_empty() || actions::is_valid_keystroke(&text) {
                                settings::update(cx, |settings| {
                                    settings.keybindings.insert(id.to_owned(), text);
                                });
                            }
                        }
                    });
                    self.shortcuts.insert(command.id, (input.clone(), subscription));
                    input
                }
            };
            let customized = Settings::global(cx).keybindings.contains_key(command.id);
            let id = command.id;
            table = table.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(2.))
                    .rounded(px(3.))
                    .bg(rgb(0x2a2a2a))
                    .child(div().w(px(80.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(command.category)))
                    .child(div().flex_1().text_sm().child(tr(command.label)))
                    .child(div().w(px(160.)).child(Input::new(&input).xsmall()))
                    .child(
                        ui::tool_button(SharedString::from(format!("shortcut-reset-{id}")), tr("Default"), false, move |_, _, cx| {
                            settings::update(cx, |settings| {
                                settings.keybindings.remove(id);
                            })
                        })
                        .when(!customized, |this| this.opacity(0.4)),
                    ),
            );
        }
        table
    }
}
