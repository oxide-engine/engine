//! I widget a runtime: stati visivi, parti interne (riempimenti, cursori,
//! tendine, schede), valori e interazioni.
//!
//! I comportamenti di base (click, trascinamento dello slider, spunta, testo
//! modificabile, scorrimento con la rotella) sono quelli di `bevy_ui_widgets`;
//! qui si aggiungono lo stile per stato, i valori dai binding e le azioni.

use bevy::input_focus::InputFocus;
use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::ui::{Checked, InteractionDisabled, Pressed};
use bevy::ui_widgets::{Activate, SliderRange, SliderValue, ValueChange};
use oxide_gameplay::input::{InputMap, Rebinding};
use oxide_protocol::ui::{BindTarget, Binding, Style, WidgetKind, WidgetState};

use crate::actions::UiActionQueue;
use crate::binding::{Source, UiValue};
use crate::locale::{Strings, UiText};
use crate::nav::UiFocus;
use crate::root::{UiRootState, UiWidget, layers};
use crate::style::{self, SharedTheme};

/// Lo stile di un widget (o di una sua parte attivabile) e il suo stato.
#[derive(Component)]
pub struct UiWidgetStyle {
    /// Classi e stile in linea già fusi, con gli stati.
    pub style: Style,
    pub theme: SharedTheme,
    pub state: WidgetState,
    /// Fuori dal layout (binding `Visible`, pagine delle schede).
    pub hidden: bool,
    /// Binding `Visible` e `Enabled` falsi (un bit per binding): il widget è
    /// visibile o abilitato solo se lo dicono tutti.
    pub hidden_by: u32,
    pub disabled_by: u32,
    /// Colori dai binding `Background`/`Color`.
    pub background: Option<Color>,
    pub color: Option<Color>,
    /// Da riapplicare.
    pub dirty: bool,
    /// Rimodella il `Node` dopo lo stile (liste che scorrono, campi di testo).
    pub kind: Option<WidgetKind>,
}

impl UiWidgetStyle {
    pub fn new(style: Style, theme: SharedTheme, kind: Option<WidgetKind>) -> Self {
        Self {
            style,
            theme,
            state: WidgetState::default(),
            hidden: false,
            hidden_by: 0,
            disabled_by: 0,
            background: None,
            color: None,
            dirty: true,
            kind,
        }
    }
}

/// Le parti interne che seguono lo stile del widget.
#[derive(Component, Default, Clone)]
pub struct UiParts {
    /// Testi che prendono colore e font del widget.
    pub labels: Vec<Entity>,
    /// Riempimento (slider, barra): colore `accent`.
    pub fill: Option<Entity>,
    /// Cursore dello slider: colore `accent`.
    pub thumb: Option<Entity>,
    /// Binario (slider, barra, casella del toggle): colore `track`.
    pub track: Option<Entity>,
    /// Spunta del toggle: colore `accent`.
    pub mark: Option<Entity>,
}

/// Un'entità che può avere il focus con tastiera e gamepad. `order` è
/// l'ordine nel documento (per il focus iniziale).
#[derive(Component, Clone, Copy, Debug)]
pub struct UiFocusable {
    pub order: usize,
    /// La radice UI a cui appartiene.
    pub root: Entity,
}

/// I binding di un widget e l'ultimo valore visto.
#[derive(Component, Default)]
pub struct UiBindings(pub Vec<BindingSlot>);

pub struct BindingSlot {
    pub binding: Binding,
    pub source: Option<Source>,
    /// Entità e tick dell'ultima lettura: se non cambiano, niente da fare.
    pub last_tick: Option<(Entity, bevy::ecs::change_detection::Tick)>,
    pub last: Option<UiValue>,
    pub last_text: Option<String>,
    /// Il testo usa altri percorsi (`{Tipo.campo}`): si rilegge sempre.
    pub extra: bool,
}

/// Barra di progresso.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiProgress {
    pub value: f32,
    pub min: f32,
    pub max: f32,
}

impl UiProgress {
    pub fn fraction(&self) -> f32 {
        if self.max > self.min { ((self.value - self.min) / (self.max - self.min)).clamp(0.0, 1.0) } else { 0.0 }
    }
}

/// Dropdown: opzioni `(valore, testo)`, valore scelto, tendina aperta.
#[derive(Component, Clone, Debug, Default)]
pub struct UiDropdown {
    pub options: Vec<(String, String)>,
    pub value: String,
    pub popup: Option<Entity>,
    pub label: Option<Entity>,
}

