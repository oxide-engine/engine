//! Navigation with keyboard and gamepad.
//!
//! Input comes from the gameplay framework's actions, in the `ui` context
//! (remappable like the others):
//!
//! | action | default |
//! |---|---|
//! | `ui_navigate` | arrows, d-pad, left stick |
//! | `ui_confirm` | Enter, Space, A (South) |
//! | `ui_back` | Esc, B (East) |
//! | `ui_next_tab` / `ui_prev_tab` | PageDown / PageUp, shoulders RB / LB |
//!
//! The context is on only when there is a screen with activatable widgets
//! (and one is not typing in a text field or remapping a key): its
//! high priority makes Enter and Esc not reach the game too.
//!
//! The focus is ours ([`UiFocus`]), not Bevy's `InputFocus`: so the widgets
//! of `bevy_ui_widgets` do not react twice to keys. `InputFocus` is only
//! needed while typing in a text field.

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::TextEditChange;
use bevy::ui::Checked;
use bevy::ui_widgets::{Activate, ScrollIntoView, SliderRange, SliderStep, SliderValue, ValueChange};
use oxide_gameplay::player::{LocalPlayer, PlayerState};
use oxide_gameplay::input::{ActionDef, ActionKind, ActionState, InputActionSystems, InputAppExt, InputMap, InputSource, Rebinding};
use oxide_protocol::ui::{UiAction, UiNavigate, WidgetKind};

use crate::actions::UiActionQueue;
use crate::binding::UiValue;
use crate::root::{UiRootState, UiScreen, UiWidget, active_screen};
use crate::widgets::{UiDropdown, UiFocusable, UiTabs, UiTextField, UiTextInputOf};

/// The UI's input context.
pub const UI_CONTEXT: &str = "ui";
pub const NAVIGATE: &str = "ui_navigate";
pub const CONFIRM: &str = "ui_confirm";
pub const BACK: &str = "ui_back";
pub const NEXT_TAB: &str = "ui_next_tab";
pub const PREV_TAB: &str = "ui_prev_tab";

/// The widget with focus.
#[derive(Resource, Debug, Default)]
pub struct UiFocus {
    pub entity: Option<Entity>,
    /// The focus ring is visible (after keyboard or gamepad input; a
    /// mouse click hides it).
    pub visible: bool,
    /// Focus stays inside this entity (open dropdown).
    pub scope: Option<Entity>,
    /// Root to give focus back to (screen back on top).
    pub restore_for: Option<Entity>,
    /// Root just rebuilt and address of the widget that had focus.
    pub(crate) rebuilt: Vec<(Entity, Option<Vec<usize>>)>,
}

/// Simulated navigation input (BRP `oxide.ui.navigate`, tests).
#[derive(Resource, Debug, Default)]
pub struct InjectedNav(pub Vec<UiNavigate>);

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct NavSystems;

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<UiFocus>()
        .init_resource::<InjectedNav>()
        .add_input_context(UI_CONTEXT, 30, false)
        .add_input_action(
            ActionDef::new(NAVIGATE, ActionKind::Axis2D, UI_CONTEXT)
                .bind(InputSource::ARROWS)
                .bind(InputSource::DPad)
                .bind(InputSource::LeftStick)
                .local(),
        )
        .add_input_action(
            ActionDef::new(CONFIRM, ActionKind::Button, UI_CONTEXT)
                .bind(KeyCode::Enter)
                .bind(KeyCode::NumpadEnter)
                .bind(KeyCode::Space)
                .bind(GamepadButton::South)
                .local(),
        )
        .add_input_action(ActionDef::new(BACK, ActionKind::Button, UI_CONTEXT).bind(KeyCode::Escape).bind(GamepadButton::East).local())
        .add_input_action(
            ActionDef::new(NEXT_TAB, ActionKind::Button, UI_CONTEXT).bind(KeyCode::PageDown).bind(GamepadButton::RightTrigger).local(),
        )
        .add_input_action(
            ActionDef::new(PREV_TAB, ActionKind::Button, UI_CONTEXT).bind(KeyCode::PageUp).bind(GamepadButton::LeftTrigger).local(),
        )
        .add_observer(click_focus)
        .add_observer(text_changed)
        .configure_sets(Update, NavSystems.in_set(crate::UiSystems::Input))
        .add_systems(PreUpdate, sync_context.before(InputActionSystems))
        .add_systems(Update, (manage_focus, navigate, end_text_editing).chain().in_set(NavSystems));
}

