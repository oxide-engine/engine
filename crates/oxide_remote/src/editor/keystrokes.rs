//! The editor shortcuts pressed with the viewport in focus.
//!
//! After a click in the viewport the keyboard belongs to the game window: without
//! this step Ctrl+Z, Del or Ctrl+S would never reach the editor.
//! Here the keys are collected in the shortcut syntax; the editor
//! reads them with the poll and translates them into its commands (also customized ones).

use super::EditorState;
use super::gizmo::GizmoDrag;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;

/// Past this number of unread keys the editor is stalled: accumulating stops.
const MAX_PENDING: usize = 32;

pub fn collect(
    mut pressed: MessageReader<KeyboardInput>,
    input: Res<super::play_view::EditorInput>,
    tool: Res<super::ToolInput>,
    drag: Res<GizmoDrag>,
    handles: Res<super::component_handles::Handles>,
    radius: Res<super::handles::RadiusHandles>,
    mut state: ResMut<EditorState>,
) {
    // Delete and Esc on a selected handle (a point of a spline) are the
    // handle's: the editor would delete or deselect the whole entity.
    let for_handle = handles.took_key();
    // In flight WASD move the camera, during a drag (gizmo or handle) Esc cancels.
    // In the game the right button is its own: Play shortcuts still apply.
    if (input.buttons.pressed(MouseButton::Right) && !state.viewing_game()) || drag.is_active() || radius.is_dragging() {
        pressed.clear();
        return;
    }
    let keys = &input.keys;
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    for (event, id) in pressed.read_with_id().filter(|(event, _)| event.state.is_pressed() && !event.repeat) {
        // A tool plays the game: its Esc is not a shortcut.
        if tool.wrote_key(id) {
            continue;
        }
        if state.keystrokes.len() < MAX_PENDING
            && let Some(text) = keystroke(event.key_code, &event.logical_key, ctrl, alt, shift)
            && !(for_handle && matches!(text.as_str(), "delete" | "escape"))
        {
            state.keystrokes.push(text);
        }
    }
}

/// The key in the editor's shortcut syntax (`ctrl-shift-z`).
fn keystroke(code: KeyCode, logical: &Key, ctrl: bool, alt: bool, shift: bool) -> Option<String> {
    // Letters follow the keyboard layout; with Ctrl or Alt the character
    // may be missing or be another one, and then the key position counts.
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
        // AZERTY: the letter written, not the position.
        assert_eq!(keystroke(KeyCode::KeyQ, &Key::Character("a".into()), true, false, false).as_deref(), Some("ctrl-a"));
        assert_eq!(keystroke(KeyCode::ControlLeft, &Key::Control, true, false, false), None);
    }
}
