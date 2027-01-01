//! A panel of an add-on: the view it sent ([`Element`]), drawn like the panels of the editor.
//!
//! The add-on owns the state; what is here is what belongs to the hand and to the eye: the
//! text being typed, the number being dragged, which sections are open. While the user is
//! changing something the editor shows that value, and an older view does not bring back the
//! one of before.

use super::timeline::TimelineView;
use super::{Health, Spot};
use crate::context_menu::{self, ContextMenu};
use crate::i18n::{tr, trf};
use crate::material::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use crate::material::picker::{ColorPicker, PickerEvent};
use crate::number_box::FIELD_HEIGHT;
use crate::project::ProjectState;
use crate::{icons, ui};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent,
    ObjectFit, Pixels, Point, Render, SharedString, Subscription, Window, div, img, prelude::*, px, relative, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::button::Button;
use gpui_component::dock::{BasePanel, PanelEvent};
use gpui_component::input::{InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_component::scroll::ScrollableElement as _;
use oxide_protocol::addon::view::{self, Element, TextStyle, Tone};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the value chosen by the user stands while the add-on has not sent a view with it.
const HOLD: Duration = Duration::from_millis(1500);
/// How many of the texts already told are remembered, to know an echo from something new.
const TOLD: usize = 64;

/// The two kinds of text box.
enum Input {
    Line(Entity<InputState>),
    Lines(Entity<TextareaState>),
}

struct TextBox {
    input: Input,
    /// The value in the last view.
    seen: String,
    /// What the add-on was told while typing.
    told: VecDeque<String>,
    /// The user is ahead of the view.
    dirty: bool,
    /// It was told of something typed, and not yet that it is over.
    open: bool,
    _subscription: Subscription,
}

/// An event for the add-on: the element, the event, its value and whether it is `done`.
pub type Told = (String, &'static str, Value, bool);

pub struct AddonPanel {
    pub spot: Spot,
    /// For those of the dock, their name in the layouts.
    dock: Option<&'static str>,
    title: SharedString,
    focus: FocusHandle,
    fields: Fields<String>,
    texts: HashMap<String, TextBox>,
    /// The value just chosen for an element, and the one in the view at that moment.
    held: HashMap<String, (Value, Value, Instant)>,
    closed: HashMap<String, bool>,
    timelines: HashMap<String, Entity<TimelineView>>,
    #[allow(clippy::type_complexity)]
    previews: HashMap<String, Entity<super::preview::PreviewView>>,
    menu: Option<ContextMenu>,
    picker: Option<(Entity<ColorPicker>, Point<Pixels>, Subscription)>,
    /// The last row clicked of each list, for Shift.
    anchors: HashMap<String, String>,
    /// Each list has the keyboard by itself: its keys are for the rows chosen in it.
    lists: HashMap<String, FocusHandle>,
    shown: bool,
    /// Where it is drawn.
    window: Option<AnyWindowHandle>,
    /// While it is asked for what is being typed, what it tells stays here.
    kept: Option<Vec<Told>>,
    _observe: Subscription,
}

impl AddonPanel {
    pub fn new(spot: Spot, dock: Option<&'static str>, cx: &mut Context<Self>) -> Self {
        // Only what it shows: another add-on that works does not draw this one again.
        let mut last: (Option<Arc<Element>>, Health) = (None, Health::Missing);
        let observe = cx.observe(&super::global(cx), move |this: &mut Self, hub, cx| {
            let hub = hub.read(cx);
            let now = (hub.view(&this.spot), hub.health(&this.spot.addon));
            let same_view = match (&now.0, &last.0) {
                (Some(new), Some(old)) => Arc::ptr_eq(new, old),
                (new, old) => new.is_none() && old.is_none(),
            };
            if !same_view || now.1 != last.1 {
                last = now;
                cx.notify();
            }
        });
        super::made(cx.weak_entity(), cx);
        Self {
            title: SharedString::from(spot.panel.clone()),
            spot,
            dock,
            focus: cx.focus_handle(),
            fields: Fields::default(),
            texts: HashMap::new(),
            held: HashMap::new(),
            closed: HashMap::new(),
            timelines: HashMap::new(),
            previews: HashMap::new(),
            menu: None,
            picker: None,
            anchors: HashMap::new(),
            lists: HashMap::new(),
            shown: false,
            window: None,
            kept: None,
            _observe: observe,
        }
    }

    /// One of a document, whose panels are not in the tables of the dock.
    pub fn of_document(spot: Spot, name: &'static str, title: SharedString, cx: &mut Context<Self>) -> Self {
        Self { dock: Some(name), title, ..Self::new(spot, None, cx) }
    }

    fn title(&self) -> SharedString {
        match self.dock.and_then(super::panel_def) {
            Some(def) => def.title.into(),
            None => self.title.clone(),
        }
    }

    fn icon(&self) -> &'static str {
        self.dock.and_then(super::panel_def).map_or("add-on", |def| def.icon)
    }

    fn put_on_screen(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            let spot = self.spot.clone();
            cx.defer(move |cx| super::on_screen(&spot, shown, cx));
        }
    }

    /// Tells the add-on, and shows the value in the meantime.
    pub fn tell(&mut self, element: &str, event: &'static str, value: Value, done: bool, cx: &mut Context<Self>) {
        cx.notify();
        let (spot, element) = (self.spot.clone(), element.to_owned());
        if let Some(kept) = &mut self.kept {
            return kept.push((element, event, value, done));
        }
        cx.defer(move |cx| super::event(&spot, &element, event, value, done, cx));
    }

    /// The texts being typed, except the one of `besides`: `None` if there are none, and then
    /// there is no need of the window.
    fn typing(&self, besides: Option<&str>) -> Option<Vec<String>> {
        let of = |id: &str| Some(id.strip_suffix(NAME_OF).unwrap_or(id)) != besides;
        let texts: Vec<String> = self.texts.iter().filter(|(id, text)| text.open && of(id)).map(|(id, _)| id.clone()).collect();
        (!texts.is_empty() || self.fields.editing().is_some_and(of)).then_some(texts)
    }

    /// Ends what is being typed, except in `besides`: what the add-on must hear before
    /// something else is done. Leaving a box says it too, but only with the next draw.
    pub fn end_typing(this: &Entity<Self>, besides: Option<&str>, cx: &mut App) -> Vec<Told> {
        let (typing, window) = {
            let this = this.read(cx);
            (this.typing(besides), this.window)
        };
        let (Some(texts), Some(window)) = (typing, window) else { return Vec::new() };
        let ended = window.update(cx, |_, window, cx| {
            this.update(cx, |this, cx| {
                this.kept = Some(Vec::new());
                for id in texts {
                    this.commit_text(&id, false, cx);
                }
                if let Some(number) = this.fields.editing().filter(|id| Some(*id) != besides).map(str::to_owned) {
                    fields::keep_typed(this, window, cx);
                    // The next view may be of something else, with the value of before.
                    this.held.remove(&number);
                }
                this.kept.take().unwrap_or_default()
            })
        });
        ended.unwrap_or_default()
    }

    fn choose(&mut self, element: &str, value: Value, was: Value, done: bool, cx: &mut Context<Self>) {
        let was = self.held.get(element).map_or(was, |(_, was, _)| was.clone());
        self.held.insert(element.to_owned(), (value.clone(), was, Instant::now()));
        self.tell(element, "change", value, done, cx);
    }

    /// The value to show: the one just chosen, until the view says something new.
    fn value(&mut self, element: &str, in_view: Value) -> Value {
        match self.held.get(element) {
            Some((value, was, since)) if *was == in_view && since.elapsed() < HOLD => value.clone(),
            Some(_) => {
                self.held.remove(element);
                in_view
            }
            None => in_view,
        }
    }

    // ---- The elements ------------------------------------------------------------

    fn children(&mut self, children: &[Element], window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        children.iter().map(|child| self.element(child, window, cx)).collect()
    }

    fn element(&mut self, element: &Element, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match element {
            Element::Column(group) => {
                let children = self.children(&group.children, window, cx);
                let column = div().flex().flex_col().gap(px(6.)).min_w(px(0.)).children(children);
                if group.scroll {
                    return div().flex_1().min_h(px(0.)).w_full().child(div().id("column").size_full().overflow_y_scrollbar().child(column)).into_any_element();
                }
                // One that holds what takes all the room takes it too.
                let fills = group.children.iter().any(fills);
                column.when(fills, |this| this.flex_1().min_h(px(0.))).into_any_element()
            }
            Element::Row(group) => {
                let children = self.children(&group.children, window, cx);
                let row = div().flex().items_center().gap(px(6.)).min_w(px(0.)).px_2();
                row.when(group.wrap, |this| this.flex_wrap()).children(children).into_any_element()
            }
            Element::Section(section) => self.section(section, window, cx),
            Element::Split(split) => self.split(split, window, cx),
            Element::Spacer(_) => div().flex_1().into_any_element(),
            Element::Separator(_) => div().h(px(1.)).w_full().flex_none().bg(rgb(ui::BORDER)).into_any_element(),
            Element::Text(text) => {
                let line = div().px_2().min_w(px(0.)).child(SharedString::from(text.text.clone()));
                match text.style {
                    TextStyle::Normal => line.text_xs(),
                    TextStyle::Title => line.text_sm().font_weight(FontWeight::SEMIBOLD),
                    TextStyle::Dim => line.text_xs().text_color(rgb(ui::TEXT_DIM)),
                    TextStyle::Code => line.text_xs().font_family("Consolas").bg(rgb(ui::INPUT_BG)).rounded(px(3.)).py_1(),
                }
                .into_any_element()
            }
            Element::Link(link) => {
                let url = link.url.clone();
                div()
                    .id(SharedString::from(format!("link-{}", link.url)))
                    .px_2()
                    .text_xs()
                    .text_color(rgb(0x7db3f0))
                    .cursor_pointer()
                    .hover(|this| this.underline())
                    .child(SharedString::from(link.text.clone()))
                    .tooltip(ui::tooltip(link.url.clone()))
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .into_any_element()
            }
            Element::Image(image) => {
                let picture = img(std::path::PathBuf::from(&image.file)).object_fit(ObjectFit::Contain).w_full().h(px(image.height.unwrap_or(160.).clamp(16., 2000.)));
                let holder = div().id(SharedString::from(format!("image-{}", image.file))).px_2().w_full().child(picture);
                if image.tooltip.is_empty() { holder.into_any_element() } else { holder.tooltip(ui::tooltip(image.tooltip.clone())).into_any_element() }
            }
            Element::Badge(badge) => badge_of(badge),
            Element::Notice(notice) => self.notice(notice, cx),
            Element::Button(button) => self.button(button, cx),
            Element::IconButton(button) => {
                let id = button.id.clone();
                let icon = super::icon_name(&self.spot.addon, &button.icon);
                let usable = button.disabled.is_empty();
                let tip = if usable { button.tooltip.clone() } else { format!("{}\n{}", button.tooltip, button.disabled) };
                ui::icon_button(SharedString::from(id.clone()), icon, None, button.on, cx.listener(move |this, _, _, cx| {
                    if usable {
                        this.tell(&id, "click", Value::Null, true, cx);
                    }
                }))
                .when(!usable, |this| this.opacity(0.45))
                .tooltip(ui::tooltip(tip))
                .into_any_element()
            }
            Element::MenuButton(button) => {
                let icon = (!button.icon.is_empty()).then(|| super::icon_name(&self.spot.addon, &button.icon));
                let (host, id, menu, addon) = (cx.entity(), button.id.clone(), button.menu.clone(), self.spot.addon.clone());
                let made = Button::new(SharedString::from(button.id.clone())).xsmall().label(SharedString::from(format!("{} ▾", button.label)));
                made.when_some(icon, |this, icon| this.icon(icons::component(icon)))
                    .when(!button.tooltip.is_empty(), |this| this.tooltip(button.tooltip.clone()))
                    .dropdown_menu(move |mut popup, _, _| {
                        for item in &menu {
                            let (host, id, picked) = (host.clone(), id.clone(), item.id.clone());
                            popup = popup.item(menu_item(&addon, item).on_click(move |_, _, cx| {
                                host.update(cx, |this, cx| this.tell(&id, "menu", json!({ "item": picked }), true, cx));
                            }));
                        }
                        popup
                    })
                    .into_any_element()
            }
            Element::TextInput(input) => self.text_input(input, window, cx),
            Element::Number(number) => {
                let value = self.value(&number.id, json!(number.value)).as_f64().unwrap_or(number.value);
                let options = NumberOptions {
                    min: number.min,
                    max: number.max,
                    step: number.step,
                    snap: number.step,
                    integer: number.step.is_some_and(|step| step.fract() == 0.0 && step >= 1.0),
                    unit: (!number.unit.is_empty()).then(|| super::keep(&number.unit)),
                    no_bar: !number.slider,
                    ..NumberOptions::default()
                };
                let field = fields::number_field(self, &number.id, value, None, options, number.id.clone(), window, cx);
                self.labelled(&number.label, &number.tooltip, field)
            }
            Element::Toggle(toggle) => {
                let value = self.value(&toggle.id, json!(toggle.value)).as_bool().unwrap_or(toggle.value);
                let (id, was) = (toggle.id.clone(), toggle.value);
                let click = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| this.choose(&id, json!(!value), json!(was), true, cx));
                let holder = div()
                    .id(SharedString::from(format!("toggle-{}", toggle.id)))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px_2()
                    .h(px(FIELD_HEIGHT))
                    .text_xs()
                    .cursor_pointer()
                    .child(ui::checkbox(SharedString::from(toggle.id.clone()), value))
                    .child(SharedString::from(toggle.label.clone()))
                    .on_click(click);
                if toggle.tooltip.is_empty() { holder.into_any_element() } else { holder.tooltip(ui::tooltip(toggle.tooltip.clone())).into_any_element() }
            }
            Element::Choice(choice) => self.choice(choice, cx),
            Element::Color(color) => self.color(color, cx),
            Element::Asset(asset) => {
                let value = self.value(&asset.id, json!(asset.value)).as_str().unwrap_or_default().to_owned();
                let kinds: Vec<_> = asset.kinds.iter().filter_map(|kind| crate::project::parse_kind(kind)).collect();
                let (host, id, was, optional) = (cx.entity(), asset.id.clone(), asset.value.clone(), asset.optional);
                let field = crate::asset_picker::field(
                    SharedString::from(asset.id.clone()),
                    &value,
                    kinds,
                    move |path, _, cx| {
                        if !path.is_empty() || optional {
                            host.update(cx, |this, cx| this.choose(&id, json!(path), json!(was), true, cx));
                        }
                    },
                    cx,
                );
                self.labelled(&asset.label, &asset.tooltip, field)
            }
            Element::SaveAs(save) => self.save_as(save, window, cx),
            Element::List(list) => self.list(list, cx),
            Element::Progress(progress) => self.progress(progress, cx),
            Element::Timeline(timeline) => {
                let spot = self.spot.clone();
                let view = self.timelines.entry(timeline.id.clone()).or_insert_with(|| cx.new(|cx| TimelineView::new(spot, timeline.id.clone(), cx))).clone();
                view.update(cx, |view, cx| view.show(timeline, cx));
                view.into_any_element()
            }
            Element::Preview(preview) => {
                let spot = self.spot.clone();
                let view = self.previews.entry(preview.id.clone()).or_insert_with(|| cx.new(|cx| super::preview::PreviewView::new(spot, cx))).clone();
                view.update(cx, |view, cx| view.show(preview, cx));
                div().flex_1().min_h(px(120.)).w_full().child(view).into_any_element()
            }
        }
    }

    /// A field with its name on the left, as in Details.
    fn labelled(&self, label: &str, tooltip: &str, field: impl IntoElement) -> AnyElement {
        if label.is_empty() {
            return div().px_2().w_full().flex().child(field).into_any_element();
        }
        let id = SharedString::from(format!("label-{label}"));
        let name = div().id(id).child(SharedString::from(label.to_owned()));
        let name = if tooltip.is_empty() { name } else { name.tooltip(ui::tooltip(tooltip.to_owned())) };
        ui::property_row(ui::property_label(name, 0), field).into_any_element()
    }

    fn section(&mut self, section: &view::Section, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let closed = self.closed.get(&section.id).copied().unwrap_or(section.closed);
        let id = section.id.clone();
        let title = ui::section_title("")
            .id(SharedString::from(format!("section-{}", section.id)))
            .cursor_pointer()
            .child(div().text_xs().w(px(10.)).child(if closed { "▸" } else { "▾" }))
            .child(SharedString::from(section.title.clone()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.closed.insert(id.clone(), !closed);
                cx.notify();
            }));
        let children = if closed { Vec::new() } else { self.children(&section.children, window, cx) };
        div().flex().flex_col().child(title).when(!closed, |this| this.child(div().flex().flex_col().gap(px(6.)).py_2().children(children))).into_any_element()
    }

    fn split(&mut self, split: &view::Split, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = SharedString::from(format!("{:?}-{}", self.spot, split.id));
        let bounds = window.viewport_size();
        let whole = if split.vertical { f32::from(bounds.height) } else { f32::from(bounds.width) };
        let total: f32 = split.sizes.iter().sum::<f32>().max(0.001);
        let mut group = if split.vertical { v_resizable(id) } else { h_resizable(id) };
        for (index, child) in split.children.iter().enumerate() {
            let part = split.sizes.get(index).map_or(1. / split.children.len() as f32, |size| size / total);
            let child = self.element(child, window, cx);
            group = group.child(resizable_panel().size(px(whole * part)).size_range(px(80.)..px(4000.)).child(div().size_full().flex().flex_col().child(child)));
        }
        div().flex_1().min_h(px(0.)).w_full().child(group).into_any_element()
    }

    fn notice(&mut self, notice: &view::Notice, cx: &mut Context<Self>) -> AnyElement {
        let (color, ground) = tone(notice.kind);
        let action = notice.action.as_ref().map(|action| {
            let id = action.id.clone();
            let icon = (!action.icon.is_empty()).then(|| icons::icon(super::icon_name(&self.spot.addon, &action.icon), 0xe8e8e8, 13.));
            ui::tool_button(SharedString::from(action.id.clone()), action.label.clone(), false, cx.listener(move |this, _, _, cx| this.tell(&id, "click", Value::Null, true, cx)))
                .flex()
                .items_center()
                .gap_1()
                .flex_none()
                .children(icon)
        });
        div()
            .mx_2()
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .rounded(px(3.))
            .border_l_2()
            .border_color(rgb(color))
            .bg(rgb(ground))
            .text_xs()
            .child(div().flex_1().min_w(px(0.)).child(SharedString::from(notice.text.clone())))
            .children(action)
            .into_any_element()
    }

    fn button(&mut self, button: &view::Button, cx: &mut Context<Self>) -> AnyElement {
        let id = button.id.clone();
        let usable = button.disabled.is_empty();
        let icon = (!button.icon.is_empty()).then(|| super::icon_name(&self.spot.addon, &button.icon));
        let (ground, over) = if button.primary { (0x2f6fd0, 0x3f82e8) } else { (0x3a3a3a, 0x484848) };
        let made = div()
            .id(SharedString::from(button.id.clone()))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .px_3()
            .h(px(if button.primary { 26. } else { 24. }))
            .flex_none()
            .rounded(px(3.))
            .text_xs()
            .when(button.primary, |this| this.font_weight(FontWeight::SEMIBOLD).text_color(rgb(0xffffff)))
            .bg(rgb(ground))
            .tooltip_show_delay(ui::TOOLTIP_DELAY)
            .children(icon.map(|icon| icons::icon(icon, 0xffffff, 13.)))
            .child(SharedString::from(button.label.clone()));
        let made = if usable {
            made.cursor_pointer().hover(move |this| this.bg(rgb(over))).on_click(cx.listener(move |this, _, _, cx| this.tell(&id, "click", Value::Null, true, cx)))
        } else {
            made.opacity(0.45)
        };
        let tip = if usable { &button.tooltip } else { &button.disabled };
        if tip.is_empty() { made.into_any_element() } else { made.tooltip(ui::tooltip(tip.clone())).into_any_element() }
    }

    fn choice(&mut self, choice: &view::Choice, cx: &mut Context<Self>) -> AnyElement {
        let value = self.value(&choice.id, json!(choice.value)).as_str().unwrap_or_default().to_owned();
        let was = choice.value.clone();
        if choice.buttons {
            let mut row = div().flex().flex_wrap().gap(px(3.));
            for option in &choice.options {
                let (id, picked, was) = (choice.id.clone(), option.id.clone(), was.clone());
                row = row.child(ui::tool_button(
                    SharedString::from(format!("{}-{}", choice.id, option.id)),
                    option.label.clone(),
                    option.id == value,
                    cx.listener(move |this, _, _, cx| this.choose(&id, json!(picked), json!(was), true, cx)),
                ));
            }
            return self.labelled(&choice.label, &choice.tooltip, row);
        }
        let label = choice.options.iter().find(|option| option.id == value).map_or("—", |option| option.label.as_str()).to_owned();
        let (host, id, options) = (cx.entity(), choice.id.clone(), choice.options.clone());
        let button = Button::new(SharedString::from(choice.id.clone())).label(SharedString::from(format!("{label} ▾"))).xsmall().dropdown_menu(move |mut menu, _, _| {
            for option in &options {
                let (host, id, picked, was) = (host.clone(), id.clone(), option.id.clone(), was.clone());
                menu = menu.item(PopupMenuItem::new(SharedString::from(option.label.clone())).checked(option.id == value).on_click(move |_, _, cx| {
                    host.update(cx, |this, cx| this.choose(&id, json!(picked), json!(was), true, cx));
                }));
            }
            menu.scrollable(true)
        });
        self.labelled(&choice.label, &choice.tooltip, button)
    }

    fn color(&mut self, color: &view::Color, cx: &mut Context<Self>) -> AnyElement {
        let value = self.value(&color.id, json!(color.value)).as_str().and_then(oxide_protocol::addon::color).unwrap_or_default();
        let (id, was) = (color.id.clone(), color.value.clone());
        let open = cx.listener(move |this: &mut Self, event: &MouseDownEvent, window, cx| {
            let linear = |shift: u32| crate::material::picker::srgb_to_linear(((value >> shift) & 0xff) as f32 / 255.);
            let picker = cx.new(|cx| ColorPicker::new([linear(16), linear(8), linear(0), 1.], false, cx));
            picker.read(cx).focus_handle(cx).focus(window, cx);
            let (id, was) = (id.clone(), was.clone());
            // Until its drag is over: the view may have it already.
            let mut last: Option<Value> = None;
            let subscription = cx.subscribe(&picker, move |this, _, event: &PickerEvent, cx| {
                // The picker stays open from a colour to the next.
                let was = match super::global(cx).read(cx).view(&this.spot).as_ref().and_then(|view| view.find(&id)) {
                    Some(Element::Color(color)) => json!(color.value),
                    _ => json!(was),
                };
                match event {
                    PickerEvent::Change(rgba) => {
                        let byte = |channel: usize| (fields::linear_to_srgb(rgba[channel]) * 255.).round() as u8;
                        let value = json!(format!("#{:02x}{:02x}{:02x}", byte(0), byte(1), byte(2)));
                        last = Some(value.clone());
                        this.choose(&id, value, was, false, cx);
                    }
                    // Escape closes it also in the middle of a drag.
                    PickerEvent::End | PickerEvent::Close => {
                        if let Some(value) = last.take() {
                            this.choose(&id, value, was, true, cx);
                        }
                        if matches!(event, PickerEvent::Close) {
                            this.picker = None;
                            cx.notify();
                        }
                    }
                    PickerEvent::Begin => {}
                }
            });
            this.picker = Some((picker, event.position, subscription));
            cx.notify();
        });
        let swatch = div()
            .id(SharedString::from(color.id.clone()))
            .w(px(48.))
            .h(px(FIELD_HEIGHT - 4.))
            .rounded(px(3.))
            .border_1()
            .border_color(rgb(0x555555))
            .cursor_pointer()
            .bg(rgb(value))
            .on_mouse_down(MouseButton::Left, open);
        self.labelled(&color.label, "", swatch)
    }

    fn text_input(&mut self, field: &view::TextInput, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let lines = field.lines.unwrap_or(1).clamp(1, 40) as usize;
        self.follow_text(&field.id, &field.value, &field.placeholder, lines, window, cx);
        let shown = match self.texts.get(&field.id).map(|text| &text.input) {
            Some(Input::Line(input)) => fields::text_box(input).into_any_element(),
            Some(Input::Lines(input)) => {
                let id = field.id.clone();
                // Ctrl+Enter: Enter alone goes to the next line.
                let submit = cx.listener(move |this: &mut Self, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "enter" && event.keystroke.modifiers.control {
                        cx.stop_propagation();
                        this.commit_text(&id, true, cx);
                    }
                });
                div().w_full().capture_key_down(submit).child(Textarea::new(input).small()).into_any_element()
            }
            None => return div().into_any_element(),
        };
        let error = (!field.error.is_empty()).then(|| div().px_2().text_xs().text_color(rgb(ui::ERROR)).child(SharedString::from(field.error.clone())));
        if lines == 1 {
            return div().flex().flex_col().gap(px(2.)).child(self.labelled(&field.label, &field.tooltip, shown)).children(error).into_any_element();
        }
        // A box with several lines has its name above: it needs the width.
        let name = (!field.label.is_empty()).then(|| {
            let name = div().id(SharedString::from(format!("label-{}", field.id))).px_2().text_xs().text_color(rgb(0xb8b8b8)).child(SharedString::from(field.label.clone()));
            if field.tooltip.is_empty() { name } else { name.tooltip(ui::tooltip(field.tooltip.clone())) }
        });
        div().flex().flex_col().gap(px(3.)).children(name).child(div().px_2().child(shown)).children(error).into_any_element()
    }

    /// The text box of an element: made the first time, then it follows the view, except what
    /// comes back of what the user is typing.
    fn follow_text(&mut self, id: &str, value: &str, placeholder: &str, lines: usize, window: &mut Window, cx: &mut Context<Self>) {
        let same_kind = self.texts.get(id).is_some_and(|text| matches!(text.input, Input::Lines(_)) == (lines > 1));
        if !same_kind {
            let own = id.to_owned();
            let (input, subscription) = if lines > 1 {
                let input = cx.new(|cx| {
                    let mut input = TextareaState::new(window, cx).auto_grow(lines, lines.max(12));
                    input.set_value(value.to_owned(), window, cx);
                    input
                });
                let subscription = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| this.typed(&own, event, cx));
                (Input::Lines(input), subscription)
            } else {
                let input = cx.new(|cx| {
                    let mut input = InputState::new(window, cx);
                    input.set_value(value.to_owned(), window, cx);
                    input
                });
                let subscription = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| this.typed(&own, event, cx));
                (Input::Line(input), subscription)
            };
            let text = TextBox { input, seen: value.to_owned(), told: VecDeque::new(), dirty: false, open: false, _subscription: subscription };
            self.texts.insert(id.to_owned(), text);
        }
        let Some(text) = self.texts.get_mut(id) else { return };
        let placeholder = SharedString::from(placeholder.to_owned());
        match &text.input {
            Input::Line(input) => input.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx)),
            Input::Lines(input) => input.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx)),
        }
        if text.seen == value {
            return;
        }
        text.seen = value.to_owned();
        // What was typed a moment ago comes back: the user is ahead.
        if text.dirty && text.told.iter().any(|told| told == value) {
            return;
        }
        let shown = text.shown(cx);
        if shown != value {
            match &text.input {
                Input::Line(input) => input.update(cx, |input, cx| input.set_value(value.to_owned(), window, cx)),
                Input::Lines(input) => input.update(cx, |input, cx| input.set_value(value.to_owned(), window, cx)),
            }
        }
        text.dirty = false;
    }

    fn typed(&mut self, id: &str, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                let Some(text) = self.texts.get_mut(id) else { return };
                let value = text.shown(cx);
                // Set by the view, not by the hand.
                if value == text.seen && !text.dirty {
                    return;
                }
                text.dirty = true;
                text.open = true;
                if text.told.len() == TOLD {
                    text.told.pop_front();
                }
                text.told.push_back(value.clone());
                self.tell_text(id, value, false, cx);
            }
            InputEvent::PressEnter { .. } if matches!(self.texts.get(id).map(|text| &text.input), Some(Input::Line(_))) => self.commit_text(id, true, cx),
            InputEvent::Blur => self.commit_text(id, false, cx),
            _ => {}
        }
    }

    fn commit_text(&mut self, id: &str, submit: bool, cx: &mut Context<Self>) {
        let Some(text) = self.texts.get_mut(id) else { return };
        let value = text.shown(cx);
        text.dirty = false;
        if std::mem::take(&mut text.open) {
            self.tell_text(id, value.clone(), true, cx);
        }
        if submit {
            self.tell(id, "submit", json!(value), true, cx);
        }
    }

    /// The name of a `save_as` is a text box too: its value goes with the folder.
    fn tell_text(&mut self, id: &str, value: String, done: bool, cx: &mut Context<Self>) {
        match id.strip_suffix(NAME_OF) {
            Some(element) => {
                let folder = self.held.get(element).map(|(value, _, _)| value["folder"].clone()).or_else(|| {
                    let view = super::global(cx).read(cx).view(&self.spot)?;
                    let Some(Element::SaveAs(save)) = view.find(element) else { return None };
                    Some(json!(save.folder))
                });
                self.tell(element, "change", json!({ "folder": folder, "name": value }), done, cx);
            }
            None => self.tell(id, "change", json!(value), done, cx),
        }
    }

    fn save_as(&mut self, save: &view::SaveAs, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let was = json!({ "folder": save.folder, "name": save.name });
        let value = self.value(&save.id, was.clone());
        let folder = value["folder"].as_str().unwrap_or_default().to_owned();
        let name_id = format!("{}{NAME_OF}", save.id);
        self.follow_text(&name_id, &save.name, &tr("Name"), 1, window, cx);
        let name = match self.texts.get(&name_id).map(|text| &text.input) {
            Some(Input::Line(input)) => fields::text_box(input).into_any_element(),
            _ => div().into_any_element(),
        };
        let mut folders = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.folders()).unwrap_or_default();
        if !folders.contains(&String::new()) {
            folders.insert(0, String::new());
        }
        if !folders.contains(&folder) {
            folders.push(folder.clone());
        }
        let in_content = |folder: &str| if folder.is_empty() { "Content".to_owned() } else { format!("Content/{folder}") };
        let (host, id, chosen) = (cx.entity(), save.id.clone(), folder.clone());
        let pick = Button::new(SharedString::from(format!("{}-folder", save.id))).label(SharedString::from(format!("{} ▾", in_content(&folder)))).xsmall().dropdown_menu(
            move |mut menu, _, _| {
                for folder in &folders {
                    let (host, id, folder, was, name_id) = (host.clone(), id.clone(), folder.clone(), was.clone(), format!("{id}{NAME_OF}"));
                    menu = menu.item(PopupMenuItem::new(SharedString::from(in_content(&folder))).checked(folder == chosen).on_click(move |_, _, cx| {
                        host.update(cx, |this, cx| {
                            let name = this.texts.get(&name_id).map(|text| text.shown(cx)).unwrap_or_default();
                            this.choose(&id, json!({ "folder": folder, "name": name }), was.clone(), true, cx);
                        });
                    }));
                }
                menu.scrollable(true)
            },
        );
        let row = div().flex().flex_col().w_full().gap(px(4.)).py_1().child(div().flex().child(pick)).child(
            div().flex().items_center().gap_1().w_full().child(div().flex_1().child(name)).child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(SharedString::from(save.extension.clone()))),
        );
        self.labelled(&save.label, "", row)
    }

    fn list(&mut self, list: &view::List, cx: &mut Context<Self>) -> AnyElement {
        if list.rows.is_empty() {
            return div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(SharedString::from(list.empty.clone())).into_any_element();
        }
        const ROW: f32 = 26.;
        let selected: Vec<String> = serde_json::from_value(self.value(&list.id, json!(list.selected))).unwrap_or_default();
        let order: Arc<Vec<String>> = Arc::new(list.rows.iter().map(|row| row.id.clone()).collect());
        let mut column = div().flex().flex_col();
        for row in &list.rows {
            let on = selected.contains(&row.id);
            let (id, own, order, was, multi, picked) = (list.id.clone(), row.id.clone(), order.clone(), list.selected.clone(), list.multi, selected.clone());
            let click = cx.listener(move |this: &mut Self, event: &ClickEvent, _, cx| {
                let modifiers = event.modifiers();
                let chosen = pick_rows(&order, &picked, &own, this.anchors.get(&id), multi && modifiers.control, multi && modifiers.shift);
                if !modifiers.shift {
                    this.anchors.insert(id.clone(), own.clone());
                }
                this.hold_and_tell(&id, "select", json!(chosen), json!(was), cx);
                if event.click_count() == 2 {
                    this.tell(&id, "open", json!(own), true, cx);
                }
            });
            let (id, own, menu, picked, was) = (list.id.clone(), row.id.clone(), list.menu.clone(), selected.clone(), list.selected.clone());
            let right = cx.listener(move |this: &mut Self, event: &MouseDownEvent, window, cx| {
                if menu.is_empty() {
                    return;
                }
                // The right click on a row that was not chosen chooses it.
                let rows = if picked.contains(&own) { picked.clone() } else { vec![own.clone()] };
                if !picked.contains(&own) {
                    this.hold_and_tell(&id, "select", json!(rows), json!(was), cx);
                }
                let (host, id, menu, addon) = (cx.entity(), id.clone(), menu.clone(), this.spot.addon.clone());
                this.menu = Some(ContextMenu::open(event.position, |this: &mut Self| &mut this.menu, window, cx, move |mut popup, _, _| {
                    for item in &menu {
                        let (host, id, rows, picked) = (host.clone(), id.clone(), rows.clone(), item.id.clone());
                        popup = popup.item(menu_item(&addon, item).on_click(move |_, _, cx| {
                            host.update(cx, |this, cx| this.tell(&id, "menu", json!({ "rows": rows, "item": picked }), true, cx));
                        }));
                    }
                    popup
                }));
                cx.notify();
            });
            let actions = row.actions.iter().map(|action| {
                let (id, own, item) = (list.id.clone(), row.id.clone(), action.id.clone());
                let usable = action.disabled.is_empty();
                ui::icon_button(
                    SharedString::from(format!("{}-{}-{}", list.id, row.id, action.id)),
                    super::icon_name(&self.spot.addon, &action.icon),
                    None,
                    false,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if usable {
                            this.tell(&id, "action", json!({ "row": own, "item": item }), true, cx);
                        }
                    }),
                )
                .when(!usable, |this| this.opacity(0.45))
                .tooltip(ui::tooltip(if usable { action.label.clone() } else { action.disabled.clone() }))
            });
            let actions: Vec<_> = actions.collect();
            let second = (!row.text.is_empty()).then(|| div().text_xs().text_color(rgb(if on { ui::TEXT } else { ui::TEXT_DIM })).whitespace_nowrap().overflow_hidden().text_ellipsis().child(SharedString::from(row.text.clone())));
            column = column.child(
                div()
                    .id(SharedString::from(format!("{}-{}", list.id, row.id)))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px_2()
                    .min_h(px(ROW))
                    .text_xs()
                    .cursor_pointer()
                    .when(on, |this| this.bg(rgb(ui::SELECTED)))
                    .when(!on, |this| this.hover(|this| this.bg(rgb(0x2a2d31))))
                    .children((!row.icon.is_empty()).then(|| icons::icon(super::icon_name(&self.spot.addon, &row.icon), 0xc8c8c8, 14.)))
                    .child(div().flex_1().min_w(px(0.)).flex().flex_col().child(div().whitespace_nowrap().overflow_hidden().text_ellipsis().child(SharedString::from(row.title.clone()))).children(second))
                    .children(row.badges.iter().map(badge_of))
                    .children(actions)
                    .on_click(click)
                    .on_mouse_down(MouseButton::Right, right),
            );
        }
        let (id, menu, picked) = (list.id.clone(), list.menu.clone(), selected);
        let run = move |this: &mut Self, key: &Keystroke, cx: &mut Context<Self>| {
            let item = menu_key(&menu, key).filter(|_| !picked.is_empty());
            if let Some(item) = &item {
                this.tell(&id, "menu", json!({ "rows": picked, "item": item }), true, cx);
            }
            item.is_some()
        };
        let keys = cx.listener({
            let run = run.clone();
            move |this: &mut Self, event: &KeyDownEvent, _, cx| {
                if run(this, &event.keystroke, cx) {
                    cx.stop_propagation();
                }
            }
        });
        let holder = div().id(SharedString::from(format!("list-{}", list.id)));
        let holder = match list.lines {
            Some(lines) => holder.max_h(px(lines.max(1) as f32 * ROW)).overflow_y_scrollbar().child(column).into_any_element(),
            None => holder.child(column).into_any_element(),
        };
        let focus = self.lists.entry(list.id.clone()).or_insert_with(|| cx.focus_handle()).clone();
        on_edit_keys(div(), cx, move |this, key, cx| {
            run(this, key, cx);
        })
        .track_focus(&focus)
        .on_key_down(keys)
        .child(holder)
        .into_any_element()
    }

    fn hold_and_tell(&mut self, element: &str, event: &'static str, value: Value, was: Value, cx: &mut Context<Self>) {
        let was = self.held.get(element).map_or(was, |(_, was, _)| was.clone());
        self.held.insert(element.to_owned(), (value.clone(), was, Instant::now()));
        self.tell(element, event, value, true, cx);
    }

    fn progress(&mut self, progress: &view::Progress, cx: &mut Context<Self>) -> AnyElement {
        let fraction = progress.fraction.map(|fraction| fraction.clamp(0., 1.));
        let left = progress.left.filter(|left| *left >= 1.).map(|left| div().text_color(rgb(ui::TEXT_DIM)).child(super::view::time_left(left)));
        let cancel = (!progress.id.is_empty()).then(|| {
            let id = progress.id.clone();
            ui::tool_button(SharedString::from(progress.id.clone()), tr("Cancel"), false, cx.listener(move |this, _, _, cx| this.tell(&id, "cancel", Value::Null, true, cx)))
        });
        div()
            .px_2()
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_xs()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w(px(0.)).child(SharedString::from(progress.text.clone())))
                    .children(fraction.map(|fraction| div().child(format!("{:.0}%", fraction * 100.))))
                    .children(left)
                    .children(cancel),
            )
            .child(super::view::bar(fraction))
            .into_any_element()
    }

    // ---- When there is no view -----------------------------------------------------

    fn state(&self, health: Health, cx: &mut Context<Self>) -> AnyElement {
        let id = self.spot.addon.clone();
        let name = super::global(cx).read(cx).name(&id);
        let button = |label: SharedString, run: fn(&str, &mut App), id: String| {
            ui::tool_button(label.clone(), label, false, move |_, _, cx| {
                let id = id.clone();
                cx.defer(move |cx| run(&id, cx));
            })
        };
        let restart = button(tr("Restart"), super::restart, id.clone());
        let addons = button(tr("Add-ons…"), |id, cx| super::window::open(Some(id.to_owned()), cx), id.clone());
        let (title, text, buttons) = match health {
            Health::Missing => (trf("This panel belongs to {name}, which is not installed", &[("name", &name)]), String::new(), vec![addons]),
            Health::Off => (
                trf("{name} is off", &[("name", &name)]),
                String::new(),
                vec![button(tr("Turn On"), |id, cx| super::window::turn(id, true, cx), id.clone()), addons],
            ),
            Health::Broken(error) => (trf("{name} cannot be used", &[("name", &name)]), error, vec![addons]),
            Health::Stopped(last) => (trf("{name} stopped", &[("name", &name)]), last, vec![restart, addons]),
            Health::Halted => (trf("{name} is stopped", &[("name", &name)]), String::new(), vec![button(tr("Start"), super::start, id.clone()), addons]),
            Health::Idle | Health::Starting => (trf("Starting {name}…", &[("name", &name)]), String::new(), vec![]),
            Health::Running | Health::NotAnswering => (tr("Nothing to show yet").to_string(), String::new(), vec![]),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .child(icons::icon(self.icon(), 0x6a6a6a, 28.))
            .child(div().text_sm().text_color(rgb(ui::TEXT_DIM)).child(title))
            .when(!text.is_empty(), |this| {
                this.child(div().max_w(px(640.)).max_h(px(180.)).overflow_hidden().p_2().rounded(px(3.)).bg(rgb(ui::INPUT_BG)).font_family("Consolas").text_xs().child(text))
            })
            .child(div().flex().gap_2().children(buttons))
            .into_any_element()
    }
}

