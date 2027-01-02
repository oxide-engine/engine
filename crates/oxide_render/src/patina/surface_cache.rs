//! Surface cache, main world side (ch. 03): desired resolution of
//! each card, allocation in the atlas and capture with orthographic cameras.
//!
//! Capture: each card is drawn with an orthographic camera along its axis,
//! which sees only the entity of the card. To isolate it, the entity gets for one frame
//! one extra `RenderLayers`, that of the capture camera. Lights stay on
//! layer 0, so the capture cameras do not compute shadows. The deferred G-buffer
//! of the camera is then copied into the atlas (`surface_cache_gpu`): so the
//! capture uses Bevy's materials (textures, emissive, normal map) without
//! shaders of its own.
//!
//! A large mesh is in chunks of 4 m, and the cards of a chunk are too small to be kept beyond
//! 50 m. So every group of its chunks also has a few coarse cards (`core::made`), captured
//! first and kept as far as the global distance field goes: the rays find light there, and
//! near the camera the cards of the chunks make it finer.

use std::sync::{Arc, Mutex, PoisonError, Weak};
use oxide_platform::time::{Duration, Instant};

use bevy::asset::{RenderAssetUsages, UntypedAssetId};
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, ImageRenderTarget, RenderTarget, ScalingMode};
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::image::Image;
use bevy::light::NotShadowCaster;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::RenderApp;

use super::core::atlas::{self, AtlasRect, PageAllocator};
use super::core::cards::Card;
use super::core::units;
use super::core::views::{CardBox, CardPlace, SharedView};
use super::facet_fallback::FacetFallbackMeshes;
use super::scene::{SdfInstance, SdfSceneSnapshot};
use super::sdf::{MeshData, MeshSdfLibrary};
use super::sdf_gpu::GLOBAL_CLIPMAPS;
use super::settings::Patina;
use crate::facet::FacetMesh3d;
use crate::material_graph::GraphMaterialAsset;
use crate::materials::CustomMaterial;

/// Side of the atlas in texels: 16 × 16 pages of 128.
pub const ATLAS_SIZE: u32 = 2048;
/// Capture cameras: each one costs a whole view of CPU while it is on.
pub const CAPTURE_CAMERAS: usize = 16;
/// Cameras used while a card that counts has no capture yet, or has one to redo
/// (see [`capture_budget`]): a capture takes three frames, so with three one is
/// drawn in every frame.
const CAPTURE_CAMERAS_URGENT: usize = 3;
/// A card without a capture cannot wait when it wants at least this many texels:
/// it is large or near, and the light it gives is seen to be missing.
const URGENT_RESOLUTION: u32 = 32;
/// Up to this speed the camera counts as still, in m/s.
const STILL_SPEED: f32 = 0.5;
/// How long the objects of a material wait when it could not be drawn, because its shader
/// still compiles or its textures still load: first this long, then twice as long each
/// time.
const RETRY_AFTER: Duration = Duration::from_millis(100);
/// The longest of these waits.
const RETRY_AT_MOST: Duration = Duration::from_secs(1);
/// How long the cards themselves wait, which is longer than their material: the next to be tried
/// is another one. First this long, then twice as long each time.
const RETRY_CARD_AFTER: Duration = Duration::from_millis(500);
/// The longest of these waits.
const RETRY_CARD_AT_MOST: Duration = Duration::from_secs(16);
/// Pending cards beyond which all the cameras are used, while fewer than
/// `OPENING_CARDS` are captured: when a scene opens the indirect light is
/// missing until the cards are captured.
const CAPTURE_BACKLOG: usize = 64;
/// Captured cards below which a level counts as still opening. The coarse ones, which are there
/// first, do not count for a camera that has just arrived.
const OPENING_CARDS: usize = 512;
/// Objects that wait for their first coarse light, beyond which all the cameras are used in a
/// level that opens or for a camera that is somewhere else, and one more in a walk.
const DARK_OBJECTS: usize = 8;
/// Captured coarse cards below which a level counts as still opening. After a walk there are
/// always some objects that wait, and the cameras all at once would be felt whenever it stops.
const OPENING_COARSE: usize = 64;
/// How long a camera counts as just arrived.
const ARRIVED: Duration = Duration::from_secs(5);
/// How far from the camera a coarse card is wanted, in metres along each axis: the largest
/// clipmap of the global field, where the hits are looked up, with its centre as far as it
/// can be from the camera.
const COARSE_REACH: f32 = units::GLOBAL_SDF_CLIPMAP_EXTENT * (1 << (GLOBAL_CLIPMAPS - 1)) as f32 * 1.125;
/// What is there stays until it is this much farther than where it comes.
const KEEP: f32 = 1.2;
/// A coarse card nearer than this, in metres, does not wait while the camera moves: it is where
/// the chunks of the mesh have their own cards.
const COARSE_NEAR: f32 = 50.0;
/// How many texels of the atlas the coarse cards can have together when one more is asked: for an
/// object that is large from the camera, and for one that looks small. A dense city would leave
/// no place for what is near, and a town has thousands of small houses.
const COARSE_SHARE: [u32; 2] = [ATLAS_SIZE * ATLAS_SIZE / 2, ATLAS_SIZE * ATLAS_SIZE / 4];
/// The texels that the near cards leave to them, in a level that has any: twice what the ground of
/// a kilometre takes.
const COARSE_LEAST: u32 = ATLAS_SIZE * ATLAS_SIZE / 8;
/// Of each of these parts, how much is to be taken before the coarse cards go farther again.
const COARSE_FILL: f32 = 0.6;
/// Frames between two periodic recaptures, when no card needs one right away.
const REFRESH_INTERVAL: u64 = 8;
/// Of the periodic recaptures, one in this many is of a coarse card: they take a picture each, and
/// those of a town would keep what is near waiting for minutes.
const COARSE_REFRESH: u64 = 8;
/// While the camera moves, frames between two captures when there are far objects without coarse
/// light: there always are, in a town. The second when they are more than [`DARK_OBJECTS`].
const ARRIVAL_INTERVAL: [u64; 2] = [4, 2];
/// How far ahead of a camera that moves the coarse cards are wanted: where it will be after this
/// time, in seconds, and no more than [`COARSE_NEAR`] metres.
const AHEAD: f32 = 1.0;
/// How much later comes a card that looks away from the camera and not up: as if it was this many
/// times smaller. A ray that starts from what is seen hardly ever lands there.
const LOOKS_AWAY: f32 = 16.0;
/// Frames after which the cards with a changed material can be put in order again, when more have
/// changed and when none has: then only if some could not be captured, or the camera has moved by
/// [`ORDER_AFTER`] metres.
const ORDER_AGAIN: [u64; 2] = [8, 32];
const ORDER_AFTER: f32 = 8.0;
/// While the camera moves, captures of far objects without coarse light for each card near it that
/// is only to be sharper.
const DARK_TURNS: u32 = 3;
/// Of the captures of cards that can wait, one in this many is of the coarse card of something
/// small.
const SMALL_TURN: u32 = 8;
/// An edited material is drawn as it was while its new textures load: its cards are
/// captured right away, and again after these times.
const RECAPTURE_AFTER: [Duration; 2] = [Duration::from_millis(1500), Duration::from_secs(6)];
/// First render layer of the capture cameras, far from every layer someone looks
/// at. They were 24 to 39, and 31 is the layer of the editor's gizmos, which the
/// editor camera draws: whenever the camera of that layer photographed a tree, its
/// hidden coarse copy flashed in the viewport.
pub(crate) const CAPTURE_LAYER_BASE: usize = 128;

/// Marks the internal entities of Patina (capture cameras): the editor does not
/// show them and scenes do not save them.
#[derive(Component, Default, Clone, Copy)]
pub struct PatinaInternal;

/// Temporary fallback-mesh child spawned while capturing surface-cache cards of
/// a [`FacetMesh3d`] entity, so capture cameras draw the fallback mesh through
/// Bevy's deferred prepass instead of allocating Facet view buffers per capture
/// camera.
#[derive(Component, Default, Clone, Copy)]
pub(super) struct PatinaCardProxy;

/// A capture camera and the work it is doing in this frame.
#[derive(Component, Clone, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct CardCaptureCamera {
    pub index: usize,
    pub job: Option<CaptureJob>,
}

/// A card taken from a view.
#[derive(Clone, Copy, Debug)]
pub struct CapturedCard {
    pub card: u32,
    /// Where it goes in the atlas, and where it is in the picture.
    pub rect: AtlasRect,
    pub place: CardPlace,
}

#[derive(Clone, Debug)]
pub struct CaptureJob {
    pub entity: Entity,
    /// All the cards that look in this direction and fit in the picture ([`SharedView`]).
    pub cards: Vec<CapturedCard>,
    /// Axes of the cards in the world (x, y, normal), normalized.
    pub axes: [Vec3; 3],
    /// How deep the view is, in metres.
    pub depth: f32,
    /// The first frames prepare (render layer, visibility and render phases
    /// of the camera); the copy into the atlas happens when `ready` becomes true.
    pub ready: bool,
    /// Frames since the start: past the copy, they are those the report takes.
    pub waited: u8,
}

/// Frames to wait before the copy: Bevy's render phases update
/// one frame late with respect to visibility.
const CAPTURE_WAIT_FRAMES: u8 = 2;
/// Frames after the copy without a report, beyond which the capture counts as failed (the
/// report comes one or two frames later).
const REPORT_WAIT_FRAMES: u8 = 8;

/// What became of the captures, by camera: whether the picture was in the atlas (true) or
/// something in it could not be drawn yet, and the atlas was left alone (false). Written by
/// the render world, that alone knows, and read by [`update_surface_cache`].
#[derive(Resource, Clone, Default)]
pub struct CaptureReports(Arc<Mutex<HashMap<usize, bool>>>);

impl CaptureReports {
    pub fn write(&self, camera: usize, drawn: bool) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(camera, drawn);
    }

    fn take(&self, camera: usize) -> Option<bool> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&camera)
    }
}

/// A view being put together: the cards that will be taken from it.
struct Shot {
    entity: Entity,
    axes: [Vec3; 3],
    view: SharedView,
    /// The box of every card of the entity that looks in this direction.
    boxes: HashMap<u32, CardBox>,
    others: Vec<CardBox>,
    cards: Vec<(u32, AtlasRect)>,
}

impl Shot {
    fn new(entity: Entity, card: u32, rect: AtlasRect, cards: &[(Card, CardState)], world_from_local: &Mat4) -> Self {
        let direction = cards[card as usize].0.direction;
        let (axes, _) = world_axes(&cards[card as usize].0, world_from_local);
        let boxes: HashMap<u32, CardBox> = cards
            .iter()
            .enumerate()
            .filter(|(_, (other, _))| other.direction == direction)
            .map(|(index, (other, _))| {
                let center = world_from_local.transform_point3(Vec3::from_array(other.center));
                let (_, half) = world_axes(other, world_from_local);
                (index as u32, CardBox { center: axes.map(|axis| center.dot(axis)), half: half.to_array() })
            })
            .collect();
        let others = boxes.values().copied().collect();
        Self { entity, axes, view: SharedView::new(boxes[&card], (rect.w, rect.h)), boxes, others, cards: vec![(card, rect)] }
    }

    /// Whether `card` can be taken from this view too: the view widens for it.
    fn fits(&mut self, card: u32, texels: (u32, u32)) -> bool {
        let Some(&own) = self.boxes.get(&card) else { return false };
        self.view.add(own, texels, atlas::PAGE_SIZE, &self.others)
    }

    fn add(&mut self, card: u32, rect: AtlasRect) {
        self.cards.push((card, rect));
    }

