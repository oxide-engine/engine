//! Le scorciatoie dell'editor premute con il viewport a fuoco.
//!
//! Dopo un click nel viewport la tastiera è della finestra del gioco: senza
//! questo passaggio Ctrl+Z, Canc o Ctrl+S non arriverebbero mai all'editor.
//! Qui si raccolgono i tasti nella sintassi delle scorciatoie; l'editor li
//! legge con il poll e li traduce nei suoi comandi (anche personalizzati).

use super::EditorState;
use super::gizmo::GizmoDrag;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;

/// Oltre questo numero di tasti non letti l'editor è fermo: si smette di accumulare.
const MAX_PENDING: usize = 32;

pub fn collect(
    mut pressed: MessageReader<KeyboardInput>,
    input: Res<super::play_view::EditorInput>,
    drag: Res<GizmoDrag>,
    mut state: ResMut<EditorState>,
) {
    // In volo WASD muovono la camera, durante un trascinamento Esc annulla.
    // Nel gioco il tasto destro è suo: le scorciatoie del Play valgono lo stesso.
    if (input.buttons.pressed(MouseButton::Right) && !state.viewing_game()) || drag.is_active() {
        pressed.clear();
        return;
    }
    let keys = &input.keys;
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    for event in pressed.read().filter(|event| event.state.is_pressed() && !event.repeat) {
        if state.keystrokes.len() < MAX_PENDING
            && let Some(text) = keystroke(event.key_code, &event.logical_key, ctrl, alt, shift)
        {
            state.keystrokes.push(text);
        }
    }
}

/// Il tasto nella sintassi delle scorciatoie dell'editor (`ctrl-shift-z`).
fn keystroke(code: KeyCode, logical: &Key, ctrl: bool, alt: bool, shift: bool) -> Option<String> {
    // Le lettere seguono il layout della tastiera; con Ctrl o Alt il carattere
    // può mancare o essere un altro, e allora vale la posizione del tasto.
    let typed = match logical {
        Key::Character(text) if text.len() == 1 && text.as_bytes()[0].is_ascii_alphanumeric() => Some(text.to_lowercase()),
        _ => None,
    };
    let name = match typed {
        Some(text) => text,
        None => named(code)?,
    };
    let mut text = String::new();
    for (pressed, prefix) in [(ctrl, "ctrl-"), (alt, "alt-"), (shift, "shift-")] {
        if pressed {
            text.push_str(prefix);
        }
    }
    text.push_str(&name);
    Some(text)
}

fn named(code: KeyCode) -> Option<String> {
    Some(
        match code {
            KeyCode::Delete => "delete",
            KeyCode::Backspace => "backspace",
            KeyCode::Escape => "escape",
            KeyCode::Space => "space",
            KeyCode::Tab => "tab",
            KeyCode::Enter => "enter",
            KeyCode::Home => "home",
            KeyCode::End => "end",
            other => {
                // "KeyZ" → z, "Digit4" → 4, "F2" → f2.
                let text = format!("{other:?}");
                let short = text.strip_prefix("Key").or_else(|| text.strip_prefix("Digit"));
                return match short {
                    Some(short) if short.len() == 1 => Some(short.to_lowercase()),
                    _ if text.len() <= 3 && text.starts_with('F') && text[1..].parse::<u8>().is_ok() => Some(text.to_lowercase()),
                    _ => None,
                };
            }
        }
        .to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keystrokes_use_the_editor_syntax() {
        let dead = Key::Character("\u{1a}".into());
        assert_eq!(keystroke(KeyCode::KeyZ, &dead, true, false, true).as_deref(), Some("ctrl-shift-z"));
        assert_eq!(keystroke(KeyCode::Delete, &Key::Delete, false, false, false).as_deref(), Some("delete"));
        assert_eq!(keystroke(KeyCode::F2, &Key::F2, false, false, false).as_deref(), Some("f2"));
        assert_eq!(keystroke(KeyCode::Digit4, &Key::Character("4".into()), false, true, false).as_deref(), Some("alt-4"));
        // AZERTY: la lettera scritta, non la posizione.
        assert_eq!(keystroke(KeyCode::KeyQ, &Key::Character("a".into()), true, false, false).as_deref(), Some("ctrl-a"));
        assert_eq!(keystroke(KeyCode::ControlLeft, &Key::Control, true, false, false), None);
    }
}
