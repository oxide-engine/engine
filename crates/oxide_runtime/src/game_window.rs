//! The window of a game started on its own: Alt+Enter goes to full screen and back, as in
//! any game on Windows, and the `window` command and the `oxide.window` method do the same
//! from the console and from `oxide game`.
//!
//! Full screen is borderless on the monitor the window is on. In a game with the UI the
//! choice is the player's (`GameSettings.video`), so the settings screen shows it and the
//! next start keeps it. Inside the editor the window is the viewport: nothing here acts.

use bevy::input::InputSystems;
use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::window::{MonitorSelection, PrimaryWindow, WindowMode};
use oxide_cvar::CommandAppExt;
use oxide_protocol::window::{WindowChange, WindowModeName, WindowState, methods};
use oxide_remote::{OxideRemotePlugin, invalid_params, parse_params};
use serde_json::Value;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin.with_method(methods::WINDOW, window_method)
}

pub(crate) struct GameWindowPlugin {
    pub hosted: bool,
}

impl Plugin for GameWindowPlugin {
    fn build(&self, app: &mut App) {
        app.add_console_command(
            "window",
            "[fullscreen | windowed | toggle | 1920x1080]",
            "The window of the game: full screen, back to a window, or a size. Only for a game started on its own.",
            window_command,
        );
        if !self.hosted {
            let system = alt_enter.after(InputSystems);
            #[cfg(feature = "gameplay")]
            let system = system.before(oxide_gameplay::input::InputActionSystems);
            app.add_systems(PreUpdate, system);
        }
    }
}

/// Alt+Enter. The Enter goes no further: the game would take it for a choice in a menu.
fn alt_enter(mut keys: ResMut<ButtonInput<KeyCode>>, mut commands: Commands) {
    // AltGr arrives as Ctrl + right Alt.
    if !keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]) || keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]) {
        return;
    }
    if keys.any_just_pressed([KeyCode::Enter, KeyCode::NumpadEnter]) {
        keys.reset(KeyCode::Enter);
        keys.reset(KeyCode::NumpadEnter);
        commands.queue(|world: &mut World| {
            if let Err(err) = change(world, &WindowChange { mode: Some(WindowModeName::Toggle), ..default() }) {
                warn!("window: {err}");
            }
        });
    }
}

/// Applies a change to the main window and says how it is going to be.
pub(crate) fn change(world: &mut World, change: &WindowChange) -> Result<WindowState, String> {
    let now = state(world)?;
    if *change == WindowChange::default() {
        return Ok(now);
    }
    if world.contains_resource::<oxide_remote::editor::EditorState>() {
        return Err("This game runs inside the editor, where its window is the viewport. Start it on its own to change the window".into());
    }
    let size = match (change.width, change.height) {
        (Some(width), Some(height)) if width >= 64 && height >= 64 => Some((width, height)),
        (None, None) => None,
        _ => return Err("Give both the width and the height, 64 pixels or more".into()),
    };
    let fullscreen = match change.mode {
        Some(WindowModeName::Fullscreen) => true,
        Some(WindowModeName::Windowed) => false,
        Some(WindowModeName::Toggle) => !now.fullscreen,
        // A size is one of a window.
        None => size.is_none() && now.fullscreen,
    };
    #[cfg(feature = "ui")]
    if let Some(mut settings) = world.get_resource_mut::<oxide_ui::GameSettings>() {
        if settings.video.fullscreen != fullscreen {
            settings.video.fullscreen = fullscreen;
        }
        if let Some((width, height)) = size {
            settings.video.resolution = format!("{width}x{height}");
        }
        world.write_message(oxide_ui::settings::SaveSettingsRequest);
        return Ok(goes_to(now, fullscreen, size));
    }
    let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
    let mut window = windows.single_mut(world).map_err(|_| no_window())?;
    window.mode = if fullscreen { WindowMode::BorderlessFullscreen(MonitorSelection::Current) } else { WindowMode::Windowed };
    if let Some((width, height)) = size.filter(|_| !fullscreen) {
        window.resolution.set_physical_resolution(width, height);
    }
    Ok(goes_to(now, fullscreen, size))
}

/// The state asked for: the window itself follows in the next frames, and then the size
/// is the one of the monitor, or the one the window had before.
fn goes_to(now: WindowState, fullscreen: bool, size: Option<(u32, u32)>) -> WindowState {
    let (width, height) = size.filter(|_| !fullscreen).unwrap_or((now.width, now.height));
    WindowState { fullscreen, width, height, ..now }
}

fn state(world: &mut World) -> Result<WindowState, String> {
    let mut windows = world.query_filtered::<&Window, With<PrimaryWindow>>();
    let window = windows.single(world).map_err(|_| no_window())?;
    Ok(WindowState {
        fullscreen: window.mode != WindowMode::Windowed,
        width: window.resolution.physical_width(),
        height: window.resolution.physical_height(),
        focused: window.focused,
    })
}