/// The `ui` context is on only when needed.
fn sync_context(world: &mut World) {
    let editing = editing_field(world).is_some();
    let listening = world.resource::<Rebinding>().is_listening();
    let wanted = !editing && !listening && active_screen(world).is_some();
    let mut map = world.resource_mut::<InputMap>();
    if map.is_context_active(UI_CONTEXT) != wanted {
        map.set_context_active(UI_CONTEXT, wanted);
    }
}

/// The text field being typed into.
pub fn editing_field(world: &World) -> Option<Entity> {
    let input = world.get_resource::<InputFocus>()?.get()?;
    world.get::<UiTextInputOf>(input).map(|of| of.0)
}

fn root_of(world: &World, entity: Entity) -> Option<Entity> {
    world.get::<UiFocusable>(entity).map(|f| f.root)
}

fn is_shown(world: &World, entity: Entity) -> bool {
    let visible = world.get::<InheritedVisibility>(entity).is_none_or(|v| v.get());
    let sized = world.get::<ComputedNode>(entity).is_none_or(|n| n.size.x > 0.0 && n.size.y > 0.0);
    visible && sized
}

/// The activatable widgets of a root (inside the scope, if any), in order.
fn candidates(world: &mut World, root: Entity, scope: Option<Entity>) -> Vec<Entity> {
    let mut query = world.query::<(Entity, &UiFocusable)>();
    let mut found: Vec<(usize, Entity)> =
        query.iter(world).filter(|(_, f)| f.root == root).map(|(e, f)| (f.order, e)).collect();
    found.sort();
    found
        .into_iter()
        .map(|(_, e)| e)
        .filter(|e| is_shown(world, *e))
        .filter(|e| scope.is_none_or(|scope| is_descendant(world, *e, scope)))
        .collect()
}

fn is_descendant(world: &World, mut entity: Entity, ancestor: Entity) -> bool {
    loop {
        if entity == ancestor {
            return true;
        }
        match world.get::<ChildOf>(entity) {
            Some(parent) => entity = parent.parent(),
            None => return false,
        }
    }
}

/// The first widget to focus: the one with `focus: true` or the first.
fn initial_focus(world: &mut World, root: Entity) -> Option<Entity> {
    let list = candidates(world, root, None);
    let autofocus = world.get::<UiRootState>(root).and_then(|s| s.document.as_ref()).and_then(|doc| {
        doc.flatten().into_iter().find(|(_, w)| w.focus).map(|(path, _)| path)
    });
    if let Some(path) = autofocus
        && let Some(entity) = list.iter().copied().find(|e| world.get::<UiWidget>(*e).is_some_and(|w| w.path == path))
    {
        return Some(entity);
    }
    list.first().copied()
}

/// Keeps focus on a valid widget of the active screen.
fn manage_focus(world: &mut World) {
    let active = active_screen(world);
    let rebuilt = std::mem::take(&mut world.resource_mut::<UiFocus>().rebuilt);
    let restore = world.resource_mut::<UiFocus>().restore_for.take();
    let current = world.resource::<UiFocus>().entity;
    let scope = world.resource::<UiFocus>().scope.filter(|s| world.get_entity(*s).is_ok());
    if scope.is_none() {
        world.resource_mut::<UiFocus>().scope = None;
    }
    let Some(active) = active else {
        if current.is_some_and(|e| world.get_entity(e).is_err()) {
            world.resource_mut::<UiFocus>().entity = None;
        }
        return;
    };
    // After a rebuild: the same widget as before.
    for (root, path) in rebuilt {
        if root != active {
            continue;
        }
        let target = path.and_then(|path| {
            let mut query = world.query::<(Entity, &UiWidget)>();
            query.iter(world).find(|(_, w)| w.root == root && w.path == path).map(|(e, _)| e)
        });
        let target = target.filter(|e| world.get::<UiFocusable>(*e).is_some()).or_else(|| initial_focus(world, root));
        world.resource_mut::<UiFocus>().entity = target;
        return;
    }
    if restore == Some(active) {
        let target = initial_focus(world, active);
        world.resource_mut::<UiFocus>().entity = target;
        return;
    }
    let valid = current.is_some_and(|e| world.get_entity(e).is_ok() && root_of(world, e) == Some(active));
    if !valid {
        let target = initial_focus(world, active);
        world.resource_mut::<UiFocus>().entity = target;
    }
}

