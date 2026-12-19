//! Console variables in the editor: the list read from the game, the commands of the
//! Output Log console line and the changes of the Console
//! Variables panel. The variables live in the game (see `docs/console-variables.md`):
//! here there is only a copy to show them, reread often.
//!
//! Values set from here without saving them are valid for the editor
//! session: [`Session::cvar_overrides`] hands them back to the game as `--set`
//! at every start.

use crate::i18n::{tr, trf};
use crate::log::Level;
use crate::session::Session;
use gpui::{App, AppContext as _, Context, Entity, Global, SharedString};
use oxide_protocol::cvar::{CommandInfo, CommandList, CvarEntry, CvarKindInfo, CvarList, CvarSourceName, methods};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// How often the list is reread while someone is looking at it.
const REFRESH: Duration = Duration::from_millis(1000);

pub struct CvarState {
    pub entries: Vec<CvarEntry>,
    /// The game's console commands (`stat`, `screenshot`…).
    pub commands: Vec<CommandInfo>,
    in_flight: bool,
    last: Option<Instant>,
    /// The last read did not arrive: the last valid list is shown.
    pub stale: bool,
    /// The game client the list refers to: it changes at every start.
    game: Option<usize>,
}

struct GlobalCvars(Entity<CvarState>);
impl Global for GlobalCvars {}

