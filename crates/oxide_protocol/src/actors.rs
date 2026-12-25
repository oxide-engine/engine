//! Actors: reusable objects, made in the editor (`.oxactor` files) or declared
//! in the game's code, and their instances in the levels (`docs/actors.md`).

use crate::editing::SerializedEntities;
use serde::{Deserialize, Serialize};

/// What the user calls them. In the editor it goes through `tr`.
pub const LABEL: &str = "Actor";
/// Extension of the files.
pub const EXTENSION: &str = "oxactor";

pub mod methods {
    /// No parameters. Replies with [`super::ActorList`].
    pub const LIST: &str = "oxide.actor.list";
    /// Parameters: [`super::CreateActor`]. Replies with [`super::CreatedActor`].
    pub const CREATE: &str = "oxide.actor.create";
    /// Parameters: [`crate::editing::EntityId`], an instance or one of its objects.
    /// Replies with [`super::ActorTree`].
    pub const TREE: &str = "oxide.actor.tree";
    /// Parameters: [`super::ResetActor`]. The values of the instance go back
    /// to those of the actor. Replies with [`super::Replaced`].
    pub const RESET: &str = "oxide.actor.reset";
    /// Parameters: [`crate::editing::EntityId`], an instance or one of its objects. What it
    /// changes becomes the actor's, and every other instance follows. The
    /// file is not written: that is for who asks. Replies with [`super::AppliedActor`].
    pub const APPLY: &str = "oxide.actor.apply";
    /// Parameters: [`super::ActorText`]. The instances follow the new text of a file at
    /// once, without waiting for it to be read again.
    pub const TEXT: &str = "oxide.actor.text";
    /// Parameters: [`crate::editing::EntityId`]. The instance becomes ordinary
    /// objects of the level. Replies with [`super::Replaced`].
    pub const UNPACK: &str = "oxide.actor.unpack";
    /// Parameters: [`super::OpenActor`]. Replies with [`super::OpenedActor`].
    pub const OPEN: &str = "oxide.actor.open";
    /// Parameters: [`super::ActorSession`]. Replies with [`super::SavedActor`].
    pub const SAVE: &str = "oxide.actor.save";
    /// Parameters: [`super::ActorSession`].
    pub const CLOSE: &str = "oxide.actor.close";
    /// Parameters: [`super::ActorViewParams`]. Replies with [`super::ActorViewReply`].
    pub const VIEW: &str = "oxide.actor.view";
    /// Parameters: [`super::MoveObjects`]. Replies with nothing.
    pub const MOVE: &str = "oxide.actor.move";
}

/// `true` for the files of the actors.
pub fn is_actor_file(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| extension.eq_ignore_ascii_case(EXTENSION))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ActorList {
    pub actors: Vec<ActorEntry>,
}

/// An actor that can be placed.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ActorEntry {
    /// What an instance names: a Content path, or the name of an actor declared in code.
    pub actor: String,
    pub label: String,
    /// Empty: not in a category.
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub description: String,
    /// Name of the icon; empty for the basic one.
    #[serde(default)]
    pub icon: String,
    /// The one it is a variant of.
    #[serde(default)]
    pub base: Option<String>,
    /// Where it is declared, for those made in code.
    #[serde(default)]
    pub source: Option<SourcePlace>,
    /// It comes with the engine.
    #[serde(default)]
    pub engine: bool,
    /// Why it cannot be used.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourcePlace {
    pub file: String,
    pub line: u32,
}

/// Objects of the level become an actor, and an instance of it takes their place.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CreateActor {
    /// The objects, or one instance to make a variant of.
    pub entities: Vec<u64>,
    /// Content path of the new file (`doors/wooden.oxactor`).
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CreatedActor {
    /// What to write in the file.
    pub text: String,
    /// The instance.
    pub entity: u64,
    pub replaced: Replaced,
}

