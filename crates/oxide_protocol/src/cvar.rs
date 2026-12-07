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
}

/// Argomento con cui si imposta una console variable all'avvio del gioco:
/// `--set nome=valore`, anche ripetuto.
pub const ARG_SET: &str = "--set";
