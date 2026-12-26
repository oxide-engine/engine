//! Construction of node trees from documents.
//!
//! Runs in an exclusive system: it reads the game's data (generated lists,
//! dropdown options) while creating entities. A tree is rebuilt from scratch
//! when the document, the theme or the length of a list changes; focus
//! goes back to the widget with the same address.

use std::sync::Arc;

use bevy::asset::LoadState;
use bevy::input_focus::tab_navigation::TabIndex;
use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::text::{EditableText, LineBreak, TextCursorStyle};
use bevy::ui::widget::NodeImageMode;
use bevy::ui_widgets::{Checkbox, ScrollArea, Slider, SliderRange, SliderStep, SliderThumb, SliderValue, TextInput};
use oxide_protocol::ui::{Binding, Style, Theme, UiAction, UiDocument, Widget, WidgetKind, format_widget_path};

use crate::actions::UiActions;
use crate::assets::{StringTableAsset, UiContent, UiDocumentAsset, UiThemeAsset};
use crate::binding::{self, Source, UiValue};
use crate::locale::{Localization, UiText, language_name};
use crate::nav::UiFocus;
use crate::root::{UiRoot, UiRootState, UiTree, UiWidget};
use crate::style::{SharedTheme, ThemeCtx};
use crate::widgets::*;
use crate::world::UiWorldAnchor;

/// Rebuilds the roots that need redoing.
pub(crate) fn build_dirty(world: &mut World) {
    let mut query = world.query::<(Entity, &UiRootState)>();
    let dirty: Vec<Entity> = query.iter(world).filter(|(_, s)| s.dirty).map(|(e, _)| e).collect();
    for root in dirty {
        build_root(world, root);
    }
}

enum Ready<T> {
    Yes(T),
    Wait,
    Failed(String),
}

fn document(world: &World, root: Entity) -> Ready<UiDocument> {
    let state = world.get::<UiRootState>(root).expect("root");
    if let Some(document) = &state.override_document {
        return Ready::Yes(document.clone());
    }
    if state.loaded_path.is_empty() {
        return Ready::Failed("no document".into());
    }
    match world.resource::<Assets<UiDocumentAsset>>().get(&state.handle) {
        Some(asset) => match &asset.document {
            Ok(document) => Ready::Yes(document.clone()),
            Err(err) => Ready::Failed(format!("{}: {err}", state.loaded_path)),
        },
        None => match world.resource::<AssetServer>().load_state(&state.handle) {
            LoadState::Failed(err) => Ready::Failed(format!("{}: {err}", state.loaded_path)),
            _ => Ready::Wait,
        },
    }
}

/// The document's theme on top of the default one, plus the document's styles.
fn theme(world: &mut World, root: Entity, document: &UiDocument) -> Ready<Theme> {
    let path = document.theme.clone().unwrap_or_else(|| world.resource::<crate::UiConfig>().default_theme.clone());
    let content = world.resource::<UiContent>().clone();
    let current = world.get::<UiRootState>(root).and_then(|s| s.theme.clone());
    let handle = match current {
        Some((loaded, handle)) if loaded == path => handle,
        _ => {
            let handle: Handle<UiThemeAsset> = world.resource::<AssetServer>().load(content.resolve(&path));
            world.get_mut::<UiRootState>(root).expect("root").theme = Some((path.clone(), handle.clone()));
            handle
        }
    };
    let mut merged = crate::builtin::base_theme().clone();
    match world.resource::<Assets<UiThemeAsset>>().get(&handle) {
        Some(theme) => merged.merge(&theme.0),
        None => match world.resource::<AssetServer>().load_state(&handle) {
            LoadState::Failed(err) => warn!("ui: theme {path}: {err} (using the default theme)"),
            _ => return Ready::Wait,
        },
    }
    for (name, style) in &document.styles {
        merged.styles.entry(name.clone()).or_default().merge(style);
    }
    Ready::Yes(merged)
}