impl CvarState {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(state) = cx.try_global::<GlobalCvars>() {
            return state.0.clone();
        }
        let state = cx.new(|_| CvarState { entries: Vec::new(), commands: Vec::new(), in_flight: false, last: None, stale: false, game: None });
        cx.set_global(GlobalCvars(state.clone()));
        state
    }

    /// The state, if it already exists (without creating it).
    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalCvars>().map(|state| state.0.clone())
    }

    pub fn find(&self, name: &str) -> Option<&CvarEntry> {
        let name = name.trim();
        self.entries.iter().find(|entry| entry.name.eq_ignore_ascii_case(name))
    }

    /// Rereads the list if enough time has passed (or right away with `force`).
    pub fn refresh(&mut self, force: bool, cx: &mut Context<Self>) {
        let session = Session::global(cx);
        let Some(client) = session.read(cx).client() else {
            if !self.entries.is_empty() {
                self.entries.clear();
                cx.notify();
            }
            return;
        };
        // A new game (restart): the old list is no longer valid.
        let game = std::sync::Arc::as_ptr(&client) as usize;
        if self.game != Some(game) {
            self.game = Some(game);
            self.last = None;
        }
        if self.in_flight || (!force && self.last.is_some_and(|last| last.elapsed() < REFRESH)) {
            return;
        }
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let value = client.call(methods::LIST, Some(json!({})))?;
                    let list: CvarList = serde_json::from_value(value)?;
                    // A game compiled before the commands does not have them: empty list.
                    let commands = client
                        .call(methods::COMMANDS, Some(json!({})))
                        .ok()
                        .and_then(|value| serde_json::from_value::<CommandList>(value).ok())
                        .map(|list| list.commands)
                        .unwrap_or_default();
                    Ok::<(CvarList, Vec<CommandInfo>), anyhow::Error>((list, commands))
                })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                match result {
                    Ok((mut list, commands)) => {
                        mark_session_values(&mut list.cvars, &Session::global(cx).read(cx).cvar_overrides, &crate::cli::get().cvars);
                        if this.entries != list.cvars {
                            this.entries = list.cvars;
                            cx.notify();
                        }
                        if this.commands != commands {
                            this.commands = commands;
                            cx.notify();
                        }
                        if this.stale {
                            this.stale = false;
                            cx.notify();
                        }
                    }
                    Err(_) => {
                        this.stale = true;
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Sets a value: for the session, or with `save` in `Saved/cvars.toml`.
    /// The outcome (or the error) goes in the Output Log.
    pub fn set(name: String, value: String, save: bool, cx: &mut App) {
        let params = json!({ "name": name, "value": value, "save": save });
        Self::call(methods::SET, params, Some(save), cx);
    }

    /// Removes this session's values (and with `save` the saved one).
    pub fn reset(name: String, save: bool, cx: &mut App) {
        Self::call(methods::RESET, json!({ "name": name, "save": save }), None, cx);
    }

    /// `setting`: `Some(save)` for a setting, `None` for a reset.
    fn call(method: &'static str, params: Value, setting: Option<bool>, cx: &mut App) {
        let session = Session::global(cx);
        let Some(client) = session.read(cx).client() else {
            session.update(cx, |session, cx| {
                session.log.editor(Level::Error, tr("The game is not running: console variables live in the game."));
                cx.notify();
            });
            return;
        };
        let state = Self::global(cx);
        cx.spawn(async move |cx| {
            let result = cx.background_executor().spawn(async move { client.call(method, Some(params)) }).await;
            cx.update(|cx| {
                match result {
                    Ok(value) => {
                        let name = value.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                        let stored = value.get("value").and_then(Value::as_str).map(str::to_owned);
                        remember(&name, setting.filter(|save| !save).and(stored.clone()), cx);
                        let text = match setting {
                            Some(true) => trf("{name} = {value} (saved on this machine)", &[("name", &name), ("value", &stored.unwrap_or_default())]),
                            Some(false) => trf("{name} = {value}", &[("name", &name), ("value", &stored.unwrap_or_default())]),
                            None => trf("{name} reset to {value}", &[("name", &name), ("value", &stored.unwrap_or_default())]),
                        };
                        Session::global(cx).update(cx, |session, cx| {
                            session.log.editor(Level::Info, text);
                            cx.notify();
                        });
                    }
                    Err(err) => Session::global(cx).update(cx, |session, cx| {
                        session.log.editor(Level::Error, friendly_error(&format!("{err:#}")));
                        cx.notify();
                    }),
                }
                state.update(cx, |state, cx| state.refresh(true, cx));
            });
        })
        .detach();
    }
}

/// The game sees as "command line" also the values set in the editor,
/// which hands them back with `--set` at every start: for whoever uses the editor they stay
/// session values. Those given to the editor with `--set` stay command line.
fn mark_session_values(entries: &mut [CvarEntry], overrides: &std::collections::BTreeMap<String, String>, from_cli: &[(String, String)]) {
    for entry in entries {
        if entry.source == CvarSourceName::CommandLine
            && overrides.contains_key(&entry.name)
            && !from_cli.iter().any(|(name, value)| *name == entry.name && overrides.get(name) == Some(value))
        {
            entry.source = CvarSourceName::Runtime;
        }
    }
}

/// Whether the Patina Overview shows the final image in the middle: the value
/// set from the editor in this session, on by default.
pub fn overview_final(session: &Session) -> bool {
    session
        .cvar_overrides
        .get(oxide_protocol::visualization::OVERVIEW_FINAL_CVAR)
        .is_none_or(|value| !matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
}

/// Shows or hides the final image in the Patina Overview (a console variable
/// of the game, kept for the session like the others set from the editor).
pub fn toggle_overview_final(cx: &mut App) {
    let on = overview_final(Session::global(cx).read(cx));
    CvarState::set(oxide_protocol::visualization::OVERVIEW_FINAL_CVAR.to_owned(), (!on).to_string(), false, cx);
}

/// The session value the editor hands back to the game at every start (`None`
/// removes it). The control API (`cvar.set`, `cvar.reset`) uses it too.
pub fn remember(name: &str, session_value: Option<String>, cx: &mut App) {
    if name.is_empty() {
        return;
    }
    Session::global(cx).update(cx, |session, _| match session_value {
        Some(value) => {
            session.cvar_overrides.insert(name.to_owned(), value);
        }
        None => {
            session.cvar_overrides.remove(name);
        }
    });
}

/// The game errors without the technical chain (`oxide.cvar.set: …`).
fn friendly_error(text: &str) -> String {
    let message = match text.find("oxide.cvar.").or_else(|| text.find("oxide.command.")) {
        Some(at) => text[at..].split_once(": ").map_or(text, |(_, rest)| rest),
        None => text,
    };
    if let Some(rest) = message.strip_prefix("unknown console variable '")
        && let Some(name) = rest.split('\'').next()
    {
        return format!("Unknown variable: {name}");
    }
    let mut chars = message.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text.to_owned(),
    }
}

/// What the source is called in the interface.
pub fn source_label(source: CvarSourceName) -> SharedString {
    match source {
        CvarSourceName::Default => tr("Default"),
        CvarSourceName::Project => tr("Project"),
        CvarSourceName::Scalability => tr("Quality"),
        CvarSourceName::User => tr("User"),
        CvarSourceName::CommandLine => tr("Command line"),
        CvarSourceName::Runtime => tr("Session"),
    }
}

/// The group of a variable in the panel, from the prefix.
pub fn group_label(prefix: &str) -> String {
    match prefix {
        "r" => "Rendering".into(),
        "p" => "Physics".into(),
        "a" => "Audio".into(),
        "ui" => "UI".into(),
        "sg" => "Scalability".into(),
        "tarsia" => "Tarsia".into(),
        "game" => "Game".into(),
        other => crate::ui::pretty_name(other),
    }
}

/// The type and the allowed values, for the help.
pub fn kind_label(entry: &CvarEntry) -> String {
    let base = match &entry.kind {
        CvarKindInfo::Bool => "bool (0 or 1)".to_owned(),
        CvarKindInfo::Int { .. } => "integer".to_owned(),
        CvarKindInfo::Float { .. } => "number".to_owned(),
        CvarKindInfo::Enum { variants } => format!("one of {}", variants.join(", ")),
        CvarKindInfo::String => "text".to_owned(),
    };
    match entry.range {
        Some(range) => format!("{base}, {}–{}", trim_number(range.min), trim_number(range.max)),
        None => base,
    }
}

fn trim_number(value: f64) -> String {
    if value.fract() == 0.0 { format!("{value:.0}") } else { format!("{value}") }
}

/// A command of the console line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `name`: prints value and source.
    Show(String),
    /// `name ?`: prints the help.
    Help(String),
    /// `name value`: sets for the session.
    Set(String, String),
}

