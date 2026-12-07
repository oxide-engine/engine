//! Console variables di OxideEngine.
//!
//! Una console variable è un valore del motore o della macchina con un nome
//! stabile (`r.patina.radiance_cache`), che si imposta da file di progetto,
//! riga di comando, console dell'editor e control API. I dati della scena
//! (`RenderSettings`, i `system` di Tarsia) non sono console variables. Il
//! piano completo è in `docs/console-variables-plan.md`.
//!
//! - [`CvarPlugin`] aggiunge il registro e i suoi sistemi.
//! - [`CvarAppExt::register_cvars`] trasforma i campi di una `Resource`
//!   riflessa in variabili.
//! - [`set_cvar`], [`reset_cvar`], [`cvar_info`], [`list_cvars`],
//!   [`preset_cvar`] operano sul `World`.
//!
//! Ogni valore ricorda la sua [`CvarSource`]; vince la sorgente più alta.
//!
//! I comandi (`stat fps`, `screenshot`) sono azioni, non valori: stanno in un
//! registro a parte ([`CommandRegistry`], [`CommandAppExt::add_console_command`])
//! e [`run_console_line`] esegue una riga della console, comando o variabile.

mod commands;
mod reflected;
mod registry;
mod value;

#[cfg(test)]
mod tests;

pub use commands::{
    CommandAppExt, CommandError, CommandFn, CommandInfo, CommandRegistry, list_commands, register_command, run_console_line, split_line,
};
pub use reflected::{CvarAppExt, register_resource_cvars};
pub use registry::{
    CvarAccess, CvarApplied, CvarChanged, CvarDesc, CvarError, CvarFlags, CvarHelp, CvarInfo, CvarRegistry, CvarSetReport, CvarSkip,
    CvarSource, cvar_info, list_cvars, preset_cvar, register_cvar, reset_cvar, set_cvar,
};
pub use value::{CvarKind, CvarRange, CvarValue, IntType};

use bevy::prelude::*;

/// Il registro delle console variables e i sistemi che lo servono.
///
/// I valori di avvio ([`preset_cvar`]) si possono dare prima o dopo la
/// registrazione delle variabili; alla fine di `PostStartup` l'avvio è
/// concluso e i nomi mai registrati finiscono nel log.
pub struct CvarPlugin;

impl Plugin for CvarPlugin {
    fn build(&self, app: &mut App) {
        app.world_mut().get_resource_or_init::<CvarRegistry>();
        app.world_mut().get_resource_or_init::<CommandRegistry>();
        app.add_message::<CvarChanged>()
            .add_systems(PostStartup, registry::finish_startup)
            .add_systems(FixedFirst, registry::apply_gameplay_cvars);
    }
}

/// Elenco leggibile, una variabile per riga: nome, valore, sorgente, aiuto.
/// Lo usano la console e la CLI.
pub fn format_cvar_list(list: &[CvarInfo]) -> String {
    let width = |pick: fn(&CvarInfo) -> usize| list.iter().map(pick).max().unwrap_or(0);
    let name_width = width(|info| info.name.len());
    let value_width = width(|info| info.value.as_deref().unwrap_or("?").len());
    let source_width = width(|info| info.source.label().len());
    let mut out = String::new();
    for info in list {
        let mut source = info.source.label().to_owned();
        if info.pending_restart {
            source.push('*');
        }
        let line = format!(
            "{:name_width$}  {:value_width$}  {:source_width$}  {}",
            info.name,
            info.value.as_deref().unwrap_or("?"),
            source,
            info.help
        );
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// Le coppie `nome=valore` passate con `--set nome=valore` o
/// `--set=nome=valore`. Gli altri argomenti si ignorano.
pub fn parse_set_args(args: impl IntoIterator<Item = String>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let pair = if arg == "--set" {
            args.next()
        } else {
            arg.strip_prefix("--set=").map(str::to_owned)
        };
        if let Some((name, value)) = pair.as_deref().and_then(|pair| pair.split_once('=')) {
            out.push((name.trim().to_owned(), value.to_owned()));
        }
    }
    out
}
