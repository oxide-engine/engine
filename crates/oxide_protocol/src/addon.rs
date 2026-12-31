//! Editor add-ons (`docs/addons.md`): programs apart that bring panels, commands and types of
//! asset into the editor.
//!
//! Here is what the two sides share: the manifest of the package ([`Manifest`]), the messages
//! on the pipes of the program ([`Message`], JSON-RPC 2.0, one per line) and the views of the
//! panels ([`view::Element`]). Who writes an add-on in Rust uses the crate `oxide_addon`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::BTreeSet;

pub mod view;

pub use view::Element;

/// The version of this protocol. An editor starts only add-ons made for its own.
pub const API: u32 = 1;
/// The manifest: one file with this extension at the top of the package.
pub const MANIFEST_EXTENSION: &str = "oxideplugin";
/// The documents of the add-ons: `<name>.<type>.oxdoc`.
pub const DOCUMENT_EXTENSION: &str = "oxdoc";
/// A line longer than this is an error: large data goes in files.
pub const MAX_LINE: usize = 8 * 1024 * 1024;

/// The `error` of [`methods::TASK_FAILED`] when it was the user who stopped the work, from a
/// panel of the add-on: it is no failure to tell.
pub const CANCELED: &str = "canceled";

pub mod methods {
    // From the editor.
    pub const HELLO: &str = "hello";
    /// Are you there? Any answer will do.
    pub const PING: &str = "ping";
    pub const COMMAND_RUN: &str = "command.run";
    pub const PANEL_SHOW: &str = "panel.show";
    pub const PANEL_HIDE: &str = "panel.hide";
    pub const PANEL_EVENT: &str = "panel.event";
    pub const DOCUMENT_OPEN: &str = "document.open";
    pub const DOCUMENT_TEXT: &str = "document.text";
    pub const DOCUMENT_CLOSE: &str = "document.close";
    pub const TASK_CANCEL: &str = "task.cancel";
    pub const SETTINGS_CHANGED: &str = "settings.changed";
    pub const PROJECT_CHANGED: &str = "project.changed";
    pub const SELECTION_CHANGED: &str = "selection.changed";
    pub const DOWNLOADS_CHANGED: &str = "downloads.changed";
    pub const SHUTDOWN: &str = "shutdown";

    // From the add-on. Any other is a method of the control API of the editor.
    pub const PANEL_SET: &str = "panel.set";
    pub const DOCUMENT_EDIT: &str = "document.edit";
    pub const TASK_UPDATE: &str = "task.update";
    pub const TASK_DONE: &str = "task.done";
    pub const TASK_FAILED: &str = "task.failed";
    pub const DOWNLOADS_NEED: &str = "downloads.need";
    pub const DIALOG_OPEN: &str = "dialog.open";
    pub const LOG: &str = "log";
}

// ---- The manifest --------------------------------------------------------------

/// The `.oxideplugin` file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// `publisher.name`: never changes.
    pub id: String,
    pub name: String,
    pub version: String,
    pub api: u32,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub description: String,
    /// The name of one of its icons (`icons/<name>.svg`), or of one of the editor.
    #[serde(default)]
    pub icon: String,
    /// The licence of the add-on, a file of the package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    /// The address of the `release.json` ([`Release`]) that announces newer versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    /// The program, from the folder of the package.
    pub program: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, rename = "panel", skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<PanelDef>,
    #[serde(default, rename = "asset", skip_serializing_if = "Vec::is_empty")]
    pub assets: Vec<AssetDef>,
    #[serde(default, rename = "command", skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandDef>,
    #[serde(default, rename = "setting", skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingDef>,
    #[serde(default, rename = "download", skip_serializing_if = "Vec::is_empty")]
    pub downloads: Vec<DownloadDef>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Left,
    #[default]
    Right,
    Bottom,
    Center,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelDef {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub icon: String,
    /// Where it opens the first time.
    #[serde(default)]
    pub place: Place,
}

