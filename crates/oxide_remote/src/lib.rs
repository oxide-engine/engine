//! Bevy side of the link with the editor.
//!
//! Exposes the Bevy Remote Protocol over local HTTP, adds the `oxide.*` methods
//! and, when the game is started by the editor, attaches the game window
//! as a child window of an editor window. In that case it also turns on
//! the editor tools that live in the game world (see [`editor`]).

use bevy::ecs::system::NonSendMarker;
use bevy::prelude::*;
use bevy::remote::builtin_methods::{
    BRP_DESPAWN_COMPONENTS_METHOD, BRP_GET_COMPONENTS_METHOD, BRP_INSERT_COMPONENTS_METHOD, BRP_LIST_COMPONENTS_METHOD, BRP_MUTATE_COMPONENTS_METHOD,
    BRP_REMOVE_COMPONENTS_METHOD, BRP_REPARENT_ENTITIES_METHOD, process_remote_despawn_entity_request, process_remote_get_components_request,
    process_remote_insert_components_request, process_remote_list_components_request, process_remote_remove_components_request,
    process_remote_reparent_entities_request,
};
#[cfg(not(target_arch = "wasm32"))]
use bevy::remote::http::RemoteHttpPlugin;
use bevy::remote::{BrpError, BrpResult, RemotePlugin, error_codes};
use bevy::window::{PrimaryWindow, RawHandleWrapper};
use oxide_protocol::{
    DEFAULT_BRP_PORT, Hello, LaunchArgs, PROTOCOL_VERSION, ViewportAttach, ViewportBounds, methods,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub mod editor;
#[cfg_attr(not(windows), path = "host_window_none.rs")]
pub mod host_window;
mod keyboard;
mod mutate;

pub use editor::{AssetPart, Away, EditorOnly, FramedAs, FramedWith};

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

/// Loads objects of a large world that are [`Away`]: whoever reads or changes an object does
/// not have to know that it may not be there.
#[derive(Resource, Clone, Copy)]
pub struct Bring(pub fn(&mut World, &[Entity]));

/// These objects are there from here on, for who is about to use them.
pub(crate) fn bring(world: &mut World, entities: impl IntoIterator<Item = Entity>) {
    let Some(Bring(bring)) = world.get_resource::<Bring>().copied() else { return };
    let away: Vec<Entity> = entities.into_iter().filter(|entity| world.get::<Away>(*entity).is_some()).collect();
    if !away.is_empty() {
        bring(world, &away);
    }
}

/// These name objects without needing what is in them.
const ONLY_NAMES: [&str; 3] = [oxide_protocol::mosaic::methods::WHY, oxide_protocol::mosaic::methods::STATE, oxide_protocol::mosaic::methods::OBJECTS];

/// What a request names is there when it is answered.
pub(crate) fn before(In(params): In<Option<Value>>, world: &mut World) -> Option<Value> {
    fn numbers(value: &Value, found: &mut Vec<u64>) {
        match value {
            Value::Number(number) => found.extend(number.as_u64()),
            Value::Array(items) => items.iter().for_each(|item| numbers(item, found)),
            Value::Object(fields) => fields.values().for_each(|field| numbers(field, found)),
            _ => {}
        }
    }
    if let Some(params) = &params
        && world.contains_resource::<Bring>()
    {
        let mut named = Vec::new();
        numbers(params, &mut named);
        bring(world, named.into_iter().filter_map(Entity::try_from_bits));
    }
    params
}

pub struct OxideRemotePlugin {
    launch: LaunchArgs,
    /// Whether the game listens on the default port when it was given none.
    open: bool,
    /// `oxide.*` methods added by other crates of the runtime (for example scenes).
    extra_methods: std::sync::Mutex<Vec<MethodRegistration>>,
}

impl OxideRemotePlugin {
    pub fn new(launch: LaunchArgs) -> Self {
        Self {
            launch,
            open: true,
            extra_methods: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// For a game that goes to the players: it can be driven only when it is started with
    /// `--oxide-brp-port`. Whoever reaches the port may read and change anything in the game.
    pub fn closed_by_default(mut self, closed: bool) -> Self {
        self.open = !closed;
        self
    }

    /// The port to listen on, if any.
    fn port(&self) -> Option<u16> {
        self.launch.brp_port.or(self.open.then_some(DEFAULT_BRP_PORT))
    }

    /// Adds a BRP method run on the main world.
    pub fn with_method<M: 'static>(
        self,
        name: &'static str,
        handler: impl IntoSystem<In<Option<Value>>, BrpResult, M> + Send + Sync + 'static,
    ) -> Self {
        self.extra_methods
            .lock()
            .unwrap()
            .push(Box::new(move |plugin: RemotePlugin| {
                if ONLY_NAMES.contains(&name) { plugin.with_method_main(name, handler) } else { plugin.with_method_main(name, before.pipe(handler)) }
            }));
        self
    }
}

/// Present only when the game runs inside the editor.
#[derive(Resource)]
struct EditorHost {
    /// The editor window that must host the game.
    parent_hwnd: isize,
    /// The window the game is really attached to, if it is.
    attached_to: Option<isize>,
    /// Latest bounds requested by the editor; they can arrive before the attach.
    bounds: Option<ViewportBounds>,
    visible: bool,
    /// Visible height from the top (the rest is covered by something of the editor).
    clip_height: Option<u32>,
    /// Editor menus and notices over the game: the rectangles to clip.
    holes: Vec<[i32; 4]>,
    /// The state already applied to the native window, so as not to repeat Win32 calls.
    applied: Option<(ViewportBounds, bool, Option<u32>, Vec<[i32; 4]>)>,
}

impl Plugin for OxideRemotePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CurrentLevel>();
        let mut remote = RemotePlugin::default()
            .with_method_main(methods::HELLO, hello)
            // In place of Bevy's.
            .with_method_main(BRP_MUTATE_COMPONENTS_METHOD, before.pipe(mutate::mutate_components))
            .with_method_main(BRP_GET_COMPONENTS_METHOD, before.pipe(process_remote_get_components_request))
            .with_method_main(BRP_LIST_COMPONENTS_METHOD, before.pipe(process_remote_list_components_request))
            .with_method_main(BRP_INSERT_COMPONENTS_METHOD, before.pipe(process_remote_insert_components_request))
            .with_method_main(BRP_REMOVE_COMPONENTS_METHOD, before.pipe(process_remote_remove_components_request))
            .with_method_main(BRP_DESPAWN_COMPONENTS_METHOD, before.pipe(process_remote_despawn_entity_request))
            .with_method_main(BRP_REPARENT_ENTITIES_METHOD, before.pipe(process_remote_reparent_entities_request))
            .with_method_main(methods::VIEWPORT_SET_BOUNDS, set_viewport_bounds)
            .with_method_main(methods::VIEWPORT_ATTACH, attach_viewport);
        remote = editor::register_methods(remote);
        for register in self.extra_methods.lock().unwrap().drain(..) {
            remote = register(remote);
        }
        app.add_plugins(remote);
        // Nobody can listen in a browser: there the methods are for the page itself.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(port) = self.port() {
            app.add_plugins(RemoteHttpPlugin::default().with_port(port));
        }

        if let Some(parent_hwnd) = self.launch.parent_hwnd {
            app.insert_resource(EditorHost {
                parent_hwnd,
                attached_to: None,
                bounds: None,
                // Hidden until the editor says where to put it.
                visible: false,
                clip_height: None,
                holes: Vec::new(),
                applied: None,
            })
            .add_systems(Update, (sync_host_window, keyboard::route))
            .add_plugins(editor::EditorToolsPlugin);
        } else if self.port().is_some() && !matches!(self.launch.into_match, Some(oxide_protocol::net::MatchLaunch::Serve { .. })) {
            // The game of another player of Play: an agent plays it too.
            app.add_plugins(editor::tool_input_plugin);
        }
    }
}