    fn job(self) -> CaptureJob {
        // The camera has the right of an object that is not mirrored: x = y × z.
        let mirrored = self.axes[0].dot(self.axes[1].cross(self.axes[2])) < 0.0;
        let cards = self.cards.iter().map(|&(card, rect)| {
            let place = self.view.place(&self.boxes[&card]);
            CapturedCard { card, rect, place: if mirrored { place.mirrored() } else { place } }
        });
        CaptureJob {
            entity: self.entity,
            cards: cards.collect(),
            axes: self.axes,
            depth: self.view.space().1[2],
            ready: false,
            waited: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CardState {
    pub rect: Option<AtlasRect>,
    /// The rectangle at the new resolution while it is being captured: until
    /// then the card keeps `rect`, so it does not vanish from the rays (and the
    /// reflections) for a few frames every time the camera moves.
    pub pending: Option<AtlasRect>,
    /// The contents of `rect` are valid (capture completed).
    pub captured: bool,
    /// Number of the capture that wrote it: the oldest ones are redone first.
    pub captured_at: u64,
}

impl CardState {
    const NEW: Self = Self { rect: None, pending: None, captured: false, captured_at: 0 };

    fn has_place(&self) -> bool {
        self.rect.is_some() || self.pending.is_some()
    }

    /// What it has is of a material that changed.
    fn is_to_redo(&self) -> bool {
        self.captured && self.captured_at == 0
    }
}

/// The cards of an entity.
struct Cards {
    /// A mesh switch on an existing entity (for instance `Mesh3d` → `FacetMesh3d` fallback)
    /// invalidates the old cards.
    mesh: AssetId<Mesh>,
    /// The shape they are of: a mesh can be made again.
    of: Weak<MeshData>,
    /// How many are coarse: the first ones.
    coarse: usize,
    /// As in [`MeshData::cards`]. Those of the chunks are there only near the camera: a town
    /// has thousands of objects with hundreds each.
    states: Vec<(Card, CardState)>,
}

/// The places of the cards in the atlas, and how many texels the coarse ones have.
struct Room {
    allocator: PageAllocator,
    coarse: u32,
    /// The level has coarse cards: the near ones leave them [`COARSE_LEAST`].
    shared: bool,
}

impl Room {
    fn take(&mut self, (w, h): (u32, u32), coarse: bool) -> Option<AtlasRect> {
        let left = if self.shared && !coarse { COARSE_LEAST.saturating_sub(self.coarse).div_ceil(atlas::PAGE_SIZE * atlas::PAGE_SIZE) } else { 0 };
        if left > 0 && self.allocator.needs_page(w, h) && self.allocator.free_page_count() <= left as usize {
            return None;
        }
        let rect = self.allocator.allocate(w, h)?;
        self.coarse += if coarse { rect.w * rect.h } else { 0 };
        Some(rect)
    }

    fn leave(&mut self, rect: AtlasRect, coarse: bool) {
        self.coarse -= if coarse { rect.w * rect.h } else { 0 };
        self.allocator.free(rect);
    }
}

/// The state of all the cards, for the render world: shared, and copied only where it changes.
#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct SurfaceCacheSnapshot {
    pub cards: Arc<EntityHashMap<EntityCards>>,
    pub revision: u64,
}

#[derive(Clone)]
pub struct EntityCards {
    pub states: Arc<Vec<(Card, CardState)>>,
    /// The revision in which they changed.
    pub changed: u64,
}

impl SurfaceCacheSnapshot {
    /// The entities whose cards changed after `revision`.
    pub fn changed_since(&self, revision: u64) -> impl Iterator<Item = Entity> {
        let some = (revision != self.revision).then_some(&self.cards);
        some.into_iter().flat_map(|cards| cards.iter()).filter(move |(_, cards)| cards.changed > revision).map(|(entity, _)| *entity)
    }
}

/// A card that would like another capture.
#[derive(Clone, Copy)]
struct Request {
    /// The lowest comes first.
    priority: f32,
    card: u32,
    size: Option<(u32, u32)>,
    /// It is large or near and has no light yet. Of the coarse cards, those that look up or
    /// towards the camera.
    urgent: bool,
    /// So much that it does not wait while the camera moves either.
    at_once: bool,
    /// Of a group of chunks.
    coarse: bool,
    /// It looks up or towards the camera.
    seen: bool,
    /// It has a capture, and would like one of another size.
    lit: bool,
}

impl Request {
    /// A coarse card that can wait: its object looks small from the camera, or it looks away.
    fn is_small(&self) -> bool {
        self.coarse && !self.urgent && !self.lit
    }
}

/// Requests from the most important on. They are put in order a few at a time: thousands may be
/// waiting for the one that is taken.
#[derive(Default)]
struct Queue {
    requests: Vec<(Entity, Request)>,
    next: usize,
    ordered: usize,
}

impl Queue {
    fn first(&mut self) -> Option<(Entity, Request)> {
        if self.next == self.ordered {
            let rest = &mut self.requests[self.next..];
            let some = rest.len().min(REQUESTS_AT_ONCE);
            let first = |(_, a): &(Entity, Request), (_, b): &(Entity, Request)| a.priority.total_cmp(&b.priority);
            if some < rest.len() {
                rest.select_nth_unstable_by(some, first);
            }
            rest[..some].sort_unstable_by(first);
            self.ordered += some;
        }
        self.requests.get(self.next).copied()
    }

    /// Those that were not taken yet, in any order.
    fn left(&self) -> &[(Entity, Request)] {
        &self.requests[self.next..]
    }

    fn take(&mut self) -> Option<(Entity, Request)> {
        let first = self.first()?;
        self.next += 1;
        Some(first)
    }

    /// Nobody of those that are left.
    fn close(&mut self) {
        self.requests.truncate(self.next);
        self.ordered = self.next;
    }
}

/// What a capture is of.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// A coarse card without light, of an object that is large from the camera.
    Coarse,
    /// The same, of one that can wait ([`Request::is_small`]).
    Small,
    /// Any other card.
    Near,
}

/// The cards that want a capture, in a frame.
#[derive(Default)]
struct Queues {
    coarse: Queue,
    small: Queue,
    near: Queue,
    /// The sizes there is no room for, for a coarse card or for a near one.
    no_room: Vec<((u32, u32), bool)>,
}

/// Whose turn it is among the captures.
struct Turns {
    /// Of a coarse card, when a near one waits too, and how many of them came one after the other.
    coarse: bool,
    in_a_row: u32,
    /// Of a changed material, when a card waits too: one can change in every frame.
    redo: bool,
    /// Of a changed material far from the camera, when something small waits too.
    redo_far: bool,
    /// Captures since the last of something small.
    since_small: u32,
}

impl Queues {
    /// What is captured next. The coarse cards and the near ones take turns: a large level would
    /// leave what is in front of the camera for last, and a walk in a wood, where there is always
    /// a tree that comes near, what is far. A card that is only to be sharper waits for all the
    /// coarse ones while the camera is `still`, that is for a moment: in a walk there is always
    /// something far that arrives, and it has one turn after [`DARK_TURNS`] of them. Small things
    /// come after every other, apart from one turn in [`SMALL_TURN`] of the cards that can wait; out
    /// of turn only if `small_too`.
    fn next(&mut self, turns: &Turns, still: bool, small_too: bool) -> Option<Kind> {
        match (self.coarse.first(), self.near.first(), self.small.first()) {
            (Some((_, coarse)), Some((_, near)), _) => {
                let first = turns.coarse || near.lit && (still || coarse.at_once || turns.in_a_row < DARK_TURNS);
                Some(if first { Kind::Coarse } else { Kind::Near })
            }
            (Some(_), None, _) => Some(Kind::Coarse),
            (None, Some((_, near)), small) => {
                let turn = small.is_some() && !near.urgent && turns.is_of_small();
                Some(if turn { Kind::Small } else { Kind::Near })
            }
            (None, None, small) => small.filter(|_| small_too || turns.is_of_small()).map(|_| Kind::Small),
        }
    }

    fn of(&mut self, kind: Kind) -> &mut Queue {
        match kind {
            Kind::Coarse => &mut self.coarse,
            Kind::Small => &mut self.small,
            Kind::Near => &mut self.near,
        }
    }
}

impl Default for Turns {
    fn default() -> Self {
        Self { coarse: true, in_a_row: 0, redo: true, redo_far: true, since_small: 0 }
    }
}

impl Turns {
    fn is_of_small(&self) -> bool {
        self.since_small + 1 >= SMALL_TURN
    }

    fn took_changed(&mut self) {
        self.redo = false;
        self.since_small += 1;
    }

    fn took_changed_far(&mut self) {
        self.redo_far = false;
        self.since_small = 0;
    }

    fn took(&mut self, kind: Kind) {
        self.coarse = kind != Kind::Coarse;
        self.in_a_row = if self.coarse { 0 } else { self.in_a_row + 1 };
        self.redo = true;
        self.redo_far |= kind == Kind::Small;
        self.since_small = if kind == Kind::Small { 0 } else { self.since_small + 1 };
    }
}

/// Every how many frames all the cards are asked again what size they want, a part in each
/// frame: walking changes it slowly. What moves or is captured is asked at once.
const VISIT_FRAMES: usize = 8;
/// Requests put in order at once.
const REQUESTS_AT_ONCE: usize = 64;
/// A camera that goes farther than this in a frame, in metres, is somewhere else: everything
/// is asked again.
const JUMP: f32 = 5.0;

/// How many cameras can be at work, and how many can start in this frame.
///
/// While a level opens, all of them. Then never more than one starts in a frame: a view
/// is drawn once in the three frames it takes, and four together made one frame in
/// three last four milliseconds more than the others.
///
/// Each one is a whole view: a quarter of the commands of the frame, and its
/// share of culling, lights and bind groups. In a wood there is always a card that
/// would like more texels (every tree that comes nearer), and four cameras never
/// stopped: five views drawn for one seen. A card that has light already, only
/// coarser, waits for one camera: always when the camera is still, once in
/// [`REFRESH_INTERVAL`] frames while it moves, when nobody could tell. So do the far objects that
/// arrive without coarse light (`dark`), a little less: in a town there is one at every step. When
/// they are many two cameras take turns, or what is in front of a car would never have any.
fn capture_budget(opening: bool, urgent: bool, dark: usize, still: bool, frame: u64) -> (usize, usize) {
    let many = dark > DARK_OBJECTS;
    if opening {
        (CAPTURE_CAMERAS, CAPTURE_CAMERAS)
    } else if urgent {
        (CAPTURE_CAMERAS_URGENT, 1)
    } else {
        let interval = if dark > 0 { ARRIVAL_INTERVAL[usize::from(many)] } else { REFRESH_INTERVAL };
        (if many { 2 } else { 1 }, usize::from(still || frame.is_multiple_of(interval)))
    }
}

/// The size to ask for a card that has a capture of `current` texels: it grows as
/// soon as it can, and shrinks only when it is four times too large. A capture
/// that is too sharp costs its texels, a smaller one costs a view.
fn settled_size(current: (u32, u32), wanted: Option<(u32, u32)>) -> Option<(u32, u32)> {
    let side = |size: (u32, u32)| size.0.max(size.1);
    match wanted {
        Some(wanted) if side(wanted) < side(current) && side(wanted) * 4 > side(current) => Some(current),
        wanted => wanted,
    }
}

#[derive(Resource)]
pub struct SurfaceCache {
    room: Room,
    cards: HashMap<Entity, Cards>,
    /// The original render layer of the entities being captured, to restore when
    /// no capture camera uses them any more.
    original_layers: HashMap<Entity, Option<RenderLayers>>,
    /// Temporary fallback capture proxies for `FacetMesh3d` entities currently
    /// being captured.
    card_proxies: HashMap<Entity, Entity>,
    /// When to capture an entity again: see [`RECAPTURE_AFTER`].
    again: HashMap<Entity, Vec<Instant>>,
    /// What could not be drawn yet: when to try again, and how long that wait is.
    resting: HashMap<Look, (Instant, Duration)>,
    /// The same for the cards that were in those pictures. Without it the first in the queue
    /// was the first again at every try, and if that one could never be drawn nothing else of its
    /// material ever was.
    resting_cards: HashMap<(Entity, u32), (Instant, Duration)>,
    /// The places of the scene as they were looked at last, up to `scene_revision`.
    places: Vec<Option<Entity>>,
    place_of: EntityHashMap<u32>,
    scene_revision: u64,
    /// What the cards of each entity wait for, and how many cards that is.
    waiting: EntityHashMap<Vec<Request>>,
    waiting_cards: usize,
    /// Of those, the coarse cards without light, and among these the ones that can wait
    /// ([`Request::is_small`]).
    waiting_coarse: usize,
    waiting_small: usize,
    /// Of those that wait, who has a card that is no longer wanted.
    letting_go: EntityHashSet,
    /// Of those that wait, who has a card that does not wait for the camera to stop
    /// ([`Request::at_once`]).
    urgent: EntityHashSet,
    /// Who waits for a coarse card of a large object ([`Request::urgent`]), near or far.
    dark: EntityHashSet,
    /// There was no place for a coarse card: of those that count, and of those that can wait.
    full: [bool; 2],
    turns: Turns,
    /// When the camera came to where it is, if that was a moment ago.
    arrived: Option<Instant>,
    /// From the camera to where it will be in a moment ([`AHEAD`]).
    lead: Vec3,
    /// How far the coarse cards are wanted, in metres: of what is large from the camera, and of
    /// what looks small ([`COARSE_REACH`], less where they do not all fit).
    coarse_reach: [f32; 2],
    /// Since [`Self::settle_reach`] looked, one of them was more than their part of the atlas, or
    /// had no place because the atlas is full.
    refused: [bool; 2],
    no_place: [bool; 2],
    /// How far the cards of a mesh go: see [`reach_of`].
    reaches: HashMap<AssetId<Mesh>, (Weak<MeshData>, Reach)>,
    /// Who has cards to capture again before the others (`captured_at` 0).
    redo: EntityHashSet,
    /// Their cards, the first to capture first: of what is within [`COARSE_NEAR`] of the camera, and
    /// of what is far. There can be thousands: they are put in order now and then
    /// ([`Self::order_changed`]), in the frame of `ordered_at` and seen from `ordered_from`.
    changed: [Queue; 2],
    ordered_at: u64,
    ordered_from: Vec3,
    /// More changed since.
    more_changed: bool,
    /// Who is to be asked again in this frame.
    visit: EntityHashSet,
    next_visit: usize,
    /// Whose cards the render world does not know yet.
    dirty: EntityHashSet,
    /// How many cards have a capture, the coarse ones apart.
    captured_cards: usize,
    captured_coarse: usize,
    revision: u64,
    frame: u64,
    pub captured_total: u64,
    /// Where the viewer was, and when, to tell whether it moves.
    viewer: Option<(Vec3, Instant)>,
    log_timer: Instant,
}

impl Default for SurfaceCache {
    fn default() -> Self {
        Self {
            room: Room { allocator: PageAllocator::new(ATLAS_SIZE), coarse: 0, shared: false },
            cards: HashMap::default(),
            original_layers: HashMap::default(),
            card_proxies: HashMap::default(),
            again: HashMap::default(),
            resting: HashMap::default(),
            resting_cards: HashMap::default(),
            places: Vec::new(),
            place_of: EntityHashMap::default(),
            scene_revision: 0,
            waiting: EntityHashMap::default(),
            waiting_cards: 0,
            waiting_coarse: 0,
            waiting_small: 0,
            letting_go: EntityHashSet::default(),
            urgent: EntityHashSet::default(),
            dark: EntityHashSet::default(),
            full: [false; 2],
            turns: Turns::default(),
            arrived: None,
            lead: Vec3::ZERO,
            coarse_reach: [COARSE_REACH; 2],
            refused: [false; 2],
            no_place: [false; 2],
            reaches: HashMap::default(),
            redo: EntityHashSet::default(),
            changed: Default::default(),
            ordered_at: 0,
            ordered_from: Vec3::ZERO,
            more_changed: false,
            visit: EntityHashSet::default(),
            next_visit: 0,
            dirty: EntityHashSet::default(),
            captured_cards: 0,
            captured_coarse: 0,
            revision: 0,
            frame: 0,
            captured_total: 0,
            viewer: None,
            log_timer: Instant::now(),
        }
    }
}

impl SurfaceCache {
    pub fn pages_used(&self) -> usize {
        self.room.allocator.page_count() - self.room.allocator.free_page_count()
    }