/// A type of document in Content, `<name>.<id>.oxdoc`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetDef {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: String,
    /// `#rrggbb`.
    #[serde(default)]
    pub color: String,
    /// In the Create window of the Content Browser.
    #[serde(default = "yes")]
    pub new: bool,
    /// The panels of its window.
    pub panels: Vec<PanelDef>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandDef {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub tooltip: String,
    /// `tools`, or `content:<kind>` for the menu of the files of a type (its key in
    /// `content.list`; `content:*` for all). The path goes in the argument `asset`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub menu: Vec<String>,
    /// The default shortcut, as in the preferences: `ctrl-shift-g`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// What opens when a person runs a command that has arguments without giving any, as from
    /// the Tools menu: there they are chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<ArgDef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgType {
    String,
    Number,
    Bool,
    /// A path in Content.
    Asset,
    /// Anything: a list, an object.
    Json,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgDef {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ArgType,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingType {
    Choice,
    Bool,
    Number,
    String,
    /// A folder of the computer.
    Folder,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingDef {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "type")]
    pub kind: SettingType,
    pub default: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<view::Option_>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

impl SettingDef {
    /// Why `value` cannot be the value of this setting.
    pub fn check(&self, value: &Value) -> Result<(), String> {
        let fits = match self.kind {
            SettingType::Choice => value.as_str().is_some_and(|value| self.options.iter().any(|option| option.id == value)),
            SettingType::Bool => value.is_boolean(),
            SettingType::Number => value.as_f64().is_some_and(|value| self.min.is_none_or(|min| value >= min) && self.max.is_none_or(|max| value <= max)),
            SettingType::String | SettingType::Folder => value.is_string(),
        };
        if fits { Ok(()) } else { Err(format!("{value} is not a value of the setting \"{}\"", self.id)) }
    }
}

/// Files too large for the package: the editor downloads them, on request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadDef {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, rename = "licenses", skip_serializing_if = "Vec::is_empty")]
    pub licenses: Vec<LicenseDef>,
    pub files: Vec<FileDef>,
}

impl DownloadDef {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LicenseDef {
    pub name: String,
    /// Its text, a file of the package.
    pub file: String,
    #[serde(default)]
    pub url: String,
    /// A line that must stay in view in the panels, where the licence asks for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileDef {
    pub url: String,
    /// Where it goes, from the folder of the download.
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

/// The `release.json` at the address [`Manifest::update`], and what
/// `oxide addon install <address>` reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub id: String,
    pub version: String,
    pub api: u32,
    /// The zip: an address, or a name in the same folder.
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

impl Release {
    /// It takes the place of `version`, and this editor can run it.
    pub fn updates(&self, version: &str) -> bool {
        self.api == API && version_order(&self.version, version) == Ordering::Greater
    }
}

/// Which of two versions ([`is_version`]) comes first: number by number, `0.9.0` before
/// `0.10.0`, and `1.0.0-beta.2` before `1.0.0`. What follows a `+` does not count.
pub fn version_order(a: &str, b: &str) -> Ordering {
    /// The numbers, and what makes it a version that comes before them.
    fn parts(version: &str) -> (&str, &str) {
        let version = version.split('+').next().unwrap_or_default();
        let (numbers, before) = version.split_at(version.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(version.len()));
        (numbers, before.trim_start_matches('-'))
    }
    /// Of any length: one can be a date with its time.
    fn number(digits: &str) -> (usize, &str) {
        let digits = digits.trim_start_matches('0');
        (digits.len(), digits)
    }
    fn word_order(a: &str, b: &str) -> Ordering {
        let is_number = |word: &str| word.chars().all(|c| c.is_ascii_digit());
        match (is_number(a), is_number(b)) {
            (true, true) => number(a).cmp(&number(b)),
            (false, false) => a.cmp(b),
            (a, b) => b.cmp(&a),
        }
    }
    let ((a, a_before), (b, b_before)) = (parts(a), parts(b));
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        let (left, right) = (a.next(), b.next());
        if left.is_none() && right.is_none() {
            break;
        }
        // `1.0` is `1.0.0`.
        let order = number(left.unwrap_or_default()).cmp(&number(right.unwrap_or_default()));
        if order.is_ne() {
            return order;
        }
    }
    match (a_before.is_empty(), b_before.is_empty()) {
        (false, false) => {
            let (mut a, mut b) = (a_before.split('.'), b_before.split('.'));
            loop {
                let order = match (a.next(), b.next()) {
                    (None, None) => return Ordering::Equal,
                    (Some(a), Some(b)) => word_order(a, b),
                    (a, b) => a.is_some().cmp(&b.is_some()),
                };
                if order.is_ne() {
                    return order;
                }
            }
        }
        (a, b) => a.cmp(&b),
    }
}

/// `a.b`, lower case: the id of an add-on.
pub fn is_addon_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    parts.len() >= 2 && id.len() <= 80 && parts.iter().all(|part| is_id(part))
}

/// Lower-case letters, digits and `_`, and a letter first.
pub fn is_id(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_lowercase()) && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A version is a folder on this disk.
pub fn is_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 40
        && version.starts_with(|c: char| c.is_ascii_digit())
        && !version.ends_with('.')
        && version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

/// A path that stays inside its folder: relative, no `..`, no drive, nothing that Windows
/// reads as something else.
pub fn is_inside_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with(['/', '\\'])
        && !path.contains([':', '\0', '<', '>', '|', '?', '*', '"'])
        && path.split(['/', '\\']).all(|part| !part.is_empty() && part != ".." && part != "." && !part.ends_with(['.', ' ']))
}

