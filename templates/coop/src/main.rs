//! {{title}}: made from the Co-op template of OxideEngine.
//!
//! A campfire, a dark wood, and shades that fear the light. The players carry wood to the
//! fire and have to keep it burning until dawn. The same code runs in every way of playing:
//! alone, two players on one screen, several computers with a player who hosts, and a
//! dedicated server. There is not one line in here that asks which of them it is, outside
//! the menu.
//!
//! The rules that make it so:
//!
//! - **What happens** is in `FixedUpdate`, in the set `GameplaySystems`: it runs only on the
//!   machine that decides (this one when you play alone, the host, or the server);
//! - **what it looks like** is in `Update`: it runs on every machine;
//! - **what the others see** is said once for each component, with `app.share::<T>()`;
//! - a character obeys the `PlayerInput` of the player who controls it (`ControlledBy`), never
//!   the keyboard.
//!
//! | File | What is in it |
//! |---|---|
//! | `night.rs` | the rules of the match, the sky that turns, how many nights the camp has seen |
//! | `fire.rs` | the campfire and the torches: they burn, give light, keep the shades away |
//! | `wood.rs` | the logs that lie in the wood |
//! | `hands.rs` | what a player does with E and Q: pick up, feed the fire, help, plant a torch |
//! | `health.rs` | getting hurt, falling, being helped up |
//! | `shades.rs` | where the shades come from and what they do; their mind is `Content/scripts/shade.ox` |
//! | `players.rs` | how the players look: colours, names over the heads, the logs on their back |
//! | `hud.rs` | what the HUD of each player shows |
//! | `menu.rs` | the menu: play alone, split screen, host, the list of servers, join |
//! | `servers.rs` | the addresses of your servers |

use bevy::prelude::*;
use oxide_runtime::OxidePlugins;

mod fire;
mod hands;
mod health;
mod hud;
mod menu;
mod night;
mod players;
mod servers;
mod shades;
mod wood;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("{{title}}"))
        .add_plugins((night::plugin, fire::plugin, wood::plugin, hands::plugin, health::plugin, shades::plugin))
        .add_plugins((players::plugin, hud::plugin, menu::plugin, servers::plugin))
        .run();
}

/// A number that looks like chance and is the same for the same `seed`: the step of the
/// match, for example.
fn dice(seed: u32) -> u32 {
    let mut value = seed.wrapping_mul(0x9e37_79b9) ^ 0x5bd1_e995;
    value ^= value >> 15;
    value = value.wrapping_mul(0x85eb_ca6b);
    value ^ (value >> 13)
}
