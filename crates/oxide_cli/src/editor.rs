//! `oxide editor …`: drives an open editor through its control server
//! (see `oxide_protocol::editor_control`). Meant for people and AI agents
//! alike: the output is always JSON.
//!
//! ```text
//! oxide editor launch [--editor <exe>] [--project <folder>] [--game <exe>] [--port <n>] [--timeout <s>] [--nosplash]
//! oxide editor wait   [--timeout <s>]                 # until the game runs the latest build
//! oxide editor <method> [<json> | key=value …] [--port <n>]
//! oxide editor help                                   # list of the methods
//! ```
//!
//! Without `--port`, `OXIDE_EDITOR_CONTROL_PORT` is used, then the discovery file
//! (the last editor started on the machine). With several editors open, for
//! example several agents in parallel, each one fixes its own port with the variable.
//!
//! With `key=value` the value is read as JSON when it is valid, otherwise
//! as a string: `oxide editor entity.select name=Cube`,
//! `oxide editor entity.set_field entity=42 component=… path=.translation.x value=2.5`.

use anyhow::{Context, Result, bail};
use oxide_protocol::editor_control::{CONTROL_VERSION, Discovery, ENV_CONTROL_PORT, discovery_path, methods};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn run(args: Vec<String>) -> Result<()> {
    let mut port: Option<u16> = None;
    let mut timeout = Duration::from_secs(120);
    let mut editor: Option<PathBuf> = None;
    let mut game: Option<PathBuf> = None;
    let mut project: Option<PathBuf> = None;
    let mut no_splash = false;
    let mut rest = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // Only for `launch`: the editor starts without the startup splash.
            "--nosplash" | "--no-splash" => no_splash = true,
            "--port" => port = Some(args.next().context("--port needs a number")?.parse()?),
            "--timeout" => timeout = Duration::from_secs_f64(args.next().context("--timeout needs a number of seconds")?.parse()?),
            "--editor" => editor = Some(args.next().context("--editor needs a path")?.into()),
            "--game" => game = Some(args.next().context("--game needs a path")?.into()),
            "--project" => project = Some(args.next().context("--project needs a folder")?.into()),
            _ => rest.push(arg),
        }
    }
    // `--help` anywhere prints the usage and runs nothing: `launch --help`
    // must not start an editor.
    if rest.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{}", include_str!("usage.txt"));
        return Ok(());
    }
    let Some(command) = rest.first().cloned() else {
        bail!("missing method: try `oxide editor help`");
    };
    let result = match command.as_str() {
        "launch" => launch(editor, project, game, port, timeout, no_splash)?,
        "wait" => wait_connected(port, timeout)?,
        "help" => call(port, methods::HELP, json!({}))?,
        method => call(port, method, params(&rest[1..])?)?,
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

pub(crate) fn params(args: &[String]) -> Result<Value> {
    match args {
        [] => Ok(json!({})),
        [single] if single.trim_start().starts_with('{') => {
            serde_json::from_str(single).context("the parameters are not a valid JSON object")
        }
        pairs => {
            let mut map = Map::new();
            for pair in pairs {
                let (key, value) = pair.split_once('=').with_context(|| format!("expected key=value, found {pair:?}"))?;
                let value = serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_owned()));
                map.insert(key.to_owned(), value);
            }
            Ok(Value::Object(map))
        }
    }
}

fn discovered_port() -> Result<u16> {
    if let Some(port) = std::env::var(ENV_CONTROL_PORT).ok().and_then(|value| value.parse().ok()) {
        return Ok(port);
    }
    let path = discovery_path().context("LOCALAPPDATA is not set")?;
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("no editor is open ({} does not exist): start one with `oxide editor launch`", path.display()))?;
    let discovery: Discovery = serde_json::from_str(&text)?;
    if discovery.control_version != CONTROL_VERSION {
        bail!(
            "the editor speaks control version {}, this CLI speaks {CONTROL_VERSION}",
            discovery.control_version
        );
    }
    Ok(discovery.port)
}