    fn captured_of(&mut self, coarse: bool) -> &mut usize {
        if coarse { &mut self.captured_coarse } else { &mut self.captured_cards }
    }

    /// Whether `request` can have a place, if there is one.
    fn allows(&self, request: &Request) -> bool {
        !request.coarse || request.lit || self.room.coarse < COARSE_SHARE[usize::from(!request.urgent)]
    }

    /// Whether next to nothing is captured of what counts, with `dark` large objects without coarse
    /// light: in the whole level, or where the camera has just arrived. What a walk leaves behind
    /// is captured one at a time. What looks small is not worth all the cameras: seen from above, a
    /// town has thousands of houses, and not one near card.
    fn is_opening(&self, dark: usize) -> bool {
        let arrived = self.arrived.is_some();
        dark > DARK_OBJECTS && (arrived || self.captured_coarse < OPENING_COARSE)
            || self.waiting_near() > CAPTURE_BACKLOG && self.captured_cards + if arrived { 0 } else { self.captured_coarse } < OPENING_CARDS
    }

    /// How many cards wait, but for the coarse ones without light.
    fn waiting_near(&self) -> usize {
        self.waiting_cards - self.waiting_coarse
    }

    /// How many cameras can be at work and how many can start in this frame: see
    /// [`capture_budget`]. `rests` says who cannot be drawn yet.
    fn pace(&mut self, still: bool, now: Instant, rests: impl Fn(&Self, Entity) -> bool) -> (usize, usize) {
        // The coarse light is captured once: as long as some objects have none, and the atlas has
        // room.
        let dark = if self.full[0] { 0 } else { self.dark.iter().filter(|entity| !rests(self, **entity)).take(DARK_OBJECTS + 1).count() };
        let many = dark > DARK_OBJECTS || self.waiting_near() > CAPTURE_BACKLOG;
        self.arrived = self.arrived.filter(|at| many && now.saturating_duration_since(*at) < ARRIVED);
        // With the camera still, what can wait has its moment: one view in every frame.
        let coarse = dark > 0 || self.waiting_small > 0 && !self.full[1];
        let urgent = still && coarse
            || self.changed[0].left().iter().any(|(entity, _)| !rests(self, *entity))
            || self.urgent.iter().any(|entity| !rests(self, *entity));
        capture_budget(still && self.is_opening(dark), urgent, dark, still, self.frame)
    }

    /// Where the coarse cards do not fit in their part of the atlas they go less far, a tenth at a
    /// time: what is farthest leaves its place, and what comes nearer finds one. So they do where
    /// the near cards take the rest, as long as they have more than what is theirs. They go farther
    /// again when there is room to spare.
    fn settle_reach(&mut self) {
        // Everybody was asked since the last time, and what is not wanted is gone.
        if !self.frame.is_multiple_of(2 * VISIT_FRAMES as u64) {
            return;
        }
        let (refused, no_place) = (std::mem::take(&mut self.refused), std::mem::take(&mut self.no_place));
        for (kind, share) in COARSE_SHARE.into_iter().enumerate() {
            let reach = &mut self.coarse_reach[kind];
            if refused[kind] || no_place[kind] && self.room.coarse > COARSE_LEAST {
                *reach = (*reach * 0.9).max(COARSE_NEAR);
            } else if no_place == [false; 2] && (self.room.coarse as f32) < COARSE_FILL * share as f32 {
                *reach = (*reach * 1.05).min(COARSE_REACH);
            }
        }
    }

    /// Whether what looks like this waits before it is captured again.
    fn rests(&self, look: Look, now: Instant) -> bool {
        self.resting.get(&look).is_some_and(|(until, _)| *until > now)
    }

    /// A capture of what looks like this could not be drawn.
    fn not_drawn(&mut self, look: Look, job: &CaptureJob, now: Instant) {
        rest(&mut self.resting, look, now, RETRY_AFTER, RETRY_AT_MOST);
        for taken in &job.cards {
            rest(&mut self.resting_cards, (job.entity, taken.card), now, RETRY_CARD_AFTER, RETRY_CARD_AT_MOST);
        }
    }

    fn card_rests(&self, entity: Entity, card: u32, now: Instant) -> bool {
        self.resting_cards.get(&(entity, card)).is_some_and(|(until, _)| *until > now)
    }

    /// The rectangle a card is to be captured into, `None` when there is nothing to
    /// capture: what the card no longer wants is freed, and what it wants more is
    /// allocated when a camera is there for it (`start`).
    fn rect_for(&mut self, entity: Entity, card: u32, wanted: Option<(u32, u32)>, start: bool) -> Option<AtlasRect> {
        let cards = self.cards.get_mut(&entity)?;
        let coarse = (card as usize) < cards.coarse;
        let (_, state) = cards.states.get_mut(card as usize)?;
        self.visit.insert(entity);
        let current = state.rect.map(|r| (r.w, r.h));
        if state.pending.is_some_and(|p| Some((p.w, p.h)) != wanted || wanted == current)
            && let Some(rect) = state.pending.take()
        {
            self.room.leave(rect, coarse);
        }
        if wanted != current {
            match wanted {
                None => {
                    if let Some(rect) = state.rect.take() {
                        self.room.leave(rect, coarse);
                    }
                    self.dirty.insert(entity);
                    if std::mem::take(&mut state.captured) {
                        *self.captured_of(coarse) -= 1;
                    }
                    return None;
                }
                Some(_) if !start => return None,
                // Nothing valid to keep: the old rectangle goes now.
                Some(size) if !state.captured => {
                    if let Some(rect) = state.rect.take() {
                        self.room.leave(rect, coarse);
                    }
                    self.dirty.insert(entity);
                    state.rect = self.room.take(size, coarse);
                }
                Some(size) => {
                    if state.pending.is_none() {
                        state.pending = self.room.take(size, coarse);
                    }
                }
            }
        }
        let target = match (state.pending, state.rect, state.captured) {
            (Some(rect), ..) => Some(rect),
            (None, Some(rect), false) => Some(rect),
            _ => None,
        };
        target.filter(|_| start)
    }

    /// The captures of a job are in the atlas.
    fn captured(&mut self, job: &CaptureJob) {
        let Some(Cards { coarse, states, .. }) = self.cards.get_mut(&job.entity) else { return };
        for taken in &job.cards {
            let coarse = (taken.card as usize) < *coarse;
            let Some((_, state)) = states.get_mut(taken.card as usize) else { continue };
            if state.pending == Some(taken.rect) {
                // The new resolution is ready: it takes the place of the old one.
                if let Some(old) = state.rect.replace(taken.rect) {
                    self.room.leave(old, coarse);
                }
                state.pending = None;
                self.dirty.insert(job.entity);
            } else if state.rect == Some(taken.rect) {
                // A recapture rewrites the same texels: the cards on the GPU do not
                // change, and rebuilding the table every frame cost 1 ms of CPU.
                if !state.captured {
                    self.dirty.insert(job.entity);
                }
            } else {
                continue;
            }
            *(if coarse { &mut self.captured_coarse } else { &mut self.captured_cards }) += usize::from(!state.captured);
            state.captured = true;
            self.captured_total += 1;
            state.captured_at = self.captured_total;
        }
        if !states.iter().any(|(_, state)| state.is_to_redo()) {
            self.redo.remove(&job.entity);
        }
        self.visit.insert(job.entity);
    }

    /// Takes the cards of `entity` away, and leaves their places in the atlas.
    fn forget(&mut self, entity: Entity) {
        let Some(cards) = self.cards.remove(&entity) else { return };
        for (index, (_, state)) in cards.states.into_iter().enumerate() {
            let coarse = index < cards.coarse;
            *self.captured_of(coarse) -= usize::from(state.captured);
            for rect in [state.rect, state.pending].into_iter().flatten() {
                self.room.leave(rect, coarse);
            }
        }
        self.stop_waiting(entity);
        self.redo.remove(&entity);
        self.dirty.insert(entity);
    }

    /// Nothing is wanted for the cards of `entity` any more. Returns the list, empty, to be
    /// used again.
    fn stop_waiting(&mut self, entity: Entity) -> Vec<Request> {
        let Some(mut requests) = self.waiting.remove(&entity) else { return Vec::new() };
        self.waiting_cards -= requests.len();
        self.waiting_coarse -= requests.iter().filter(|request| request.coarse && !request.lit).count();
        self.waiting_small -= requests.iter().filter(|request| request.is_small()).count();
        self.letting_go.remove(&entity);
        self.urgent.remove(&entity);
        self.dark.remove(&entity);
        requests.clear();
        requests
    }

    fn wait_for(&mut self, entity: Entity, requests: Vec<Request>) {
        if requests.is_empty() {
            return;
        }
        self.waiting_cards += requests.len();
        self.waiting_coarse += requests.iter().filter(|request| request.coarse && !request.lit).count();
        self.waiting_small += requests.iter().filter(|request| request.is_small()).count();
        if requests.iter().any(|request| request.size.is_none()) {
            self.letting_go.insert(entity);
        }
        if requests.iter().any(|request| request.at_once) {
            self.urgent.insert(entity);
        }
        if requests.iter().any(|request| request.urgent && request.coarse) {
            self.dark.insert(entity);
        }
        self.waiting.insert(entity, requests);
    }

    /// Whether an instance is so far that none of its cards is worth a texel. Said without
    /// looking at the cards: of the objects of a town it is true for most.
    fn how_far(&mut self, instance: &SdfInstance, data: &Arc<MeshData>, camera: Vec3) -> TooFar {
        let known = self.reaches.get(&instance.mesh).filter(|(of, _)| std::ptr::eq(of.as_ptr(), Arc::as_ptr(data))).map(|(_, reach)| *reach);
        let reach = known.unwrap_or_else(|| {
            let reach = reach_of(data);
            self.reaches.insert(instance.mesh, (Arc::downgrade(data), reach));
            reach
        });
        let place = Mat3A::from_mat4(instance.world_from_local);
        let axes = [place.x_axis, place.y_axis, place.z_axis].map(Vec3::from);
        let lengths = Vec3::from_array(axes.map(Vec3::length)).max(Vec3::splat(1e-6));
        // From the camera to the middle of a box.
        let offset = |own: &Around| camera - instance.world_from_local.transform_point3(own.center);
        let distance = reach.own.map_or(f32::MAX, |own| {
            let along = Vec3::from_array(axes.map(|axis| offset(&own).dot(axis))) / lengths;
            (along.abs() - own.half * lengths).max(Vec3::ZERO).length()
        });
        let extent = [reach.extent * lengths.max_element(); 2];
        let too_far = |distance: f32| atlas::desired_resolution(extent, distance, atlas::PAGE_SIZE).is_none();
        TooFar {
            own: too_far(distance),
            own_by_much: too_far(distance / KEEP),
            // The clipmaps are cubes.
            coarse: reach.coarse.is_none_or(|own| {
                let half = axes[0].abs() * own.half.x + axes[1].abs() * own.half.y + axes[2].abs() * own.half.z;
                self.apart(offset(&own), half) > COARSE_REACH
            }),
        }
    }

