// Installed editors open no console window; debug builds keep one for their output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Editor di Oxide. Non dipende da Bevy: parla con il processo di gioco
//! attraverso `oxide_protocol` e il Bevy Remote Protocol.
//!
//! Avvio:
//!
//! ```text
//! oxide_editor                         Project Browser (recenti, Apri, Nuovo)
//! oxide_editor --project <cartella>    apre il progetto: compila e lancia il suo gioco
//! oxide_editor --project <c> --game <exe>   progetto, ma con un eseguibile già pronto
//! oxide_editor <exe> | --game <exe>    solo un gioco, senza progetto (come prima)
//! oxide_editor … --nosplash             senza la splash di avvio (solo questa volta)
//! ```

mod actions;
mod asset_actions;
mod asset_picker;
mod brp;
mod build_animation;
mod audio_preview;
mod cli;
mod control;
mod control_assets;
mod control_track;
mod control_live;
mod control_profiler;
mod control_references;
mod control_strings;
mod control_effect;
mod control_material;
mod control_terrain;
mod control_ui;
mod control_wave;
mod create_asset;
mod cvars;
mod game_process;
mod file_association;
mod folders;
mod help;
mod i18n;
mod icons;
mod level_scripts;
mod live_motion;
mod log;
mod effect;
mod material;
mod tarsia_editor;
mod panels;
mod packaging;
mod preferences;
mod project;
mod project_browser;
mod references;
mod reflect;
mod session;
mod settings;
mod splash;
mod strings;
mod model_viewer;
mod node_canvas;
mod patch_doc;
mod patch_view;
mod thumbnail_view;
mod thumbnails;
mod toasts;
mod number_box;
mod ui;
mod ui_editor;
mod undo;
mod updates;
mod viewport;
mod waveform;
mod win32;
mod workspace;

use anyhow::{Context as _, Result};
use gpui::App;
use gpui_component::{Theme, ThemeMode};
use panels::Panels;
use project::ProjectState;
use session::Session;
use std::path::{Path, PathBuf};
use workspace::Workspace;

fn main() {
    let args = cli::get().clone();
    gpui_platform::application().with_assets(icons::EditorAssets).run(move |cx: &mut App| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        // Le barre di scorrimento si vedono sempre, come in Unreal.
        Theme::set_scrollbar_mode(gpui_component::scroll::ScrollbarMode::Always, cx);
        // Font incorporati, lingua, dimensione del testo, antialiasing.
        settings::init(cx);
        actions::init(cx);

        let session = Session::init(cx);
        // Chiuso dall'utente, che ha già deciso delle modifiche: non c'è niente
        // da recuperare alla prossima apertura.
        cx.on_app_quit(|cx| {
            Session::global(cx).read(cx).forget_saved_copy(cx);
            async {}
        })
        .detach();
        ProjectState::init(cx);
        Panels::init(cx);
        workspace::OutputDrawer::init(cx);
        workspace::CommandPaletteState::init(cx);
        asset_picker::AssetPicker::init(cx);
        material::init(cx);
        // Controllo esterno per CLI e agenti AI (`oxide editor …`): attivo
        // anche mentre si sceglie il progetto.
        control::start(cx);
        // New versions: now, and every hour.
        updates::init(cx);
        // Doppio clic sui `.oxideprj`: l'editor si registra se serve.
        std::thread::spawn(file_association::register_at_startup);

        session.update(cx, |session, _| session.game_override = args.game.clone());
        // Un gioco senza progetto può comunque indicarne uno con OXIDE_PROJECT
        // (come fa il gioco stesso): il Content Browser lo mostra.
        let project = args.project.clone().or_else(|| {
            args.game.as_ref().and_then(|_| std::env::var_os("OXIDE_PROJECT").map(PathBuf::from))
        });
        match (project, args.game.clone()) {
            (Some(project), game) => {
                if let Err(err) = enter_project(&project, game, cx) {
                    eprintln!("{err:#}");
                    session.update(cx, |session, cx| {
                        session.log.editor(log::Level::Error, format!("{err:#}"));
                        cx.notify();
                    });
                    project_browser::open_with(Some(format!("{err:#}")), cx);
                }
            }
            (None, Some(_)) => {
                if open_workspace(cx).is_none() {
                    cx.quit();
                    return;
                }
            }
            // Senza progetto né gioco: il Project Browser, senza splash.
            (None, None) => project_browser::open(cx),
        }
        // Per lo sviluppo: apre subito le preferenze.
        if std::env::var_os("OXIDE_OPEN_PREFERENCES").is_some() {
            Workspace::reveal(cx);
            preferences::open(cx);
        }
        cx.activate(true);
    });
}

/// Apre le finestre dell'editor (una volta sola) e avvia il gioco. Le
/// finestre nascono nascoste dietro la splash, se è attiva (preferenza
/// Startup, `--nosplash`): la splash le mostra quando il gioco è pronto.
fn open_workspace(cx: &mut App) -> Option<isize> {
    if let Some(workspace) = Workspace::try_global(cx) {
        return workspace.read(cx).main_entry().map(|entry| entry.hwnd);
    }
    let wants_splash = settings::Settings::global(cx).show_splash && !cli::get().no_splash;
    let splash = wants_splash && splash::open(cx);
    let Some(main_hwnd) = Workspace::init(!splash, cx) else {
        eprintln!("cannot open the editor window");
        return None;
    };
    Session::global(cx).update(cx, |session, cx| session.start(main_hwnd, cx));
    Some(main_hwnd)
}

/// Apre un progetto: dal Project Browser, da `--project`, da File › Open
/// Project o dalla control API. Se l'editor è già aperto il gioco del
/// progetto precedente si ferma e parte quello nuovo.
pub fn enter_project(path: &Path, game: Option<PathBuf>, cx: &mut App) -> Result<()> {
    let state = ProjectState::global(cx);
    state.update(cx, |state, cx| state.open(path, cx)).context("Cannot open the project")?;
    project_browser::close(cx);
    let session = Session::global(cx);
    let already_open = Workspace::try_global(cx).is_some();
    // Un gioco forzato (`--game`) vale per il progetto con cui è stato dato:
    // aprendo un altro progetto si usa il suo, a meno di indicarne un altro.
    session.update(cx, |session, _| {
        if game.is_some() || already_open {
            session.game_override = game;
        }
    });
    if already_open {
        // I documenti degli asset erano del progetto di prima.
        if let Some(workspace) = Workspace::try_global(cx) {
            workspace.update(cx, |workspace, cx| workspace.close_asset_documents(cx));
        }
        session.update(cx, |session, cx| session.open_level(cx));
    } else {
        open_workspace(cx).context("cannot open the editor window")?;
    }
    Ok(())
}
