//! Editor di Oxide. Non dipende da Bevy: parla con il processo di gioco
//! attraverso `oxide_protocol` e il Bevy Remote Protocol.

mod actions;
mod brp;
mod control;
mod game_process;
mod i18n;
mod log;
mod panels;
mod preferences;
mod reflect;
mod session;
mod settings;
mod ui;
mod undo;
mod viewport;
mod win32;
mod workspace;

use gpui::App;
use gpui_component::{Theme, ThemeMode};
use panels::Panels;
use session::Session;
use workspace::Workspace;

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        // Font incorporati, lingua, dimensione del testo, antialiasing.
        settings::init(cx);
        actions::init(cx);

        let session = Session::init(cx);
        Panels::init(cx);
        workspace::OutputDrawer::init(cx);
        workspace::CommandPaletteState::init(cx);
        let Some(main_hwnd) = Workspace::init(cx) else {
            eprintln!("impossibile aprire la finestra dell'editor");
            cx.quit();
            return;
        };
        session.update(cx, |session, cx| session.start(main_hwnd, cx));
        // Controllo esterno per CLI e agenti AI (`oxide editor …`).
        control::start(cx);
        // Per lo sviluppo: apre subito le preferenze.
        if std::env::var_os("OXIDE_OPEN_PREFERENCES").is_some() {
            preferences::open(cx);
        }
        cx.activate(true);
    });
}
