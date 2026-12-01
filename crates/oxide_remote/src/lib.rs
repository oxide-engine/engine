//! Lato Bevy del collegamento con l'editor.
//!
//! Espone il Bevy Remote Protocol su HTTP locale, aggiunge i metodi `oxide.*`
//! e, quando il gioco è avviato dall'editor, aggancia la finestra di gioco
//! come finestra figlia dentro quella dell'editor.

use bevy::ecs::system::NonSendMarker;
use bevy::prelude::*;
use bevy::remote::http::RemoteHttpPlugin;
use bevy::remote::{BrpError, BrpResult, RemotePlugin, error_codes};
use bevy::window::{PrimaryWindow, RawHandleWrapper};
use oxide_protocol::{DEFAULT_BRP_PORT, Hello, LaunchArgs, PROTOCOL_VERSION, ViewportBounds, methods};
use serde_json::Value;

mod host_window;

pub struct OxideRemotePlugin {
    pub launch: LaunchArgs,
}

/// Presente solo quando il gioco gira dentro l'editor.
#[derive(Resource)]
struct EditorHost {
    parent_hwnd: isize,
    attached: bool,
    /// Ultimi bounds chiesti dall'editor; possono arrivare prima dell'aggancio.
    bounds: Option<ViewportBounds>,
}

impl Plugin for OxideRemotePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(
            RemotePlugin::default()
                .with_method_main(methods::HELLO, hello)
                .with_method_main(methods::VIEWPORT_SET_BOUNDS, set_viewport_bounds),
        )
        .add_plugins(
            RemoteHttpPlugin::default().with_port(self.launch.brp_port.unwrap_or(DEFAULT_BRP_PORT)),
        );

        if let Some(parent_hwnd) = self.launch.parent_hwnd {
            app.insert_resource(EditorHost {
                parent_hwnd,
                attached: false,
                bounds: None,
            })
            .add_systems(Update, attach_to_editor);
        }
    }
}

fn hello(In(_): In<Option<Value>>) -> BrpResult {
    Ok(serde_json::to_value(Hello {
        protocol_version: PROTOCOL_VERSION,
    })
    .expect("Hello è sempre serializzabile"))
}

fn set_viewport_bounds(
    In(params): In<Option<Value>>,
    host: Option<ResMut<EditorHost>>,
    window: Query<&RawHandleWrapper, With<PrimaryWindow>>,
) -> BrpResult {
    let bounds: ViewportBounds = params
        .ok_or_else(|| invalid_params("mancano i parametri"))
        .and_then(|value| serde_json::from_value(value).map_err(|err| invalid_params(err.to_string())))?;

    let Some(mut host) = host else {
        return Err(BrpError {
            code: error_codes::INTERNAL_ERROR,
            message: "il gioco non è stato avviato dall'editor".to_owned(),
            data: None,
        });
    };
    host.bounds = Some(bounds);
    if host.attached
        && let Ok(handle) = window.single()
        && let Some(hwnd) = host_window::hwnd_of(handle)
    {
        host_window::set_bounds(hwnd, bounds);
    }
    Ok(Value::Null)
}

fn invalid_params(message: impl Into<String>) -> BrpError {
    BrpError {
        code: error_codes::INVALID_PARAMS,
        message: message.into(),
        data: None,
    }
}

/// Appena la finestra nativa esiste la rende figlia della finestra dell'editor,
/// poi ne mantiene lo stile. `NonSendMarker` tiene il sistema sul thread che
/// possiede la finestra.
fn attach_to_editor(
    mut host: ResMut<EditorHost>,
    mut window: Query<(&RawHandleWrapper, &mut Window), With<PrimaryWindow>>,
    _main_thread: NonSendMarker,
) {
    let Ok((handle, mut window)) = window.single_mut() else {
        return;
    };
    let Some(hwnd) = host_window::hwnd_of(handle) else {
        return;
    };
    if host.attached {
        host_window::ensure_child_style(hwnd);
        return;
    }
    match host_window::attach(hwnd, host.parent_hwnd) {
        Ok(()) => {
            if let Some(bounds) = host.bounds {
                host_window::set_bounds(hwnd, bounds);
            }
            window.visible = true;
            host.attached = true;
            info!("finestra di gioco agganciata all'editor");
        }
        Err(err) => {
            // Senza editor non c'è nessuno a cui mostrarsi: meglio uscire che
            // restare un processo invisibile.
            error!("impossibile agganciare la finestra all'editor: {err}");
            std::process::exit(1);
        }
    }
}
