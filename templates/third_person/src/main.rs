//! {{title}}: made from the Third Person template of OxideEngine.
//!
//! The level is `Content/levels/main.scn.ron`: open it in the editor to change
//! it. The player is the Mannequin with a `ThirdPersonController` (WASD to
//! walk, Shift to run, Space to jump) and the camera has a
//! `ThirdPersonCamera` (the mouse orbits, the wheel zooms): both come with
//! the engine and are set up in the level, in the Details panel. This code
//! only adds what is specific to this game:
//!
//! - [`player`]: the Mannequin's animation follows the character controller;
//! - [`rotator`]: the spinning cube (an example of a game component);
//! - [`stroller`]: the Mannequin that strolls around the campfire;
//! - the standard main menu and pause menu (`Content/ui/screens/*.oxui`, to
//!   change with the UI Editor): the game starts from the menu, Esc pauses.
//!
//! Run it with hot-restart: `oxide-dev run .` (rebuilds and restarts on every
//! save, keeping the entities that have a `Name`).

use bevy::prelude::*;
use oxide_runtime::OxidePlugins;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::ui::prelude::*;

mod player;
mod rotator;
mod stroller;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("{{title}}"))
        .add_plugins((player::plugin, rotator::plugin, stroller::plugin))
        .insert_resource(StandardScreens { hud: None, match_over: None, ..default() })
        .add_input_context("gameplay", 0, true)
        .add_input_action(ActionDef::new("pause", ActionKind::Button, "gameplay").bind(KeyCode::Escape).bind(GamepadButton::Start))
        .add_systems(Update, pause_on_escape)
        .run();
}

/// In a match, the `pause` action (Esc, Start) opens the pause menu.
fn pause_on_escape(actions: Res<ActionState>, state: Res<State<GameState>>, mut flow: MessageWriter<GameFlow>) {
    if *state.get() == GameState::Playing && actions.just_pressed("pause") {
        flow.write(GameFlow::Pause);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn systems_have_no_access_conflicts() {
        use bevy::prelude::*;
        IntoSystem::into_system(super::pause_on_escape).initialize(&mut World::new());
    }
}
