//! Il registro delle console variables: nomi, sorgenti dei valori e priorità.
//!
//! Il registro non sa dove sta il valore: ogni variabile ha un [`CvarAccess`]
//! che lo legge e lo scrive nel `World`. La prima implementazione scrive nei
//! campi delle `Resource` riflesse ([`crate::reflected`]); altri registri (per
//! esempio quello di Tarsia, i cui tipi non hanno un `TypeId`) potranno
//! fornire la loro.

use crate::value::{CvarKind, CvarRange, CvarValue};
use bevy::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::fmt;

/// Da dove viene un valore. L'ordine è la priorità: vince la sorgente più alta
/// che ha un valore.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CvarSource {
    /// Il `Default` della risorsa.
    Default,
    /// Sezione `[cvars]` del file di progetto (`.oxideprj`).
    Project,
    /// Preset dei gruppi di qualità.
    Scalability,
    /// `Saved/cvars.toml`, locale alla macchina.
    User,
    /// `--set nome=valore` all'avvio.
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

/// Opzioni di una variabile: `#[reflect(@CvarFlags::DEV)]`, combinabili con
/// [`CvarFlags::with`].
#[derive(Reflect, Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub struct CvarFlags(u8);

impl CvarFlags {
    pub const NONE: Self = Self(0);
    /// Solo sviluppo: rifiutata quando [`CvarRegistry::allow_dev`] è spento
    /// (gioco pacchettizzato).
    pub const DEV: Self = Self(1);
    /// Solo lettura: statistiche, capacità della GPU.
    pub const READ_ONLY: Self = Self(2);
    /// Letta solo all'avvio: dopo l'avvio il valore si salva ma vale al
    /// prossimo avvio.
    pub const RESTART: Self = Self(4);
    /// Tocca la simulazione: dopo l'avvio un cambio vale dall'inizio del
    /// prossimo tick fisso, così la simulazione resta riproducibile.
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

/// Testo di aiuto di una variabile, in inglese come la UI dell'editor:
/// `#[reflect(@CvarHelp("Scales every trace distance."))]`. I commenti `///`
/// non si usano: servirebbe la feature `reflect_documentation`, che
/// ricompila tutto Bevy.
#[derive(Reflect, Clone, Copy, Debug)]
pub struct CvarHelp(pub &'static str);

/// Esclude un campo dalle console variables: `#[reflect(@CvarSkip)]`.
#[derive(Reflect, Clone, Copy, Debug)]
pub struct CvarSkip;

/// Legge e scrive il valore di una variabile nel `World`.
pub trait CvarAccess: Send + Sync + 'static {
    fn read(&self, world: &World) -> Option<CvarValue>;
    fn write(&self, world: &mut World, value: &CvarValue) -> Result<(), String>;
}

/// Cosa serve per registrare una variabile.
#[derive(Clone, Debug)]
pub struct CvarDesc {
    /// Nome completo, minuscolo, con i punti: `r.patina.radiance_cache`.
    pub name: String,
    pub help: String,
    pub kind: CvarKind,
    pub flags: CvarFlags,
    pub range: Option<CvarRange>,
}

struct Entry {
    desc: CvarDesc,
    /// Un valore per sorgente, indicizzato con `CvarSource as usize`.
    layers: [Option<CvarValue>; 6],
    access: Box<dyn CvarAccess>,
    /// Valore cambiato dopo l'avvio che vale solo al prossimo avvio.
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

/// Errore di un'operazione su una variabile. Il testo va all'utente (console,
/// CLI), quindi è in inglese.
#[derive(Clone, Debug, PartialEq)]
pub enum CvarError {
    Unknown { name: String, suggestions: Vec<String> },
    ReadOnly(String),
    DevOnly(String),
    Invalid { name: String, reason: String },
    /// Il default non si imposta: viene dalla risorsa.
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

/// Quando vale un valore appena impostato.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "when", content = "source", rename_all = "snake_case")]
pub enum CvarApplied {
    Now,
    /// Variabile `GAMEPLAY` dopo l'avvio.
    NextFixedTick,
    /// Variabile `RESTART` dopo l'avvio.
    NextRestart,
    /// Una sorgente più alta ha già un valore: questo resta in attesa.
    Overridden(CvarSource),
}

/// Esito di [`set_cvar`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CvarSetReport {
    pub name: String,
    pub value: String,
    /// Il valore era fuori dai limiti ed è stato portato al limite.
    pub clamped: bool,
    pub applied: CvarApplied,
}

/// Stato di una variabile, per la console, la control API e la documentazione.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CvarInfo {
    pub name: String,
    /// Valore attuale letto dal `World` (può differire da quello del registro
    /// se il codice cambia la risorsa direttamente).
    pub value: Option<String>,
    pub default: String,
    /// La sorgente che decide il valore.
    pub source: CvarSource,
    pub help: String,
    pub kind: CvarKind,
    pub flags: Vec<&'static str>,
    pub range: Option<CvarRange>,
    pub pending_restart: bool,
}

/// Notifica: il valore effettivo di una variabile è cambiato nel `World`
/// (scritto dal registro). Non scatta se il codice cambia la risorsa da sé.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct CvarChanged {
    pub name: String,
    pub value: String,
    pub source: CvarSource,
}

