//! Console commands: named actions (`stat fps`, `screenshot`,
//! `quit`), separate from console variables, which are values.
//!
//! A command has a name, a help text in English, its arguments as text and
//! returns text or an error. It is registered with
//! [`CommandAppExt::add_console_command`] or, from the `World`, with
//! [`register_command`] (so another registry can also do it, like Tarsia's).
//! [`run_console_line`] runs a whole line: a command, or
//! a console variable (`name`, `name value`, `name ?`).

use crate::registry::{CvarInfo, CvarRegistry, CvarSource, cvar_info, list_cvars, set_cvar};
use bevy::prelude::*;
use serde::Serialize;
use std::sync::Arc;

/// The body of a command: receives the `World` and the arguments after the name.
pub type CommandFn = dyn Fn(&mut World, &[String]) -> Result<String, String> + Send + Sync;

/// How a command presents itself in the console and in the documentation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CommandInfo {
    pub name: String,
    /// The arguments, for help: `"[file]"`, `"fps | unit | none"`.
    pub usage: String,
    pub help: String,
}

/// The command registry.
#[derive(Resource, Default)]
pub struct CommandRegistry {
    commands: Vec<(CommandInfo, Arc<CommandFn>)>,
}

impl CommandRegistry {
    pub fn contains(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    fn find(&self, name: &str) -> Option<usize> {
        let name = name.trim().to_ascii_lowercase();
        self.commands.iter().position(|(info, _)| info.name == name)
    }

    /// The commands in alphabetical order, `help` included (which the console runs).
    pub fn list(&self) -> Vec<CommandInfo> {
        let mut list: Vec<CommandInfo> = self.commands.iter().map(|(info, _)| info.clone()).collect();
        list.push(CommandInfo {
            name: "help".into(),
            usage: "[name]".into(),
            help: "Lists the commands, or explains one command or variable.".into(),
        });
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }
}

/// A console error, written as a sentence for whoever uses it.
#[derive(Debug, Clone, PartialEq)]
pub enum CommandError {
    /// Neither a command nor a variable.
    Unknown { name: String, suggestions: Vec<String> },
    /// The command or the variable answered with an error.
    Failed(String),
    Empty,
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown { name, suggestions } if suggestions.is_empty() => write!(f, "Unknown command or variable: {name}"),
            Self::Unknown { name, suggestions } => write!(f, "Unknown command or variable: {name}. Did you mean {}?", suggestions.join(", ")),
            Self::Failed(reason) => f.write_str(reason),
            Self::Empty => f.write_str("Type a command or a variable name; help lists the commands"),
        }
    }
}

impl std::error::Error for CommandError {}

/// Registers a command. A name already in use is replaced with a warning.
pub fn register_command(
    world: &mut World,
    name: &str,
    usage: &str,
    help: &str,
    run: impl Fn(&mut World, &[String]) -> Result<String, String> + Send + Sync + 'static,
) {
    let info = CommandInfo { name: name.trim().to_ascii_lowercase(), usage: usage.to_owned(), help: help.to_owned() };
    let mut registry = world.get_resource_or_init::<CommandRegistry>();
    match registry.find(&info.name) {
        Some(index) => {
            warn!("console command '{}' registered twice: the last one wins", info.name);
            registry.commands[index] = (info, Arc::new(run));
        }
        None => registry.commands.push((info, Arc::new(run))),
    }
}

/// Registering commands from the `App`.
pub trait CommandAppExt {
    /// `usage` describes the arguments (empty if it has none), `help` is a sentence in English.
    fn add_console_command(
        &mut self,
        name: &str,
        usage: &str,
        help: &str,
        run: impl Fn(&mut World, &[String]) -> Result<String, String> + Send + Sync + 'static,
    ) -> &mut Self;
}

impl CommandAppExt for App {
    fn add_console_command(
        &mut self,
        name: &str,
        usage: &str,
        help: &str,
        run: impl Fn(&mut World, &[String]) -> Result<String, String> + Send + Sync + 'static,
    ) -> &mut Self {
        register_command(self.world_mut(), name, usage, help, run);
        self
    }
}

