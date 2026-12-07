//! Console variables del gioco via BRP. I valori viaggiano come testo; il
//! formato delle risposte è quello di `oxide_cvar` (`CvarInfo`,
//! `CvarSetReport`). Vedi `docs/console-variables.md`.

pub mod methods {
    /// `{ "prefix"?: string }` → `{ "cvars": [CvarInfo], "text": <elenco leggibile> }`.
    pub const LIST: &str = "oxide.cvar.list";
    /// `{ "name" }` → `CvarInfo`.
    pub const GET: &str = "oxide.cvar.get";
    /// `{ "name", "value": string | number | bool, "save"?: bool }` → `CvarSetReport`.
    /// Con `save` il valore va in `Saved/cvars.toml` (sorgente `user`) e resta
    /// fra un avvio e l'altro; senza, è un valore di runtime.
    pub const SET: &str = "oxide.cvar.set";
    /// `{ "name", "save"?: bool }` → `CvarInfo`. Toglie i valori di runtime e
    /// della riga di comando; con `save` anche quello di `Saved/cvars.toml`.
    pub const RESET: &str = "oxide.cvar.reset";
    /// `{}` → `{ "commands": [CommandInfo] }`: i comandi della console.
    pub const COMMANDS: &str = "oxide.command.list";
    /// `{ "line": string }` → `{ "text": string }`: esegue una riga della
    /// console (un comando o una variabile). Un errore torna come errore BRP.
    pub const RUN: &str = "oxide.command.run";
}

/// Argomento con cui si imposta una console variable all'avvio del gioco:
/// `--set nome=valore`, anche ripetuto.
pub const ARG_SET: &str = "--set";

use serde::{Deserialize, Serialize};

/// Una console variable come la descrive il gioco (`CvarInfo` di
/// `oxide_cvar`), per chi non linka Bevy (editor, CLI).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CvarEntry {
    pub name: String,
    /// Valore attuale come testo; `None` se il gioco non riesce a leggerlo.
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

/// Da dove viene il valore che vale.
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

/// Il tipo di una console variable.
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

/// Risposta di [`methods::LIST`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CvarList {
    pub cvars: Vec<CvarEntry>,
    #[serde(default)]
    pub text: String,
}

/// Un comando della console, come lo descrive `oxide.command.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandInfo {
    pub name: String,
    /// Gli argomenti, per l'aiuto (`[file]`).
    #[serde(default)]
    pub usage: String,
    #[serde(default)]
    pub help: String,
}

/// La risposta di `oxide.command.list`.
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