fn is_hex(text: &str, digits: usize) -> bool {
    text.len() == digits && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// `https`, or this computer: a server to try things with.
pub fn is_safe_address(address: &str) -> bool {
    let host = |rest: &str| rest.split(['/', '\\', '?', '#']).next().unwrap_or_default().to_owned();
    // What is before an `@` is a user name: the host comes after it.
    if let Some(rest) = address.strip_prefix("https://") {
        let host = host(rest);
        return !host.is_empty() && !host.contains('@');
    }
    address.strip_prefix("http://127.0.0.1:").is_some_and(|rest| host(rest).parse::<u16>().is_ok_and(|port| port > 0))
}

/// `#rrggbb` as a number.
pub fn color(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#')?;
    is_hex(digits, 6).then(|| u32::from_str_radix(digits, 16).ok()).flatten()
}

impl Manifest {
    pub fn panel(&self, id: &str) -> Option<&PanelDef> {
        self.panels.iter().find(|panel| panel.id == id)
    }

    pub fn asset(&self, id: &str) -> Option<&AssetDef> {
        self.assets.iter().find(|asset| asset.id == id)
    }

    pub fn command(&self, id: &str) -> Option<&CommandDef> {
        self.commands.iter().find(|command| command.id == id)
    }

    /// What is wrong, all of it; empty: it can be used.
    pub fn problems(&self) -> Vec<String> {
        let mut found = Vec::new();
        let mut check = |ok: bool, text: String| {
            if !ok {
                found.push(text);
            }
        };
        check(is_addon_id(&self.id), format!("id \"{}\": it must be like \"publisher.name\", lower case", self.id));
        check(!self.name.trim().is_empty(), "name is empty".into());
        check(is_version(&self.version), format!("version \"{}\" is not valid", self.version));
        check(is_inside_path(&self.program), format!("program \"{}\": it must be inside the package", self.program));
        if let Some(license) = &self.license {
            check(is_inside_path(license), format!("license \"{license}\": it must be a file of the package"));
        }
        for (what, address) in [("website", &self.website), ("update", &self.update)] {
            if let Some(address) = address {
                check(is_safe_address(address), format!("{what} \"{address}\": it must start with https://"));
            }
        }
        let unique = |what: &str, ids: Vec<&str>, check: &mut dyn FnMut(bool, String)| {
            let mut seen = BTreeSet::new();
            for id in ids {
                check(is_id(id), format!("{what} \"{id}\": an id has lower-case letters, digits and _"));
                check(seen.insert(id.to_owned()), format!("{what} \"{id}\" is there twice"));
            }
        };
        unique("panel", self.panels.iter().map(|panel| panel.id.as_str()).collect(), &mut check);
        unique("asset", self.assets.iter().map(|asset| asset.id.as_str()).collect(), &mut check);
        unique("command", self.commands.iter().map(|command| command.id.as_str()).collect(), &mut check);
        unique("setting", self.settings.iter().map(|setting| setting.id.as_str()).collect(), &mut check);
        unique("download", self.downloads.iter().map(|download| download.id.as_str()).collect(), &mut check);
        for asset in &self.assets {
            unique(&format!("asset \"{}\", panel", asset.id), asset.panels.iter().map(|panel| panel.id.as_str()).collect(), &mut check);
            check(!asset.panels.is_empty(), format!("asset \"{}\" has no panels", asset.id));
            check(asset.color.is_empty() || color(&asset.color).is_some(), format!("asset \"{}\": color \"{}\" is not #rrggbb", asset.id, asset.color));
        }
        for command in &self.commands {
            unique(&format!("command \"{}\", argument", command.id), command.args.iter().map(|arg| arg.name.as_str()).collect(), &mut check);
            for menu in &command.menu {
                let known = menu == "tools" || menu.strip_prefix("content:").is_some_and(|kind| !kind.is_empty());
                check(known, format!("command \"{}\": menu \"{menu}\" is neither \"tools\" nor \"content:<kind>\"", command.id));
                let takes_asset = command.args.iter().any(|arg| arg.name == "asset");
                check(menu == "tools" || takes_asset, format!("command \"{}\": in the menu of the files it needs an argument \"asset\"", command.id));
            }
            if let Some(panel) = &command.panel {
                check(self.panel(panel).is_some(), format!("command \"{}\": there is no panel \"{panel}\"", command.id));
            }
        }
        for setting in &self.settings {
            if let Err(error) = setting.check(&setting.default) {
                check(false, error);
            }
        }
        for download in &self.downloads {
            check(!download.files.is_empty(), format!("download \"{}\" has no files", download.id));
            for license in &download.licenses {
                check(is_inside_path(&license.file), format!("download \"{}\": the licence \"{}\" must be a file of the package", download.id, license.file));
            }
            let mut paths = BTreeSet::new();
            for file in &download.files {
                check(is_inside_path(&file.path), format!("download \"{}\": the path \"{}\" is not inside its folder", download.id, file.path));
                check(paths.insert(file.path.to_lowercase()), format!("download \"{}\": \"{}\" is there twice", download.id, file.path));
                check(is_safe_address(&file.url), format!("download \"{}\": \"{}\" must start with https://", download.id, file.url));
                check(is_hex(&file.sha256, 64), format!("download \"{}\": \"{}\" needs its sha256", download.id, file.path));
                check(file.size > 0, format!("download \"{}\": \"{}\" needs its size", download.id, file.path));
            }
        }
        found
    }
}

impl CommandDef {
    /// The arguments to give to the add-on: those asked for, checked, and the default of the
    /// others.
    pub fn arguments(&self, given: &Map<String, Value>) -> Result<Map<String, Value>, String> {
        if let Some(unknown) = given.keys().find(|name| !self.args.iter().any(|arg| arg.name == **name)) {
            let known: Vec<&str> = self.args.iter().map(|arg| arg.name.as_str()).collect();
            return Err(format!("the command \"{}\" has no argument \"{unknown}\" (it has: {})", self.id, known.join(", ")));
        }
        let mut arguments = Map::new();
        for arg in &self.args {
            let value = given.get(&arg.name).filter(|value| !value.is_null()).or(arg.default.as_ref());
            let Some(value) = value else {
                if arg.required {
                    return Err(format!("the command \"{}\" needs the argument \"{}\"", self.id, arg.name));
                }
                continue;
            };
            let fits = match arg.kind {
                ArgType::String | ArgType::Asset => value.as_str().is_some_and(|text| arg.options.is_empty() || arg.options.iter().any(|option| option == text)),
                ArgType::Number => value.as_f64().is_some_and(|number| arg.min.is_none_or(|min| number >= min) && arg.max.is_none_or(|max| number <= max)),
                ArgType::Bool => value.is_boolean(),
                ArgType::Json => true,
            };
            if !fits {
                let mut expected = format!("{:?}", arg.kind).to_lowercase();
                if !arg.options.is_empty() {
                    expected = format!("one of {}", arg.options.join(", "));
                } else if let (Some(min), Some(max)) = (arg.min, arg.max) {
                    expected = format!("a number from {min} to {max}");
                }
                return Err(format!("argument \"{}\": {value} is not {expected}", arg.name));
            }
            arguments.insert(arg.name.clone(), value.clone());
        }
        Ok(arguments)
    }
}

// ---- The messages --------------------------------------------------------------

/// One line on the pipe. With `method` and `id`, a request; with `method` alone, news; with
/// `id` alone, the answer to a request of the other side.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Message {
    #[serde(default)]
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl Message {
    pub fn request(id: u64, method: &str, params: Value) -> Self {
        Self { id: Some(id), ..Self::news(method, params) }
    }

    pub fn news(method: &str, params: Value) -> Self {
        Self { jsonrpc: "2.0".into(), method: Some(method.to_owned()), params: Some(params), ..Self::default() }
    }

    pub fn answer(id: u64, result: Result<Value, String>) -> Self {
        let (result, error) = match result {
            Ok(value) => (Some(value), None),
            Err(message) => (None, Some(RpcError { code: -32000, message })),
        };
        Self { jsonrpc: "2.0".into(), id: Some(id), result, error, ..Self::default() }
    }

    /// The line, with its end.
    pub fn line(&self) -> String {
        let mut line = serde_json::to_string(self).unwrap_or_default();
        line.push('\n');
        line
    }
}

/// The parameters of [`methods::HELLO`]. Any answer will do.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub api: u32,
    /// The build of the editor; empty for one made from the sources.
    pub build: String,
    pub language: String,
    pub project: Option<ProjectPaths>,
    /// The folder of the package.
    pub package: String,
    /// Its folder on this computer: it stays between a version and the next.
    pub data: String,
    pub settings: Map<String, Value>,
    pub downloads: Vec<DownloadState>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectPaths {
    pub name: String,
    pub root: String,
    pub content: String,
    /// For the files that nobody keeps.
    pub temp: String,
}

/// The parameters of [`methods::COMMAND_RUN`]. The answer is the result, unless the work goes
/// on: then it is `{"task": <the same number>}`, and the end comes with [`methods::TASK_DONE`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CommandRun {
    pub command: String,
    #[serde(default)]
    pub args: Map<String, Value>,
    pub task: u64,
}

