//! Widget actions (click, value changes) and binding updates.
//!
//! Interactions end up in a queue ([`UiActionQueue`]) that an exclusive
//! system empties: it writes values into the game's data (bindings with `write`)
//! and runs the document's actions (game flow, saves, screens,
//! remapping, language, events for the game).

use bevy::prelude::*;
use oxide_gameplay::flow::GameFlow;
use oxide_gameplay::input::{InjectedInput, InputMap, Rebinding};
use oxide_gameplay::save::SaveRequest;
use oxide_protocol::ui::{BindTarget, UiAction};

use crate::assets::StringTableAsset;
use crate::binding::{self, Source, UiValue};
use crate::locale::{Localization, localize};
use crate::root::{UiCovered, UiRoot, UiRootState, UiScreen, UiWidget, layers};
use crate::settings::{GameSettings, SaveSettingsRequest};
use crate::widgets::{UiBindings, apply_condition, apply_value};

/// An `Event(name)` action of a document: for the game's code. It arrives
/// both as a message and as an event (observer).
#[derive(Message, Event, Clone, Debug, PartialEq)]
pub struct UiEvent {
    pub name: String,
    /// The widget that generated it (if any) and its root.
    pub widget: Option<Entity>,
    pub root: Option<Entity>,
    /// The widget's `id`.
    pub id: String,
}

#[derive(Debug, Clone)]
enum Queued {
    Click(Entity),
    Change(Entity, UiValue),
    Action { root: Option<Entity>, widget: Option<Entity>, action: UiAction },
}

/// Interactions to process.
#[derive(Resource, Default)]
pub struct UiActionQueue {
    queue: Vec<Queued>,
}

impl UiActionQueue {
    /// A click on a widget: its `on_click` actions.
    pub fn click(&mut self, widget: Entity) {
        self.queue.push(Queued::Click(widget));
    }

    /// A value changed by the user: bindings to write and `on_change`.
    pub fn change(&mut self, widget: Entity, value: UiValue) {
        self.queue.push(Queued::Change(widget, value));
    }

    /// Any action, in the context of a root.
    pub fn action(&mut self, root: Option<Entity>, action: UiAction) {
        self.queue.push(Queued::Action { root, widget: None, action });
    }

