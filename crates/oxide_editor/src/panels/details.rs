//! Details: l'inspector dell'entità selezionata, generato dallo schema di
//! reflection del gioco. Numeri, vettori, rotazioni (in gradi), booleani,
//! stringhe, scelte fra varianti e colori sono modificabili; il resto si
//! mostra in sola lettura.
//!
//! Ogni modifica passa da [`Session::edit_field`], che la scrive nel gioco e la
//! registra per l'annulla.
//!
//! Lo stesso pannello, "fissato" ([`DetailsPanel::pinned`]), mostra i
//! componenti scelti di un'entità indicata da un altro pannello (Render
//! Settings, Lights): li legge da sé via BRP, a intervalli.

use crate::i18n::{tr, trf};
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::brp;
use crate::reflect::{self, Field, FieldKind, Schema};
use crate::session::Session;
use crate::ui;
use crate::undo::Edit;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable as _, Hsla, SharedString, Subscription, Window, WindowId, div,
    prelude::*, px, rgb, rgba,
};
use gpui_component::Sizable as _;
use gpui_component::dock::BasePanel;
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Cosa rappresenta una casella di testo dell'inspector.
#[derive(Clone)]
enum Slot {
    Float,
    Int,
    Text,
    /// Il nome dell'entità (componente `Name`, sostituito per intero).
    Name,
    VectorAxis(usize, Vec<f64>),
    /// Un angolo euleriano (gradi) di una rotazione: si riscrive il quaternione.
    Euler(usize, [f64; 3]),
    ColorChannel(String),
}

/// Il legame fra una casella e il campo che modifica, aggiornato a ogni disegno.
#[derive(Clone)]
struct Binding {
    entity: u64,
    component: String,
    path: String,
    label: String,
    raw: Value,
    slot: Slot,
    /// Il testo mostrato per il valore attuale.
    text: String,
}

pub struct DetailsPanel {
    focus: FocusHandle,
    inputs: HashMap<String, (Entity<InputState>, Subscription)>,
    bindings: HashMap<String, Binding>,
    /// Le caselle si creano per una finestra: se il pannello passa in
    /// un'altra finestra si ricreano lì.
    inputs_window: Option<WindowId>,
    collapsed: HashSet<String>,
    entity: Option<u64>,
    /// Il popup "Add Component" aperto, con la sua casella di ricerca.
    add_popup: Option<(Entity<InputState>, Subscription)>,
    /// Modalità fissata: un'entità e i componenti da mostrare, letti da qui.
    pinned: Option<Pinned>,
}

/// Lo stato della modalità fissata.
struct Pinned {
    entity: Option<u64>,
    /// Percorsi dei componenti da mostrare.
    filter: Vec<String>,
    data: Option<brp::EntityComponents>,
    in_flight: bool,
    last: Option<std::time::Instant>,
    /// Testo quando non c'è un'entità.
    empty: SharedString,
}