impl UiDropdown {
    pub fn index(&self) -> Option<usize> {
        self.options.iter().position(|(v, _)| *v == self.value)
    }
}

/// Una voce della tendina di un dropdown.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiDropdownOption {
    pub dropdown: Entity,
    pub index: usize,
}

/// Schede: intestazioni e pagine.
#[derive(Component, Clone, Debug, Default)]
pub struct UiTabs {
    pub selected: usize,
    pub headers: Vec<Entity>,
    pub pages: Vec<Entity>,
}

#[derive(Component, Clone, Copy, Debug)]
pub struct UiTabHeader {
    pub tabs: Entity,
    pub index: usize,
}

/// Campo di testo: il figlio con il testo modificabile e il segnaposto.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiTextField {
    pub input: Entity,
    pub placeholder: Option<Entity>,
}

/// Sul figlio modificabile di un campo di testo: il campo.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiTextInputOf(pub Entity);

/// Tasto di un'azione di input.
#[derive(Component, Clone, Debug)]
pub struct UiKeyBinding {
    pub action: String,
    pub slot: usize,
}

/// La X di una finestra: chiude la schermata.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiCloseButton {
    pub root: Entity,
}

/// Barra del titolo che trascina la finestra.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiWindowDrag {
    pub window: Entity,
}

/// Lista generata dai dati: quando cambia la lunghezza la radice si rifà.
#[derive(Component, Clone, Debug)]
pub struct UiList {
    pub source: Source,
    pub len: usize,
}

pub(crate) fn plugin(app: &mut App) {
    app.add_observer(on_activate)
        .add_observer(on_toggle_change)
        .add_observer(on_slider_change)
        .add_observer(on_window_drag)
        .add_systems(
            PostUpdate,
            (
                crate::actions::update_bindings,
                watch_lists,
                update_states,
                apply_styles,
                update_slider_parts,
                update_progress_parts,
                update_toggle_parts,
                update_tabs,
                update_dropdown_labels,
                update_key_bindings,
                update_text_fields,
                crate::locale::update_texts,
            )
                .chain()
                .in_set(crate::UiSystems::Sync),
        );
}

/// Calcola lo stato (hover, pressed, focus, disabled, checked) di ogni widget.
fn update_states(
    focus: Res<UiFocus>,
    mut widgets: Query<(Entity, &mut UiWidgetStyle, Option<&Hovered>, Has<Pressed>, Has<InteractionDisabled>, Has<Checked>)>,
) {
    for (entity, mut style, hovered, pressed, disabled, checked) in &mut widgets {
        let state = WidgetState {
            hovered: hovered.is_some_and(Hovered::get) && !disabled,
            pressed: pressed && !disabled,
            focused: focus.entity == Some(entity) && focus.visible,
            disabled,
            checked,
        };
        if style.state != state {
            style.state = state;
            style.dirty = true;
        }
    }
}

/// Ritocchi del `Node` che dipendono dal tipo di widget.
fn kind_node(kind: Option<&WidgetKind>, node: &mut Node) {
    match kind {
        Some(WidgetKind::List { scroll: true, .. }) if node.overflow.y != OverflowAxis::Scroll => {
            node.overflow = Overflow::scroll_y();
        }
        Some(WidgetKind::Slider { .. } | WidgetKind::ProgressBar { .. }) => {
            // Le parti sono assolute: il widget deve avere una misura propria.
            if node.height == Val::Auto {
                node.height = Val::Px(20.0);
            }
        }
        _ => {}
    }
}

