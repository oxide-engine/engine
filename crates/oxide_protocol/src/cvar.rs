//! Console variables of the game over BRP. Values travel as text; the
//! format of the replies is that of `oxide_cvar` (`CvarInfo`,
//! `CvarSetReport`). See `docs/console-variables.md`.

pub mod methods {
    /// `{ "prefix"?: string }` → `{ "cvars": [CvarInfo], "text": <readable list> }`.
    pub const LIST: &str = "oxide.cvar.list";
    /// `{ "name" }` → `CvarInfo`.
    pub const GET: &str = "oxide.cvar.get";
    /// `{ "name", "value": string | number | bool, "save"?: bool }` → `CvarSetReport`.
    /// With `save` the value goes into `Saved/cvars.toml` (source `user`) and
    /// persists between launches; without it, it is a runtime value.
    pub const SET: &str = "oxide.cvar.set";
    /// `{ "name", "save"?: bool }` → `CvarInfo`. Removes the runtime and
    /// command-line values; with `save` also the one in `Saved/cvars.toml`.
    pub const RESET: &str = "oxide.cvar.reset";
    /// `{}` → `{ "commands": [CommandInfo] }`: the console commands.
    pub const COMMANDS: &str = "oxide.command.list";
    /// `{ "line": string }` → `{ "text": string }`: runs one line of the
    /// console (a command or a variable). An error comes back as a BRP error.
    pub const RUN: &str = "oxide.command.run";
}

/// Argument that sets a console variable when the game starts:
/// `--set name=value`, may be repeated.
pub const ARG_SET: &str = "--set";

use serde::{Deserialize, Serialize};

/// A console variable as the game describes it (`CvarInfo` of
/// `oxide_cvar`), for those who do not link Bevy (editor, CLI).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CvarEntry {
    pub name: String,
    /// Current value as text; `None` if the game cannot read it.
    pub value: Option<String>,
    pub default: String,
    pub source: CvarSourceName,
    #[serde(default)]
    pub help: String,
    pub kind: CvarKindInfo,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub range: Option<CvarRangeInfo>,
    #[serde(default)]
    pub pending_restart: bool,
}

/// Where the effective value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CvarSourceName {
    Default,
    Project,
    Scalability,
    User,
    CommandLine,
    Runtime,
}

/// The type of a console variable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CvarKindInfo {
    Bool,
    Int {
        #[serde(default)]
        primitive: Option<String>,
    },
    Float {
        #[serde(default)]
        double: bool,
    },
    Enum {
        variants: Vec<String>,
    },
    String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CvarRangeInfo {
    pub min: f64,
    pub max: f64,
}

/// Response of [`methods::LIST`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CvarList {
    pub cvars: Vec<CvarEntry>,
    #[serde(default)]
    pub text: String,
}

/// A console command, as `oxide.command.list` describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandInfo {
    pub name: String,
    /// The arguments, for help (`[file]`).
    #[serde(default)]
    pub usage: String,
    #[serde(default)]
    pub help: String,
}

/// The response of `oxide.command.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CommandList {
    pub commands: Vec<CommandInfo>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_read_the_game_format() {
        let json = serde_json::json!({
            "cvars": [
                { "name": "r.ssao.max_quality", "value": "Ultra", "default": "Ultra", "source": "default", "help": "Highest SSAO quality.",
                  "kind": { "type": "enum", "variants": ["Low", "Medium", "High", "Ultra"] }, "flags": [], "range": null, "pending_restart": false },
                { "name": "r.clouds.max_steps", "value": "8", "default": "256", "source": "runtime", "help": "",
                  "kind": { "type": "int", "primitive": "u32" }, "flags": ["dev"], "range": { "min": 8.0, "max": 256.0 }, "pending_restart": false },
                { "name": "r.patina.trace_distance_scale", "value": "1", "default": "1", "source": "command_line",
                  "kind": { "type": "float", "double": false } }
            ],
            "text": "…"
        });
        let list: CvarList = serde_json::from_value(json).unwrap();
        assert_eq!(list.cvars.len(), 3);
        assert!(matches!(&list.cvars[0].kind, CvarKindInfo::Enum { variants } if variants.len() == 4));
        assert_eq!(list.cvars[1].source, CvarSourceName::Runtime);
        assert_eq!(list.cvars[1].range, Some(CvarRangeInfo { min: 8.0, max: 256.0 }));
        assert_eq!(list.cvars[2].source, CvarSourceName::CommandLine);
    }
}
