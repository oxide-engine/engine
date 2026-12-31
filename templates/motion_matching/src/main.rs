//! {{title}}: made from the Motion Matching template of OxideEngine.
//!
//! The level is `Content/levels/main.scn.ron`: open it in the editor to change it. The player
//! and the walkers are Actors (`Content/characters/*.oxactor`). Neither has transitions between
//! a walk and a run: their graphs (`*.oxanim`, open one in the animation editor) look in some
//! minutes of movement for the pose that goes where the character goes.
//!
//! The player has a `ThirdPersonController`, its camera a `Cameraman`: both come with the
//! engine. This code only adds what is specific to this game:
//!
//! - [`crouch`]: C goes down and up again. It asks the animation for the parts with a tag;
//! - [`walker`]: people who walk around, each one in their own way.
//!
//! In the editor, during Play, turn on Show > Motion Paths: white is where a character wants to
//! go, orange is where its animation takes it.
//!
//! Run it with hot-restart: `oxide-dev run .` (rebuilds and restarts on every save, keeping the
//! entities that have a `Name`).

use bevy::prelude::*;
use oxide_runtime::OxidePlugins;
use oxide_runtime::gameplay::prelude::*;

mod crouch;
mod walker;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("{{title}}"))
        .add_plugins((crouch::plugin, walker::plugin))
        // No main menu: the game starts playing right away.
        .insert_resource(GameMode { start_in_menu: false, ..default() })
        .run();
}
