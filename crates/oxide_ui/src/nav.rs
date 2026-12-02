//! Navigazione con tastiera e gamepad.
//!
//! L'input arriva dalle azioni del gameplay framework, nel contesto `ui`
//! (rimappabili come le altre):
//!
//! | azione | default |
//! |---|---|
//! | `ui_navigate` | frecce, croce, levetta sinistra |
//! | `ui_confirm` | Invio, Spazio, A (South) |
//! | `ui_back` | Esc, B (East) |
//! | `ui_next_tab` / `ui_prev_tab` | PagGiù / PagSu, dorsali RB / LB |
//!
//! Il contesto è acceso solo quando c'è una schermata con widget attivabili
//! (e non si sta scrivendo in un campo di testo né rimappando un tasto): la
//! sua priorità alta fa sì che Invio ed Esc non arrivino anche al gioco.
//!
//! Il focus è nostro ([`UiFocus`]), non `InputFocus` di Bevy: così i widget
//! di `bevy_ui_widgets` non reagiscono due volte ai tasti. `InputFocus` serve
//! solo mentre si scrive in un campo di testo.

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::TextEditChange;
use bevy::ui::Checked;
use bevy::ui_widgets::{Activate, ScrollIntoView, SliderRange, SliderStep, SliderValue, ValueChange};
use oxide_gameplay::input::{ActionDef, ActionKind, ActionState, InputActionSystems, InputAppExt, InputMap, InputSource, Rebinding};
use oxide_protocol::ui::{UiAction, UiNavigate, WidgetKind};

use crate::actions::UiActionQueue;
use crate::binding::UiValue;
use crate::root::{UiRootState, UiScreen, UiWidget, active_screen};
use crate::widgets::{UiDropdown, UiFocusable, UiTabs, UiTextField, UiTextInputOf};

/// Il contesto di input della UI.
pub const UI_CONTEXT: &str = "ui";
pub const NAVIGATE: &str = "ui_navigate";
pub const CONFIRM: &str = "ui_confirm";
pub const BACK: &str = "ui_back";
pub const NEXT_TAB: &str = "ui_next_tab";
pub const PREV_TAB: &str = "ui_prev_tab";

/// Il widget col focus.
#[derive(Resource, Debug, Default)]
pub struct UiFocus {
    pub entity: Option<Entity>,
    /// L'anello del focus si vede (dopo un input di tastiera o gamepad; un
    /// click del mouse lo nasconde).
    pub visible: bool,
    /// Il focus resta dentro questa entità (tendina aperta).
    pub scope: Option<Entity>,
    /// Radice a cui ridare il focus (schermata tornata in cima).
    pub restore_for: Option<Entity>,
    /// Radice appena ricostruita e indirizzo del widget che aveva il focus.
    pub(crate) rebuilt: Vec<(Entity, Option<Vec<usize>>)>,
}

/// Input di navigazione simulato (BRP `oxide.ui.navigate`, test).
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
                .bind(InputSource::LeftStick),
        )
        .add_input_action(
            ActionDef::new(CONFIRM, ActionKind::Button, UI_CONTEXT)
                .bind(KeyCode::Enter)
                .bind(KeyCode::NumpadEnter)
                .bind(KeyCode::Space)
                .bind(GamepadButton::South),
        )
        .add_input_action(ActionDef::new(BACK, ActionKind::Button, UI_CONTEXT).bind(KeyCode::Escape).bind(GamepadButton::East))
        .add_input_action(
            ActionDef::new(NEXT_TAB, ActionKind::Button, UI_CONTEXT).bind(KeyCode::PageDown).bind(GamepadButton::RightTrigger),
        )
        .add_input_action(
            ActionDef::new(PREV_TAB, ActionKind::Button, UI_CONTEXT).bind(KeyCode::PageUp).bind(GamepadButton::LeftTrigger),
        )
        .add_observer(click_focus)
        .add_observer(text_changed)
        .configure_sets(Update, NavSystems.in_set(crate::UiSystems::Input))
        .add_systems(PreUpdate, sync_context.before(InputActionSystems))
        .add_systems(Update, (manage_focus, navigate, end_text_editing).chain().in_set(NavSystems));
}