/// Ogni quanto un pannello fissato rilegge i componenti.
const PINNED_REFRESH: std::time::Duration = std::time::Duration::from_millis(400);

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
            entity: None,
            add_popup: None,
            pinned: None,
        }
    }

    /// Un inspector fissato: mostra solo i componenti `filter` dell'entità
    /// scelta con [`Self::set_pinned_entity`], senza header.
    pub fn pinned(filter: &[&str], empty: SharedString, cx: &mut Context<Self>) -> Self {
        let mut panel = Self::new(cx);
        panel.pinned = Some(Pinned {
            entity: None,
            filter: filter.iter().map(|s| (*s).to_owned()).collect(),
            data: None,
            in_flight: false,
            last: None,
            empty,
        });
        panel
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

    /// Rilegge i componenti dell'entità fissata quando è il momento.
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
                    Err(_) => pinned.data = None,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        // Il timer: ridisegnare fa ripartire la lettura.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PINNED_REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// La casella per `key`, creata se manca; il testo segue il valore del
    /// gioco finché l'utente non ci sta scrivendo.
    fn input(&mut self, key: &str, binding: Binding, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let text = binding.text.clone();
        self.bindings.insert(key.to_owned(), binding);
        if let Some((input, _)) = self.inputs.get(key) {
            let input = input.clone();
            let focused = input.focus_handle(cx).is_focused(window);
            if !focused && input.read(cx).value().as_ref() != text {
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
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit(&commit_key, window, cx);
            }
        });
        self.inputs.insert(key.to_owned(), (input.clone(), subscription));
        input
    }

    /// Legge la casella e, se il valore è cambiato, lo scrive nel gioco.
    fn commit(&mut self, key: &str, _window: &mut Window, cx: &mut Context<Self>) {
        let (Some((input, _)), Some(binding)) = (self.inputs.get(key), self.bindings.get(key).cloned()) else {
            return;
        };
        let text = input.read(cx).value().trim().to_owned();
        if text == binding.text {
            return;
        }
        let number = || text.replace(',', ".").parse::<f64>().ok();
        let after = match &binding.slot {
            Slot::Float => number().map(|v| json!(v)),
            Slot::Int => number().map(|v| json!(v.round() as i64)),
            Slot::Text | Slot::Name => Some(json!(text)),
            Slot::VectorAxis(axis, values) => number().map(|v| {
                let mut values = values.clone();
                values[*axis] = v;
                json!(values)
            }),
            Slot::Euler(axis, euler) => number().map(|v| {
                let mut euler = *euler;
                euler[*axis] = v;
                json!(reflect::euler_deg_to_quat(euler))
            }),
            Slot::ColorChannel(channel) => number().and_then(|v| reflect::color_with_channel(&binding.raw, channel, v)),
        };
        let Some(after) = after else {
            // Testo non valido: si torna al valore del gioco.
            cx.notify();
            return;
        };
        let edit = Edit {
            label: binding.label.clone(),
            entity: binding.entity,
            component: binding.component.clone(),
            path: binding.path.clone(),
            before: binding.raw.clone(),
            after,
        };
        Session::global(cx).update(cx, |session, cx| session.edit_field(edit, cx));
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
                let input = self.input(&key(""), binding(Slot::Float, format_float(*value)), window, cx);
                number_box(&input, None).into_any_element()
            }
            FieldKind::Int(value) => {
                let input = self.input(&key(""), binding(Slot::Int, value.to_string()), window, cx);
                number_box(&input, None).into_any_element()
            }
            FieldKind::Text(text) => {
                let slot = if component == brp::NAME && field.path.is_empty() { Slot::Name } else { Slot::Text };
                let input = self.input(&key(""), binding(slot, text.clone()), window, cx);
                Input::new(&input).xsmall().into_any_element()
            }
            FieldKind::Bool(value) => {
                let value = *value;
                let field = field.clone();
                let component = component.to_owned();
                div()
                    .id(SharedString::from(key("bool")))
                    .size(px(16.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(rgb(0x4a4a4a))
                    .bg(rgb(if value { ui::ACCENT } else { ui::INPUT_BG }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .cursor_pointer()
                    .when(value, |this| this.child("✓"))
                    .on_click(cx.listener(move |this, _, _, cx| this.write(entity, &component, &field, json!(!value), cx)))
                    .into_any_element()
            }
            FieldKind::Vector { values, labels } => {
                let mut row = div().flex().gap_1().flex_1();
                for (axis, value) in values.iter().enumerate() {
                    let input = self.input(
                        &key(&axis.to_string()),
                        binding(Slot::VectorAxis(axis, values.clone()), format_float(*value)),
                        window,
                        cx,
                    );
                    row = row.child(number_box(&input, Some((labels[axis].to_uppercase(), ui::axis_color(axis).into()))));
                }
                row.into_any_element()
            }
            FieldKind::Rotation(quat) => {
                let euler = reflect::quat_to_euler_deg(*quat);
                let mut row = div().flex().gap_1().flex_1();
                for (axis, value) in euler.iter().enumerate() {
                    let input = self.input(
                        &key(&format!("e{axis}")),
                        binding(Slot::Euler(axis, euler), format_float(*value)),
                        window,
                        cx,
                    );
                    let letter = ["X", "Y", "Z"][axis].to_owned();
                    row = row.child(number_box(&input, Some((letter, ui::axis_color(axis).into()))));
                }
                row.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child("°")).into_any_element()
            }
            FieldKind::Color { variant, channels } => {
                let preview = reflect::color_preview(variant, channels);
                let mut row = div().flex().gap_1().flex_1().items_center();
                let swatch = match preview {
                    Some([r, g, b, a]) => rgba(
                        ((r.clamp(0.0, 1.0) * 255.0) as u32) << 24
                            | ((g.clamp(0.0, 1.0) * 255.0) as u32) << 16
                            | ((b.clamp(0.0, 1.0) * 255.0) as u32) << 8
                            | (a.clamp(0.0, 1.0) * 255.0) as u32,
                    ),
                    None => rgba(0x00000000),
                };
                row = row.child(div().size(px(18.)).rounded(px(3.)).border_1().border_color(rgb(0x4a4a4a)).bg(swatch));
                for (name, value) in channels {
                    let input = self.input(
                        &key(name),
                        binding(Slot::ColorChannel(name.clone()), format_float(*value)),
                        window,
                        cx,
                    );
                    let letter = name.chars().next().unwrap_or('?').to_uppercase().to_string();
                    row = row.child(number_box(&input, Some((letter, rgb(ui::TEXT_DIM).into()))));
                }
                row.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(variant.clone())).into_any_element()
            }
            FieldKind::Choice { selected, options } => {
                let mut row = div().flex().gap_1().flex_wrap();
                for option in options {
                    let field = field.clone();
                    let component = component.to_owned();
                    let value = option.clone();
                    row = row.child(ui::tool_button(
                        SharedString::from(key(&format!("choice-{option}"))),
                        option.clone(),
                        option == selected,
                        cx.listener(move |this, _, _, cx| this.write(entity, &component, &field, json!(value), cx)),
                    ));
                }
                row.into_any_element()
            }
            FieldKind::ReadOnly(text) => div()
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(text.clone())
                .into_any_element(),
            FieldKind::Group(children) => {
                let mut column = div().flex().flex_col();
                if !label.is_empty() {
                    column = column.child(row_label(&label, depth));
                }
                // Un gruppo senza etichetta (newtype) non aggiunge un livello.
                let child_depth = if label.is_empty() { depth } else { depth + 1 };
                for child in children {
                    column = column.child(self.render_field(entity, component, child, child_depth, window, cx));
                }
                return column.into_any_element();
            }
        };

        div()
            .flex()
            .items_center()
            .min_h(px(24.))
            .pr_2()
            .child(row_label(if label.is_empty() { &value_label } else { &label }, depth))
            .child(div().flex().flex_1().min_w(px(0.)).child(editor))
            .into_any_element()
    }
}

