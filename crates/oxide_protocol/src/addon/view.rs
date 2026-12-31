//! What a panel of an add-on shows, as data: a tree of [`Element`]s. The editor draws it in
//! its own style.
//!
//! The elements that the user can touch have an `id`, which stays the same from a view to the
//! next. What the user does comes back as a [`super::PanelEvent`]: the events of each element
//! are in its comment, with their `value`. A gesture that lasts, words that are typed or
//! something that is dragged, always ends with an event that is `done`, also when *Escape*
//! puts everything back.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Element {
    Column(Group),
    Row(Group),
    Section(Section),
    Split(Split),
    /// Takes the room that is left.
    Spacer(Empty),
    Separator(Empty),
    Text(Text),
    Link(Link),
    Image(Image),
    Badge(Badge),
    Notice(Notice),
    Button(Button),
    IconButton(IconButton),
    MenuButton(MenuButton),
    TextInput(TextInput),
    Number(Number),
    Toggle(Toggle),
    Choice(Choice),
    Color(Color),
    Asset(Asset),
    SaveAs(SaveAs),
    List(List),
    Progress(Progress),
    Timeline(Timeline),
    Preview(Preview),
}

macro_rules! element {
    ($($name:ident),+) => {
        $(impl From<$name> for Element {
            fn from(value: $name) -> Self {
                Self::$name(value)
            }
        })+
    };
}

element!(
    Section, Split, Text, Link, Image, Badge, Notice, Button, IconButton, MenuButton, TextInput, Number, Toggle, Choice, Color, Asset, SaveAs, List, Progress,
    Timeline, Preview
);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Group {
    pub children: Vec<Element>,
    /// The elements that do not fit go on the next line (rows).
    #[serde(skip_serializing_if = "is_false")]
    pub wrap: bool,
    /// Takes the room that is left, with a scroll bar of its own (columns).
    #[serde(skip_serializing_if = "is_false")]
    pub scroll: bool,
}

/// A group with a title, that opens and closes. Whether it is open is the editor's to know.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Section {
    pub id: String,
    pub title: String,
    /// Closed the first time.
    #[serde(skip_serializing_if = "is_false")]
    pub closed: bool,
    pub children: Vec<Element>,
}

/// Parts with an edge that can be dragged.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Split {
    pub id: String,
    /// One above the other.
    #[serde(skip_serializing_if = "is_false")]
    pub vertical: bool,
    /// How much of the room each part takes the first time.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sizes: Vec<f32>,
    pub children: Vec<Element>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    #[default]
    Normal,
    Title,
    Dim,
    Code,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Text {
    pub text: String,
    pub style: TextStyle,
}

/// Opens an address in the browser of the user.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Link {
    pub text: String,
    pub url: String,
}

/// A PNG or JPEG file on the disk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Image {
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    pub tooltip: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Badge {
    pub text: String,
    pub kind: Tone,
}

/// What the user must know, and the button that solves it. Event of the action: `click`, from
/// the element with the id of the action.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notice {
    pub kind: Tone,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Action {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// In a menu, the key that does the same while the element has the focus.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// Why it cannot be used now; empty: it can.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub disabled: String,
}

/// Event: `click`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Button {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tooltip: String,
    /// The one that does what the panel is for.
    #[serde(skip_serializing_if = "is_false")]
    pub primary: bool,
    /// Why it cannot be used now, told in the tooltip; empty: it can.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub disabled: String,
}

/// Event: `click`. The tooltip is compulsory.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IconButton {
    pub id: String,
    pub icon: String,
    pub tooltip: String,
    #[serde(skip_serializing_if = "is_false")]
    pub on: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub disabled: String,
}

/// Event: `menu`, `{ "item": id }`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MenuButton {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tooltip: String,
    pub menu: Vec<Action>,
}

