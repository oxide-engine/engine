//! Details: the inspector of the selected entity, generated from the game's
//! reflection schema. Numbers, vectors, rotations (in degrees), booleans,
//! strings, choices among variants and colors are editable; the rest is
//! shown read-only.
//!
//! Every edit goes through [`Session::edit_field`], which writes it into the game and
//! records it for undo.
//!
//! The same panel, "pinned" ([`DetailsPanel::pinned`]), shows the
//! chosen components of an entity indicated by another panel (Render
//! Settings, Lights): it reads them by itself via BRP, at intervals.

use gpui_component::scroll::ScrollableElement as _;
use crate::i18n::{tr, trf};
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::brp;
use crate::component_info;
use crate::curve_editor::{self, CurveEditor, CurveEvent};
use crate::number_box::{self, DragSpec, Gauge, NumberLook, SCRUB_THRESHOLD};
use crate::material::picker::{ColorPicker, PickerEvent};
use crate::reflect::{self, Field, FieldKind, Schema};
use crate::session::Session;
use crate::ui;
use crate::undo::Edit;
use gpui::{
    AnyElement, Context, DispatchPhase, Div, Entity, FocusHandle, Focusable as _, Hsla, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollHandle,
    SharedString, Subscription, Window, WindowId, canvas, div, prelude::*, px, rgb, rgba,
};
use gpui_component::Sizable as _;
use gpui_component::dock::BasePanel;
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

mod actor_class;
mod animator;
mod camera_rail;
mod live;
mod material_params;
mod procedural;
mod script;
mod weather;
mod zone;

/// What a text box of the inspector stands for.
#[derive(Clone)]
enum Slot {
    /// A number, with the range of the bar if it is known.
    Float(Option<(f64, f64)>),
    /// An angle in radians, shown and written in degrees.
    Radians(Option<(f64, f64)>),
    Int,
    Text,
    /// The name of the entity (`Name` component, replaced as a whole).
    Name,
    /// One axis of a vector; with `proportional` (the scale lock) the
    /// other axes follow in proportion.
    VectorAxis { axis: usize, values: Vec<f64>, proportional: bool },
    /// One angle (degrees) of a rotation: the quaternion is rewritten. `true` for
    /// entities that look along their -Z (see [`reflect::quat_to_euler_deg`]).
    Euler(usize, [f64; 3], bool),
    ColorChannel(String),
    /// A numeric parameter of an `Animator`: the list is rewritten.
    AnimParam(String),
    /// A parameter of a `ProceduralContent`, with its limits: the others stay as they are.
    GraphNumber(String, Option<(f64, f64)>),
    /// The number of an override of a `Zone` (its place in the list).
    ZoneNumber(usize),
    /// One axis of the vector of an override of a `Zone`.
    ZoneVector(usize, usize, [f64; 3]),
    /// A number setting of a Tarsia script: the override list is rewritten.
    ScriptNumber { name: String, range: Option<(f64, f64)>, unit: Option<String>, integer: bool },
    /// A text setting of a Tarsia script.
    ScriptText(String),
    /// One axis of a `vec3` setting of a Tarsia script.
    ScriptVector(String, usize, [f64; 3]),
    /// One channel (linear RGBA) of a `color` setting of a Tarsia script.
    ScriptColor(String, usize, [f64; 4]),
}

/// The link between a box and the field it edits, updated at every draw.
#[derive(Clone)]
struct Binding {
    entity: u64,
    component: String,
    path: String,
    label: String,
    raw: Value,
    slot: Slot,
    /// The text shown for the current value.
    text: String,
}

pub struct DetailsPanel {
    focus: FocusHandle,
    inputs: HashMap<String, (Entity<InputState>, Subscription)>,
    bindings: HashMap<String, Binding>,
    /// The boxes are created for a window: if the panel moves to
    /// another window they are created again there.
    inputs_window: Option<WindowId>,
    collapsed: HashSet<String>,
    /// The entity looks along its own -Z (cameras, lights, stage devices).
    looker: bool,
    entity: Option<u64>,
    /// The open "Add Component" popup, with its search box.
    add_popup: Option<(Entity<InputState>, Subscription)>,
    /// Pinned mode: an entity and the components to show, read from here.
    pinned: Option<Pinned>,
    /// The numeric field being edited as text (the others are dragged).
    editing: Option<String>,
    /// The numeric fields in the order they were drawn: Tab moves along it.
    field_order: Vec<String>,
    /// The last value written by typing in the open field (an arrow step):
    /// the commit when the field closes does not write it again, and the
    /// next step starts from it.
    committed: Option<(String, Value)>,
    /// Drag in progress on a numeric field.
    scrub: Option<Scrub>,
    scroll: ScrollHandle,
    /// The animation graph of the `Animator` shown.
    anim_graph: Option<animator::LoadedGraph>,
    /// The parameters of the procedural graph shown.
    graph_parameters: Option<procedural::LoadedParameters>,
    /// The quick search: filters components and rows by name.
    search: Option<(Entity<InputState>, Subscription)>,
    /// There is a search: the closed groups open to show the rows found.
    searching: bool,
    /// Search text set from outside (control API), applied at the next draw.
    pending_search: Option<String>,
    /// Asked by the control API: open the Add Component list with this
    /// search (`Some`), or close it (`None`).
    pending_add_popup: Option<Option<String>>,
    /// The drawn component has many groups (Render Settings): they start closed.
    fold_top_groups: bool,
    /// The fields of the entity driven by Live patches, with their values.
    live: live::LiveBindings,
    /// The default values of the components drawn, by component and field
    /// path: rows that differ get Reset to Default.
    defaults: HashMap<String, HashMap<String, Value>>,
    /// The open colour picker.
    picker: Option<ColorEdit>,
    /// The open curve editor.
    curve: Option<CurveEdit>,
    /// The run of the Camera Rail shown.
    rail: camera_rail::RailPreview,
    /// What the zones do where the camera is, for the rows of a `Zone`.
    zone: zone::ZoneData,
}

/// A curve of Details being edited in the curve editor.
struct CurveEdit {
    editor: Entity<CurveEditor>,
    at: Point<Pixels>,
    target: CurveTarget,
    /// The value written last (the one shown).
    last: Value,
    /// The value when the current edit began: one undo step per drag.
    before: Value,
    _subscription: Subscription,
}

/// The field the curve editor writes.
#[derive(Clone)]
struct CurveTarget {
    entity: u64,
    component: String,
    path: String,
    label: String,
}

/// A colour of Details being edited in the colour picker.
struct ColorEdit {
    picker: Entity<ColorPicker>,
    at: Point<Pixels>,
    target: ColorTarget,
    /// The value written last (the one shown).
    last: Value,
    /// The value when the current drag began: one undo step per drag.
    before: Value,
    _subscription: Subscription,
}

/// What the picker writes.
#[derive(Clone)]
pub(super) struct ColorTarget {
    entity: u64,
    component: String,
    path: String,
    label: String,
    /// A setting of a Tarsia script: the value is the override list.
    script: Option<String>,
    /// An override of a `Zone` (its place in the list): the value is the list.
    zone: Option<usize>,
}

/// From how many groups up a component shows them closed, like the categories of another engine.
const FOLD_GROUPS_FROM: usize = 6;

/// A numeric field dragged to the right or to the left: the
/// value changes live and on release becomes a single undo entry.
struct Scrub {
    key: String,
    binding: Binding,
    start_x: Pixels,
    spec: DragSpec,
    current: f64,
    moved: bool,
    last_sent: Option<std::time::Instant>,
}
/// How often, at most, the dragged value is sent to the game.
const SCRUB_SEND_INTERVAL: std::time::Duration = std::time::Duration::from_millis(30);

/// The state of the pinned mode.
struct Pinned {
    entity: Option<u64>,
    /// Paths of the components to show. `None`: everything, as in the main panel (the
    /// window of an actor).
    filter: Option<Vec<String>>,
    data: Option<brp::EntityComponents>,
    in_flight: bool,
    last: Option<std::time::Instant>,
    /// Text when there is no entity.
    empty: SharedString,
}

/// How often a pinned panel reads the components again.
const PINNED_REFRESH: std::time::Duration = std::time::Duration::from_millis(400);

impl Pinned {
    fn shows(&self, component: &str) -> bool {
        self.filter.as_ref().is_none_or(|filter| filter.iter().any(|f| f == component))
    }
}