/// The text box with the name of a `save_as`.
const NAME_OF: &str = "/name";

impl TextBox {
    fn shown(&self, cx: &App) -> String {
        match &self.input {
            Input::Line(input) => input.read(cx).value().to_string(),
            Input::Lines(input) => input.read(cx).value().to_string(),
        }
    }
}

/// Takes all the room there is.
fn fills(element: &Element) -> bool {
    match element {
        Element::Split(_) | Element::Preview(_) => true,
        Element::Column(group) => group.scroll || group.children.iter().any(fills),
        _ => false,
    }
}

/// The rows chosen after a click: `anchor` is where Shift starts.
fn pick_rows(order: &[String], chosen: &[String], row: &str, anchor: Option<&String>, add: bool, range: bool) -> Vec<String> {
    let place = |id: &str| order.iter().position(|other| other == id);
    if range
        && let (Some(from), Some(to)) = (anchor.and_then(|anchor| place(anchor)), place(row))
    {
        return order[from.min(to)..=from.max(to)].to_vec();
    }
    if !add {
        return vec![row.to_owned()];
    }
    let mut chosen: HashSet<&str> = chosen.iter().map(String::as_str).collect();
    if !chosen.remove(row) {
        chosen.insert(row);
    }
    order.iter().filter(|id| chosen.contains(id.as_str())).cloned().collect()
}