/// Events: `change`, the text (`done` when the field is left or Enter is pressed); `submit`,
/// the text, with Enter (Ctrl+Enter when there are several lines).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TextInput {
    pub id: String,
    pub label: String,
    pub value: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub placeholder: String,
    /// More than one: a box with several lines.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<u32>,
    /// What is wrong with it, shown under the field.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tooltip: String,
}

/// Event: `change`, the number.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Number {
    pub id: String,
    pub label: String,
    pub value: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unit: String,
    /// With `min` and `max`.
    #[serde(skip_serializing_if = "is_false")]
    pub slider: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tooltip: String,
}

/// Event: `change`, `true` or `false`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Toggle {
    pub id: String,
    pub label: String,
    pub value: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tooltip: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Option_ {
    pub id: String,
    pub label: String,
}

/// Event: `change`, the id of the option.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub value: String,
    pub options: Vec<Option_>,
    /// Side by side, all in view, instead of in a menu.
    #[serde(skip_serializing_if = "is_false")]
    pub buttons: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tooltip: String,
}

/// Event: `change`, `#rrggbb` (`done` at the end of a drag in the picker).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Color {
    pub id: String,
    pub label: String,
    pub value: String,
}

/// A file of Content. Event: `change`, its path, or an empty text for none.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Asset {
    pub id: String,
    pub label: String,
    pub value: String,
    /// The types it takes, with the keys of `content.list` (`gltf`, `anim_graph`…).
    pub kinds: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub optional: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tooltip: String,
}

/// A place in Content for a new file. Event: `change`, `{ "folder", "name" }`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SaveAs {
    pub id: String,
    pub label: String,
    pub folder: String,
    pub name: String,
    /// Shown after the name: `.glb`.
    pub extension: String,
}

/// Events: `select`, the ids of the rows chosen; `open`, the id (double click); `action`,
/// `{ "row", "item" }`; `menu`, `{ "rows", "item" }`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct List {
    pub id: String,
    pub rows: Vec<ListRow>,
    pub selected: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub multi: bool,
    /// The most it takes, in lines; absent: all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<u32>,
    /// What it says when it has no rows.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub empty: String,
    /// The menu of the right click.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub menu: Vec<Action>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ListRow {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub badges: Vec<Badge>,
    /// Buttons with an icon, at the end of the row: `label` is the tooltip.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
}

/// Event: `cancel`, if it has an id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Progress {
    /// With an id, a button to cancel.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub text: String,
    /// From 0 to 1; absent: not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f32>,
    /// Seconds to the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<f32>,
}

// ---- The timeline --------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeUnit {
    #[default]
    Seconds,
    /// The numbers are still seconds: only the ruler counts frames, at [`Timeline::fps`].
    Frames,
}

/// Segments in time. Events:
///
/// - `select`: the ids chosen;
/// - `resize`: `{ "segment", "start", "length" }`;
/// - `move`: `{ "segment", "start", "track" }`, and with `sequence` also `"index"`, its new place;
/// - `open`: the id (double click); `add`: `{ "after": id or null }`;
/// - `marker`: `{ "marker", "at" }`, for a marker that is dragged;
/// - `menu`: `{ "segments", "item" }`; `seek`: the time, when there is no `clock`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Timeline {
    pub id: String,
    /// The timelines and the previews of a window with the same one play together.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub clock: String,
    pub unit: TimeUnit,
    pub fps: f64,
    /// The segments follow one another, with no holes: moving one changes the order.
    #[serde(skip_serializing_if = "is_false")]
    pub sequence: bool,
    /// A button at the end to add one.
    #[serde(skip_serializing_if = "is_false")]
    pub add: bool,
    /// How long it is; absent: up to the end of the last segment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    pub tracks: Vec<Track>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<TimeMarker>,
    pub selected: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub menu: Vec<Action>,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            id: String::new(),
            clock: String::new(),
            unit: TimeUnit::Seconds,
            fps: 30.0,
            sequence: false,
            add: false,
            length: None,
            tracks: Vec::new(),
            markers: Vec::new(),
            selected: Vec::new(),
            menu: Vec::new(),
        }
    }
}

