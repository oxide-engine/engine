//! Prima di lasciare un livello o un progetto: se ci sono modifiche non
//! salvate si chiede se salvarle, come in Unreal.

use super::Workspace;
use crate::i18n::{tr, trf};
use crate::packaging::Packaging;
use crate::panels::asset_document;
use crate::project;
use crate::log::Level;
use crate::session::Session;
use gpui::{AnyWindowHandle, App, Global, PromptButton, PromptLevel};
use std::time::Duration;

/// Che cosa si sta per lasciare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leaving {
    /// Il livello aperto: gli asset aperti restano.
    Level,
    /// Tutto il progetto, o l'editor.
    Project,
}

/// La domanda aperta, con la finestra che la mostra.
struct Asking(AnyWindowHandle);

impl Global for Asking {}

/// Esegue `then` quando non c'è più niente da salvare: subito, o dopo la
/// risposta (Save, Don't Save; con Cancel non succede niente).
pub fn confirm_leaving(leaving: Leaving, then: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    // Rimandata: chi chiama sta spesso gestendo un evento della finestra, che
    // finché è in aggiornamento non può aprire la domanda.
    cx.defer(move |cx| ask(leaving, then, cx));
}

/// Come [`confirm_leaving`] per chi chiude l'editor: un packaging in corso si
/// ferma, quindi si chiede anche di quello. Si ferma solo alla fine, quando
/// nessuna domanda può più annullare l'uscita.
pub fn confirm_quit(then: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    cx.defer(move |cx| {
        let main = Workspace::try_global(cx).and_then(|workspace| Some(workspace.read(cx).main_entry()?.handle.into()));
        let Some(main): Option<AnyWindowHandle> = main.filter(|_| Packaging::global(cx).read(cx).running()) else {
            return ask(Leaving::Project, then, cx);
        };
        if already_asking(cx) {
            return;
        }
        let _ = main.update(cx, |_, window, cx| {
            window.activate_window();
            let answer = window.prompt(
                PromptLevel::Warning,
                &tr("The game is still being packaged"),
                Some(&tr("If you quit now, the package will not be completed.")),
                &[PromptButton::ok(tr("Quit Anyway")), PromptButton::cancel(tr("Cancel"))],
                cx,
            );
            cx.set_global(Asking(main));
            cx.spawn(async move |cx| {
                let choice = answer.await;
                cx.update(|cx| cx.remove_global::<Asking>());
                if choice == Ok(0) {
                    cx.update(|cx| ask(Leaving::Project, move |cx| stop_packaging(then, cx), cx));
                }
            })
            .detach();
        });
    });
}

/// Ferma il packaging e aspetta che la compilazione sia davvero finita: uscendo
/// subito resterebbe in giro da sola.
fn stop_packaging(then: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    let packaging = Packaging::global(cx);
    packaging.update(cx, |packaging, cx| packaging.cancel(cx));
    cx.spawn(async move |cx| {
        for _ in 0..200 {
            if !packaging.read_with(cx, |packaging, _| packaging.running()) {
                break;
            }
            cx.background_executor().timer(Duration::from_millis(50)).await;
        }
        cx.update(then);
    })
    .detach();
}

/// Una domanda alla volta: le altre aspetterebbero nascoste dietro la prima,
/// che invece torna davanti.
fn already_asking(cx: &mut App) -> bool {
    let open = cx.try_global::<Asking>().map(|asking| asking.0);
    open.is_some_and(|open| open.update(cx, |_, window, _| window.activate_window()).is_ok())
}

fn ask(leaving: Leaving, then: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    let Some(workspace) = Workspace::try_global(cx) else { return then(cx) };
    let session = Session::global(cx);
    if session.read(cx).playing {
        // Le modifiche fatte giocando non contano: prima si torna al livello.
        session.update(cx, |session, cx| session.stop(cx));
        cx.spawn(async move |cx| {
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                if !session.update(cx, |session, _| session.playing) {
                    break;
                }
            }
            cx.update(|cx| {
                if !session.read(cx).playing {
                    ask(leaving, then, cx);
                }
            });
        })
        .detach();
        return;
    }
    let level = session.read(cx).has_unsaved_changes();
    let documents: Vec<String> = match leaving {
        Leaving::Level => Vec::new(),
        Leaving::Project => {
            let workspace = workspace.read(cx);
            workspace.dirty_documents().into_iter().filter_map(|id| workspace.document(id).map(|doc| doc.key())).collect()
        }
    };
    if !level && documents.is_empty() {
        return then(cx);
    }
    if already_asking(cx) {
        return;
    }
    let Some(main) = workspace.read(cx).main_entry().map(|main| main.handle.into()) else { return };
    // Chi cambia progetto guarda il Project Browser: lì la domanda si vede.
    let place: AnyWindowHandle = match leaving {
        Leaving::Level => main,
        Leaving::Project => crate::project_browser::window(cx).filter(|window| cx.windows().contains(window)).unwrap_or(main),
    };
    let mut names: Vec<String> = Vec::new();
    if level {
        let path = session.read(cx).scene_path.clone();
        names.push(path.and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned())).unwrap_or_else(|| tr("the level").to_string()));
    }
    names.extend(documents.iter().map(|path| project::file_name(path).to_owned()));
    let asked = place.update(cx, |_, window, cx| {
        window.activate_window();
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr("Do you want to save your changes?"),
            Some(&trf("Unsaved: {names}", &[("names", &names.join(", "))])),
            &[
                PromptButton::ok(if names.len() > 1 { tr("Save All") } else { tr("Save") }),
                PromptButton::new(tr("Don't Save")),
                PromptButton::cancel(tr("Cancel")),
            ],
            cx,
        );
        cx.set_global(Asking(place));
        cx.spawn(async move |cx| {
            let choice = answer.await;
            cx.update(|cx| cx.remove_global::<Asking>());
            cx.update(|cx| match choice {
                Ok(0) => {
                    if documents.iter().any(|path| asset_document::save_draft(path, cx).is_err()) {
                        return;
                    }
                    match level {
                        true => crate::actions::save_scene(then, cx),
                        false => then(cx),
                    }
                }
                Ok(1) => {
                    documents.iter().for_each(|path| asset_document::discard_draft(path));
                    if leaving == Leaving::Project {
                        session.read(cx).forget_saved_copy(cx);
                    }
                    then(cx);
                }
                _ => {}
            });
        })
        .detach();
    });
    if let Err(err) = asked {
        let text = trf("Cannot ask about unsaved changes: {error}", &[("error", &err)]);
        Session::global(cx).update(cx, |session, _| session.log_editor(Level::Error, text));
    }
}