    /// Closes a screen.
    pub fn close(&mut self, root: Entity) {
        self.action(Some(root), UiAction::Close);
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

/// The actions of a widget.
#[derive(Component, Clone, Debug, Default)]
pub struct UiActions {
    pub click: Vec<UiAction>,
    pub change: Vec<UiAction>,
}

/// The input bindings as they were at startup (for `ResetBindings`).
#[derive(Resource, Clone)]
pub struct DefaultBindings(pub oxide_gameplay::input::SavedBindings);

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<UiActionQueue>()
        .add_message::<UiEvent>()
        // Before `load_bindings` (PostStartup): the game's bindings, not the saved ones.
        .add_systems(Startup, |mut commands: Commands, map: Res<InputMap>| {
            commands.insert_resource(DefaultBindings(map.bindings()));
        })
        .add_systems(Update, run_queue.in_set(crate::UiSystems::Input).after(crate::nav::NavSystems))
        // Also after the PostUpdate systems (changes coming from the widgets' observers).
        .add_systems(PostUpdate, run_queue.in_set(crate::UiSystems::Build).before(crate::build::build_dirty));
}

fn run_queue(world: &mut World) {
    for _ in 0..4 {
        let queue = std::mem::take(&mut world.resource_mut::<UiActionQueue>().queue);
        if queue.is_empty() {
            return;
        }
        for item in queue {
            match item {
                Queued::Click(widget) => {
                    let actions = world.get::<UiActions>(widget).map(|a| a.click.clone()).unwrap_or_default();
                    run_actions(world, widget, actions);
                }
                Queued::Change(widget, value) => {
                    write_bindings(world, widget, &value);
                    let actions = world.get::<UiActions>(widget).map(|a| a.change.clone()).unwrap_or_default();
                    run_actions(world, widget, actions);
                }
                Queued::Action { root, widget, action } => {
                    if let Err(err) = run_action(world, root, widget, &action) {
                        warn!("ui: {action:?}: {err}");
                    }
                }
            }
        }
    }
}

fn run_actions(world: &mut World, widget: Entity, actions: Vec<UiAction>) {
    let root = world.get::<UiWidget>(widget).map(|w| w.root);
    for action in actions {
        if let Err(err) = run_action(world, root, Some(widget), &action) {
            warn!("ui: {action:?}: {err}");
        }
    }
}

/// The widget's write bindings receive the value.
fn write_bindings(world: &mut World, widget: Entity, value: &UiValue) {
    let Some(root) = world.get::<UiWidget>(widget).map(|w| w.root) else { return };
    let targets: Vec<Source> = world
        .get::<UiBindings>(widget)
        .map(|b| {
            b.0.iter()
                .filter(|slot| slot.binding.write && slot.binding.to == BindTarget::Value)
                .filter_map(|slot| slot.source.clone())
                .collect()
        })
        .unwrap_or_default();
    for source in targets {
        if let Err(err) = binding::write(world, &source, root, value) {
            warn!("ui: binding {}{}: {err}", source.type_name, source.field);
        }
    }
    // The value is already in the widget: no need to reread it.
    if let Some(mut bindings) = world.get_mut::<UiBindings>(widget) {
        for slot in &mut bindings.0 {
            if slot.binding.write {
                slot.last = Some(value.clone());
            }
        }
    }
}

/// Runs an action.
pub fn run_action(world: &mut World, root: Option<Entity>, widget: Option<Entity>, action: &UiAction) -> Result<(), String> {
    match action {
        UiAction::StartMatch => flow(world, GameFlow::StartMatch),
        UiAction::Pause => flow(world, GameFlow::Pause),
        UiAction::Resume => flow(world, GameFlow::Resume),
        UiAction::TogglePause => flow(world, GameFlow::TogglePause),
        UiAction::ToMenu => flow(world, GameFlow::ToMenu),
        UiAction::Save(slot) => {
            world.write_message(SaveRequest::Save { slot: slot.clone(), label: String::new() });
            Ok(())
        }
        UiAction::Load(slot) => {
            world.write_message(SaveRequest::load(slot.clone()));
            Ok(())
        }
        UiAction::SaveNew => {
            let slots = &world.resource::<oxide_gameplay::save::SaveStatus>().slots;
            let next = (1..).find(|n| !slots.iter().any(|s| s.slot == format!("save_{n}"))).unwrap_or(1);
            world.write_message(SaveRequest::save(format!("save_{next}")));
            world.write_message(SaveRequest::RefreshSlots);
            Ok(())
        }
        UiAction::Delete(slot) => {
            world.write_message(SaveRequest::Delete { slot: slot.clone() });
            world.write_message(SaveRequest::RefreshSlots);
            Ok(())
        }
        UiAction::RefreshSaves => {
            world.write_message(SaveRequest::RefreshSlots);
            Ok(())
        }
        UiAction::Open(path) => {
            open_screen(world, root, path);
            Ok(())
        }
        UiAction::Close => {
            if let Some(root) = root {
                close_screen(world, root);
            }
            Ok(())
        }
        UiAction::Set { path, value } => {
            let root = root.ok_or("no root")?;
            binding::write(world, &Source::parse(path)?, root, &UiValue::parse(value))
        }
        UiAction::Toggle(path) => {
            let root = root.ok_or("no root")?;
            let source = Source::parse(path)?;
            let current = binding::read(world, &source, root).ok_or("not found")?;
            binding::write(world, &source, root, &UiValue::Bool(!current.truthy()))
        }
        UiAction::Rebind { action, slot } => {
            world.resource_mut::<Rebinding>().start(action.clone(), *slot);
            Ok(())
        }
        UiAction::ResetBindings => {
            let Some(defaults) = world.get_resource::<DefaultBindings>().cloned() else { return Err("no defaults".into()) };
            let mut map = world.resource_mut::<InputMap>();
            map.apply_bindings(&defaults.0);
            let map = map.clone();
            if let Some(file) = world.get_resource::<oxide_gameplay::input::BindingsFile>() {
                oxide_gameplay::input::save_bindings(&map, file.0.clone());
            }
            Ok(())
        }
        UiAction::Tap(action) => {
            world.resource_mut::<InjectedInput>().tap(action.clone());
            Ok(())
        }
        UiAction::SetLanguage(language) => {
            world.resource_mut::<GameSettings>().language.clone_from(language);
            Ok(())
        }
        UiAction::SaveSettings => {
            world.write_message(SaveSettingsRequest);
            Ok(())
        }
        UiAction::Event(name) => {
            let id = widget.and_then(|w| world.get::<UiWidget>(w)).map(|w| w.id.clone()).unwrap_or_default();
            let event = UiEvent { name: name.clone(), widget, root, id };
            world.write_message(event.clone());
            world.trigger(event);
            Ok(())
        }
        UiAction::Quit => {
            world.write_message(AppExit::Success);
            Ok(())
        }
    }
}

fn flow(world: &mut World, message: GameFlow) -> Result<(), String> {
    world.write_message(message);
    Ok(())
}

/// Opens a screen above `opener` (which hides).
pub fn open_screen(world: &mut World, opener: Option<Entity>, path: &str) -> Entity {
    let layer = opener.and_then(|o| world.get::<UiRoot>(o)).map_or(layers::SCREEN, |r| r.layer.max(layers::SCREEN) + 1);
    let screen = world
        .spawn((Name::new(format!("UI {path}")), UiRoot::new(path).with_layer(layer), UiScreen { opened_by: opener }))
        .id();
    if let Some(opener) = opener
        && world.get_entity(opener).is_ok()
    {
        world.entity_mut(opener).insert(UiCovered);
    }
    screen
}

/// Closes a screen: goes back to the one that opened it. Roots that are not
/// screens (HUD, scene roots) are hidden.
pub fn close_screen(world: &mut World, root: Entity) {
    if world.get::<UiScreen>(root).is_some() {
        if let Some(opener) = world.get::<UiScreen>(root).and_then(|s| s.opened_by)
            && world.get_entity(opener).is_ok()
        {
            world.entity_mut(opener).remove::<UiCovered>();
            world.resource_mut::<crate::nav::UiFocus>().restore_for = Some(opener);
        }
        if let Ok(entity) = world.get_entity_mut(root) {
            entity.despawn();
        }
    } else if let Some(mut ui) = world.get_mut::<UiRoot>(root) {
        ui.visible = false;
    }
}

/// Rereads the widgets' bindings and updates the changed ones.
pub(crate) fn update_bindings(world: &mut World) {
    let generation = world.resource::<Localization>().generation;
    let mut last = world.get_resource_or_init::<BindingGeneration>();
    let refresh = last.0 != generation;
    last.0 = generation;
    let mut query = world.query_filtered::<(Entity, &UiWidget), With<UiBindings>>();
    let widgets: Vec<(Entity, Entity)> = query.iter(world).map(|(e, w)| (e, w.root)).collect();
    for (entity, root) in widgets {
        let Some(mut bindings) = world.get_mut::<UiBindings>(entity).map(|mut b| std::mem::take(&mut b.0)) else { continue };
        let language = world.get::<UiRootState>(root).and_then(|s| s.language.clone());
        for (index, slot) in bindings.iter_mut().enumerate() {
            let Some(source) = slot.source.clone() else { continue };
            let resolved = binding::resolve(world, &source, root);
            let tick = resolved.map(|r| (r.entity, r.changed));
            if !refresh && !slot.extra && slot.last_tick.is_some() && tick == slot.last_tick {
                continue;
            }
            slot.last_tick = tick;
            let value = resolved.and_then(|r| binding::read_resolved(world, &source, &r)).unwrap_or_default();
            let target = slot.binding.to;
            match target {
                BindTarget::Visible | BindTarget::Enabled => {
                    let on = match &slot.binding.equals {
                        Some(expected) => value.to_text() == *expected,
                        None => value.truthy(),
                    } != slot.binding.not;
                    let as_value = UiValue::Bool(on);
                    if slot.last.as_ref() != Some(&as_value) {
                        slot.last = Some(as_value);
                        apply_condition(world, entity, target, on, index);
                    }
                }
                BindTarget::Text => {
                    let text = format_binding(world, root, &slot.binding.format, &value, language.as_deref());
                    if slot.last_text.as_ref() != Some(&text) {
                        slot.last_text = Some(text.clone());
                        crate::widgets::set_text(world, entity, text);
                    }
                }
                BindTarget::Value if !slot.binding.format.is_empty() => {
                    let text = format_binding(world, root, &slot.binding.format, &value, language.as_deref());
                    if slot.last_text.as_ref() != Some(&text) {
                        slot.last_text = Some(text.clone());
                        apply_value(world, entity, BindTarget::Value, &UiValue::Text(text));
                    }
                }
                _ => {
                    if slot.last.as_ref() != Some(&value) {
                        slot.last = Some(value.clone());
                        apply_value(world, entity, target, &value);
                    }
                }
            }
        }
        if let Some(mut slot) = world.get_mut::<UiBindings>(entity) {
            slot.0 = bindings;
        }
    }
}

#[derive(Resource, Default)]
struct BindingGeneration(u64);

/// The text of a binding: template (also `@key`) with placeholders. A
/// text value that is a `@key` is translated too.
fn format_binding(world: &mut World, root: Entity, format: &str, value: &UiValue, language: Option<&str>) -> String {
    let (template, value) = {
        let localization = world.resource::<Localization>();
        let tables = world.resource::<Assets<StringTableAsset>>();
        let template = if format.is_empty() { "{}".to_owned() } else { localize(localization, tables, format, language).into_owned() };
        let value = match value {
            UiValue::Text(text) if text.starts_with('@') => UiValue::Text(localize(localization, tables, text, language).into_owned()),
            other => other.clone(),
        };
        (template, value)
    };
    binding::format_text(&template, &value, |path| binding::read_path(world, path, root))
}