/// There when the graphics card cannot draw virtual geometry: the runtime, which knows the
/// renderer, puts it here and the editor says it.
#[derive(Resource)]
pub struct WithoutVirtualGeometry;

fn hello(In(_): In<Option<Value>>, normal_meshes: Option<Res<WithoutVirtualGeometry>>) -> BrpResult {
    Ok(serde_json::to_value(Hello {
        protocol_version: PROTOCOL_VERSION,
        without_virtual_geometry: normal_meshes.is_some(),
    })
    .expect("Hello always serializes"))
}

/// Reads the parameters of a BRP method.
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

fn attach_viewport(In(params): In<Option<Value>>, host: Option<ResMut<EditorHost>>, drop: Option<ResMut<editor::picking::DropPoint>>) -> BrpResult {
    let attach: ViewportAttach = parse_params(params)?;
    if let Some(mut drop) = drop {
        drop.set_if_neq(editor::picking::DropPoint(attach.drop_point.map(|[x, y]| Vec2::new(x as f32, y as f32))));
    }
    let mut host = host.ok_or_else(not_hosted)?;
    host.parent_hwnd = attach.parent_hwnd;
    host.bounds = Some(attach.bounds);
    host.visible = attach.visible;
    host.clip_height = attach.clip_height;
    host.holes = attach.holes;
    Ok(Value::Null)
}