    /// How far a box is, along the axis where it is the farthest: from the camera, which is at
    /// `offset` from its middle, or from where it will be in a moment.
    fn apart(&self, offset: Vec3, half: Vec3) -> f32 {
        let from = |offset: Vec3| (offset.abs() - half).max_element();
        from(offset).min(from(offset + self.lead))
    }

    /// Takes the cards of the chunks away, of which none has a place in the atlas.
    fn leave_own(&mut self, entity: Entity) {
        if let Some(cards) = self.cards.get_mut(&entity).filter(|cards| cards.states.len() > cards.coarse) {
            cards.states.truncate(cards.coarse);
            cards.states.shrink_to_fit();
            self.dirty.insert(entity);
        }
    }

    /// Looks at what changed in the scene: who left goes, who came or moved is asked again.
    fn follow(&mut self, scene: &SdfSceneSnapshot) {
        self.places.resize(scene.places.len(), None);
        let mut left: Vec<(usize, Entity)> = Vec::new();
        for (place, now) in scene.changed_since(self.scene_revision) {
            let now = now.map(|instance| instance.entity);
            if let Some(before) = std::mem::replace(&mut self.places[place], now).filter(|before| Some(*before) != now) {
                left.push((place, before));
            }
            if let Some(entity) = now {
                self.place_of.insert(entity, place as u32);
                self.visit.insert(entity);
            }
        }
        for (place, entity) in left {
            // It may have another place now.
            if self.place_of.get(&entity) == Some(&(place as u32)) {
                self.place_of.remove(&entity);
                self.visit.remove(&entity);
                self.forget(entity);
            }
        }
        self.scene_revision = scene.revision;
    }

    /// Looks at the scene from `camera`: who came, left or moved, and a part of the others. Whether
    /// the camera is still.
    fn look_around(&mut self, scene: &SdfSceneSnapshot, library: &MeshSdfLibrary, camera: Vec3, now: Instant) -> bool {
        self.follow(scene);
        let moved = self.viewer.replace((camera, now)).map(|(was, at)| (camera - was, now.saturating_duration_since(at).as_secs_f32().max(1e-3)));
        let elsewhere = |far: f32| moved.is_none_or(|(by, _)| by.length() > far);
        if elsewhere(COARSE_NEAR) {
            self.arrived = Some(now);
        }
        self.lead = moved.filter(|_| !elsewhere(JUMP)).map_or(Vec3::ZERO, |(by, seconds)| (by * AHEAD / seconds).clamp_length_max(COARSE_NEAR));
        let count = scene.places.len();
        let slice = if elsewhere(JUMP) { count } else { count.div_ceil(VISIT_FRAMES) };
        for _ in 0..slice {
            self.next_visit = (self.next_visit + 1) % count;
            self.visit.extend(self.places[self.next_visit]);
        }
        for entity in std::mem::take(&mut self.visit) {
            if let Some(instance) = self.instance(scene, entity) {
                self.ask(instance, library, camera);
            }
        }
        moved.is_none_or(|(by, seconds)| by.length() <= STILL_SPEED * seconds)
    }

    fn instance<'a>(&self, scene: &'a SdfSceneSnapshot, entity: Entity) -> Option<&'a SdfInstance> {
        scene.places.get(*self.place_of.get(&entity)? as usize)?.instance.as_ref()
    }

    /// Asks the cards of an instance what size they want, seen from `camera`.
    fn ask(&mut self, instance: &SdfInstance, library: &MeshSdfLibrary, camera: Vec3) {
        let Some(data) = library.get(instance.mesh) else { return };
        if let Some(cards) = self.cards.get_mut(&instance.entity)
            && (cards.mesh != instance.mesh || !std::ptr::eq(cards.of.as_ptr(), Arc::as_ptr(data)))
        {
            // With another detail of its field it has the same cards.
            let as_many = cards.coarse == data.coarse.len() && (cards.states.len() == cards.coarse || cards.states.len() == data.cards().count());
            if cards.mesh == instance.mesh && as_many && cards.states.iter().zip(data.cards()).all(|((card, _), now)| card == now) {
                cards.of = Arc::downgrade(data);
            } else {
                self.forget(instance.entity);
            }
        }
        let far = self.how_far(instance, data, camera);
        let (mut own, mut coarse) = (!far.own, !far.coarse);
        if let Some(cards) = self.cards.get(&instance.entity) {
            let has_some = |states: &[(Card, CardState)]| states.iter().any(|(_, state)| state.has_place());
            let (of_groups, of_chunks) = cards.states.split_at(cards.coarse);
            coarse = coarse || has_some(of_groups);
            own = own || has_some(of_chunks);
        }
        if !own && far.own_by_much && !data.coarse.is_empty() {
            self.leave_own(instance.entity);
        }
        if !own && !coarse {
            self.stop_waiting(instance.entity);
            return;
        }
        let mut requests = self.stop_waiting(instance.entity);
        let (reaches, lead) = (self.coarse_reach, self.lead);
        let new = |card: &Card| (*card, CardState::NEW);
        let Cards { coarse, states, .. } = self.cards.entry(instance.entity).or_insert_with(|| {
            Cards { mesh: instance.mesh, of: Arc::downgrade(data), coarse: data.coarse.len(), states: data.coarse.iter().map(new).collect() }
        });
        if own && states.len() == *coarse {
            states.extend(data.chunk_cards().map(new));
        }
        for (index, (card, state)) in states.iter().enumerate() {
            let seen = Seen::from(card, &instance.world_from_local, camera);
            let size = atlas::desired_resolution([seen.extent.x, seen.extent.y], seen.distance, atlas::PAGE_SIZE);
            let current = state.rect.map(|r| (r.w, r.h));
            let coarse = index < *coarse;
            let wanted = match current {
                _ if coarse => {
                    let reach = reaches[usize::from(size.is_none())] * if current.is_some() { KEEP } else { 1.0 };
                    let apart = |offset: Vec3| (offset.abs() - seen.half).max_element();
                    (apart(seen.offset).min(apart(seen.offset + lead)) <= reach).then(|| atlas::coarse_resolution([seen.extent.x, seen.extent.y]))
                }
                Some(current) if state.captured => settled_size(current, size),
                _ => size,
            };
            if wanted != current || state.pending.is_some() || (wanted.is_some() && !state.captured) {
                // A coarse card is as an object of its size: the far ones that would have no card at
                // all can wait, and so can those that look away.
                let urgent = !state.captured
                    && wanted.is_some_and(|(w, h)| if coarse { size.is_some() && seen.in_view } else { w.max(h) >= URGENT_RESOLUTION });
                requests.push(Request {
                    // First those that matter most for the light: large and near.
                    priority: if coarse { seen.priority() } else { seen.size() },
                    card: index as u32,
                    size: wanted,
                    urgent,
                    at_once: urgent && (!coarse || seen.distance <= COARSE_NEAR),
                    coarse,
                    seen: seen.in_view,
                    lit: state.captured,
                });
            }
        }
        self.wait_for(instance.entity, requests);
    }

    /// Frees the places of the cards that are no longer wanted. A capture in flight writes into
    /// its rectangle: that one is not freed yet.
    fn let_go(&mut self, in_flight: &HashSet<(Entity, u32)>) {
        for entity in self.letting_go.iter().copied().collect::<Vec<_>>() {
            let gone: Vec<u32> = self.waiting[&entity].iter().filter(|request| request.size.is_none()).map(|request| request.card).collect();
            for card in gone {
                if !in_flight.contains(&(entity, card)) {
                    self.rect_for(entity, card, None, false);
                }
            }
        }
    }

    /// The cards that want a capture.
    fn queues(&self) -> Queues {
        let mut queues = Queues::default();
        for (entity, waiting) in &self.waiting {
            for request in waiting.iter().filter(|request| request.size.is_some()) {
                let kind = match request {
                    Request { lit: true, .. } | Request { coarse: false, .. } => Kind::Near,
                    Request { urgent: true, .. } => Kind::Coarse,
                    _ => Kind::Small,
                };
                queues.of(kind).requests.push((*entity, *request));
            }
        }
        queues
    }

    /// The captures of a frame, `free` at most: one camera each, for all the cards that fit in its
    /// picture. `in_flight` are those that have a camera.
    fn captures(
        &mut self,
        scene: &SdfSceneSnapshot,
        mut free: usize,
        in_flight: &mut HashSet<(Entity, u32)>,
        rests: impl Fn(&Self, Entity) -> bool,
        still: bool,
        now: Instant,
    ) -> Vec<Shot> {
        let mut shots: Vec<Shot> = Vec::new();
        if free == 0 {
            return shots;
        }
        self.full = [false; 2];
        self.room.shared = self.captured_coarse + self.waiting_coarse > 0;
        let mut queues = self.queues();
        // Of the far things that changed there can be thousands, as of the small ones: those have
        // one turn in `SMALL_TURN`, and they share it.
        if self.turns.is_of_small() {
            self.far_changed(scene, &mut free, &mut shots, in_flight, &rests, now);
        }
        // A changed material near the camera comes in turn with the cards that wait.
        let first = self.turns.redo;
        if first {
            self.near_changed(scene, &mut free, &mut shots, in_flight, &rests, now);
        }
        self.first_captures(scene, &mut free, &mut queues, &mut shots, in_flight, &rests, (still, false), now);
        if !first {
            self.near_changed(scene, &mut free, &mut shots, in_flight, &rests, now);
        }
        // Nothing near waits any more.
        self.far_changed(scene, &mut free, &mut shots, in_flight, &rests, now);
        // Recapture (R03-20) of the card captured longest ago, every `REFRESH_INTERVAL` frames: it
        // costs a whole view of CPU.
        if free > 0 && self.changed[0].left().is_empty() && self.frame.is_multiple_of(REFRESH_INTERVAL) {
            let coarse = (self.frame / REFRESH_INTERVAL).is_multiple_of(COARSE_REFRESH);
            let shot = [coarse, !coarse].into_iter().find_map(|coarse| self.recapture_oldest(scene, coarse, in_flight, &rests, now));
            free -= usize::from(shot.is_some());
            shots.extend(shot);
        }
        self.first_captures(scene, &mut free, &mut queues, &mut shots, in_flight, &rests, (still, true), now);
        // Nor anything small: the far ones go on alone.
        self.turns.redo_far |= free > 0;
        self.far_changed(scene, &mut free, &mut shots, in_flight, &rests, now);
        shots
    }

    /// A capture of something near with a changed material, if there is any.
    fn near_changed(&mut self, scene: &SdfSceneSnapshot, free: &mut usize, shots: &mut Vec<Shot>, in_flight: &mut HashSet<(Entity, u32)>, rests: &impl Fn(&Self, Entity) -> bool, now: Instant) {
        if *free > 0 && let Some(shot) = self.recapture_changed(scene, 0, in_flight, rests, now) {
            self.turns.took_changed();
            shots.push(shot);
            *free -= 1;
        }
    }

    /// The same of something far, if it is its turn among the small things.
    fn far_changed(&mut self, scene: &SdfSceneSnapshot, free: &mut usize, shots: &mut Vec<Shot>, in_flight: &mut HashSet<(Entity, u32)>, rests: &impl Fn(&Self, Entity) -> bool, now: Instant) {
        if *free > 0 && self.turns.redo_far && let Some(shot) = self.recapture_changed(scene, 1, in_flight, rests, now) {
            self.turns.took_changed_far();
            shots.push(shot);
            *free -= 1;
        }
    }

    /// Puts the cards with a changed material in the order they are captured again: the largest
    /// and nearest first, and the near cards before the coarse ones.
    fn order_changed(&mut self, scene: &SdfSceneSnapshot, camera: Vec3) {
        let mut queues = [Vec::new(), Vec::new()];
        let mut done = Vec::new();
        for &entity in &self.redo {
            let Some((cards, instance)) = self.cards.get(&entity).zip(self.instance(scene, entity)) else {
                done.push(entity);
                continue;
            };
            let mut some = false;
            for (index, (card, state)) in cards.states.iter().enumerate().filter(|(_, (_, state))| state.is_to_redo()) {
                let seen = Seen::from(card, &instance.world_from_local, camera);
                let coarse = index < cards.coarse;
                let request = Request {
                    priority: seen.priority() + if coarse { AFTER_THE_NEAR } else { 0.0 },
                    card: index as u32,
                    size: state.rect.map(|rect| (rect.w, rect.h)),
                    urgent: false,
                    at_once: false,
                    coarse,
                    seen: seen.in_view,
                    lit: true,
                };
                queues[usize::from(seen.distance > COARSE_NEAR)].push((entity, request));
                some = true;
            }
            if !some {
                done.push(entity);
            }
        }
        for entity in done {
            self.redo.remove(&entity);
        }
        self.changed = queues.map(|requests| Queue { requests, next: 0, ordered: 0 });
        (self.ordered_at, self.ordered_from, self.more_changed) = (self.frame, camera, false);
    }

    /// The same, if it was not done for a while.
    fn keep_changed_in_order(&mut self, scene: &SdfSceneSnapshot, camera: Vec3) {
        let since = self.frame.wrapping_sub(self.ordered_at);
        let none_left = self.changed.iter().all(|queue| queue.left().is_empty());
        let again = if self.more_changed {
            none_left || since >= ORDER_AGAIN[0]
        } else {
            !self.redo.is_empty() && since >= ORDER_AGAIN[1] && (none_left || camera.distance(self.ordered_from) > ORDER_AFTER)
        };
        if again {
            self.order_changed(scene, camera);
        }
    }

    /// The next capture of a changed material, with the other cards that fit in its picture.
    fn recapture_changed(
        &mut self,
        scene: &SdfSceneSnapshot,
        queue: usize,
        in_flight: &mut HashSet<(Entity, u32)>,
        rests: &impl Fn(&Self, Entity) -> bool,
        now: Instant,
    ) -> Option<Shot> {
        // What is taken and cannot be captured comes back with the next order.
        while let Some((entity, Request { card, .. })) = self.changed[queue].take() {
            let to_redo = self.cards.get(&entity).and_then(|cards| cards.states.get(card as usize)).is_some_and(|(_, state)| state.is_to_redo());
            if to_redo && !in_flight.contains(&(entity, card)) && !self.card_rests(entity, card, now) && !rests(self, entity) {
                let shot = self.shot_again(scene, entity, card, in_flight);
                if shot.is_some() {
                    return shot;
                }
            }
        }
        None
    }

    /// A new capture of the card that was captured longest ago, among the `coarse` ones or the
    /// others, with those that fit in its picture.
    fn recapture_oldest(
        &self,
        scene: &SdfSceneSnapshot,
        coarse: bool,
        in_flight: &mut HashSet<(Entity, u32)>,
        rests: &impl Fn(&Self, Entity) -> bool,
        now: Instant,
    ) -> Option<Shot> {
        let (_, entity, card) = self
            .cards
            .iter()
            .filter(|(entity, _)| !rests(self, **entity))
            .flat_map(|(entity, cards)| {
                let some = if coarse { 0..cards.coarse } else { cards.coarse..cards.states.len() };
                some.map(move |index| (entity, index as u32, &cards.states[index].1))
            })
            .filter(|(.., state)| state.captured && state.rect.is_some())
            .map(|(entity, card, state)| (state.captured_at, *entity, card))
            .filter(|(_, entity, card)| !in_flight.contains(&(*entity, *card)) && !self.card_rests(*entity, *card, now))
            .min_by_key(|(at, ..)| *at)?;
        self.shot_again(scene, entity, card, in_flight)
    }

    /// A new capture of a card that has one, with the others of its object that fit in the picture.
    fn shot_again(&self, scene: &SdfSceneSnapshot, entity: Entity, card: u32, in_flight: &mut HashSet<(Entity, u32)>) -> Option<Shot> {
        let instance = self.instance(scene, entity)?;
        let states = &self.cards[&entity].states;
        let rect = states[card as usize].1.rect?;
        let mut shot = Shot::new(entity, card, rect, states, &instance.world_from_local);
        in_flight.insert((entity, card));
        for (other, (_, state)) in states.iter().enumerate() {
            let other = other as u32;
            if let Some(rect) = state.rect.filter(|_| state.captured && other != card)
                && !in_flight.contains(&(entity, other))
                && shot.fits(other, (rect.w, rect.h))
            {
                in_flight.insert((entity, other));
                shot.add(other, rect);
            }
        }
        Some(shot)
    }

    /// The captures of the cards that wait, in the order of [`Queues::next`], that is told whether
    /// the camera is `still` and if it is the moment of what looks small (`small_too`).
    #[allow(clippy::too_many_arguments)]
    fn first_captures(
        &mut self,
        scene: &SdfSceneSnapshot,
        free: &mut usize,
        queues: &mut Queues,
        shots: &mut Vec<Shot>,
        in_flight: &mut HashSet<(Entity, u32)>,
        rests: &impl Fn(&Self, Entity) -> bool,
        (still, small_too): (bool, bool),
        now: Instant,
    ) {
        while *free > 0 {
            let Some(kind) = queues.next(&self.turns, still, small_too) else { break };
            let Some((entity, request)) = queues.of(kind).take() else { break };
            let Request { card, size: wanted, .. } = request;
            if !self.allows(&request) {
                // Nor can those after it, that are farther. For a side that nobody sees nothing else
                // has to leave.
                self.refused[usize::from(kind == Kind::Small)] |= request.seen || queues.of(kind).left().iter().any(|(_, request)| request.seen);
                self.full[usize::from(kind == Kind::Small)] = true;
                queues.of(kind).close();
                continue;
            }
            if in_flight.contains(&(entity, card)) || self.card_rests(entity, card, now) || rests(self, entity) {
                continue;
            }
            let no_room = wanted.is_some_and(|size| queues.no_room.contains(&(size, request.coarse)));
            let rect = if no_room { None } else { self.rect_for(entity, card, wanted, true) };
            let Some(rect) = rect else {
                queues.no_room.extend(wanted.map(|size| (size, request.coarse)));
                if kind != Kind::Near {
                    self.no_place[usize::from(kind == Kind::Small)] |= request.seen;
                    self.full[usize::from(kind == Kind::Small)] = true;
                }
                continue;
            };
            let Some(instance) = self.instance(scene, entity) else { continue };
            *free -= 1;
            in_flight.insert((entity, card));
            self.turns.took(kind);
            let for_coarse = kind != Kind::Near;
            let mut shot = Shot::new(entity, card, rect, &self.cards[&entity].states, &instance.world_from_local);
            // The other cards that wait and can be taken from the same picture. With a coarse one the
            // other coarse ones first: a picture is large enough for all those of a floor, and a card
            // that wants more pixels would make it smaller.
            let mut beside = self.waiting.get(&entity).cloned().unwrap_or_default();
            beside.sort_unstable_by(|a, b| (for_coarse && !a.coarse).cmp(&(for_coarse && !b.coarse)).then(a.priority.total_cmp(&b.priority)));
            for request in beside {
                let Request { card: other, size: wanted, .. } = request;
                let can = !in_flight.contains(&(entity, other)) && !self.card_rests(entity, other, now) && self.allows(&request);
                let Some(size) = wanted.filter(|_| can) else { continue };
                if shot.fits(other, size)
                    && let Some(rect) = self.rect_for(entity, other, wanted, true)
                {
                    in_flight.insert((entity, other));
                    shot.add(other, rect);
                }
            }
            shots.push(shot);
        }
    }

    /// Captures the cards of `entity` first, and again a little later.
    fn recapture(&mut self, entity: Entity, now: Instant) {
        let Some(cards) = self.cards.get_mut(&entity) else { return };
        for (_, state) in &mut cards.states {
            state.captured_at = 0;
        }
        self.redo.insert(entity);
        self.more_changed = true;
        self.again.insert(entity, RECAPTURE_AFTER.map(|wait| now + wait).to_vec());
    }

    /// Puts the cards whose time has come in front of the queue.
    fn recapture_due(&mut self, now: Instant) {
        let (cards, redo, more_changed) = (&mut self.cards, &mut self.redo, &mut self.more_changed);
        self.again.retain(|entity, times| {
            let Some(cards) = cards.get_mut(entity) else { return false };
            let waiting = times.len();
            times.retain(|time| *time > now);
            if times.len() < waiting {
                redo.insert(*entity);
                *more_changed = true;
                for (_, state) in &mut cards.states {
                    state.captured_at = 0;
                }
            }
            !times.is_empty()
        });
    }
}

