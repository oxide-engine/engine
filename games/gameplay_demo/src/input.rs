//! Input actions of the game (remappable). What moves the hero (`move`, `jump`,
//! `interact`) is read by the rules from the `PlayerInput` of who plays it; here there
//! are the commands of this machine: pause, new match, saves.
//!
//! | action | context | default |
//! |---|---|---|
//! | `move` | gameplay | WASD, arrows, left stick, d-pad |
//! | `jump` | gameplay | Space, A (South) |
//! | `interact` | gameplay | E, X (West) |
//! | `pause` | gameplay | Esc, Start |
//! | `restart` | gameplay | R, Select |
//! | `quick_save` / `quick_load` | system | F5 / F9 |
//!
//! The "gameplay" context is active only in a match, "system" always. The menus
//! are driven by the UI (`oxide_ui`, context `ui`: arrows, Enter, Esc, gamepad).
//! The bindings are remapped from Settings > Controls and saved in
//! `%LOCALAPPDATA%\Gameplay Demo\input.ron`.

use bevy::prelude::*;
use oxide_runtime::gameplay::prelude::*;

use crate::game::GameSet;

/// The quick save slot (F5 / F9).
pub const QUICK_SLOT: &str = "quick";

pub fn plugin(app: &mut App) {
    app.add_systems(Update, (sync_contexts, read_input).chain().in_set(GameSet::Input));
}

/// What can be pressed; also without the systems that read the keys (tests).
pub fn actions(app: &mut App) {
    app.add_input_context("system", 20, true)
        .add_input_context("gameplay", 0, false)
        .add_input_action(
            ActionDef::new("move", ActionKind::Axis2D, "gameplay")
                .bind(InputSource::WASD)
                .bind(InputSource::ARROWS)
                .bind(InputSource::LeftStick)
                .bind(InputSource::DPad),
        )
        .add_input_action(ActionDef::new("jump", ActionKind::Button, "gameplay").bind(KeyCode::Space).bind(GamepadButton::South))
        .add_input_action(ActionDef::new("interact", ActionKind::Button, "gameplay").bind(KeyCode::KeyE).bind(GamepadButton::West))
        .add_input_action(ActionDef::new("pause", ActionKind::Button, "gameplay").bind(KeyCode::Escape).bind(GamepadButton::Start).local())
        .add_input_action(ActionDef::new("restart", ActionKind::Button, "gameplay").bind(KeyCode::KeyR).bind(GamepadButton::Select).local())
        .add_input_action(ActionDef::new("quick_save", ActionKind::Button, "system").bind(KeyCode::F5).local())
        .add_input_action(ActionDef::new("quick_load", ActionKind::Button, "system").bind(KeyCode::F9).local());
}

/// The "gameplay" context applies only in a match. The key that changed
/// state (Esc) does not also act in the new context: the newly activated actions
/// wait for it to be released.
fn sync_contexts(state: Res<State<GameState>>, mut map: ResMut<InputMap>) {
    let playing = *state.get() == GameState::Playing;
    if map.is_context_active("gameplay") != playing {
        map.set_context_active("gameplay", playing);
    }
}

fn read_input(
    actions: Res<ActionState>,
    state: Res<State<GameState>>,
    rebinding: Res<Rebinding>,
    mut flow: MessageWriter<GameFlow>,
    mut saves: MessageWriter<SaveRequest>,
) {
    if rebinding.is_listening() {
        return;
    }
    if *state.get() == GameState::Playing {
        if actions.just_pressed("pause") {
            flow.write(GameFlow::Pause);
        }
        if actions.just_pressed("restart") {
            flow.write(GameFlow::StartMatch);
        }
    }
    if actions.just_pressed("quick_save") && matches!(state.get(), GameState::Playing | GameState::Paused) {
        saves.write(SaveRequest::Save { slot: QUICK_SLOT.into(), label: "Quick save".into() });
    }
    if actions.just_pressed("quick_load") {
        saves.write(SaveRequest::load(QUICK_SLOT));
    }
}
