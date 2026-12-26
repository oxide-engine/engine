//! Game UI: the format of the Content files and the `oxide.ui.*` BRP methods.
//!
//! - `.oxui` ([`UiDocument`]): a tree of widgets with styles, bindings to the
//!   game data and actions;
//! - `.oxtheme` ([`Theme`]): colors, fonts, sizes and reusable style classes;
//! - `.oxloc` ([`StringTable`]): the strings of one language.
//!
//! They are RON. The model lives here, without Bevy, because both the game
//! (`oxide_ui`, which turns it into `bevy_ui` nodes) and the editor (UI Editor,
//! which reads and writes the files) use it. The format is described in `docs/ui.md`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const UI_EXTENSION: &str = "oxui";
pub const THEME_EXTENSION: &str = "oxtheme";
pub const LOCALE_EXTENSION: &str = "oxloc";

/// A `.oxui` document.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UiDocument {
    /// Theme (`.oxtheme` in the Content). Without it, the default Oxide theme.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Style classes of the document: they are added to (and win over) those of the theme.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub styles: BTreeMap<String, Style>,
    /// Actions of the "back" key (Esc, gamepad B) when this
    /// document is the active screen. Empty: closes the screen if it was
    /// opened from another one, otherwise nothing.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on_back: Vec<UiAction>,
    /// Actions run when the screen opens (for example `RefreshSaves`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on_open: Vec<UiAction>,
    pub root: Widget,
}