/// Objects taken away and what is in their place, for undo.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Replaced {
    pub before: SerializedEntities,
    pub after: SerializedEntities,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppliedActor {
    /// Content path of the actor.
    pub path: String,
    pub before: String,
    /// What to write in the file.
    pub text: String,
    pub replaced: Replaced,
    /// The values that only make sense in the level (they name one of its objects): the
    /// instance keeps them.
    #[serde(default)]
    pub left: Vec<ChangedValue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActorText {
    pub path: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ResetActor {
    pub entity: u64,
    /// Only this component; without it, every change of the instance.
    #[serde(default)]
    pub component: Option<String>,
}

/// The objects of an instance, or of the actor open in a window.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ActorTree {
    /// The actor of the instance; empty for objects that are not of one.
    pub actor: String,
    pub root: u64,
    /// In the order of the tree, the root first.
    pub objects: Vec<ActorTreeObject>,
    /// The components of the object that was asked for, as they are in the
    /// actor: what Reset goes back to.
    #[serde(default)]
    pub values: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ActorTreeObject {
    pub entity: u64,
    /// The same for this object every time the actor is made: the numbers of the objects,
    /// from the one of the actor to the ones inside (`4/2`).
    #[serde(default)]
    pub key: String,
    pub name: String,
    pub depth: u32,
    pub parent: Option<u64>,
    /// Full names of the components, for the icon.
    pub components: Vec<String>,
    /// The values that differ from the actor's.
    pub changed: Vec<ChangedValue>,
    /// It comes from an actor inside this one: its values can change, not its place in the tree.
    #[serde(default)]
    pub inside: bool,
    /// The actor it is an instance of, for one inside another.
    #[serde(default)]
    pub actor: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChangedValue {
    pub component: String,
    /// Empty: the whole component.
    pub field: String,
}

/// Opens an actor in a window. The same session with another call keeps what is open.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OpenActor {
    pub session: String,
    /// Content path.
    pub path: String,
    /// What to open instead of the file: the objects as they were before
    /// the game restarted ([`SavedActor::text`]).
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OpenedActor {
    pub root: u64,
    /// The objects as they would be saved now.
    pub text: String,
}

/// Moves objects of an open actor, all by the same amount from where they were at the first
/// call of a drag.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MoveObjects {
    pub session: String,
    pub entities: Vec<u64>,
    /// The first call of a drag.
    pub start: bool,
    /// Metres, in the axes of the actor.
    #[serde(default)]
    pub by: [f32; 3],
    /// Radians around an axis of the actor, about the last object.
    #[serde(default)]
    pub turn: Option<([f32; 3], f32)>,
    /// Along the axes of each object.
    #[serde(default)]
    pub scale: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActorSession {
    pub session: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedActor {
    pub path: String,
    pub root: u64,
    /// What to write in the file.
    pub text: String,
    /// Components that cannot be saved.
    #[serde(default)]
    pub skipped: Vec<String>,
}

/// The view of an actor window: the camera, and what the mouse does on it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActorViewParams {
    pub session: String,
    pub size: [u32; 2],
    /// Degrees around the vertical axis and above the ground.
    pub yaw: f32,
    pub pitch: f32,
    /// Distance from the point looked at, in metres. `None`: far enough to see it all.
    #[serde(default)]
    pub distance: Option<f32>,
    /// The point looked at. `None`: the middle of the actor.
    #[serde(default)]
    pub target: Option<[f32; 3]>,
    /// The objects with an outline and the gizmo, the main one last.
    #[serde(default)]
    pub selection: Vec<u64>,
    #[serde(default = "yes")]
    pub floor: bool,
    /// Reply with the object under this point of the image (0..1).
    #[serde(default)]
    pub pick: Option<[f32; 2]>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ActorViewReply {
    /// Name of the shared image; empty until the first frame.
    pub shared: String,
    pub frame: u64,
    pub loading: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// The camera as it is: place, rotation (x, y, z, w), vertical field of view in radians.
    pub eye: [f32; 3],
    pub rotation: [f32; 4],
    pub fov: f32,
    /// What `None` stands for in the request.
    pub fit_target: [f32; 3],
    pub fit_distance: f32,
    /// The answer to `pick`: `Some(None)` for nothing there.
    #[serde(default)]
    pub picked: Option<Option<u64>>,
    /// Counts the changes to the objects, whoever made them.
    pub revision: u64,
    /// Where the selected objects are, and those that have nothing to see (lights,
    /// cameras, sounds…), which the editor shows with an icon.
    #[serde(default)]
    pub places: Vec<ObjectPlace>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ObjectPlace {
    pub entity: u64,
    pub at: [f32; 3],
    pub rotation: [f32; 4],
    /// Nothing of it shows in the picture.
    pub hidden: bool,
}
