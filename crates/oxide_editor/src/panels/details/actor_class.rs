//! What Details asks about actors: the icon of one, chosen among those there are, and
//! the actor of a Player Start.

use super::DetailsPanel;
use crate::i18n::tr;
use crate::reflect::Field;
use crate::session::Session;
use gpui::prelude::*;
use gpui::{AnyElement, Context, SharedString};
use gpui_component::Sizable as _;
use gpui_component::button::Button;
use gpui_component::menu::DropdownMenu as _;
use oxide_protocol::actors::ActorEntry;
use serde_json::json;

pub const CLASS: &str = "oxide_runtime::actors::ActorClass";

/// The Player Start, and the field with the actor it makes the player from.
pub const PLAYER_START: &str = "oxide_gameplay::flow::PlayerStart";

/// The names an actor can choose its icon from, with what they are called.
fn choices() -> [(&'static str, SharedString); 14] {
    [
        ("", tr("Automatic")),
        ("character", tr("Character")),
        ("player-third-person", tr("Third Person Player")),
        ("player-first-person", tr("First Person Player")),
        ("door", tr("Door")),
        ("platform", tr("Platform")),
        ("jump-pad", tr("Jump Pad")),
        ("pickup", tr("Pickup")),
        ("trigger", tr("Trigger")),
        ("turret", tr("Turret")),
        ("light", tr("Light")),
        ("camera", tr("Camera")),
        ("effect", tr("Effect")),
        ("sound", tr("Sound")),
    ]
}

impl DetailsPanel {
    pub(super) fn actor_icon(&mut self, entity: u64, field: &Field, current: &str, cx: &mut Context<Self>) -> AnyElement {
        let label = choices().into_iter().find(|(name, _)| *name == current).map_or_else(|| SharedString::from(current.to_owned()), |(_, label)| label);
        let (panel, field, checked) = (cx.entity().downgrade(), field.clone(), current.to_owned());
        Button::new(SharedString::from(format!("{entity}|{CLASS}|icon")))
            .icon(crate::icons::component(crate::icons::actor_icon(current)))
            .label(SharedString::from(format!("{label} ▾")))
            .xsmall()
            .dropdown_menu(move |mut menu, _, _| {
                for (name, label) in choices() {
                    let (panel, field) = (panel.clone(), field.clone());
                    let item = crate::context_menu::item(crate::icons::actor_icon(name), label, None).checked(name == checked);
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        let _ = panel.update(cx, |this, cx| this.write(entity, CLASS, &field, json!(name), cx));
                    }));
                }
                menu
            })
            .into_any_element()
    }

    /// The actors of the project and the engine's characters.
    pub(super) fn player_actor(&mut self, entity: u64, field: &Field, current: &str, cx: &mut Context<Self>) -> AnyElement {
        let actors: Vec<ActorEntry> =
            Session::global(cx).read(cx).actors.iter().filter(|entry| entry.error.is_none() && (!entry.engine || entry.category == "Characters")).cloned().collect();
        let label = if current.is_empty() { tr("The one in the level") } else { SharedString::from(crate::actors::label(current).to_owned()) };
        let (panel, field, checked) = (cx.entity().downgrade(), field.clone(), current.to_owned());
        Button::new(SharedString::from(format!("{entity}|{PLAYER_START}|actor")))
            .icon(crate::icons::component(crate::actors::icon(current, cx)))
            .label(SharedString::from(format!("{label} ▾")))
            .xsmall()
            .tooltip(tr("The actor the player is made from when a match starts. Without one, the player already in the level comes here."))
            .dropdown_menu(move |mut menu, _, _| {
                let choose = |actor: String| {
                    let (panel, field) = (panel.clone(), field.clone());
                    move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
                        let _ = panel.update(cx, |this, cx| this.write(entity, PLAYER_START, &field, json!(actor), cx));
                    }
                };
                menu = menu.item(crate::context_menu::item("player-start", tr("The one in the level"), None).checked(checked.is_empty()).on_click(choose(String::new())));
                for engine in [false, true] {
                    let mut some = actors.iter().filter(|entry| entry.engine == engine).peekable();
                    if some.peek().is_some() {
                        menu = menu.separator();
                    }
                    for entry in some {
                        let item = crate::context_menu::item(crate::icons::actor_icon(&entry.icon), entry.label.clone(), None).checked(entry.actor == checked);
                        menu = menu.item(item.on_click(choose(entry.actor.clone())));
                    }
                }
                menu
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_choice_has_its_icon() {
        for (name, _) in super::choices().into_iter().skip(1) {
            assert_ne!(crate::icons::actor_icon(name), "actor", "{name}");
        }
    }
}