impl Timeline {
    /// The last second that something takes.
    pub fn end(&self) -> f64 {
        let segments = self.tracks.iter().flat_map(|track| &track.segments).map(|segment| segment.start + segment.length);
        let last = segments.chain(self.markers.iter().map(|marker| marker.at)).fold(0.0, f64::max);
        self.length.unwrap_or(0.0).max(last)
    }

    pub fn segment(&self, id: &str) -> Option<&Segment> {
        self.tracks.iter().flat_map(|track| &track.segments).find(|segment| segment.id == id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Track {
    pub id: String,
    /// Empty: no room on the left for the names.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentState {
    #[default]
    Normal,
    /// What it holds no longer matches what it asks for: a yellow edge.
    Stale,
    /// It holds nothing yet: dashed.
    Empty,
    /// Being made.
    Busy,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Segment {
    pub id: String,
    pub label: String,
    /// Seconds.
    pub start: f64,
    pub length: f64,
    /// The lengths it can take. With neither, its edge cannot be dragged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// The steps of a drag, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap: Option<f64>,
    /// It stays where it is.
    #[serde(skip_serializing_if = "is_false")]
    pub fixed: bool,
    /// Seconds at its start that it shares with the one before.
    #[serde(skip_serializing_if = "is_zero")]
    pub overlap: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    pub state: SegmentState,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub badge: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tooltip: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TimeMarker {
    pub id: String,
    pub at: f64,
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(skip_serializing_if = "is_false")]
    pub fixed: bool,
}

// ---- The preview ---------------------------------------------------------------

/// A character that moves, in the animation studio of the editor. Events:
///
/// - `change`: `{ "marker", "at", "yaw" }`, for a marker that is dragged;
/// - `floor`: `{ "at" }`, a double click on the ground;
/// - `select`: the id of the marker or of the path clicked.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preview {
    pub id: String,
    /// See [`Timeline::clock`].
    #[serde(skip_serializing_if = "String::is_empty")]
    pub clock: String,
    /// An `.oxanim` or a model of Content; empty: the model of the clip.
    pub character: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<PreviewClip>,
    /// The character goes where the clip takes it, instead of staying in the middle.
    #[serde(skip_serializing_if = "is_false")]
    pub travels: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub looping: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<Overlay>,
    /// What it says when there is nothing to show.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub empty: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PreviewClip {
    /// A glTF on the disk, also outside Content.
    pub file: String,
    /// The name of the animation in the file; empty: the first.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// Lines and handles over the image: metres of the clip, Z up, X forward, from where the
/// character starts. On a character of another size they follow its steps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Overlay {
    Path(OverlayPath),
    Marker(OverlayMarker),
}

impl From<OverlayPath> for Overlay {
    fn from(value: OverlayPath) -> Self {
        Self::Path(value)
    }
}

impl From<OverlayMarker> for Overlay {
    fn from(value: OverlayMarker) -> Self {
        Self::Marker(value)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OverlayPath {
    pub id: String,
    pub points: Vec<[f32; 3]>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(skip_serializing_if = "is_false")]
    pub dashed: bool,
    /// Thicker than the others.
    #[serde(skip_serializing_if = "is_false")]
    pub bold: bool,
    /// A notch every so many points; 0: none.
    #[serde(skip_serializing_if = "is_none_u32")]
    pub ticks: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerShape {
    #[default]
    Point,
    /// On the ground, with a ring to turn it.
    Arrow,
    Flag,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerDrag {
    #[default]
    None,
    /// Along the ground.
    Floor,
    /// On itself.
    Turn,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OverlayMarker {
    pub id: String,
    pub shape: MarkerShape,
    pub at: [f32; 3],
    /// Degrees from X, towards Y.
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub yaw: f32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    pub drag: MarkerDrag,
    /// The step of a drag with Shift: degrees, or metres.
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub snap: f32,
    #[serde(skip_serializing_if = "is_false")]
    pub selected: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
}

fn is_false(value: &bool) -> bool {
    !value
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

fn is_zero_f32(value: &f32) -> bool {
    *value == 0.0
}

fn is_none_u32(value: &u32) -> bool {
    *value == 0
}

// ---- Reading and checking ------------------------------------------------------

/// A view deeper than this is a mistake.
const MAX_DEPTH: usize = 40;

impl Element {
    pub fn children(&self) -> &[Element] {
        match self {
            Self::Column(group) | Self::Row(group) => &group.children,
            Self::Section(section) => &section.children,
            Self::Split(split) => &split.children,
            _ => &[],
        }
    }

    /// The id, for those that have one.
    pub fn id(&self) -> &str {
        match self {
            Self::Section(e) => &e.id,
            Self::Split(e) => &e.id,
            Self::Button(e) => &e.id,
            Self::IconButton(e) => &e.id,
            Self::MenuButton(e) => &e.id,
            Self::TextInput(e) => &e.id,
            Self::Number(e) => &e.id,
            Self::Toggle(e) => &e.id,
            Self::Choice(e) => &e.id,
            Self::Color(e) => &e.id,
            Self::Asset(e) => &e.id,
            Self::SaveAs(e) => &e.id,
            Self::List(e) => &e.id,
            Self::Progress(e) => &e.id,
            Self::Timeline(e) => &e.id,
            Self::Preview(e) => &e.id,
            Self::Notice(e) => e.action.as_ref().map_or("", |action| &action.id),
            Self::Column(_) | Self::Row(_) | Self::Spacer(_) | Self::Separator(_) | Self::Text(_) | Self::Link(_) | Self::Image(_) | Self::Badge(_) => "",
        }
    }

    /// All the elements, from the top.
    pub fn walk<'a>(&'a self, visit: &mut dyn FnMut(&'a Element)) {
        visit(self);
        for child in self.children() {
            child.walk(visit);
        }
    }

    pub fn find(&self, id: &str) -> Option<&Element> {
        if !id.is_empty() && self.id() == id {
            return Some(self);
        }
        self.children().iter().find_map(|child| child.find(id))
    }

    /// Reads a view and checks it. The error says which element is wrong, and why.
    pub fn read(value: &Value) -> Result<Self, String> {
        let element = parse(value, "view", 0)?;
        let mut ids = HashSet::new();
        element.check("view", &mut ids)?;
        Ok(element)
    }

    fn check(&self, path: &str, ids: &mut HashSet<String>) -> Result<(), String> {
        let here = |text: String| Err(format!("{path}: {text}"));
        let id = self.id();
        let needs_id = !matches!(
            self,
            Self::Column(_) | Self::Row(_) | Self::Spacer(_) | Self::Separator(_) | Self::Text(_) | Self::Link(_) | Self::Image(_) | Self::Badge(_) | Self::Progress(_)
        ) && !matches!(self, Self::Notice(notice) if notice.action.is_none());
        if needs_id && id.is_empty() {
            return here("it needs an `id`".into());
        }
        if !id.is_empty() && !ids.insert(id.to_owned()) {
            return here(format!("the id \"{id}\" is there twice"));
        }
        let unique = |what: &str, ids: Vec<&str>| {
            let mut seen = HashSet::new();
            match ids.into_iter().find(|id| id.is_empty() || !seen.insert(id.to_owned())) {
                Some("") => Err(format!("{path}: a {what} without id")),
                Some(id) => Err(format!("{path}: the {what} \"{id}\" is there twice")),
                None => Ok(()),
            }
        };
        let finite = |what: &str, numbers: &[f64]| match numbers.iter().all(|number| number.is_finite()) {
            true => Ok(()),
            false => Err(format!("{path}: {what} is not a number")),
        };
        match self {
            Self::IconButton(button) if button.tooltip.trim().is_empty() => return here("a button with only an icon needs a `tooltip`".into()),
            Self::IconButton(button) if button.icon.is_empty() => return here("it needs an `icon`".into()),
            Self::Link(link) if !link.url.starts_with("https://") => return here(format!("the address \"{}\" must start with https://", link.url)),
            Self::Number(number) => {
                finite("`value`", &[number.value])?;
                if let (Some(min), Some(max)) = (number.min, number.max)
                    && min > max
                {
                    return here(format!("`min` {min} is above `max` {max}"));
                }
                if number.slider && (number.min.is_none() || number.max.is_none()) {
                    return here("a slider needs `min` and `max`".into());
                }
                if number.step.is_some_and(|step| step.is_nan() || step <= 0.0) {
                    return here("`step` must be above 0".into());
                }
            }
            Self::Choice(choice) => unique("option", choice.options.iter().map(|option| option.id.as_str()).collect())?,
            Self::MenuButton(button) => unique("item", button.menu.iter().map(|item| item.id.as_str()).collect())?,
            Self::Color(color) if super::color(&color.value).is_none() => return here(format!("\"{}\" is not #rrggbb", color.value)),
            Self::List(list) => {
                unique("row", list.rows.iter().map(|row| row.id.as_str()).collect())?;
                unique("item", list.menu.iter().map(|item| item.id.as_str()).collect())?;
            }
            Self::Timeline(timeline) => {
                unique("track", timeline.tracks.iter().map(|track| track.id.as_str()).collect())?;
                unique("segment", timeline.tracks.iter().flat_map(|track| &track.segments).map(|segment| segment.id.as_str()).collect())?;
                unique("marker", timeline.markers.iter().map(|marker| marker.id.as_str()).collect())?;
                unique("item", timeline.menu.iter().map(|item| item.id.as_str()).collect())?;
                if timeline.fps.is_nan() || timeline.fps <= 0.0 {
                    return here("`fps` must be above 0".into());
                }
                for segment in timeline.tracks.iter().flat_map(|track| &track.segments) {
                    finite(&format!("the time of \"{}\"", segment.id), &[segment.start, segment.length, segment.overlap])?;
                    if segment.length < 0.0 || segment.start < 0.0 {
                        return here(format!("the segment \"{}\" starts or lasts less than 0", segment.id));
                    }
                }
            }
            Self::Preview(preview) => {
                let ids = preview.overlays.iter().map(|overlay| match overlay {
                    Overlay::Path(path) => path.id.as_str(),
                    Overlay::Marker(marker) => marker.id.as_str(),
                });
                unique("overlay", ids.collect())?;
                for overlay in &preview.overlays {
                    let points: Vec<f64> = match overlay {
                        Overlay::Path(path) => path.points.iter().flatten().map(|number| f64::from(*number)).collect(),
                        Overlay::Marker(marker) => marker.at.iter().chain([&marker.yaw]).map(|number| f64::from(*number)).collect(),
                    };
                    finite("a point of the overlays", &points)?;
                }
            }
            _ => {}
        }
        for (index, child) in self.children().iter().enumerate() {
            child.check(&place(path, index, child.id()), ids)?;
        }
        Ok(())
    }

    /// The view as `addon.view` gives it to an agent: the same, with the kind of element first.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

fn place(path: &str, index: usize, id: &str) -> String {
    if id.is_empty() { format!("{path}[{index}]") } else { format!("{path}[{index}] \"{id}\"") }
}

/// Serde says what is wrong but not where, in a tree: the first element wrong is looked for
/// from the inside.
fn parse(value: &Value, path: &str, depth: usize) -> Result<Element, String> {
    if depth > MAX_DEPTH {
        return Err(format!("{path}: too many elements one inside the other"));
    }
    let children = value.get("children").and_then(Value::as_array);
    let mut read = Vec::new();
    for (index, child) in children.into_iter().flatten().enumerate() {
        let id = child.get("id").and_then(Value::as_str).unwrap_or_default();
        read.push(parse(child, &place(path, index, id), depth + 1)?);
    }
    // The children are read already: the element alone, then they go back in.
    let mut alone = value.clone();
    if children.is_some() {
        alone["children"] = json!([]);
    }
    let mut element: Element = serde_json::from_value(alone).map_err(|error| format!("{path}: {error}"))?;
    match &mut element {
        Element::Column(group) | Element::Row(group) => group.children = read,
        Element::Section(section) => section.children = read,
        Element::Split(split) => split.children = read,
        _ => {}
    }
    Ok(element)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_of_the_docs_is_read() {
        let view = json!({"type":"column","children":[
          {"type":"notice","kind":"warning","text":"The take no longer matches the prompt.","action":{"id":"regenerate","label":"Generate Again"}},
          {"type":"text_input","id":"prompt","label":"Prompt","value":"a tired walk","lines":3,"placeholder":"What does the character do?"},
          {"type":"number","id":"seconds","label":"Duration","value":5,"min":1,"max":10,"step":0.1,"unit":"s","slider":true},
          {"type":"row","children":[
            {"type":"button","id":"generate","label":"Generate","icon":"generate","primary":true,"tooltip":"About 4 s on this machine"},
            {"type":"toggle","id":"loop","label":"Loop","value":true}]}]});
        let element = Element::read(&view).unwrap();
        assert!(matches!(element.find("loop"), Some(Element::Toggle(Toggle { value: true, .. }))));
        assert!(matches!(element.find("regenerate"), Some(Element::Notice(_))));
        assert_eq!(Element::read(&element.to_value()), Ok(element));
    }

    #[test]
    fn an_error_says_where() {
        let wrong = |child: Value| Element::read(&json!({"type":"column","children":[{"type":"text","text":"a"},{"type":"row","children":[child]}]})).unwrap_err();
        assert!(wrong(json!({"type":"buton","id":"a"})).starts_with("view[1][0] \"a\": unknown variant `buton`"));
        assert!(wrong(json!({"type":"button","id":"a","lable":"b"})).contains("unknown field `lable`"));
        assert!(wrong(json!({"type":"button","label":"b"})).contains("view[1][0]: it needs an `id`"));
        assert!(wrong(json!({"type":"icon_button","id":"a","icon":"x"})).contains("needs a `tooltip`"));
        assert!(wrong(json!({"type":"number","id":"a","value":1,"slider":true})).contains("needs `min` and `max`"));
        assert!(wrong(json!({"type":"link","text":"a","url":"file:///c:/"})).contains("https://"));
        assert!(wrong(json!({"type":"timeline","id":"t","tracks":[{"id":"a","segments":[{"id":"s"},{"id":"s"}]}]})).contains("segment \"s\" is there twice"));
        assert!(wrong(json!({"type":"preview","id":"p","overlays":[{"type":"marker","id":"","at":[0,0,0]}]})).contains("without id"));
    }

    #[test]
    fn an_id_is_there_once() {
        let error = Element::read(&json!({"type":"column","children":[{"type":"toggle","id":"a"},{"type":"button","id":"a"}]})).unwrap_err();
        assert!(error.contains("view[1] \"a\": the id \"a\" is there twice"), "{error}");
    }

    #[test]
    fn a_view_with_no_bottom_is_refused() {
        let mut view = json!({"type":"text","text":"a"});
        for _ in 0..60 {
            view = json!({"type":"column","children":[view]});
        }
        assert!(Element::read(&view).unwrap_err().contains("too many"));
    }

    #[test]
    fn a_timeline_ends_with_its_last_segment() {
        let timeline: Timeline = serde_json::from_value(json!({"id":"t","length":3,"tracks":[{"id":"a","segments":[{"id":"s","start":2,"length":4}]}]})).unwrap();
        assert_eq!(timeline.end(), 6.0);
        assert_eq!(timeline.segment("s").map(|segment| segment.length), Some(4.0));
    }
}
