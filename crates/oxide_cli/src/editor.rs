//! `oxide editor …`: pilota un editor aperto attraverso il suo server di
//! controllo (vedi `oxide_protocol::editor_control`). Pensato sia per le
//! persone sia per gli agenti AI: l'output è sempre JSON.
//!
//! ```text
//! oxide editor launch [--editor <exe>] [--project <cartella>] [--game <exe>] [--port <n>] [--timeout <s>] [--nosplash]
//! oxide editor wait   [--timeout <s>]                 # until the game runs the latest build
//! oxide editor <metodo> [<json> | chiave=valore …] [--port <n>]
//! oxide editor help                                   # elenco dei metodi
//! ```
//!
//! Senza `--port` si usa `OXIDE_EDITOR_CONTROL_PORT`, poi il file di discovery
//! (l'ultimo editor avviato sulla macchina). Con più editor aperti, per esempio
//! più agenti in parallelo, ognuno fissi la sua porta con la variabile.
//!
//! Con `chiave=valore` il valore si legge come JSON quando è valido, altrimenti
//! come stringa: `oxide editor entity.select name=Cube`,
//! `oxide editor entity.set_field entity=42 component=… path=.translation.x value=2.5`.

use anyhow::{Context, Result, bail};
use oxide_protocol::editor_control::{CONTROL_VERSION, Discovery, ENV_CONTROL_PORT, discovery_path, methods};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::process::Command;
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
            // Solo per `launch`: l'editor parte senza la splash di avvio.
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

fn params(args: &[String]) -> Result<Value> {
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

pub fn call(port: Option<u16>, method: &str, params: Value) -> Result<Value> {
    let port = match port {
        Some(port) => port,
        None => discovered_port()?,
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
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

/// Avvia l'editor su una porta nota e aspetta che risponda. Con
/// `--project` l'editor apre il progetto (niente Project Browser), lo
/// compila e lancia il suo gioco; senza `--project` né `--game` mostra il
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
    // Con più editor aperti (più agenti sulla stessa macchina) conviene fissare
    // la porta in OXIDE_EDITOR_CONTROL_PORT: launch e le chiamate successive
    // usano quella invece del file di discovery condiviso.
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

/// Aspetta che il gioco dentro l'editor sia connesso.
/// Waits for the game built from the current code: connected, no build still
/// running (while it compiles, the previous game stays connected) and the
/// level on screen.
fn wait_connected(port: Option<u16>, timeout: Duration) -> Result<Value> {
    let started = Instant::now();
    loop {
        let status = call(port, methods::STATUS, json!({}))?;
        if ready(&status) {
            return Ok(status);
        }
        if started.elapsed() > timeout {
            let what = if status["game"]["building"].as_bool() == Some(true) { "the build did not finish" } else { "the game did not connect" };
            bail!("{what} within {:?}: {}", timeout, status["game"]["state"]);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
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
    fn key_value_params_parse_json_or_string() {
        let value = params(&["entity=42".into(), "name=Cube".into(), "value=[1,2]".into()]).unwrap();
        assert_eq!(value, json!({ "entity": 42, "name": "Cube", "value": [1, 2] }));
        assert_eq!(params(&[r#"{"a":true}"#.into()]).unwrap(), json!({ "a": true }));
    }
}
