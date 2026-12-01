//! Editor di Oxide. Non dipende da Bevy: parla con il processo di gioco
//! attraverso `oxide_protocol` e il Bevy Remote Protocol.

mod actions;
mod brp;
mod game_process;
mod log;
mod panels;
mod reflect;
mod session;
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
        // Interfaccia in Roboto, come Unreal; i log restano in un font monospaziato.
        let theme = Theme::global_mut(cx);
        theme.font_family = "Roboto".into();
        theme.mono_font_family = "Consolas".into();
        actions::init(cx);

        let session = Session::init(cx);
        Panels::init(cx);
        let Some(main_hwnd) = Workspace::init(cx) else {
            eprintln!("impossibile aprire la finestra dell'editor");
            cx.quit();
            return;
        };
        session.update(cx, |session, cx| session.start(main_hwnd, cx));
        cx.activate(true);
    });
}