fn build_root(world: &mut World, root: Entity) {
    let document = match document(world, root) {
        Ready::Yes(document) => document,
        Ready::Wait => return,
        Ready::Failed(err) => {
            let mut state = world.get_mut::<UiRootState>(root).expect("root");
            state.dirty = false;
            if state.error.as_ref() != Some(&err) {
                error!("ui: {err}");
                state.error = Some(err);
            }
            return;
        }
    };
    let theme = match theme(world, root, &document) {
        Ready::Yes(theme) => theme,
        Ready::Wait => return,
        Ready::Failed(_) => crate::builtin::base_theme().clone(),
    };
    let server = world.resource::<AssetServer>().clone();
    let content = world.resource::<UiContent>().clone();
    let (ctx, mut errors) = ThemeCtx::new(&theme, server, content);
    let ctx: SharedTheme = Arc::new(ctx);

    // The widget with focus, to find it again in the new tree.
    let focused = world.resource::<UiFocus>().entity.and_then(|e| world.get::<UiWidget>(e)).filter(|w| w.root == root).map(|w| w.path.clone());
    let old = world.get::<UiRootState>(root).and_then(|s| s.tree);
    if let Some(old) = old
        && let Ok(entity) = world.get_entity_mut(old)
    {
        entity.despawn();
    }

    let anchored = world.get::<UiWorldAnchor>(root).is_some();
    let layer = world.get::<UiRoot>(root).map_or(0, |r| r.layer);
    let name = world.get::<UiRoot>(root).map_or_else(String::new, |r| r.document.clone());
    let tree_node = if anchored {
        Node { position_type: PositionType::Absolute, left: Val::Px(0.0), top: Val::Px(0.0), ..default() }
    } else {
        Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() }
    };
    let tree = world
        .spawn((Name::new(format!("UI tree {name}")), tree_node, UiTree { root }, GlobalZIndex(layer), Pickable::IGNORE, Visibility::Hidden, UiTransform::default()))
        .id();
    let language = world.get::<UiRootState>(root).and_then(|s| s.language.clone());
    let mut builder = Builder { world, ctx, root, tree, language, errors: Vec::new(), focusable: 0, written: Vec::new() };
    builder.spawn(tree, &document.root, Vec::new(), None);
    errors.append(&mut builder.errors);
    let focusable = builder.focusable;

    // First construction: the document's `on_open` actions.
    if old.is_none() {
        let mut queue = world.resource_mut::<crate::actions::UiActionQueue>();
        for action in &document.on_open {
            queue.action(Some(root), action.clone());
        }
    }
    let mut state = world.get_mut::<UiRootState>(root).expect("root");
    state.tree = Some(tree);
    state.dirty = false;
    state.focusable = focusable;
    state.document = Some(document);
    let error = (!errors.is_empty()).then(|| errors.join("\n"));
    if error.is_some() && error != state.error {
        warn!("ui: {name}:\n{}", errors.join("\n"));
    }
    state.error = error;
    world.resource_mut::<UiFocus>().rebuilt.push((root, focused));
}

/// An element of a generated list: the path of the element.
#[derive(Clone)]
struct Item {
    base: String,
}

struct Builder<'w> {
    world: &'w mut World,
    ctx: SharedTheme,
    root: Entity,
    tree: Entity,
    language: Option<String>,
    errors: Vec<String>,
    focusable: usize,
    /// What was written in the place of each `{item…}`, with its path.
    written: Vec<(String, String)>,
}

