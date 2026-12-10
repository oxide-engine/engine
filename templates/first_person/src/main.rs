//! {{title}}: made from the First Person template of OxideEngine.
//!
//! The level is `Content/levels/main.scn.ron`: open it in the editor to change
//! it. The player has a `FirstPersonController` (WASD to walk, Shift to run,
//! Space to jump) and the camera a `FirstPersonCamera` (the mouse looks
//! around): both come with the engine and are set up in the level, in the
//! Details panel. Shift+F1 frees the mouse in the editor, Esc in the game
//! running on its own. Add gameplay here as components and systems.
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