pub(super) fn build(app: &mut App) {
    app.init_resource::<SurfaceCache>()
        .init_resource::<SurfaceCacheSnapshot>()
        .add_plugins(ExtractComponentPlugin::<CardCaptureCamera>::default())
        .add_plugins(bevy::render::extract_resource::ExtractResourcePlugin::<SurfaceCacheSnapshot>::default())
        .add_systems(Startup, spawn_capture_cameras.in_set(super::PatinaPrepares))
        .add_systems(
            PostUpdate,
            // Before propagation: the capture camera must have the right
            // transform in the frame it draws in. It uses the snapshot
            // of the scene of the previous frame (static instances do not change).
            (
                recapture_edited_materials::<StandardMaterial>.run_if(resource_exists::<Messages<AssetEvent<StandardMaterial>>>),
                recapture_edited_materials::<CustomMaterial>.run_if(resource_exists::<Messages<AssetEvent<CustomMaterial>>>),
                recapture_edited_materials::<GraphMaterialAsset>
                    .run_if(resource_exists::<Messages<AssetEvent<GraphMaterialAsset>>>),
                recapture_after_shader_complexity,
                update_surface_cache,
            )
                .chain()
                .before(TransformSystems::Propagate)
                .in_set(super::PatinaPrepares),
        );
}

fn spawn_capture_cameras(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    for index in 0..CAPTURE_CAMERAS {
        let mut image = Image::new_fill(
            Extent3d { width: atlas::PAGE_SIZE, height: atlas::PAGE_SIZE, depth_or_array_layers: 1 },
            TextureDimension::D2,
            &[0, 0, 0, 0],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        );
        image.texture_descriptor.usage =
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST | TextureUsages::RENDER_ATTACHMENT;
        let target = images.add(image);
        commands.spawn((
            Name::new(format!("Patina Card Capture {index}")),
            PatinaInternal,
            CardCaptureCamera { index, job: None },
            // The x axis of a card is the right of Bevy's picture (`cards.rs`).
            (Camera3d::default(), crate::axes::Unmirrored),
            Camera {
                is_active: false,
                order: -100 - index as isize,
                clear_color: ClearColorConfig::Custom(Color::NONE),
                ..default()
            },
            RenderTarget::Image(ImageRenderTarget::from(target)),
            Projection::Orthographic(OrthographicProjection {
                near: 0.0,
                far: 1.0,
                scaling_mode: ScalingMode::Fixed { width: 1.0, height: 1.0 },
                ..OrthographicProjection::default_3d()
            }),
            // `RenderLayers::layer` stops at layer 63.
            RenderLayers::none().with(CAPTURE_LAYER_BASE + index),
            Msaa::Off,
            DepthPrepass,
            DeferredPrepass,
            Tonemapping::None,
            bevy::core_pipeline::tonemapping::DebandDither::Disabled,
        ));
    }
}

/// The box of some cards, in mesh space.
#[derive(Clone, Copy)]
struct Around {
    center: Vec3,
    half: Vec3,
}

impl Around {
    fn cards<'a>(cards: impl Iterator<Item = &'a Card>) -> Option<Self> {
        let ends = cards.map(|card| {
            let half = (0..3).map(|axis| Vec3::from_array(card.axes()[axis]).abs() * card.extent[axis]).sum::<Vec3>();
            (Vec3::from_array(card.center) - half, Vec3::from_array(card.center) + half)
        });
        let (low, high) = ends.reduce(|all, one| (all.0.min(one.0), all.1.max(one.1)))?;
        Some(Self { center: 0.5 * (low + high), half: 0.5 * (high - low) })
    }
}

/// Where the cards of the chunks of a mesh are, and half of the longest side of one. Where the
/// coarse ones are, if it has any.
#[derive(Clone, Copy)]
struct Reach {
    own: Option<Around>,
    extent: f32,
    coarse: Option<Around>,
}

fn reach_of(data: &MeshData) -> Reach {
    Reach {
        own: Around::cards(data.chunk_cards()),
        extent: data.chunk_cards().map(|card| card.extent[0].max(card.extent[1])).fold(0.0, f32::max),
        coarse: Around::cards(data.coarse.iter()),
    }
}