impl UiDocument {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron::Options::default()
            .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
            .from_str(text)
            .map_err(|err| err.to_string())
    }

    /// Readable RON, with the default fields omitted.
    pub fn to_ron(&self) -> String {
        to_ron(self)
    }

    /// The widget at address `path` (child indices starting from the root).
    pub fn widget(&self, path: &[usize]) -> Option<&Widget> {
        path.iter().try_fold(&self.root, |widget, &index| widget.children.get(index))
    }

    pub fn widget_mut(&mut self, path: &[usize]) -> Option<&mut Widget> {
        path.iter().try_fold(&mut self.root, |widget, &index| widget.children.get_mut(index))
    }

    /// The address of the first widget with this `id` (pre-order visit).
    pub fn find(&self, id: &str) -> Option<Vec<usize>> {
        fn walk(widget: &Widget, id: &str, path: &mut Vec<usize>) -> bool {
            if widget.id == id {
                return true;
            }
            for (index, child) in widget.children.iter().enumerate() {
                path.push(index);
                if walk(child, id, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
        let mut path = Vec::new();
        walk(&self.root, id, &mut path).then_some(path)
    }

    /// All the widgets in pre-order, with address and depth.
    pub fn flatten(&self) -> Vec<(Vec<usize>, &Widget)> {
        fn walk<'a>(widget: &'a Widget, path: &mut Vec<usize>, out: &mut Vec<(Vec<usize>, &'a Widget)>) {
            out.push((path.clone(), widget));
            for (index, child) in widget.children.iter().enumerate() {
                path.push(index);
                walk(child, path, out);
                path.pop();
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &mut Vec::new(), &mut out);
        out
    }
}

/// Edits of the document (UI Editor, control API `ui.*`). The addresses
/// are those of [`UiDocument::widget`].
impl UiDocument {
    /// Inserts `widget` among the children of `parent` (at the end with `None`).
    /// Returns the address of the new widget.
    pub fn insert(&mut self, parent: &[usize], index: Option<usize>, widget: Widget) -> Result<Vec<usize>, String> {
        let parent_widget = self.widget_mut(parent).ok_or("no widget at the parent path")?;
        let index = index.unwrap_or(parent_widget.children.len()).min(parent_widget.children.len());
        parent_widget.children.insert(index, widget);
        let mut path = parent.to_vec();
        path.push(index);
        Ok(path)
    }

    /// Removes a widget (not the root).
    pub fn remove(&mut self, path: &[usize]) -> Result<Widget, String> {
        let (index, parent) = path.split_last().ok_or("the root cannot be removed")?;
        let parent = self.widget_mut(parent).ok_or("no widget at that path")?;
        if *index >= parent.children.len() {
            return Err("no widget at that path".into());
        }
        Ok(parent.children.remove(*index))
    }

    /// Moves a widget under `new_parent`, at position `index` (counted
    /// after removing it). Returns the new address.
    pub fn move_to(&mut self, path: &[usize], new_parent: &[usize], index: usize) -> Result<Vec<usize>, String> {
        if new_parent.starts_with(path) {
            return Err("a widget cannot move inside itself".into());
        }
        let widget = self.remove(path)?;
        // Once it is removed, the addresses of the following siblings shift.
        let mut parent = new_parent.to_vec();
        if let Some((last, prefix)) = path.split_last()
            && parent.len() > prefix.len()
            && parent.starts_with(prefix)
            && parent[prefix.len()] > *last
        {
            parent[prefix.len()] -= 1;
        }
        match self.insert(&parent, Some(index), widget.clone()) {
            Ok(path) => Ok(path),
            Err(err) => {
                // Put it back where it was.
                let (last, prefix) = path.split_last().expect("not the root");
                self.widget_mut(prefix).expect("parent").children.insert(*last, widget);
                Err(err)
            }
        }
    }

    /// Moves a widget among its siblings by `delta` positions.
    pub fn move_by(&mut self, path: &[usize], delta: isize) -> Result<Vec<usize>, String> {
        let (index, parent) = path.split_last().ok_or("the root cannot move")?;
        let count = self.widget(parent).ok_or("no widget at that path")?.children.len();
        let target = (*index as isize + delta).clamp(0, count as isize - 1) as usize;
        let parent = parent.to_vec();
        self.move_to(path, &parent, target)
    }

    /// A field of the widget as JSON: `"id"`, `"class"`, `"style.background"`,
    /// `"kind"` (the name of the class of the type), `"kind.text"` (parameter of the
    /// type), `"bind"`, `"on_click"`...
    pub fn get_field(&self, path: &[usize], field: &str) -> Result<serde_json::Value, String> {
        let widget = self.widget(path).ok_or("no widget at that path")?;
        if field == "kind" {
            return Ok(serde_json::Value::String(widget.kind.class().to_owned()));
        }
        let value = widget_json(widget)?;
        let mut current = &value;
        for part in field_parts(field, widget) {
            current = current.get(&part).unwrap_or(&serde_json::Value::Null);
        }
        Ok(current.clone())
    }

    /// Writes a field (see [`get_field`](Self::get_field)); `null` removes
    /// it. `"kind"` with the name of a class changes the type (default
    /// parameters; children and the rest stay).
    pub fn set_field(&mut self, path: &[usize], field: &str, value: serde_json::Value) -> Result<(), String> {
        let widget = self.widget_mut(path).ok_or("no widget at that path")?;
        if field == "kind" {
            let class = value.as_str().ok_or("kind: expected a widget type name (button, text...)")?;
            let kind = WidgetKind::from_class(class).ok_or_else(|| format!("unknown widget type {class:?}"))?;
            widget.kind = kind;
            return Ok(());
        }
        let mut json = widget_json(widget)?;
        let parts = field_parts(field, widget);
        let (last, prefix) = parts.split_last().ok_or("empty field")?;
        let mut current = &mut json;
        for part in prefix {
            if !current.get(part).is_some_and(serde_json::Value::is_object) {
                current[part.as_str()] = serde_json::Value::Object(Default::default());
            }
            current = current.get_mut(part).expect("just set");
        }
        let object = current.as_object_mut().ok_or_else(|| format!("{field}: not an object"))?;
        if value.is_null() {
            object.remove(last);
        } else {
            object.insert(last.clone(), value);
        }
        let updated: Widget = serde_json::from_value(json).map_err(|err| format!("{field}: {err}"))?;
        *widget = updated;
        Ok(())
    }
}

fn widget_json(widget: &Widget) -> Result<serde_json::Value, String> {
    serde_json::to_value(widget).map_err(|err| err.to_string())
}

/// `"kind.text"` → `["kind", "Button", "text"]`; the other fields by dots.
fn field_parts(field: &str, widget: &Widget) -> Vec<String> {
    let mut parts: Vec<String> = field.split('.').map(str::to_owned).collect();
    if parts.first().map(String::as_str) == Some("kind") && parts.len() > 1 {
        let variant = serde_json::to_value(&widget.kind)
            .ok()
            .and_then(|v| v.as_object().and_then(|o| o.keys().next().cloned()))
            .unwrap_or_default();
        parts.insert(1, variant);
    }
    parts
}

/// `"0/2/1"` → `[0, 2, 1]`; `""` is the root.
pub fn parse_widget_path(text: &str) -> Option<Vec<usize>> {
    let text = text.trim().trim_matches('/');
    if text.is_empty() {
        return Some(Vec::new());
    }
    text.split('/').map(|part| part.trim().parse().ok()).collect()
}

pub fn format_widget_path(path: &[usize]) -> String {
    path.iter().map(usize::to_string).collect::<Vec<_>>().join("/")
}

fn to_ron<T: Serialize>(value: &T) -> String {
    let config = ron::ser::PrettyConfig::new()
        .indentor("    ".to_owned())
        .struct_names(false)
        .separate_tuple_members(false)
        .enumerate_arrays(false)
        .compact_arrays(true);
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .to_string_pretty(value, config)
        .unwrap_or_default()
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// A widget and its children.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Widget {
    /// Name of the widget: used to find it (`oxide.ui.click`, game
    /// code, editor). It does not have to be unique.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub kind: WidgetKind,
    /// Style classes, in increasing order of priority. Every widget also has,
    /// before all of them, the class of its type (`button`, `text`, `slider`...).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub class: Vec<String>,
    /// Inline style: wins over all the classes.
    #[serde(skip_serializing_if = "is_default")]
    pub style: Style,
    /// Links to the game data.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bind: Vec<Binding>,
    /// Buttons, list entries, keys: on click (or keyboard and gamepad confirm).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on_click: Vec<UiAction>,
    /// Toggles, sliders, text fields, dropdowns, tabs: when the value changes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on_change: Vec<UiAction>,
    /// Takes the focus when the screen opens.
    #[serde(skip_serializing_if = "is_default")]
    pub focus: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Widget>,
}

impl Widget {
    pub fn new(kind: WidgetKind) -> Self {
        Self { kind, ..Default::default() }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn with_children(mut self, children: impl IntoIterator<Item = Widget>) -> Self {
        self.children.extend(children);
        self
    }
}

/// The kind of widget with its parameters.
///
/// Texts that start with `@` are keys of the string tables
/// (`"@menu.play"`); the others are shown as they are.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub enum WidgetKind {
    /// Container: flex or grid according to the style.
    #[default]
    Panel,
    Text {
        #[serde(default)]
        text: String,
    },
    /// Image from the Content. `slice` (borders in pixels of the image:
    /// left, right, top, bottom) makes it 9-slice.
    Image {
        #[serde(default)]
        image: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slice: Option<[f32; 4]>,
    },
    Button {
        #[serde(default)]
        text: String,
    },
    /// Checkbox; the value is a `bool`.
    Toggle {
        #[serde(default)]
        text: String,
    },
    Slider {
        #[serde(default)]
        min: f32,
        #[serde(default = "one")]
        max: f32,
        /// 0: continuous.
        #[serde(default)]
        step: f32,
    },
    ProgressBar {
        #[serde(default)]
        min: f32,
        #[serde(default = "one")]
        max: f32,
    },
    TextField {
        #[serde(default)]
        placeholder: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_length: Option<usize>,
    },
    /// Scrolling list. With `source` (path of a list in the game data,
    /// for example `"SaveStatus.slots"`) the first child is the template
    /// repeated for each element; in its bindings `item` is the element.
    /// Without it, the children are the entries.
    List {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        source: String,
        #[serde(default = "yes")]
        scroll: bool,
    },
    /// Choice among options. The value is the `value` of the chosen option. With
    /// `source` the options come from the game: `"@languages"`,
    /// `"@resolutions"`, `"@quality"`.
    Dropdown {
        #[serde(default)]
        options: Vec<DropdownOption>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        source: String,
    },
    /// Tabs: `tabs` are the labels, the children the pages (in the same
    /// order). The value is the index of the open tab.
    Tabs {
        #[serde(default)]
        tabs: Vec<String>,
    },
    /// Window with a title bar, draggable; the X closes the screen.
    Window {
        #[serde(default)]
        title: String,
        #[serde(default = "yes")]
        closable: bool,
        #[serde(default = "yes")]
        draggable: bool,
    },
    /// Key of an input action: shows the binding and on click waits for the
    /// new key (remapping, saved in the player's bindings).
    KeyBinding {
        #[serde(default)]
        action: String,
        #[serde(default)]
        slot: usize,
    },
}

fn one() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

impl WidgetKind {
    /// Name of the implicit class of the type (`button`, `text`, ...).
    pub fn class(&self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::Text { .. } => "text",
            Self::Image { .. } => "image",
            Self::Button { .. } => "button",
            Self::Toggle { .. } => "toggle",
            Self::Slider { .. } => "slider",
            Self::ProgressBar { .. } => "progress_bar",
            Self::TextField { .. } => "text_field",
            Self::List { .. } => "list",
            Self::Dropdown { .. } => "dropdown",
            Self::Tabs { .. } => "tabs",
            Self::Window { .. } => "window",
            Self::KeyBinding { .. } => "key_binding",
        }
    }

    /// All the kinds, with the default parameters (for the editor's "Add" menu).
    pub fn all() -> Vec<WidgetKind> {
        vec![
            Self::Panel,
            Self::Text { text: "Text".into() },
            Self::Image { image: String::new(), slice: None },
            Self::Button { text: "Button".into() },
            Self::Toggle { text: "Toggle".into() },
            Self::Slider { min: 0.0, max: 1.0, step: 0.0 },
            Self::ProgressBar { min: 0.0, max: 1.0 },
            Self::TextField { placeholder: String::new(), max_length: None },
            Self::List { source: String::new(), scroll: true },
            Self::Dropdown { options: Vec::new(), source: String::new() },
            Self::Tabs { tabs: vec!["Tab".into()] },
            Self::Window { title: "Window".into(), closable: true, draggable: true },
            Self::KeyBinding { action: String::new(), slot: 0 },
        ]
    }

    /// A kind from the name of its class (`"button"`), with the default parameters.
    pub fn from_class(name: &str) -> Option<WidgetKind> {
        Self::all().into_iter().find(|kind| kind.class() == name)
    }

    /// The widgets that can be activated or adjusted with keyboard and gamepad.
    pub fn is_focusable(&self) -> bool {
        matches!(
            self,
            Self::Button { .. }
                | Self::Toggle { .. }
                | Self::Slider { .. }
                | Self::TextField { .. }
                | Self::Dropdown { .. }
                | Self::KeyBinding { .. }
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct DropdownOption {
    pub value: String,
    /// Text shown (also `@key`); empty: the value.
    pub text: String,
}

/// Link between a piece of game data and a property of the widget.
///
/// Paths (`path`):
/// - `Type.field.sub` — a resource, by short name (`MatchState.score`) or
///   full name of the type; the fields follow the syntax of Bevy's reflection
///   paths (`.0`, `[2]`);
/// - `self:Type.field` — a component of the entity of the UI root or of the
///   first ancestor that has it (health bars over the enemies);
/// - `player:Type.field` — a component of who plays at this machine
///   (`player:PlayerState.lives_left`) or of the character they move
///   (`player:Health.current`): on every machine its own;
/// - `#Name:Type.field` — a component of the entity with that `Name`;
/// - `item.field` or `item` — the list element (inside `List` templates).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Binding {
    pub to: BindTarget,
    pub path: String,
    /// Two-way: the widget writes the value into the game when it changes.
    #[serde(skip_serializing_if = "is_default")]
    pub write: bool,
    /// For `Text`: template with `{}` (the value, also `{:.1}`) and
    /// `{Other.path}`; it can be a `@key` of the string table.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// For `Visible`/`Enabled`/`Checked`: true if the value (as text) is
    /// equal to this. Without it, the "truth" of the value applies (non-zero, non-
    /// empty, `true`, `Some`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    /// Inverts the condition.
    #[serde(skip_serializing_if = "is_default")]
    pub not: bool,
}

/// The widget property driven by a [`Binding`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum BindTarget {
    /// The value of the widget: slider, bar, toggle, text field, dropdown,
    /// open tab; for texts it is like `Text`.
    #[default]
    Value,
    /// The text (texts, labels of buttons and toggles).
    Text,
    Visible,
    Enabled,
    /// Maximum of sliders and bars.
    Max,
    /// Image (path in the Content).
    Image,
    /// Background color (`"#rrggbb"` or theme name).
    Background,
    /// Text color.
    Color,
    /// Where it is across its parent, from 0 to 1 (`left`): a mark on a bar.
    Left,
}

/// What happens on a click or a value change. In text parameters
/// `{item.field}` is replaced with the field of the list element.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum UiAction {
    /// Flow of the gameplay framework (`GameFlow`).
    StartMatch,
    Pause,
    Resume,
    TogglePause,
    ToMenu,
    /// Saving and loading a slot.
    Save(String),
    Load(String),
    /// Saves into a new slot (`save_1`, `save_2`, ...).
    SaveNew,
    /// Deletes a slot.
    Delete(String),
    /// Rereads the list of saves (`SaveStatus.slots`).
    RefreshSaves,
    /// Opens another `.oxui` screen on top of this one (which is hidden).
    Open(String),
    /// Closes this screen and goes back to the one that opened it.
    Close,
    /// Writes a value into a data path (like a binding).
    Set { path: String, value: String },
    /// Inverts a `bool` of the data.
    Toggle(String),
    /// Remaps an input action: waits for the next key.
    Rebind { action: String, slot: usize },
    /// Resets all the input bindings to the game's values.
    ResetBindings,
    /// Presses and releases an input action (`InjectedInput::tap`).
    Tap(String),
    /// Changes the language of the game.
    SetLanguage(String),
    /// Saves the player's settings (`GameSettings`) to disk.
    SaveSettings,
    /// Message for the game code (`UiEvent` of `oxide_ui`).
    Event(String),
    /// Closes the game.
    Quit,
}

/// Style of a widget. All the fields are optional: the missing ones
/// take the value of the previous classes or the default one.
///
/// - **Sizes** (`width`, `left`, `gap`...): text as in CSS: `"12px"`,
///   `"50%"`, `"10vw"`, `"10vh"`, `"auto"`, or `"$name"` for a size of the theme.
///   `padding`, `margin` and `border` accept 1, 2 or 4 values (`"8px 16px"`).
/// - **Colors**: `"#rgb"`, `"#rrggbb"`, `"#rrggbbaa"`, `"transparent"` or the
///   name of a theme color.
/// - **States**: `hover`, `pressed`, `focus`, `disabled`, `checked` are styles
///   that are layered on top when the widget is in that state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Style {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<Display>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrap: Option<bool>,
    /// Alignment along the main axis (`justify-content`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub justify: Option<Align>,
    /// Alignment of the children on the cross axis (`align-items`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align_self: Option<Align>,
    /// Space between the children: `"8px"` or `"rows columns"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_width: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_height: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_width: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_height: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grow: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shrink: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    /// Grid columns: `"1fr 2fr 120px auto"`, `"repeat(3, 1fr)"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<String>,
    /// Place in the grid: `"2"`, `"span 2"`, `"1 / 3"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overflow: Option<Overflow>,
    /// Draw order among siblings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub z: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    /// Corner radius: `"6px"` or 4 values (top-left, top-right, bottom-right, bottom-left).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<String>,
    /// Outline (focus ring): color; the thickness is `outline_width`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline_width: Option<String>,
    /// Text color (and tint of images).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Name of a theme font or path of a `.ttf`/`.otf` in the Content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_align: Option<TextAlign>,
    /// Fill color of sliders, bars, check mark of toggles.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    /// Color of the track of sliders and bars.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hover: Option<Box<Style>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pressed: Option<Box<Style>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Box<Style>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<Box<Style>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<Box<Style>>,
}

macro_rules! merge_fields {
    ($self:ident, $other:ident; $($field:ident),*) => {
        $( if $other.$field.is_some() { $self.$field = $other.$field.clone(); } )*
    };
}

impl Style {
    /// Layers `other` on top: its present fields win. The states are
    /// merged in turn.
    pub fn merge(&mut self, other: &Style) {
        merge_fields!(self, other; display, direction, wrap, justify, align, align_self, gap, width, height,
            min_width, min_height, max_width, max_height, padding, margin, border, position, left, right, top,
            bottom, grow, shrink, basis, columns, rows, column, row, overflow, z, background, border_color, radius,
            outline, outline_width, color, font, font_size, text_align, accent, track);
        for (mine, theirs) in [
            (&mut self.hover, &other.hover),
            (&mut self.pressed, &other.pressed),
            (&mut self.focus, &other.focus),
            (&mut self.disabled, &other.disabled),
            (&mut self.checked, &other.checked),
        ] {
            if let Some(theirs) = theirs {
                match mine {
                    Some(mine) => mine.merge(theirs),
                    None => *mine = Some(theirs.clone()),
                }
            }
        }
    }

    /// The style without the states.
    pub fn base(&self) -> Style {
        Style { hover: None, pressed: None, focus: None, disabled: None, checked: None, ..self.clone() }
    }

    /// The effective style in the given state: base, then checked, focus, hover,
    /// pressed, disabled.
    pub fn resolve(&self, state: WidgetState) -> Style {
        let mut out = self.base();
        let layers = [
            (state.checked, &self.checked),
            (state.focused, &self.focus),
            (state.hovered, &self.hover),
            (state.pressed, &self.pressed),
            (state.disabled, &self.disabled),
        ];
        for (active, layer) in layers {
            if active && let Some(layer) = layer {
                out.merge(&layer.base());
            }
        }
        out
    }

    /// The names of the fields (without the states), for the editor's inspector.
    pub fn field_names() -> &'static [&'static str] {
        &[
            "display", "direction", "wrap", "justify", "align", "align_self", "gap", "width", "height", "min_width",
            "min_height", "max_width", "max_height", "padding", "margin", "border", "position", "left", "right", "top",
            "bottom", "grow", "shrink", "basis", "columns", "rows", "column", "row", "overflow", "z", "background",
            "border_color", "radius", "outline", "outline_width", "color", "font", "font_size", "text_align", "accent",
            "track",
        ]
    }
}

