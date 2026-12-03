//! A chi va la tastiera: al gioco o all'editor.
//!
//! La finestra del gioco è figlia di una finestra di un altro processo, e
//! Windows non le passa mai il focus da solo. A Play la tastiera è del gioco,
//! come in Unreal, e ci resta finché non si clicca altrove nell'editor, ci si
//! stacca dalla camera del gioco (Eject) o si libera il mouse.

use crate::editor::EditorState;
use crate::host_window;
use bevy::ecs::system::NonSendMarker;
use bevy::input::keyboard::KeyboardFocusLost;
use bevy::input::mouse::MouseButtonInput;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, RawHandleWrapper};

/// Per quanto il gioco si riprende la tastiera dopo averla avuta: l'editor
/// riattiva la sua finestra poco dopo il Play e dopo certi click. Passato
/// questo tempo, chi la prende la tiene.
const INSIST_SECONDS: f32 = 1.0;

/// Cosa si vede in questo frame.
#[derive(Clone, Copy)]
struct Seen {
    /// Tastiera e mouse sono per il gioco (Play, né staccati né a mouse libero).
    playing: bool,
    /// Click nella finestra del gioco.
    clicked: bool,
    /// Click nell'editor, fuori dalla finestra del gioco.
    clicked_elsewhere: bool,
    /// La finestra dell'editor che ospita il gioco è in primo piano.
    in_front: bool,
    /// La tastiera è del gioco adesso.
    focused: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Nothing,
    /// La tastiera va al gioco.
    Take,
    /// La tastiera torna all'editor.
    Give,
}

#[derive(Default)]
pub(crate) struct Keyboard {
    playing: bool,
    in_front: bool,
    /// La tastiera tocca al gioco: lo ha chiesto il Play o un click.
    wanted: bool,
    insist: f32,
}

impl Keyboard {
    fn step(&mut self, seen: Seen, dt: f32) -> Step {
        let started = seen.playing && !self.playing;
        let ended = !seen.playing && self.playing;
        // Si torna all'editor da un'altra applicazione: chi aveva la tastiera la riprende.
        let back = seen.in_front && !self.in_front;
        self.playing = seen.playing;
        self.in_front = seen.in_front;
        if ended {
            self.wanted = false;
            return if seen.focused { Step::Give } else { Step::Nothing };
        }
        // Windows lascia la tastiera al gioco anche quando si clicca un campo dell'editor.
        if seen.clicked_elsewhere && seen.focused {
            self.wanted = false;
            return Step::Give;
        }
        if !seen.playing {
            self.wanted |= seen.clicked;
            return match seen.focused {
                false if seen.clicked => Step::Take,
                // Presa da sola comparendo (il gioco riparte dopo una compilazione):
                // chi sta scrivendo nell'editor non deve accorgersene.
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

/// `NonSendMarker`: il focus si cambia dal thread della finestra.
#[allow(clippy::too_many_arguments)]
pub(crate) fn route(
    state: Option<Res<EditorState>>,
    time: Res<Time<Real>>,
    mut clicks: MessageReader<MouseButtonInput>,
    window: Query<&RawHandleWrapper, With<PrimaryWindow>>,
    mut lost: MessageWriter<KeyboardFocusLost>,
    mut keyboard: Local<Keyboard>,
    mut button_was_down: Local<bool>,
    mut had_focus: Local<bool>,
    _main_thread: NonSendMarker,
) {
    let clicked = clicks.read().filter(|click| click.state.is_pressed()).count() > 0;
    let button_down = host_window::any_button_down();
    let was_down = std::mem::replace(&mut *button_was_down, button_down);
    let Some(hwnd) = window.single().ok().and_then(host_window::hwnd_of) else { return };
    let focused = host_window::is_focused(hwnd);
    // Una finestra figlia non sa di aver perso il focus: senza questo i tasti
    // tenuti premuti in quel momento resterebbero premuti nel gioco.
    if std::mem::replace(&mut *had_focus, focused) && !focused {
        lost.write(KeyboardFocusLost);
    }
    let seen = Seen {
        playing: state.is_some_and(|state| state.viewing_game() && !state.input_is_for_editor()),
        clicked,
        clicked_elsewhere: button_down && !was_down && host_window::cursor_on_editor(hwnd),
        in_front: host_window::in_foreground(hwnd),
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
        // L'editor riattiva la sua finestra subito dopo il Play.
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
        // Un click nel gioco la riprende.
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
