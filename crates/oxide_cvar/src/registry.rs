//! The console variables registry: names, value sources and priority.
//!
//! The registry does not know where the value lives: each variable has a [`CvarAccess`]
//! that reads and writes it in the `World`. The first implementation writes into the
//! fields of reflected `Resource`s ([`crate::reflected`]); other registries (for
//! example Tarsia's, whose types have no `TypeId`) will be able to
//! provide their own.

use crate::value::{CvarKind, CvarRange, CvarValue};
use bevy::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::fmt;

/// Where a value comes from. The order is the priority: the highest source
/// that has a value wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CvarSource {
    /// The resource's `Default`.
    Default,
    /// `[cvars]` section of the project file (`.oxideprj`).
    Project,
    /// The quality level: of the project (`[scalability.*]`), or of the engine where the
    /// project lets it (`scalability_groups` of the renderer decides which).
    Scalability,
    /// `Saved/cvars.toml`, local to the machine.
    User,
    /// `--set name=value` at startup.
    CommandLine,
    /// Console, control API, BRP.
    Runtime,
}

impl CvarSource {
    pub const ALL: [Self; 6] = [Self::Default, Self::Project, Self::Scalability, Self::User, Self::CommandLine, Self::Runtime];

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Project => "project",
            Self::Scalability => "scalability",
            Self::User => "user",
            Self::CommandLine => "command_line",
            Self::Runtime => "runtime",
        }
    }
}

impl fmt::Display for CvarSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Options of a variable: `#[reflect(@CvarFlags::DEV)]`, combinable with
/// [`CvarFlags::with`].
#[derive(Reflect, Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub struct CvarFlags(u8);

impl CvarFlags {
    pub const NONE: Self = Self(0);
    /// Development only: rejected when [`CvarRegistry::allow_dev`] is off
    /// (packaged game).
    pub const DEV: Self = Self(1);
    /// Read-only: statistics, GPU capabilities.
    pub const READ_ONLY: Self = Self(2);
    /// Read only at startup: after startup the value is saved but takes effect at the
    /// next startup.
    pub const RESTART: Self = Self(4);
    /// Touches the simulation: after startup a change takes effect from the start of the
    /// next fixed tick, so the simulation stays reproducible.
    pub const GAMEPLAY: Self = Self(8);

    const NAMES: [(Self, &'static str); 4] =
        [(Self::DEV, "dev"), (Self::READ_ONLY, "read_only"), (Self::RESTART, "restart"), (Self::GAMEPLAY, "gameplay")];

    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn names(self) -> Vec<&'static str> {
        Self::NAMES.iter().filter(|(flag, _)| self.contains(*flag)).map(|(_, name)| *name).collect()
    }
}

/// Help text of a variable, in English like the editor UI:
/// `#[reflect(@CvarHelp("Scales every trace distance."))]`. `///` comments
/// are not used: it would need the `reflect_documentation` feature, which
/// recompiles all of Bevy.
#[derive(Reflect, Clone, Copy, Debug)]
pub struct CvarHelp(pub &'static str);

/// The name of a variable whose field cannot have it, `virtual` say, which is a keyword:
/// `#[reflect(@CvarName("virtual"))]` on `virtual_maps`.
#[derive(Reflect, Clone, Copy, Debug)]
pub struct CvarName(pub &'static str);

/// Says that 0 is no limit at all, and not the least the variable can be:
/// `#[reflect(@CvarZeroIsNoLimit)]` on a distance whose 0 is as far as it goes. A quality level
/// then does not take it for lighter than the distance it would write
/// (`scalability_groups` of the renderer).
#[derive(Reflect, Clone, Copy, Debug)]
pub struct CvarZeroIsNoLimit;

/// Excludes a field from the console variables: `#[reflect(@CvarSkip)]`.
#[derive(Reflect, Clone, Copy, Debug)]
pub struct CvarSkip;

/// Reads and writes the value of a variable in the `World`.
pub trait CvarAccess: Send + Sync + 'static {
    fn read(&self, world: &World) -> Option<CvarValue>;
    fn write(&self, world: &mut World, value: &CvarValue) -> Result<(), String>;
}

/// What is needed to register a variable.
#[derive(Clone, Debug)]
pub struct CvarDesc {
    /// Full name, lowercase, with dots: `r.patina.radiance_cache`.
    pub name: String,
    pub help: String,
    pub kind: CvarKind,
    pub flags: CvarFlags,
    pub range: Option<CvarRange>,
    /// See [`CvarZeroIsNoLimit`].
    pub zero_is_no_limit: bool,
}

struct Entry {
    desc: CvarDesc,
    /// One value per source, indexed with `CvarSource as usize`.
    layers: [Option<CvarValue>; 6],
    access: Box<dyn CvarAccess>,
    /// Value changed after startup that only takes effect at the next startup.
    pending_restart: bool,
}

impl Entry {
    fn effective(&self) -> (CvarSource, &CvarValue) {
        CvarSource::ALL
            .iter()
            .rev()
            .find_map(|source| self.layers[*source as usize].as_ref().map(|value| (*source, value)))
            .expect("the default is always there")
    }
}

/// Error of an operation on a variable. The text goes to the user (console,
/// CLI), so it is in English.
#[derive(Clone, Debug, PartialEq)]
pub enum CvarError {
    Unknown { name: String, suggestions: Vec<String> },
    ReadOnly(String),
    DevOnly(String),
    Invalid { name: String, reason: String },
    /// The default cannot be set: it comes from the resource.
    DefaultSource,
    Write { name: String, reason: String },
}

impl fmt::Display for CvarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown { name, suggestions } if suggestions.is_empty() => write!(f, "unknown console variable '{name}'"),
            Self::Unknown { name, suggestions } => {
                write!(f, "unknown console variable '{name}' (did you mean: {}?)", suggestions.join(", "))
            }
            Self::ReadOnly(name) => write!(f, "'{name}' is read-only"),
            Self::DevOnly(name) => write!(f, "'{name}' is only available in development builds"),
            Self::Invalid { name, reason } => write!(f, "invalid value for '{name}': {reason}"),
            Self::DefaultSource => write!(f, "the default value comes from the code and cannot be set"),
            Self::Write { name, reason } => write!(f, "could not write '{name}': {reason}"),
        }
    }
}

