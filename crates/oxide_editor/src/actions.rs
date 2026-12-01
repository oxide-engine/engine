//! Comandi dell'editor, con le loro scorciatoie. I menu li invocano come
//! azioni, così menu e tastiera passano dallo stesso codice.

use crate::i18n::tr;
use crate::session::Session;
use crate::workspace::Workspace;
use gpui::{App, KeyBinding, PathPromptOptions, actions};
use std::path::PathBuf;

actions!(
    oxide_editor,
    [Undo, Redo, OpenScene, SaveScene, SaveSceneAs, ResetLayout, RestartGame, TogglePlay, OpenPreferences, Quit]
);

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-z", Undo, None),
        KeyBinding::new("ctrl-y", Redo, None),
        KeyBinding::new("ctrl-shift-z", Redo, None),
        KeyBinding::new("ctrl-o", OpenScene, None),
        KeyBinding::new("ctrl-s", SaveScene, None),
        KeyBinding::new("alt-p", TogglePlay, None),
    ]);

    cx.on_action(|_: &Undo, cx| Session::global(cx).update(cx, |session, cx| session.undo(cx)));
    cx.on_action(|_: &Redo, cx| Session::global(cx).update(cx, |session, cx| session.redo(cx)));
    cx.on_action(|_: &RestartGame, cx| Session::global(cx).update(cx, |session, cx| session.restart(cx)));
    cx.on_action(|_: &TogglePlay, cx| {
        Session::global(cx).update(cx, |session, cx| {
            let paused = session.paused;
            session.set_paused(!paused, cx);
        })
    });
    cx.on_action(|_: &ResetLayout, cx| Workspace::global(cx).update(cx, |this, cx| this.reset_layout(cx)));
    cx.on_action(|_: &Quit, cx| {
        Workspace::global(cx).update(cx, |this, cx| this.save_now(cx));
        cx.quit();
    });
    cx.on_action(|_: &OpenScene, cx| open_scene(cx));
    cx.on_action(|_: &OpenPreferences, cx| crate::preferences::open(cx));
    cx.on_action(|_: &SaveScene, cx| {
        let path = Session::global(cx).read(cx).scene_path.clone();
        match path {
            Some(path) => Session::global(cx).update(cx, |session, cx| session.save_scene(path, cx)),
            None => save_scene_as(cx),
        }
    });
    cx.on_action(|_: &SaveSceneAs, cx| save_scene_as(cx));
}

/// Cartella proposta nei dialoghi: quella della scena corrente o `scenes`
/// nella cartella di lavoro.
fn scenes_dir(cx: &App) -> PathBuf {
    Session::global(cx)
        .read(cx)
        .scene_path
        .as_ref()
        .and_then(|path| path.parent().map(PathBuf::from))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default().join("scenes"))
}

fn open_scene(cx: &mut App) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(tr("Open Scene")),
    });
    let session = Session::global(cx);
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = receiver.await
            && let Some(path) = paths.into_iter().next()
        {
            let _ = session.update(cx, |session, cx| session.load_scene(path, cx));
        }
    })
    .detach();
}

fn save_scene_as(cx: &mut App) {
    let dir = scenes_dir(cx);
    let _ = std::fs::create_dir_all(&dir);
    let receiver = cx.prompt_for_new_path(&dir, Some("scene.scn.ron"));
    let session = Session::global(cx);
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(path))) = receiver.await {
            let _ = session.update(cx, |session, cx| session.save_scene(path, cx));
        }
    })
    .detach();
}