/// Applica gli stili cambiati a nodi, colori e testi.
fn apply_styles(
    mut commands: Commands,
    mut widgets: Query<(
        Entity,
        &mut UiWidgetStyle,
        &mut Node,
        &mut BackgroundColor,
        &mut BorderColor,
        Option<&mut Outline>,
        Option<&mut ZIndex>,
        Option<&mut ImageNode>,
        Option<&UiParts>,
    )>,
    mut texts: Query<(&mut TextColor, &mut TextFont, &mut TextLayout)>,
) {
    for (entity, mut widget, mut node, mut background, mut border, outline, z, image, parts) in &mut widgets {
        if !widget.dirty {
            continue;
        }
        widget.dirty = false;
        let style = widget.style.resolve(widget.state);
        let theme = widget.theme.clone();
        let mut new_node = style::node(&style, &theme, widget.hidden);
        kind_node(widget.kind.as_ref(), &mut new_node);
        if *node != new_node {
            *node = new_node;
        }
        let visuals = style::visuals(&style, &theme);
        let bg = widget.background.unwrap_or(visuals.background);
        if image.is_none() && background.0 != bg {
            background.0 = bg;
        }
        let text_color = widget.color.unwrap_or(visuals.color);
        if let Some(mut image) = image {
            if image.color != text_color && style.color.is_some() {
                image.color = text_color;
            }
            if background.0 != bg {
                background.0 = bg;
            }
        }
        let border_color = BorderColor::all(visuals.border);
        if *border != border_color {
            *border = border_color;
        }
        match (visuals.outline, outline) {
            (Some((color, width)), Some(mut outline)) => {
                outline.color = color;
                outline.width = width;
            }
            (Some((color, width)), None) => {
                commands.entity(entity).insert(Outline { width, offset: Val::Px(2.0), color });
            }
            (None, Some(mut outline)) => {
                if outline.color != Color::NONE {
                    outline.color = Color::NONE;
                }
            }
            (None, None) => {}
        }
        match (visuals.z, z) {
            (Some(value), Some(mut z)) => z.0 = value,
            (Some(value), None) => {
                commands.entity(entity).insert(ZIndex(value));
            }
            _ => {}
        }
        let Some(parts) = parts else { continue };
        for label in &parts.labels {
            if let Ok((mut color, mut font, mut layout)) = texts.get_mut(*label) {
                if color.0 != text_color {
                    color.0 = text_color;
                }
                let new_font = visuals.text_font();
                if font.font != new_font.font || font.font_size != new_font.font_size {
                    *font = new_font;
                }
                let new_layout = visuals.text_layout();
                if layout.justify != new_layout.justify {
                    *layout = new_layout;
                }
            }
        }
        for (part, color) in
            [(parts.fill, visuals.accent), (parts.thumb, visuals.accent), (parts.mark, visuals.accent), (parts.track, visuals.track)]
        {
            if let Some(part) = part {
                commands.entity(part).insert(BackgroundColor(color));
            }
        }
    }
}

/// Riempimento e cursore dello slider seguono il valore e la larghezza.
fn update_slider_parts(
    sliders: Query<(&SliderValue, &SliderRange, &ComputedNode, &UiParts), Or<(Changed<SliderValue>, Changed<ComputedNode>)>>,
    mut nodes: Query<(&mut Node, Option<&ComputedNode>)>,
) {
    for (value, range, computed, parts) in &sliders {
        let span = range.end() - range.start();
        let fraction = if span > 0.0 { ((value.0 - range.start()) / span).clamp(0.0, 1.0) } else { 0.0 };
        if let Some(fill) = parts.fill
            && let Ok((mut node, _)) = nodes.get_mut(fill)
        {
            node.width = Val::Percent(fraction * 100.0);
        }
        if let Some(thumb) = parts.thumb
            && let Ok((mut node, thumb_computed)) = nodes.get_mut(thumb)
        {
            let width = computed.size.x * computed.inverse_scale_factor;
            let thumb_width = thumb_computed.map_or(18.0, |c| c.size.x * c.inverse_scale_factor);
            let left = Val::Px(fraction * (width - thumb_width).max(0.0));
            if node.left != left {
                node.left = left;
            }
        }
    }
}

fn update_progress_parts(bars: Query<(&UiProgress, &UiParts), Changed<UiProgress>>, mut nodes: Query<&mut Node>) {
    for (progress, parts) in &bars {
        if let Some(fill) = parts.fill
            && let Ok(mut node) = nodes.get_mut(fill)
        {
            node.width = Val::Percent(progress.fraction() * 100.0);
        }
    }
}

fn update_toggle_parts(
    toggles: Query<(Has<Checked>, &UiParts), With<bevy::ui_widgets::Checkbox>>,
    mut nodes: Query<&mut Visibility>,
) {
    for (checked, parts) in &toggles {
        if let Some(mark) = parts.mark
            && let Ok(mut visibility) = nodes.get_mut(mark)
        {
            let wanted = if checked { Visibility::Inherited } else { Visibility::Hidden };
            if *visibility != wanted {
                *visibility = wanted;
            }
        }
    }
}

