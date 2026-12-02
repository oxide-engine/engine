//! Gameplay Demo: raccogli tutte le monete dell'arena senza farti prendere
//! dalle guardie rosse e dal cacciatore viola. Usa tutto il gameplay framework
//! di Oxide (`oxide_runtime::gameplay`): azioni di input rimappabili, menu e
//! pausa sopra gli stati di gioco, salvataggi, navmesh e behavior tree.
//!
//! - `game.rs`: regole (movimento, monete, guardie con macchina a stati, vite);
//! - `hunter.rs`: il cacciatore (navmesh + behavior tree da RON);
//! - `level.rs`: entità del livello e camera che segue il giocatore;
//! - `input.rs`: azioni e contesti di input;
//! - `anim.rs`: il giocatore animato (manichino, macchina a stati
//!   `Content/characters/mannequin/player.oxanim`, look-at verso le minacce);
//! - `sounds.rs`: musica, passi, monete, colpi e il ronzio del cacciatore
//!   (`oxide_runtime::audio`, mixer in `Content/audio/main.oxmixer`);
//! - `ui.rs`: HUD e menu (in inglese).
//!
//! Sviluppo con hot-restart: `oxide-dev run games/gameplay_demo`.

use bevy::prelude::*;
use oxide_runtime::OxidePlugins;

mod anim;
mod combat;
mod game;
mod hunter;
mod input;
mod level;
mod sounds;
mod ui;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("Gameplay Demo"))
        .add_plugins((game::GameRulesPlugin, hunter::plugin, level::plugin, input::plugin, ui::plugin, sounds::plugin, anim::plugin))
        .run();
}