impl std::error::Error for CvarError {}

/// When a just-set value takes effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "when", content = "source", rename_all = "snake_case")]
pub enum CvarApplied {
    Now,
    /// `GAMEPLAY` variable after startup.
    NextFixedTick,
    /// `RESTART` variable after startup.
    NextRestart,
    /// A higher source already has a value: this one stays pending.
    Overridden(CvarSource),
}

/// Outcome of [`set_cvar`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CvarSetReport {
    pub name: String,
    pub value: String,
    /// The value was out of bounds and was brought to the limit.
    pub clamped: bool,
    pub applied: CvarApplied,
}

/// State of a variable, for the console, the control API and the documentation.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CvarInfo {
    pub name: String,
    /// Current value read from the `World` (may differ from the registry's
    /// if code changes the resource directly).
    pub value: Option<String>,
    pub default: String,
    /// The source that decides the value.
    pub source: CvarSource,
    pub help: String,
    pub kind: CvarKind,
    pub flags: Vec<&'static str>,
    pub range: Option<CvarRange>,
    pub pending_restart: bool,
}

/// Notification: the effective value of a variable changed in the `World`
/// (written by the registry). It does not fire if code changes the resource by itself.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct CvarChanged {
    pub name: String,
    pub value: String,
    pub source: CvarSource,
}

/// The registry. Used with the free functions ([`set_cvar`], [`cvar_info`]…),
/// which need the `World` to read and write the values.
#[derive(Resource)]
pub struct CvarRegistry {
    entries: Vec<Entry>,
    index: HashMap<String, usize>,
    /// Values that arrived before the variable was registered (command
    /// line, file): they are applied when the variable registers.
    presets: Vec<(String, String, CvarSource)>,
    /// `GAMEPLAY` variables to apply at the next fixed tick.
    gameplay_queue: Vec<usize>,
    /// Allows `DEV` variables. Off in the packaged game.
    pub allow_dev: bool,
    /// Startup is over: from here `RESTART` and `GAMEPLAY` wait.
    started: bool,
}

impl Default for CvarRegistry {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            index: HashMap::new(),
            presets: Vec::new(),
            gameplay_queue: Vec::new(),
            allow_dev: true,
            started: false,
        }
    }
}

