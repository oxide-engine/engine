//! Procedural content in the level (`docs/procedural.md`).
//!
//! An object with [`ProceduralContent`] says where a graph (`oxide_procedural`) is used. What the
//! graph makes is worked out here, a square of the world at a time, the nearest to who looks
//! first and away from the frame. It is drawn as copies of a few meshes: none of it is an object
//! of the level, and none of it is saved. When the graph, the object, a spline or the ground
//! change, the squares where that can make a difference are made again; what they had stays in
//! view until then.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use bevy::asset::{AssetLoader, LoadContext, LoadState, io::Reader};
use bevy::camera::primitives::Aabb;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::ecs::system::RunSystemOnce;
use bevy::math::Affine3A;
use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::render::renderer::RenderDevice;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use oxide_cvar::{CvarAppExt, CvarHelp, CvarRange};
use oxide_procedural::{Area, EXTENSION, Graph, Ground, Made, Models, NodeId, NodeReport, Path, Placed, Plan, Problem, Setup, Shape};
use oxide_protocol::icon_colors;
use oxide_remote::{EditorOnly, FramedAs};
use oxide_remote::editor::{EditorState, Volume, VolumeShape, VolumeSystems, Volumes};
use oxide_render::facet::BulkInstance;
use oxide_spline::{MeasuredSpline, Spline};
use oxide_terrain::query::GroundCopy;
use oxide_terrain::{Terrain, TerrainQuery, Terrains};

use crate::instances::AssetInstance;
use crate::model_pieces::{self, ModelPieces};
use crate::mosaic::stream;

pub(crate) mod methods;
mod objects;
mod points;
mod solid;
#[cfg(test)]
mod tests;

/// What a graph makes, around this object.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Transform, Visibility)]
pub struct ProceduralContent {
    /// The graph (`.oxproc`).
    pub graph: String,
    /// Another number is another result of the same kind.
    pub seed: u32,
    /// Metres of the area along the axes of the object, which is in the middle of it. Of an
    /// object that has a closed spline too, the area is what is inside that; of one with an
    /// open spline, the ground along it, as wide as the second number.
    pub size: Vec2,
    /// The parameters of the graph that are not what they are by default.
    pub parameters: BTreeMap<String, f32>,
}

impl Default for ProceduralContent {
    fn default() -> Self {
        Self { graph: String::new(), seed: 0, size: Vec2::splat(100.0), parameters: BTreeMap::new() }
    }
}

/// A `.oxproc` of the Content.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct ProceduralGraph(pub Arc<Graph>);

#[derive(Default, TypePath)]
struct GraphLoader;

impl AssetLoader for GraphLoader {
    type Asset = ProceduralGraph;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<ProceduralGraph, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let graph = Graph::from_ron(&String::from_utf8_lossy(&bytes)).map_err(std::io::Error::other)?;
        Ok(ProceduralGraph(Arc::new(graph)))
    }

    fn extensions(&self) -> &[&str] {
        &[EXTENSION]
    }
}

/// How much the game may do for what the graphs make.
#[derive(Resource, Reflect, Clone, Debug)]
#[reflect(Resource)]
pub struct ProceduralSettings {
    #[reflect(@CvarHelp("How many squares of procedural content are given to the background threads at the same time."), @CvarRange::new(1.0, 256.0))]
    pub at_once: u32,
    #[reflect(@CvarHelp("Multiplies the distances up to which procedural content is seen."), @CvarRange::new(0.1, 4.0))]
    pub distance_scale: f32,
}