/// Reads a console line. Empty: `None`.
pub fn parse_command(line: &str) -> Option<Command> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let (name, rest) = match line.split_once(char::is_whitespace) {
        Some((name, rest)) => (name.to_owned(), rest.trim()),
        None => (line.to_owned(), ""),
    };
    // `name = value` as in a file.
    let rest = rest.strip_prefix('=').map(str::trim).unwrap_or(rest);
    Some(match rest {
        "" => Command::Show(name),
        "?" => Command::Help(name),
        value => Command::Set(name, value.to_owned()),
    })
}

/// A suggestion of the console line: a variable or a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub name: String,
    /// The current value of a variable, the arguments of a command.
    pub detail: String,
    pub help: String,
    pub command: bool,
}

impl Suggestion {
    fn variable(entry: &CvarEntry) -> Self {
        Self { name: entry.name.clone(), detail: entry.value.clone().unwrap_or_default(), help: entry.help.clone(), command: false }
    }

    fn command(info: &CommandInfo) -> Self {
        Self { name: info.name.clone(), detail: info.usage.clone(), help: info.help.clone(), command: true }
    }
}

/// The names to suggest while the first piece of the line is typed, commands and
/// variables together: first those that begin with the text, then those that
/// contain it.
pub fn completions(entries: &[CvarEntry], commands: &[CommandInfo], typed: &str, limit: usize) -> Vec<Suggestion> {
    let typed = typed.trim_start();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return Vec::new();
    }
    let needle = typed.to_ascii_lowercase();
    let all: Vec<Suggestion> = commands.iter().map(Suggestion::command).chain(entries.iter().map(Suggestion::variable)).collect();
    let mut starts: Vec<Suggestion> = all.iter().filter(|s| s.name.starts_with(&needle)).cloned().collect();
    let mut contains: Vec<Suggestion> = all.iter().filter(|s| !s.name.starts_with(&needle) && s.name.contains(&needle)).cloned().collect();
    starts.sort_by(|a, b| a.name.cmp(&b.name));
    contains.sort_by(|a, b| a.name.cmp(&b.name));
    starts.append(&mut contains);
    // A name already written in full needs no suggestions.
    if starts.len() == 1 && starts[0].name == needle {
        return Vec::new();
    }
    starts.truncate(limit);
    starts
}

