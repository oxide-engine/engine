//! `oxide game …`: drives a game that runs on its own, packaged or not, without the editor
//! (inside the editor there is `oxide editor`). The output is always JSON, except for the
//! help and for what a console line prints.
//!
//! ```text
//! oxide game launch <game.exe> [--port <n>] [--timeout <s>] [<arguments of the game> …]
//! oxide game status
//! oxide game window [mode=fullscreen|windowed|toggle | width=1920 height=1080]
//! oxide game settings [video.fullscreen=true audio.music=0.5 …] [save=true]
//! oxide game run <console line>                       # a variable or a command
//! oxide game <method> [<json> | key=value …]          # any method of the game
//! ```
//!
//! A Shipping game listens only when it is started with `--oxide-brp-port <n>`, which
//! `launch` does. Without `--port`, `OXIDE_GAME_PORT` is used, then the default port.

use anyhow::{Context, Result, bail};
use oxide_devloop::brp::BrpClient;
use oxide_protocol::{DEFAULT_BRP_PORT, cvar, methods, ui, window};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const ENV_PORT: &str = "OXIDE_GAME_PORT";
/// How long one call waits for the game's answer: a level that loads takes its time.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

pub fn run(args: Vec<String>) -> Result<()> {
    let options = Options::parse(args)?;
    let Some((command, rest)) = options.rest.split_first() else { return help() };
    if command == "help" || options.rest.iter().any(|arg| arg == "--help" || arg == "-h") {
        return help();
    }
    let port = options.port.unwrap_or(DEFAULT_BRP_PORT);
    let call = |method: &str, params: Value| {
        BrpClient::new(port, CALL_TIMEOUT).call(method, Some(params)).with_context(|| {
            format!("no answer from a game on port {port}: start it with `oxide game launch <game.exe> --port {port}`, or with `--oxide-brp-port {port}`")
        })
    };
    let result = match command.as_str() {
        "launch" => launch(rest, options.port, options.timeout)?,
        "status" => status(port)?,
        "window" => call(window::methods::WINDOW, crate::editor::params(rest)?)?,
        "settings" => call(ui::methods::UI_SETTINGS, settings(rest)?)?,
        "run" => {
            let reply = call(cvar::methods::RUN, json!({ "line": rest.join(" ") }))?;
            println!("{}", reply["text"].as_str().unwrap_or_default());
            return Ok(());
        }
        method => call(method, crate::editor::params(rest)?)?,
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

fn help() -> Result<()> {
    println!("{}", include_str!("usage.txt"));
    Ok(())
}

struct Options {
    port: Option<u16>,
    timeout: Duration,
    rest: Vec<String>,
}

impl Options {
    fn parse(args: Vec<String>) -> Result<Self> {
        let env = std::env::var(ENV_PORT).ok().and_then(|value| value.parse().ok());
        let mut out = Self { port: env, timeout: Duration::from_secs(120), rest: Vec::new() };
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--port" => out.port = Some(args.next().context("--port needs a number")?.parse()?),
                "--timeout" => out.timeout = Duration::from_secs_f64(args.next().context("--timeout needs a number of seconds")?.parse()?),
                _ => out.rest.push(arg),
            }
        }
        Ok(out)
    }
}

/// Starts a game that listens, and waits until it answers.
fn launch(args: &[String], port: Option<u16>, timeout: Duration) -> Result<Value> {
    let (exe, args) = args.split_first().context("which game? oxide game launch <game.exe>")?;
    let exe = std::path::absolute(PathBuf::from(exe))?;
    if !exe.is_file() {
        bail!("no game in {}", exe.display());
    }
    let port = match port {
        Some(port) => port,
        None => std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port(),
    };
    // Nobody else may be there: its answers would pass for those of the new game.
    if status(port).is_ok() {
        bail!("a game already answers on port {port}: choose another one with --port");
    }
    let mut command = Command::new(&exe);
    command.args(args).args(["--oxide-brp-port", &port.to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    oxide_devloop::process::keep_own_streams();
    let mut child = command.spawn().with_context(|| format!("cannot start {}", exe.display()))?;
    let started = Instant::now();
    loop {
        if let Ok(status) = status(port) {
            return Ok(json!({ "pid": child.id(), "port": port, "status": status }));
        }
        if let Some(code) = child.try_wait()? {
            bail!("{} closed right away ({code})", exe.display());
        }
        if started.elapsed() > timeout {
            bail!("the game did not answer on port {port} within {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Whether the game answers, and its window.
fn status(port: u16) -> Result<Value> {
    let client = BrpClient::new(port, Duration::from_secs(5));
    let hello = client.call(methods::HELLO, None).with_context(|| format!("no game answers on port {port}"))?;
    let window = client.call(window::methods::WINDOW, None).unwrap_or(Value::Null);
    let same = hello["protocol_version"] == json!(oxide_protocol::PROTOCOL_VERSION);
    Ok(json!({ "port": port, "window": window, "same_engine_version": same }))
}

/// `video.fullscreen=true save=true` → `{ "set": { "video": { "fullscreen": true } }, "save": true }`.
/// A JSON object is the settings to change.
fn settings(args: &[String]) -> Result<Value> {
    let Value::Object(flat) = crate::editor::params(args)? else { bail!("the settings are a JSON object") };
    let (mut set, mut save) = (Map::new(), false);
    for (path, value) in flat {
        if path == "save" {
            save = value.as_bool().context("save is true or false")?;
            continue;
        }
        let mut keys = path.split('.').rev();
        let last = keys.next().unwrap_or_default().to_owned();
        let nested = keys.fold((last, value), |(key, value), outer| (outer.to_owned(), json!({ key: value })));
        merge(&mut set, nested.0, nested.1);
    }
    Ok(if set.is_empty() { json!({ "save": save }) } else { json!({ "set": set, "save": save }) })
}

fn merge(into: &mut Map<String, Value>, key: String, value: Value) {
    match (into.get_mut(&key), value) {
        (Some(Value::Object(old)), Value::Object(new)) => new.into_iter().for_each(|(key, value)| merge(old, key, value)),
        (_, value) => {
            into.insert(key, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn settings_are_named_by_their_path() {
        let args = strings(&["video.fullscreen=true", "video.quality=Low", "audio.music=0.5", "save=true"]);
        assert_eq!(settings(&args).unwrap(), json!({ "set": { "video": { "fullscreen": true, "quality": "Low" }, "audio": { "music": 0.5 } }, "save": true }));
        assert_eq!(settings(&strings(&[r#"{"video": {"vsync": false}}"#])).unwrap(), json!({ "set": { "video": { "vsync": false } }, "save": false }));
        assert_eq!(settings(&[]).unwrap(), json!({ "save": false }), "nothing to change: only asks");
    }

    #[test]
    fn a_game_that_is_not_there_is_an_error_that_says_what_to_do() {
        let free = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        let error = format!("{:#}", run(strings(&["window", "--port", &free.to_string()])).unwrap_err());
        assert!(error.contains("--oxide-brp-port"), "{error}");
        assert!(run(strings(&["launch", "Z:/no/game.exe"])).unwrap_err().to_string().contains("no game in"));
    }
}
