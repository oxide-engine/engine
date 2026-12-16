//! The OxideEngine Link add-on for Blender: `blender.*` of the control API
//! and the "Install Blender Add-on…" command (`oxide_devloop::blender`).

use crate::control::Step;
use crate::i18n::{tr, trf};
use crate::toasts::Toast;
use crate::workspace::Workspace;
use anyhow::{Context as _, Result};
use gpui::{AnyWindowHandle, App, PromptButton, PromptLevel};
use oxide_devloop::blender::{self, Installation};
use oxide_protocol::editor_control::methods;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    match method {
        // `blender --version` may run: off the interface thread.
        methods::BLENDER_STATUS => Some(Ok(Step::Offload { work: Box::new(|| Ok(status())), after: None })),
        methods::BLENDER_INSTALL => Some((|| {
            let exe = params.get("blender").and_then(Value::as_str).map(PathBuf::from);
            let installation = blender::pick(exe.as_deref())?;
            engine_root()?;
            let label = installation.label();
            install(installation, cx);
            Ok(Step::Done(json!({ "started": true, "blender": label })))
        })()),
        _ => None,
    }
}

fn engine_root() -> Result<PathBuf> {
    let root = oxide_devloop::template::engine_root().context("the OxideEngine folder is unknown")?;
    blender::addon_dir(&root)?;
    Ok(root)
}

/// The installations and whether the add-on is in this engine copy.
fn status() -> Value {
    let installations = blender::find_installations();
    let root = oxide_devloop::template::engine_root();
    let available = root.as_deref().is_some_and(blender::addon_available);
    let version = root.as_deref().and_then(blender::addon_version);
    json!({ "installations": installations, "addon_available": available, "addon_version": version })
}

/// Installs the add-on in `installation` in the background; the result is a notice.
pub fn install(installation: Installation, cx: &mut App) {
    let label = installation.label();
    let toast = Toast::info(trf("Installing {name} in {blender}…", &[("name", &blender::ADDON_NAME), ("blender", &label)]))
        .progress(None)
        .show(cx);
    let work = cx.background_executor().spawn(async move {
        let root = engine_root()?;
        let zip = blender::addon_zip(&root, &blender::temp_zip())?;
        let report = blender::install(&installation, &zip);
        let _ = std::fs::remove_file(&zip);
        report
    });
    cx.spawn(async move |cx| {
        let result = work.await;
        cx.update(|cx| match result {
            Ok(_) => Toast::success(trf("{name} installed in {blender}", &[("name", &blender::ADDON_NAME), ("blender", &label)]))
                .text(tr("Restart Blender if it is open. You will find it in the Oxide tab of the 3D Viewport sidebar (N)."))
                .replace(toast, cx),
            Err(error) => Toast::error(trf("Cannot install {name} in {blender}", &[("name", &blender::ADDON_NAME), ("blender", &label)]))
                .text(format!("{error:#}"))
                .replace(toast, cx),
        });
    })
    .detach();
}

/// The editor command: with several Blender versions it asks which one.
pub fn install_command(cx: &mut App) {
    let found = cx.background_executor().spawn(async { (blender::find_installations(), engine_root().map(|_| ())) });
    cx.spawn(async move |cx| {
        let (installations, addon) = found.await;
        cx.update(|cx| {
            if let Err(error) = addon {
                Toast::error(tr("Cannot install the Blender add-on")).text(format!("{error:#}")).show(cx);
                return;
            }
            match installations.len() {
                0 => {
                    Toast::warning(tr("Blender is not installed on this computer"))
                        .text(tr("Install Blender from blender.org, then run this command again."))
                        .show(cx);
                }
                1 => install(installations.into_iter().next().expect("one installation"), cx),
                _ => ask(installations, cx),
            }
        });
    })
    .detach();
}

/// Which Blender, as a question with one button per version.
fn ask(installations: Vec<Installation>, cx: &mut App) {
    let main: Option<AnyWindowHandle> = Workspace::try_global(cx).and_then(|workspace| Some(workspace.read(cx).main_entry()?.handle.into()));
    let Some(main) = main else {
        return install(installations.into_iter().next().expect("several installations"), cx);
    };
    // Two installations of the same version are told apart by their folder.
    let labels: Vec<String> = installations
        .iter()
        .map(|installation| {
            let twins = installations.iter().filter(|other| other.label() == installation.label()).count();
            match installation.exe.parent().and_then(Path::file_name) {
                Some(folder) if twins > 1 => format!("{} ({})", installation.label(), folder.to_string_lossy()),
                _ => installation.label(),
            }
        })
        .collect();
    let _ = main.update(cx, move |_, window, cx| {
        let mut buttons: Vec<PromptButton> = labels.iter().map(|label| PromptButton::new(label.clone())).collect();
        buttons.push(PromptButton::cancel(tr("Cancel")));
        let answer = window.prompt(
            PromptLevel::Info,
            &trf("Install {name} in which Blender?", &[("name", &blender::ADDON_NAME)]),
            Some(&tr("Several versions of Blender are installed on this computer.")),
            &buttons,
            cx,
        );
        cx.spawn(async move |cx| {
            if let Ok(choice) = answer.await
                && let Some(installation) = installations.into_iter().nth(choice)
            {
                cx.update(|cx| install(installation, cx));
            }
        })
        .detach();
    });
}