/// The registered commands.
pub fn list_commands(world: &World) -> Vec<CommandInfo> {
    world.get_resource::<CommandRegistry>().map(CommandRegistry::list).unwrap_or_default()
}

/// Splits a line into words; quotes keep spaces together
/// (`screenshot "my photo.png"`).
pub fn split_line(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(current);
    }
    words
}

/// Runs a console line: `help`, a registered command or a
/// console variable (`name` reads, `name value` sets for the session,
/// `name ?` shows the help).
pub fn run_console_line(world: &mut World, line: &str) -> Result<String, CommandError> {
    let words = split_line(line);
    let Some((name, args)) = words.split_first() else {
        return Err(CommandError::Empty);
    };
    let name = name.to_ascii_lowercase();
    if name == "help" {
        return help(world, args.first().map(String::as_str));
    }
    let command = world
        .get_resource::<CommandRegistry>()
        .and_then(|registry| registry.find(&name).map(|index| registry.commands[index].1.clone()));
    if let Some(run) = command {
        return run(world, args).map_err(CommandError::Failed);
    }
    match find_cvar(world, &name) {
        Some(_) => run_cvar(world, &name, args),
        None => Err(CommandError::Unknown { suggestions: suggest(world, &name), name }),
    }
}

/// The variable, if the registry exists and knows it.
fn find_cvar(world: &World, name: &str) -> Option<CvarInfo> {
    world.contains_resource::<CvarRegistry>().then(|| cvar_info(world, name).ok()).flatten()
}

fn run_cvar(world: &mut World, name: &str, args: &[String]) -> Result<String, CommandError> {
    match args {
        [] => {
            let info = cvar_info(world, name).map_err(|err| CommandError::Failed(err.to_string()))?;
            Ok(format!("{} = {} ({})", info.name, info.value.as_deref().unwrap_or("?"), info.source.label()))
        }
        [question] if question == "?" => cvar_help(world, name),
        _ => {
            let report = set_cvar(world, name, &args.join(" "), CvarSource::Runtime).map_err(|err| CommandError::Failed(err.to_string()))?;
            Ok(format!("{} = {}", report.name, report.value))
        }
    }
}

fn cvar_help(world: &World, name: &str) -> Result<String, CommandError> {
    let info = cvar_info(world, name).map_err(|err| CommandError::Failed(err.to_string()))?;
    let help = if info.help.is_empty() { "No description." } else { info.help.as_str() };
    Ok(format!("{}: {help}\nDefault: {}.", info.name, info.default))
}

/// `help`: the commands; `help name`: the help of a command or a variable.
fn help(world: &World, topic: Option<&str>) -> Result<String, CommandError> {
    let commands = list_commands(world);
    let Some(topic) = topic else {
        let width = commands.iter().map(|info| info.name.len() + info.usage.len() + 1).max().unwrap_or(0);
        let mut out = String::from("Commands:\n");
        for info in &commands {
            let call = if info.usage.is_empty() { info.name.clone() } else { format!("{} {}", info.name, info.usage) };
            out.push_str(&format!("  {call:width$}  {}\n", info.help));
        }
        out.push_str("Type a variable name to read it, add a value to set it, or ? for its help. help <name> explains one.");
        return Ok(out);
    };
    let topic = topic.to_ascii_lowercase();
    if let Some(info) = commands.iter().find(|info| info.name == topic) {
        let call = if info.usage.is_empty() { info.name.clone() } else { format!("{} {}", info.name, info.usage) };
        return Ok(format!("{call}: {}", info.help));
    }
    if find_cvar(world, &topic).is_some() {
        return cvar_help(world, &topic);
    }
    Err(CommandError::Unknown { suggestions: suggest(world, &topic), name: topic })
}

/// Up to five names (commands and variables) that contain the one typed.
fn suggest(world: &World, name: &str) -> Vec<String> {
    if name.len() < 2 {
        return Vec::new();
    }
    let mut found: Vec<String> = list_commands(world).into_iter().map(|info| info.name).filter(|candidate| candidate.contains(name)).collect();
    if world.contains_resource::<CvarRegistry>() {
        found.extend(list_cvars(world, "").into_iter().map(|info| info.name).filter(|candidate| candidate.contains(name)));
    }
    found.truncate(5);
    found
}
