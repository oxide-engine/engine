//! Console variables of OxideEngine.
//!
//! A console variable is an engine or machine value with a stable
//! name (`r.patina.radiance_cache`), set from the project file,
//! command line, editor console and control API. Scene data
//! (`RenderSettings`, Tarsia's `system`s) are not console variables. The
//! full plan is in `docs/console-variables-plan.md`.
//!
//! - [`CvarPlugin`] adds the registry and its systems.
//! - [`CvarAppExt::register_cvars`] turns the fields of a reflected
//!   `Resource` into variables.
//! - [`set_cvar`], [`reset_cvar`], [`cvar_info`], [`list_cvars`],
//!   [`preset_cvar`] operate on the `World`.
//!
//! Every value remembers its [`CvarSource`]; the highest source wins.
//!
//! Commands (`stat fps`, `screenshot`) are actions, not values: they live in a
//! separate registry ([`CommandRegistry`], [`CommandAppExt::add_console_command`])
//! and [`run_console_line`] runs a console line, command or variable.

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
    CvarAccess, CvarApplied, CvarChanged, CvarDesc, CvarError, CvarFlags, CvarHelp, CvarInfo, CvarName, CvarRegistry, CvarSetReport, CvarSkip,
    CvarSource, CvarZeroIsNoLimit, cvar_info, list_cvars, preset_cvar, register_cvar, reset_cvar, set_cvar,
};
pub use value::{CvarKind, CvarRange, CvarValue, IntType};

use bevy::prelude::*;

/// The console variables registry and the systems that serve it.
///
/// Startup values ([`preset_cvar`]) can be given before or after the
/// registration of the variables; at the end of `PostStartup` startup is
/// over and the names never registered end up in the log.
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

/// Readable list, one variable per line: name, value, source, help.
/// Used by the console and the CLI.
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

/// The `name=value` pairs passed with `--set name=value` or
/// `--set=name=value`. Other arguments are ignored.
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