/// The states of a widget that change the style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct WidgetState {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub disabled: bool,
    pub checked: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Display {
    Flex,
    Grid,
    None,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Direction {
    Row,
    Column,
    RowReverse,
    ColumnReverse,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Align {
    Start,
    End,
    Center,
    Stretch,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Baseline,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Position {
    Relative,
    Absolute,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Clip,
    /// Scrolls vertically.
    Scroll,
    ScrollX,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// A `.oxtheme` theme.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Theme {
    /// Name → color (`"#rrggbb"`); styles use them by name.
    pub colors: BTreeMap<String, String>,
    /// Name → font of the Content (`.ttf`/`.otf`). `"default"` is the font of
    /// texts without `font`.
    pub fonts: BTreeMap<String, String>,
    /// Name → size in pixels, used in styles as `"$name"`.
    pub sizes: BTreeMap<String, f32>,
    /// Style classes. Those named after a type (`button`, `slider`...)
    /// apply to all the widgets of that type.
    pub styles: BTreeMap<String, Style>,
}

impl Theme {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron::Options::default()
            .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
            .from_str(text)
            .map_err(|err| err.to_string())
    }

    pub fn to_ron(&self) -> String {
        to_ron(self)
    }

    /// Layers `other` on top (its entries win).
    pub fn merge(&mut self, other: &Theme) {
        self.colors.extend(other.colors.clone());
        self.fonts.extend(other.fonts.clone());
        self.sizes.extend(other.sizes.clone());
        for (name, style) in &other.styles {
            self.styles.entry(name.clone()).or_default().merge(style);
        }
    }
}

/// The strings of one language (`.oxloc`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct StringTable {
    /// Language code (`"en"`, `"it"`).
    pub language: String,
    /// Name of the language in the language itself (`"Italiano"`).
    pub name: String,
    pub strings: BTreeMap<String, String>,
}

impl StringTable {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron::from_str(text).map_err(|err| err.to_string())
    }

    pub fn to_ron(&self) -> String {
        to_ron(self)
    }
}

