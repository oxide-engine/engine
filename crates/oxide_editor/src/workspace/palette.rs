//! La palette dei comandi (Ctrl+P): cerca ed esegue qualsiasi comando
//! dell'editor. Si disegna sopra la finestra principale; come per i menu, il
//! viewport si nasconde finché è aperta.

use gpui_component::scroll::ScrollableElement as _;
use crate::actions::{self, COMMANDS, CommandDef};
use crate::i18n::tr;
use crate::ui;
use gpui::{
    App, AppContext as _, Entity, Global, IntoElement, ParentElement as _, SharedString, Styled as _,
    Subscription, Window, div, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};

pub struct CommandPaletteState {
    open: bool,
    input: Option<(Entity<InputState>, Subscription)>,
    /// Indice evidenziato fra i risultati.
    highlighted: usize,
}

struct GlobalPalette(Entity<CommandPaletteState>);

impl Global for GlobalPalette {}

/// I comandi che corrispondono alla ricerca: tutte le parole devono comparire
/// nel nome (tradotto), nella categoria o nell'id.
pub fn matching(query: &str) -> Vec<&'static CommandDef> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    COMMANDS
        .iter()
        .filter(|command| {
            let haystack = format!("{} {} {}", tr(command.label), command.category, command.id).to_lowercase();
            words.iter().all(|word| haystack.contains(word))
        })
        .collect()
}

impl CommandPaletteState {
    pub fn init(cx: &mut App) {
        let state = cx.new(|_| Self {
            open: false,
            input: None,
            highlighted: 0,
        });
        cx.set_global(GlobalPalette(state));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalPalette>().0.clone()
    }

    pub fn is_open(cx: &App) -> bool {
        Self::global(cx).read(cx).open
    }

    pub fn toggle(cx: &mut App) {
        let state = Self::global(cx);
        state.update(cx, |state, cx| {
            state.open = !state.open;
            state.highlighted = 0;
            // La casella si ricrea all'apertura, vuota e con il focus.
            state.input = None;
            cx.notify();
        });
        cx.refresh_windows();
    }

    pub fn close(cx: &mut App) {
        if Self::is_open(cx) {
            Self::toggle(cx);
        }
    }

    fn query(&self, cx: &App) -> String {
        self.input.as_ref().map(|(input, _)| input.read(cx).value().to_string()).unwrap_or_default()
    }

    fn run(index: usize, cx: &mut App) {
        let state = Self::global(cx);
        let query = state.read(cx).query(cx);
        let found = matching(&query);
        let Some(command) = found.get(index.min(found.len().saturating_sub(1))) else { return };
        let id = command.id;
        Self::close(cx);
        actions::run(id, cx);
    }

    /// L'overlay, disegnato dalla finestra principale quando la palette è aperta.
    pub fn render(window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = Self::global(cx);
        if state.read(cx).input.is_none() {
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_placeholder(tr("Type a command…"), window, cx);
                input
            });
            let subscription = cx.subscribe(&input, |_, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let index = Self::global(cx).read(cx).highlighted;
                    Self::run(index, cx);
                }
                InputEvent::Change => Self::global(cx).update(cx, |state, cx| {
                    state.highlighted = 0;
                    cx.notify();
                }),
                _ => {}
            });
            input.update(cx, |input, cx| input.focus(window, cx));
            state.update(cx, |state, _| state.input = Some((input, subscription)));
        }
        let (input, highlighted, query) = {
            let state = state.read(cx);
            (state.input.as_ref().map(|(input, _)| input.clone()).expect("created above"), state.highlighted, state.query(cx))
        };
        let found = matching(&query);
        let highlighted = highlighted.min(found.len().saturating_sub(1));

        let mut list = div().id("palette-list").flex().flex_col().max_h(px(360.)).overflow_y_scrollbar();
        for (index, command) in found.iter().enumerate() {
            let key = actions::keystroke_for(command, cx);
            list = list.child(
                div()
                    .id(("palette-item", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(5.))
                    .cursor_pointer()
                    .when(index == highlighted, |this| this.bg(rgb(ui::SELECTED)))
                    .hover(|this| this.bg(rgb(0x2f4f70)))
                    .child(div().w(px(70.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(command.category)))
                    .child(div().flex_1().text_sm().child(tr(command.label)))
                    .children(key.map(|key| {
                        div()
                            .px_1()
                            .rounded(px(3.))
                            .border_1()
                            .border_color(rgb(0x4a4a4a))
                            .text_xs()
                            .text_color(rgb(ui::TEXT_DIM))
                            .child(SharedString::from(super::display_keystroke(&key)))
                    }))
                    .on_click(move |_, _, cx| Self::run(index, cx)),
            );
        }
        if found.is_empty() {
            list = list.child(div().px_3().py_2().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No matching command")));
        }

        // Velo che copre la finestra: un click fuori chiude la palette.
        div()
            .id("command-palette-veil")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            // Senza `items_start` il riquadro si allungherebbe fino in fondo.
            .items_start()
            .pt(px(90.))
            .bg(ui::with_alpha(0x000000, 0.35))
            .occlude()
            .on_click(|_, _, cx| Self::close(cx))
            .child(
                div()
                    .id("command-palette")
                    .w(px(560.))
                    .h_auto()
                    .flex()
                    .flex_col()
                    .bg(rgb(0x262626))
                    .border_1()
                    .border_color(rgb(0x4a4a4a))
                    .rounded(px(6.))
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .on_key_down(|event, _, cx| {
                        let state = Self::global(cx);
                        match event.keystroke.key.as_str() {
                            "escape" => Self::close(cx),
                            "down" => state.update(cx, |state, cx| {
                                state.highlighted += 1;
                                cx.notify();
                            }),
                            "up" => state.update(cx, |state, cx| {
                                state.highlighted = state.highlighted.saturating_sub(1);
                                cx.notify();
                            }),
                            _ => {}
                        }
                    })
                    .child(div().p_2().child(Input::new(&input).small()))
                    .child(list),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_every_word() {
        crate::i18n::set_language("en");
        let found: Vec<_> = matching("add light").iter().map(|command| command.id).collect();
        assert_eq!(found, ["add.directional_light", "add.point_light", "add.spot_light"]);
        assert_eq!(matching("").len(), COMMANDS.len());
    }
}