impl CvarRegistry {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.index.contains_key(&normalize(name))
    }

    /// The registered names, in alphabetical order.
    pub fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.entries.iter().map(|entry| entry.desc.name.as_str()).collect();
        names.sort_unstable();
        names
    }

    /// The value a source has for a variable, whoever decides in the end.
    pub fn value_from(&self, name: &str, source: CvarSource) -> Option<&CvarValue> {
        self.entries[*self.index.get(&normalize(name))?].layers[source as usize].as_ref()
    }

    /// The type of a variable.
    pub fn kind(&self, name: &str) -> Option<&CvarKind> {
        Some(&self.entries[*self.index.get(&normalize(name))?].desc.kind)
    }

    /// Whether 0 is no limit for a variable ([`CvarZeroIsNoLimit`]).
    pub fn zero_is_no_limit(&self, name: &str) -> bool {
        self.index.get(&normalize(name)).is_some_and(|slot| self.entries[*slot].desc.zero_is_no_limit)
    }

    /// The limits of a variable.
    pub fn range(&self, name: &str) -> Option<CvarRange> {
        self.entries[*self.index.get(&normalize(name))?].desc.range
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    fn find(&self, name: &str) -> Result<usize, CvarError> {
        let name = normalize(name);
        self.index.get(&name).copied().ok_or_else(|| CvarError::Unknown { suggestions: self.suggest(&name), name })
    }

    /// Up to five similar names: same last segment, or containing the text.
    fn suggest(&self, name: &str) -> Vec<String> {
        let last = name.rsplit('.').next().unwrap_or(name);
        let mut found: Vec<String> = self
            .entries
            .iter()
            .map(|entry| &entry.desc.name)
            .filter(|candidate| candidate.contains(name) || (!last.is_empty() && candidate.rsplit('.').next() == Some(last)))
            .cloned()
            .collect();
        found.sort_unstable();
        found.truncate(5);
        found
    }
}