fn no_window() -> String {
    "The game has no window".into()
}

fn window_command(world: &mut World, args: &[String]) -> Result<String, String> {
    let wanted = match args.first().map(|arg| arg.to_ascii_lowercase()).as_deref() {
        None => WindowChange::default(),
        Some("fullscreen" | "full") => WindowChange { mode: Some(WindowModeName::Fullscreen), ..default() },
        Some("windowed" | "window") => WindowChange { mode: Some(WindowModeName::Windowed), ..default() },
        Some("toggle") => WindowChange { mode: Some(WindowModeName::Toggle), ..default() },
        Some(size) => {
            let parse = |text: &str| text.trim().parse::<u32>().ok();
            let (width, height) = size
                .split_once('x')
                .and_then(|(w, h)| Some((parse(w)?, parse(h)?)))
                .ok_or_else(|| format!("{size} is not a window: use fullscreen, windowed, toggle or a size such as 1920x1080"))?;
            WindowChange { width: Some(width), height: Some(height), ..default() }
        }
    };
    let state = change(world, &wanted)?;
    Ok(if state.fullscreen { "Full screen".to_owned() } else { format!("Window, {} x {}", state.width, state.height) })
}

fn window_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let wanted: WindowChange = match params {
        None => WindowChange::default(),
        params => parse_params(params)?,
    };
    let state = change(world, &wanted).map_err(invalid_params)?;
    serde_json::to_value(state).map_err(|err| oxide_remote::internal_error(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(oxide_cvar::CvarPlugin).init_resource::<ButtonInput<KeyCode>>().add_plugins(GameWindowPlugin { hosted: false });
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        app
    }

    fn mode(app: &mut App) -> WindowMode {
        app.world_mut().query::<&Window>().single(app.world()).unwrap().mode
    }

    fn press(app: &mut App, keys: &[KeyCode]) {
        let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        input.reset_all();
        for key in keys {
            input.press(*key);
        }
        app.update();
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(alt_enter).initialize(&mut World::new());
    }

    #[test]
    fn alt_enter_goes_to_full_screen_and_back_and_eats_the_enter() {
        let mut app = app();
        press(&mut app, &[KeyCode::AltLeft, KeyCode::Enter]);
        assert_eq!(mode(&mut app), WindowMode::BorderlessFullscreen(MonitorSelection::Current));
        assert!(!app.world().resource::<ButtonInput<KeyCode>>().just_pressed(KeyCode::Enter), "a menu would take it for a choice");
        press(&mut app, &[KeyCode::Enter]);
        assert_ne!(mode(&mut app), WindowMode::Windowed, "Enter alone does nothing");
        assert!(app.world().resource::<ButtonInput<KeyCode>>().just_pressed(KeyCode::Enter));
        press(&mut app, &[KeyCode::AltRight, KeyCode::ControlLeft, KeyCode::Enter]);
        assert_ne!(mode(&mut app), WindowMode::Windowed, "AltGr is not Alt");
        press(&mut app, &[KeyCode::AltRight, KeyCode::NumpadEnter]);
        assert_eq!(mode(&mut app), WindowMode::Windowed);
    }

    #[test]
    fn the_command_changes_mode_and_size() {
        let mut app = app();
        let world = app.world_mut();
        assert_eq!(window_command(world, &["fullscreen".into()]).unwrap(), "Full screen");
        assert_eq!(window_command(world, &["1600x900".into()]).unwrap(), "Window, 1600 x 900");
        assert_eq!(state(world).unwrap(), WindowState { fullscreen: false, width: 1600, height: 900, focused: true });
        assert!(window_command(world, &["banana".into()]).unwrap_err().contains("banana"));
        assert!(change(world, &WindowChange { width: Some(800), ..default() }).unwrap_err().contains("height"));
        assert_eq!(window_command(world, &["toggle".into()]).unwrap(), "Full screen");
    }

    #[cfg(feature = "ui")]
    #[test]
    fn with_the_ui_the_choice_is_the_players() {
        let mut app = app();
        app.init_resource::<oxide_ui::GameSettings>().add_message::<oxide_ui::settings::SaveSettingsRequest>();
        press(&mut app, &[KeyCode::AltLeft, KeyCode::Enter]);
        assert!(app.world().resource::<oxide_ui::GameSettings>().video.fullscreen);
        assert_eq!(app.world().resource::<Messages<oxide_ui::settings::SaveSettingsRequest>>().len(), 1);
    }

    #[test]
    fn inside_the_editor_the_window_is_the_viewport() {
        let mut app = app();
        app.init_resource::<oxide_remote::editor::EditorState>();
        assert!(window_command(app.world_mut(), &["toggle".into()]).unwrap_err().contains("editor"));
        assert!(window_command(app.world_mut(), &[]).is_ok(), "asking is always possible");
    }
}