/// Il contesto `ui` è acceso solo quando serve.
fn sync_context(world: &mut World) {
    let editing = editing_field(world).is_some();
    let listening = world.resource::<Rebinding>().is_listening();
    let wanted = !editing && !listening && active_screen(world).is_some();
    let mut map = world.resource_mut::<InputMap>();
    if map.is_context_active(UI_CONTEXT) != wanted {
        map.set_context_active(UI_CONTEXT, wanted);
    }
}

/// Il campo di testo in cui si sta scrivendo.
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

/// I widget attivabili di una radice (dentro lo scope, se c'è), in ordine.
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

/// Il primo widget da mettere a fuoco: quello con `focus: true` o il primo.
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

/// Tiene il focus su un widget valido della schermata attiva.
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
    // Dopo una ricostruzione: lo stesso widget di prima.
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
        // Spazio dello schermo: y verso il basso.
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

/// Legge le azioni `ui_*` (e quelle simulate) e muove il focus o agisce.
fn navigate(world: &mut World, mut repeat: Local<Repeat>) {
    let dt = world.resource::<Time<Real>>().delta_secs();
    let mut inputs: Vec<UiNavigate> = std::mem::take(&mut world.resource_mut::<InjectedNav>().0);
    {
        let actions = world.resource::<ActionState>();
        let axis = actions.axis2d(NAVIGATE);
        let direction = if axis.length() < 0.5 {
            None
        } else if axis.x.abs() > axis.y.abs() {
            Some(if axis.x > 0.0 { Dir::Right } else { Dir::Left })
        } else {
            // Le azioni hanno y verso l'alto.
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
        if actions.just_pressed(CONFIRM) {
            inputs.push(UiNavigate::Confirm);
        }
        if actions.just_pressed(BACK) {
            inputs.push(UiNavigate::Back);
        }
        if actions.just_pressed(NEXT_TAB) {
            inputs.push(UiNavigate::NextTab);
        }
        if actions.just_pressed(PREV_TAB) {
            inputs.push(UiNavigate::PreviousTab);
        }
    }
    for input in inputs {
        handle(world, input);
    }
}

/// Un input di navigazione.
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
                // Il focus non resta su una pagina nascosta.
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

/// Centro e mezza dimensione in pixel fisici.
fn rect(world: &World, entity: Entity) -> Option<(Vec2, Vec2)> {
    let transform = world.get::<UiGlobalTransform>(entity)?;
    let size = world.get::<ComputedNode>(entity).map_or(Vec2::ZERO, |n| n.size);
    Some((transform.translation, size * 0.5))
}

/// Distanza fra due intervalli (0 se si sovrappongono).
fn gap(a_center: f32, a_half: f32, b_center: f32, b_half: f32) -> f32 {
    ((a_center - b_center).abs() - a_half - b_half).max(0.0)
}

/// Il vicino nella direzione: avanti il più vicino, con penalità per lo
/// scostamento laterale.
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
        // Di lato: lo spazio fra i due rettangoli sull'altro asse, così in una
        // colonna di righe (etichetta a sinistra, controllo a destra di
        // larghezza diversa) si scende alla riga sotto.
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

/// Sinistra/destra su slider e dropdown cambiano il valore.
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

/// Conferma sul widget col focus: come un click.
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

/// Indietro: chiude la tendina, poi esegue `on_back` della schermata o la
/// chiude se è stata aperta da un'altra.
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

/// Fine della scrittura: Invio o Esc.
fn end_text_editing(world: &mut World) {
    let Some(_) = editing_field(world) else { return };
    let keys = world.resource::<ButtonInput<KeyCode>>();
    if keys.any_just_pressed([KeyCode::Enter, KeyCode::NumpadEnter, KeyCode::Escape]) {
        world.resource_mut::<InputFocus>().clear();
    }
}

/// Un click col mouse sposta il focus (senza anello).
fn click_focus(press: On<bevy::picking::events::PointerPress>, focusables: Query<(), With<UiFocusable>>, mut focus: ResMut<UiFocus>) {
    if focusables.contains(press.entity) {
        focus.entity = Some(press.entity);
        focus.visible = false;
    }
}

/// Il testo di un campo cambia mentre si scrive.
fn text_changed(
    change: On<TextEditChange>,
    inputs: Query<(&UiTextInputOf, &bevy::text::EditableText)>,
    mut queue: ResMut<UiActionQueue>,
) {
    if let Ok((of, text)) = inputs.get(change.event_target()) {
        queue.change(of.0, UiValue::Text(text.value().to_string()));
    }
}