/// What of an instance is too far from the camera to have any card.
#[derive(Clone, Copy)]
struct TooFar {
    own: bool,
    /// So much that the cards of its chunks will not be wanted again at the next step.
    own_by_much: bool,
    coarse: bool,
}

/// The dimensions of a card in the world: half-extents along its axes.
fn world_axes(card: &Card, world_from_local: &Mat4) -> ([Vec3; 3], Vec3) {
    let axes = card.axes();
    let mut out = [Vec3::ZERO; 3];
    let mut extent = Vec3::ZERO;
    for i in 0..3 {
        let w = world_from_local.transform_vector3(Vec3::from_array(axes[i]));
        let len = w.length().max(1e-6);
        out[i] = w / len;
        extent[i] = card.extent[i] * len;
    }
    (out, extent)
}

/// Among the changed cards, what is added to the priority of the coarse ones.
const AFTER_THE_NEAR: f32 = 1e9;

/// A card as it is from the camera.
struct Seen {
    /// Half of its sides in the world, along its axes, and of its box along those of the world.
    extent: Vec3,
    half: Vec3,
    /// From its middle to the camera.
    offset: Vec3,
    /// From the camera to its box: 0 inside.
    distance: f32,
    /// It looks up, or the camera is in front of it.
    in_view: bool,
}

impl Seen {
    fn from(card: &Card, world_from_local: &Mat4, camera: Vec3) -> Self {
        let (axes, extent) = world_axes(card, world_from_local);
        let offset = camera - world_from_local.transform_point3(Vec3::from_array(card.center));
        let outside = Vec3::from_array(std::array::from_fn(|axis| (offset.dot(axes[axis]).abs() - extent[axis]).max(0.0)));
        let half = (0..3).map(|axis| axes[axis].abs() * extent[axis]).sum::<Vec3>();
        let in_view = axes[2].dot(crate::axes::UP) > 0.5 || offset.dot(axes[2]) > -extent.z;
        Self { extent, half, offset, distance: outside.length(), in_view }
    }

    /// The lowest for what is large and near.
    fn size(&self) -> f32 {
        self.distance * self.distance / (self.extent.x * self.extent.y).max(1e-4)
    }

    /// The same, where what looks away comes later.
    fn priority(&self) -> f32 {
        // (Of what the camera is inside of, too.)
        if self.in_view { self.size() } else { (self.size() + 1e-3) * LOOKS_AWAY }
    }
}

/// Whether the Shader Complexity view is on: the meshes are drawn with the
/// colours of their cost, so the cards are not captured meanwhile.
fn shader_complexity_on(active: Option<&crate::visualize::ActiveVisualization>) -> bool {
    active.is_some_and(|active| active.0 == Some(oxide_protocol::visualization::Visualization::ShaderComplexity))
}

/// When the Shader Complexity view is left, the cards captured while it was
/// coming on (the captures already in flight) are recaptured first.
fn recapture_after_shader_complexity(
    active: Option<Res<crate::visualize::ActiveVisualization>>,
    mut was_on: Local<bool>,
    mut cache: ResMut<SurfaceCache>,
) {
    let on = shader_complexity_on(active.as_deref());
    if *was_on && !on {
        let cache = cache.as_mut();
        for (entity, cards) in &mut cache.cards {
            for (_, state) in &mut cards.states {
                state.captured_at = 0;
            }
            cache.redo.insert(*entity);
        }
        cache.more_changed = true;
    }
    *was_on = on;
}

/// A material that was modified or changed: the cards of its entities are recaptured right away.
fn recapture_edited_materials<M: Material>(
    mut events: MessageReader<AssetEvent<M>>,
    entities: Query<(Entity, &MeshMaterial3d<M>)>,
    swapped: Query<Entity, Changed<MeshMaterial3d<M>>>,
    mut cache: ResMut<SurfaceCache>,
) {
    let edited: HashSet<AssetId<M>> =
        events.read().filter_map(|event| if let AssetEvent::Modified { id } = event { Some(*id) } else { None }).collect();
    let edited = entities.iter().filter(|(_, m)| !edited.is_empty() && edited.contains(&m.id())).map(|(entity, _)| entity);
    let now = Instant::now();
    for entity in edited.chain(&swapped) {
        cache.recapture(entity, now);
    }
}

/// What an entity that can be captured has.
type CaptureTarget = (
    Option<&'static mut RenderLayers>,
    Has<Mesh3d>,
    Option<&'static FacetMesh3d>,
    Option<&'static MeshMaterial3d<StandardMaterial>>,
    Option<&'static MeshMaterial3d<GraphMaterialAsset>>,
    Option<&'static MeshMaterial3d<CustomMaterial>>,
);

/// What is tried again when it could not be drawn: a material, for all the objects that
/// have it, or one object, when its material is of a plugin (the ground of a terrain).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Look {
    Material(UntypedAssetId),
    Object(Entity),
}

fn look_of(targets: &Query<CaptureTarget, Without<CardCaptureCamera>>, entity: Entity) -> Look {
    let of = targets.get(entity).ok().and_then(|(_, _, _, standard, graph, custom)| {
        standard.map(|m| m.id().untyped()).or(graph.map(|m| m.id().untyped())).or(custom.map(|m| m.id().untyped()))
    });
    of.map_or(Look::Object(entity), Look::Material)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_surface_cache(
    mut cache: ResMut<SurfaceCache>,
    mut snapshot: ResMut<SurfaceCacheSnapshot>,
    scene: Res<SdfSceneSnapshot>,
    library: Res<MeshSdfLibrary>,
    fallbacks: Res<FacetFallbackMeshes>,
    patina_cameras: Query<(&Camera, &GlobalTransform), (With<Patina>, Without<CardCaptureCamera>)>,
    mut capture_cameras: Query<(&mut CardCaptureCamera, &mut Camera, &mut Transform, &mut Projection)>,
    mut targets: Query<CaptureTarget, Without<CardCaptureCamera>>,
    mut commands: Commands,
    active: Option<Res<crate::visualize::ActiveVisualization>>,
    reports: Res<CaptureReports>,
) {
    let cache = cache.as_mut();
    let now = Instant::now();
    // 1. The captures the render world has copied are valid; the ones just prepared
    //    move on to the copy. Then the layers go back as they were.
    let mut busy = 0;
    for (mut capture, mut camera, _, _) in &mut capture_cameras {
        if let Some(job) = capture.job.as_mut()
            && !job.ready
        {
            job.waited += 1;
            job.ready = job.waited >= CAPTURE_WAIT_FRAMES;
            busy += 1;
            continue;
        }
        camera.is_active = false;
        let index = capture.index;
        let Some(job) = capture.job.as_mut() else { continue };
        job.waited += 1;
        let drawn = match reports.take(index) {
            Some(drawn) => drawn,
            None if job.waited > CAPTURE_WAIT_FRAMES + REPORT_WAIT_FRAMES => false,
            None => continue,
        };
        let look = look_of(&targets, job.entity);
        if drawn {
            cache.captured(job);
            cache.resting.remove(&look);
            for taken in &job.cards {
                cache.resting_cards.remove(&(job.entity, taken.card));
            }
        } else {
            debug!("patina: {} cards of {} ({look:?}) could not be drawn yet, view {:.1} m deep", job.cards.len(), job.entity, job.depth);
            cache.not_drawn(look, job, now);
        }
        capture.job = None;
    }
    // No Patina camera, or the Shader Complexity view (the meshes would be
    // captured with its colours): no new captures.
    let camera = viewer_position(patina_cameras.iter()).filter(|_| !shader_complexity_on(active.as_deref()));
    let Some(camera) = camera else {
        apply_capture_layers(cache, &capture_cameras, &mut targets, &fallbacks, &mut commands);
        return;
    };

    // 2. Cards of the instances: new, gone, desired resolution.
    let still = cache.look_around(&scene, &library, camera, now);
    let place_of = &cache.place_of;
    cache.resting.retain(|look, _| !matches!(look, Look::Object(entity) if !place_of.contains_key(entity)));
    cache.resting_cards.retain(|(entity, _), _| place_of.contains_key(entity));
    cache.recapture_due(now);
    cache.keep_changed_in_order(&scene, camera);
    // What could not be drawn waits; what is no longer wanted can go meanwhile.
    let rests = |cache: &SurfaceCache, entity: Entity| !cache.resting.is_empty() && cache.rests(look_of(&targets, entity), now);
    let mut in_flight: HashSet<(Entity, u32)> = capture_cameras
        .iter()
        .filter_map(|(c, ..)| c.job.as_ref())
        .flat_map(|job| job.cards.iter().map(|taken| (job.entity, taken.card)))
        .collect();
    // All the cameras only while the scene has next to nothing captured (a level
    // that opens). Walking through a wood keeps more than `CAPTURE_BACKLOG` cards
    // waiting all the time (every tree that comes near wants larger ones): with
    // sixteen more views each frame the game ran at half its speed for as long as
    // one walked, for a light that is already there at a coarser size. In a flight
    // over a wood few cards are captured too, but what is seen is on its way out.
    let waiting = cache.waiting_cards;
    cache.frame = cache.frame.wrapping_add(1);
    let (cameras, starts) = cache.pace(still, now, rests);
    let idle = capture_cameras.iter().filter(|(capture, ..)| capture.job.is_none()).count();
    let free = cameras.saturating_sub(busy).min(starts).min(idle);

    // 3. What is no longer wanted leaves its place in the atlas. Then the captures there is a
    //    camera for.
    cache.let_go(&in_flight);
    cache.settle_reach();
    let shots = cache.captures(&scene, free, &mut in_flight, rests, still, now);

    // 4. The capture cameras for this frame.
    let mut shots = shots.into_iter();
    for (mut capture, mut camera, mut transform, mut projection) in &mut capture_cameras {
        if capture.job.is_some() {
            continue;
        }
        let Some(shot) = shots.next() else { continue };
        let (front, size) = shot.view.space();
        let axes = shot.axes;
        // Eye in front of the cards, looking towards the inside of the mesh (−normal).
        *transform = Transform::from_translation(axes[0] * front[0] + axes[1] * front[1] + axes[2] * front[2])
            .looking_to(-axes[2], axes[1]);
        if let Projection::Orthographic(ortho) = projection.as_mut() {
            ortho.near = 0.0;
            ortho.far = size[2];
            ortho.scaling_mode = ScalingMode::Fixed { width: size[0], height: size[1] };
        }
        // No viewport: the camera draws the whole 128×128 image and the copy
        // resamples into the card rectangles. With a partial viewport the
        // screenshots of the Bevy 0.20 window stop arriving.
        camera.is_active = true;
        trace!("patina: capturing {} cards of {:?}: front {front:?}, size {size:?}, axes {axes:?}", shot.cards.len(), shot.entity);
        capture.job = Some(shot.job());
    }
    apply_capture_layers(cache, &capture_cameras, &mut targets, &fallbacks, &mut commands);

    if cache.log_timer.elapsed().as_secs_f32() > 2.0 {
        cache.log_timer = Instant::now();
        let cards: usize = cache.cards.values().map(|cards| cards.states.len()).sum();
        let coarse: usize = cache.cards.values().map(|cards| cards.coarse).sum();
        debug!(
            "patina surface cache: {cards} cards, {} captured, {coarse} coarse ones, {} captured, {} waiting, {} objects without coarse light, {} not drawn yet, {} of {} pages, {} captures in total",
            cache.captured_cards,
            cache.captured_coarse,
            waiting,
            cache.dark.len(),
            cache.resting.len(),
            cache.pages_used(),
            cache.room.allocator.page_count(),
            cache.captured_total
        );
    }
    cache.publish(&mut snapshot);
}

/// `what` could not be drawn: it waits `first`, or twice what it waited before.
fn rest<K: Eq + std::hash::Hash>(resting: &mut HashMap<K, (Instant, Duration)>, what: K, now: Instant, first: Duration, most: Duration) {
    let wait = match resting.get(&what) {
        // Another capture that had started together with the one that failed first.
        Some((until, _)) if *until > now => return,
        Some((_, wait)) => (*wait * 2).min(most),
        None => first,
    };
    resting.insert(what, (now + wait, wait));
}

impl SurfaceCache {
    /// Gives the render world the cards that changed.
    fn publish(&mut self, snapshot: &mut SurfaceCacheSnapshot) {
        if self.dirty.is_empty() {
            return;
        }
        self.revision += 1;
        snapshot.revision = self.revision;
        let cards = Arc::make_mut(&mut snapshot.cards);
        for entity in self.dirty.drain() {
            match self.cards.get(&entity) {
                Some(Cards { states, .. }) => {
                    cards.insert(entity, EntityCards { states: Arc::new(states.clone()), changed: self.revision });
                }
                None => {
                    cards.remove(&entity);
                }
            }
        }
    }
}

/// The render layers of the entities being captured, decided once per frame: the
/// original layer plus those of the cameras capturing them (in preparation or in
/// copy). Entities that no camera uses any more go back to the original layer.
///
/// For `FacetMesh3d` entities (without `Mesh3d`), a temporary [`PatinaCardProxy`]
/// child carrying the cached fallback `Mesh3d` and the entity's material is
/// placed on the capture layers instead, avoiding per-capture Facet view buffers.
#[allow(clippy::type_complexity)]
fn apply_capture_layers(
    cache: &mut SurfaceCache,
    capture_cameras: &Query<(&mut CardCaptureCamera, &mut Camera, &mut Transform, &mut Projection)>,
    targets: &mut Query<CaptureTarget, Without<CardCaptureCamera>>,
    fallbacks: &FacetFallbackMeshes,
    commands: &mut Commands,
) {
    let mut active: HashMap<Entity, Vec<usize>> = HashMap::default();
    for (capture, ..) in capture_cameras.iter() {
        if let Some(job) = &capture.job {
            active.entry(job.entity).or_default().push(CAPTURE_LAYER_BASE + capture.index);
        }
    }
    let finished: Vec<Entity> = cache.original_layers.keys().filter(|e| !active.contains_key(*e)).copied().collect();
    for entity in finished {
        let original = cache.original_layers.remove(&entity).flatten();
        if targets.get(entity).is_err() {
            continue;
        }
        match original {
            Some(original) => {
                commands.entity(entity).try_insert(original);
            }
            None => {
                commands.entity(entity).try_remove::<RenderLayers>();
            }
        }
    }
    let finished_proxies: Vec<Entity> = cache.card_proxies.keys().filter(|e| !active.contains_key(*e)).copied().collect();
    for entity in finished_proxies {
        if let Some(proxy) = cache.card_proxies.remove(&entity) {
            commands.entity(proxy).try_despawn();
        }
    }
    for (entity, extra) in active {
        let Ok((current, has_mesh, facet, standard, graph, custom)) = targets.get(entity) else {
            if let Some(proxy) = cache.card_proxies.remove(&entity) {
                commands.entity(proxy).try_despawn();
            }
            continue;
        };
        if !has_mesh && let Some(facet) = facet {
            // If this entity just switched from Mesh3d to FacetMesh3d mid-capture,
            // restore any previous layer override on the entity itself.
            if let Some(original) = cache.original_layers.remove(&entity) {
                match original {
                    Some(original) => {
                        commands.entity(entity).try_insert(original);
                    }
                    None => {
                        commands.entity(entity).try_remove::<RenderLayers>();
                    }
                }
            }
            let Some(fallback) = fallbacks.get(facet.asset.id(), facet.mesh) else { continue };
            let mut capture_layers = RenderLayers::none();
            for layer in extra {
                capture_layers = capture_layers.with(layer);
            }
            let proxy = match cache.card_proxies.get(&entity).copied() {
                Some(proxy) => {
                    commands.entity(proxy).try_insert((Mesh3d(fallback.clone()), capture_layers));
                    proxy
                }
                None => {
                    let proxy = commands
                        .spawn((
                            Name::new("Patina Card Proxy"),
                            PatinaInternal,
                            PatinaCardProxy,
                            crate::settings::RenderInternal,
                            NotShadowCaster,
                            Mesh3d(fallback.clone()),
                            capture_layers,
                            Transform::IDENTITY,
                            Visibility::Inherited,
                            ChildOf(entity),
                        ))
                        .id();
                    cache.card_proxies.insert(entity, proxy);
                    proxy
                }
            };
            if let Some(material) = graph {
                commands
                    .entity(proxy)
                    .try_remove::<(MeshMaterial3d<StandardMaterial>, MeshMaterial3d<CustomMaterial>)>()
                    .try_insert(material.clone());
            } else if let Some(material) = custom {
                commands
                    .entity(proxy)
                    .try_remove::<(MeshMaterial3d<StandardMaterial>, MeshMaterial3d<GraphMaterialAsset>)>()
                    .try_insert(material.clone());
            } else if let Some(material) = standard {
                commands
                    .entity(proxy)
                    .try_remove::<(MeshMaterial3d<GraphMaterialAsset>, MeshMaterial3d<CustomMaterial>)>()
                    .try_insert(material.clone());
            }
            continue;
        }
        // Regular Mesh3d entity: remove any stale card proxy if it switched back from Facet.
        if let Some(proxy) = cache.card_proxies.remove(&entity) {
            commands.entity(proxy).try_despawn();
        }
        let original = cache.original_layers.entry(entity).or_insert_with(|| current.cloned()).clone();
        let mut wanted = original.unwrap_or_default();
        for layer in extra {
            wanted = wanted.with(layer);
        }
        commands.entity(entity).try_insert(wanted);
    }
}

/// Where the scene is seen from: the active camera with the highest order. In the
/// editor the level's camera has Patina too but is off, and the cards and the
/// foliage must follow the camera of the viewport. `None` without Patina cameras;
/// with all of them off, the first one.
pub(super) fn viewer_position<'a>(cameras: impl Iterator<Item = (&'a Camera, &'a GlobalTransform)>) -> Option<Vec3> {
    cameras.max_by_key(|(camera, _)| (camera.is_active, camera.order)).map(|(_, transform)| transform.translation())
}