impl Default for ProceduralSettings {
    fn default() -> Self {
        // Most take less than a frame: with a few at a time the threads would wait.
        Self { at_once: 48, distance_scale: 1.0 }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<ProceduralContent>()
        .init_asset::<ProceduralGraph>()
        .init_asset_loader::<GraphLoader>()
        .init_resource::<Procedural>()
        .init_resource::<ProceduralSettings>()
        .register_cvars::<ProceduralSettings>("procedural")
        .add_systems(PostUpdate, ((notice, follow, points::draw_points.run_if(resource_exists::<EditorState>)).chain(), outline.before(VolumeSystems)).after(TransformSystems::Propagate))
        .add_systems(Update, how_large.run_if(resource_exists::<EditorState>));
    app.world_mut().get_resource_or_init::<oxide_remote::editor::SurfaceRaycasts>().0.push(cast);
}

/// The area of each object in the viewport; that of an object with a spline is the spline.
fn outline(editor: Option<Res<EditorState>>, volumes: Option<ResMut<Volumes>>, contents: Query<(Entity, &ProceduralContent, &GlobalTransform), Without<Spline>>) {
    /// So high that its lines are not in the ground.
    const HEIGHT: f32 = 20.0;
    /// Beyond this it is a line across every view, and is shown only when it is selected.
    const WIDEST: f32 = 400.0;
    let (Some(editor), Some(mut volumes)) = (editor, volumes) else { return };
    for (entity, content, place) in &contents {
        let selected = editor.selection.contains(&entity);
        if selected || content.size.max_element() < WIDEST {
            let shape = VolumeShape::Box { size: content.size.extend(HEIGHT) };
            volumes.offer(Volume { entity, shape, place: *place, color: icon_colors::PROCEDURAL, selected });
        }
    }
}

/// What Frame Selected shows of an object with a graph: its area, or its spline.
fn how_large(
    contents: Query<(&ProceduralContent, Option<&Spline>)>,
    changed: Query<Entity, (With<ProceduralContent>, Or<(Changed<ProceduralContent>, Changed<Spline>)>)>,
    mut without: RemovedComponents<Spline>,
    mut commands: Commands,
) {
    for entity in changed.iter().chain(without.read()) {
        let Ok((content, spline)) = contents.get(entity) else { continue };
        let points = spline.into_iter().flat_map(|spline| &spline.points).map(|point| point.position);
        let half = content.size.extend(0.0) / 2.0;
        let area = Aabb::enclosing(points).unwrap_or_else(|| Aabb::from_min_max(-half, half));
        commands.entity(entity).try_insert(FramedAs(area));
    }
}

/// The squares of what is seen from anywhere, in metres.
const WIDE: f32 = 256.0;
/// Squares of one result, at most: beyond that the area was typed wrong.
const MOST_SQUARES: usize = 20_000;
/// What drawing the squares that are ready takes of a frame.
const BUDGET: Duration = Duration::from_millis(2);
/// The ground is looked at again when it has not changed for this long (s): a brush goes on.
const CALM: f32 = 0.3;
/// How long a terrain that is not there is waited for (s).
const MISSING: f32 = 15.0;
/// How many times its own radius away a model is still seen.
const SEEN: f32 = 1200.0;

/// The mark of the hidden copies of the models.
#[derive(Component)]
struct ProceduralModel;

/// Copies that a graph made.
#[derive(Component)]
struct ProceduralList;

/// What an object was looked at with.
#[derive(Clone, PartialEq)]
struct Source {
    content: ProceduralContent,
    at: Affine3A,
    graph: Handle<ProceduralGraph>,
}

/// What a square has.
#[derive(Default)]
struct Square {
    /// It has to be made; with the ground it was made on, only if that is another.
    asked: Option<Option<u64>>,
    task: Option<Task<Answer>>,
    ground: u64,
    placed: Vec<Placed>,
    /// What is in view, when that is something else than `placed`.
    seen: Vec<Placed>,
    report: Vec<NodeReport>,
    /// What it has is not what is in view.
    undrawn: bool,
    drawn: Vec<Drawn>,
}

struct Drawn {
    model: usize,
    piece: usize,
    entity: Entity,
}

enum Answer {
    /// The ground is what it was.
    Same,
    Made(Made, u64),
    Wrong(Problem),
}

/// One of the results of a graph.
struct Layer {
    plan: Arc<Plan>,
    models: Models,
    /// The number of each of its models among those of [`Procedural::models`].
    looks: Vec<usize>,
    side: f32,
    squares: HashMap<IVec2, Square>,
    /// Which squares are wanted is worked out again.
    unsure: bool,
}

struct Content {
    source: Source,
    /// What its plans were made from.
    setup: Option<Arc<Setup>>,
    graph: Option<Arc<Graph>>,
    /// The corners of the area.
    bounds: Area,
    height: f32,
    layers: Vec<Layer>,
    /// What is wrong with the graph here.
    problems: Vec<Problem>,
    /// What was found to be wrong while its squares were made.
    found: Vec<Problem>,
    /// The graph is on its way.
    waits: bool,
}

impl Content {
    fn found(&mut self, problem: Problem) {
        if !self.found.contains(&problem) {
            self.found.push(problem);
        }
    }
}

/// The ground as those who work see it.
#[derive(Default)]
struct GroundState {
    grounds: Option<QueryState<(Entity, &'static Terrain, &'static GlobalTransform)>>,
    /// What says that a terrain is another: its version (0 while it is on its way), its place.
    version: Vec<(Entity, (u64, u64), Affine3A)>,
    /// Since when it is as it is (s); `None`: everybody knows.
    since: Option<f32>,
    /// Since when a terrain is missing (s).
    missing: Option<f32>,
    /// Only while somebody works with it: who changes the terrain has to copy what is shared.
    copy: Option<Arc<GroundCopy>>,
}

#[derive(Resource, Default)]
pub(crate) struct Procedural {
    contents: EntityHashMap<Content>,
    /// Objects to look at again.
    changed: EntityHashSet,
    models: ModelPieces,
    looks: HashMap<String, usize>,
    ground: GroundState,
    /// Where those who look were when the squares were chosen.
    viewers: Vec<Vec3>,
    /// `None`: not asked yet.
    draws: Option<bool>,
    /// The [`ProceduralSettings::distance_scale`] with which the squares are drawn.
    scale: f32,
    solid: solid::Solid,
    /// The points that are shown, by the graph of their node.
    looked: BTreeMap<String, points::Looked>,
    /// Squares that were worked out since the game began.
    worked: usize,
}

type Moved = Or<(Changed<ProceduralContent>, Changed<Spline>, Changed<GlobalTransform>)>;

/// What changed is written down for [`follow`].
#[expect(clippy::too_many_arguments)]
fn notice(
    mut procedural: ResMut<Procedural>,
    contents: Query<(Entity, &ProceduralContent)>,
    moved: Query<Entity, (With<ProceduralContent>, Moved)>,
    splines: Query<(), (With<Spline>, Or<(Changed<Spline>, Changed<GlobalTransform>, Changed<Name>)>)>,
    mut no_splines: RemovedComponents<Spline>,
    mut gone: RemovedComponents<ProceduralContent>,
    mut graphs: MessageReader<AssetEvent<ProceduralGraph>>,
) {
    let new: HashSet<AssetId<ProceduralGraph>> = graphs
        .read()
        .filter_map(|event| match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => Some(*id),
            _ => None,
        })
        .collect();
    let another_spline = !splines.is_empty() || no_splines.read().count() > 0;
    procedural.changed.extend(moved.iter().chain(gone.read()));
    if new.is_empty() && !another_spline {
        return;
    }
    let Procedural { contents: known, changed, .. } = &mut *procedural;
    changed.extend(contents.iter().map(|(entity, _)| entity).filter(|entity| {
        another_spline || known.get(entity).is_some_and(|content| new.contains(&content.source.graph.id()))
    }));
}

