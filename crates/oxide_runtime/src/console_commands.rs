//! The game's console commands (`docs/console-variables.md`, section
//! Commands): `stat`, `screenshot`, `cvars`, `quit`. `help` is given by the registry.
//!
//! From the editor they arrive with the BRP method `oxide.command.run`; the game
//! also runs them on its own, for whoever registers them with a console of their own.

use bevy::prelude::*;
use bevy::remote::{BrpResult, error_codes};
use oxide_cvar::{CommandAppExt, format_cvar_list, list_commands, list_cvars, run_console_line};
use oxide_protocol::cvar::methods;
use oxide_protocol::profiler::OverlayMode;
use oxide_remote::OxideRemotePlugin;
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin.with_method(methods::COMMANDS, list_method).with_method(methods::RUN, run_method)
}

/// Where screenshots go and whether the game runs in the editor.
#[derive(Resource, Clone, Debug)]
pub struct ConsoleSettings {
    pub screenshots: PathBuf,
    pub hosted: bool,
}

pub(crate) struct ConsoleCommandsPlugin {
    pub hosted: bool,
}

impl Plugin for ConsoleCommandsPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(ConsoleSettings { screenshots: screenshots_dir(), hosted: self.hosted })
            .add_console_command("stat", "fps | unit | gpu | none", "Shows frame statistics in the top right corner of the game.", stat)
            .add_console_command("screenshot", "[file]", "Saves a screenshot of the game in Saved/Screenshots.", screenshot)
            .add_console_command("cvars", "[prefix]", "Lists the console variables, optionally only those starting with a prefix.", cvars)
            .add_console_command("quit", "", "Closes the game. Only for a game started on its own, not inside the editor.", quit);
    }
}

/// `Saved/Screenshots` of the project; a packaged game uses its
/// user data folder.
fn screenshots_dir() -> PathBuf {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(root) = crate::cvars::project_root(&args) {
        return root.join("Saved").join("Screenshots");
    }
    crate::diagnostics::log_file_path()
        .and_then(|log| log.parent().and_then(|logs| logs.parent()).map(|dir| dir.join("Saved").join("Screenshots")))
        .unwrap_or_else(|| PathBuf::from("Saved").join("Screenshots"))
}

fn stat(world: &mut World, args: &[String]) -> Result<String, String> {
    let wanted = args.first().map(|arg| arg.to_ascii_lowercase());
    let mode = match wanted.as_deref() {
        Some("none" | "off") => OverlayMode::Off,
        Some(key) => OverlayMode::parse(key).filter(|mode| *mode != OverlayMode::Off).ok_or_else(|| format!("Unknown statistic: {key}. Use fps, unit, unitgraph, gpu or none"))?,
        None => return Err("Choose what to show: stat fps, stat unit, stat unitgraph, stat gpu or stat none".into()),
    };
    if crate::profiler::needs_profiler(mode) && !world.get_resource::<crate::profiler::Profiler>().is_some_and(|profiler| profiler.enabled()) {
        return Err("stat unit, stat unitgraph and stat gpu need the profiler: start the game with --oxide-profiler".into());
    }
    let mut overlay = world.get_resource_mut::<crate::profiler::Overlay>().ok_or("Statistics are not available in this game")?;
    overlay.mode = mode;
    Ok(match mode {
        OverlayMode::Off => "Statistics hidden".into(),
        mode => format!("Showing stat {}", mode.key()),
    })
}

fn screenshot(world: &mut World, args: &[String]) -> Result<String, String> {
    let dir = world.resource::<ConsoleSettings>().screenshots.clone();
    let name = match args.first() {
        Some(name) if !name.is_empty() => {
            let path = PathBuf::from(name);
            if path.extension().is_none() { path.with_extension("png") } else { path }
        }
        _ => PathBuf::from(default_screenshot_name()),
    };
    let path = if name.is_absolute() { name } else { dir.join(name) };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("Cannot create {}: {err}", parent.display()))?;
    }
    save_screenshot(world, path.clone())?;
    Ok(format!("Screenshot saved to {}", path.display()))
}

#[cfg(feature = "render")]
fn save_screenshot(world: &mut World, path: PathBuf) -> Result<(), String> {
    use bevy::render::view::screenshot::{Screenshot, save_to_disk};
    world.spawn(Screenshot::primary_window()).observe(save_to_disk(path));
    Ok(())
}

