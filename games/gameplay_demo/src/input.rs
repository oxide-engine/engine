//! Tastiera e gamepad → `PlayerIntent`.
//!
//! - Movimento: WASD o frecce; levetta sinistra o croce direzionale.
//! - Nuova partita: R o Invio; A (South) o Start sul gamepad.

use bevy::prelude::*;

use crate::game::{GameSet, PlayerIntent, ScriptedInput};

/// Sotto questa inclinazione la levetta conta come ferma.
const DEAD_ZONE: f32 = 0.15;

pub fn plugin(app: &mut App) {
    app.add_systems(Update, read_input.in_set(GameSet::Input));
}

fn read_input(
    keys: Res<ButtonInput<KeyCode>>,
    gamepads: Query<&Gamepad>,
    mut scripted: ResMut<ScriptedInput>,
    mut intent: ResMut<PlayerIntent>,
) {
    let mut movement = Vec2::ZERO;
    let pressed = |codes: [KeyCode; 2]| codes.iter().any(|code| keys.pressed(*code));
    if pressed([KeyCode::KeyA, KeyCode::ArrowLeft]) {
        movement.x -= 1.0;
    }
    if pressed([KeyCode::KeyD, KeyCode::ArrowRight]) {
        movement.x += 1.0;
    }
    if pressed([KeyCode::KeyW, KeyCode::ArrowUp]) {
        movement.y += 1.0;
    }
    if pressed([KeyCode::KeyS, KeyCode::ArrowDown]) {
        movement.y -= 1.0;
    }
    let mut restart = keys.just_pressed(KeyCode::KeyR) || keys.just_pressed(KeyCode::Enter);

    for gamepad in &gamepads {
        let stick = gamepad.left_stick();
        if stick.length() > DEAD_ZONE {
            movement += stick;
        }
        let dpad = [
            (GamepadButton::DPadLeft, Vec2::NEG_X),
            (GamepadButton::DPadRight, Vec2::X),
            (GamepadButton::DPadUp, Vec2::Y),
            (GamepadButton::DPadDown, Vec2::NEG_Y),
        ];
        for (button, direction) in dpad {
            if gamepad.pressed(button) {
                movement += direction;
            }
        }
        restart |= gamepad.just_pressed(GamepadButton::South) || gamepad.just_pressed(GamepadButton::Start);
    }

    movement += scripted.movement;
    if scripted.restart {
        restart = true;
        scripted.restart = false;
    }

    intent.movement = movement.clamp_length_max(1.0);
    // Una richiesta resta valida finché le regole non la consumano.
    intent.restart |= restart;
}