/// Keeps the native window aligned with what the editor asks: parent,
/// position, visibility. `NonSendMarker` keeps the system on the thread that
/// owns the window.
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
    // It re-attaches only when the editor asks for a different parent. If the
    // parent changes from outside (the editor saves the game before closing a
    // floating window) it is not brought back.
    if host.attached_to != Some(parent) {
        let first_time = host.attached_to.is_none();
        match host_window::attach(hwnd, parent) {
            Ok(()) => {
                host.attached_to = Some(parent);
                host.applied = None;
                info!("game window attached to editor window {parent:#x}");
            }
            Err(err) if first_time => {
                // Without an editor there is nobody to show up to: better to exit than to
                // stay an invisible process.
                error!("cannot attach the game window to the editor: {err}");
                std::process::exit(1);
            }
            Err(err) => {
                // The floating window may already be closed: in that case the editor
                // first moves the game into the main window. The current parent is
                // adopted and the next `attach` is awaited.
                warn!("re-attaching to {parent:#x} failed: {err}");
                let current = host_window::current_parent(hwnd);
                host.parent_hwnd = current.or(host.attached_to).unwrap_or(parent);
                host.attached_to = current.or(host.attached_to);
                return;
            }
        }
    }

    host_window::ensure_child_style(hwnd);
    // Until the editor says where to put it, the window stays out of view with
    // its initial size.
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
    // For Bevy the window is visible only if the parent is. Bevy updates the
    // world at every redraw when it has visible windows, and a child of a
    // hidden parent (the editor opening behind the startup splash) never
    // receives one: the game would stop without answering BRP. With all the
    // windows invisible bevy_winit updates instead without waiting for redraws.
    let parent_visible = host.attached_to.is_some_and(host_window::is_visible);
    if window.visible != parent_visible {
        window.visible = parent_visible;
    }
    if window.visible {
        host_window::ensure_shown(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shipped_game_listens_only_when_asked() {
        let launch = |brp_port| LaunchArgs { brp_port, ..default() };
        assert_eq!(OxideRemotePlugin::new(launch(None)).port(), Some(DEFAULT_BRP_PORT));
        assert_eq!(OxideRemotePlugin::new(launch(None)).closed_by_default(true).port(), None);
        assert_eq!(OxideRemotePlugin::new(launch(Some(4242))).closed_by_default(true).port(), Some(4242));
    }
}
