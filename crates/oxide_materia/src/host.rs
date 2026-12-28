//! What the Materia Editor asks to the program it runs in.

use crate::document::Document;
use crate::editor::MaterialEditor;
use crate::i18n::tr;
use gpui::{AnyElement, App, Context, Div, Global, SharedString, Stateful, Subscription, Task, Window};
use oxide_project::AssetKind;
use oxide_protocol::material::{PreviewParams, PreviewReply, SetLive};
use std::rc::Rc;

/// Receives the path of an asset picked from a list.
pub type PickAsset = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub trait Host: 'static {
    // ----- files -----------------------------------------------------------

    /// Writes the document where it lives.
    fn save(&self, document: &mut Document, cx: &mut App) -> Result<(), String>;
    /// What the button that saves says.
    fn save_label(&self, dirty: bool) -> SharedString {
        if dirty { tr("● Save") } else { tr("Save") }
    }
    /// The document has changes that are not saved, or has them no more.
    fn set_dirty(&self, _path: &str, _dirty: bool, _cx: &mut App) {}
    /// The material functions a graph can call: path and description.
    fn functions(&self, cx: &App) -> Vec<(String, String)>;
    /// Opens the document of an asset (double click on a function call).
    fn open(&self, _path: String, _cx: &mut App) {}
    /// The field that shows an asset and lets pick another one of the same kinds.
    fn asset_field(&self, id: SharedString, current: &str, kinds: Vec<AssetKind>, pick: PickAsset, cx: &mut App) -> AnyElement;
    /// Lets the canvas take the assets dragged on it (see [`MaterialEditor::drop_asset`]).
    fn drop_target(&self, canvas: Stateful<Div>, _cx: &mut Context<MaterialEditor>) -> Stateful<Div> {
        canvas
    }

    // ----- who draws the material ------------------------------------------

    /// What a new editor listens to: files that change, the game that starts again.
    fn watch(&self, _cx: &mut Context<MaterialEditor>) -> Vec<Subscription> {
        Vec::new()
    }
    /// Asks for the pictures of the preview. `None`: nobody can draw them now.
    fn preview(&self, params: PreviewParams, cx: &App) -> Option<Task<anyhow::Result<PreviewReply>>>;
    /// Uses the graph as it is, not saved, wherever the material is seen.
    fn set_live(&self, _request: SetLive, _cx: &App) -> Option<Task<anyhow::Result<()>>> {
        None
    }
    /// Whether there is a level to put the material in: Apply and Live are drawn.
    fn has_level(&self) -> bool {
        false
    }
    /// Gives the material to what is selected in the level; `false` if nothing is.
    fn apply_to_selection(&self, _path: &str, _cx: &mut App) -> bool {
        false
    }

    // ----- preferences -----------------------------------------------------

    /// Whether every node shows its picture.
    fn node_previews(&self, cx: &App) -> bool;
    fn set_node_previews(&self, on: bool, cx: &mut App);
    fn recent_colors(&self, cx: &App) -> Vec<[f32; 4]>;
    /// `color` goes among the recent ones, in the place of `replacing`.
    fn remember_color(&self, color: [f32; 4], replacing: Option<[f32; 4]>, cx: &mut App);
    /// The names column of the properties was dragged to this width.
    fn set_label_width(&self, _width: f32, _cx: &mut App) {}
    /// The shortcut of a command, as it is written in a tooltip.
    fn shortcut(&self, _command: &str, _cx: &App) -> Option<String> {
        None
    }

    // ----- the machine -----------------------------------------------------

    /// Whether the key of this letter is held (the placement keys).
    fn key_down(&self, _key: char) -> bool {
        false
    }
    /// The eyedropper, where the program can read the screen.
    fn eyedropper(&self) -> Option<&'static dyn Eyedropper> {
        None
    }
    /// Says that something could not be done.
    fn warn(&self, text: String, cx: &mut App);
}

/// Where the eyedropper is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picking {
    /// Nothing chosen yet; the colour under the pointer, if it can be read.
    Waiting(Option<[u8; 3]>),
    /// Chosen; `None` if the colour cannot be read there.
    Picked(Option<[u8; 3]>),
    Cancelled,
}

/// Takes a colour from anywhere on the screen.
pub trait Eyedropper: Sync {
    fn start(&self);
    fn poll(&self) -> Picking;
    /// `false` if it cannot be put away yet (the click is still held), unless `force`.
    fn stop(&self, force: bool) -> bool;
}

struct Current(Rc<dyn Host>);
impl Global for Current {}

/// To call once, before an editor is made.
pub fn set(host: impl Host, cx: &mut App) {
    cx.set_global(Current(Rc::new(host)));
}

pub fn get(cx: &App) -> Rc<dyn Host> {
    cx.global::<Current>().0.clone()
}