/// Il registro. Si usa con le funzioni libere ([`set_cvar`], [`cvar_info`]…),
/// che hanno bisogno del `World` per leggere e scrivere i valori.
#[derive(Resource)]
pub struct CvarRegistry {
    entries: Vec<Entry>,
    index: HashMap<String, usize>,
    /// Valori arrivati prima della registrazione della variabile (riga di
    /// comando, file): si applicano quando la variabile si registra.
    presets: Vec<(String, String, CvarSource)>,
    /// Variabili `GAMEPLAY` da applicare al prossimo tick fisso.
    gameplay_queue: Vec<usize>,
    /// Permette le variabili `DEV`. Spento nel gioco pacchettizzato.
    pub allow_dev: bool,
    /// L'avvio è finito: da qui `RESTART` e `GAMEPLAY` aspettano.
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

    /// I nomi registrati, in ordine alfabetico.
    pub fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.entries.iter().map(|entry| entry.desc.name.as_str()).collect();
        names.sort_unstable();
        names
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    fn find(&self, name: &str) -> Result<usize, CvarError> {
        let name = normalize(name);
        self.index.get(&name).copied().ok_or_else(|| CvarError::Unknown { suggestions: self.suggest(&name), name })
    }

    /// Fino a cinque nomi simili: stesso ultimo segmento, o che contengono il testo.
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

/// Registra una variabile. Il default è il valore che `access` legge adesso.
/// Un nome già registrato viene ignorato con un avviso.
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

    // Valori arrivati prima (riga di comando, file di progetto).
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

/// Imposta un valore da una sorgente. Il valore vale subito solo se la
/// sorgente è la più alta fra quelle che ne hanno uno (vedi [`CvarApplied`]).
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

/// Toglie il valore di una sorgente: torna a valere quello della sorgente
/// più alta rimasta (al limite il default).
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

/// Porta nel `World` il valore effettivo di una variabile, o lo mette in
/// attesa se l'avvio è finito e la variabile lo richiede.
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

/// Scrive il valore effettivo solo se è diverso da quello attuale, così il
/// change detection non scatta per niente.
fn write_effective(world: &mut World, entry: &Entry) -> Result<(), CvarError> {
    let (source, value) = entry.effective();
    if entry.access.read(world).as_ref() == Some(value) {
        return Ok(());
    }
    entry
        .access
        .write(world, value)
        .map_err(|reason| CvarError::Write { name: entry.desc.name.clone(), reason })?;
    // Senza `CvarPlugin` (test, strumenti) non c'è chi ascolta.
    if world.contains_resource::<Messages<CvarChanged>>() {
        world.write_message(CvarChanged { name: entry.desc.name.clone(), value: value.to_string(), source });
    }
    Ok(())
}

/// Imposta un valore di avvio (riga di comando, file). Se la variabile non è
/// ancora registrata, il valore aspetta la sua registrazione; alla fine
/// dell'avvio i nomi mai registrati finiscono nel log.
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

/// Lo stato di una variabile.
pub fn cvar_info(world: &World, name: &str) -> Result<CvarInfo, CvarError> {
    let registry = world.resource::<CvarRegistry>();
    let slot = registry.find(name)?;
    Ok(info(world, &registry.entries[slot]))
}

/// Tutte le variabili il cui nome comincia con `prefix` (vuoto: tutte), in
/// ordine alfabetico.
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

/// Fine dell'avvio: da qui `RESTART` e `GAMEPLAY` aspettano, e i valori di
/// avvio per nomi mai registrati finiscono nel log.
pub(crate) fn finish_startup(world: &mut World) {
    let mut registry = world.resource_mut::<CvarRegistry>();
    registry.started = true;
    for (name, _, source) in std::mem::take(&mut registry.presets) {
        let suggestions = registry.suggest(&name);
        warn!("{} (from {source})", CvarError::Unknown { name, suggestions });
    }
}

/// Applica le variabili `GAMEPLAY` cambiate dall'ultimo tick fisso.
pub(crate) fn apply_gameplay_cvars(world: &mut World) {
    world.resource_scope(|world, mut registry: Mut<CvarRegistry>| {
        for slot in std::mem::take(&mut registry.gameplay_queue) {
            if let Err(err) = write_effective(world, &registry.entries[slot]) {
                warn!("{err}");
            }
        }
    });
}
