// Installed editors open no console window; debug builds keep one for their output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Oxide editor. It does not depend on Bevy: it talks to the game process
//! through `oxide_protocol` and the Bevy Remote Protocol.
//!
//! Startup:
//!
//! ```text
//! oxide_editor                         Project Browser (recent, Open, New)
//! oxide_editor --project <folder>      opens the project: compiles and launches its game
//! oxide_editor --project <p> --game <exe>   project, but with a ready executable
//! oxide_editor <exe> | --game <exe>    only a game, without a project (as before)
//! oxide_editor … --nosplash             without the startup splash (only this time)
//! ```

use oxide_materia::{i18n, node_canvas, number_box, ui};

mod actions;
mod actor_tree;
mod actor_window;
mod actors;
mod addons;
mod add_menu;
mod bar_menu;
mod asset_actions;
mod content_ops;
mod context_menu;
mod asset_picker;
mod brp;
mod build_animation;
mod audio_preview;
mod change_mesh;
mod changelog;
mod cli;
mod component_info;
mod control;
mod control_actor;
mod control_addon;
mod control_assets;
mod control_blender;
mod control_track;
mod control_live;
mod control_paint;
mod control_animation;
mod control_input;
mod control_procedural;
mod control_profiler;
mod control_references;
mod control_strings;
mod control_effect;
mod control_material;
mod control_collision;
mod control_terrain;
mod control_ui;
mod control_wave;
mod git;
mod control_ai;
mod control_weather;
mod procedural_editor;
mod query_editor;
mod weather_editor;
mod create_asset;
mod curve_editor;
mod cvars;
mod game_process;
mod file_association;
mod folders;
mod help;
mod import_dialog;
mod import_files;
mod icons;
mod level_scripts;
mod local_state;
mod live_motion;
mod live_picture;
mod log;
mod log_files;
mod effect;
mod material;
mod tarsia_editor;
mod panels;
mod packaging;
mod preferences;
mod project;
mod project_browser;
mod project_settings;
mod readme;
mod references;
mod reflect;
mod session;
mod settings;
mod splash;
mod strings;
mod model_viewer;
mod new_scene;
mod model_collision;
mod model_options;
mod patch_doc;
mod patch_view;
mod thumbnail_view;
mod thumbnails;
mod toasts;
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
    // Started by the setup after an update, the editor would otherwise keep
    // the setup's PATH: the user's tools (cargo) may be missing from it.
    oxide_devloop::cargo::complete_path_from_windows();
    let args = cli::get().clone();
    log_files::install_panic_hook();
    gpui_platform::application().with_assets(icons::EditorAssets).run(move |cx: &mut App| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        // The scrollbars are always visible.
        Theme::set_scrollbar_mode(gpui_component::scroll::ScrollbarMode::Always, cx);
        // Embedded fonts, language, text size, antialiasing.
        settings::init(cx);
        actions::init(cx);

        let session = Session::init(cx);
        // Closed by the user, who has already decided about the changes: there is nothing
        // to recover at the next opening.
        cx.on_app_quit(|cx| {
            Session::global(cx).update(cx, |session, cx| {
                session.forget_saved_copy(cx);
                // The last line of a session that ended well: without it, a crash.
                session.log.editor(log::Level::Info, i18n::tr("Editor closed"));
            });
            async {}
        })
        .detach();
        ProjectState::init(cx);
        crate::git::ProjectGit::init(cx);
        Panels::init(cx);
        // Before the windows: their saved layouts name the panels of the add-ons.
        addons::init(cx);
        workspace::OutputDrawer::init(cx);
        workspace::CommandPaletteState::init(cx);
        asset_picker::AssetPicker::init(cx);
        material::init(cx);
        // External control for CLI and AI agents (`oxide editor …`): active
        // also while the project is being chosen.
        control::start(cx);
        // New versions: now, and every hour.
        updates::init(cx);
        // Double click on `.oxideprj`: the editor registers itself if needed.
        std::thread::spawn(file_association::register_at_startup);

        session.update(cx, |session, _| session.game_override = args.game.clone());
        // A game without a project can still indicate one with OXIDE_PROJECT
        // (as the game itself does): the Content Browser shows it.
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
                    crate::win32::quit(cx);
                    return;
                }
            }
            // Without a project or a game: the Project Browser, without splash.
            (None, None) => project_browser::open(cx),
        }
        // For development: opens the preferences right away.
        if std::env::var_os("OXIDE_OPEN_PREFERENCES").is_some() {
            Workspace::reveal(cx);
            preferences::open(cx);
        }
        cx.activate(true);
    });
}

/// Opens the editor windows (only once) and starts the game. The
/// windows are born hidden behind the splash, if it is active (Startup
/// preference, `--nosplash`): the splash shows them when the game is ready.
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

/// Opens a project: from the Project Browser, from `--project`, from File › Open
/// Project or from the control API. If the editor is already open the game of the
/// previous project stops and the new one starts.
pub fn enter_project(path: &Path, game: Option<PathBuf>, cx: &mut App) -> Result<()> {
    let state = ProjectState::global(cx);
    state.update(cx, |state, cx| state.open(path, cx)).context("Cannot open the project")?;
    project_browser::close(cx);
    let session = Session::global(cx);
    let already_open = Workspace::try_global(cx).is_some();
    // A forced game (`--game`) is valid for the project it was given with:
    // opening another project uses its own, unless another one is indicated.
    session.update(cx, |session, _| {
        if game.is_some() || already_open {
            session.game_override = game;
        }
    });
    if already_open {
        // The asset documents belonged to the previous project.
        if let Some(workspace) = Workspace::try_global(cx) {
            workspace.update(cx, |workspace, cx| workspace.close_asset_documents(cx));
        }
        session.update(cx, |session, cx| session.open_level(cx));
    } else {
        open_workspace(cx).context("cannot open the editor window")?;
    }
    readme::project_opened(cx);
    Ok(())
}