/// La scheda scelta: pagine visibili e intestazione evidenziata.
fn update_tabs(
    mut commands: Commands,
    tabs: Query<&UiTabs, Changed<UiTabs>>,
    mut styles: Query<&mut UiWidgetStyle>,
) {
    for tabs in &tabs {
        for (index, page) in tabs.pages.iter().enumerate() {
            if let Ok(mut style) = styles.get_mut(*page) {
                let hidden = index != tabs.selected || style.hidden_by != 0;
                if style.hidden != hidden {
                    style.hidden = hidden;
                    style.dirty = true;
                }
            }
        }
        for (index, header) in tabs.headers.iter().enumerate() {
            if index == tabs.selected {
                commands.entity(*header).insert(Checked);
            } else {
                commands.entity(*header).remove::<Checked>();
            }
        }
    }
}

fn update_dropdown_labels(dropdowns: Query<&UiDropdown, Changed<UiDropdown>>, mut texts: Query<&mut UiText>) {
    for dropdown in &dropdowns {
        let Some(label) = dropdown.label else { continue };
        let Ok(mut text) = texts.get_mut(label) else { continue };
        let shown = dropdown.options.iter().find(|(v, _)| *v == dropdown.value).map_or_else(
            || dropdown.value.clone(),
            |(value, text)| if text.is_empty() { value.clone() } else { text.clone() },
        );
        if text.raw != shown {
            text.raw = shown;
        }
    }
}

/// Il testo dei tasti: il binding corrente o "premi un tasto" durante la rimappatura.
fn update_key_bindings(
    map: Res<InputMap>,
    rebinding: Res<Rebinding>,
    strings: Strings,
    keys: Query<(Ref<UiKeyBinding>, &UiParts)>,
    mut texts: Query<&mut UiText>,
) {
    let refresh = map.is_changed() || rebinding.is_changed() || strings.localization.is_changed();
    for (key, parts) in &keys {
        if !refresh && !key.is_changed() {
            continue;
        }
        let listening = rebinding.target.as_ref().is_some_and(|t| t.action == key.action && t.slot == key.slot);
        let line = if listening {
            strings.get("@ui.press_key", None).into_owned()
        } else {
            map.action(&key.action)
                .and_then(|a| a.bindings.get(key.slot))
                .map_or_else(|| strings.get("@ui.unbound", None).into_owned(), |b| b.source.label())
        };
        for label in &parts.labels {
            if let Ok(mut text) = texts.get_mut(*label)
                && (text.raw != line || !text.literal)
            {
                text.raw.clone_from(&line);
                text.literal = true;
            }
        }
    }
}

/// Il segnaposto si vede solo col campo vuoto e non in modifica.
fn update_text_fields(
    fields: Query<&UiTextField>,
    inputs: Query<&EditableText>,
    focus: Res<InputFocus>,
    mut visibility: Query<&mut Visibility>,
) {
    for field in &fields {
        let Some(placeholder) = field.placeholder else { continue };
        let empty = inputs.get(field.input).is_ok_and(|text| text.value().to_string().is_empty());
        let editing = focus.get() == Some(field.input);
        let wanted = if empty && !editing { Visibility::Inherited } else { Visibility::Hidden };
        if let Ok(mut v) = visibility.get_mut(placeholder)
            && *v != wanted
        {
            *v = wanted;
        }
    }
}

/// Liste generate dai dati: se la lunghezza cambia, la radice si rifà.
fn watch_lists(world: &mut World) {
    let mut query = world.query::<(&UiWidget, &UiList)>();
    let lists: Vec<(Entity, Source, usize)> =
        query.iter(world).map(|(w, list)| (w.root, list.source.clone(), list.len)).collect();
    for (root, source, len) in lists {
        let now = match crate::binding::read(world, &source, root) {
            Some(UiValue::List(n)) => n,
            _ => 0,
        };
        if now != len
            && let Some(mut state) = world.get_mut::<UiRootState>(root)
        {
            state.dirty = true;
        }
    }
}