#[cfg(not(feature = "render"))]
fn save_screenshot(_: &mut World, _: PathBuf) -> Result<(), String> {
    Err("Screenshots need the renderer".into())
}

/// `screenshot-2026-12-07-084512.png`, in ora UTC.
fn default_screenshot_name() -> String {
    let secs = oxide_platform::time::SystemTime::now().duration_since(oxide_platform::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (year, month, day) = civil_from_days(days as i64);
    format!("screenshot-{year:04}-{month:02}-{day:02}-{:02}{:02}{:02}.png", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// Days since 1970-01-01 → date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn cvars(world: &mut World, args: &[String]) -> Result<String, String> {
    let prefix = args.first().cloned().unwrap_or_default();
    let list = list_cvars(world, &prefix);
    if list.is_empty() {
        return Err(format!("No console variables start with {prefix}"));
    }
    Ok(format_cvar_list(&list).trim_end().to_owned())
}

fn quit(world: &mut World, _: &[String]) -> Result<String, String> {
    if world.resource::<ConsoleSettings>().hosted {
        return Err("This game runs inside the editor: quit only closes a game started on its own. Stop Play or close the editor instead".into());
    }
    world.write_message(AppExit::Success);
    Ok("Closing the game".into())
}

fn list_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    Ok(json!({ "commands": list_commands(world) }))
}

fn run_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let line = params.as_ref().and_then(|p| p.get("line")).and_then(Value::as_str).ok_or_else(|| bevy::remote::BrpError {
        code: error_codes::INVALID_PARAMS,
        message: "missing \"line\"".into(),
        data: None,
    })?;
    match run_console_line(world, line) {
        Ok(text) => Ok(json!({ "text": text })),
        Err(err) => Err(bevy::remote::BrpError { code: error_codes::INTERNAL_ERROR, message: err.to_string(), data: None }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::IntoSystem;

    fn app(hosted: bool) -> App {
        let mut app = App::new();
        app.add_plugins(oxide_cvar::CvarPlugin).add_message::<AppExit>().insert_resource(crate::profiler::Overlay::default());
        app.add_plugins(ConsoleCommandsPlugin { hosted });
        app.world_mut().resource_mut::<ConsoleSettings>().screenshots = std::env::temp_dir().join("oxide-console-test");
        app
    }

    #[test]
    fn stat_switches_the_overlay() {
        let mut app = app(false);
        let world = app.world_mut();
        assert_eq!(run_console_line(world, "stat fps").unwrap(), "Showing stat fps");
        assert_eq!(world.resource::<crate::profiler::Overlay>().mode, OverlayMode::Fps);
        // Without the profiler on, stat unit says so.
        assert!(run_console_line(world, "stat unit").unwrap_err().to_string().contains("--oxide-profiler"));
        assert_eq!(run_console_line(world, "stat none").unwrap(), "Statistics hidden");
        assert_eq!(world.resource::<crate::profiler::Overlay>().mode, OverlayMode::Off);
        assert!(run_console_line(world, "stat banana").unwrap_err().to_string().contains("Unknown statistic: banana"));
    }

    #[test]
    fn quit_refuses_inside_the_editor() {
        let mut hosted = app(true);
        assert!(run_console_line(hosted.world_mut(), "quit").unwrap_err().to_string().contains("started on its own"));
        let mut alone = app(false);
        assert_eq!(run_console_line(alone.world_mut(), "quit").unwrap(), "Closing the game");
    }

    #[test]
    fn help_lists_the_game_commands() {
        let mut app = app(false);
        let help = run_console_line(app.world_mut(), "help").unwrap();
        for name in ["stat", "screenshot", "cvars", "quit"] {
            assert!(help.contains(name), "{name} in {help}");
        }
        assert!(run_console_line(app.world_mut(), "cvars zz.").unwrap_err().to_string().contains("No console variables"));
    }

    #[test]
    fn screenshot_names_are_dated() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_429), (2025, 12, 7));
        let name = default_screenshot_name();
        assert!(name.starts_with("screenshot-") && name.ends_with(".png"), "{name}");
    }

    #[test]
    fn methods_initialize_without_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(list_method).initialize(&mut world);
        IntoSystem::into_system(run_method).initialize(&mut world);
    }
}