/// BRP methods of the UI (game side). They exist in games with the `ui` feature
/// of `oxide_runtime` (on by default).
pub mod methods {
    /// No parameters. Active UI roots, screens, language, scale.
    pub const UI_ROOTS: &str = "oxide.ui.roots";
    /// Parameters: [`super::UiTreeQuery`]. Widgets of a root with id,
    /// address, kind, rectangle on the screen, value and state.
    pub const UI_TREE: &str = "oxide.ui.tree";
    /// Parameters: [`super::UiPreview`]. Shows a document as a preview over
    /// the game (UI Editor); `{"path": null}` removes it.
    pub const UI_PREVIEW: &str = "oxide.ui.preview";
    /// Parameters: [`super::UiPick`]. The widget of the preview under the point.
    pub const UI_PICK: &str = "oxide.ui.pick";
    /// No parameters. The widget clicked in the preview since the last time
    /// ([`super::UiPreviewPoll`]).
    pub const UI_POLL: &str = "oxide.ui.poll";
    /// Optional parameters: [`super::UiLanguage`]. Current language and available
    /// languages; with `language` it changes it.
    pub const UI_LANGUAGE: &str = "oxide.ui.language";
    /// Parameters: [`super::UiOpen`]. Opens a `.oxui` screen.
    pub const UI_OPEN: &str = "oxide.ui.open";
    /// No parameters. Closes the topmost screen.
    pub const UI_CLOSE: &str = "oxide.ui.close";
    /// Parameters: [`super::UiWidgetRef`]. Clicks (activates) a widget.
    pub const UI_CLICK: &str = "oxide.ui.click";
    /// Parameters: [`super::UiNavigate`]. Simulated navigation input.
    pub const UI_NAVIGATE: &str = "oxide.ui.navigate";
    /// The player's settings (`GameSettings`). Optional parameters: `{ "set"?: { … }, "save"?: bool }`,
    /// where `set` holds only what changes, for example `{ "video": { "fullscreen": true } }`, and
    /// `save` keeps it for the next start. Replies with all the settings.
    pub const UI_SETTINGS: &str = "oxide.ui.settings";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UiTreeQuery {
    /// Bits of the root entity; without it, the active screen (or the preview).
    pub root: Option<u64>,
    /// Or the document.
    pub path: Option<String>,
}

/// Preview of a document in the game.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UiPreview {
    /// Document in the Content; `None` removes the preview.
    pub path: Option<String>,
    /// Content to show at once, without waiting for the file (changes not
    /// yet reimported). Without it, the file.
    pub document: Option<UiDocument>,
    /// Language of the preview (does not change that of the game).
    pub language: Option<String>,
    /// Simulated resolution `[width, height]`.
    pub resolution: Option<[u32; 2]>,
    /// Widget to highlight (address `"0/2"`).
    pub selected: Option<String>,
    /// Hides the other UI roots while the preview is active (default yes).
    pub solo: Option<bool>,
    /// Clicks on the preview select the widgets instead of using them.
    pub select_mode: Option<bool>,
}

