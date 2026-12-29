//! Large World: what of a level of kilometres is loaded, where and why
//! (`docs/large-worlds.md`). Mosaic is the name of the system.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Parameters: [`super::WorldStateParams`] or none. Replies with [`super::WorldState`].
    pub const STATE: &str = "oxide.mosaic.state";
    /// No parameters: every object of the level, loaded or not. Replies with
    /// [`super::WorldObjects`].
    pub const OBJECTS: &str = "oxide.mosaic.objects";
    /// Parameters: [`crate::editing::EntityId`]. Replies with [`super::WhyLoaded`].
    pub const WHY: &str = "oxide.mosaic.why";
    /// Parameters: [`crate::editing::EntityList`]. The objects that are not loaded are, before
    /// the answer, with all that is in their cells; they stay for a while. Replies with
    /// [`super::Brought`].
    pub const BRING: &str = "oxide.mosaic.bring";
    /// Parameters: [`super::GoTo`]. The camera of the editor goes above that point of the ground.
    pub const GO: &str = "oxide.mosaic.go";
    /// Parameters: [`super::GoTo`]. Replies with `[x, y, z]`: that point on the landscape, or at
    /// height 0 where there is none.
    pub const GROUND: &str = "oxide.mosaic.ground";
    /// Parameters: [`super::GoTo`]. The hierarchies in the smallest cell with something there,
    /// loaded or not. Replies with [`crate::editing::EntityList`].
    pub const INSIDE: &str = "oxide.mosaic.inside";
    /// Parameters: [`super::KeepLoaded`]. While the level is edited, what is around that point
    /// stays loaded wherever the camera goes, until it is said otherwise or the level is closed.
    pub const KEEP: &str = "oxide.mosaic.keep";
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct GoTo {
    /// X and Y, in metres.
    pub at: [f32; 2],
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct KeepLoaded {
    /// X and Y, in metres.
    pub at: [f32; 2],
    /// `false`: the nearest of the places that are kept, if `at` is in it, is let go.
    pub keep: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct WorldStateParams {
    /// Every cell too, for a map.
    pub cells: bool,
}

/// What the editor is told at every poll.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorldPoll {
    /// The entity with its settings (`LargeWorld`).
    #[serde(default)]
    pub settings: Option<u64>,
    /// Grows when what is known of the objects ([`WorldObjects`]) changes.
    pub revision: u64,
    pub objects: usize,
    pub loaded: usize,
    /// Cells on their way.
    pub arriving: usize,
    /// There would be too many objects: less is loaded around the camera.
    pub squeezed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WorldState {
    /// `false`: a level like the others, and nothing below says anything.
    pub large_world: bool,
    /// Grows when what is known of the objects ([`WorldObjects`]) changes.
    pub revision: u64,
    pub objects: usize,
    pub loaded: usize,
    pub cells: usize,
    pub cells_loaded: usize,
    pub cells_arriving: usize,
    pub cells_leaving: usize,
    /// Objects that are drawn also when they are not loaded.
    pub seen_from_afar: usize,
    /// The level has just been opened, and what is around the player is not all there.
    pub opening: bool,
    /// What the range is multiplied by: less than 1 when there would be too many objects.
    pub range_scale: f32,
    pub loading_range: f32,
    pub cell_size: f32,
    pub tile_size: f32,
    pub around: Vec<LoadedAround>,
    /// The corners of the landscapes along the ground, one after the other: beyond them there
    /// is only the horizon.
    pub ground: Vec<[[f32; 2]; 4]>,
    /// Only when asked for.
    pub map: Vec<CellState>,
    /// The Player Starts of the level, loaded or not; without any, the character that was put in
    /// it. Only with the map.
    pub player_starts: Vec<PlayerStartAt>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PlayerStartAt {
    pub entity: u64,
    pub name: String,
    /// Along the ground, in metres.
    pub at: [f32; 2],
}

/// Something the world is loaded around.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LoadedAround {
    pub entity: u64,
    pub name: String,
    /// Along the ground, in metres.
    pub at: [f32; 2],
    pub range: f32,
    /// Metres per second.
    pub speed: f32,
    /// For a camera, what is in its picture as far as one goes, seen from above: the corners of
    /// a figure around it, clockwise, where 1 is as far. It is short for one that looks down.
    #[serde(default)]
    pub sight: Vec<[f32; 2]>,
    /// A place that is kept loaded ([`KeepLoaded`]), and nobody.
    #[serde(default)]
    pub kept: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CellPhase {
    #[default]
    Away,
    Arriving,
    Loaded,
    Leaving,
}

/// There are thousands of them: in JSON it is `[x, y, side, "loaded", objects]`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(from = "CellRow", into = "CellRow")]
pub struct CellState {
    /// The corner with the smallest X and Y, in metres.
    pub at: [f32; 2],
    pub side: f32,
    pub phase: CellPhase,
    /// Hierarchies in it.
    pub objects: usize,
}

type CellRow = (f32, f32, f32, CellPhase, usize);

impl From<CellRow> for CellState {
    fn from((x, y, side, phase, objects): CellRow) -> Self {
        Self { at: [x, y], side, phase, objects }
    }
}

impl From<CellState> for CellRow {
    fn from(cell: CellState) -> Self {
        (cell.at[0], cell.at[1], cell.side, cell.phase, cell.objects)
    }
}

/// Every object of the level. Thousands have the same components: each names a list of them.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorldObjects {
    pub revision: u64,
    /// The lists of component types.
    pub kinds: Vec<Vec<String>>,
    pub words: Vec<String>,
    pub objects: Vec<WorldObject>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorldObject {
    /// The entity it is, loaded or not.
    #[serde(rename = "e")]
    pub entity: u64,
    #[serde(rename = "n", default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u64>,
    #[serde(rename = "k")]
    pub kind: u32,
    /// The actor and the folder, as places in [`WorldObjects::words`].
    #[serde(rename = "a", default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<u32>,
    #[serde(rename = "f", default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<u32>,
    /// Along the ground and up, in metres.
    #[serde(rename = "t")]
    pub at: [f32; 3],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WhyLoaded {
    pub loaded: bool,
    pub reasons: Vec<LoadedBecause>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LoadedBecause {
    /// The level is not a large world: everything is always there.
    NotLargeWorld,
    /// `object` (the one asked about, or one of its hierarchy) has a component for which it
    /// belongs to the whole level.
    OfTheLevel { object: String, component: String },
    /// Its cell is within the range of somebody.
    Near { who: String, distance: f32, range: f32 },
    /// Nobody is near enough: who is the nearest.
    Far { who: String, distance: f32, range: f32 },
    /// It is selected in the editor, or stands near something that is.
    Selected,
    /// An edit asked for it a moment ago.
    Asked,
    /// It was made in the editor and the level has not been saved since.
    NotSaved,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Brought {
    pub objects: usize,
}