/// The parameters of `panel.show` and `panel.hide`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PanelRef {
    pub panel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
}

/// The parameters of [`methods::PANEL_SET`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelSet {
    pub panel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    pub view: Value,
}

/// The parameters of [`methods::PANEL_EVENT`]: what the user did. The events of each element
/// are written next to it in [`view`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PanelEvent {
    pub panel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    pub element: String,
    pub event: String,
    #[serde(default)]
    pub value: Value,
    /// `false` while the user is still typing or dragging.
    #[serde(default = "yes")]
    pub done: bool,
    /// The number of the gesture: the same from its first event to the one that is `done`, and
    /// never again. It goes back in [`DocumentEdit::gesture`].
    #[serde(default)]
    pub gesture: u64,
}

/// The parameters of `document.open` and `document.text`. A document is named by its path in
/// Content.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DocumentText {
    pub document: String,
    /// The id of its [`AssetDef`].
    #[serde(rename = "type")]
    pub kind: String,
    /// The folder for its large files, on the disk. It may not be there yet.
    pub files: String,
    /// `null` for one just made.
    pub data: Value,
}

/// The parameters of [`methods::DOCUMENT_EDIT`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DocumentEdit {
    pub document: String,
    /// The whole document as it is now.
    pub data: Value,
    /// What Undo says it undoes.
    #[serde(default)]
    pub label: String,
    /// The gesture that the change comes from: all that it changes is a single step of Undo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gesture: Option<u64>,
    /// For changes that come from no gesture: those in a row with the same one are a single
    /// step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<String>,
}