/// The light of what is far: from the mesh of a floor or a terrain to what a ray finds there.
#[cfg(test)]
#[path = "far_light_tests.rs"]
mod far_light;

#[cfg(test)]
mod tests {
    use super::*;

    /// The cards of an entity whose mesh is in one piece.
    fn cards_of(states: Vec<(Card, CardState)>) -> Cards {
        Cards { mesh: AssetId::default(), of: Weak::new(), coarse: 0, states }
    }

    /// What the capture cameras photograph is hidden from everyone else. The layers
    /// of the engine (the editor's gizmos on 31, previews, thumbnails, outputs) are
    /// all in the first 64.
    #[test]
    fn capture_layers_are_nobody_elses() {
        let taken = RenderLayers::from_layers(&(0..64).collect::<Vec<_>>());
        for index in 0..CAPTURE_CAMERAS {
            assert!(!taken.intersects(&RenderLayers::none().with(CAPTURE_LAYER_BASE + index)), "camera {index}");
        }
    }

    #[test]
    fn a_card_that_has_light_waits_for_one_camera() {
        let average = |urgent, dark, still| (0..80).map(|frame| capture_budget(false, urgent, dark, still, frame).1).sum::<usize>() as f32 / 80.0;
        assert_eq!(capture_budget(true, false, 0, false, 3), (CAPTURE_CAMERAS, CAPTURE_CAMERAS));
        assert_eq!(average(true, 0, false), 1.0);
        assert_eq!(average(false, 0, true), 1.0);
        assert_eq!(average(false, 0, false), 1.0 / REFRESH_INTERVAL as f32);
        // Far objects that arrive in a walk: one camera, and not in every frame. Two when they are many.
        assert_eq!(average(false, DARK_OBJECTS, false), 1.0 / ARRIVAL_INTERVAL[0] as f32);
        assert_eq!(average(false, DARK_OBJECTS + 1, false), 1.0 / ARRIVAL_INTERVAL[1] as f32);
        assert_eq!([0, 1, DARK_OBJECTS + 1].map(|dark| capture_budget(false, false, dark, false, 8).0), [1, 1, 2]);
    }

    #[test]
    fn coarse_light_and_near_cards_take_turns() {
        let request = |card, priority, urgent, lit| Request { priority, card, size: Some((8, 8)), urgent, at_once: urgent, coarse: card < 100, seen: true, lit };
        let order = |requests: &[Request], still: bool| {
            let mut cache = SurfaceCache::default();
            cache.waiting.insert(Entity::PLACEHOLDER, requests.to_vec());
            let (mut queues, mut turns) = (cache.queues(), Turns::default());
            let mut cards = Vec::new();
            while let Some(kind) = queues.next(&turns, still, true) {
                turns.took(kind);
                cards.push(queues.of(kind).take().unwrap().1.card);
            }
            cards
        };
        // One each, the nearest first.
        let coarse = [request(0, 5.0, true, false), request(1, 2.0, true, false), request(2, 9.0, true, false)];
        let near = [request(100, 1.0, true, false), request(101, 0.5, true, false)];
        assert_eq!(order(&[coarse.as_slice(), &near].concat(), true), [1, 101, 0, 100, 2]);
        // A card that is only to be sharper comes after all the coarse light.
        let sharper = [request(100, 0.1, false, true), request(101, 0.2, false, true)];
        assert_eq!(order(&[coarse.as_slice(), &sharper].concat(), true), [1, 0, 2, 100, 101]);
        // In a walk that is without an end, if it is of what is far.
        let far = coarse.map(|request| Request { at_once: false, ..request });
        let farther = far.map(|request| Request { card: request.card + 10, priority: request.priority + 10.0, ..request });
        assert_eq!(order(&[far.as_slice(), &farther, &sharper].concat(), false), [1, 0, 2, 100, 11, 10, 12, 101]);
        assert_eq!(order(&[far.as_slice(), &near].concat(), false), [1, 101, 0, 100, 2]);
        assert_eq!(order(&[coarse.as_slice(), &sharper].concat(), false), [1, 0, 2, 100, 101]);
        // What is small from here waits for all the others.
        let small = request(3, 0.0, false, false);
        assert_eq!(order(&[&[small, coarse[0]], near.as_slice()].concat(), true), [0, 101, 100, 3]);
        // But a town has thousands of those, and near cards that can wait, with light or without, are
        // never all done: one turn in eight.
        let can_wait: Vec<Request> = (0..20).map(|card| request(100 + card, card as f32, false, card % 2 == 0)).collect();
        let many: Vec<Request> = (0..90).map(|card| request(card, ((card * 37) % 90) as f32, false, false)).collect();
        for still in [true, false] {
            let order = order(&[can_wait.as_slice(), &many].concat(), still);
            let small: Vec<usize> = (0..22).filter(|at| order[*at] < 100).collect();
            assert_eq!(small, [7, 15], "{order:?}");
            assert!(order[22..].iter().all(|card| *card < 100) && order.len() == 110);
            // More than are put in order at once.
            assert!(order.iter().filter(|card| **card < 100).is_sorted_by_key(|card| (*card * 37) % 90));
        }
        // They are not counted among those for which a level is opening.
        let mut cache = SurfaceCache::default();
        cache.wait_for(Entity::PLACEHOLDER, many.clone());
        assert!(!cache.is_opening(0) && cache.is_opening(DARK_OBJECTS + 1) && cache.urgent.is_empty());
        let entity = Entity::from_raw_u32(1).unwrap();
        cache.wait_for(entity, many.iter().map(|request| Request { urgent: true, ..*request }).collect());
        assert!(!cache.is_opening(0) && cache.dark.contains(&entity) && cache.urgent.is_empty());
        // Once some are captured, only for a camera that has just arrived.
        cache.captured_coarse = OPENING_COARSE;
        assert!(!cache.is_opening(DARK_OBJECTS + 1));
        let now = Instant::now();
        cache.arrived = Some(now);
        assert!(cache.is_opening(DARK_OBJECTS + 1));
        assert_eq!(cache.pace(true, now, |_, _| false), (CAPTURE_CAMERAS_URGENT, 1), "one object waits");
        assert!(cache.arrived.is_none());
        // Near cards.
        let near = Entity::from_raw_u32(2).unwrap();
        cache.wait_for(near, (0..=CAPTURE_BACKLOG as u32).map(|card| request(100 + card, 1.0, true, false)).collect());
        assert!(cache.is_opening(0));
        cache.captured_coarse = OPENING_CARDS;
        assert!(!cache.is_opening(0));
        cache.arrived = Some(now);
        assert!(cache.is_opening(0));
        cache.stop_waiting(near);
        cache.stop_waiting(entity);
        cache.stop_waiting(Entity::PLACEHOLDER);
        assert_eq!((cache.waiting_cards, cache.waiting_coarse, cache.waiting_small), (0, 0, 0));
    }

