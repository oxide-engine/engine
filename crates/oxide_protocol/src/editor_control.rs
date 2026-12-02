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
///
/// - 2: Play-In-Editor, Add, duplica/elimina/copia/incolla, selezione
///   multipla, rinomina, cambio di genitore, componenti, filtro
///   dell'Outliner, snap, modi di vista, statistiche, comandi e scorciatoie.
pub const CONTROL_VERSION: u32 = 2;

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

    /// Nessun parametro: Play-In-Editor (salva la scena e la fa partire).
    pub const PLAY_START: &str = "play.start";
    /// Nessun parametro: ferma il Play e rimette la scena com'era.
    pub const PLAY_STOP: &str = "play.stop";
    /// `{ "kind": "empty" | "cube" | "sphere" | "plane" | "cylinder" | "capsule"
    ///   | "directional_light" | "point_light" | "spot_light" | "camera",
    ///   "parent"?: id }`.
    pub const ENTITY_CREATE: &str = "entity.create";
    /// `{ "entities"?: [id] }` (senza: la selezione).
    pub const ENTITY_DUPLICATE: &str = "entity.duplicate";
    pub const ENTITY_DELETE: &str = "entity.delete";
    pub const ENTITY_COPY: &str = "entity.copy";
    /// Nessun parametro: incolla quanto copiato con `entity.copy`.
    pub const ENTITY_PASTE: &str = "entity.paste";
    /// `{ "entity", "name" }`.
    pub const ENTITY_RENAME: &str = "entity.rename";
    /// `{ "entities": [id], "parent": id | null }`.
    pub const ENTITY_REPARENT: &str = "entity.reparent";
    /// `{ "entities": [id] }`: selezione multipla (l'ultima è la principale).
    pub const SELECT_MANY: &str = "entity.select_many";
    /// `{ "entity"?: id, "component": type path }` → valore di default inserito.
    pub const COMPONENT_ADD: &str = "component.add";
    /// `{ "entity"?: id, "component": type path }`.
    pub const COMPONENT_REMOVE: &str = "component.remove";
    /// `{ "filter"?: string }`: i componenti aggiungibili.
    pub const COMPONENT_TYPES: &str = "component.types";
    /// `{ "text": string }`: il filtro di ricerca dell'Outliner.
    pub const OUTLINER_FILTER: &str = "outliner.filter";
    /// `{ "translate"?: m | null, "rotate"?: deg | null, "scale"?: n | null }`.
    pub const VIEWPORT_SNAP: &str = "viewport.snap";
    /// `{ "mode": "lit" | "unlit" | "wireframe" }`.
    pub const VIEWPORT_VIEW_MODE: &str = "viewport.view_mode";
    /// Nessun parametro: FPS, tempo di frame, entità.
    pub const VIEWPORT_STATS: &str = "viewport.stats";
    /// Nessun parametro: i comandi dell'editor con le scorciatoie in vigore.
    pub const COMMANDS: &str = "command.list";
    /// `{ "command": id }`: esegue un comando come da menu o palette.
    pub const COMMAND_RUN: &str = "command.run";
    /// `{ "open"?: bool }`: apre o chiude la palette dei comandi.
    pub const COMMAND_PALETTE: &str = "command.palette";
    /// `{ "command": id, "keystroke": "ctrl-shift-d" | "" | null }`: null
    /// torna alla predefinita, "" toglie la scorciatoia.
    pub const KEYBINDING_SET: &str = "keybinding.set";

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
        (PLAY_START, "{}"),
        (PLAY_STOP, "{}"),
        (ENTITY_CREATE, r#"{ "kind": "cube" | "sphere" | ..., "parent"?: <id> }"#),
        (ENTITY_DUPLICATE, r#"{ "entities"?: [<id>] }"#),
        (ENTITY_DELETE, r#"{ "entities"?: [<id>] }"#),
        (ENTITY_COPY, r#"{ "entities"?: [<id>] }"#),
        (ENTITY_PASTE, "{}"),
        (ENTITY_RENAME, r#"{ "entity": <id>, "name": string }"#),
        (ENTITY_REPARENT, r#"{ "entities": [<id>], "parent": <id> | null }"#),
        (SELECT_MANY, r#"{ "entities": [<id>] }"#),
        (COMPONENT_ADD, r#"{ "entity"?: <id>, "component": <type path> }"#),
        (COMPONENT_REMOVE, r#"{ "entity"?: <id>, "component": <type path> }"#),
        (COMPONENT_TYPES, r#"{ "filter"?: string }"#),
        (OUTLINER_FILTER, r#"{ "text": string }"#),
        (VIEWPORT_SNAP, r#"{ "translate"?: m | null, "rotate"?: deg | null, "scale"?: n | null }"#),
        (VIEWPORT_VIEW_MODE, r#"{ "mode": "lit" | "unlit" | "wireframe" }"#),
        (VIEWPORT_STATS, "{}"),
        (COMMANDS, "{}"),
        (COMMAND_RUN, r#"{ "command": <id from command.list> }"#),
        (COMMAND_PALETTE, r#"{ "open"?: bool }"#),
        (KEYBINDING_SET, r#"{ "command": <id>, "keystroke": "ctrl-shift-d" | "" | null }"#),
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