pub fn menu_item(addon: &str, item: &view::Action) -> PopupMenuItem {
    let icon = if item.icon.is_empty() { "empty-slot" } else { super::icon_name(addon, &item.icon) };
    let label = if item.key.is_empty() { item.label.clone() } else { format!("{}    {}", item.label, crate::workspace::display_keystroke(&item.key)) };
    let entry = if item.icon.is_empty() { PopupMenuItem::new(SharedString::from(label)) } else { context_menu::item(icon, label, None) };
    entry.disabled(!item.disabled.is_empty())
}

fn keystroke(key: &str) -> Option<Keystroke> {
    Keystroke::parse_with_os(key, gpui::OperatingSystem::Windows).ok()
}

/// The entry of a menu with this key.
pub fn menu_key(menu: &[view::Action], pressed: &Keystroke) -> Option<String> {
    let same = |key: &str| keystroke(key).is_some_and(|key| key.key == pressed.key && key.modifiers == pressed.modifiers);
    menu.iter().find(|item| !item.key.is_empty() && item.disabled.is_empty() && same(&item.key)).map(|item| item.id.clone())
}

/// The commands of the Edit menu, which are for what is selected in the level: with `element`
/// in focus they stop here, and `run` gets the key that an entry of a menu would have.
pub fn on_edit_keys<E: InteractiveElement, T: 'static>(element: E, cx: &mut Context<T>, run: impl Fn(&mut T, &Keystroke, &mut Context<T>) + 'static) -> E {
    use crate::actions::{Copy, Delete, Duplicate, Paste, Rename, SelectAll};
    let run = std::rc::Rc::new(run);
    macro_rules! stop {
        ($element:expr, $($action:ident => $key:literal),*) => {
            $element$(.on_action(cx.listener({
                let run = run.clone();
                move |this: &mut T, _: &$action, _, cx| {
                    if let Some(key) = keystroke($key) {
                        run(this, &key, cx);
                    }
                }
            })))*
        };
    }
    stop!(element, Delete => "delete", Duplicate => "ctrl-d", Copy => "ctrl-c", Paste => "ctrl-v", SelectAll => "ctrl-a", Rename => "f2")
}