    #[test]
    fn one_view_takes_the_cards_of_a_piece_of_terrain() {
        let mut cache = SurfaceCache::default();
        let entity = Entity::from_raw_u32(1).unwrap();
        let state = CardState { rect: None, pending: None, captured: false, captured_at: 0 };
        // 16 tiles of 4 m that look up, and one that looks aside.
        let mut cards: Vec<(Card, CardState)> = (0..16)
            .map(|i| (Card { center: [(i % 4) as f32 * 4.0, (i / 4) as f32 * 4.0, 0.0], extent: [2.0, 2.0, 0.5], direction: 5 }, state))
            .collect();
        cards.push((Card { center: [0.0; 3], extent: [2.0, 0.5, 2.0], direction: 1 }, state));
        cache.cards.insert(entity, cards_of(cards));
        let wanted = Some((8, 8));
        assert_eq!(cache.rect_for(entity, 0, wanted, false), None, "no camera, no rectangle");
        let rect = cache.rect_for(entity, 0, wanted, true).unwrap();
        let world = Mat4::from_translation(Vec3::new(100.0, 20.0, 5.0));
        let mut shot = Shot::new(entity, 0, rect, &cache.cards[&entity].states, &world);
        for card in 1..17 {
            if shot.fits(card, (8, 8)) {
                let rect = cache.rect_for(entity, card, wanted, true).unwrap();
                shot.add(card, rect);
            }
        }
        let job = shot.job();
        assert_eq!(job.cards.len(), 16, "not the one that looks aside");
        assert!(job.cards.iter().all(|taken| taken.place.size == [0.25; 2]));
        let mirrored = world * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        let place = Shot::new(entity, 0, rect, &cache.cards[&entity].states, &mirrored).job().cards[0].place;
        assert_eq!((place.corner[0], place.size[0]), (1.0, -1.0));
        cache.captured(&job);
        assert!(cache.cards[&entity].states[..16].iter().all(|(_, state)| state.captured));
        assert!(!cache.cards[&entity].states[16].1.captured);
        assert_eq!(cache.captured_total, 16);
        // The same size again: nothing to do.
        assert_eq!(cache.rect_for(entity, 0, wanted, true), None);
    }

    /// A picture with one card of `entity`.
    fn job_of(entity: Entity, card: u32) -> CaptureJob {
        let taken = CapturedCard { card, rect: AtlasRect { x: 0, y: 0, w: 8, h: 8 }, place: CardPlace { corner: [0.0; 2], size: [1.0; 2], depth: [0.0; 2] } };
        CaptureJob { entity, cards: vec![taken], axes: [Vec3::X, Vec3::Y, Vec3::Z], depth: 1.0, ready: true, waited: 0 }
    }

    #[test]
    fn a_material_that_cannot_be_drawn_yet_is_tried_again_less_and_less_often() {
        let mut cache = SurfaceCache::default();
        let (start, bark) = (Instant::now(), Look::Material(AssetId::<StandardMaterial>::default().untyped()));
        let job = job_of(Entity::PLACEHOLDER, 0);
        assert!(!cache.rests(bark, start));
        // Sixteen captures that started together count as one.
        (0..16).for_each(|_| cache.not_drawn(bark, &job, start));
        assert!(cache.rests(bark, start + RETRY_AFTER / 2) && !cache.rests(bark, start + RETRY_AFTER));
        let mut now = start;
        for _ in 0..10 {
            now = cache.resting[&bark].0;
            cache.not_drawn(bark, &job, now);
        }
        assert_eq!(cache.resting[&bark], (now + RETRY_AT_MOST, RETRY_AT_MOST));
    }

    /// One slab of a road that can never be drawn kept the whole road without light.
    #[test]
    fn what_cannot_be_drawn_lets_the_others_of_its_material_pass() {
        let mut cache = SurfaceCache::default();
        let road = Look::Material(AssetId::<StandardMaterial>::default().untyped());
        let bad = Entity::PLACEHOLDER;
        let mut now = Instant::now();
        for _ in 0..12 {
            cache.not_drawn(road, &job_of(bad, 3), now);
            // The road can be tried again, and not with the same card.
            let again = cache.resting[&road].0;
            assert!(!cache.rests(road, again) && cache.card_rests(bad, 3, again) && !cache.card_rests(bad, 4, again));
            cache.resting.remove(&road);
            now = cache.resting_cards[&(bad, 3)].0;
        }
        assert_eq!(cache.resting_cards[&(bad, 3)].1, RETRY_CARD_AT_MOST);
    }

    /// A capture camera whose picture has just been drawn, for the first card of `entity`.
    fn drawn_capture(app: &mut App) -> (Entity, Entity) {
        app.init_resource::<SurfaceCache>()
            .init_resource::<SurfaceCacheSnapshot>()
            .init_resource::<SdfSceneSnapshot>()
            .init_resource::<MeshSdfLibrary>()
            .init_resource::<FacetFallbackMeshes>()
            .init_resource::<CaptureReports>()
            .add_systems(Update, update_surface_cache);
        let entity = app.world_mut().spawn_empty().id();
        let card = Card { center: [0.0; 3], extent: [1.0; 3], direction: 0 };
        let mut cache = app.world_mut().resource_mut::<SurfaceCache>();
        let rect = cache.room.take((8, 8), false).unwrap();
        let state = CardState { rect: Some(rect), pending: None, captured: false, captured_at: 0 };
        cache.cards.insert(entity, cards_of(vec![(card, state)]));
        let mut job = Shot::new(entity, 0, rect, &cache.cards[&entity].states, &Mat4::IDENTITY).job();
        (job.ready, job.waited) = (true, CAPTURE_WAIT_FRAMES);
        let camera = (
            CardCaptureCamera { index: 3, job: Some(job) },
            Camera::default(),
            Transform::IDENTITY,
            Projection::Orthographic(OrthographicProjection::default_3d()),
        );
        (entity, app.world_mut().spawn(camera).id())
    }

    #[test]
    fn a_capture_counts_only_when_everything_in_it_was_drawn() {
        for report in [Some(true), Some(false), None] {
            let mut app = App::new();
            let (entity, camera) = drawn_capture(&mut app);
            let state = |app: &App| {
                let captured = app.world().resource::<SurfaceCache>().cards[&entity].states[0].1.captured;
                (captured, app.world().get::<CardCaptureCamera>(camera).unwrap().job.is_none())
            };
            app.update();
            assert_eq!(state(&app), (false, false), "nobody knows yet");
            assert!(!app.world().get::<Camera>(camera).unwrap().is_active);
            if let Some(drawn) = report {
                app.world().resource::<CaptureReports>().write(3, drawn);
                app.update();
            } else {
                (0..REPORT_WAIT_FRAMES).for_each(|_| app.update());
            }
            assert_eq!(state(&app), (report == Some(true), true), "{report:?}");
            assert_eq!(app.world().resource::<SurfaceCache>().resting.is_empty(), report == Some(true));
        }
    }

    #[test]
    fn a_card_does_not_go_back_and_forth_between_two_sizes() {
        assert_eq!(settled_size((32, 16), Some((64, 32))), Some((64, 32)));
        assert_eq!(settled_size((64, 32), Some((32, 16))), Some((64, 32)));
        assert_eq!(settled_size((64, 32), Some((16, 8))), Some((16, 8)));
        assert_eq!(settled_size((64, 32), None), None);
    }

    #[test]
    fn the_cards_follow_the_scene() {
        let mut library = MeshSdfLibrary::default();
        let mesh = AssetId::from(bevy::asset::uuid::Uuid::from_u128(1));
        library.put_ready(mesh, vec![Card { center: [0.0; 3], extent: [1.0; 3], direction: 0 }]);
        let (mut cache, mut snapshot) = (SurfaceCache::default(), SurfaceCacheSnapshot::default());
        let [a, b] = [1, 2].map(|index| Entity::from_raw_u32(index).unwrap());
        let place = |entity: Entity, changed| super::super::scene::Place {
            instance: Some(SdfInstance { entity, mesh, world_from_local: Mat4::IDENTITY }),
            changed,
        };
        let mut scene = SdfSceneSnapshot { places: [place(a, 1), place(b, 1)].into_iter().collect(), revision: 1, ..default() };
        let look = |scene: &SdfSceneSnapshot, cache: &mut SurfaceCache, snapshot: &mut SurfaceCacheSnapshot| {
            cache.follow(scene);
            for entity in std::mem::take(&mut cache.visit) {
                cache.ask(cache.instance(scene, entity).unwrap(), &library, Vec3::X * 2.0);
            }
            cache.publish(snapshot);
        };
        look(&scene, &mut cache, &mut snapshot);
        assert_eq!((cache.cards.len(), cache.waiting.len()), (2, 2));
        let Request { size, urgent, .. } = cache.waiting[&a][0];
        assert!(urgent);
        let rect = cache.rect_for(a, 0, size, true).unwrap();
        let job = Shot::new(a, 0, rect, &cache.cards[&a].states, &Mat4::IDENTITY).job();
        cache.captured(&job);
        look(&scene, &mut cache, &mut snapshot);
        assert_eq!((cache.captured_cards, cache.waiting.len()), (1, 1), "it has what it wants");
        assert_eq!(snapshot.changed_since(0).collect::<Vec<_>>(), [a]);
        let seen = snapshot.revision;
        look(&scene, &mut cache, &mut snapshot);
        assert_eq!(snapshot.revision, seen);
        // One leaves, and the other takes its place in the same frame.
        scene.places = [place(b, 2), super::super::scene::Place { instance: None, changed: 2 }].into_iter().collect();
        scene.revision = 2;
        look(&scene, &mut cache, &mut snapshot);
        assert!(!cache.cards.contains_key(&a) && cache.cards.contains_key(&b));
        assert_eq!((cache.captured_cards, cache.pages_used(), cache.instance(&scene, b).unwrap().entity), (0, 0, b));
        assert!(snapshot.cards.is_empty());
    }

    /// What was captured longest ago is captured again, the near cards seven times in eight.
    #[test]
    fn the_coarse_cards_have_a_rotation_of_their_own() {
        let mut library = MeshSdfLibrary::default();
        let mesh = AssetId::from(bevy::asset::uuid::Uuid::from_u128(1));
        library.put_ready(mesh, Vec::new());
        let entity = Entity::from_raw_u32(1).unwrap();
        let place = super::super::scene::Place { instance: Some(SdfInstance { entity, mesh, world_from_local: Mat4::IDENTITY }), changed: 1 };
        let scene = SdfSceneSnapshot { places: [place].into_iter().collect(), revision: 1, ..default() };
        let mut cache = SurfaceCache::default();
        cache.follow(&scene);
        // Side by side, and too far from each other for one picture.
        let card = |i: u32| Card { center: [i as f32 * 1000.0, 0.0, 0.0], extent: [1.0; 3], direction: 5 };
        let states = (0..20).map(|i| (card(i), CardState { rect: cache.room.take((8, 8), i < 16), pending: None, captured: true, captured_at: 1 }));
        let states = states.collect();
        cache.cards.insert(entity, Cards { coarse: 16, ..cards_of(states) });
        cache.captured_total = 1;
        let mut of_coarse = 0;
        for turn in 1..=4 * COARSE_REFRESH {
            cache.frame = turn * REFRESH_INTERVAL;
            let shots = cache.captures(&scene, 1, &mut HashSet::default(), |_, _| false, true, Instant::now());
            let job = shots.into_iter().next().unwrap().job();
            of_coarse += job.cards.iter().filter(|taken| taken.card < 16).count();
            cache.captured(&job);
        }
        assert_eq!(of_coarse, 4);
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(recapture_after_shader_complexity).initialize(&mut World::new());
        IntoSystem::into_system(update_surface_cache).initialize(&mut World::new());
    }

    #[test]
    fn the_viewer_is_the_active_camera() {
        let level = (Camera { is_active: false, order: 5, ..default() }, GlobalTransform::from_xyz(1.0, 0.0, 0.0));
        let editor = (Camera::default(), GlobalTransform::from_xyz(2.0, 0.0, 0.0));
        let at = |cameras: &[&(Camera, GlobalTransform)]| viewer_position(cameras.iter().map(|c| (&c.0, &c.1)));
        assert_eq!(at(&[&level, &editor]), Some(Vec3::X * 2.0));
        assert_eq!(at(&[&editor, &level]), Some(Vec3::X * 2.0));
        assert_eq!(at(&[&level]), Some(Vec3::X));
        assert_eq!(at(&[]), None);
    }

    #[test]
    fn a_changed_material_is_captured_again_after_its_shader_is_ready() {
        let mut cache = SurfaceCache::default();
        let entity = Entity::from_raw_u32(1).unwrap();
        let card = Card { center: [0.0; 3], extent: [1.0; 3], direction: 0 };
        let state = CardState { rect: None, pending: None, captured: true, captured_at: 7 };
        cache.cards.insert(entity, cards_of(vec![(card, state)]));
        let at = |cache: &SurfaceCache| cache.cards[&entity].states[0].1.captured_at;
        let done = |cache: &mut SurfaceCache| cache.cards.get_mut(&entity).unwrap().states[0].1.captured_at = 8;
        let start = Instant::now();
        cache.recapture(entity, start);
        assert_eq!(at(&cache), 0);
        done(&mut cache);
        cache.recapture_due(start + Duration::from_millis(100));
        assert_eq!(at(&cache), 8, "too early");
        for wait in RECAPTURE_AFTER {
            cache.recapture_due(start + wait);
            assert_eq!(at(&cache), 0);
            done(&mut cache);
        }
        assert!(cache.again.is_empty());
    }
}