fn follow(world: &mut World) {
    let idle = world.get_resource::<Procedural>().is_none_or(|procedural| procedural.contents.is_empty() && procedural.changed.is_empty());
    if idle {
        return;
    }
    let mut procedural = world.remove_resource::<Procedural>().unwrap();
    procedural.collect();
    procedural.look_again(world);
    if !procedural.contents.is_empty() {
        procedural.follow_ground(world);
        let scale = world.resource::<ProceduralSettings>().distance_scale;
        if std::mem::replace(&mut procedural.scale, scale) != scale {
            procedural.draw_again();
        }
        procedural.choose(world);
        procedural.start(world);
        procedural.draw(world);
    }
    procedural.look_at_points(world);
    procedural.follow_solid(world);
    world.insert_resource(procedural);
}

/// Models were imported again: the graphs are drawn with those of before until the new ones
/// are there.
pub(crate) fn models_changed(world: &mut World) {
    let copies: Vec<Entity> = world.query_filtered::<Entity, With<ProceduralModel>>().iter(world).collect();
    let Some(mut procedural) = world.remove_resource::<Procedural>() else { return };
    procedural.looks.clear();
    procedural.models = ModelPieces::default();
    for copy in copies {
        world.despawn(copy);
    }
    let mut contents = std::mem::take(&mut procedural.contents);
    for layer in contents.values_mut().flat_map(|content| &mut content.layers) {
        layer.looks = layer.models.models.iter().map(|model| procedural.look(world, &model.model)).collect();
    }
    procedural.contents = contents;
    procedural.draw_again();
    world.insert_resource(procedural);
}

fn area_of(square: IVec2, side: f32) -> Area {
    Area::new(square.as_vec2() * side, (square + 1).as_vec2() * side)
}

/// The line that a spline of the level draws in the world.
fn path_of(spline: &Spline, at: &GlobalTransform) -> Path {
    /// A step along it, in metres.
    const STEP: f32 = 2.0;
    let measured = MeasuredSpline::new(spline, at.affine());
    let steps = (measured.length() / STEP).ceil().clamp(1.0, 20_000.0);
    Path::new((0..=steps as u32).map(|step| measured.position(measured.length() * step as f32 / steps)).collect())
}

impl Layer {
    /// How far it is made around who looks.
    fn reach(&self, scale: f32) -> f32 {
        if self.models.draw_distance > 0.0 { self.models.draw_distance * scale } else { f32::INFINITY }
    }

    fn side_for(models: &Models) -> f32 {
        // Large enough for some hundreds of points, small enough not to make much more than is seen.
        if models.draw_distance > 0.0 { 2f32.powf((models.draw_distance / 3.0).log2().round()).clamp(16.0, WIDE) } else { WIDE }
    }

    fn clear(self, world: &mut World) {
        for square in self.squares.into_values() {
            remove(world, square.drawn);
        }
    }
}