fn tone(kind: Tone) -> (u32, u32) {
    match kind {
        Tone::Info => (0x4a90d9, 0x22303f),
        Tone::Success => (0x4caf6a, 0x20362a),
        Tone::Warning => (0xe0b040, 0x3a3320),
        Tone::Error => (0xe06060, 0x402626),
    }
}

fn badge_of(badge: &view::Badge) -> AnyElement {
    let (color, _) = tone(badge.kind);
    div().flex_none().px(px(5.)).rounded(px(7.)).bg(ui::with_alpha(color, 0.22)).text_xs().text_color(rgb(color)).child(SharedString::from(badge.text.clone())).into_any_element()
}

impl FieldHost for AddonPanel {
    type Target = String;

    fn fields(&mut self) -> &mut Fields<String> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn apply_field(&mut self, id: &String, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        let view = super::global(cx).read(cx).view(&self.spot);
        let was = match view.as_ref().and_then(|view| view.find(id)) {
            Some(Element::Number(number)) => number.value,
            _ => return,
        };
        if let FieldEdit::Number(value) = edit {
            self.choose(id, json!(value), json!(was), !live, cx);
        }
    }
}

impl Focusable for AddonPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EventEmitter<PanelEvent> for AddonPanel {}

impl BasePanel for AddonPanel {
    fn panel_name(&self) -> &'static str {
        self.dock.unwrap_or("oxide.addon")
    }

    fn closable(&self, _: &App) -> bool {
        self.spot.document.is_none()
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.put_on_screen(active, cx);
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.put_on_screen(false, cx);
    }
}