impl DetailsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            inputs: HashMap::new(),
            bindings: HashMap::new(),
            inputs_window: None,
            collapsed: HashSet::new(),
            looker: false,
            entity: None,
            add_popup: None,
            pinned: None,
            editing: None,
            field_order: Vec::new(),
            committed: None,
            scrub: None,
            scroll: ScrollHandle::new(),
            anim_graph: None,
            graph_parameters: None,
            search: None,
            searching: false,
            pending_search: None,
            pending_add_popup: None,
            fold_top_groups: false,
            live: live::LiveBindings::default(),
            defaults: HashMap::new(),
            picker: None,
            curve: None,
            rail: Default::default(),
            zone: zone::ZoneData::default(),
        }
    }

    /// A pinned inspector: shows only the `filter` components of the entity
    /// chosen with [`Self::set_pinned_entity`], without a header.
    pub fn pinned(filter: &[&str], empty: SharedString, cx: &mut Context<Self>) -> Self {
        let mut panel = Self::new(cx);
        panel.pinned = Some(Pinned {
            entity: None,
            filter: Some(filter.iter().map(|s| (*s).to_owned()).collect()),
            data: None,
            in_flight: false,
            last: None,
            empty,
        });
        panel
    }

    /// The whole panel, for an entity chosen with [`Self::set_pinned_entity`] instead of
    /// the selection of the level.
    pub fn of_entity(empty: SharedString, cx: &mut Context<Self>) -> Self {
        let mut panel = Self::pinned(&[], empty, cx);
        panel.pinned.as_mut().expect("just made").filter = None;
        panel
    }

    /// Reads the components of the pinned entity again at the next draw.
    pub fn reload_pinned(&mut self, cx: &mut Context<Self>) {
        if let Some(pinned) = &mut self.pinned {
            pinned.last = None;
            cx.notify();
        }
    }

    pub fn set_pinned_entity(&mut self, entity: Option<u64>, cx: &mut Context<Self>) {
        if let Some(pinned) = &mut self.pinned
            && pinned.entity != entity
        {
            pinned.entity = entity;
            pinned.data = None;
            pinned.last = None;
            self.inputs.clear();
            cx.notify();
        }
    }

    /// The pinned entity has one of the pinned components (as last read).
    pub fn pinned_has_data(&self) -> bool {
        self.pinned.as_ref().is_some_and(|pinned| {
            pinned.data.as_ref().is_some_and(|data| data.values.iter().any(|(name, _)| pinned.shows(name)))
        })
    }

    /// Reads the components of the pinned entity again when it is time.
    fn refresh_pinned(&mut self, cx: &mut Context<Self>) {
        let Some(pinned) = &mut self.pinned else { return };
        let Some(entity) = pinned.entity else { return };
        if pinned.in_flight || pinned.last.is_some_and(|t| t.elapsed() < PINNED_REFRESH) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        pinned.in_flight = true;
        pinned.last = Some(std::time::Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.entity_components(entity) }).await;
            this.update(cx, |this, cx| {
                let Some(pinned) = &mut this.pinned else { return };
                pinned.in_flight = false;
                if pinned.entity != Some(entity) {
                    return;
                }
                match result {
                    Ok(components) => pinned.data = Some(components),
                    // Slow game: the last read stays (another entity's is
                    // already cleared by `set_pinned_entity`).
                    Err(_) => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        // The timer: redrawing restarts the read.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PINNED_REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// The box for `key`, created if missing; the text follows the game's
    /// value as long as the user is not typing in it.
    fn input(&mut self, key: &str, binding: Binding, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let text = binding.text.clone();
        self.bindings.insert(key.to_owned(), binding);
        if let Some((input, _)) = self.inputs.get(key) {
            let input = input.clone();
            // Open for typing counts too: the focus alone is lost while the
            // window is not the active one.
            let typing = input.focus_handle(cx).is_focused(window) || self.editing.as_deref() == Some(key);
            if !typing && input.read(cx).value().as_ref() != text {
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            }
            return input;
        }
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(text, window, cx);
            state
        });
        let commit_key = key.to_owned();
        let subscription = cx.subscribe_in(&input, window, move |this, _, event: &InputEvent, window, cx| {
            // What was written before is over: the same text, after an Undo, is a change again.
            if matches!(event, InputEvent::Focus) {
                this.committed.take_if(|(key, _)| *key == commit_key);
            }
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit(&commit_key, window, cx);
                // Once the text edit is over the field becomes draggable again.
                if this.editing.as_deref() == Some(commit_key.as_str()) {
                    this.editing = None;
                    cx.notify();
                }
                // The value is given: the keys are of the panel again, Ctrl+Z among them.
                if matches!(event, InputEvent::PressEnter { .. }) {
                    window.focus(&this.focus, cx);
                }
            }
        });
        self.inputs.insert(key.to_owned(), (input.clone(), subscription));
        input
    }

    /// Reads the box and, if the value has changed, writes it into the game.
    fn commit(&mut self, key: &str, _window: &mut Window, cx: &mut Context<Self>) {
        let (Some((input, _)), Some(binding)) = (self.inputs.get(key), self.bindings.get(key).cloned()) else {
            return;
        };
        let text = input.read(cx).value().trim().to_owned();
        if text == binding.text {
            return;
        }
        let after = match &binding.slot {
            Slot::Text | Slot::Name => Some(json!(text)),
            Slot::ScriptText(name) => Some(script::with_override(&binding.raw, name, Some(text.clone()))),
            // A number or an expression: `2*3+1`, `+=0.5`, `x*2`.
            _ => number_box::evaluate(&text, number_box::parse(&binding.text).unwrap_or(0.), &expression_vars(&binding.slot))
                .and_then(|v| number_value(&binding, v)),
        };
        let Some(after) = after else {
            // Invalid text: back to the game's value.
            cx.notify();
            return;
        };
        // Written already by an arrow step, and the game has not answered yet.
        let committed = self.committed.as_ref().filter(|(committed, _)| committed == key).map(|(_, value)| value.clone());
        if committed.as_ref() == Some(&after) {
            return;
        }
        let edit = Edit {
            label: binding.label.clone(),
            entity: binding.entity,
            component: binding.component.clone(),
            path: binding.path.clone(),
            before: committed.unwrap_or_else(|| binding.raw.clone()),
            after: after.clone(),
        };
        self.committed = Some((key.to_owned(), after));
        Session::global(cx).update(cx, |session, cx| session.edit_field(edit, cx));
    }

    /// Opens a numeric field for typing, with all its text selected.
    fn open_editing(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((input, _)) = self.inputs.get(key) else { return };
        let input = input.clone();
        self.editing = Some(key.to_owned());
        self.committed = None;
        input.update(cx, |input, cx| input.focus(window, cx));
        // The box receives the actions only after its first draw: before that,
        // what is typed would be appended to the old number.
        window.on_next_frame(|window, _| {
            window.on_next_frame(|window, cx| window.dispatch_action(Box::new(gpui_component::input::SelectAll), cx));
        });
        cx.notify();
    }

    /// A key in the numeric field open for typing (Tab, arrows, Escape, a click outside).
    fn edit_key(&mut self, key: &str, edit: number_box::EditKey, window: &mut Window, cx: &mut Context<Self>) {
        use number_box::EditKey;
        if self.editing.as_deref() != Some(key) {
            return;
        }
        let Some((input, _)) = self.inputs.get(key).map(|(input, _)| (input.clone(), ())) else { return };
        match edit {
            // Losing the focus keeps the value (the box's `Blur`).
            EditKey::ClickOutside => window.blur(cx),
            EditKey::Cancel => {
                if let Some(binding) = self.bindings.get(key) {
                    let text = binding.text.clone();
                    input.update(cx, |input, cx| input.set_value(text, window, cx));
                }
                self.editing = None;
                window.focus(&self.focus, cx);
                cx.notify();
            }
            EditKey::Next | EditKey::Previous => {
                let index = self.field_order.iter().position(|other| other == key);
                let next = index.and_then(|index| match edit {
                    EditKey::Next => self.field_order.get(index + 1),
                    _ => index.checked_sub(1).and_then(|index| self.field_order.get(index)),
                });
                match next.cloned() {
                    // The value is kept now: the box loses the focus right after, and
                    // its `Blur` then finds it written already.
                    Some(next) => {
                        self.commit(key, window, cx);
                        let committed = self.committed.take();
                        self.open_editing(&next, window, cx);
                        self.committed = committed;
                    }
                    None => window.focus(&self.focus, cx),
                }
            }
            EditKey::Step(direction) => {
                let Some(binding) = self.bindings.get(key).cloned() else { return };
                let shown = number_box::parse(&binding.text).unwrap_or(0.);
                let text = input.read(cx).value().to_string();
                let current = number_box::evaluate(&text, shown, &expression_vars(&binding.slot)).unwrap_or(shown);
                let (min, max) = limits(&binding.slot);
                let integer = matches!(binding.slot, Slot::Int | Slot::ScriptNumber { integer: true, .. });
                let step = number_box::arrow_step(arrow_step(&binding.slot), &window.modifiers());
                let value = number_box::stepped(current, direction, step, min, max, integer);
                let text = match binding.slot {
                    Slot::Euler(..) | Slot::Radians(_) => format_angle(value),
                    _ => number_box::format_with(value, if integer { 0 } else { 3 }),
                };
                input.update(cx, |input, cx| input.set_value(text, window, cx));
                self.commit(key, window, cx);
                window.on_next_frame(|window, cx| window.dispatch_action(Box::new(gpui_component::input::SelectAll), cx));
            }
        }
    }

    /// A numeric field: the value is dragged (click, hold and
    /// move right or left; Shift fine step, Ctrl coarse step);
    /// a click without dragging, or a double click, opens the text edit.
    fn number_field(&mut self, key: String, input: &Entity<InputState>, axis: Option<(String, Hsla)>, cx: &mut Context<Self>) -> AnyElement {
        if !self.field_order.contains(&key) {
            self.field_order.push(key.clone());
        }
        if self.editing.as_deref() == Some(key.as_str()) {
            let (panel, edit_key) = (cx.entity().downgrade(), key.clone());
            return number_box::editing_keys(editing_box(input, axis), move |edit, window, cx| {
                let _ = panel.update(cx, |this, cx| this.edit_key(&edit_key, edit, window, cx));
            })
            .into_any_element();
        }
        let Some(binding) = self.bindings.get(&key).cloned() else {
            return editing_box(input, axis).into_any_element();
        };
        let scrubbing = self.scrub.as_ref().filter(|scrub| scrub.key == key && scrub.moved).map(|scrub| scrub.current);
        let integer = matches!(binding.slot, Slot::Int | Slot::ScriptNumber { integer: true, .. });
        let value = scrubbing.unwrap_or_else(|| number_box::parse(&binding.text).unwrap_or(0.));
        let look = NumberLook {
            text: match scrubbing {
                Some(value) if matches!(binding.slot, Slot::Euler(..) | Slot::Radians(_)) => format_angle(value),
                Some(value) => number_box::format_with(value, if integer { 0 } else { 3 }),
                None => binding.text.clone(),
            }
            .into(),
            value,
            axis: axis.map(|(letter, color)| (SharedString::from(letter), color)),
            gauge: gauge(&binding.slot),
            unit: match &binding.slot {
                Slot::Euler(..) | Slot::Radians(_) => Some(SharedString::from("°")),
                Slot::ScriptNumber { unit, .. } => unit.clone().map(SharedString::from),
                _ => None,
            },
            active: scrubbing.is_some(),
        };
        let (panel, press_key) = (cx.entity().downgrade(), key.clone());
        number_box::number_box(SharedString::from(format!("scrub|{key}")), look, move |event, width, window, cx| {
            let _ = panel.update(cx, |this, cx| {
                // The press does not reach the panel, which would take the keyboard: Ctrl+Z after the drag is its own.
                window.focus(&this.focus, cx);
                let Some(binding) = this.bindings.get(&press_key).cloned() else { return };
                let start = number_box::parse(&binding.text).unwrap_or(0.);
                let (min, max) = limits(&binding.slot);
                let spec = DragSpec {
                    start,
                    width,
                    gauge: gauge(&binding.slot),
                    step: scrub_step(&binding.slot, start),
                    min,
                    max,
                    snap: None,
                    integer: matches!(binding.slot, Slot::Int | Slot::ScriptNumber { integer: true, .. }),
                };
                this.scrub = Some(Scrub { key: press_key.clone(), binding, start_x: event.position.x, spec, current: start, moved: false, last_sent: None });
                cx.notify();
            });
        })
        .into_any_element()
    }

    fn scrub_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(scrub) = self.scrub.as_mut() else { return };
        let dx = f32::from(event.position.x - scrub.start_x);
        if !scrub.moved && dx.abs() < SCRUB_THRESHOLD {
            return;
        }
        scrub.moved = true;
        let value = number_box::dragged(&scrub.spec, dx, &event.modifiers);
        if value == scrub.current {
            return;
        }
        scrub.current = value;
        let due = scrub.last_sent.is_none_or(|sent| sent.elapsed() >= SCRUB_SEND_INTERVAL);
        if due && let Some(after) = number_value(&scrub.binding, value) {
            scrub.last_sent = Some(std::time::Instant::now());
            let binding = &scrub.binding;
            let (entity, component, path) = (binding.entity, binding.component.clone(), binding.path.clone());
            Session::global(cx).update(cx, |session, cx| session.preview_field(entity, component, path, after, cx));
        }
        cx.notify();
    }

    fn scrub_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scrub) = self.scrub.take() else { return };
        if scrub.moved {
            // A single undo entry for the whole drag.
            if scrub.current != scrub.spec.start
                && let Some(after) = number_value(&scrub.binding, scrub.current)
            {
                let edit = Edit {
                    label: scrub.binding.label.clone(),
                    entity: scrub.binding.entity,
                    component: scrub.binding.component.clone(),
                    path: scrub.binding.path.clone(),
                    before: scrub.binding.raw.clone(),
                    after,
                };
                Session::global(cx).update(cx, |session, cx| session.edit_field(edit, cx));
            }
        } else {
            // Click without dragging: text edit, with everything selected.
            self.open_editing(&scrub.key, window, cx);
        }
        cx.notify();
    }

    fn write(&self, entity: u64, component: &str, field: &Field, after: Value, cx: &mut Context<Self>) {
        let edit = Edit {
            label: format!("{} › {}", short(component), field.label),
            entity,
            component: component.to_owned(),
            path: field.path.clone(),
            before: field.raw.clone(),
            after,
        };
        Session::global(cx).update(cx, |session, cx| session.edit_field(edit, cx));
    }

    #[allow(clippy::too_many_arguments)]
    fn render_field(
        &mut self,
        entity: u64,
        component: &str,
        field: &Field,
        depth: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = |sub: &str| format!("{entity}|{component}|{}|{sub}", field.path);
        let binding = |slot: Slot, text: String| Binding {
            entity,
            component: component.to_owned(),
            path: field.path.clone(),
            label: format!("{} › {}", short(component), if field.label.is_empty() { "value" } else { &field.label }),
            raw: field.raw.clone(),
            slot,
            text,
        };
        let label = field.label.clone();
        let value_label = tr("value").to_string();

        let editor: AnyElement = match &field.kind {
            FieldKind::Float(value) => {
                let (slot, text) = match hint(&field.path) {
                    Hint::Radians(range) => (Slot::Radians(range), format_angle(value.to_degrees())),
                    Hint::Range(range) => (Slot::Float(Some(range)), format_float(*value)),
                    Hint::None => (Slot::Float(None), format_float(*value)),
                };
                let input = self.input(&key(""), binding(slot, text), window, cx);
                self.number_field(key(""), &input, None, cx)
            }
            FieldKind::Int(value) => {
                let input = self.input(&key(""), binding(Slot::Int, value.to_string()), window, cx);
                self.number_field(key(""), &input, None, cx)
            }
            FieldKind::Text(text) if component == actor_class::CLASS && field.path.trim_start_matches('.') == "icon" => self.actor_icon(entity, field, text, cx),
            FieldKind::Text(text) if component == actor_class::PLAYER_START && field.path.trim_start_matches('.') == "actor" => self.player_actor(entity, field, text, cx),
            FieldKind::Text(text) if let Some(kinds) = crate::asset_picker::kinds(component, &field.path, text, cx) => {
                let (panel, component, field) = (cx.entity().downgrade(), component.to_owned(), field.clone());
                let pick = move |path: String, _: &mut Window, cx: &mut gpui::App| {
                    let _ = panel.update(cx, |this, cx| this.write(entity, &component, &field, json!(path), cx));
                };
                crate::asset_picker::field(key("asset"), text, kinds, pick, cx)
            }
            FieldKind::Text(text) => {
                let slot = if component == brp::NAME && field.path.is_empty() { Slot::Name } else { Slot::Text };
                let input = self.input(&key(""), binding(slot, text.clone()), window, cx);
                crate::material::fields::text_box(&input).into_any_element()
            }
            FieldKind::Bool(value) => {
                let value = *value;
                let field = field.clone();
                let component = component.to_owned();
                ui::checkbox(SharedString::from(key("bool")), value)
                    .on_click(cx.listener(move |this, _, _, cx| this.write(entity, &component, &field, json!(!value), cx)))
                    .into_any_element()
            }
            FieldKind::Vector { values, labels } => {
                // The scale of a Transform can be locked: the axes change together.
                let proportional = is_scale(component, &field.path) && crate::settings::Settings::global(cx).scale_locked;
                // If there is not enough space to read all the numbers, they wrap.
                let mut row = div().flex().flex_wrap().gap_1().flex_1();
                for (axis, value) in values.iter().enumerate() {
                    let input = self.input(
                        &key(&axis.to_string()),
                        binding(Slot::VectorAxis { axis, values: values.clone(), proportional }, format_float(*value)),
                        window,
                        cx,
                    );
                    let field = self.number_field(key(&axis.to_string()), &input, Some((labels[axis].to_uppercase(), ui::axis_color(axis).into())), cx);
                    row = row.child(field);
                }
                row.into_any_element()
            }
            FieldKind::Rotation(quat) => {
                let looker = self.looker && component == brp::TRANSFORM;
                let euler = reflect::quat_to_euler_deg(*quat, looker);
                let mut row = div().flex().flex_wrap().gap_1().flex_1();
                for (axis, value) in euler.iter().enumerate() {
                    let input = self.input(
                        &key(&format!("e{axis}")),
                        binding(Slot::Euler(axis, euler, looker), format_angle(*value)),
                        window,
                        cx,
                    );
                    let letter = ["X", "Y", "Z"][axis].to_owned();
                    let field = self.number_field(key(&format!("e{axis}")), &input, Some((letter, ui::axis_color(axis).into())), cx);
                    row = row.child(field);
                }
                row.into_any_element()
            }
            FieldKind::Color { variant, channels } => {
                let preview = reflect::color_preview(variant, channels);
                // The big swatch on the left, the channels one per row.
                let mut column = div().flex().flex_col().gap(px(3.)).flex_1().min_w(px(0.));
                let swatch = match preview {
                    Some([r, g, b, a]) => rgba(
                        ((r.clamp(0.0, 1.0) * 255.0) as u32) << 24
                            | ((g.clamp(0.0, 1.0) * 255.0) as u32) << 16
                            | ((b.clamp(0.0, 1.0) * 255.0) as u32) << 8
                            | (a.clamp(0.0, 1.0) * 255.0) as u32,
                    ),
                    None => rgba(0x00000000),
                };

                for (name, value) in channels {
                    let input = self.input(
                        &key(name),
                        binding(Slot::ColorChannel(name.clone()), format_float(*value)),
                        window,
                        cx,
                    );
                    let letter = name.chars().next().unwrap_or('?').to_uppercase().to_string();
                    let color = match name.as_str() {
                        "red" => ui::AXIS_X,
                        "green" => ui::AXIS_Y,
                        "blue" => ui::AXIS_Z,
                        _ => ui::TEXT_DIM,
                    };
                    let field = self.number_field(key(name), &input, Some((letter, rgb(color).into())), cx);
                    column = column.child(div().flex().child(field));
                }
                let target = ColorTarget {
                    entity,
                    component: component.to_owned(),
                    path: field.path.clone(),
                    label: format!("{} › {}", short(component), if field.label.is_empty() { "value" } else { &field.label }),
                    script: None,
                    zone: None,
                };
                let (open, raw) = (target.clone(), field.raw.clone());
                let editable = reflect::color_linear(&field.raw).is_some();
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(6.))
                    .child(
                        crate::material::fields::color_swatch(SharedString::from(key("swatch")), swatch)
                            .when(!editable, |swatch| swatch.cursor_default())
                            .when(editable, |swatch| {
                                swatch.tooltip(ui::tooltip(tr("Choose a color (or double click the row)"))).on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                                    if let Some(rgba) = reflect::color_linear(&raw) {
                                        this.open_picker(open.clone(), raw.clone(), rgba, event.position(), Some(window), cx);
                                    }
                                }))
                            }),
                    )
                    .child(column)
                    .into_any_element()
            }
            FieldKind::Curve(ease) => {
                let (ease, raw) = (*ease, field.raw.clone());
                let target = CurveTarget {
                    entity,
                    component: component.to_owned(),
                    path: field.path.clone(),
                    label: format!("{} › {}", short(component), if field.label.is_empty() { "value" } else { &field.label }),
                };
                // The same curve, changed by an undo: the open editor shows it.
                if let Some(edit) = self.curve.as_mut()
                    && (edit.target.entity, &edit.target.component, &edit.target.path) == (entity, &target.component, &target.path)
                    && !edit.editor.read(cx).is_editing()
                    && !reflect::same_value(&edit.last, &raw)
                {
                    edit.last = raw.clone();
                    edit.editor.update(cx, |editor, cx| editor.show(ease, cx));
                }
                div()
                    .id(SharedString::from(key("curve")))
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .rounded(px(3.))
                    .hover(|this| this.bg(rgb(0x3d3d3d)))
                    .child(
                        div()
                            .w(px(56.))
                            .h(px(24.))
                            .flex_none()
                            .rounded(px(3.))
                            .border_1()
                            .border_color(rgb(0x3c3c3c))
                            .bg(rgb(ui::INPUT_BG))
                            .child(curve_editor::thumbnail(ease, 0xe8e8e8)),
                    )
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().text_xs().child(curve_editor::name(&ease)))
                    .tooltip(ui::tooltip(tr("Edit the curve")))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| this.open_curve(target.clone(), raw.clone(), ease, event.position(), Some(window), cx)))
                    .into_any_element()
            }
            FieldKind::Choice { selected, options } => {
                let mut row = div().flex().gap_1().flex_wrap();
                for option in options {
                    let field = field.clone();
                    let component = component.to_owned();
                    let value = option.clone();
                    row = row.child(ui::tool_button(
                        SharedString::from(key(&format!("choice-{option}"))),
                        ui::pretty_name(option),
                        option == selected,
                        cx.listener(move |this, _, _, cx| this.write(entity, &component, &field, json!(value), cx)),
                    ));
                }
                row.into_any_element()
            }
            FieldKind::List { items, new } => return self.render_list(entity, component, field, items, new.as_ref(), depth, window, cx),
            FieldKind::ReadOnly(text) => number_box::read_only(text.clone()),
            FieldKind::Group(children) => {
                let mut column = div().flex().flex_col();
                if !label.is_empty() {
                    // Every group with a name closes and opens; `collapsed`
                    // holds those inverted by hand with respect to the default.
                    let fold_key = format!("{component}{}", field.path);
                    let default_folded = depth == 0 && self.fold_top_groups;
                    let folded = !self.searching && default_folded != self.collapsed.contains(&fold_key);
                    let enabled = children.iter().any(|c| c.label == "enabled" && c.kind == FieldKind::Bool(true));
                    let toggle = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                        if !this.collapsed.remove(&fold_key) {
                            this.collapsed.insert(fold_key.clone());
                        }
                        cx.notify();
                    });
                    let tip = component_info::field_tooltip(component, &field.path).map(tr);
                    column = column.child(group_header(SharedString::from(key("fold")), &label, depth, folded, enabled, tip, toggle));
                    if folded {
                        return column.into_any_element();
                    }
                }
                // A group without a label (newtype) does not add a level.
                let child_depth = if label.is_empty() { depth } else { depth + 1 };
                for child in children {
                    let row = match component {
                        animator::ANIMATOR if child.path == ".params" => self.animator_params(entity, &field.raw, child, window, cx),
                        procedural::PROCEDURAL_CONTENT if child.path == ".parameters" => self.procedural_parameters(entity, &field.raw, child, window, cx),
                        oxide_protocol::zones::ZONE if child.path == ".overrides" => self.zone_overrides(entity, child, window, cx),
                        // The weather preset: a grid of icons, the engine's and the project's
                        // (the path itself would read as a missing asset for an engine preset).
                        oxide_protocol::weather::SKY if child.path == ".weather" => self.weather_presets(entity, child, cx),
                        // The strip of the gradient, over the fields that set it.
                        zone::ZONE_SPHERE | zone::ZONE_REGION if child.path == ".falloff" => div()
                            .flex()
                            .flex_col()
                            .child(self.zone_gradient(&child.raw))
                            .child(self.render_field(entity, component, child, child_depth, window, cx))
                            .into_any_element(),
                        script::TARSIA_SCRIPT if child.path == ".overrides" => self.script_settings(entity, child, window, cx),
                        script::TARSIA_SCRIPT if child.path == ".script" => self.script_asset(entity, field, child, child_depth, cx),
                        script::TARSIA_SCRIPT if child.path == ".component" => self.script_component(entity, field, child, child_depth, cx),
                        _ if let Some(textures) = material_params::override_name(component, field, child) => self.material_override_name(entity, field, child, textures, child_depth, cx),
                        _ => self.render_field(entity, component, child, child_depth, window, cx),
                    };
                    column = column.child(row);
                }
                return column.into_any_element();
            }
        };

        // Reset to Default: the arrow appears when the value differs from the
        // component's default (the name of an entity has none worth going back to).
        let resettable = !matches!(field.kind, FieldKind::ReadOnly(_)) && component != brp::NAME;
        let default = self.defaults.get(component).and_then(|defaults| defaults.get(&field.path)).filter(|default| !reflect::same_value(default, &field.raw)).cloned();
        let reset = default.filter(|_| resettable).map(|default| reset_button(SharedString::from(key("reset")), tr("Reset to Default")).on_click(writes(entity, component, field, default, cx)));
        let editor = div().flex().flex_1().min_w(px(0.)).items_center().gap_1().child(div().flex().flex_1().min_w(px(0.)).items_center().child(editor)).child(div().w(px(20.)).flex_none().children(reset));
        let name: AnyElement = if is_scale(component, &field.path) && matches!(field.kind, FieldKind::Vector { .. }) {
            // The scale lock sits next to the name.
            let locked = crate::settings::Settings::global(cx).scale_locked;
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().child(ui::pretty_name(&label)))
                .child(
                    row_button(SharedString::from(key("lock")), if locked { "scale-lock" } else { "scale-unlock" }, if locked { tr("Unlock the scale: each axis changes alone") } else { tr("Lock the scale: changing one axis scales the others in proportion") })
                        .when(locked, |button| button.bg(rgb(0x3d3d3d)))
                        .on_click(|_, _, cx| toggle_scale_lock(cx)),
                )
                .into_any_element()
        } else {
            div().child(ui::pretty_name(if label.is_empty() { &value_label } else { &label })).into_any_element()
        };
        // A double click on the name of a colour row opens the picker too (the
        // channel fields keep their own clicks).
        let name: AnyElement = match (&field.kind, reflect::color_linear(&field.raw)) {
            (FieldKind::Color { .. }, Some(_)) => {
                let target = ColorTarget { entity, component: component.to_owned(), path: field.path.clone(), label: format!("{} › {}", short(component), label), script: None, zone: None };
                let raw = field.raw.clone();
                div()
                    .id(SharedString::from(key("color-name")))
                    .size_full()
                    .child(name)
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        if event.click_count() >= 2
                            && let Some(rgba) = reflect::color_linear(&raw)
                        {
                            this.open_picker(target.clone(), raw.clone(), rgba, event.position(), Some(window), cx);
                        }
                    }))
                    .into_any_element()
            }
            _ => name,
        };
        // A zone is changing this value where the camera is: a mark says so.
        let name = match self.zone_marker(component, &field.path, &key("zone-mark"), cx) {
            Some(mark) => div().flex().items_center().gap_1().child(div().min_w(px(0.)).overflow_hidden().child(name)).child(mark).into_any_element(),
            None => name,
        };
        let label = ui::property_label(name, depth);
        match component_info::field_tooltip(component, &field.path) {
            Some(tip) => ui::property_row(label.id(SharedString::from(key("label"))).tooltip(long_tooltip(tr(tip))), editor).into_any_element(),
            None => ui::property_row(label, editor).into_any_element(),
        }
    }

    /// Opens the colour picker on a colour of Details; each drag in it is one
    /// undo step.
    pub(super) fn open_picker(&mut self, target: ColorTarget, raw: Value, rgba: [f32; 4], at: Point<Pixels>, window: Option<&mut Window>, cx: &mut Context<Self>) -> Entity<ColorPicker> {
        let picker = cx.new(|cx| ColorPicker::new(rgba, true, cx));
        if let Some(window) = window {
            picker.read(cx).focus_handle(cx).focus(window, cx);
        }
        let subscription = cx.subscribe(&picker, |this, _, event: &PickerEvent, cx| {
            let Some(edit) = this.picker.as_mut() else { return };
            match event {
                PickerEvent::Begin => edit.before = edit.last.clone(),
                PickerEvent::Change(rgba) => {
                    let after = written_color(&edit.target, &edit.last, *rgba);
                    edit.last = after.clone();
                    let target = edit.target.clone();
                    Session::global(cx).update(cx, |session, cx| session.preview_field(target.entity, target.component, target.path, after, cx));
                }
                PickerEvent::End => {
                    if !reflect::same_value(&edit.before, &edit.last) {
                        let change = Edit {
                            label: edit.target.label.clone(),
                            entity: edit.target.entity,
                            component: edit.target.component.clone(),
                            path: edit.target.path.clone(),
                            before: edit.before.clone(),
                            after: edit.last.clone(),
                        };
                        edit.before = edit.last.clone();
                        Session::global(cx).update(cx, |session, cx| session.edit_field(change, cx));
                    }
                }
                PickerEvent::Close => this.picker = None,
            }
            cx.notify();
        });
        self.picker = Some(ColorEdit { picker: picker.clone(), at, target, last: raw.clone(), before: raw, _subscription: subscription });
        cx.notify();
        picker
    }

    /// Opens the curve editor on a curve of Details; each drag in it is one
    /// undo step.
    fn open_curve(&mut self, target: CurveTarget, raw: Value, ease: oxide_curve::Ease, at: Point<Pixels>, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| CurveEditor::new(ease, cx));
        if let Some(window) = window {
            editor.read(cx).focus_handle(cx).focus(window, cx);
        }
        let subscription = cx.subscribe(&editor, |this, _, event: &CurveEvent, cx| {
            let Some(edit) = this.curve.as_mut() else { return };
            match event {
                CurveEvent::Begin => edit.before = edit.last.clone(),
                CurveEvent::Change(ease) => {
                    let after = reflect::ease_value(ease);
                    edit.last = after.clone();
                    let target = edit.target.clone();
                    Session::global(cx).update(cx, |session, cx| session.preview_field(target.entity, target.component, target.path, after, cx));
                }
                CurveEvent::End => {
                    if !reflect::same_value(&edit.before, &edit.last) {
                        let target = edit.target.clone();
                        let change = Edit {
                            label: target.label,
                            entity: target.entity,
                            component: target.component,
                            path: target.path,
                            before: std::mem::replace(&mut edit.before, edit.last.clone()),
                            after: edit.last.clone(),
                        };
                        Session::global(cx).update(cx, |session, cx| session.edit_field(change, cx));
                    }
                }
                CurveEvent::Close => this.curve = None,
            }
            cx.notify();
        });
        self.curve = Some(CurveEdit { editor, at, target, last: raw.clone(), before: raw, _subscription: subscription });
        cx.notify();
    }

    /// Opens the curve editor on a curve of the selected entity (control API);
    /// `None` closes it.
    pub fn control_curve(target: Option<(u64, String, String)>, at: Point<Pixels>, cx: &mut gpui::App) -> anyhow::Result<serde_json::Value> {
        let details = cx.global::<super::Panels>().details.clone();
        let Some((entity, component, path)) = target else {
            details.update(cx, |details, cx| {
                details.curve = None;
                cx.notify();
            });
            return Ok(json!({ "open": false }));
        };
        let value = Self::field_of_selected(entity, &component, &path, cx)?;
        let ease = reflect::ease_from(&value).ok_or_else(|| anyhow::anyhow!("{path} is not a curve"))?;
        let label = format!("{} › {}", short(&component), path.trim_start_matches('.'));
        details.update(cx, |details, cx| details.open_curve(CurveTarget { entity, component, path, label }, value, ease, at, None, cx));
        cx.refresh_windows();
        Ok(json!({ "open": true, "curve": ease.css(), "preset": ease.preset().map(|preset| preset.name) }))
    }

    /// The value of a field of the entity shown in Details.
    fn field_of_selected(entity: u64, component: &str, path: &str, cx: &gpui::App) -> anyhow::Result<Value> {
        let session = Session::global(cx).read(cx);
        let raw = session
            .details
            .as_ref()
            .filter(|details| details.entity == entity)
            .and_then(|details| details.components.values.iter().find(|(name, _)| name == component).map(|(_, value)| value.clone()))
            .ok_or_else(|| anyhow::anyhow!("select the entity first: its components are not in Details"))?;
        let mut by_path = HashMap::new();
        reflect::values_by_path(&reflect::build_field(&session.schema, Some(component), "", "", &raw), &mut by_path);
        by_path.remove(path).ok_or_else(|| anyhow::anyhow!("{component} has no field {path}"))
    }

    /// Opens the colour picker on a reflected colour field of the selected
    /// entity (control API); `None` closes it.
    pub fn control_picker(target: Option<(u64, String, String)>, at: Point<Pixels>, eyedropper: bool, cx: &mut gpui::App) -> anyhow::Result<serde_json::Value> {
        let details = cx.global::<super::Panels>().details.clone();
        let Some((entity, component, path)) = target else {
            details.update(cx, |details, cx| {
                details.picker = None;
                cx.notify();
            });
            return Ok(json!({ "open": false }));
        };
        let value = Self::field_of_selected(entity, &component, &path, cx)?;
        let rgba = reflect::color_linear(&value).ok_or_else(|| anyhow::anyhow!("{path} is not an RGB colour"))?;
        let label = format!("{} › {}", short(&component), path.trim_start_matches('.'));
        let picker = details.update(cx, |details, cx| {
            details.open_picker(ColorTarget { entity, component, path, label, script: None, zone: None }, value, rgba, at, None, cx)
        });
        if eyedropper {
            picker.update(cx, |picker, cx| picker.start_eyedropper(cx));
        }
        cx.refresh_windows();
        Ok(json!({ "open": true, "color": rgba, "eyedropper": eyedropper }))
    }
}

