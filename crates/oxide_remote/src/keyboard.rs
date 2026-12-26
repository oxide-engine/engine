//! Who gets the keyboard: the game or the editor.
//!
//! The game window is a child of a window of another process, and
//! Windows never gives it the focus by itself. At Play the keyboard belongs to the game,
//! as in Unreal, and stays there until one clicks elsewhere in the editor, detaches
//! from the game camera (Eject) or frees the mouse.

use crate::editor::EditorState;
use crate::host_window;
use bevy::ecs::system::NonSendMarker;
use bevy::input::keyboard::KeyboardFocusLost;
use bevy::input::mouse::MouseButtonInput;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, RawHandleWrapper};

/// For how long the game takes the keyboard back after having had it: the editor
/// reactivates its window shortly after Play and after certain clicks. Past
/// this time, whoever takes it keeps it.
const INSIST_SECONDS: f32 = 1.0;

/// What is seen in this frame.
#[derive(Clone, Copy)]
struct Seen {
    /// Keyboard and mouse are for the game (Play, neither detached nor with a free mouse).
    playing: bool,
    /// Click in the game window.
    clicked: bool,
    /// Click in the editor, outside the game window.
    clicked_elsewhere: bool,
    /// The editor window that hosts the game is in the foreground.
    in_front: bool,
    /// The keyboard belongs to the game now.
    focused: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Nothing,
    /// The keyboard goes to the game.
    Take,
    /// The keyboard goes back to the editor.
    Give,
}

#[derive(Default)]
pub(crate) struct Keyboard {
    playing: bool,
    in_front: bool,
    /// The keyboard is the game's: Play asked for it or a click did.
    wanted: bool,
    insist: f32,
}

impl Keyboard {
    fn step(&mut self, seen: Seen, dt: f32) -> Step {
        let started = seen.playing && !self.playing;
        let ended = !seen.playing && self.playing;
        // Coming back to the editor from another application: whoever had the keyboard takes it again.
        let back = seen.in_front && !self.in_front;
        self.playing = seen.playing;
        self.in_front = seen.in_front;
        if ended {
            self.wanted = false;
            return if seen.focused { Step::Give } else { Step::Nothing };
        }
        // Windows leaves the keyboard to the game even when an editor field is clicked.
        if seen.clicked_elsewhere && seen.focused {
            self.wanted = false;
            return Step::Give;
        }
        if !seen.playing {
            self.wanted |= seen.clicked;
            return match seen.focused {
                false if seen.clicked => Step::Take,
                // Taken on its own by appearing (the game restarts after a compilation):
                // whoever is typing in the editor must not notice.
                true if !self.wanted => Step::Give,
                _ => Step::Nothing,
            };
        }
        self.insist = (self.insist - dt).max(0.0);
        if seen.clicked_elsewhere {
            self.wanted = false;
        }
        if started || seen.clicked {
            self.wanted = true;
        }
        if started || seen.clicked || back {
            self.insist = INSIST_SECONDS;
        }
        if !seen.in_front || seen.focused || !self.wanted {
            return Step::Nothing;
        }
        if self.insist > 0.0 {
            return Step::Take;
        }
        self.wanted = false;
        Step::Nothing
    }
}