/// Coordinates in physical pixels relative to the game viewport.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct UiPick {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct UiPickResult {
    /// Address of the widget (`"0/2/1"`), if there is one.
    pub widget: Option<String>,
    pub id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct UiPreviewPoll {
    pub active: bool,
    pub path: Option<String>,
    /// The widget clicked in the preview since the last call.
    pub picked: Option<String>,
    /// Last error loading the document.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UiLanguage {
    pub language: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct UiOpen {
    pub path: String,
}

/// A widget: by `id` (in the active screen or in all the roots) or by
/// address in a root.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UiWidgetRef {
    pub id: Option<String>,
    /// Bits of the widget entity (from `oxide.ui.tree`).
    pub entity: Option<u64>,
    pub root: Option<u64>,
    pub widget: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiNavigate {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Back,
    NextTab,
    PreviousTab,
}

#[cfg(test)]
mod tests {
    use super::*;

    const MENU: &str = r##"
(
    theme: "ui/theme.oxtheme",
    styles: { "title": (font_size: 44, color: "accent") },
    on_back: [Resume],
    root: (
        id: "menu",
        style: (direction: Column, gap: "10px", padding: "28px 16px"),
        children: [
            (kind: Text(text: "@menu.title"), class: ["title"]),
            (id: "play", kind: Button(text: "@menu.play"), on_click: [StartMatch], focus: true),
            (kind: Slider(min: 0, max: 1, step: 0.05), bind: [(path: "GameSettings.audio.master", write: true)]),
            (kind: List(source: "SaveStatus.slots"), children: [
                (kind: Button(text: "{item.slot}"), on_click: [Load("{item.slot}")]),
            ]),
            (kind: Text(), bind: [(to: Text, path: "MatchState.score", format: "Score {}")]),
        ],
    ),
)
"##;

    #[test]
    fn documents_parse_and_round_trip() {
        let doc = UiDocument::from_ron(MENU).unwrap();
        assert_eq!(doc.theme.as_deref(), Some("ui/theme.oxtheme"));
        assert_eq!(doc.root.children.len(), 5);
        assert_eq!(doc.root.style.direction, Some(Direction::Column));
        assert_eq!(doc.root.children[1].on_click, vec![UiAction::StartMatch]);
        assert!(doc.root.children[1].focus);
        assert_eq!(doc.find("play"), Some(vec![1]));
        assert_eq!(doc.widget(&[3, 0]).unwrap().on_click, vec![UiAction::Load("{item.slot}".into())]);
        let text = doc.to_ron();
        let again = UiDocument::from_ron(&text).unwrap();
        assert_eq!(doc, again, "{text}");
        // Also in JSON (editor, BRP).
        let json = serde_json::to_string(&doc).unwrap();
        assert_eq!(serde_json::from_str::<UiDocument>(&json).unwrap(), doc);
    }

    #[test]
    fn styles_merge_and_resolve_states() {
        let mut base = Style {
            background: Some("#111".into()),
            hover: Some(Box::new(Style { background: Some("#222".into()), ..Default::default() })),
            ..Default::default()
        };
        base.merge(&Style {
            color: Some("white".into()),
            pressed: Some(Box::new(Style { background: Some("#333".into()), ..Default::default() })),
            ..Default::default()
        });
        assert_eq!(base.resolve(WidgetState::default()).background.as_deref(), Some("#111"));
        let hovered = WidgetState { hovered: true, ..Default::default() };
        assert_eq!(base.resolve(hovered).background.as_deref(), Some("#222"));
        let pressed = WidgetState { hovered: true, pressed: true, ..Default::default() };
        assert_eq!(base.resolve(pressed).background.as_deref(), Some("#333"));
        assert_eq!(base.resolve(pressed).color.as_deref(), Some("white"));
    }

    #[test]
    fn documents_are_edited_by_path() {
        let mut doc = UiDocument::from_ron(MENU).unwrap();
        // Add, move, remove.
        let added = doc.insert(&[], Some(0), Widget::new(WidgetKind::Text { text: "Hi".into() }).with_id("hi")).unwrap();
        assert_eq!(added, vec![0]);
        assert_eq!(doc.find("play"), Some(vec![2]));
        assert_eq!(doc.move_by(&[0], 2).unwrap(), vec![2]);
        assert_eq!(doc.find("hi"), Some(vec![2]));
        assert_eq!(doc.move_to(&[2], &[4], 0).unwrap(), vec![3, 0], "inside the list, which shifts by one");
        assert_eq!(doc.find("hi"), Some(vec![3, 0]));
        assert!(doc.move_to(&[3], &[3, 0], 0).is_err(), "not inside itself");
        assert_eq!(doc.remove(&[3, 0]).unwrap().id, "hi");
        assert!(doc.remove(&[]).is_err());
        // Fields.
        let play = doc.find("play").unwrap();
        doc.set_field(&play, "style.background", serde_json::json!("#ff0000")).unwrap();
        assert_eq!(doc.widget(&play).unwrap().style.background.as_deref(), Some("#ff0000"));
        assert_eq!(doc.get_field(&play, "style.background").unwrap(), serde_json::json!("#ff0000"));
        doc.set_field(&play, "style.background", serde_json::Value::Null).unwrap();
        assert_eq!(doc.widget(&play).unwrap().style.background, None);
        doc.set_field(&play, "kind.text", serde_json::json!("@menu.start")).unwrap();
        assert_eq!(doc.widget(&play).unwrap().kind, WidgetKind::Button { text: "@menu.start".into() });
        assert_eq!(doc.get_field(&play, "kind").unwrap(), serde_json::json!("button"));
        doc.set_field(&play, "on_click", serde_json::json!(["Resume", {"Open": "ui/x.oxui"}])).unwrap();
        assert_eq!(doc.widget(&play).unwrap().on_click, vec![UiAction::Resume, UiAction::Open("ui/x.oxui".into())]);
        doc.set_field(&play, "kind", serde_json::json!("toggle")).unwrap();
        assert!(matches!(doc.widget(&play).unwrap().kind, WidgetKind::Toggle { .. }));
        assert!(doc.set_field(&play, "style.display", serde_json::json!("Sideways")).is_err());
        assert!(doc.set_field(&play, "kind", serde_json::json!("nope")).is_err());
    }

    #[test]
    fn widget_paths() {
        assert_eq!(parse_widget_path("0/2/1"), Some(vec![0, 2, 1]));
        assert_eq!(parse_widget_path(""), Some(vec![]));
        assert_eq!(parse_widget_path("a"), None);
        assert_eq!(format_widget_path(&[3, 1]), "3/1");
    }
}