/// The value to write for the colour `rgba` picked.
fn written_color(target: &ColorTarget, like: &Value, rgba: [f32; 4]) -> Value {
    match (&target.script, target.zone) {
        (Some(name), _) => script::with_override(like, name, Some(script::color_text(rgba.map(f64::from)))),
        (None, Some(index)) => zone::with_color(like, index, rgba),
        (None, None) => reflect::color_with_linear(like, rgba),
    }
}

/// The scale of a Transform: it has the lock.
fn is_scale(component: &str, path: &str) -> bool {
    component == brp::TRANSFORM && path == ".scale"
}

/// Turns the scale lock on or off (a preference).
pub fn toggle_scale_lock(cx: &mut gpui::App) {
    crate::settings::update(cx, |settings| settings.scale_locked = !settings.scale_locked);
}

pub(crate) use crate::ui::{RESET_COLOR, reset_button};

/// The elements of a list shown: beyond that, only how many there are is read.
const LIST_SHOWN: usize = 64;

impl DetailsPanel {
    /// A list: how many elements, a button to add one and for each
    /// element one to remove it.
    #[allow(clippy::too_many_arguments)]
    fn render_list(&mut self, entity: u64, component: &str, field: &Field, items: &[Field], new: Option<&Value>, depth: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = |what: &str| SharedString::from(format!("{entity}|{component}|{}|{what}", field.path));
        let list = field.raw.as_array().cloned().unwrap_or_default();
        let count = match items.len() {
            0 => tr("Empty"),
            1 => tr("1 element"),
            n => trf("{count} elements", &[("count", &n)]).into(),
        };
        let add = new.map(|new| {
            let after: Vec<Value> = list.iter().chain([new]).cloned().collect();
            row_button(id("add"), "create", tr("Add Element")).on_click(writes(entity, component, field, json!(after), cx))
        });
        let value_label = tr("value");
        let mut column = div().flex().flex_col().child(ui::property_row(
            row_label(if field.label.is_empty() { &value_label } else { &field.label }, depth),
            div().flex().flex_1().items_center().child(div().flex_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(count)).children(add),
        ));
        for (index, item) in items.iter().take(LIST_SHOWN).enumerate() {
            let mut after = list.clone();
            after.remove(index);
            let remove = row_button(id(&format!("remove-{index}")), "trash", tr("Remove Element")).on_click(writes(entity, component, field, json!(after), cx));
            column = column.child(
                div()
                    .flex()
                    .pr_2()
                    .child(div().flex_1().min_w(px(0.)).child(self.render_field(entity, component, item, depth + 1, window, cx)))
                    .child(div().h(px(ui::ROW_HEIGHT)).pr_1().flex().items_center().border_b_1().border_color(rgb(ui::ROW_LINE)).child(remove)),
            );
        }
        if items.len() > LIST_SHOWN {
            let more = trf("and {count} more", &[("count", &(items.len() - LIST_SHOWN))]);
            column = column.child(div().pl(px(130.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(more));
        }
        column.into_any_element()
    }
}

/// A click that writes `after` into the field.
fn writes(entity: u64, component: &str, field: &Field, after: Value, cx: &mut Context<DetailsPanel>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + use<> {
    let (panel, component, field) = (cx.entity().downgrade(), component.to_owned(), field.clone());
    move |_, _, cx| {
        let _ = panel.update(cx, |this, cx| this.write(entity, &component, &field, after.clone(), cx));
    }
}

/// A button with the icon only, at the end of a field's row.
fn row_button(id: SharedString, icon: &str, hint: SharedString) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .cursor_pointer()
        .hover(|this| this.bg(rgb(0x3d3d3d)))
        .child(crate::icons::icon(icon, 0xa0a0a0, 12.))
        .tooltip(ui::tooltip(hint))
}

/// The section of the computed values, in `DetailsPanel::collapsed` when it is open.
const ADVANCED: &str = "advanced";

/// How objects are tied together: the tree and the commands show and change it.
const TIES: &[&str] = &[
    crate::brp::CHILD_OF,
    "oxide_runtime::actors::Actor",
    "oxide_runtime::actors::ActorObject",
    "oxide_runtime::actors::ActorPart",
    "oxide_runtime::actors::ActorState",
];

/// Components computed by Bevy, and the numbers by which the level knows its objects: they are
/// shown closed and read-only, like the advanced properties of another engine.
const DERIVED: &[&str] = &[
    "oxide_net::id::ObjectId",
    "oxide_runtime::numbers::LevelObject",
    "bevy_transform::components::global_transform::GlobalTransform",
    "bevy_transform::components::transform::TransformTreeChanged",
    "bevy_ecs::hierarchy::Children",
    "bevy_camera::primitives::Aabb",
    "bevy_camera::primitives::Frustum",
    "bevy_camera::primitives::CascadesFrusta",
    "bevy_camera::visibility::InheritedVisibility",
    "bevy_camera::visibility::ViewVisibility",
    "bevy_camera::visibility::VisibilityClass",
    "bevy_camera::visibility::VisibleEntities",
    "bevy_camera::visibility::CascadesVisibleEntities",
    "bevy_light::cascade::Cascades",
    "bevy_pbr::prepass::PreviousGlobalTransform",
];

/// The components of what looks along its own -Z, like Bevy's cameras. Their
/// angles in Details start from the view along X.
const LOOKERS: &[&str] = &["Camera", "Camera3d", "DirectionalLight", "SpotLight", "RectLight", "Projector", "LaserProjector"];

fn short(type_path: &str) -> &str {
    // `bevy_transform::components::transform::Transform` → `Transform`;
    // the generic parameters stay whole.
    let base = type_path.split('<').next().unwrap_or(type_path);
    let start = base.rfind("::").map(|i| i + 2).unwrap_or(0);
    &type_path[start..]
}

/// The value to write into the game for a typed or dragged number.
fn number_value(binding: &Binding, v: f64) -> Option<Value> {
    match &binding.slot {
        Slot::Float(_) => Some(json!(v)),
        Slot::Radians(_) => Some(json!(v.to_radians())),
        Slot::Int => Some(json!(v.round() as i64)),
        Slot::Text | Slot::Name | Slot::ScriptText(_) => None,
        Slot::ScriptNumber { name, integer, .. } => Some(script::with_override(&binding.raw, name, Some(script::number_text(v, *integer)))),
        Slot::ScriptVector(name, axis, values) => {
            let mut values = *values;
            values[*axis] = v;
            let text = values.iter().map(|value| script::number_text(*value, false)).collect::<Vec<_>>().join(", ");
            Some(script::with_override(&binding.raw, name, Some(text)))
        }
        Slot::VectorAxis { axis, values, proportional } => Some(json!(vector_with_axis(values, *axis, v, *proportional))),
        Slot::ScriptColor(name, channel, values) => {
            let mut values = *values;
            values[*channel] = v;
            Some(script::with_override(&binding.raw, name, Some(script::color_text(values))))
        }
        Slot::Euler(axis, euler, looker) => {
            let mut euler = *euler;
            euler[*axis] = v;
            Some(json!(reflect::euler_deg_to_quat(euler, *looker)))
        }
        Slot::ColorChannel(channel) => reflect::color_with_channel(&binding.raw, channel, v),
        Slot::AnimParam(name) => Some(animator::with_param(&binding.raw, name, Some(json!({ "Float": v })))),
        Slot::GraphNumber(name, _) => Some(procedural::with_parameter(&binding.raw, name, Some(v))),
        Slot::ZoneNumber(index) => Some(zone::with_number(&binding.raw, *index, v)),
        Slot::ZoneVector(index, axis, values) => Some(zone::with_axis(&binding.raw, *index, *axis, *values, v)),
    }
}

/// A vector with one axis changed. `proportional` (the scale lock): the
/// other axes keep their ratio to it.
fn vector_with_axis(values: &[f64], axis: usize, value: f64, proportional: bool) -> Vec<f64> {
    let mut out = values.to_vec();
    let old = values[axis];
    if !proportional {
        out[axis] = value;
    } else if old.abs() > 1e-9 {
        let ratio = value / old;
        out.iter_mut().for_each(|other| *other *= ratio);
        out[axis] = value;
    } else {
        // From zero there is no ratio: every axis takes the value.
        out.iter_mut().for_each(|other| *other = value);
    }
    out
}

/// By how much the value changes per dragged pixel: degrees for rotations,
/// thousandths for color channels, for the rest in proportion to the value
/// (0.01 around 1, 0.1 around 10, 1 around 100).
fn scrub_step(slot: &Slot, start: f64) -> f64 {
    match slot {
        Slot::Euler(..) | Slot::Radians(_) => 0.5,
        Slot::ColorChannel(_) | Slot::ScriptColor(..) => 0.005,
        Slot::Int | Slot::ScriptNumber { integer: true, .. } => 0.25,
        _ => number_box::free_step(start),
    }
}

/// The bar or dial of the field.
fn gauge(slot: &Slot) -> Gauge {
    match slot {
        Slot::Euler(..) | Slot::Radians(_) => Gauge::Angle,
        Slot::Float(Some((min, max))) | Slot::ScriptNumber { range: Some((min, max)), .. } | Slot::GraphNumber(_, Some((min, max))) => Gauge::bar(Some(*min), Some(*max), 1.),
        // The color channels: the bar goes from 0 to 1 (beyond, HDR, it is typed);
        // the hue of the HSL/HSV spaces in degrees.
        Slot::ColorChannel(channel) if channel == "hue" => Gauge::bar(Some(0.), Some(360.), 1.),
        Slot::ColorChannel(_) | Slot::ScriptColor(..) => Gauge::bar(Some(0.), Some(1.), 1.),
        _ => Gauge::None,
    }
}

/// The limits that dragging does not pass.
fn limits(slot: &Slot) -> (Option<f64>, Option<f64>) {
    match slot {
        Slot::Radians(Some((min, max))) | Slot::ScriptNumber { range: Some((min, max)), .. } | Slot::GraphNumber(_, Some((min, max))) => (Some(*min), Some(*max)),
        Slot::ColorChannel(_) | Slot::ScriptColor(..) => (Some(0.), None),
        _ => (None, None),
    }
}

/// What is known about a field from its name, besides the type.
enum Hint {
    None,
    /// The sensible values lie in the range: the bar.
    Range((f64, f64)),
    /// An angle in radians (Bevy writes them that way): it is shown in degrees.
    Radians(Option<(f64, f64)>),
}

fn hint(path: &str) -> Hint {
    let name = path.rsplit('.').next().unwrap_or(path);
    match name {
        // Spot light cones and the field of view of cameras.
        "inner_angle" | "outer_angle" => Hint::Radians(Some((0., 90.))),
        "fov" => Hint::Radians(Some((1., 179.))),
        "metallic" | "perceptual_roughness" | "roughness" | "reflectance" | "opacity" | "alpha" | "specular_transmission" | "diffuse_transmission" | "clearcoat"
        | "clearcoat_perceptual_roughness" | "anisotropy_strength" => Hint::Range((0., 1.)),
        "ior" => Hint::Range((1., 3.)),
        "thickness" => Hint::Range((0., 10.)),
        // The level's sky (Sky).
        "time_of_day" => Hint::Range((0., 24.)),
        "latitude" => Hint::Range((-90., 90.)),
        "day_of_year" => Hint::Range((1., 365.)),
        "north" | "wind_direction" | "direction" => Hint::Range((0., 360.)),
        // The weather values and the surface state (`Sky.overrides`, `Sky.surface`).
        "cloud_coverage" | "fog" | "rain" | "snow" | "dust" | "thunder" | "gusts" | "wetness" | "puddles" | "snow_cover" | "dust_cover" => Hint::Range((0., 1.)),
        "speed" => Hint::Range((0., 30.)),
        _ => Hint::None,
    }
}

/// Three decimals are enough in the inspector; angles have two.
fn format_float(value: f64) -> String {
    number_box::format_with(value, 3)
}

fn format_angle(degrees: f64) -> String {
    number_box::format_with(degrees, 2)
}

/// The header of a group: triangle, name and, if the group has an
/// `enabled` that is on, a colored dot (visible even when closed).
fn group_header(
    id: SharedString,
    label: &str,
    depth: usize,
    folded: bool,
    enabled: bool,
    tip: Option<SharedString>,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let name = div()
        .flex()
        .items_center()
        .gap_1()
        .child(div().flex_shrink_0().text_size(px(9.)).text_color(rgb(ui::TEXT_DIM)).child(if folded { "▶" } else { "▼" }))
        .child(ui::pretty_name(label))
        .when(enabled, |this| {
            this.child(
                div()
                    .id(SharedString::from(format!("{id}-on")))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(ui::ACCENT))
                    .flex_shrink_0()
                    .tooltip(ui::tooltip(tr("Enabled"))),
            )
        });
    div()
        .id(id)
        .flex()
        .w_full()
        .cursor_pointer()
        .hover(|this| this.bg(rgb(ui::ROW_HOVER)))
        .child(ui::property_label(name, depth))
        .when_some(tip, |this, tip| this.tooltip(long_tooltip(tip)))
        .on_click(on_click)
}

/// A tooltip of a sentence or two: it wraps instead of growing wide.
fn long_tooltip(text: SharedString) -> impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView + 'static {
    ui::tooltip_element(move |_, _| div().max_w(px(320.)).child(text.clone()).into_any_element())
}

