//! Azioni di input del gioco (rimappabili) → `PlayerIntent` e comandi del
//! flusso.
//!
//! | azione | contesto | default |
//! |---|---|---|
//! | `move` | gameplay | WASD, frecce, levetta sinistra, croce |
//! | `jump` | gameplay | Spazio, A (South) |
//! | `pause` | gameplay | Esc, Start |
//! | `restart` | gameplay | R, Select |
//! | `confirm` | menu | Invio, Spazio, A (South) |
//! | `back` | menu | Esc, B (East), Start |
//! | `quick_save` / `quick_load` | system | F5 / F9 |
//!
//! Il contesto "gameplay" è attivo solo in partita, "menu" fuori; "system"
//! sempre. I binding si rimappano dal menu di pausa e si salvano in
//! `%LOCALAPPDATA%\Gameplay Demo\input.ron`.

use bevy::prelude::*;
use oxide_runtime::gameplay::prelude::*;

use crate::game::{GameSet, PlayerIntent};

/// Lo slot del salvataggio rapido (F5 / F9).
pub const QUICK_SLOT: &str = "quick";

pub fn plugin(app: &mut App) {
    app.add_input_context("system", 20, true)
        .add_input_context("menu", 10, true)
        .add_input_context("gameplay", 0, false)
        .add_input_action(
            ActionDef::new("move", ActionKind::Axis2D, "gameplay")
                .bind(InputSource::WASD)
                .bind(InputSource::ARROWS)
                .bind(InputSource::LeftStick)
                .bind(InputSource::DPad),
        )
        .add_input_action(ActionDef::new("jump", ActionKind::Button, "gameplay").bind(KeyCode::Space).bind(GamepadButton::South))
        .add_input_action(ActionDef::new("pause", ActionKind::Button, "gameplay").bind(KeyCode::Escape).bind(GamepadButton::Start))
        .add_input_action(ActionDef::new("restart", ActionKind::Button, "gameplay").bind(KeyCode::KeyR).bind(GamepadButton::Select))
        .add_input_action(
            ActionDef::new("confirm", ActionKind::Button, "menu")
                .bind(KeyCode::Enter)
                .bind(KeyCode::Space)
                .bind(GamepadButton::South),
        )
        .add_input_action(
            ActionDef::new("back", ActionKind::Button, "menu")
                .bind(KeyCode::Escape)
                .bind(GamepadButton::East)
                .bind(GamepadButton::Start),
        )
        .add_input_action(ActionDef::new("quick_save", ActionKind::Button, "system").bind(KeyCode::F5))
        .add_input_action(ActionDef::new("quick_load", ActionKind::Button, "system").bind(KeyCode::F9))
        .add_systems(Update, (sync_contexts, read_input).chain().in_set(GameSet::Input));
}

/// In partita vale il contesto "gameplay", altrimenti "menu".
/// Il tasto che ha cambiato stato (Esc, Invio) non agisce anche nel contesto
/// nuovo: le azioni appena attivate aspettano che venga rilasciato.
fn sync_contexts(state: Res<State<GameState>>, mut map: ResMut<InputMap>) {
    let playing = *state.get() == GameState::Playing;
    if map.is_context_active("gameplay") != playing {
        map.set_context_active("gameplay", playing);
        map.set_context_active("menu", !playing);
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
    if rebinding.is_listening() {
        return;
    }
    match state.get() {
        GameState::Playing => {
            if actions.just_pressed("pause") {
                flow.write(GameFlow::Pause);
            }
            if actions.just_pressed("restart") {
                flow.write(GameFlow::StartMatch);
            }
        }
        GameState::Paused if actions.just_pressed("back") => {
            flow.write(GameFlow::Resume);
        }
        GameState::MainMenu if actions.just_pressed("confirm") => {
            flow.write(GameFlow::StartMatch);
        }
        GameState::MatchOver => {
            if actions.just_pressed("confirm") {
                flow.write(GameFlow::StartMatch);
            } else if actions.just_pressed("back") {
                flow.write(GameFlow::ToMenu);
            }
        }
        _ => {}
    }
    if actions.just_pressed("quick_save") && matches!(state.get(), GameState::Playing | GameState::Paused) {
        saves.write(SaveRequest::Save { slot: QUICK_SLOT.into(), label: "Quick save".into() });
    }
    if actions.just_pressed("quick_load") {
        saves.write(SaveRequest::load(QUICK_SLOT));
    }
}