fn remove(world: &mut World, drawn: Vec<Drawn>) {
    for Drawn { entity, .. } in drawn {
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
}

/// The ground of the level, for a graph.
struct Level {
    ground: Arc<GroundCopy>,
    /// Without a landscape the ground is flat, as high as the object.
    height: f32,
}

impl oxide_procedural::World for Level {
    fn ground(&self, at: Vec2) -> Option<Ground> {
        if self.ground.is_empty() {
            return Some(Ground { height: self.height, normal: Vec3::Z, layers: [0.0; 8] });
        }
        self.ground.point(at).map(|point| Ground { height: point.position.z, normal: point.normal, layers: point.layers })
    }

    fn layer(&self, name: &str) -> Option<usize> {
        self.ground.layer(name)
    }
}

impl Procedural {
    /// The squares stay where they are, and look another way.
    fn draw_again(&mut self) {
        for layer in self.contents.values_mut().flat_map(|content| &mut content.layers) {
            layer.unsure = true;
            layer.squares.values_mut().for_each(|square| square.undrawn = true);
        }
    }

    /// The objects that changed get their plans.
    fn look_again(&mut self, world: &mut World) {
        // A graph that is on its way is asked about in every frame: it can fail too.
        let waiting = self.contents.iter().filter(|(_, content)| content.waits).map(|(entity, _)| *entity);
        let changed: Vec<Entity> = waiting.chain(self.changed.drain()).collect::<EntityHashSet>().into_iter().collect();
        for entity in changed {
            let before = self.contents.remove(&entity);
            let Some(after) = self.look_at(world, entity, before.as_ref()) else {
                before.into_iter().flat_map(|content| content.layers).for_each(|layer| layer.clear(world));
                self.solid.forget(entity);
                continue;
            };
            let content = self.take_over(world, entity, before, after);
            self.contents.insert(entity, content);
        }
    }

    fn look_at(&mut self, world: &mut World, entity: Entity, before: Option<&Content>) -> Option<Content> {
        let object = world.get_entity(entity).ok()?;
        let content = object.get::<ProceduralContent>()?.clone();
        let at = object.get::<GlobalTransform>().copied().unwrap_or_default();
        let own = object.get::<Spline>().filter(|spline| spline.points.len() > 1).map(|spline| Arc::new(path_of(spline, &at)));
        let is_closed = object.get::<Spline>().is_some_and(|spline| spline.closed && spline.points.len() > 2);
        let graph = match before {
            Some(before) if before.source.content.graph == content.graph => before.source.graph.clone(),
            _ if content.graph.trim().is_empty() => Handle::default(),
            _ => world.resource::<AssetServer>().load(content.graph.trim().replace('\\', "/")),
        };
        let source = Source { at: at.affine(), graph, content };
        let (area, bounds) = match &own {
            Some(path) if is_closed => (Shape::Within(path.clone()), path.bounds()),
            Some(path) => {
                let width = source.content.size.y.max(0.0);
                let (area, half) = (path.bounds(), Vec2::splat(width / 2.0));
                (Shape::Along { path: path.clone(), width }, Area::new(area.min - half, area.max + half))
            }
            None => {
                let (scale, turn, center) = at.to_scale_rotation_translation();
                let half = source.content.size.max(Vec2::ZERO) * scale.truncate().abs() / 2.0;
                let forward = turn * Vec3::X;
                let turn = forward.y.atan2(forward.x);
                let (sin, cos) = turn.sin_cos();
                let around = Vec2::new(half.x * cos.abs() + half.y * sin.abs(), half.x * sin.abs() + half.y * cos.abs());
                (Shape::Rect { center: center.truncate(), half, turn }, Area::new(center.truncate() - around, center.truncate() + around))
            }
        };
        let mut content = Content { bounds, height: source.at.translation.z, layers: Vec::new(), problems: Vec::new(), found: Vec::new(), waits: false, setup: None, graph: None, source };
        let problem = |text: String| Problem { node: None, text };
        if content.source.content.graph.trim().is_empty() {
            content.problems.push(problem("No graph was chosen".to_owned()));
            return Some(content);
        }
        let Some(graph) = world.resource::<Assets<ProceduralGraph>>().get(&content.source.graph).map(|graph| graph.0.clone()) else {
            match world.resource::<AssetServer>().load_state(&content.source.graph) {
                LoadState::Failed(err) => content.problems.push(problem(format!("{} cannot be read: {err}", content.source.content.graph))),
                _ => content.waits = true,
            }
            return Some(content);
        };
        let turn = content.source.at.matrix3.x_axis;
        let setup = Setup {
            area,
            center: content.source.at.translation.truncate(),
            turn: turn.y.atan2(turn.x),
            seed: content.source.content.seed,
            parameters: content.source.content.parameters.clone(),
            splines: splines_of(world, &graph),
            own,
        };
        let setup = Arc::new(setup);
        let (plans, problems) = Plan::all(&graph, &setup);
        content.problems = problems;
        (content.setup, content.graph) = (Some(setup), Some(graph));
        for plan in plans {
            let models = plan.models().cloned().expect("it is of a Place Models node");
            let looks = models.models.iter().map(|model| self.look(world, &model.model)).collect();
            let side = Layer::side_for(&models);
            #[cfg(feature = "physics")]
            if models.collision {
                crate::collision::ahead(world, models.models.iter().map(|model| model.model.clone()));
            }
            content.layers.push(Layer { plan: Arc::new(plan), models, looks, side, squares: HashMap::new(), unsure: true });
        }
        Some(content)
    }

    /// The number of a model.
    fn look(&mut self, world: &mut World, model: &str) -> usize {
        // One that was not there is looked for again.
        let is_there = |known: &usize| self.models.of(*known).is_none_or(|pieces| !pieces.is_empty());
        if let Some(known) = self.looks.get(model).copied().filter(is_there) {
            return known;
        }
        let number = self.models.add(world, ProceduralModel, vec![Box::new(AssetInstance { path: model.to_owned() })]);
        self.looks.insert(model.to_owned(), number);
        number
    }

    /// What was made before is kept: where it is still good, for good; elsewhere until there is
    /// something in its place.
    fn take_over(&mut self, world: &mut World, entity: Entity, before: Option<Content>, mut after: Content) -> Content {
        let Some(mut before) = before else { return after };
        if after.waits {
            // The graph is being read again.
            after.layers = std::mem::take(&mut before.layers);
            return after;
        }
        for layer in before.layers {
            let same = after.layers.iter_mut().find(|new| new.models.node == layer.models.node && new.side == layer.side && new.squares.is_empty());
            let Some(new) = same else {
                layer.clear(world);
                continue;
            };
            let is_drawn_the_same = new.models.models == layer.models.models && new.models.draw_distance == layer.models.draw_distance && new.models.shadows == layer.models.shadows;
            for (place, mut square) in layer.squares {
                // What is being worked out is shown all the same: who drags the area sees it follow.
                if !new.plan.is_same_in(&layer.plan, area_of(place, new.side)) || before.height != after.height {
                    square.asked = Some(None);
                }
                square.undrawn |= !is_drawn_the_same;
                new.squares.insert(place, square);
            }
        }
        self.solid.changed(entity);
        after
    }

    /// Everything is looked at again when the ground has become another.
    fn follow_ground(&mut self, world: &mut World) {
        let grounds = self.ground.grounds.get_or_insert_with(|| world.query());
        grounds.update_archetypes(world);
        let Some(terrains) = world.get_resource::<Terrains>() else { return };
        // A terrain that is not there yet has no number.
        let number = |terrain: &Terrain| terrains.get(&terrain.asset).map_or((0, 0), |state| state.version());
        let version: Vec<_> = grounds.iter_manual(world).map(|(entity, terrain, at)| (entity, number(terrain), at.affine())).collect();
        let now = world.resource::<Time<Real>>().elapsed_secs();
        if version != self.ground.version {
            self.ground.version = version;
            self.ground.since = Some(now);
            self.ground.copy = None;
            self.ground.missing = self.ground.version.iter().any(|(_, version, _)| version.0 == 0).then_some(now);
        }
        if self.ground.since.is_some_and(|since| now - since >= CALM) {
            self.ground.since = None;
            self.contents.values_mut().for_each(|content| content.found.clear());
            for square in self.contents.values_mut().flat_map(|content| &mut content.layers).flat_map(|layer| layer.squares.values_mut()) {
                if square.asked.is_none() {
                    square.asked = Some(Some(square.ground));
                }
            }
        }
    }

    /// Which squares there should be.
    fn choose(&mut self, world: &mut World) {
        let viewers = stream::viewers(world);
        let scale = world.resource::<ProceduralSettings>().distance_scale;
        let smallest = self.contents.values().flat_map(|content| &content.layers).map(|layer| layer.side).fold(WIDE, f32::min);
        let moved = viewers.len() != self.viewers.len() || viewers.iter().zip(&self.viewers).any(|(now, before)| now.distance(*before) > smallest / 8.0);
        if moved {
            self.viewers = viewers;
        }
        let moved = moved | std::mem::take(&mut self.solid.others);
        for (entity, content) in &mut self.contents {
            let mut too_many = false;
            for layer in content.layers.iter_mut().filter(|layer| moved || layer.unsure) {
                layer.unsure = false;
                let reach = layer.reach(scale);
                let (low, high) = ((content.bounds.min / layer.side).floor().as_ivec2(), (content.bounds.max / layer.side).ceil().as_ivec2());
                let mut wanted = HashSet::new();
                let mut want = |low: IVec2, high: IVec2, near: &dyn Fn(Area) -> bool| {
                    let count = (high - low).max(IVec2::ZERO).as_vec2();
                    if count.x * count.y > MOST_SQUARES as f32 {
                        too_many = true;
                        return;
                    }
                    for place in (low.y..high.y).flat_map(|y| (low.x..high.x).map(move |x| IVec2::new(x, y))) {
                        let area = area_of(place, layer.side);
                        if near(area) && layer.plan.touches(area) {
                            wanted.insert(place);
                        }
                    }
                };
                if reach.is_finite() {
                    for viewer in &self.viewers {
                        let at = viewer.truncate();
                        let around = (((at - reach) / layer.side).floor().as_ivec2(), ((at + reach) / layer.side).ceil().as_ivec2());
                        want(low.max(around.0), high.min(around.1), &|area| at.distance(at.clamp(area.min, area.max)) < reach);
                    }
                    if layer.models.collision {
                        for solid in self.solid.areas(*entity) {
                            let around = ((solid.min / layer.side).floor().as_ivec2(), (solid.max / layer.side).ceil().as_ivec2());
                            want(low.max(around.0), high.min(around.1), &|_| true);
                        }
                    }
                } else {
                    want(low, high, &|_| true);
                }
                let gone: Vec<IVec2> = layer.squares.keys().copied().filter(|place| !wanted.contains(place)).collect();
                for place in gone {
                    // Who goes back and forth over an edge does not have it made each time.
                    let area = area_of(place, layer.side);
                    let away = self.viewers.iter().map(|at| at.truncate()).map(|at| at.distance(at.clamp(area.min, area.max))).fold(f32::INFINITY, f32::min);
                    if layer.plan.touches(area) && away < reach + layer.side {
                        continue;
                    }
                    let square = layer.squares.remove(&place).unwrap();
                    remove(world, square.drawn);
                    self.solid.changed(*entity);
                }
                for place in wanted {
                    layer.squares.entry(place).or_insert_with(|| Square { asked: Some(None), ..default() });
                }
            }
            if too_many {
                let text = "The area is too large for models seen up to this distance: give them a shorter one".to_owned();
                content.found(Problem { node: None, text });
            }
        }
    }

    /// What was worked out in the meantime.
    fn collect(&mut self) {
        for (entity, content) in &mut self.contents {
            let mut wrong = Vec::new();
            for layer in &mut content.layers {
                for square in layer.squares.values_mut() {
                    let Some(answer) = square.task.as_mut().and_then(|task| block_on(future::poll_once(task))) else { continue };
                    square.task = None;
                    match answer {
                        Answer::Same => {}
                        Answer::Made(made, ground) => {
                            self.worked += 1;
                            square.ground = ground;
                            square.report = made.report;
                            if square.placed != made.placed {
                                let before = std::mem::replace(&mut square.placed, made.placed);
                                if !std::mem::replace(&mut square.undrawn, true) {
                                    square.seen = before;
                                }
                                self.solid.changed(*entity);
                            }
                        }
                        // Of a graph that is another by now.
                        Answer::Wrong(_) if square.asked == Some(None) => {}
                        Answer::Wrong(problem) => {
                            wrong.push(problem);
                            square.undrawn |= !square.placed.is_empty();
                            square.placed.clear();
                            square.report.clear();
                        }
                    }
                }
            }
            wrong.into_iter().for_each(|problem| content.found(problem));
        }
    }

    /// The squares that wait, the nearest first, as many as there are hands for them.
    fn start(&mut self, world: &mut World) {
        let squares = self.contents.values().flat_map(|content| &content.layers).flat_map(|layer| layer.squares.values());
        let (mut working, mut waiting) = (0, 0);
        squares.for_each(|square| (working, waiting) = (working + usize::from(square.task.is_some()), waiting + usize::from(square.asked.is_some())));
        if waiting + working == 0 {
            self.ground.copy = None;
            return;
        }
        let free = (world.resource::<ProceduralSettings>().at_once.max(1) as usize).saturating_sub(working);
        // A brush is still on it, or a terrain is on its way; one that does not come is not waited for.
        let now = world.resource::<Time<Real>>().elapsed_secs();
        let unsure = self.ground.since.is_some() || self.ground.missing.is_some_and(|since| now - since < MISSING);
        if free == 0 || waiting == 0 || unsure {
            return;
        }
        let ground = match &self.ground.copy {
            Some(copy) => copy.clone(),
            None => {
                let copy = Arc::new(world.run_system_once(|terrain: TerrainQuery| terrain.copy()).unwrap_or_default());
                self.ground.copy.insert(copy).clone()
            }
        };
        let mut nearest: Vec<(f32, Entity, usize, IVec2)> = Vec::new();
        for (entity, content) in &self.contents {
            for (index, layer) in content.layers.iter().enumerate() {
                for (place, _) in layer.squares.iter().filter(|(_, square)| square.asked.is_some() && square.task.is_none()) {
                    let area = area_of(*place, layer.side);
                    let distances = self.viewers.iter().map(|at| at.truncate()).map(|at| at.distance(at.clamp(area.min, area.max)));
                    nearest.push((distances.fold(1e9, f32::min), *entity, index, *place));
                }
            }
        }
        nearest.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1, a.2, a.3.x, a.3.y).cmp(&(b.1, b.2, b.3.x, b.3.y))));
        for (_, entity, index, place) in nearest.into_iter().take(free) {
            let content = self.contents.get_mut(&entity).unwrap();
            let layer = &mut content.layers[index];
            let square = layer.squares.get_mut(&place).unwrap();
            let known = square.asked.take().flatten();
            let (plan, area, level) = (layer.plan.clone(), area_of(place, layer.side), Level { ground: ground.clone(), height: content.height });
            square.task = Some(AsyncComputeTaskPool::get().spawn(async move {
                let around = area.grown(plan.spread());
                let digest = level.ground.digest(around.min, around.max);
                if known == Some(digest) {
                    return Answer::Same;
                }
                match plan.run(&level, area) {
                    Ok(made) => Answer::Made(made, digest),
                    Err(problem) => Answer::Wrong(problem),
                }
            }));
        }
    }

    /// The squares that have something else than what is in view.
    fn draw(&mut self, world: &mut World) {
        // A server has the trees, for who runs into them, and nobody looks at them there.
        if !world.contains_resource::<RenderDevice>() {
            self.contents.values_mut().flat_map(|content| &mut content.layers).flat_map(|layer| layer.squares.values_mut()).for_each(|square| square.undrawn = false);
            return;
        }
        let draws = *self.draws.get_or_insert_with(|| model_pieces::are_drawn(world));
        if draws && self.models.follow(world) {
            self.draw_again();
        }
        let begun = Instant::now();
        let Self { contents, models, .. } = self;
        let scale = world.resource::<ProceduralSettings>().distance_scale;
        for (entity, content) in contents {
            for layer in &mut content.layers {
                let is_ready = !draws || layer.looks.iter().all(|look| models.of(*look).is_some());
                if !is_ready {
                    continue;
                }
                for square in layer.squares.values_mut().filter(|square| square.undrawn) {
                    if begun.elapsed() > BUDGET {
                        return;
                    }
                    square.undrawn = false;
                    let seen = std::mem::take(&mut square.seen);
                    if draws {
                        let drawn = std::mem::take(&mut square.drawn);
                        square.drawn = draw_copies(world, *entity, &layer.models, &layer.looks, models, &square.placed, &seen, scale, drawn);
                    } else {
                        remove(world, std::mem::take(&mut square.drawn));
                        square.drawn = place_objects(world, *entity, &layer.models, &square.placed);
                    }
                }
            }
        }
    }
}