fn row_label(label: &str, depth: usize) -> Div {
    ui::property_label(ui::pretty_name(label), depth)
}

/// The other components a typed expression can name (`x*2` in the Y field),
/// with the values shown in the panel.
fn expression_vars(slot: &Slot) -> Vec<(&'static str, f64)> {
    const AXES: [&str; 4] = ["x", "y", "z", "w"];
    match slot {
        Slot::VectorAxis { values, .. } => AXES.into_iter().zip(values.iter().copied()).collect(),
        Slot::Euler(_, euler, _) => AXES.into_iter().zip(euler.iter().copied()).collect(),
        Slot::ScriptVector(_, _, values) | Slot::ZoneVector(_, _, values) => AXES.into_iter().zip(values.iter().copied()).collect(),
        Slot::ScriptColor(_, _, values) => ["r", "g", "b", "a"].into_iter().zip(values.iter().copied()).collect(),
        _ => Vec::new(),
    }
}

/// How much an arrow key changes a field: a degree, a unit, a hundredth of
/// the range, a tenth for the rest (a colour channel a hundredth).
fn arrow_step(slot: &Slot) -> f64 {
    match slot {
        Slot::Euler(..) | Slot::Radians(_) | Slot::Int | Slot::ScriptNumber { integer: true, .. } => 1.,
        Slot::Float(Some((min, max))) | Slot::ScriptNumber { range: Some((min, max)), .. } | Slot::GraphNumber(_, Some((min, max))) => ((max - min) / 100.).max(1e-4),
        Slot::ColorChannel(_) | Slot::ScriptColor(..) => 0.01,
        _ => 0.1,
    }
}