/// How long one call waits for the editor's answer.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

pub fn call(port: Option<u16>, method: &str, params: Value) -> Result<Value> {
    call_within(port, method, params, CALL_TIMEOUT)
}

/// [`call`] that gives up after `timeout`.
fn call_within(port: Option<u16>, method: &str, params: Value, timeout: Duration) -> Result<Value> {
    let port = match port {
        Some(port) => port,
        None => discovered_port()?,
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .into();
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let mut response = agent
        .post(&format!("http://127.0.0.1:{port}"))
        .send_json(&request)
        .with_context(|| format!("the editor does not answer on port {port}"))?;
    let reply: Value = response.body_mut().read_json()?;
    if let Some(error) = reply.get("error") {
        bail!("{method}: {}", error.get("message").and_then(Value::as_str).unwrap_or("unknown error"));
    }
    Ok(reply.get("result").cloned().unwrap_or(Value::Null))
}

/// Starts the editor on a known port and waits for it to answer. With
/// `--project` the editor opens the project (no Project Browser), builds
/// it and launches its game; without `--project` or `--game` it shows the
/// Project Browser.
fn launch(
    editor: Option<PathBuf>,
    project: Option<PathBuf>,
    game: Option<PathBuf>,
    port: Option<u16>,
    timeout: Duration,
    no_splash: bool,
) -> Result<Value> {
    let editor = match editor {
        Some(path) => path,
        None => std::env::current_exe()?.with_file_name("oxide_editor.exe"),
    };
    if !editor.exists() {
        bail!("no editor in {}: use --editor", editor.display());
    }
    // With several editors open (several agents on the same machine) it is best
    // to fix the port in OXIDE_EDITOR_CONTROL_PORT: launch and the following calls
    // use it instead of the shared discovery file.
    let env_port = std::env::var(ENV_CONTROL_PORT).ok().and_then(|value| value.parse().ok());
    let port = match port.or(env_port) {
        Some(port) => port,
        None => std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port(),
    };
    let mut command = Command::new(&editor);
    command.env(ENV_CONTROL_PORT, port.to_string());
    if let Some(dir) = editor.parent() {
        command.current_dir(dir);
    }
    if no_splash {
        command.arg("--nosplash");
    }
    if let Some(project) = project {
        command.arg("--project").arg(std::path::absolute(&project)?);
    }
    if let Some(game) = game {
        command.arg("--game").arg(std::path::absolute(&game)?);
    }
    // Whoever reads our output through a pipe must see it end when we do, not when
    // the editor closes.
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    oxide_devloop::process::keep_own_streams();
    let child = command.spawn().with_context(|| format!("cannot start {}", editor.display()))?;
    let started = Instant::now();
    loop {
        if let Ok(status) = call(Some(port), methods::STATUS, json!({})) {
            return Ok(json!({ "pid": child.id(), "port": port, "status": status }));
        }
        if started.elapsed() > timeout {
            bail!("the editor did not answer within {:?}", timeout);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Waits for the game built from the current code: connected, no build still
/// running (while it compiles, the previous game stays connected) and the
/// level on screen.
///
/// An editor busy for a while (it can be, while a game compiles or starts)
/// does not end the wait: a status request that times out is asked again
/// until `timeout`. Only an editor that never answered is an error at once.
fn wait_connected(port: Option<u16>, timeout: Duration) -> Result<Value> {
    wait_ready(port, timeout, CALL_TIMEOUT)
}

/// [`wait_connected`] with the longest wait for one answer.
fn wait_ready(port: Option<u16>, timeout: Duration, call_timeout: Duration) -> Result<Value> {
    let started = Instant::now();
    let mut answered = false;
    let mut last: Option<Value> = None;
    loop {
        let remaining = timeout.saturating_sub(started.elapsed()).clamp(Duration::from_millis(100), call_timeout);
        match call_within(port, methods::STATUS, json!({}), remaining) {
            Ok(status) => {
                answered = true;
                if let Some(error) = build_error(&status) {
                    bail!("the last build failed, and the game that runs is older than the code: {error}");
                }
                if ready(&status) {
                    return Ok(status);
                }
                last = Some(status);
            }
            Err(error) if answered || is_timeout(&error) => {
                if started.elapsed() > timeout {
                    return Err(error.context(format!("the editor did not answer within {timeout:?}")));
                }
            }
            Err(error) => return Err(error),
        }
        if started.elapsed() > timeout {
            let status = last.unwrap_or(Value::Null);
            let what = if status["game"]["building"].as_bool() == Some(true) { "the build did not finish" } else { "the game did not connect" };
            bail!("{what} within {:?}: {}", timeout, status["game"]["state"]);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// The editor took too long to answer (as opposed to not listening at all).
fn is_timeout(error: &anyhow::Error) -> bool {
    matches!(error.downcast_ref::<ureq::Error>(), Some(ureq::Error::Timeout(_)))
}

/// Why the last build failed, once nothing compiles any more.
fn build_error(status: &Value) -> Option<&str> {
    let game = &status["game"];
    game["build_error"].as_str().filter(|_| game["building"].as_bool() != Some(true))
}

fn ready(status: &Value) -> bool {
    let game = &status["game"];
    game["connected"].as_bool() == Some(true) && game["building"].as_bool() != Some(true) && game["level_ready"].as_bool() != Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_skips_the_previous_game_while_building() {
        let status = |connected: bool, building: bool, level: bool| json!({ "game": { "connected": connected, "building": building, "level_ready": level } });
        assert!(!ready(&status(true, true, true)), "the old game answers while the new build compiles");
        assert!(!ready(&status(false, false, false)));
        assert!(!ready(&status(true, false, false)), "connected, the level still loading");
        assert!(ready(&status(true, false, true)));
    }

    #[test]
    fn wait_does_not_take_the_old_game_for_the_new_one() {
        let status = |building: bool, error: Value| json!({ "game": { "connected": true, "building": building, "level_ready": true, "build_error": error } });
        assert_eq!(build_error(&status(false, json!("2 errors"))), Some("2 errors"));
        assert_eq!(build_error(&status(true, json!("2 errors"))), None, "another build is on its way");
        assert_eq!(build_error(&status(false, Value::Null)), None);
    }

    /// A status request that times out is asked again; an editor that is not
    /// listening at all is an error at once.
    #[test]
    fn wait_retries_a_busy_editor_but_not_a_missing_one() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (n, stream) in listener.incoming().enumerate() {
                let mut stream = stream.unwrap();
                std::thread::spawn(move || {
                    if n == 0 {
                        // Busy: no answer before the client gives up.
                        std::thread::sleep(Duration::from_secs(3));
                        return;
                    }
                    let mut buffer = [0u8; 4096];
                    let _ = stream.read(&mut buffer);
                    let body = r#"{"jsonrpc":"2.0","id":1,"result":{"game":{"connected":true,"building":false,"level_ready":true}}}"#;
                    let _ = write!(stream, "HTTP/1.1 200 OK
Content-Type: application/json
Content-Length: {}
Connection: close

{body}", body.len());
                    // The request may come in two pieces: closing with one unread resets the connection.
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                    while stream.read(&mut buffer).is_ok_and(|read| read > 0) {}
                });
            }
        });
        let status = wait_ready(Some(port), Duration::from_secs(10), Duration::from_millis(500)).unwrap();
        assert!(ready(&status), "{status}");

        let closed = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        let started = Instant::now();
        assert!(wait_connected(Some(closed), Duration::from_secs(30)).is_err());
        assert!(started.elapsed() < Duration::from_secs(10), "no editor: no waiting");
    }

    #[test]
    fn key_value_params_parse_json_or_string() {
        let value = params(&["entity=42".into(), "name=Cube".into(), "value=[1,2]".into()]).unwrap();
        assert_eq!(value, json!({ "entity": 42, "name": "Cube", "value": [1, 2] }));
        assert_eq!(params(&[r#"{"a":true}"#.into()]).unwrap(), json!({ "a": true }));
    }
}