/// Click su bottoni, voci di dropdown, intestazioni delle schede, tasti, X delle finestre.
fn on_activate(
    activate: On<Activate>,
    widgets: Query<&UiWidget>,
    options: Query<&UiDropdownOption>,
    headers: Query<&UiTabHeader>,
    keys: Query<&UiKeyBinding>,
    closes: Query<&UiCloseButton>,
    mut dropdowns: Query<&mut UiDropdown>,
    mut tabs: Query<&mut UiTabs>,
    mut rebinding: ResMut<Rebinding>,
    mut queue: ResMut<UiActionQueue>,
    mut commands: Commands,
    mut focus: ResMut<UiFocus>,
) {
    let entity = activate.entity;
    if let Ok(option) = options.get(entity) {
        if let Ok(mut dropdown) = dropdowns.get_mut(option.dropdown) {
            if let Some((value, _)) = dropdown.options.get(option.index).cloned() {
                dropdown.value.clone_from(&value);
                queue.change(option.dropdown, UiValue::Text(value));
            }
            close_popup(&mut commands, &mut dropdown);
        }
        focus.entity = Some(option.dropdown);
        return;
    }
    if let Ok(header) = headers.get(entity) {
        if let Ok(mut tabs) = tabs.get_mut(header.tabs)
            && tabs.selected != header.index
        {
            tabs.selected = header.index;
            queue.change(header.tabs, UiValue::Number(header.index as f64));
        }
        return;
    }
    if let Ok(close) = closes.get(entity) {
        queue.close(close.root);
        return;
    }
    if let Ok(mut dropdown) = dropdowns.get_mut(entity) {
        if dropdown.popup.is_some() {
            close_popup(&mut commands, &mut dropdown);
        } else {
            open_popup(&mut commands, entity, &mut dropdown, &widgets, &mut focus);
        }
        return;
    }
    if let Ok(key) = keys.get(entity) {
        rebinding.start(key.action.clone(), key.slot);
    }
    if widgets.contains(entity) {
        queue.click(entity);
    }
}

fn close_popup(commands: &mut Commands, dropdown: &mut UiDropdown) {
    if let Some(popup) = dropdown.popup.take() {
        commands.entity(popup).try_despawn();
    }
}

/// La tendina: una colonna di voci sotto il dropdown, sopra tutto.
fn open_popup(
    commands: &mut Commands,
    entity: Entity,
    dropdown: &mut UiDropdown,
    widgets: &Query<&UiWidget>,
    focus: &mut UiFocus,
) {
    let Ok(widget) = widgets.get(entity) else { return };
    let root = widget.root;
    commands.queue(move |world: &mut World| {
        let Some(theme) = world.get::<UiWidgetStyle>(entity).map(|s| s.theme.clone()) else { return };
        let language = world.get::<UiWidget>(entity).and_then(|w| world.get::<UiRootState>(w.root)).and_then(|s| s.language.clone());
        let Some(dropdown) = world.get::<UiDropdown>(entity).cloned() else { return };
        let mut popup_style = theme.class("dropdown_popup");
        popup_style.position = Some(oxide_protocol::ui::Position::Absolute);
        popup_style.top.get_or_insert_with(|| "100%".into());
        popup_style.left.get_or_insert_with(|| "0px".into());
        popup_style.min_width.get_or_insert_with(|| "100%".into());
        let popup = world
            .spawn((
                Name::new("Dropdown popup"),
                Node::default(),
                BackgroundColor::default(),
                BorderColor::default(),
                GlobalZIndex(layers::POPUP),
                UiWidgetStyle::new(popup_style, theme.clone(), None),
                bevy::ui_widgets::ScrollArea,
                ChildOf(entity),
            ))
            .id();
        let option_style = theme.class("dropdown_option");
        let mut first = None;
        let selected = dropdown.index();
        for (index, (value, text)) in dropdown.options.iter().enumerate() {
            let label = world
                .spawn((Text::new(""), UiText { raw: if text.is_empty() { value.clone() } else { text.clone() }, literal: false, language: language.clone() }, TextFont::default(), TextColor::default(), TextLayout::default(), Pickable::IGNORE))
                .id();
            let option = world
                .spawn((
                    Name::new(format!("Option {value}")),
                    Node::default(),
                    BackgroundColor::default(),
                    BorderColor::default(),
                    bevy::ui_widgets::Button,
                    Hovered::default(),
                    UiDropdownOption { dropdown: entity, index },
                    UiFocusable { order: index, root },
                    UiWidgetStyle::new(option_style.clone(), theme.clone(), None),
                    UiParts { labels: vec![label], ..default() },
                    ChildOf(popup),
                ))
                .add_child(label)
                .id();
            if Some(index) == selected {
                world.entity_mut(option).insert(Checked);
                first = Some(option);
            }
            first.get_or_insert(option);
        }
        if let Some(mut dropdown) = world.get_mut::<UiDropdown>(entity) {
            dropdown.popup = Some(popup);
        }
        if let Some(first) = first {
            let mut focus = world.resource_mut::<UiFocus>();
            focus.entity = Some(first);
            focus.scope = Some(popup);
        }
    });
    let _ = (dropdown, focus);
}