/// The numeric field open for typing.
fn editing_box(input: &Entity<InputState>, axis: Option<(String, Hsla)>) -> Div {
    let mut field = crate::material::fields::text_box(input);
    if let Some((letter, color)) = axis {
        field = field.prefix(div().text_xs().text_color(color).child(letter));
    }
    div().flex_1().min_w(px(60.)).child(field)
}

panel_presentation!(DetailsPanel, PanelKind::Details);

impl BasePanel for DetailsPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Details.name()
    }
}

impl Render for DetailsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_id = window.window_handle().window_id();
        if self.inputs_window != Some(window_id) {
            self.inputs.clear();
            self.search = None;
            self.inputs_window = Some(window_id);
        }
        self.field_order.clear();
        let search = self.search_input(window, cx);
        if let Some(text) = self.pending_search.take() {
            search.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        if let Some(wanted) = self.pending_add_popup.take() {
            if wanted.is_some() != self.add_popup.is_some() {
                self.toggle_add_popup(window, cx);
            }
            if let (Some(text), Some((input, _))) = (wanted, &self.add_popup) {
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            }
        }
        let query = search.read(cx).value().trim().to_lowercase();
        self.searching = !query.is_empty();
        let session = Session::global(cx);
        self.refresh_pinned(cx);
        let (selected, details, schema, name, selection_count) = {
            let state = session.read(cx);
            match &self.pinned {
                // Pinned: the entity and the components read from here, filtered.
                Some(pinned) => {
                    let details = pinned.data.clone().map(|mut data| {
                        data.values.retain(|(name, _)| pinned.shows(name));
                        data.unreadable.retain(|(name, _)| pinned.shows(name));
                        data
                    });
                    let own = pinned.data.as_ref().and_then(|data| data.values.iter().find(|(name, _)| name == brp::NAME));
                    let own = own.and_then(|(_, value)| value.as_str()).map(str::to_owned);
                    let name = pinned.entity.map(|id| own.unwrap_or_else(|| state.display_name(id)));
                    (pinned.entity, details, state.schema.clone(), name, 1)
                }
                None => {
                    let selection_count = state.selection.len();
                    let details = state
                        .details
                        .as_ref()
                        .filter(|details| Some(details.entity) == state.selected)
                        .map(|details| details.components.clone());
                    let name = state.selected.map(|id| state.display_name(id));
                    (state.selected, details, state.schema.clone(), name, selection_count)
                }
            }
        };
        // Only some components, in a panel of something else.
        let pinned = self.pinned.as_ref().is_some_and(|pinned| pinned.filter.is_some());
        let main = self.pinned.is_none();
        let empty_text = self.pinned.as_ref().map(|p| p.empty.clone());
        if self.entity != selected {
            self.entity = selected;
            self.inputs.clear();
            self.picker = None;
            self.curve = None;
        }
        self.bindings.clear();

        let mut body = div().flex().flex_col();
        // Edit Pivot in progress: the marker is selected, the bar says what to do.
        if main && session.read(cx).pivot_edit.is_some() {
            body = body.child(pivot_edit_bar(cx));
        }
        match (selected, details) {
            (None, _) => {
                body = body.child(empty_message(
                    empty_text.unwrap_or_else(|| tr("Select an entity in the Outliner or in the Viewport.")),
                ));
            }
            (Some(_), None) => {
                body = body.child(empty_message(tr("Reading components…")));
            }
            (Some(entity), Some(components)) => {
                // The default of every component, field by field: Reset to Default.
                self.defaults = components
                    .defaults
                    .iter()
                    .map(|(name, value)| {
                        let mut by_path = HashMap::new();
                        reflect::values_by_path(&reflect::build_field(&schema, Some(name), "", "", value), &mut by_path);
                        (name.clone(), by_path)
                    })
                    .collect();
                // An instance of an actor, or one of its objects: which ones there are.
                if main && query.is_empty() && let Some(tree) = components.actor.as_ref().filter(|tree| !tree.objects.is_empty()) {
                    body = body.child(crate::actor_tree::section(tree, entity, cx));
                }
                let mut values = components.values;
                // Name and Transform first, then what the entity is for
                // (a rig, before the many fields of its camera); then in alphabetical order.
                let rank = |name: &str| match name {
                    brp::NAME => 0,
                    brp::TRANSFORM => 1,
                    component_info::CAMERA_RAIL | component_info::CAMERA_TOUR | component_info::CAMERAMAN => 2,
                    _ => 3,
                };
                values.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then_with(|| short(&a.0).cmp(short(&b.0))));
                // Meshes have the graph material row (assignment by dragging).
                if !pinned && has_mesh(&values, &components.unreadable) && matches_query(&tr("Material"), &query) {
                    let current = values
                        .iter()
                        .find(|(name, _)| name == oxide_protocol::material::GRAPH_MATERIAL)
                        .and_then(|(_, value)| value.get("material").and_then(Value::as_str).map(str::to_owned));
                    body = body.child(material_row(entity, current, cx));
                }
                // A model placed in the level: one material per glTF material.
                if let Some(slots) = components.material_slots.filter(|slots| !slots.is_empty()) {
                    values.retain(|(name, _)| name != oxide_protocol::material::MODEL_MATERIALS);
                    if !pinned && (query.is_empty() || matches_query(&tr("Materials"), &query)) {
                        body = body.child(material_slots(entity, &slots, cx));
                    }
                }
                // A model placed in the level: its pivot can be moved by hand.
                let model = values
                    .iter()
                    .find(|(name, _)| name.ends_with("::AssetInstance"))
                    .and_then(|(_, value)| value.get("path").and_then(Value::as_str))
                    .filter(|path| {
                        let lower = path.to_ascii_lowercase();
                        lower.ends_with(".glb") || lower.ends_with(".gltf")
                    });
                if main && model.is_some() && session.read(cx).pivot_edit.is_none() && matches_query(&tr("Pivot"), &query) {
                    body = body.child(pivot_row(entity));
                }
                if !pinned && query.is_empty() {
                    body = body.children(used_assets(entity, &values, &components.assets, cx));
                }
                if !pinned {
                    live::LiveBindings::poll(self, entity, cx);
                    if query.is_empty() {
                        body = body.children(self.live.section());
                        body = body.children(components.vertex_paint.then(|| vertex_paint_row(cx)));
                    }
                }
                // What the engine computes goes at the bottom, closed, like the
                // advanced properties of another engine.
                let (derived, values): (Vec<_>, Vec<_>) = values.into_iter().filter(|(name, _)| !TIES.contains(&name.as_str())).partition(|(name, _)| DERIVED.contains(&name.as_str()));
                let mut shown = 0;
                self.looker = values.iter().any(|(name, _)| LOOKERS.contains(&short(name)));
                for (component, value) in values {
                    if let Some(section) = self.render_component(entity, &component, &value, &schema, &query, window, cx) {
                        body = body.child(section);
                        shown += 1;
                    }
                }
                if shown == 0 && !query.is_empty() {
                    body = body.child(empty_message(trf("No properties match \"{query}\".", &[("query", &query)]).into()));
                }
                let open = self.collapsed.contains(ADVANCED);
                body = body.child(
                    div()
                        .id("details-advanced")
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .h(px(24.))
                        .border_t_1()
                        .border_color(rgb(ui::BORDER))
                        .cursor_pointer()
                        .text_sm()
                        .text_color(rgb(ui::TEXT_DIM))
                        .child(div().text_xs().child(if open { "▼" } else { "▶" }))
                        .child(tr("Advanced"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.collapsed.remove(ADVANCED) {
                                this.collapsed.insert(ADVANCED.to_owned());
                            }
                            cx.notify();
                        })),
                );
                if open {
                    for (component, value) in derived {
                        body = body.children(self.render_component(entity, &component, &value, &schema, &query, window, cx));
                    }
                    if !components.unreadable.is_empty() {
                        let names: Vec<&str> = components.unreadable.iter().map(|(name, _)| short(name)).collect();
                        body = body.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(rgb(ui::TEXT_DIM))
                                .child(trf("Not editable here: {names}", &[("names", &names.join(", "))])),
                        );
                    }
                }
            }
        }

        div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .when(main, |this| this.child(bounds_tracker(PanelKind::Details)))
            .when(!pinned, |this| this.child(
                div()
                    .flex()
                    .items_center()
                    .px_2()
                    .py_1()
                    .bg(rgb(ui::HEADER_BG))
                    .border_b_1()
                    .border_color(rgb(ui::BORDER))
                    .gap_2()
                    .text_sm()
                    .child(div().flex_1().child(name.unwrap_or_else(|| tr("Nothing selected").to_string())))
                    // With several entities selected the main one is shown (the last).
                    .when(selection_count > 1, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(rgb(ui::WARN))
                                .child(trf("{count} selected, showing the last", &[("count", &selection_count)])),
                        )
                    })
                    .when(selected.is_some(), |this| {
                        this.child(ui::tool_button("details-add-component", tr("+ Add Component"), self.add_popup.is_some(), {
                            let this = cx.entity();
                            move |_, window, cx| this.update(cx, |this, cx| this.toggle_add_popup(window, cx))
                        }))
                    }),
            ))
            .when(selected.is_some(), |this| {
                this.child(
                    div().px_2().py(px(5.)).bg(rgb(ui::PANEL_BG)).border_b_1().border_color(rgb(ui::BORDER)).child(
                        crate::material::fields::text_box(&search)
                            .prefix(gpui_component::Icon::new(gpui_component::IconName::Search).text_color(rgb(ui::TEXT_DIM)))
                            .cleanable(true),
                    ),
                )
            })
            .children(match (self.add_popup.as_ref(), selected) {
                (Some((input, _)), Some(entity)) => {
                    let input = input.clone();
                    Some(self.render_add_popup(entity, &input, &schema, cx))
                }
                _ => None,
            })
            .child(
                ui::scroll_column("details-scroll", &self.scroll, |this| this.child(body.pr(px(10.)))),
            )
            .children(self.curve.as_ref().map(|edit| curve_editor::overlay(edit.editor.clone(), edit.at)))
            .children(self.picker.as_ref().map(|edit| crate::material::editor::picker_overlay(edit.picker.clone(), edit.at)))
            // During a drag the mouse is followed over the whole window.
            // Always listening: in a quick click the release arrives before the
            // draw that follows the press.
            .child({
                let panel = cx.entity().downgrade();
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let moved = panel.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = moved.update(cx, |this, cx| match event.pressed_button {
                                    Some(MouseButton::Left) => this.scrub_move(event, cx),
                                    // The release happened outside the window.
                                    _ => this.scrub_end(window, cx),
                                });
                            }
                        });
                        let released = panel.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                                let _ = released.update(cx, |this, cx| this.scrub_end(window, cx));
                            }
                        });
                    },
                )
                .absolute()
                .size_0()
            })
    }
}