/// The splines of the level that a graph names, by the name of their object.
fn splines_of(world: &mut World, graph: &Graph) -> BTreeMap<String, Arc<Path>> {
    let names: HashSet<String> = graph.nodes.iter().map(|node| node.text("spline")).filter(|name| !name.is_empty()).collect();
    if names.is_empty() {
        return BTreeMap::new();
    }
    let mut splines = world.query::<(Entity, &Name, &Spline, &GlobalTransform)>();
    let mut found: Vec<_> = splines.iter(world).filter(|(_, name, ..)| names.contains(name.as_str())).collect();
    // Of two with the same name it is always the same one.
    found.sort_by_key(|(entity, ..)| std::cmp::Reverse(*entity));
    found.into_iter().map(|(_, name, spline, at)| (name.as_str().to_owned(), Arc::new(path_of(spline, at)))).collect()
}

/// Where a model is put.
fn transform_of(placed: &Placed) -> Transform {
    Transform { translation: placed.point.position, rotation: placed.point.rotation, scale: placed.point.scale }
}

/// How far each thing has come from where it was `seen`: a point keeps its seed when the area is
/// moved. What was not there has not moved.
fn shifts(placed: &[Placed], seen: &[Placed]) -> Vec<Vec3> {
    let was: HashMap<(usize, u64), Vec3> = seen.iter().map(|placed| ((placed.model, placed.point.seed), placed.point.position)).collect();
    placed.iter().map(|placed| was.get(&(placed.model, placed.point.seed)).map_or(Vec3::ZERO, |before| placed.point.position - *before)).collect()
}

