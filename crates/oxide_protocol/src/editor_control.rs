//! Controllo esterno dell'editor: lo usano la CLI (`oxide editor …`) e gli
//! agenti AI per pilotare l'editor senza mouse.
//!
//! L'editor ascolta JSON-RPC 2.0 su HTTP in `127.0.0.1`, sulla porta scelta
//! all'avvio, e la pubblica in un file di discovery ([`discovery_path`]).
//! Ogni richiesta è `{"jsonrpc":"2.0","id":…,"method":…,"params":…}`.
//!
//! I metodi sono elencati in [`methods`]; i parametri sono oggetti JSON e sono
//! descritti accanto a ogni costante. `editor.help` restituisce lo stesso
//! elenco a runtime.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Va incrementato a ogni modifica incompatibile dei metodi di controllo.
pub const CONTROL_VERSION: u32 = 1;

/// Variabile d'ambiente con cui si fissa la porta del server di controllo.
/// Senza, l'editor sceglie una porta libera.
pub const ENV_CONTROL_PORT: &str = "OXIDE_EDITOR_CONTROL_PORT";

/// Contenuto del file di discovery.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Discovery {
    pub pid: u32,
    pub port: u16,
    pub control_version: u32,
}

/// `%LOCALAPPDATA%\OxideEngine\editor-control.json`. Con più editor aperti
/// vince l'ultimo avviato; la CLI accetta anche `--port`.
pub fn discovery_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("OxideEngine").join("editor-control.json"))
}

pub mod methods {
    /// Elenco dei metodi con i loro parametri.
    pub const HELP: &str = "editor.help";
    /// Stato generale: gioco, simulazione, scena, selezione, finestre.
    pub const STATUS: &str = "editor.status";
    /// Le finestre dell'editor con i pannelli che contengono.
    pub const WINDOWS: &str = "editor.windows";
    /// `{ "path"?: string, "window"?: "main" | id | panel }` → PNG della finestra.
    pub const SCREENSHOT: &str = "editor.screenshot";
    /// Chiude l'editor salvando il layout.
    pub const QUIT: &str = "editor.quit";

    /// `{ "panel": "viewport" | "outliner" | "details" | "output_log" }`.
    pub const PANEL_SHOW: &str = "panel.show";
    /// `{ "panel", "x"?, "y"? }`: stacca il pannello in una finestra flottante
    /// (coordinate schermo in pixel fisici).
    pub const PANEL_FLOAT: &str = "panel.float";
    /// `{ "panel", "window"?: "main" | id, "next_to"?: panel,
    ///   "zone"?: "center" | "left" | "right" | "top" | "bottom" }`.
    pub const PANEL_DOCK: &str = "panel.dock";
    /// `{ "panel" }`: chiude il pannello, come la X della sua scheda.
    pub const PANEL_CLOSE: &str = "panel.close";
    pub const LAYOUT_RESET: &str = "layout.reset";
    /// Apre o chiude il cassetto dell'Output Log (come un click sul pulsante
    /// della barra di stato). Se l'Output Log è nel layout, lo mostra lì.
    pub const DRAWER_OUTPUT_LOG_TOGGLE: &str = "drawer.output_log.toggle";
    /// `{ "fraction": 0..1 }`: altezza del cassetto rispetto alla finestra
    /// (poi limitata a 120 px minimo e all'80% massimo).
    pub const DRAWER_OUTPUT_LOG_SET_HEIGHT: &str = "drawer.output_log.set_height";
    /// Come il pulsante "Dock in Layout" del cassetto: l'Output Log torna nel
    /// dock, sotto il viewport.
    pub const DRAWER_OUTPUT_LOG_DOCK: &str = "drawer.output_log.dock";
    /// `{ "window": <id> | <panel>, "x"?, "y"? }`: come rilasciare una
    /// finestra flottante trascinata fino al punto `x, y` dello schermo (pixel
    /// fisici; senza, il centro della finestra principale). I suoi pannelli si
    /// agganciano lì e la finestra si chiude.
    pub const WINDOW_DROP: &str = "window.drop";