impl DetailsPanel {
    /// A component: the header and the fields. With a search, only if the name
    /// of the component or of some field contains it (open, with those fields).
    #[allow(clippy::too_many_arguments)]
    fn render_component(
        &mut self,
        entity: u64,
        component: &str,
        value: &Value,
        schema: &Schema,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let derived = DERIVED.contains(&component);
        let title = ui::pretty_name(short(component));
        let mut field = reflect::build_field(schema, Some(component), "", "", value);
        // Groups that do not apply to the current settings (the other views of a Cameraman).
        let hidden = component_info::hidden_groups(component, value);
        if let FieldKind::Group(children) = &mut field.kind {
            children.retain(|child| !hidden.contains(&child.label.as_str()));
        }
        if !query.is_empty() && !matches_query(&title, query) {
            field = filter_field(field, query)?;
        }
        // `collapsed` holds the sections whose state has been inverted by hand.
        let collapsed = query.is_empty() && derived != self.collapsed.contains(component);
        let toggle_key = component.to_owned();
        // Name and Transform stay: without them, the entity would vanish from the Outliner.
        let removable = !derived && component != brp::NAME && component != brp::TRANSFORM;
        let remove_path = component.to_owned();
        let header = div()
            .id(SharedString::from(format!("component-{component}")))
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(24.))
            .bg(rgb(ui::SECTION_BG))
            .border_t_1()
            .border_color(rgb(ui::BORDER))
            .cursor_pointer()
            .text_sm()
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(if collapsed { "▶" } else { "▼" }))
            .child(div().flex_1().font_weight(gpui::FontWeight::SEMIBOLD).text_color(rgb(0xe8e8e8)).child(title))
            .when(removable, |this| {
                this.child(
                    div()
                        .id(SharedString::from(format!("remove-{component}")))
                        .px_1()
                        .rounded(px(3.))
                        .text_xs()
                        .text_color(rgb(ui::TEXT_DIM))
                        .hover(|this| this.bg(rgb(0x5a2a2a)).text_color(rgb(0xffffff)))
                        .child("✕")
                        .tooltip(ui::tooltip(tr("Remove Component")))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let component = remove_path.clone();
                            Session::global(cx).update(cx, |session, cx| session.remove_component(entity, component, cx));
                        }),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed.remove(&toggle_key) {
                    this.collapsed.insert(toggle_key.clone());
                }
                cx.notify();
            }));

        let mut section = div().flex().flex_col().child(header);
        if !collapsed {
            if derived {
                field = read_only(field);
            }
            self.fold_top_groups = match &field.kind {
                FieldKind::Group(children) => {
                    children.iter().filter(|c| !c.label.is_empty() && matches!(c.kind, FieldKind::Group(_))).count() >= FOLD_GROUPS_FROM
                }
                _ => false,
            };
            if component == component_info::CAMERA_RAIL && query.is_empty() {
                section = section.child(self.rail_transport(entity, cx));
            }
            section = section.child(self.render_field(entity, component, &field, 0, window, cx));
        }
        Some(section.into_any_element())
    }

    /// Opens (with a search) or closes the Add Component list of the main
    /// Details panel (control API).
    pub fn set_add_popup(search: Option<String>, cx: &mut gpui::App) {
        let details = cx.global::<super::Panels>().details.clone();
        details.update(cx, |details, cx| {
            details.pending_add_popup = Some(search);
            cx.notify();
        });
        cx.refresh_windows();
    }

    /// Sets the quick search of the main Details panel (control API).
    pub fn set_search(text: String, cx: &mut gpui::App) {
        let details = cx.global::<super::Panels>().details.clone();
        details.update(cx, |details, cx| {
            details.pending_search = Some(text);
            cx.notify();
        });
        cx.refresh_windows();
    }

    fn search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some((input, _)) = &self.search {
            return input.clone();
        }
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_placeholder(tr("Search properties"), window, cx);
            input
        });
        let subscription = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.search = Some((input.clone(), subscription));
        input
    }
}

