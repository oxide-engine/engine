//! Lato Bevy del collegamento con l'editor.
//!
//! Espone il Bevy Remote Protocol su HTTP locale, aggiunge i metodi `oxide.*`
//! e, quando il gioco è avviato dall'editor, aggancia la finestra di gioco
//! come finestra figlia di una finestra dell'editor. In quel caso attiva anche
//! gli strumenti dell'editor che vivono nel mondo di gioco (vedi [`editor`]).

use bevy::ecs::system::NonSendMarker;
use bevy::prelude::*;
use bevy::remote::builtin_methods::BRP_MUTATE_COMPONENTS_METHOD;
use bevy::remote::http::RemoteHttpPlugin;
use bevy::remote::{BrpError, BrpResult, RemotePlugin, error_codes};
use bevy::window::{PrimaryWindow, RawHandleWrapper};
use oxide_protocol::{
    DEFAULT_BRP_PORT, Hello, LaunchArgs, PROTOCOL_VERSION, ViewportAttach, ViewportBounds, methods,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub mod editor;
mod host_window;
mod keyboard;
mod mutate;

pub use editor::{AssetPart, EditorOnly, FramedWith};

type MethodRegistration = Box<dyn FnOnce(RemotePlugin) -> RemotePlugin + Send + Sync>;

/// The level open in the game, and a counter that grows at every level
/// change (scene opened by the editor, `level.open` at runtime). Level-scoped
/// Live patches restart when it changes.
#[derive(Resource, Default, Debug, Clone, PartialEq, Eq)]
pub struct CurrentLevel {
    /// Content path of the level, when known.
    pub path: Option<String>,
    pub generation: u64,
}

impl CurrentLevel {
    pub fn changed_to(&mut self, path: Option<String>) {
        self.path = path;
        self.generation += 1;
    }
}

pub struct OxideRemotePlugin {
    launch: LaunchArgs,
    /// Metodi `oxide.*` aggiunti da altri crate del runtime (per esempio le scene).
    extra_methods: std::sync::Mutex<Vec<MethodRegistration>>,
}

impl OxideRemotePlugin {
    pub fn new(launch: LaunchArgs) -> Self {
        Self {
            launch,
            extra_methods: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Aggiunge un metodo BRP eseguito sul mondo principale.
    pub fn with_method<M: 'static>(
        self,
        name: &'static str,
        handler: impl IntoSystem<In<Option<Value>>, BrpResult, M> + Send + Sync + 'static,
    ) -> Self {
        self.extra_methods
            .lock()
            .unwrap()
            .push(Box::new(move |plugin: RemotePlugin| plugin.with_method_main(name, handler)));
        self
    }
}

/// Presente solo quando il gioco gira dentro l'editor.
#[derive(Resource)]
struct EditorHost {
    /// La finestra dell'editor che deve ospitare il gioco.
    parent_hwnd: isize,
    /// La finestra a cui il gioco è agganciato davvero, se lo è.
    attached_to: Option<isize>,
    /// Ultimi bounds chiesti dall'editor; possono arrivare prima dell'aggancio.
    bounds: Option<ViewportBounds>,
    visible: bool,
    /// Altezza visibile dall'alto (il resto è coperto da qualcosa dell'editor).
    clip_height: Option<u32>,
    /// Menu e avvisi dell'editor sopra il gioco: i rettangoli da ritagliare.
    holes: Vec<[i32; 4]>,
    /// Lo stato già applicato alla finestra nativa, per non ripetere chiamate Win32.
    applied: Option<(ViewportBounds, bool, Option<u32>, Vec<[i32; 4]>)>,
}

impl Plugin for OxideRemotePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CurrentLevel>();
        let mut remote = RemotePlugin::default()
            .with_method_main(methods::HELLO, hello)
            // Al posto di quello di Bevy.
            .with_method_main(BRP_MUTATE_COMPONENTS_METHOD, mutate::mutate_components)
            .with_method_main(methods::VIEWPORT_SET_BOUNDS, set_viewport_bounds)
            .with_method_main(methods::VIEWPORT_ATTACH, attach_viewport);
        remote = editor::register_methods(remote);
        for register in self.extra_methods.lock().unwrap().drain(..) {
            remote = register(remote);
        }
        app.add_plugins(remote).add_plugins(
            RemoteHttpPlugin::default().with_port(self.launch.brp_port.unwrap_or(DEFAULT_BRP_PORT)),
        );

        if let Some(parent_hwnd) = self.launch.parent_hwnd {
            app.insert_resource(EditorHost {
                parent_hwnd,
                attached_to: None,
                bounds: None,
                // Nascosta finché l'editor non dice dove metterla.
                visible: false,
                clip_height: None,
                holes: Vec::new(),
                applied: None,
            })
            .add_systems(Update, (sync_host_window, keyboard::route))
            .add_plugins(editor::EditorToolsPlugin);
        }
    }
}