impl Builder<'_> {
    fn text_entity(&mut self, raw: &str, parent: Entity) -> Entity {
        self.world
            .spawn((
                Text::new(""),
                UiText { raw: raw.to_owned(), literal: false, language: self.language.clone() },
                TextFont::default(),
                TextColor::default(),
                TextLayout::default(),
                Pickable::IGNORE,
                ChildOf(parent),
            ))
            .id()
    }

    /// An internal part with the style of a theme class (without states).
    fn part(&mut self, parent: Entity, class: &str, adjust: impl FnOnce(&mut Style)) -> Entity {
        let mut style = self.ctx.class(class);
        adjust(&mut style);
        let node = crate::style::node(&style, &self.ctx, false);
        let visuals = crate::style::visuals(&style, &self.ctx);
        self.world
            .spawn((node, BackgroundColor(visuals.background), BorderColor::all(visuals.border), Pickable::IGNORE, ChildOf(parent)))
            .id()
    }

    /// An internal activatable entity (tab header, window's
    /// X) with the style of a class and the states.
    fn internal_button(&mut self, parent: Entity, class: &str, label: &str) -> (Entity, Entity) {
        let style = self.ctx.class(class);
        let entity = self
            .world
            .spawn((
                Node::default(),
                BackgroundColor::default(),
                BorderColor::default(),
                bevy::ui_widgets::Button,
                Hovered::default(),
                UiWidgetStyle::new(style, self.ctx.clone(), None),
                ChildOf(parent),
            ))
            .id();
        let label = self.text_entity(label, entity);
        self.world.entity_mut(entity).insert(UiParts { labels: vec![label], ..default() });
        (entity, label)
    }

    fn focusable(&mut self, entity: Entity) {
        self.world.entity_mut(entity).insert(UiFocusable { order: self.focusable, root: self.root });
        self.focusable += 1;
    }

    fn substitute(&mut self, text: &str, item: Option<&Item>) -> String {
        let Some(item) = item else { return text.to_owned() };
        if !text.contains("{item") {
            return text.to_owned();
        }
        let mut out = String::new();
        let mut rest = text;
        while let Some(start) = rest.find("{item") {
            out.push_str(&rest[..start]);
            let Some(end) = rest[start..].find('}') else {
                out.push_str(&rest[start..]);
                return out;
            };
            let field = &rest[start + 5..start + end];
            let path = format!("{}{field}", item.base);
            let value = binding::read_path(self.world, &path, self.root).unwrap_or_default().to_text();
            out.push_str(&value);
            self.written.push((path, value));
            rest = &rest[start + end + 1..];
        }
        out.push_str(rest);
        out
    }

    fn substitute_action(&mut self, action: &UiAction, item: Option<&Item>) -> UiAction {
        let mut s = |t: &String| self.substitute(t, item);
        match action {
            UiAction::Save(slot) => UiAction::Save(s(slot)),
            UiAction::Load(slot) => UiAction::Load(s(slot)),
            UiAction::Delete(slot) => UiAction::Delete(s(slot)),
            UiAction::Open(path) => UiAction::Open(s(path)),
            UiAction::Set { path, value } => {
                let path = item_path(path, item);
                UiAction::Set { path, value: s(value) }
            }
            UiAction::Toggle(path) => UiAction::Toggle(item_path(path, item)),
            UiAction::SetLanguage(l) => UiAction::SetLanguage(s(l)),
            UiAction::Event(name) => UiAction::Event(s(name)),
            UiAction::Tap(a) => UiAction::Tap(s(a)),
            other => other.clone(),
        }
    }

    fn spawn(&mut self, parent: Entity, widget: &Widget, path: Vec<usize>, item: Option<&Item>) -> Entity {
        let at = if widget.id.is_empty() { format!("widget {}", format_widget_path(&path)) } else { format!("widget {:?}", widget.id) };
        self.ctx.validate(widget, &mut self.errors, &at);
        let style = self.ctx.widget_style(widget);
        let kind = self.substitute_kind(&widget.kind, item);
        let transparent = style.background.as_deref().is_none_or(|b| self.ctx.color(b).is_none_or(|c| c.alpha() == 0.0));
        let entity = self
            .world
            .spawn((
                Name::new(if widget.id.is_empty() { kind.class().to_owned() } else { widget.id.clone() }),
                Node::default(),
                BackgroundColor::default(),
                BorderColor::default(),
                UiWidget { root: self.root, tree: self.tree, path: path.clone(), id: widget.id.clone(), kind: kind.clone(), item: item.map(|i| i.base.clone()) },
                UiWidgetStyle::new(style, self.ctx.clone(), Some(kind.clone())),
                ChildOf(parent),
            ))
            .id();
        let actions = UiActions {
            click: widget.on_click.iter().map(|a| self.substitute_action(a, item)).collect(),
            change: widget.on_change.iter().map(|a| self.substitute_action(a, item)).collect(),
        };
        if !actions.click.is_empty() || !actions.change.is_empty() {
            self.world.entity_mut(entity).insert(actions);
        }
        if !widget.bind.is_empty() {
            let slots = widget.bind.iter().map(|b| self.binding_slot(b, item, &at)).collect();
            self.world.entity_mut(entity).insert(UiBindings(slots));
        }
        if kind.is_focusable() {
            self.focusable(entity);
        }

        let mut body = entity;
        let mut children: Vec<(usize, &Widget)> = widget.children.iter().enumerate().collect();
        match &kind {
            WidgetKind::Panel => {
                if transparent {
                    self.world.entity_mut(entity).insert(Pickable::IGNORE);
                }
            }
            WidgetKind::Text { text } => {
                self.world.entity_mut(entity).insert((
                    Text::new(""),
                    UiText { raw: text.clone(), literal: false, language: self.language.clone() },
                    TextFont::default(),
                    TextColor::default(),
                    TextLayout::default(),
                    UiParts { labels: vec![entity], ..default() },
                ));
                if transparent {
                    self.world.entity_mut(entity).insert(Pickable::IGNORE);
                }
            }
            WidgetKind::Image { image, slice } => {
                let handle = self.world.resource::<AssetServer>().load(self.ctx.content().resolve(image));
                let mut node_image = ImageNode::new(handle);
                if let Some([left, right, top, bottom]) = *slice {
                    node_image.image_mode = NodeImageMode::Sliced(TextureSlicer {
                        border: BorderRect { min_inset: Vec2::new(left, top), max_inset: Vec2::new(right, bottom) },
                        center_scale_mode: SliceScaleMode::Stretch,
                        sides_scale_mode: SliceScaleMode::Stretch,
                        max_corner_scale: 1.0,
                    });
                }
                self.world.entity_mut(entity).insert((node_image, Pickable::IGNORE));
            }
            WidgetKind::Button { text } => {
                self.world.entity_mut(entity).insert((bevy::ui_widgets::Button, Hovered::default()));
                let mut parts = UiParts::default();
                if !text.is_empty() {
                    parts.labels.push(self.text_entity(text, entity));
                }
                self.world.entity_mut(entity).insert(parts);
            }
            WidgetKind::KeyBinding { action, slot } => {
                self.world.entity_mut(entity).insert((
                    bevy::ui_widgets::Button,
                    Hovered::default(),
                    UiKeyBinding { action: action.clone(), slot: *slot },
                ));
                let label = self.text_entity("", entity);
                self.world.entity_mut(entity).insert(UiParts { labels: vec![label], ..default() });
            }
            WidgetKind::Toggle { text } => {
                self.world.entity_mut(entity).insert((Checkbox, Hovered::default()));
                let check_box = self.part(entity, "toggle_box", |_| {});
                let mark = self.part(check_box, "toggle_mark", |_| {});
                self.world.entity_mut(mark).insert(Visibility::Hidden);
                let mut parts = UiParts { track: Some(check_box), mark: Some(mark), ..default() };
                if !text.is_empty() {
                    parts.labels.push(self.text_entity(text, entity));
                }
                self.world.entity_mut(entity).insert(parts);
            }
            WidgetKind::Slider { min, max, step } => {
                self.world.entity_mut(entity).insert((
                    Slider::default(),
                    SliderRange::new(*min, *max),
                    SliderStep(*step),
                    SliderValue(*min),
                    Hovered::default(),
                ));
                let track = self.part(entity, "slider_track", |s| {
                    s.position = Some(oxide_protocol::ui::Position::Absolute);
                    s.left.get_or_insert_with(|| "0px".into());
                    s.right.get_or_insert_with(|| "0px".into());
                    s.top.get_or_insert_with(|| "50%".into());
                    s.height.get_or_insert_with(|| "6px".into());
                    s.margin.get_or_insert_with(|| "-3px 0px 0px 0px".into());
                    s.radius.get_or_insert_with(|| "3px".into());
                });
                let fill = self.part(track, "slider_fill", |s| {
                    s.position = Some(oxide_protocol::ui::Position::Absolute);
                    s.left.get_or_insert_with(|| "0px".into());
                    s.top.get_or_insert_with(|| "0px".into());
                    s.bottom.get_or_insert_with(|| "0px".into());
                    s.radius.get_or_insert_with(|| "3px".into());
                });
                let thumb = self.part(entity, "slider_thumb", |s| {
                    s.position = Some(oxide_protocol::ui::Position::Absolute);
                    s.width.get_or_insert_with(|| "18px".into());
                    s.height.get_or_insert_with(|| "18px".into());
                    s.top.get_or_insert_with(|| "50%".into());
                    s.margin.get_or_insert_with(|| "-9px 0px 0px 0px".into());
                    s.radius.get_or_insert_with(|| "9px".into());
                });
                self.world.entity_mut(thumb).insert(SliderThumb).remove::<Pickable>();
                self.world.entity_mut(entity).insert(UiParts { fill: Some(fill), thumb: Some(thumb), track: Some(track), ..default() });
            }
            WidgetKind::ProgressBar { min, max } => {
                let fill = self.part(entity, "progress_fill", |s| {
                    s.position = Some(oxide_protocol::ui::Position::Absolute);
                    s.left.get_or_insert_with(|| "0px".into());
                    s.top.get_or_insert_with(|| "0px".into());
                    s.bottom.get_or_insert_with(|| "0px".into());
                });
                if let Some(radius) = &self.ctx.widget_style(widget).radius {
                    let node_radius = crate::style::parse_radius(radius, &self.ctx.sizes);
                    if let Some(r) = node_radius {
                        self.world.get_mut::<Node>(fill).expect("part").border_radius = r;
                    }
                }
                self.world.entity_mut(entity).insert((
                    UiProgress { value: *min, min: *min, max: *max },
                    UiParts { fill: Some(fill), track: Some(entity), ..default() },
                    Pickable::IGNORE,
                ));
            }
            WidgetKind::TextField { placeholder, max_length } => {
                let input = self
                    .world
                    .spawn((
                        Node { flex_grow: 1.0, ..default() },
                        TextInput,
                        EditableText { max_characters: *max_length, ..EditableText::new("") },
                        TextLayout::new(Justify::Left, LineBreak::NoWrap),
                        TextFont::default(),
                        TextColor::default(),
                        TextCursorStyle::default(),
                        TabIndex(0),
                        UiTextInputOf(entity),
                        ChildOf(entity),
                    ))
                    .id();
                let mut labels = vec![input];
                let placeholder = (!placeholder.is_empty()).then(|| {
                    let text = self.text_entity(placeholder, entity);
                    self.world.get_mut::<Node>(text).expect("text").position_type = PositionType::Absolute;
                    text
                });
                if let Some(p) = placeholder {
                    labels.push(p);
                    self.world.entity_mut(p).insert(TextLayout::new(Justify::Left, LineBreak::NoWrap));
                }
                self.world.entity_mut(entity).insert((UiTextField { input, placeholder }, UiParts { labels, faint: placeholder, ..default() }));
            }
            WidgetKind::List { source, scroll } => {
                if *scroll {
                    self.world.entity_mut(entity).insert(ScrollArea);
                }
                if !source.is_empty() {
                    let source_path = item_path(source, item);
                    match Source::parse(&source_path) {
                        Ok(parsed) => {
                            let len = match binding::read(self.world, &parsed, self.root) {
                                Some(UiValue::List(n)) => n,
                                _ => 0,
                            };
                            let before = std::mem::take(&mut self.written);
                            if let Some(template) = widget.children.first() {
                                for index in 0..len {
                                    let item = Item { base: format!("{source_path}[{index}]") };
                                    let mut child_path = path.clone();
                                    child_path.push(0);
                                    self.spawn(entity, template, child_path, Some(&item));
                                }
                            }
                            let written = std::mem::replace(&mut self.written, before);
                            self.world.entity_mut(entity).insert(UiList { source: parsed, len, written });
                        }
                        Err(err) => self.errors.push(format!("{at}: {err}")),
                    }
                    children.clear();
                }
            }
            WidgetKind::Dropdown { options, source } => {
                let options = self.dropdown_options(options, source);
                self.world.entity_mut(entity).insert((bevy::ui_widgets::Button, Hovered::default()));
                let label = self.text_entity("", entity);
                // The arrow: rotated `›` (the default font does not have `▾`).
                let arrow = self.text_entity("›", entity);
                self.world.entity_mut(arrow).insert(UiTransform::from_rotation(Rot2::degrees(90.0)));
                let value = options.first().map(|(v, _)| v.clone()).unwrap_or_default();
                self.world.entity_mut(entity).insert((
                    UiDropdown { options, value, popup: None, label: Some(label) },
                    UiParts { labels: vec![label, arrow], ..default() },
                ));
            }
            WidgetKind::Tabs { tabs } => {
                let bar = self.part(entity, "tab_bar", |_| {});
                let mut headers = Vec::new();
                for (index, label) in tabs.iter().enumerate() {
                    let (header, _) = self.internal_button(bar, "tab", label);
                    self.world.entity_mut(header).insert(UiTabHeader { tabs: entity, index });
                    self.focusable(header);
                    headers.push(header);
                }
                self.world.entity_mut(entity).insert(UiTabs { selected: 0, headers, pages: Vec::new() });
            }
            WidgetKind::Window { title, closable, draggable } => {
                self.world.entity_mut(entity).insert(UiTransform::default());
                let bar = self.part(entity, "window_title", |_| {});
                let bar_style = self.ctx.class("window_title");
                let title_text = self.text_entity(title, bar);
                let visuals = crate::style::visuals(&bar_style, &self.ctx);
                self.world.entity_mut(title_text).insert((TextColor(visuals.color), visuals.text_font()));
                if *draggable {
                    self.world.entity_mut(bar).insert((UiWindowDrag { window: entity }, Pickable::default()));
                }
                if *closable {
                    let (close, _) = self.internal_button(bar, "window_close", "×");
                    self.world.entity_mut(close).insert(UiCloseButton { root: self.root });
                    self.focusable(close);
                }
                body = self.part(entity, "window_body", |_| {});
            }
        }

        let mut pages = Vec::new();
        for (index, child) in children {
            let mut child_path = path.clone();
            child_path.push(index);
            let child_entity = self.spawn(body, child, child_path, item);
            pages.push(child_entity);
        }
        if let Some(mut tabs) = self.world.get_mut::<UiTabs>(entity) {
            tabs.pages = pages;
            tabs.set_changed();
        }
        entity
    }

    fn substitute_kind(&mut self, kind: &WidgetKind, item: Option<&Item>) -> WidgetKind {
        let mut kind = kind.clone();
        match &mut kind {
            WidgetKind::Text { text } | WidgetKind::Button { text } | WidgetKind::Toggle { text } => *text = self.substitute(text, item),
            WidgetKind::Image { image, .. } => *image = self.substitute(image, item),
            WidgetKind::Window { title, .. } => *title = self.substitute(title, item),
            WidgetKind::KeyBinding { action, .. } => *action = self.substitute(action, item),
            _ => {}
        }
        kind
    }

    fn binding_slot(&mut self, binding: &Binding, item: Option<&Item>, at: &str) -> BindingSlot {
        let mut binding = binding.clone();
        binding.path = item_path(&binding.path, item);
        let source = match Source::parse(&binding.path) {
            Ok(source) => Some(source),
            Err(err) => {
                self.errors.push(format!("{at}: {err}"));
                None
            }
        };
        let extra = !binding::format_paths(&binding.format).is_empty();
        BindingSlot { binding, source, last_tick: None, last: None, last_text: None, extra }
    }

    /// The options of a dropdown: the written ones and those from the game.
    fn dropdown_options(&mut self, options: &[oxide_protocol::ui::DropdownOption], source: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = options.iter().map(|o| (o.value.clone(), o.text.clone())).collect();
        match source {
            "" => {}
            "@languages" => {
                let localization = self.world.resource::<Localization>().clone();
                let tables = self.world.resource::<Assets<StringTableAsset>>();
                for language in localization.languages() {
                    let name = language_name(&localization, tables, &language);
                    out.push((language, name));
                }
            }
            "@resolutions" => {
                // Empty: the window size at startup.
                out.push((String::new(), "@settings.resolution.window".into()));
                for (w, h) in crate::settings::resolutions(self.world) {
                    out.push((format!("{w}x{h}"), format!("{w} × {h}")));
                }
            }
            "@quality" => {
                for quality in ["Low", "Medium", "High", "Ultra"] {
                    out.push((quality.to_owned(), format!("@settings.quality.{}", quality.to_ascii_lowercase())));
                }
            }
            path => {
                // A list of texts in the game's data.
                let len = match binding::read_path(self.world, path, self.root) {
                    Some(UiValue::List(n)) => n,
                    _ => 0,
                };
                for index in 0..len {
                    let value = binding::read_path(self.world, &format!("{path}[{index}]"), self.root).unwrap_or_default().to_text();
                    out.push((value.clone(), value));
                }
            }
        }
        out
    }
}

/// `item.field` → `Source[3].field` inside a list.
fn item_path(path: &str, item: Option<&Item>) -> String {
    match item {
        Some(item) if path == "item" => item.base.clone(),
        Some(item) if path.starts_with("item.") || path.starts_with("item[") => format!("{}{}", item.base, &path[4..]),
        _ => path.to_owned(),
    }
}