fn on_toggle_change(change: On<ValueChange<bool>>, mut commands: Commands, mut queue: ResMut<UiActionQueue>, widgets: Query<(), With<UiWidget>>) {
    let entity = change.source;
    if change.value {
        commands.entity(entity).insert(Checked);
    } else {
        commands.entity(entity).remove::<Checked>();
    }
    if widgets.contains(entity) {
        queue.change(entity, UiValue::Bool(change.value));
    }
}

fn on_slider_change(change: On<ValueChange<f32>>, mut commands: Commands, mut queue: ResMut<UiActionQueue>, widgets: Query<(), With<UiWidget>>) {
    let entity = change.source;
    commands.entity(entity).insert(SliderValue(change.value));
    if widgets.contains(entity) {
        queue.change(entity, UiValue::Number(f64::from(change.value)));
    }
}

/// Trascinamento della finestra per la barra del titolo.
fn on_window_drag(drag: On<bevy::picking::events::PointerDrag>, bars: Query<&UiWindowDrag>, mut windows: Query<&mut UiTransform>, scale: Res<UiScale>) {
    let Ok(bar) = bars.get(drag.entity) else { return };
    if let Ok(mut transform) = windows.get_mut(bar.window) {
        let delta = drag.delta / scale.0.max(0.01);
        let (x, y) = match (transform.translation.x, transform.translation.y) {
            (Val::Px(x), Val::Px(y)) => (x, y),
            _ => (0.0, 0.0),
        };
        transform.translation = Val2::px(x + delta.x, y + delta.y);
    }
}

/// Scrive un valore arrivato da un binding nel widget.
pub fn apply_value(world: &mut World, entity: Entity, target: BindTarget, value: &UiValue) {
    let Some(kind) = world.get::<UiWidget>(entity).map(|w| w.kind.clone()) else { return };
    match target {
        BindTarget::Visible | BindTarget::Enabled => unreachable!("condizioni gestite da apply_condition"),
        BindTarget::Max => {
            let max = value.as_f64().unwrap_or(1.0) as f32;
            if let Some(range) = world.get::<SliderRange>(entity).copied() {
                world.entity_mut(entity).insert(SliderRange::new(range.start(), max));
            }
            if let Some(mut progress) = world.get_mut::<UiProgress>(entity) {
                progress.max = max;
            }
        }
        BindTarget::Image => {
            let path = value.to_text();
            let content = world.resource::<crate::UiContent>().clone();
            let handle = world.resource::<AssetServer>().load(content.resolve(&path));
            if let Some(mut image) = world.get_mut::<ImageNode>(entity) {
                image.image = handle;
            }
        }
        BindTarget::Background | BindTarget::Color => {
            let Some(mut style) = world.get_mut::<UiWidgetStyle>(entity) else { return };
            let color = style.theme.color(&value.to_text());
            if target == BindTarget::Background {
                style.background = color;
            } else {
                style.color = color;
            }
            style.dirty = true;
        }
        BindTarget::Text => set_text(world, entity, value.to_text()),
        BindTarget::Value => match kind {
            WidgetKind::Text { .. } | WidgetKind::Button { .. } | WidgetKind::Toggle { .. } if !matches!(value, UiValue::Bool(_)) || matches!(kind, WidgetKind::Text { .. }) => {
                if matches!(kind, WidgetKind::Toggle { .. }) {
                    set_checked(world, entity, value.truthy());
                } else {
                    set_text(world, entity, value.to_text());
                }
            }
            WidgetKind::Toggle { .. } => set_checked(world, entity, value.truthy()),
            WidgetKind::Slider { .. } => {
                let v = value.as_f64().unwrap_or(0.0) as f32;
                if world.get::<SliderValue>(entity).is_none_or(|current| current.0 != v) {
                    world.entity_mut(entity).insert(SliderValue(v));
                }
            }
            WidgetKind::ProgressBar { .. } => {
                if let Some(mut progress) = world.get_mut::<UiProgress>(entity) {
                    progress.value = value.as_f64().unwrap_or(0.0) as f32;
                }
            }
            WidgetKind::TextField { .. } => {
                let Some(field) = world.get::<UiTextField>(entity).copied() else { return };
                if world.resource::<InputFocus>().get() == Some(field.input) {
                    return;
                }
                let text = value.to_text();
                if let Some(mut editable) = world.get_mut::<EditableText>(field.input)
                    && editable.value().to_string() != text
                {
                    *editable = EditableText { editor: EditableText::new(&text).editor, ..editable.clone() };
                }
            }
            WidgetKind::Dropdown { .. } => {
                if let Some(mut dropdown) = world.get_mut::<UiDropdown>(entity) {
                    let text = value.to_text();
                    if dropdown.value != text {
                        dropdown.value = text;
                    }
                }
            }
            WidgetKind::Tabs { .. } => {
                if let Some(mut tabs) = world.get_mut::<UiTabs>(entity) {
                    let index = value.as_f64().unwrap_or(0.0).max(0.0) as usize;
                    if tabs.selected != index && index < tabs.pages.len().max(1) {
                        tabs.selected = index;
                    }
                }
            }
            WidgetKind::Image { .. } => apply_value(world, entity, BindTarget::Image, value),
            _ => {}
        },
    }
}