fn hello(In(_): In<Option<Value>>) -> BrpResult {
    Ok(serde_json::to_value(Hello {
        protocol_version: PROTOCOL_VERSION,
    })
    .expect("Hello è sempre serializzabile"))
}

/// Legge i parametri di un metodo BRP.
pub fn parse_params<T: DeserializeOwned>(params: Option<Value>) -> Result<T, BrpError> {
    let value = params.ok_or_else(|| invalid_params("missing parameters"))?;
    serde_json::from_value(value).map_err(|err| invalid_params(err.to_string()))
}

pub fn invalid_params(message: impl Into<String>) -> BrpError {
    BrpError {
        code: error_codes::INVALID_PARAMS,
        message: message.into(),
        data: None,
    }
}

pub fn internal_error(message: impl Into<String>) -> BrpError {
    BrpError {
        code: error_codes::INTERNAL_ERROR,
        message: message.into(),
        data: None,
    }
}

fn not_hosted() -> BrpError {
    internal_error("the game was not started by the editor")
}

fn set_viewport_bounds(In(params): In<Option<Value>>, host: Option<ResMut<EditorHost>>) -> BrpResult {
    let bounds: ViewportBounds = parse_params(params)?;
    let mut host = host.ok_or_else(not_hosted)?;
    host.bounds = Some(bounds);
    host.visible = true;
    Ok(Value::Null)
}

fn attach_viewport(In(params): In<Option<Value>>, host: Option<ResMut<EditorHost>>) -> BrpResult {
    let attach: ViewportAttach = parse_params(params)?;
    let mut host = host.ok_or_else(not_hosted)?;
    host.parent_hwnd = attach.parent_hwnd;
    host.bounds = Some(attach.bounds);
    host.visible = attach.visible;
    host.clip_height = attach.clip_height;
    host.holes = attach.holes;
    Ok(Value::Null)
}

/// Tiene la finestra nativa allineata a quanto chiesto dall'editor: genitore,
/// posizione, visibilità. `NonSendMarker` tiene il sistema sul thread che
/// possiede la finestra.
fn sync_host_window(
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

    let parent = host.parent_hwnd;
    // Si ri-aggancia solo quando l'editor chiede un genitore diverso. Se il
    // genitore cambia da fuori (l'editor salva il gioco prima di chiudere una
    // finestra flottante) non lo si riporta indietro.
    if host.attached_to != Some(parent) {
        let first_time = host.attached_to.is_none();
        match host_window::attach(hwnd, parent) {
            Ok(()) => {
                host.attached_to = Some(parent);
                host.applied = None;
                info!("game window attached to editor window {parent:#x}");
            }
            Err(err) if first_time => {
                // Senza editor non c'è nessuno a cui mostrarsi: meglio uscire che
                // restare un processo invisibile.
                error!("cannot attach the game window to the editor: {err}");
                std::process::exit(1);
            }
            Err(err) => {
                // La finestra flottante può essere già chiusa: l'editor in quel
                // caso sposta prima il gioco nella finestra principale. Si
                // adotta il genitore attuale e si aspetta il prossimo `attach`.
                warn!("re-attaching to {parent:#x} failed: {err}");
                let current = host_window::current_parent(hwnd);
                host.parent_hwnd = current.or(host.attached_to).unwrap_or(parent);
                host.attached_to = current.or(host.attached_to);
                return;
            }
        }
    }

    host_window::ensure_child_style(hwnd);
    // Finché l'editor non dice dove metterla, la finestra sta fuori vista con
    // la sua dimensione iniziale.
    let bounds = host.bounds.unwrap_or(ViewportBounds {
        x: 0,
        y: 0,
        width: window.physical_width(),
        height: window.physical_height(),
    });
    let shown = host.visible && host.bounds.is_some();
    let wanted = (bounds, shown, host.clip_height, host.holes.clone());
    if host.applied.as_ref() != Some(&wanted) {
        host_window::place(hwnd, bounds, shown);
        host_window::set_clip(hwnd, bounds.width, bounds.height, host.clip_height, &host.holes);
        host.applied = Some(wanted);
    }
    // Per Bevy la finestra è visibile solo se lo è il genitore. Bevy aggiorna il
    // mondo a ogni ridisegno quando ha finestre visibili, e una figlia di un
    // genitore nascosto (l'editor che si apre dietro la splash di avvio) non ne
    // riceve mai: il gioco si fermerebbe senza rispondere al BRP. Con tutte le
    // finestre invisibili bevy_winit aggiorna invece senza aspettare ridisegni.
    let parent_visible = host.attached_to.is_some_and(host_window::is_visible);
    if window.visible != parent_visible {
        window.visible = parent_visible;
    }
    if window.visible {
        host_window::ensure_shown(hwnd);
    }
}