/// The lists of a square, in the entities it had where there are some.
#[expect(clippy::too_many_arguments)]
fn draw_copies(world: &mut World, content: Entity, models: &Models, looks: &[usize], pieces: &ModelPieces, placed: &[Placed], seen: &[Placed], scale: f32, before: Vec<Drawn>) -> Vec<Drawn> {
    let mut before: HashMap<(usize, usize), Entity> = before.into_iter().map(|drawn| ((drawn.model, drawn.piece), drawn.entity)).collect();
    let mut drawn = Vec::new();
    let shifts = shifts(placed, seen);
    for (model, look) in looks.iter().enumerate() {
        let places: Vec<(Affine3A, Vec3)> = placed.iter().zip(&shifts).filter(|(placed, _)| placed.model == model).map(|(placed, shift)| (transform_of(placed).compute_affine(), *shift)).collect();
        if places.is_empty() {
            continue;
        }
        for (piece, shape) in pieces.of(*look).into_iter().flat_map(|pieces| pieces.iter()).enumerate() {
            let copies = places.iter().map(|(at, shift)| {
                let world_from_local = *at * shape.local;
                let seen = if models.draw_distance > 0.0 { models.draw_distance * scale } else { shape.radius_at(&world_from_local) * SEEN };
                BulkInstance { world_from_local, draw_distance: seen, foot: default(), shift: *shift }
            });
            let list = shape.copies(copies.collect(), models.shadows);
            let entity = before.remove(&(model, piece)).filter(|entity| world.get_entity(*entity).is_ok());
            let entity = entity.unwrap_or_else(|| world.spawn((Name::new("Procedural Models"), EditorOnly, ProceduralList, Transform::default(), Visibility::default(), ChildOf(content))).id());
            world.entity_mut(entity).insert(list);
            drawn.push(Drawn { model, piece, entity });
        }
    }
    remove(world, before.into_iter().map(|((model, piece), entity)| Drawn { model, piece, entity }).collect());
    drawn
}