/// Runs a console line: the answers go in the Output Log.
pub fn run(line: &str, cx: &mut App) {
    let Some(command) = parse_command(line) else { return };
    let session = Session::global(cx);
    session.update(cx, |session, cx| {
        session.log.editor(Level::Info, format!("> {}", line.trim()));
        cx.notify();
    });
    let state = CvarState::global(cx);
    let name = match &command {
        Command::Show(name) | Command::Help(name) | Command::Set(name, _) => name.clone(),
    };
    let entry = state.read(cx).find(&name).cloned();
    let Some(entry) = entry else {
        // Not a variable: a command (or `help`), the game runs it.
        run_in_game(line.trim().to_owned(), cx);
        return;
    };
    match command {
        Command::Show(_) => {
            let value = entry.value.clone().unwrap_or_else(|| "?".into());
            let mut text = trf("{name} = {value} ({source})", &[("name", &entry.name), ("value", &value), ("source", &source_label(entry.source))]);
            if entry.pending_restart {
                text.push(' ');
                text.push_str(&tr("— the new value applies after a restart"));
            }
            session.update(cx, |session, cx| {
                session.log.editor(Level::Info, text);
                cx.notify();
            });
        }
        Command::Help(_) => {
            let help = if entry.help.is_empty() { tr("No description.").to_string() } else { entry.help.clone() };
            let lines = [
                format!("{}: {help}", entry.name),
                trf("Type: {kind}. Default: {default}.", &[("kind", &kind_label(&entry)), ("default", &entry.default)]),
            ];
            session.update(cx, |session, cx| {
                for line in lines {
                    session.log.editor(Level::Info, line);
                }
                cx.notify();
            });
        }
        Command::Set(_, value) => CvarState::set(entry.name.clone(), value, false, cx),
    }
}