/// Visibile/abilitato: il binding numero `slot` dice `on`.
pub fn apply_condition(world: &mut World, entity: Entity, target: BindTarget, on: bool, slot: usize) {
    let bit = 1u32 << slot.min(31);
    let Some(mut style) = world.get_mut::<UiWidgetStyle>(entity) else { return };
    match target {
        BindTarget::Visible => {
            if on {
                style.hidden_by &= !bit;
            } else {
                style.hidden_by |= bit;
            }
            let hidden = style.hidden_by != 0;
            if style.hidden != hidden {
                style.hidden = hidden;
                style.dirty = true;
            }
        }
        BindTarget::Enabled => {
            if on {
                style.disabled_by &= !bit;
            } else {
                style.disabled_by |= bit;
            }
            let off = style.disabled_by != 0;
            let disabled = world.get::<InteractionDisabled>(entity).is_some();
            if !off && disabled {
                world.entity_mut(entity).remove::<InteractionDisabled>();
            } else if off && !disabled {
                world.entity_mut(entity).insert(InteractionDisabled);
            }
        }
        _ => {}
    }
}

fn set_checked(world: &mut World, entity: Entity, on: bool) {
    let checked = world.get::<Checked>(entity).is_some();
    if on && !checked {
        world.entity_mut(entity).insert(Checked);
    } else if !on && checked {
        world.entity_mut(entity).remove::<Checked>();
    }
}

/// Il testo di un widget: il suo testo o la sua etichetta.
pub fn set_text(world: &mut World, entity: Entity, text: String) {
    let label = if world.get::<UiText>(entity).is_some() {
        Some(entity)
    } else {
        world.get::<UiParts>(entity).and_then(|p| p.labels.first().copied())
    };
    if let Some(label) = label
        && let Some(mut ui_text) = world.get_mut::<UiText>(label)
        && (ui_text.raw != text || !ui_text.literal)
    {
        ui_text.raw = text;
        ui_text.literal = true;
    }
}

/// Il valore corrente di un widget (per `oxide.ui.tree` e i test).
pub fn current_value(world: &World, entity: Entity) -> Option<UiValue> {
    let widget = world.get::<UiWidget>(entity)?;
    Some(match &widget.kind {
        WidgetKind::Slider { .. } => UiValue::Number(f64::from(world.get::<SliderValue>(entity)?.0)),
        WidgetKind::ProgressBar { .. } => UiValue::Number(f64::from(world.get::<UiProgress>(entity)?.value)),
        WidgetKind::Toggle { .. } => UiValue::Bool(world.get::<Checked>(entity).is_some()),
        WidgetKind::Dropdown { .. } => UiValue::Text(world.get::<UiDropdown>(entity)?.value.clone()),
        WidgetKind::Tabs { .. } => UiValue::Number(world.get::<UiTabs>(entity)?.selected as f64),
        WidgetKind::TextField { .. } => {
            let field = world.get::<UiTextField>(entity)?;
            UiValue::Text(world.get::<EditableText>(field.input)?.value().to_string())
        }
        WidgetKind::Text { .. } => UiValue::Text(world.get::<Text>(entity)?.0.clone()),
        _ => {
            let label = world.get::<UiParts>(entity)?.labels.first().copied()?;
            UiValue::Text(world.get::<Text>(label)?.0.clone())
        }
    })
}
