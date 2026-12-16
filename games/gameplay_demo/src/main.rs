//! Gameplay Demo: collect all the coins of the arena without being caught
//! by the red guards and the purple hunter. It uses the whole gameplay framework
//! of Oxide (`oxide_runtime::gameplay`): remappable input actions, menus and
//! pause over the game states, saves, navmesh and behavior tree.
//!
//! - `game.rs`: rules (movement, coins, guards with state machine, lives);
//! - `hunter.rs`: the hunter (navmesh + behavior tree from RON);
//! - `level.rs`: level entities and the camera that follows the player;
//! - `input.rs`: input actions and contexts;
//! - `anim.rs`: the animated player (mannequin, state machine
//!   `Content/characters/mannequin/player.oxanim`, look-at towards threats);
//! - `sounds.rs`: music, footsteps, coins, hits and the hunter's hum
//!   (`oxide_runtime::audio`, mixer in `Content/audio/main.oxmixer`);
//! - `ui.rs`: HUD and menus (in English).
//!
//! Development with hot-restart: `oxide-dev run games/gameplay_demo`.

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
