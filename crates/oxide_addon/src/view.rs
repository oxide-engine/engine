//! The views, written short. What is not here is in [`crate::elements`], whose types have a
//! default for everything: `Element::from(Button { primary: true, ..button("go", "Go") })`.

use oxide_protocol::addon::view::*;

pub fn column(children: impl IntoIterator<Item = Element>) -> Element {
    Element::Column(Group { children: children.into_iter().collect(), ..Group::default() })
}

/// A column that takes the room that is left, with its scroll bar.
pub fn scroll(children: impl IntoIterator<Item = Element>) -> Element {
    Element::Column(Group { children: children.into_iter().collect(), scroll: true, ..Group::default() })
}

pub fn row(children: impl IntoIterator<Item = Element>) -> Element {
    Element::Row(Group { children: children.into_iter().collect(), ..Group::default() })
}

pub fn section(id: &str, title: &str, children: impl IntoIterator<Item = Element>) -> Element {
    Section { id: id.into(), title: title.into(), closed: false, children: children.into_iter().collect() }.into()
}

pub fn spacer() -> Element {
    Element::Spacer(Empty {})
}

pub fn separator() -> Element {
    Element::Separator(Empty {})
}

pub fn text(text: impl Into<String>) -> Element {
    Text { text: text.into(), style: TextStyle::Normal }.into()
}

pub fn title(text: impl Into<String>) -> Element {
    Text { text: text.into(), style: TextStyle::Title }.into()
}

pub fn dim(text: impl Into<String>) -> Element {
    Text { text: text.into(), style: TextStyle::Dim }.into()
}

pub fn badge(text: impl Into<String>, kind: Tone) -> Element {
    Badge { text: text.into(), kind }.into()
}

pub fn notice(kind: Tone, text: impl Into<String>) -> Notice {
    Notice { kind, text: text.into(), action: None }
}

pub fn action(id: &str, label: &str) -> Action {
    Action { id: id.into(), label: label.into(), ..Action::default() }
}

pub fn button(id: &str, label: &str) -> Element {
    Button { id: id.into(), label: label.into(), ..Button::default() }.into()
}

/// The button of what the panel is for.
pub fn primary(id: &str, label: &str, icon: &str) -> Element {
    Button { id: id.into(), label: label.into(), icon: icon.into(), primary: true, ..Button::default() }.into()
}

pub fn icon_button(id: &str, icon: &str, tooltip: &str) -> Element {
    IconButton { id: id.into(), icon: icon.into(), tooltip: tooltip.into(), ..IconButton::default() }.into()
}

pub fn text_input(id: &str, label: &str, value: impl Into<String>) -> TextInput {
    TextInput { id: id.into(), label: label.into(), value: value.into(), ..TextInput::default() }
}

pub fn slider(id: &str, label: &str, value: f64, range: std::ops::RangeInclusive<f64>, step: f64, unit: &str) -> Element {
    Number {
        id: id.into(),
        label: label.into(),
        value,
        min: Some(*range.start()),
        max: Some(*range.end()),
        step: Some(step),
        unit: unit.into(),
        slider: true,
        tooltip: String::new(),
    }
    .into()
}

pub fn toggle(id: &str, label: &str, value: bool) -> Element {
    Toggle { id: id.into(), label: label.into(), value, tooltip: String::new() }.into()
}

/// `options`: the id and the label of each.
pub fn choice(id: &str, label: &str, value: &str, options: &[(&str, &str)]) -> Element {
    let options = options.iter().map(|(id, label)| Option_ { id: (*id).into(), label: (*label).into() }).collect();
    Choice { id: id.into(), label: label.into(), value: value.into(), options, ..Choice::default() }.into()
}

pub fn asset(id: &str, label: &str, value: &str, kinds: &[&str]) -> Element {
    Asset { id: id.into(), label: label.into(), value: value.into(), kinds: kinds.iter().map(|kind| (*kind).into()).collect(), ..Asset::default() }.into()
}