/// `true` if the name contains the search (already lowercase), written as
/// the inspector shows it or as it is in the code.
fn matches_query(name: &str, query: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(query) || ui::pretty_name(name).to_lowercase().contains(query)
}

/// The field with only the rows that match the search: a group or a
/// list whose name matches stays whole.
fn filter_field(field: Field, query: &str) -> Option<Field> {
    if !field.label.is_empty() && matches_query(&field.label, query) {
        return Some(field);
    }
    match field.kind {
        FieldKind::Group(children) => {
            let children: Vec<Field> = children.into_iter().filter_map(|child| filter_field(child, query)).collect();
            (!children.is_empty()).then(|| Field { kind: FieldKind::Group(children), ..field })
        }
        _ => None,
    }
}

/// The same field with all the values read-only.
fn read_only(field: Field) -> Field {
    let kind = match field.kind {
        FieldKind::Group(children) => FieldKind::Group(children.into_iter().map(read_only).collect()),
        FieldKind::List { items, .. } => FieldKind::Group(items.into_iter().take(LIST_SHOWN).map(read_only).collect()),
        FieldKind::ReadOnly(text) => FieldKind::ReadOnly(text),
        FieldKind::Float(value) => FieldKind::ReadOnly(format_float(value)),
        FieldKind::Vector { values, .. } => {
            FieldKind::ReadOnly(values.iter().map(|v| format_float(*v)).collect::<Vec<_>>().join("  "))
        }
        _ => FieldKind::ReadOnly(field.raw.to_string()),
    };
    Field { kind, ..field }
}