fn normalize(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

/// Registers a variable. The default is the value that `access` reads now.
/// A name already registered is ignored with a warning.
pub fn register_cvar(world: &mut World, mut desc: CvarDesc, access: Box<dyn CvarAccess>) {
    desc.name = normalize(&desc.name);
    let Some(default) = access.read(world) else {
        warn!("console variable '{}': cannot read its default value, skipped", desc.name);
        return;
    };
    let mut registry = world.get_resource_or_init::<CvarRegistry>();
    if registry.index.contains_key(&desc.name) {
        warn!("console variable '{}' registered twice, the second one is ignored", desc.name);
        return;
    }
    let name = desc.name.clone();
    let mut layers: [Option<CvarValue>; 6] = Default::default();
    layers[CvarSource::Default as usize] = Some(default);
    let slot = registry.entries.len();
    registry.entries.push(Entry { desc, layers, access, pending_restart: false });
    registry.index.insert(name.clone(), slot);

    // Values that arrived earlier (command line, project file).
    let mut waiting = Vec::new();
    registry.presets.retain(|(preset, value, source)| {
        if *preset == name {
            waiting.push((value.clone(), *source));
            false
        } else {
            true
        }
    });
    for (value, source) in waiting {
        if let Err(err) = set_cvar(world, &name, &value, source) {
            warn!("{err} (from {source})");
        }
    }
}

/// Sets a value from a source. The value takes effect immediately only if the
/// source is the highest among those that have one (see [`CvarApplied`]).
pub fn set_cvar(world: &mut World, name: &str, text: &str, source: CvarSource) -> Result<CvarSetReport, CvarError> {
    if source == CvarSource::Default {
        return Err(CvarError::DefaultSource);
    }
    world.resource_scope(|world, mut registry: Mut<CvarRegistry>| {
        let slot = registry.find(name)?;
        let started = registry.started;
        let allow_dev = registry.allow_dev;
        let entry = &mut registry.entries[slot];
        let name = entry.desc.name.clone();
        if entry.desc.flags.contains(CvarFlags::READ_ONLY) {
            return Err(CvarError::ReadOnly(name));
        }
        if entry.desc.flags.contains(CvarFlags::DEV) && !allow_dev {
            return Err(CvarError::DevOnly(name));
        }
        let parsed = entry.desc.kind.parse(text).map_err(|reason| CvarError::Invalid { name: name.clone(), reason })?;
        let (value, clamped) = match entry.desc.range {
            Some(range) => range.clamp(parsed),
            None => (parsed, false),
        };
        if clamped {
            warn!("console variable '{name}': {text} is outside {:?}, set to {value}", entry.desc.range);
        }
        let shown = value.to_string();
        entry.layers[source as usize] = Some(value);
        let (winner, _) = entry.effective();
        let applied = if winner != source {
            CvarApplied::Overridden(winner)
        } else {
            apply(world, &mut registry, slot, started)?
        };
        Ok(CvarSetReport { name, value: shown, clamped, applied })
    })
}

/// Removes the value of a source: the value of the highest remaining
/// source applies again (at worst the default).
pub fn reset_cvar(world: &mut World, name: &str, source: CvarSource) -> Result<CvarApplied, CvarError> {
    if source == CvarSource::Default {
        return Err(CvarError::DefaultSource);
    }
    world.resource_scope(|world, mut registry: Mut<CvarRegistry>| {
        let slot = registry.find(name)?;
        let started = registry.started;
        let entry = &mut registry.entries[slot];
        if entry.desc.flags.contains(CvarFlags::READ_ONLY) {
            return Err(CvarError::ReadOnly(entry.desc.name.clone()));
        }
        entry.layers[source as usize] = None;
        apply(world, &mut registry, slot, started)
    })
}

/// Brings the effective value of a variable into the `World`, or puts it on
/// hold if startup is over and the variable requires it.
fn apply(world: &mut World, registry: &mut CvarRegistry, slot: usize, started: bool) -> Result<CvarApplied, CvarError> {
    let flags = registry.entries[slot].desc.flags;
    if started && flags.contains(CvarFlags::RESTART) {
        let entry = &mut registry.entries[slot];
        let pending = entry.access.read(world).as_ref() != Some(entry.effective().1);
        entry.pending_restart = pending;
        return Ok(if entry.pending_restart { CvarApplied::NextRestart } else { CvarApplied::Now });
    }
    if started && flags.contains(CvarFlags::GAMEPLAY) {
        if !registry.gameplay_queue.contains(&slot) {
            registry.gameplay_queue.push(slot);
        }
        return Ok(CvarApplied::NextFixedTick);
    }
    write_effective(world, &registry.entries[slot])?;
    Ok(CvarApplied::Now)
}

/// Writes the effective value only if it differs from the current one, so
/// change detection does not fire for nothing.
fn write_effective(world: &mut World, entry: &Entry) -> Result<(), CvarError> {
    let (source, value) = entry.effective();
    if entry.access.read(world).as_ref() == Some(value) {
        return Ok(());
    }
    entry
        .access
        .write(world, value)
        .map_err(|reason| CvarError::Write { name: entry.desc.name.clone(), reason })?;
    // Without `CvarPlugin` (tests, tools) nobody is listening.
    if world.contains_resource::<Messages<CvarChanged>>() {
        world.write_message(CvarChanged { name: entry.desc.name.clone(), value: value.to_string(), source });
    }
    Ok(())
}

/// Sets a startup value (command line, file). If the variable is not
/// registered yet, the value waits for its registration; at the end
/// of startup the names never registered end up in the log.
pub fn preset_cvar(world: &mut World, name: &str, text: &str, source: CvarSource) -> Result<(), CvarError> {
    let known = world.get_resource_or_init::<CvarRegistry>().contains(name);
    if known {
        return set_cvar(world, name, text, source).map(|_| ());
    }
    world
        .resource_mut::<CvarRegistry>()
        .presets
        .push((normalize(name), text.to_owned(), source));
    Ok(())
}

/// The state of a variable.
pub fn cvar_info(world: &World, name: &str) -> Result<CvarInfo, CvarError> {
    let registry = world.resource::<CvarRegistry>();
    let slot = registry.find(name)?;
    Ok(info(world, &registry.entries[slot]))
}

/// All variables whose name starts with `prefix` (empty: all), in
/// alphabetical order.
pub fn list_cvars(world: &World, prefix: &str) -> Vec<CvarInfo> {
    let Some(registry) = world.get_resource::<CvarRegistry>() else {
        return Vec::new();
    };
    let prefix = normalize(prefix);
    let mut list: Vec<CvarInfo> = registry
        .entries
        .iter()
        .filter(|entry| entry.desc.name.starts_with(&prefix))
        .map(|entry| info(world, entry))
        .collect();
    list.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    list
}

fn info(world: &World, entry: &Entry) -> CvarInfo {
    let (source, _) = entry.effective();
    CvarInfo {
        name: entry.desc.name.clone(),
        value: entry.access.read(world).map(|value| value.to_string()),
        default: entry.layers[CvarSource::Default as usize].as_ref().map(ToString::to_string).unwrap_or_default(),
        source,
        help: entry.desc.help.clone(),
        kind: entry.desc.kind.clone(),
        flags: entry.desc.flags.names(),
        range: entry.desc.range,
        pending_restart: entry.pending_restart,
    }
}

/// End of startup: from here `RESTART` and `GAMEPLAY` wait, and the startup
/// values for never-registered names end up in the log.
pub(crate) fn finish_startup(world: &mut World) {
    let mut registry = world.resource_mut::<CvarRegistry>();
    registry.started = true;
    for (name, _, source) in std::mem::take(&mut registry.presets) {
        let suggestions = registry.suggest(&name);
        warn!("{} (from {source})", CvarError::Unknown { name, suggestions });
    }
}

/// Applies the `GAMEPLAY` variables changed since the last fixed tick.
pub(crate) fn apply_gameplay_cvars(world: &mut World) {
    world.resource_scope(|world, mut registry: Mut<CvarRegistry>| {
        for slot in std::mem::take(&mut registry.gameplay_queue) {
            if let Err(err) = write_effective(world, &registry.entries[slot]) {
                warn!("{err}");
            }
        }
    });
}
