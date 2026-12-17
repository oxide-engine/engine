//! {{title}}: made from the Third Person template of OxideEngine.
//!
//! The level is `Content/levels/main.scn.ron`: open it in the editor to change
//! it. The player is the Mannequin with a `ThirdPersonController` (WASD to
//! walk, Shift to run, Space to jump) and the camera has a `Cameraman` (the
//! mouse orbits, the wheel zooms; it also looks from above and walks the
//! player where you click): both come with the engine and are set up in the
//! level, in the Details panel. This code only adds what is specific to this
//! game:
//!
//! - [`player`]: the Mannequin's animation follows the character controller;
//! - [`rotator`]: the spinning cube (an example of a game component);
//! - [`stroller`]: the Mannequin that strolls around the campfire;
//! - the standard main menu and pause menu (`Content/ui/screens/*.oxui`, to
//!   change with the UI Editor): the game starts from the menu, Esc pauses;
//! - Tab switches the Cameraman's view: behind the player, from above, point
//!   and click.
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
        .add_input_action(ActionDef::new("camera_view", ActionKind::Button, "gameplay").bind(KeyCode::Tab).bind(GamepadButton::North))
        .add_systems(Update, (pause_on_escape, switch_camera_view.in_set(GameplaySystems)))
        .run();
}

/// In a match, the `pause` action (Esc, Start) opens the pause menu.
fn pause_on_escape(actions: Res<ActionState>, state: Res<State<GameState>>, mut flow: MessageWriter<GameFlow>) {
    if *state.get() == GameState::Playing && actions.just_pressed("pause") {
        flow.write(GameFlow::Pause);
    }
}

/// The `camera_view` action (Tab, gamepad North) moves the camera to the next
/// view, with the Cameraman's smooth transition.
fn switch_camera_view(actions: Res<ActionState>, cameras: Query<&Cameraman>, mut commands: MessageWriter<CameramanCommand>) {
    if !actions.just_pressed("camera_view") {
        return;
    }
    let Some(camera) = cameras.iter().next() else { return };
    let next = match camera.mode {
        CameraMode::ThirdPerson => CameraMode::TopDown,
        CameraMode::TopDown => CameraMode::PointAndClick,
        CameraMode::PointAndClick => CameraMode::ThirdPerson,
    };
    commands.write(CameramanCommand::mode(next));
}

#[cfg(test)]
mod tests {
    #[test]
    fn systems_have_no_access_conflicts() {
        use bevy::prelude::*;
        IntoSystem::into_system(super::pause_on_escape).initialize(&mut World::new());
        IntoSystem::into_system(super::switch_camera_view).initialize(&mut World::new());
    }
}