/// Where Facet does not draw each model is an object.
fn place_objects(world: &mut World, content: Entity, models: &Models, placed: &[Placed]) -> Vec<Drawn> {
    let place = world.get::<GlobalTransform>(content).copied().unwrap_or_default();
    let objects = placed.iter().filter_map(|placed| {
        let at = GlobalTransform::from(transform_of(placed)).reparented_to(&place);
        let path = models.models.get(placed.model)?.model.clone();
        let object = (Name::new("Procedural Model"), EditorOnly, ProceduralList, at, AssetInstance { path }, ChildOf(content));
        let entity = world.spawn(object).id();
        // Their collisions are with the others (`solid`).
        #[cfg(feature = "physics")]
        world.entity_mut(entity).insert(oxide_physics::NoCollision);
        Some(Drawn { model: placed.model, piece: 0, entity })
    });
    objects.collect()
}

/// A click on what a graph made is a click on the object that has the graph.
fn cast(world: &World, ray: Ray3d) -> Option<(Entity, f32)> {
    let procedural = world.get_resource::<Procedural>()?;
    let mut lists = Vec::new();
    for (entity, content) in &procedural.contents {
        for layer in &content.layers {
            for (place, square) in &layer.squares {
                let area = area_of(*place, layer.side).grown(layer.side / 4.0);
                if !model_pieces::enters(ray.origin, *ray.direction, area.min.extend(-1e6), area.max.extend(1e6)).is_some() {
                    continue;
                }
                lists.extend(square.drawn.iter().map(|drawn| (drawn.entity, &[][..], *entity)));
            }
        }
    }
    model_pieces::hit(world, ray, &lists).map(|(content, _, distance)| (content, distance))
}

