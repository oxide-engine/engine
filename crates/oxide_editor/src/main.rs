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
//! ```

mod actions;
mod brp;
mod control;
mod control_assets;
mod game_process;
mod i18n;
mod log;
mod panels;
mod preferences;
mod project;
mod project_browser;
mod reflect;
mod session;
mod settings;
mod thumbnails;
mod ui;
mod undo;
mod viewport;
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

/// Gli argomenti dell'editor.
#[derive(Debug, Default, PartialEq)]
struct LaunchOptions {
    project: Option<PathBuf>,
    game: Option<PathBuf>,
}

fn parse_args(args: impl Iterator<Item = String>) -> LaunchOptions {
    let mut options = LaunchOptions::default();
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--project" => options.project = args.next().map(PathBuf::from),
            "--game" => options.game = args.next().map(PathBuf::from),
            other if !other.starts_with("--") && options.game.is_none() => options.game = Some(PathBuf::from(other)),
            _ => {}
        }
    }
    options
}

fn main() {
    let options = parse_args(std::env::args().skip(1));
    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        // Font incorporati, lingua, dimensione del testo, antialiasing.
        settings::init(cx);
        actions::init(cx);

        let session = Session::init(cx);
        ProjectState::init(cx);
        Panels::init(cx);
        workspace::OutputDrawer::init(cx);
        workspace::CommandPaletteState::init(cx);
        // Controllo esterno per CLI e agenti AI (`oxide editor …`): attivo
        // anche mentre si sceglie il progetto.
        control::start(cx);

        let game = options.game.clone();
        session.update(cx, |session, _| session.game_override = game.clone());
        // Un gioco senza progetto può comunque indicarne uno con OXIDE_PROJECT
        // (come fa il gioco stesso): il Content Browser lo mostra.
        let project = options.project.clone().or_else(|| {
            options.game.as_ref().and_then(|_| std::env::var_os("OXIDE_PROJECT").map(PathBuf::from))
        });
        match (project, game) {
            (Some(project), game) => {
                if let Err(err) = enter_project(&project, game, cx) {
                    eprintln!("impossibile aprire il progetto {}: {err:#}", project.display());
                    session.update(cx, |session, cx| {
                        session.log.editor(log::Level::Error, format!("{err:#}"));
                        cx.notify();
                    });
                    project_browser::open(cx);
                }
            }
            (None, Some(_)) => {
                if open_workspace(cx).is_none() {
                    cx.quit();
                    return;
                }
            }
            (None, None) => project_browser::open(cx),
        }
        // Per lo sviluppo: apre subito le preferenze.
        if std::env::var_os("OXIDE_OPEN_PREFERENCES").is_some() {
            preferences::open(cx);
        }
        cx.activate(true);
    });
}

/// Apre le finestre dell'editor (una volta sola) e avvia il gioco.
fn open_workspace(cx: &mut App) -> Option<isize> {
    if let Some(workspace) = Workspace::try_global(cx) {
        return workspace.read(cx).main_entry().map(|entry| entry.hwnd);
    }
    let Some(main_hwnd) = Workspace::init(cx) else {
        eprintln!("impossibile aprire la finestra dell'editor");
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
    state.update(cx, |state, cx| state.open(path, cx)).with_context(|| format!("cannot open {}", path.display()))?;
    project_browser::close(cx);
    let session = Session::global(cx);
    let already_open = Workspace::try_global(cx).is_some();
    session.update(cx, |session, _| {
        if game.is_some() {
            session.game_override = game;
        }
    });
    if already_open {
        session.update(cx, |session, cx| session.restart(cx));
    } else {
        open_workspace(cx).context("cannot open the editor window")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> LaunchOptions {
        parse_args(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn launch_arguments() {
        assert_eq!(parse(&[]), LaunchOptions::default());
        assert_eq!(parse(&["C:/g/sandbox.exe"]).game, Some(PathBuf::from("C:/g/sandbox.exe")));
        let both = parse(&["--project", "C:/P", "--game", "C:/g.exe"]);
        assert_eq!(both.project, Some(PathBuf::from("C:/P")));
        assert_eq!(both.game, Some(PathBuf::from("C:/g.exe")));
        assert_eq!(parse(&["--project", "C:/P"]).game, None);
    }
}