/// Sends the line to the game (`oxide.command.run`) and writes the answer.
fn run_in_game(line: String, cx: &mut App) {
    let session = Session::global(cx);
    let Some(client) = session.read(cx).client() else {
        session.update(cx, |session, cx| {
            session.log.editor(Level::Error, tr("The game is not running: commands and variables live in the game."));
            cx.notify();
        });
        return;
    };
    cx.spawn(async move |cx| {
        let result = cx.background_executor().spawn(async move { client.call(methods::RUN, Some(json!({ "line": line }))) }).await;
        cx.update(|cx| {
            Session::global(cx).update(cx, |session, cx| {
                match result {
                    Ok(value) => {
                        let text = value.get("text").and_then(Value::as_str).unwrap_or_default();
                        for line in text.lines() {
                            session.log.editor(Level::Info, line.to_owned());
                        }
                    }
                    Err(err) => session.log.editor(Level::Error, friendly_error(&format!("{err:#}"))),
                }
                cx.notify();
            });
            // A command may have changed some variables.
            CvarState::global(cx).update(cx, |state, cx| state.refresh(true, cx));
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::cvar::CvarRangeInfo;

    fn entry(name: &str) -> CvarEntry {
        CvarEntry {
            name: name.into(),
            value: Some("1".into()),
            default: "1".into(),
            source: CvarSourceName::Default,
            help: String::new(),
            kind: CvarKindInfo::Bool,
            flags: Vec::new(),
            range: None,
            pending_restart: false,
        }
    }

    #[test]
    fn values_passed_back_stay_session_values() {
        let mut entries = vec![entry("r.ssr.enabled"), entry("r.clouds.shadows"), entry("r.shadows.point_map_size")];
        for entry in &mut entries {
            entry.source = CvarSourceName::CommandLine;
        }
        let overrides = [("r.ssr.enabled".to_owned(), "0".to_owned()), ("r.clouds.shadows".to_owned(), "0".to_owned())].into_iter().collect();
        let from_cli = vec![("r.clouds.shadows".to_owned(), "0".to_owned())];
        mark_session_values(&mut entries, &overrides, &from_cli);
        assert_eq!(entries[0].source, CvarSourceName::Runtime);
        assert_eq!(entries[1].source, CvarSourceName::CommandLine);
        assert_eq!(entries[2].source, CvarSourceName::CommandLine);
    }

    #[test]
    fn commands_are_parsed() {
        assert_eq!(parse_command("  "), None);
        assert_eq!(parse_command("r.ssr.enabled"), Some(Command::Show("r.ssr.enabled".into())));
        assert_eq!(parse_command("r.ssr.enabled ?"), Some(Command::Help("r.ssr.enabled".into())));
        assert_eq!(parse_command("r.ssr.enabled 0"), Some(Command::Set("r.ssr.enabled".into(), "0".into())));
        assert_eq!(parse_command("r.ssr.enabled = 0"), Some(Command::Set("r.ssr.enabled".into(), "0".into())));
        assert_eq!(parse_command("game.title  My game "), Some(Command::Set("game.title".into(), "My game".into())));
    }

    #[test]
    fn completions_prefer_prefixes() {
        let entries = vec![entry("r.ssr.enabled"), entry("r.clouds.shadows"), entry("r.shadows.point_map_size"), entry("tarsia.time_travel")];
        let names = |typed: &str| completions(&entries, &[], typed, 8).into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(names("r.sh"), ["r.shadows.point_map_size"]);
        assert_eq!(names("shadows"), ["r.clouds.shadows", "r.shadows.point_map_size"]);
        assert_eq!(names("R.SSR"), ["r.ssr.enabled"]);
        assert!(names("").is_empty());
        assert!(names("r.ssr.enabled 0").is_empty());
        assert!(names("r.ssr.enabled").is_empty());
        assert_eq!(completions(&entries, &[], "r.", 2).len(), 2);
    }

    #[test]
    fn completions_mix_commands_and_variables() {
        let entries = vec![entry("r.ssr.enabled"), entry("sg.shadows")];
        let commands = vec![
            CommandInfo { name: "stat".into(), usage: "fps | unit | unitgraph | gpu | none".into(), help: "Shows frame statistics.".into() },
            CommandInfo { name: "screenshot".into(), usage: "[file]".into(), help: "Saves a screenshot.".into() },
        ];
        let found = completions(&entries, &commands, "s", 8);
        let names: Vec<(&str, bool)> = found.iter().map(|s| (s.name.as_str(), s.command)).collect();
        assert_eq!(names, [("screenshot", true), ("sg.shadows", false), ("stat", true), ("r.ssr.enabled", false)]);
        assert_eq!(found[0].detail, "[file]");
        assert!(completions(&entries, &commands, "stat", 8).is_empty());
        assert!(completions(&entries, &commands, "stat fps", 8).is_empty());
    }

    #[test]
    fn errors_read_like_sentences() {
        assert_eq!(friendly_error("oxide.cvar.set: unknown console variable 'r.foo' (did you mean: r.fog?)"), "Unknown variable: r.foo");
        assert_eq!(friendly_error("oxide.cvar.set: 'r.x' is read-only"), "'r.x' is read-only");
        assert_eq!(
            friendly_error("cvar.set: oxide.cvar.set: invalid value for 'r.y': 'a' is not a number"),
            "Invalid value for 'r.y': 'a' is not a number"
        );
        assert_eq!(friendly_error("oxide.command.run: Unknown command or variable: banana"), "Unknown command or variable: banana");
    }

    #[test]
    fn help_names_the_type_and_range() {
        let mut steps = entry("r.clouds.max_steps");
        steps.kind = CvarKindInfo::Int { primitive: Some("u32".into()) };
        steps.range = Some(CvarRangeInfo { min: 8.0, max: 256.0 });
        assert_eq!(kind_label(&steps), "integer, 8–256");
        let mut quality = entry("r.ssao.max_quality");
        quality.kind = CvarKindInfo::Enum { variants: vec!["Low".into(), "High".into()] };
        assert_eq!(kind_label(&quality), "one of Low, High");
    }
}
