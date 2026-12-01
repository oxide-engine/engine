//! Gameplay Demo: raccogli tutte le monete dell'arena senza farti prendere dai
//! nemici rossi. Creato con `oxide-dev new` dal template di OxideEngine.
//!
//! - `game.rs`: regole (movimento, collisioni, monete, nemici, vittoria e sconfitta);
//! - `level.rs`: entità del livello e camera che segue il giocatore;
//! - `input.rs`: tastiera e gamepad;
//! - `ui.rs`: punteggio e messaggi.
//!
//! Sviluppo con hot-restart: `oxide-dev run games/gameplay_demo`.

use bevy::prelude::*;
use oxide_runtime::OxidePlugins;

mod game;
mod input;
mod level;
mod ui;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("Gameplay Demo"))
        .add_plugins((game::GameRulesPlugin, level::plugin, input::plugin, ui::plugin))
        .run();
}
