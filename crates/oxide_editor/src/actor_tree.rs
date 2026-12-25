//! The tree of the objects of an actor: at the top of Details for an instance of the
//! level, and on the left of the window of an actor.

use crate::i18n::{tr, trf};
use crate::icons::{self, EntityIcon};
use crate::panels::details::reset_button;
use crate::ui;
use gpui::prelude::*;
use gpui::{AnyElement, App, ClickEvent, Div, MouseButton, MouseDownEvent, SharedString, Stateful, Window, div, px, rgb};
use oxide_protocol::actors::{ActorTree, ActorTreeObject, ChangedValue};
use std::rc::Rc;

pub const ROW_HEIGHT: f32 = 22.;
const INDENT: f32 = 14.;

type Click = Rc<dyn Fn(u64, &ClickEvent, &mut Window, &mut App)>;

/// What the rows do.
#[derive(Clone)]
pub struct Actions {
    pub select: Click,
    /// The values of this object go back to those of the actor.
    pub reset: Rc<dyn Fn(u64, &mut App)>,
    pub menu: Option<Rc<dyn Fn(u64, &MouseDownEvent, &mut Window, &mut App)>>,
}

/// Icon and colour of an object.
pub fn icon_of(object: &ActorTreeObject, has_children: bool, cx: &App) -> (&'static str, u32) {
    if let Some(actor) = &object.actor {
        return (crate::actors::icon(actor, cx), icons::ACTOR_COLOR);
    }
    let found: Vec<EntityIcon> = icons::detection_types(object.components.iter().cloned()).into_iter().map(|(icon, _)| icon).collect();
    let kind = icons::classify(&found, has_children);
    (kind.svg_name(), kind.color())
}

/// The names of what changed, for a tooltip: `Transform, Light: intensity`.
pub fn describe_changes(changed: &[ChangedValue]) -> String {
    let mut names: Vec<String> = Vec::new();
    for change in changed {
        let component = ui::pretty_name(change.component.rsplit("::").next().unwrap_or(&change.component));
        let field = change.field.trim_start_matches('.');
        // `overrides{speed}` is the setting `speed` of a script.
        let field = field.rsplit_once('{').map_or(field, |(_, name)| name.trim_end_matches('}'));
        let name = if field.is_empty() { component } else { format!("{component} › {}", ui::pretty_name(field)) };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

/// One object. `prefix` tells the trees apart.
pub fn row(prefix: &str, tree: &ActorTree, index: usize, selected: &[u64], label: Option<String>, actions: &Actions, cx: &App) -> Stateful<Div> {
    let object = &tree.objects[index];
    let entity = object.entity;
    let has_children = tree.objects.get(index + 1).is_some_and(|next| next.depth > object.depth);
    let (icon, color) = match index {
        0 if !tree.actor.is_empty() => (crate::actors::icon(&tree.actor, cx), icons::ACTOR_COLOR),
        _ => icon_of(object, has_children, cx),
    };
    let is_selected = selected.contains(&entity);
    let changed = (!object.changed.is_empty()).then(|| describe_changes(&object.changed));
    let (select, reset, menu) = (actions.select.clone(), actions.reset.clone(), actions.menu.clone());
    div()
        .id(SharedString::from(format!("{prefix}-{entity}")))
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(ROW_HEIGHT))
        .pl(px(8. + object.depth as f32 * INDENT))
        .pr_1()
        .text_sm()
        .cursor_pointer()
        .when(is_selected, |row| row.bg(rgb(ui::SELECTED)))
        .when(!is_selected, |row| row.hover(|row| row.bg(rgb(ui::ROW_HOVER))))
        .child(icons::icon(icon, color, 14.))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .when(object.actor.is_some() && !is_selected, |name| name.text_color(rgb(icons::ACTOR_NAME_COLOR)))
                // The objects of an actor inside: they can change, not move in the tree.
                .when(object.inside && object.actor.is_none() && !is_selected, |name| name.text_color(rgb(0xa8a8a8)))
                .child(label.unwrap_or_else(|| object.name.clone())),
        )
        .children(changed.map(|changed| {
            let hint = trf("Changed here: {values}. Click to go back to the actor's values.", &[("values", &changed)]);
            reset_button(SharedString::from(format!("{prefix}-reset-{entity}")), hint.into()).on_click(move |_, _, cx| {
                cx.stop_propagation();
                reset(entity, cx);
            })
        }))
        .on_click(move |event, window, cx| select(entity, event, window, cx))
        .when_some(menu, |row, menu| row.on_mouse_down(MouseButton::Right, move |event, window, cx| menu(entity, event, window, cx)))
}

/// The objects of the instance shown in Details: its root first, with the name of the actor.
pub fn section(tree: &ActorTree, selected: u64, cx: &App) -> AnyElement {
    use crate::session::Session;
    let name = crate::actors::label(&tree.actor).to_owned();
    let actions = Actions {
        select: Rc::new(|entity, _, _, cx| Session::global(cx).update(cx, |session, cx| session.select(Some(entity), cx))),
        reset: Rc::new(|entity, cx| Session::global(cx).update(cx, |session, cx| session.reset_actor(entity, None, cx))),
        menu: None,
    };
    let file = oxide_protocol::actors::is_actor_file(&tree.actor).then(|| tree.actor.clone());
    let source = tree.actor.clone();
    let header = div()
        .flex()
        .items_center()
        .gap_1p5()
        .px_2()
        .h(px(26.))
        .bg(rgb(ui::SECTION_BG))
        .text_sm()
        .child(icons::icon(crate::actors::icon(&tree.actor, cx), icons::ACTOR_COLOR, 15.))
        .child(
            div()
                .id("details-actor-name")
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(icons::ACTOR_NAME_COLOR))
                .child(name.clone())
                .tooltip(ui::tooltip(crate::actors::describe(&tree.actor, cx))),
        )
        .children(crate::actors::declared(&tree.actor, cx).map(|(_, place)| {
            let actor = tree.actor.clone();
            ui::tool_button("details-actor-source", tr("Open Source"), false, move |_, _, cx| crate::actors::edit(&actor, cx)).tooltip(ui::tooltip(place))
        }))
        .child(match file {
            Some(path) => ui::tool_button("details-edit-actor", tr("Edit Actor"), false, move |_, _, cx| crate::asset_actions::open_asset(&path, cx)).into_any_element(),
            None => ui::tool_button("details-actor-variant", tr("Create Variant"), false, move |_, _, cx| {
                let made = crate::actors::create_variant(&source, cx);
                crate::asset_actions::report(made, tr("Cannot create the variant"), cx);
            })
            .into_any_element(),
        });
    let rows = (0..tree.objects.len()).map(|index| row("details-actor", tree, index, &[selected], None, &actions, cx));
    div().flex().flex_col().pb_1().border_b_1().border_color(rgb(ui::BORDER)).child(header).children(rows).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_told_in_words() {
        let change = |component: &str, field: &str| ChangedValue { component: component.into(), field: field.into() };
        let text = describe_changes(&[
            change("bevy_light::point_light::PointLight", ".intensity"),
            change("oxide_tarsia::bevy_runtime::TarsiaScript", ".overrides{speed}"),
            change("oxide_runtime::primitives::Shape", ""),
        ]);
        assert_eq!(text, "Point Light › Intensity, Tarsia Script › Speed, Shape");
    }
}