/// Componenti calcolati da Bevy: si mostrano chiusi e in sola lettura,
/// come le proprietà avanzate di Unreal.
const DERIVED: &[&str] = &[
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

fn short(type_path: &str) -> &str {
    // `bevy_transform::components::transform::Transform` → `Transform`;
    // i parametri generici restano interi.
    let base = type_path.split('<').next().unwrap_or(type_path);
    let start = base.rfind("::").map(|i| i + 2).unwrap_or(0);
    &type_path[start..]
}

fn format_float(value: f64) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".to_owned() } else { text.to_owned() }
}

fn row_label(label: &str, depth: usize) -> impl IntoElement {
    div()
        .w(px(130.))
        .flex_shrink_0()
        .pl(px(10. + depth as f32 * 12.))
        .text_xs()
        .text_color(rgb(ui::TEXT_DIM))
        .overflow_hidden()
        .whitespace_nowrap()
        .child(label.to_owned())
}

fn number_box(input: &Entity<InputState>, axis: Option<(String, Hsla)>) -> impl IntoElement {
    let mut field = Input::new(input).xsmall();
    if let Some((letter, color)) = axis {
        field = field.prefix(div().text_xs().text_color(color).child(letter));
    }
    div().flex_1().min_w(px(40.)).child(field)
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
            self.inputs_window = Some(window_id);
        }
        let session = Session::global(cx);
        self.refresh_pinned(cx);
        let (selected, details, schema, name, selection_count) = {
            let state = session.read(cx);
            match &self.pinned {
                // Fissato: l'entità e i componenti letti da qui, filtrati.
                Some(pinned) => {
                    let details = pinned.data.clone().map(|mut data| {
                        data.values.retain(|(name, _)| pinned.filter.iter().any(|f| f == name));
                        data.unreadable.retain(|(name, _)| pinned.filter.iter().any(|f| f == name));
                        data
                    });
                    let name = pinned.entity.map(|id| state.display_name(id));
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
        let pinned = self.pinned.is_some();
        let empty_text = self.pinned.as_ref().map(|p| p.empty.clone());
        if self.entity != selected {
            self.entity = selected;
            self.inputs.clear();
        }
        self.bindings.clear();

        let mut body = div().flex().flex_col();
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
                let mut values = components.values;
                // Prima Name e Transform, come in Unreal; poi in ordine alfabetico.
                let rank = |name: &str| match name {
                    brp::NAME => 0,
                    brp::TRANSFORM => 1,
                    _ => 2,
                };
                values.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then_with(|| short(&a.0).cmp(short(&b.0))));
                for (component, value) in values {
                    body = body.child(self.render_component(entity, &component, &value, &schema, window, cx));
                }
                if !components.unreadable.is_empty() {
                    let names: Vec<&str> = components.unreadable.iter().map(|(name, _)| short(name)).collect();
                    body = body.child(
                        div()
                            .px_2()
                            .py_2()
                            .text_xs()
                            .text_color(rgb(ui::TEXT_DIM))
                            .child(trf("Not readable over BRP: {names}", &[("names", &names.join(", "))])),
                    );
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
            .when(!pinned, |this| this.child(bounds_tracker(PanelKind::Details)))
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
                    // Con più entità selezionate si mostra la principale (l'ultima).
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
            .children(match (self.add_popup.as_ref(), selected) {
                (Some((input, _)), Some(entity)) => {
                    let input = input.clone();
                    Some(self.render_add_popup(entity, &input, &schema, cx))
                }
                _ => None,
            })
            .child(
                div()
                    .id("details-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

impl DetailsPanel {
    fn render_component(
        &mut self,
        entity: u64,
        component: &str,
        value: &Value,
        schema: &Schema,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let derived = DERIVED.contains(&component);
        // `collapsed` contiene le sezioni il cui stato è stato invertito a mano.
        let collapsed = derived != self.collapsed.contains(component);
        let title = if derived {
            trf("{name} (computed)", &[("name", &short(component))])
        } else {
            short(component).to_owned()
        };
        let toggle_key = component.to_owned();
        // Name e Transform restano: senza, l'entità sparirebbe dall'Outliner.
        let removable = !derived && component != brp::NAME && component != brp::TRANSFORM;
        let remove_path = component.to_owned();
        let header = div()
            .id(SharedString::from(format!("component-{component}")))
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(24.))
            .bg(rgb(0x2b2b2b))
            .border_t_1()
            .border_color(rgb(ui::BORDER))
            .cursor_pointer()
            .text_sm()
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(if collapsed { "▶" } else { "▼" }))
            .child(div().flex_1().child(title))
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
            let mut field = reflect::build_field(schema, Some(component), "", "", value);
            if derived {
                field = read_only(field);
            }
            section = section.child(div().py_1().child(self.render_field(entity, component, &field, 0, window, cx)));
        }
        section
    }
}

/// Lo stesso campo con tutti i valori in sola lettura.
fn read_only(field: Field) -> Field {
    let kind = match field.kind {
        FieldKind::Group(children) => FieldKind::Group(children.into_iter().map(read_only).collect()),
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
        let mut list = div().id("add-component-list").flex().flex_col().max_h(px(260.)).overflow_y_scroll();
        for (index, path) in candidates.into_iter().enumerate() {
            let short_name = short(&path).to_owned();
            let module = path.strip_suffix(&short_name).unwrap_or("").trim_end_matches("::").to_owned();
            list = list.child(
                div()
                    .id(("add-component", index))
                    .flex()
                    .gap_2()
                    .px_2()
                    .py(px(3.))
                    .cursor_pointer()
                    .hover(|this| this.bg(rgb(ui::SELECTED)))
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

fn empty_message(text: SharedString) -> impl IntoElement {
    div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names() {
        assert_eq!(short("bevy_transform::components::transform::Transform"), "Transform");
        assert_eq!(
            short("bevy_pbr::mesh_material::MeshMaterial3d<bevy_pbr::pbr_material::StandardMaterial>"),
            "MeshMaterial3d<bevy_pbr::pbr_material::StandardMaterial>"
        );
    }

    #[test]
    fn floats_are_compact() {
        assert_eq!(format_float(1.0), "1");
        assert_eq!(format_float(0.12345), "0.123");
        assert_eq!(format_float(-0.0001), "0");
    }
}