/// `NonSendMarker`: the focus is changed from the window's thread.
#[allow(clippy::too_many_arguments)]
pub(crate) fn route(
    mut state: Option<ResMut<EditorState>>,
    time: Res<Time<Real>>,
    mut clicks: MessageReader<MouseButtonInput>,
    tool: Option<Res<crate::editor::ToolInput>>,
    window: Query<&RawHandleWrapper, With<PrimaryWindow>>,
    mut lost: MessageWriter<KeyboardFocusLost>,
    mut keyboard: Local<Keyboard>,
    mut button_was_down: Local<bool>,
    mut had_focus: Local<bool>,
    _main_thread: NonSendMarker,
) {
    let clicked = clicks
        .read_with_id()
        // A click of a tool leaves the keyboard to who has it.
        .filter(|(click, id)| click.state.is_pressed() && !tool.as_ref().is_some_and(|tool| tool.wrote_click(*id)))
        .count()
        > 0;
    let button_down = host_window::any_button_down();
    let was_down = std::mem::replace(&mut *button_was_down, button_down);
    let Some(hwnd) = window.single().ok().and_then(host_window::hwnd_of) else { return };
    let focused = host_window::is_focused(hwnd);
    // A child window does not know it has lost the focus: without this the keys
    // held pressed at that moment would stay pressed in the game.
    if std::mem::replace(&mut *had_focus, focused) && !focused {
        lost.write(KeyboardFocusLost);
    }
    let in_front = host_window::in_foreground(hwnd);
    if let Some(state) = state.as_mut().filter(|state| state.in_front != in_front) {
        state.in_front = in_front;
    }
    let seen = Seen {
        playing: state.is_some_and(|state| state.viewing_game() && !state.input_is_for_editor()),
        clicked,
        clicked_elsewhere: button_down && !was_down && host_window::cursor_on_editor(hwnd),
        in_front,
        focused,
    };
    match keyboard.step(seen, time.delta_secs()) {
        Step::Nothing => {}
        Step::Take => host_window::focus(hwnd),
        Step::Give => host_window::focus_editor(hwnd),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EDITING: Seen = Seen { playing: false, clicked: false, clicked_elsewhere: false, in_front: true, focused: false };
    const PLAYING: Seen = Seen { playing: true, ..EDITING };
    const FRAME: f32 = 0.016;

    #[test]
    fn play_gives_the_keyboard_to_the_game_and_stop_gives_it_back() {
        let mut keyboard = Keyboard::default();
        assert_eq!(keyboard.step(EDITING, FRAME), Step::Nothing);
        assert_eq!(keyboard.step(PLAYING, FRAME), Step::Take);
        // The editor reactivates its window right after Play.
        assert_eq!(keyboard.step(Seen { focused: true, ..PLAYING }, FRAME), Step::Nothing);
        assert_eq!(keyboard.step(PLAYING, FRAME), Step::Take);
        assert_eq!(keyboard.step(Seen { focused: true, ..EDITING }, FRAME), Step::Give);
    }

    #[test]
    fn a_click_elsewhere_leaves_the_keyboard_to_the_editor() {
        let mut keyboard = Keyboard::default();
        keyboard.step(PLAYING, FRAME);
        assert_eq!(keyboard.step(Seen { focused: true, clicked_elsewhere: true, ..PLAYING }, FRAME), Step::Give);
        assert_eq!(keyboard.step(PLAYING, FRAME), Step::Nothing);
        // A click in the game takes it back.
        assert_eq!(keyboard.step(Seen { clicked: true, ..PLAYING }, FRAME), Step::Take);
    }

    #[test]
    fn a_restarted_game_does_not_interrupt_typing() {
        let mut keyboard = Keyboard::default();
        assert_eq!(keyboard.step(Seen { focused: true, ..EDITING }, FRAME), Step::Give);
        assert_eq!(keyboard.step(Seen { clicked: true, ..EDITING }, FRAME), Step::Take);
        assert_eq!(keyboard.step(Seen { focused: true, ..EDITING }, FRAME), Step::Nothing);
    }

    #[test]
    fn the_game_stops_insisting() {
        let mut keyboard = Keyboard::default();
        keyboard.step(PLAYING, FRAME);
        keyboard.step(Seen { focused: true, ..PLAYING }, 2.0);
        assert_eq!(keyboard.step(PLAYING, FRAME), Step::Nothing);
    }

    #[test]
    fn coming_back_from_another_application_keeps_playing() {
        let mut keyboard = Keyboard::default();
        keyboard.step(PLAYING, FRAME);
        keyboard.step(Seen { focused: true, ..PLAYING }, 2.0);
        for _ in 0..3 {
            assert_eq!(keyboard.step(Seen { in_front: false, ..PLAYING }, 2.0), Step::Nothing);
        }
        assert_eq!(keyboard.step(PLAYING, FRAME), Step::Take);
    }
}