    /// Entità del mondo di gioco (id, nome, genitore).
    pub const ENTITIES: &str = "entity.list";
    /// `{ "entity": id | null }` oppure `{ "name": string }`.
    pub const SELECT: &str = "entity.select";
    /// `{ "entity": id }` → componenti con i valori.
    pub const COMPONENTS: &str = "entity.components";
    /// `{ "entity", "component", "path", "value" }`: come l'inspector, con
    /// annulla. `path` è un percorso reflect, per esempio `.translation.x`.
    pub const SET_FIELD: &str = "entity.set_field";

    pub const UNDO: &str = "edit.undo";
    pub const REDO: &str = "edit.redo";
    /// `{ "paused": bool }`.
    pub const SIMULATION: &str = "sim.set_paused";
    /// `{ "mode": "translate" | "rotate" | "scale" }`.
    pub const GIZMO: &str = "gizmo.set_mode";
    pub const RESTART_GAME: &str = "game.restart";
    /// `{ "method", "params"? }`: chiamata BRP grezza al gioco.
    pub const BRP: &str = "game.brp";

    /// `{ "path" }`.
    pub const SCENE_SAVE: &str = "scene.save";
    /// `{ "path" }`.
    pub const SCENE_LOAD: &str = "scene.load";

    /// `{ "since"?: index, "limit"?: n, "min_level"?: "trace"…"error" }`.
    pub const LOG: &str = "log.read";
    pub const LOG_CLEAR: &str = "log.clear";

    /// Tutti i metodi, nell'ordine in cui `editor.help` li elenca.
    pub const ALL: &[(&str, &str)] = &[
        (HELP, "{}"),
        (STATUS, "{}"),
        (WINDOWS, "{}"),
        (SCREENSHOT, r#"{ "path"?: string, "window"?: "main" | <id> | <panel> }"#),
        (QUIT, "{}"),
        (PANEL_SHOW, r#"{ "panel": "viewport" | "outliner" | "details" | "output_log" }"#),
        (PANEL_FLOAT, r#"{ "panel", "x"?: px, "y"?: px }"#),
        (PANEL_DOCK, r#"{ "panel", "window"?: "main" | <id>, "next_to"?: <panel>, "zone"?: "center" | "left" | "right" | "top" | "bottom" }"#),
        (PANEL_CLOSE, r#"{ "panel": <panel> }"#),
        (LAYOUT_RESET, "{}"),
        (DRAWER_OUTPUT_LOG_TOGGLE, "{}"),
        (DRAWER_OUTPUT_LOG_SET_HEIGHT, r#"{ "fraction": number }"#),
        (DRAWER_OUTPUT_LOG_DOCK, "{}"),
        (WINDOW_DROP, r#"{ "window": <id> | <panel>, "x"?: px, "y"?: px }"#),
        (ENTITIES, "{}"),
        (SELECT, r#"{ "entity": <id> | null } | { "name": string }"#),
        (COMPONENTS, r#"{ "entity": <id> }"#),
        (SET_FIELD, r#"{ "entity": <id>, "component": <type path>, "path": ".translation.x", "value": <json> }"#),
        (UNDO, "{}"),
        (REDO, "{}"),
        (SIMULATION, r#"{ "paused": bool }"#),
        (GIZMO, r#"{ "mode": "translate" | "rotate" | "scale" }"#),
        (RESTART_GAME, "{}"),
        (BRP, r#"{ "method": string, "params"?: <json> }"#),
        (SCENE_SAVE, r#"{ "path": string }"#),
        (SCENE_LOAD, r#"{ "path": string }"#),
        (LOG, r#"{ "since"?: <index>, "limit"?: n, "min_level"?: "trace" | "debug" | "info" | "warn" | "error" }"#),
        (LOG_CLEAR, "{}"),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_names_are_unique() {
        let mut names: Vec<_> = methods::ALL.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len());
    }
}