impl gpui_component::dock::Panel for AddonPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(AddonPanel::title(self))
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        AddonPanel::title(self)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }

    fn dropdown_menu(&mut self, menu: gpui_component::menu::PopupMenu, _: &mut Window, _: &mut Context<Self>) -> gpui_component::menu::PopupMenu {
        let id = self.spot.addon.clone();
        let menu = menu.separator().item(PopupMenuItem::new(tr("Restart the Add-on")).on_click({
            let id = id.clone();
            move |_, _, cx| super::restart(&id, cx)
        }));
        let Some(def) = self.dock.filter(|_| self.spot.document.is_none()).and_then(super::panel_def) else { return menu };
        menu.item(PopupMenuItem::new(tr("Open as Document")).on_click(move |_, _, cx| {
            let workspace = crate::workspace::Workspace::global(cx);
            cx.defer(move |cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.open_tool_document(crate::panels::PanelKind::Addon(def), cx);
                })
            });
        }))
    }
}

impl Render for AddonPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window = Some(window.window_handle());
        let (health, view, notices) = {
            let hub = super::global(cx).read(cx);
            let addon = hub.addon(&self.spot.addon);
            let licenses = addon.and_then(|addon| addon.manifest.as_ref().ok()).into_iter().flat_map(|manifest| &manifest.downloads).flat_map(|download| &download.licenses);
            let mut notices: Vec<String> = licenses.filter_map(|license| license.notice.clone()).collect();
            notices.dedup();
            // Once in a window, not in each of its panels.
            let first = self.spot.document.as_deref().and_then(oxide_protocol::addon::document_type).and_then(|kind| {
                addon.and_then(|addon| addon.manifest.as_ref().ok())?.asset(kind)?.panels.first().map(|panel| panel.id == self.spot.panel)
            });
            if !first.unwrap_or(self.dock.is_some()) {
                notices.clear();
            }
            (hub.health(&self.spot.addon), hub.view(&self.spot), notices)
        };
        let silent = (health == Health::NotAnswering).then(|| {
            let (id, name) = (self.spot.addon.clone(), super::global(cx).read(cx).name(&self.spot.addon));
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .bg(rgb(0x3a3320))
                .text_xs()
                .child(div().flex_1().child(trf("{name} is not answering", &[("name", &name)])))
                .child(ui::tool_button("addon-stop", tr("Restart"), false, move |_, _, cx| {
                    let id = id.clone();
                    cx.defer(move |cx| super::restart(&id, cx));
                }))
        });
        let body = match view {
            Some(view) => {
                // The boxes of what is not there any more go away.
                let mut ids = HashSet::new();
                view.walk(&mut |element| {
                    ids.insert(element.id().to_owned());
                    if let Element::SaveAs(save) = element {
                        ids.insert(format!("{}{NAME_OF}", save.id));
                    }
                });
                self.texts.retain(|id, _| ids.contains(id));
                self.held.retain(|id, _| ids.contains(id));
                self.lists.retain(|id, _| ids.contains(id));
                self.timelines.retain(|id, _| ids.contains(id));
                self.previews.retain(|id, _| ids.contains(id));
                self.fields.retain(|id| ids.contains(id));
                let body = self.element(&view, window, cx);
                let whole = fills(&view);
                let body = div().flex_1().min_h(px(0.)).w_full().flex().flex_col().child(body);
                if whole {
                    body.into_any_element()
                } else {
                    div().flex_1().min_h(px(0.)).w_full().child(div().id("addon-body").size_full().overflow_y_scrollbar().child(body.py_2())).into_any_element()
                }
            }
            None => self.state(health, cx),
        };
        // A value held for a moment goes back by itself if no view comes.
        if self.held.values().any(|(_, _, since)| since.elapsed() < HOLD) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HOLD).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        let tracker = self.dock.filter(|_| self.spot.document.is_none()).and_then(super::panel_def).map(|def| crate::panels::bounds_tracker(crate::panels::PanelKind::Addon(def)));
        let bar = super::document::bar(&self.spot, cx);
        let undo = |back: bool| {
            let path = self.spot.document.clone();
            move |cx: &mut Context<Self>| {
                if let Some(path) = path.clone() {
                    cx.defer(move |cx| drop(super::document::step(&path, back, cx)));
                }
            }
        };
        let (undo, redo, path) = (undo(true), undo(false), self.spot.document.clone());
        on_edit_keys(div(), cx, |_: &mut Self, _, _| {})
            .track_focus(&self.focus)
            // In a document they are its own; elsewhere those of the level.
            .when(path.is_some(), |this| {
                this.on_action(cx.listener(move |_, _: &crate::actions::Undo, _, cx| undo(cx)))
                    .on_action(cx.listener(move |_, _: &crate::actions::Redo, _, cx| redo(cx)))
                    .on_action(cx.listener(move |_, _: &crate::actions::SaveScene, _, cx| {
                        if let Some(path) = path.clone() {
                            cx.defer(move |cx| super::document::save(&path, cx));
                        }
                    }))
            })
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .children(tracker)
            .children(bar)
            .children(silent)
            .child(body)
            .when(!notices.is_empty(), |this| {
                this.child(div().flex_none().px_2().py_1().border_t_1().border_color(rgb(ui::BORDER)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(notices.join(" · ")))
            })
            .child(fields::scrub_listeners(cx))
            .children(self.menu.as_ref().map(ContextMenu::render))
            .children(self.picker.as_ref().map(|(picker, at, _)| crate::material::editor::picker_overlay(picker.clone(), *at)))
            .max_w(relative(1.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_chosen_as_in_every_list() {
        let order: Vec<String> = ["a", "b", "c", "d"].map(str::to_owned).to_vec();
        let pick = |chosen: &[&str], row: &str, anchor: Option<&str>, add, range| {
            let chosen: Vec<String> = chosen.iter().map(|id| (*id).to_owned()).collect();
            pick_rows(&order, &chosen, row, anchor.map(str::to_owned).as_ref(), add, range).join("")
        };
        assert_eq!(pick(&["a"], "c", None, false, false), "c");
        assert_eq!(pick(&["d", "a"], "c", None, true, false), "acd");
        assert_eq!(pick(&["a", "c"], "c", None, true, false), "a");
        assert_eq!(pick(&["d"], "b", Some("d"), false, true), "bcd");
        assert_eq!(pick(&["d"], "b", None, false, true), "b");
    }

    #[test]
    fn a_key_runs_the_entry_that_has_it() {
        let entry = |id: &str, key: &str, disabled: &str| view::Action { id: id.into(), key: key.into(), disabled: disabled.into(), ..view::Action::default() };
        let menu = [entry("open", "", ""), entry("copy", "ctrl-d", ""), entry("remove", "delete", ""), entry("rename", "f2", "Only one at a time")];
        let run = |key: &str| menu_key(&menu, &keystroke(key).unwrap());
        assert_eq!(run("delete").as_deref(), Some("remove"));
        assert_eq!(run("ctrl-d").as_deref(), Some("copy"));
        assert_eq!([run("d"), run("shift-delete"), run("f2")], [None, None, None]);
    }
}