#[derive(Default)]
struct Repeat {
    direction: Option<Dir>,
    timer: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Dir {
    fn vector(self) -> Vec2 {
        // Screen space: y towards down.
        match self {
            Dir::Up => Vec2::NEG_Y,
            Dir::Down => Vec2::Y,
            Dir::Left => Vec2::NEG_X,
            Dir::Right => Vec2::X,
        }
    }
}

const REPEAT_DELAY: f32 = 0.35;
const REPEAT_EVERY: f32 = 0.11;

/// What everybody at this machine presses in a menu: a second player has a gamepad of their
/// own, and the menus are for all.
fn pressed_by_anybody(world: &mut World) -> (Vec2, [bool; 4]) {
    let mut others = world.query::<(&PlayerState, &LocalPlayer)>();
    let first = others.iter(world).map(|(player, _)| player.number).min();
    let others = others.iter(world).filter(|(player, _)| Some(player.number) != first).map(|(_, local)| &local.actions);
    let mut axis = Vec2::ZERO;
    let mut pressed = [false; 4];
    for actions in std::iter::once(world.resource::<ActionState>()).chain(others) {
        let theirs = actions.axis2d(NAVIGATE);
        if theirs.length_squared() > axis.length_squared() {
            axis = theirs;
        }
        for (pressed, action) in pressed.iter_mut().zip([CONFIRM, BACK, NEXT_TAB, PREV_TAB]) {
            *pressed |= actions.just_pressed(action);
        }
    }
    (axis, pressed)
}

/// Reads the `ui_*` actions (and the simulated ones) and moves focus or acts.
fn navigate(world: &mut World, mut repeat: Local<Repeat>) {
    let dt = world.resource::<Time<Real>>().delta_secs();
    let mut inputs: Vec<UiNavigate> = std::mem::take(&mut world.resource_mut::<InjectedNav>().0);
    {
        let (axis, [confirm, back, next_tab, previous_tab]) = pressed_by_anybody(world);
        let direction = if axis.length() < 0.5 {
            None
        } else if axis.x.abs() > axis.y.abs() {
            Some(if axis.x > 0.0 { Dir::Right } else { Dir::Left })
        } else {
            // Actions have y towards up.
            Some(if axis.y > 0.0 { Dir::Up } else { Dir::Down })
        };
        let fire = match direction {
            None => {
                repeat.direction = None;
                false
            }
            Some(dir) if repeat.direction != Some(dir) => {
                repeat.direction = Some(dir);
                repeat.timer = REPEAT_DELAY;
                true
            }
            Some(_) => {
                repeat.timer -= dt;
                if repeat.timer <= 0.0 {
                    repeat.timer = REPEAT_EVERY;
                    true
                } else {
                    false
                }
            }
        };
        if fire && let Some(dir) = direction {
            inputs.push(match dir {
                Dir::Up => UiNavigate::Up,
                Dir::Down => UiNavigate::Down,
                Dir::Left => UiNavigate::Left,
                Dir::Right => UiNavigate::Right,
            });
        }
        if confirm {
            inputs.push(UiNavigate::Confirm);
        }
        if back {
            inputs.push(UiNavigate::Back);
        }
        if next_tab {
            inputs.push(UiNavigate::NextTab);
        }
        if previous_tab {
            inputs.push(UiNavigate::PreviousTab);
        }
    }
    for input in inputs {
        handle(world, input);
    }
}

/// A navigation input.
pub fn handle(world: &mut World, input: UiNavigate) {
    let Some(active) = active_screen(world) else { return };
    world.resource_mut::<UiFocus>().visible = true;
    let focus = world.resource::<UiFocus>().entity;
    let scope = world.resource::<UiFocus>().scope;
    match input {
        UiNavigate::Up | UiNavigate::Down | UiNavigate::Left | UiNavigate::Right => {
            let dir = match input {
                UiNavigate::Up => Dir::Up,
                UiNavigate::Down => Dir::Down,
                UiNavigate::Left => Dir::Left,
                _ => Dir::Right,
            };
            if matches!(dir, Dir::Left | Dir::Right)
                && let Some(focus) = focus
                && adjust(world, focus, if dir == Dir::Right { 1.0 } else { -1.0 })
            {
                return;
            }
            let Some(from) = focus.or_else(|| initial_focus(world, active)) else { return };
            if let Some(next) = neighbor(world, active, scope, from, dir.vector()) {
                set_focus(world, next);
            }
        }
        UiNavigate::Confirm => {
            if let Some(focus) = focus {
                confirm(world, focus);
            }
        }
        UiNavigate::Back => back(world, active),
        UiNavigate::NextTab | UiNavigate::PreviousTab => {
            let step: isize = if input == UiNavigate::NextTab { 1 } else { -1 };
            let mut query = world.query::<(Entity, &UiWidget, &UiTabs)>();
            let tabs = query
                .iter(world)
                .find(|(e, w, _)| w.root == active && is_shown(world, *e))
                .map(|(e, _, t)| (e, t.selected, t.pages.len()));
            if let Some((entity, selected, count)) = tabs
                && count > 0
            {
                let next = (selected as isize + step).rem_euclid(count as isize) as usize;
                if let Some(mut tabs) = world.get_mut::<UiTabs>(entity) {
                    tabs.selected = next;
                }
                world.resource_mut::<UiActionQueue>().change(entity, UiValue::Number(next as f64));
                // Focus does not stay on a hidden page.
                world.resource_mut::<UiFocus>().entity = None;
                world.resource_mut::<UiFocus>().restore_for = Some(active);
            }
        }
    }
}

fn set_focus(world: &mut World, entity: Entity) {
    world.resource_mut::<UiFocus>().entity = Some(entity);
    world.trigger(ScrollIntoView { entity });
}

/// Centre and half-size in physical pixels.
fn rect(world: &World, entity: Entity) -> Option<(Vec2, Vec2)> {
    let transform = world.get::<UiGlobalTransform>(entity)?;
    let size = world.get::<ComputedNode>(entity).map_or(Vec2::ZERO, |n| n.size);
    Some((transform.translation, size * 0.5))
}

/// Distance between two intervals (0 if they overlap).
fn gap(a_center: f32, a_half: f32, b_center: f32, b_half: f32) -> f32 {
    ((a_center - b_center).abs() - a_half - b_half).max(0.0)
}

/// The neighbour in the direction: forward the closest, with a penalty for
/// lateral offset.
fn neighbor(world: &mut World, root: Entity, scope: Option<Entity>, from: Entity, dir: Vec2) -> Option<Entity> {
    let (origin, half) = rect(world, from)?;
    let list = candidates(world, root, scope);
    let mut best: Option<(f32, Entity)> = None;
    for candidate in list {
        if candidate == from {
            continue;
        }
        let Some((position, other_half)) = rect(world, candidate) else { continue };
        let offset = position - origin;
        let along = offset.dot(dir);
        if along <= 1.0 {
            continue;
        }
        // Sideways: the space between the two rectangles on the other axis, so in a
        // column of rows (label on the left, control on the right of
        // different width) it goes down to the row below.
        let across = if dir.x == 0.0 {
            gap(origin.x, half.x, position.x, other_half.x)
        } else {
            gap(origin.y, half.y, position.y, other_half.y)
        };
        let score = along + across * 2.5;
        if best.is_none_or(|(s, _)| score < s) {
            best = Some((score, candidate));
        }
    }
    best.map(|(_, e)| e)
}

/// Left/right on sliders and dropdowns change the value.
fn adjust(world: &mut World, entity: Entity, direction: f32) -> bool {
    let Some(kind) = world.get::<UiWidget>(entity).map(|w| w.kind.clone()) else { return false };
    match kind {
        WidgetKind::Slider { .. } => {
            let (Some(value), Some(range)) = (world.get::<SliderValue>(entity).copied(), world.get::<SliderRange>(entity).copied()) else {
                return false;
            };
            let step = world.get::<SliderStep>(entity).map_or(0.0, |s| s.0);
            let step = if step > 0.0 { step } else { (range.end() - range.start()) / 20.0 };
            let new = range.clamp(value.0 + step * direction);
            if new != value.0 {
                world.trigger(ValueChange { source: entity, value: new, is_final: true });
            }
            true
        }
        WidgetKind::Dropdown { .. } => {
            let Some(mut dropdown) = world.get::<UiDropdown>(entity).cloned() else { return false };
            if dropdown.popup.is_some() || dropdown.options.is_empty() {
                return false;
            }
            let count = dropdown.options.len() as isize;
            let index = dropdown.index().map_or(0, |i| i as isize);
            let next = (index + direction as isize).rem_euclid(count) as usize;
            dropdown.value = dropdown.options[next].0.clone();
            let value = dropdown.value.clone();
            if let Some(mut current) = world.get_mut::<UiDropdown>(entity) {
                current.value.clone_from(&value);
            }
            world.resource_mut::<UiActionQueue>().change(entity, UiValue::Text(value));
            true
        }
        _ => false,
    }
}

/// Confirm on the focused widget: like a click.
fn confirm(world: &mut World, entity: Entity) {
    if let Some(field) = world.get::<UiTextField>(entity).copied() {
        world.resource_mut::<InputFocus>().set(field.input, bevy::input_focus::FocusCause::Navigated);
        return;
    }
    let kind = world.get::<UiWidget>(entity).map(|w| w.kind.clone());
    match kind {
        Some(WidgetKind::Toggle { .. }) => {
            let checked = world.get::<Checked>(entity).is_some();
            world.trigger(ValueChange { source: entity, value: !checked, is_final: true });
        }
        Some(WidgetKind::Slider { .. }) => {}
        _ => world.trigger(Activate { entity }),
    }
}

/// Back: closes the dropdown, then runs the screen's `on_back` or
/// closes it if it was opened by another.
fn back(world: &mut World, active: Entity) {
    if let Some(scope) = world.resource::<UiFocus>().scope {
        let mut query = world.query::<(Entity, &UiDropdown)>();
        let owner = query.iter(world).find(|(_, d)| d.popup == Some(scope)).map(|(e, _)| e);
        if let Ok(entity) = world.get_entity_mut(scope) {
            entity.despawn();
        }
        let mut focus = world.resource_mut::<UiFocus>();
        focus.scope = None;
        if let Some(owner) = owner {
            focus.entity = Some(owner);
            if let Some(mut dropdown) = world.get_mut::<UiDropdown>(owner) {
                dropdown.popup = None;
            }
        }
        return;
    }
    let on_back = world.get::<UiRootState>(active).and_then(|s| s.document.as_ref()).map(|d| d.on_back.clone()).unwrap_or_default();
    let mut queue = world.resource_mut::<UiActionQueue>();
    if !on_back.is_empty() {
        for action in on_back {
            queue.action(Some(active), action);
        }
    } else if world.get::<UiScreen>(active).is_some_and(|s| s.opened_by.is_some()) {
        world.resource_mut::<UiActionQueue>().action(Some(active), UiAction::Close);
    }
}

/// End of typing: Enter or Esc.
fn end_text_editing(world: &mut World) {
    let Some(_) = editing_field(world) else { return };
    let keys = world.resource::<ButtonInput<KeyCode>>();
    if keys.any_just_pressed([KeyCode::Enter, KeyCode::NumpadEnter, KeyCode::Escape]) {
        world.resource_mut::<InputFocus>().clear();
    }
}

/// A mouse click moves focus (without a ring).
fn click_focus(press: On<bevy::picking::events::PointerPress>, focusables: Query<(), With<UiFocusable>>, mut focus: ResMut<UiFocus>) {
    if focusables.contains(press.entity) {
        focus.entity = Some(press.entity);
        focus.visible = false;
    }
}

/// The text of a field changes while typing.
fn text_changed(
    change: On<TextEditChange>,
    inputs: Query<(&UiTextInputOf, &bevy::text::EditableText)>,
    mut queue: ResMut<UiActionQueue>,
) {
    if let Ok((of, text)) = inputs.get(change.event_target()) {
        queue.change(of.0, UiValue::Text(text.value().to_string()));
    }
}
