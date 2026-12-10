//! {{title}}: made from the Landscape template of OxideEngine.
//!
//! The level is `Content/levels/main.scn.ron`: a valley
//! (`Content/terrains/valley.oxterrain`) with grass and pines, walked in
//! first person. Sculpt and paint it with the Landscape panel of the editor.
//! The player has a `FirstPersonController` (WASD to walk, Shift to run,
//! Space to jump) and the camera a `FirstPersonCamera` (the mouse looks
//! around): both come with the engine and are set up in the level. Shift+F1
//! frees the mouse in the editor, Esc in the game running on its own.
//!
//! Run it with hot-restart: `oxide-dev run .` (rebuilds and restarts on every
//! save, keeping the entities that have a `Name`).

use bevy::prelude::*;
use oxide_runtime::OxidePlugins;
use oxide_runtime::gameplay::prelude::*;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("{{title}}"))
        // No main menu: the game starts playing right away.
        .insert_resource(GameMode { start_in_menu: false, ..default() })
        .run();
}
