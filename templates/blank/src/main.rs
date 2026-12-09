//! {{title}}: made from the Blank template of OxideEngine.
//!
//! The game starts from its level, `Content/levels/main.scn.ron` (a camera, a
//! sun and the sky): build the world in the editor, and add gameplay here as
//! components and systems. A component with
//! `#[derive(Component, Reflect)] #[reflect(Component, Default)]` shows up in
//! the editor's Add Component menu and is saved in levels.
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
