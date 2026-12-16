//! Input actions of the game (remappable) → `PlayerIntent` and flow
//! commands.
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

use crate::game::{GameSet, PlayerIntent};

/// The quick save slot (F5 / F9).
pub const QUICK_SLOT: &str = "quick";

pub fn plugin(app: &mut App) {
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
        .add_input_action(ActionDef::new("pause", ActionKind::Button, "gameplay").bind(KeyCode::Escape).bind(GamepadButton::Start))
        .add_input_action(ActionDef::new("restart", ActionKind::Button, "gameplay").bind(KeyCode::KeyR).bind(GamepadButton::Select))
        .add_input_action(ActionDef::new("quick_save", ActionKind::Button, "system").bind(KeyCode::F5))
        .add_input_action(ActionDef::new("quick_load", ActionKind::Button, "system").bind(KeyCode::F9))
        .add_systems(Update, (sync_contexts, read_input).chain().in_set(GameSet::Input));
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
    mut intent: ResMut<PlayerIntent>,
    mut flow: MessageWriter<GameFlow>,
    mut saves: MessageWriter<SaveRequest>,
) {
    intent.movement = actions.axis2d("move");
    intent.jump = actions.just_pressed("jump");
    intent.interact = actions.just_pressed("interact");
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