impl Procedural {
    /// All that is wrong with an object.
    fn problems_of(&self, content: &Content) -> Vec<Problem> {
        let nothing_to_draw = |layer: &Layer| {
            let models = layer.models.models.iter().zip(&layer.looks);
            let missing = models.filter(|(_, look)| self.models.of(**look).is_some_and(|pieces| pieces.is_empty()));
            missing.map(|(model, _)| Problem { node: Some(layer.models.node), text: format!("There is nothing to draw in {}", model.model) }).collect::<Vec<_>>()
        };
        content.problems.iter().chain(&content.found).cloned().chain(content.layers.iter().flat_map(nothing_to_draw)).collect()
    }
}

/// The points and the milliseconds of each node, in all the squares of an object.
fn report_of(content: &Content) -> Vec<(NodeId, usize, f32)> {
    let mut nodes: BTreeMap<NodeId, (usize, f32)> = BTreeMap::new();
    let mut points: HashSet<NodeId> = HashSet::new();
    for layer in &content.layers {
        let mut own: BTreeMap<NodeId, (usize, f32)> = BTreeMap::new();
        for report in layer.squares.values().flat_map(|square| &square.report) {
            let sum = own.entry(report.node).or_default();
            *sum = (sum.0 + report.points, sum.1 + report.seconds * 1000.0);
        }
        for (node, (count, time)) in own {
            // A node that two results need is run for both, and its points are the same.
            let sum = nodes.entry(node).or_default();
            sum.0 = if points.insert(node) { count } else { sum.0.max(count) };
            sum.1 += time;
        }
    }
    nodes.into_iter().map(|(node, (points, time))| (node, points, time)).collect()
}