impl DetailsPanel {
    fn toggle_add_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.add_popup.take().is_some() {
            cx.notify();
            return;
        }
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_placeholder(tr("Search components…"), window, cx);
            input
        });
        let subscription = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.add_popup = Some((input, subscription));
        cx.notify();
    }

    fn render_add_popup(&mut self, entity: u64, input: &Entity<InputState>, schema: &Schema, cx: &mut Context<Self>) -> AnyElement {
        let query = input.read(cx).value().to_lowercase();
        let present: HashSet<String> = Session::global(cx)
            .read(cx)
            .details
            .as_ref()
            .map(|details| {
                details
                    .components
                    .values
                    .iter()
                    .map(|(name, _)| name.clone())
                    .chain(details.components.unreadable.iter().map(|(name, _)| name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let candidates: Vec<String> = schema
            .addable_components()
            .into_iter()
            .filter(|path| !present.contains(path))
            .filter(|path| query.is_empty() || path.to_lowercase().contains(&query))
            .take(200)
            .collect();
        let mut list = div().id("add-component-list").flex().flex_col().max_h(px(260.)).overflow_y_scrollbar();
        for (index, path) in candidates.into_iter().enumerate() {
            let short_name = short(&path).to_owned();
            let module = path.strip_suffix(&short_name).unwrap_or("").trim_end_matches("::").to_owned();
            let icon = component_info::icon(&path).map(|icon| crate::icons::icon(icon, 0xd0d0d0, 14.));
            let tip = component_info::description(&path).map(tr);
            list = list.child(
                div()
                    .id(("add-component", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(3.))
                    .cursor_pointer()
                    .hover(|this| this.bg(rgb(ui::SELECTED)))
                    .when_some(tip, |this, tip| this.tooltip(long_tooltip(tip)))
                    .child(div().w(px(14.)).flex_shrink_0().children(icon))
                    .child(div().text_sm().child(short_name))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(module))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.add_popup = None;
                        let component = path.clone();
                        Session::global(cx).update(cx, |session, cx| session.add_component(entity, component, cx));
                        cx.notify();
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .bg(rgb(0x262626))
            .border_b_1()
            .border_color(rgb(0x4a4a4a))
            .child(Input::new(input).xsmall())
            .child(list)
            .into_any_element()
    }
}

/// The "Material" row of entities with a mesh: the assigned material, which is
/// chosen from the list or dragged from the Content Browser.
fn material_row(entity: u64, current: Option<String>, cx: &mut Context<DetailsPanel>) -> AnyElement {
    use oxide_project::AssetKind;
    let pick = move |path: String, _: &mut Window, cx: &mut gpui::App| {
        Session::global(cx).update(cx, |session, cx| {
            if path.is_empty() {
                session.remove_component(entity, oxide_protocol::material::GRAPH_MATERIAL.to_owned(), cx);
            } else {
                session.assign_material(entity, path, cx);
            }
        });
    };
    let field = crate::asset_picker::field(
        format!("details-material-{entity}"),
        current.as_deref().unwrap_or_default(),
        vec![AssetKind::Material, AssetKind::MaterialInstance],
        pick,
        cx,
    );
    asset_row(tr("Material"), field)
}

/// The Materials section of a model placed in the level: a row per material
/// of its glTF. Empty is the material imported with the model, shown as such.
fn material_slots(entity: u64, slots: &[oxide_protocol::material::Slot], cx: &mut Context<DetailsPanel>) -> AnyElement {
    use oxide_project::AssetKind;
    let header = div()
        .id(SharedString::from(format!("material-slots-{entity}")))
        .flex()
        .items_center()
        .px_2()
        .h(px(24.))
        .bg(rgb(ui::SECTION_BG))
        .border_t_1()
        .border_color(rgb(ui::BORDER))
        .text_sm()
        .child(div().flex_1().font_weight(gpui::FontWeight::SEMIBOLD).text_color(rgb(0xe8e8e8)).child(tr("Materials")))
        .tooltip(ui::tooltip(tr("A material for each material of the model: the one imported with it, or one you pick here or drop from the Content Browser on the model or on its row.")));
    let mut section = div().flex().flex_col().child(header);
    for (index, slot) in slots.iter().enumerate() {
        let name = slot.name.clone();
        let pick = move |path: String, _: &mut Window, cx: &mut gpui::App| {
            let name = name.clone();
            Session::global(cx).update(cx, |session, cx| session.assign_slot_material(entity, name, path, cx));
        };
        // No material chosen: the slot shows the one imported with the model,
        // which is what the meshes show.
        let fallback = crate::asset_picker::Fallback {
            label: trf("{name} (imported)", &[("name", &slot.name)]).into(),
            picture: imported_swatch(slot.imported.as_ref()),
            hint: tr("The material imported with the model. Pick a material, or drop one here, to replace it."),
        };
        let field = crate::asset_picker::field_with(
            format!("details-slot-{entity}-{index}"),
            &slot.material,
            vec![AssetKind::Material, AssetKind::MaterialInstance],
            Some(fallback),
            pick,
            cx,
        );
        // A replaced slot gets the arrow back to the imported material.
        let field = if slot.material.is_empty() {
            field
        } else {
            let name = slot.name.clone();
            let reset = reset_button(SharedString::from(format!("details-slot-reset-{entity}-{index}")), tr("Reset to the imported material")).on_click(move |_, _, cx| {
                cx.stop_propagation();
                let name = name.clone();
                Session::global(cx).update(cx, |session, cx| session.assign_slot_material(entity, name, String::new(), cx));
            });
            div().flex_1().min_w(px(0.)).flex().items_center().gap(px(2.)).child(field).child(reset).into_any_element()
        };
        let label: SharedString = if slot.meshes > 1 { format!("{} ({})", slot.name, slot.meshes).into() } else { slot.name.clone().into() };
        section = section.child(asset_row(label, field));
    }
    section.into_any_element()
}

/// The picture of a material imported with a model: its base color, with the
/// texture icon when a texture paints it.
fn imported_swatch(imported: Option<&oxide_protocol::material::ImportedMaterial>) -> AnyElement {
    use oxide_project::AssetKind;
    let [r, g, b, _] = imported.map_or([0.5, 0.5, 0.5, 1.0], |material| material.base_color);
    let textured = imported.is_some_and(|material| material.textured);
    div()
        .size(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .overflow_hidden()
        .bg(gpui::Rgba { r, g, b, a: 1.0 })
        .border_b_2()
        .border_color(rgb(crate::panels::content_browser::kind_color(AssetKind::Material)))
        .when(textured, |this| this.child(div().opacity(0.85).child(crate::panels::content_browser::kind_icon_small(AssetKind::Texture))))
        .into_any_element()
}

/// The Pivot row of a model placed in the level: Edit Pivot.
fn pivot_row(entity: u64) -> AnyElement {
    let button = ui::icon_button(
        SharedString::from(format!("edit-pivot-{entity}")),
        "edit-pivot",
        Some(tr("Edit Pivot")),
        false,
        move |_, _, cx| Session::global(cx).update(cx, |session, cx| session.start_pivot_edit(entity, cx)),
    )
    .tooltip(ui::tooltip(tr("Move the pivot of this model by hand: a marker appears on it, move it with the gizmo and press Apply. Every instance of the model gets the new pivot.")));
    ui::property_row(ui::property_label(tr("Pivot"), 0), div().flex().child(button)).into_any_element()
}

/// The bar of Edit Pivot: what to do, Apply and Cancel.
fn pivot_edit_bar(cx: &mut Context<DetailsPanel>) -> AnyElement {
    let name = Session::global(cx).read(cx).pivot_edit.as_ref().map(|edit| crate::project::file_name(&edit.path).to_owned()).unwrap_or_default();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .bg(rgb(ui::SECTION_BG))
        .border_b_1()
        .border_color(rgb(ui::ACCENT))
        .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(trf("Edit Pivot: {name}", &[("name", &name)])))
        .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Move the Pivot marker with the gizmo to where the origin of the model goes, then Apply.")))
        .child(pivot_box_places())
        .child(
            div()
                .id("edit-pivot-vertex-hint")
                .flex()
                .items_center()
                .gap_1()
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .child(crate::icons::icon("snap-vertex", 0xc8c8c8, 13.))
                .child(tr("Hold V while dragging the marker to snap it to a vertex"))
                .tooltip(ui::tooltip(tr(
                    "Snap to Vertex (hold V): while you drag the marker with the gizmo, it jumps to the vertex of this model or of any other mesh nearest to the cursor. On an arrow only that axis changes, on a square only those two.",
                ))),
        )
        .child(
            div()
                .flex()
                .gap_1()
                .child(
                    ui::tool_button("edit-pivot-apply", tr("Apply"), true, |_, _, cx| Session::global(cx).update(cx, |session, cx| session.apply_pivot_edit(cx)))
                        .tooltip(ui::tooltip(tr("The marker becomes the pivot of the model"))),
                )
                .child(
                    ui::tool_button("edit-pivot-cancel", tr("Cancel"), false, |_, _, cx| Session::global(cx).update(cx, |session, cx| session.cancel_pivot_edit(cx)))
                        .tooltip(ui::tooltip(tr("The pivot stays where it was"))),
                ),
        )
        .into_any_element()
}

/// The places of the model's box the Edit Pivot marker jumps to: three quick
/// ones, then one row per axis that moves the marker along that axis only
/// (the centre of a face or a corner is a click per axis).
fn pivot_box_places() -> AnyElement {
    use crate::session::pivot::{BoxPlace, PivotTarget, Side};
    let jump = |place: BoxPlace| {
        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
            Session::global(cx).update(cx, |session, cx| session.move_pivot_marker(PivotTarget::Box(place), cx))
        }
    };
    let center = [Some(Side::Center); 3];
    let quick = div()
        .flex()
        .gap_1()
        .child(ui::tool_button("edit-pivot-center", tr("Center"), false, jump(center)).tooltip(ui::tooltip(tr("The pivot goes to the centre of the model's box"))))
        .child(
            ui::tool_button("edit-pivot-bottom-center", tr("Bottom Center"), false, jump([Some(Side::Center), Some(Side::Center), Some(Side::Min)]))
                .tooltip(ui::tooltip(tr("The pivot goes to the centre of the bottom of the model: it stands on the floor where you place it"))),
        )
        .child(
            ui::tool_button("edit-pivot-top-center", tr("Top Center"), false, jump([Some(Side::Center), Some(Side::Center), Some(Side::Max)]))
                .tooltip(ui::tooltip(tr("The pivot goes to the centre of the top of the model"))),
        );
    let mut grid = div().flex().flex_col().gap(px(3.)).child(quick);
    // X forward, Y right, Z up: the words of each side.
    let axes: [(&str, [&str; 3]); 3] = [("X", ["Back", "Center", "Front"]), ("Y", ["Left", "Center", "Right"]), ("Z", ["Bottom", "Center", "Top"])];
    for (axis, (name, words)) in axes.into_iter().enumerate() {
        let mut row = div().flex().items_center().gap_1().child(div().w(px(14.)).flex_none().text_xs().text_color(ui::axis_color(axis)).child(name));
        for (side, word) in [Side::Min, Side::Center, Side::Max].into_iter().zip(words) {
            let mut place: BoxPlace = [None; 3];
            place[axis] = Some(side);
            let id = SharedString::from(format!("edit-pivot-{}-{}", name.to_ascii_lowercase(), word.to_ascii_lowercase()));
            let hint = trf("Along {axis} only: the pivot goes to the {side} of the model's box, the other axes stay", &[("axis", &name), ("side", &tr(word).to_lowercase())]);
            row = row.child(ui::tool_button(id, tr(word), false, jump(place)).tooltip(ui::tooltip(hint)));
        }
        grid = grid.child(row);
    }
    grid.into_any_element()
}

fn asset_row(label: SharedString, field: AnyElement) -> AnyElement {
    ui::property_row(ui::property_label(label, 0), field).into_any_element()
}

/// How many assets are listed at most.
const USED_ASSETS: usize = 8;

/// The assets the game has loaded for the entity (the model, the materials) and
/// that no field already shows.
/// The object has painted vertices: the way to the panel that shows them.
fn vertex_paint_row(cx: &mut Context<DetailsPanel>) -> AnyElement {
    let open = ui::icon_button("details-vertex-paint", "vertex-paint", Some(tr("Vertex Paint")), false, cx.listener(|_, _, _, cx| {
        crate::workspace::Workspace::global(cx).update(cx, |workspace, cx| workspace.show_panel(crate::panels::PanelKind::VertexPaint, cx));
    }))
    .tooltip(ui::tooltip(tr("This object has vertex colors of its own: open the brush")));
    ui::property_row(ui::property_label(tr("Vertex Colors"), 0), open).into_any_element()
}

fn used_assets(entity: u64, values: &[(String, Value)], loaded: &[String], cx: &mut Context<DetailsPanel>) -> Vec<AnyElement> {
    let mut shown = HashSet::new();
    for (_, value) in values {
        crate::asset_actions::strings(value, &mut |text| {
            shown.insert(text.to_owned());
        });
    }
    let mut found: Vec<(String, oxide_project::AssetKind)> = Vec::new();
    if let Some(project) = &crate::project::ProjectState::global(cx).read(cx).current {
        for path in loaded {
            if let Some(source) = crate::asset_actions::source_of(path, project)
                && !shown.contains(&source)
                && let Some(record) = project.record(&source)
            {
                shown.insert(source.clone());
                found.push((source, record.kind));
            }
        }
    }
    found
        .into_iter()
        .take(USED_ASSETS)
        .map(|(path, kind)| {
            let reference = crate::asset_picker::reference(format!("{entity}|{path}"), &path, cx);
            asset_row(tr(crate::project::kind_label(kind)), reference)
        })
        .collect()
}

/// `true` if among the components there is a mesh (even if not readable via BRP).
fn has_mesh(readable: &[(String, Value)], unreadable: &[(String, String)]) -> bool {
    let is_mesh = |name: &str| name.ends_with("::Mesh3d") || name.ends_with("::Shape") || name == oxide_protocol::material::GRAPH_MATERIAL;
    readable.iter().any(|(name, _)| is_mesh(name)) || unreadable.iter().any(|(name, _)| is_mesh(name))
}

fn empty_message(text: SharedString) -> impl IntoElement {
    div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_scale_changes_every_axis_in_proportion() {
        assert_eq!(vector_with_axis(&[1., 2., 4.], 1, 3., false), vec![1., 3., 4.]);
        assert_eq!(vector_with_axis(&[1., 2., 4.], 1, 4., true), vec![2., 4., 8.]);
        // From zero there is no ratio: every axis takes the value.
        assert_eq!(vector_with_axis(&[0., 2., 4.], 0, 3., true), vec![3., 3., 3.]);
    }

    #[test]
    fn meshes_get_the_material_row() {
        let shape = vec![("oxide_runtime::primitives::Shape".to_owned(), json!({}))];
        assert!(has_mesh(&shape, &[]));
        assert!(has_mesh(&[], &[("bevy_mesh::components::Mesh3d".to_owned(), "no serialize".to_owned())]));
        assert!(!has_mesh(&[("bevy_light::point_light::PointLight".to_owned(), json!({}))], &[]));
    }

    #[test]
    fn the_search_keeps_matching_rows() {
        let leaf = |label: &str| Field { label: label.into(), path: format!(".{label}"), kind: FieldKind::Float(1.), raw: json!(1.) };
        let group = Field {
            label: String::new(),
            path: String::new(),
            kind: FieldKind::Group(vec![leaf("shadow_depth_bias"), leaf("intensity"), leaf("range")]),
            raw: json!({}),
        };
        let found = filter_field(group.clone(), "depth bias").expect("a match");
        let FieldKind::Group(children) = found.kind else { panic!() };
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].label, "shadow_depth_bias");
        assert!(filter_field(group, "nothing").is_none());
    }

    #[test]
    fn short_names() {
        assert_eq!(short("bevy_transform::components::transform::Transform"), "Transform");
        assert_eq!(
            short("bevy_pbr::mesh_material::MeshMaterial3d<bevy_pbr::pbr_material::StandardMaterial>"),
            "MeshMaterial3d<bevy_pbr::pbr_material::StandardMaterial>"
        );
    }

    #[test]
    fn scrub_step_follows_magnitude() {
        assert!((scrub_step(&Slot::Float(None), 0.3) - 0.01).abs() < 1e-9);
        assert!((scrub_step(&Slot::Float(None), 42.0) - 0.1).abs() < 1e-9);
        assert!((scrub_step(&Slot::Float(None), -250.0) - 1.0).abs() < 1e-9);
        assert_eq!(scrub_step(&Slot::Euler(0, [0.0; 3], false), 90.0), 0.5);
    }

    #[test]
    fn floats_read_well() {
        assert_eq!(format_float(1.0), "1.0");
        assert_eq!(format_float(0.12345), "0.123");
        assert_eq!(format_angle(-63.434_948), "-63.43");
        assert_eq!(format_float(-0.00001), "0.0");
    }

    #[test]
    fn angles_and_ranges_come_from_the_name() {
        assert!(matches!(hint(".outer_angle"), Hint::Radians(Some(_))));
        assert!(matches!(hint(".Perspective.fov"), Hint::Radians(_)));
        assert!(matches!(hint(".perceptual_roughness"), Hint::Range((0., 1.))));
        assert!(matches!(hint(".intensity"), Hint::None));
        assert_eq!(gauge(&Slot::Euler(0, [0.; 3], false)), Gauge::Angle);
        let radians = Binding { entity: 0, component: String::new(), path: String::new(), label: String::new(), raw: json!(0), slot: Slot::Radians(None), text: String::new() };
        assert_eq!(number_value(&radians, 180.), Some(json!(std::f64::consts::PI)));
    }
}