/// What is in an `.oxdoc` file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DocumentFile {
    pub addon: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub data: Value,
}

impl DocumentFile {
    pub fn read(text: &str) -> Result<Self, String> {
        // A byte order mark is what some programs put at the top of a file.
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|error| format!("not a document of an add-on: {error}"))
    }

    /// Readable, one thing per line: git compares it.
    pub fn text(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        text
    }
}

/// The type in the name of a document: `text2anim` for `walks/tired.text2anim.oxdoc`.
pub fn document_type(path: &str) -> Option<&str> {
    let name = path.rsplit(['/', '\\']).next()?;
    let (rest, extension) = name.rsplit_once('.')?;
    let (stem, kind) = rest.rsplit_once('.')?;
    (extension.eq_ignore_ascii_case(DOCUMENT_EXTENSION) && !stem.is_empty()).then_some(kind)
}

/// The parameters of [`methods::TASK_UPDATE`]. An add-on opens a task of its own with a
/// request without `task`: the answer is `{"task": n}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// From 0 to 1; absent: not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f32>,
    /// Seconds to the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<f32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    #[default]
    Running,
    Done,
    Failed,
    Canceled,
}

/// A row of `task.list`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub task: u64,
    pub addon: String,
    pub title: String,
    pub state: TaskState,
    #[serde(default)]
    pub stage: String,
    #[serde(default)]
    pub fraction: Option<f32>,
    #[serde(default)]
    pub left: Option<f32>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub result: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DownloadState {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub received: u64,
    pub folder: String,
    pub state: DownloadStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStatus {
    #[default]
    Missing,
    /// Some of it is on the disk.
    Paused,
    Downloading,
    /// The checksums are being compared.
    Checking,
    Ready,
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> Manifest {
        serde_json::from_value(json!({
            "id": "acme.sway", "name": "Sway", "version": "1.0.0", "api": 1, "program": "bin/sway.exe",
            "panel": [{ "id": "main", "title": "Sway" }],
            "asset": [{ "id": "sway", "name": "Sway", "color": "#c07be0", "panels": [{ "id": "edit", "title": "Edit" }] }],
            "command": [{ "id": "make", "label": "Make", "menu": ["tools"], "panel": "main", "args": [
                { "name": "prompt", "type": "string", "required": true },
                { "name": "seconds", "type": "number", "default": 5, "min": 1, "max": 10 },
                { "name": "loop", "type": "bool" }] }],
            "setting": [{ "id": "memory", "label": "Memory", "type": "choice", "default": "low", "options": [{ "id": "low", "label": "Low" }] }],
        }))
        .unwrap()
    }

    #[test]
    fn a_good_manifest_has_no_problems() {
        assert_eq!(manifest().problems(), Vec::<String>::new());
    }

    #[test]
    fn every_mistake_is_told() {
        let mut bad = manifest();
        bad.id = "Sway".into();
        bad.program = "../sway.exe".into();
        bad.panels.push(bad.panels[0].clone());
        bad.commands[0].menu.push("content:gltf".into());
        bad.commands[0].panel = Some("other".into());
        bad.settings[0].default = json!("high");
        bad.downloads.push(DownloadDef {
            id: "models".into(),
            name: "Models".into(),
            description: String::new(),
            licenses: vec![],
            files: vec![FileDef { url: "http://x/a".into(), path: "c:/a".into(), size: 0, sha256: "12".into() }],
        });
        let problems = bad.problems();
        for part in ["publisher.name", "inside the package", "is there twice", "\"asset\"", "no panel \"other\"", "\"high\"", "https://", "sha256", "size", "not inside"] {
            assert!(problems.iter().any(|problem| problem.contains(part)), "{part}: {problems:#?}");
        }
    }

    #[test]
    fn a_wrong_name_in_the_manifest_is_an_error() {
        let error = serde_json::from_value::<Manifest>(json!({ "id": "a.b", "name": "", "version": "1", "api": 1, "program": "p", "pannel": [] })).unwrap_err();
        assert!(error.to_string().contains("pannel"), "{error}");
    }

    #[test]
    fn paths_stay_inside() {
        for good in ["bin/a.exe", "a", "a b/c-d_e.txt"] {
            assert!(is_inside_path(good), "{good}");
        }
        for bad in ["", "/a", "\\a", "..", "a/../b", "c:/a", "a//b", "a/.", "a./b", "a /b", "a?"] {
            assert!(!is_inside_path(bad), "{bad}");
        }
    }

    #[test]
    fn versions_are_compared_number_by_number() {
        let order = ["0.9.0", "0.10.0", "1.0.0-alpha", "1.0.0-beta.2", "1.0.0-beta.10", "1.0rc1", "1.0", "1.0.1", "1.2", "20261231", "20261231.1"];
        for (index, version) in order.iter().enumerate() {
            for (other_index, other) in order.iter().enumerate() {
                assert_eq!(version_order(version, other), index.cmp(&other_index), "{version} and {other}");
            }
        }
        for (same, other) in [("1.0", "1.0.0"), ("1.0.0+linux", "1.0.0+windows"), ("1.02", "1.2"), ("1.0-rc1", "1.0rc1")] {
            assert_eq!(version_order(same, other), Ordering::Equal, "{same} and {other}");
        }
    }

    #[test]
    fn an_update_is_newer_and_for_this_editor() {
        let release = |version: &str, api| Release { id: "acme.sway".into(), version: version.into(), api, file: "a.zip".into(), size: 1, sha256: String::new() };
        assert!(release("0.10.0", API).updates("0.9.0"));
        assert!(!release("0.9.0", API).updates("0.9.0") && !release("0.8.0", API).updates("0.9.0"));
        assert!(!release("0.10.0", API + 1).updates("0.9.0"), "for another version of the editor");
    }

    #[test]
    fn only_this_computer_goes_without_https() {
        for good in ["https://example.com/release.json", "https://example.com:8443/a@b", "http://127.0.0.1:8000/release.json", "http://127.0.0.1:8000"] {
            assert!(is_safe_address(good), "{good}");
        }
        for bad in ["http://example.com/", "http://127.0.0.1:1@evil.example/", "http://127.0.0.1:x@evil.example/", "http://127.0.0.1:80.evil.example/", "http://127.0.0.1/", "https://", "https://example.com@evil.example/", "file:///C:/a"] {
            assert!(!is_safe_address(bad), "{bad}");
        }
    }

    #[test]
    fn arguments_are_checked_and_completed() {
        let manifest = manifest();
        let command = manifest.command("make").unwrap();
        let args = |value: Value| command.arguments(value.as_object().unwrap());
        assert_eq!(Value::Object(args(json!({ "prompt": "walk" })).unwrap()), json!({ "prompt": "walk", "seconds": 5 }));
        assert!(args(json!({})).unwrap_err().contains("needs the argument \"prompt\""));
        assert!(args(json!({ "prompt": "walk", "seconds": 11 })).unwrap_err().contains("from 1 to 10"));
        assert!(args(json!({ "prompt": "walk", "secs": 2 })).unwrap_err().contains("no argument \"secs\""));
        assert!(args(json!({ "prompt": 3 })).unwrap_err().contains("not string"));
    }

    #[test]
    fn messages_say_what_they_are() {
        let request = Message::request(3, methods::HELLO, json!({}));
        assert_eq!(request.line(), "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"hello\",\"params\":{}}\n");
        let error = Message::answer(3, Err("no".into()));
        assert_eq!(error.line(), "{\"jsonrpc\":\"2.0\",\"id\":3,\"error\":{\"code\":-32000,\"message\":\"no\"}}\n");
    }

    #[test]
    fn the_type_of_a_document_is_in_its_name() {
        assert_eq!(document_type("walks/tired.text2anim.oxdoc"), Some("text2anim"));
        assert_eq!(document_type("a.b/tired.oxdoc"), None);
        assert_eq!(document_type(".text2anim.oxdoc"), None);
        assert_eq!(document_type("tired.text2anim.json"), None);
    }

    #[test]
    fn a_document_file_goes_and_comes_back() {
        let file = DocumentFile { addon: "acme.sway".into(), kind: "sway".into(), data: json!({ "a": [1, 2] }) };
        assert_eq!(DocumentFile::read(&format!("\u{feff}{}", file.text())), Ok(file));
        assert!(DocumentFile::read("{}").is_err());
    }
}
