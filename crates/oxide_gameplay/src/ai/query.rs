//! Queries: "which is the best place to go?" (`docs/ai.md`).
//!
//! A query is a file (`.oxquery`, [`AiQuery`]): it makes candidates, drops the wrong ones,
//! gives the others a score and picks. An agent asks with [`AiQueries::ask`] and has the
//! answer some frames later, in the component, in its [`Blackboard`] and as a
//! [`QueryAnswered`] message; behavior trees have a node for it (`Query`).
//!
//! The work of a frame has a limit ([`AiBudget`]): what is not done goes on in the next.
//! Rays and paths are only made for the candidates that can still win ([`super::judge`]).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use oxide_platform::time::Instant;

use bevy::asset::{AssetLoader, LoadContext, io::Reader};
use bevy::ecs::component::ComponentId;
use bevy::ecs::system::{SystemId, SystemState};
use bevy::prelude::*;
use oxide_axes::{UP, ground, over_ground};
use oxide_physics::{CharacterController, Collider};
use oxide_protocol::ai::{AiQuery, Around, Candidate, Generator, Measure, Measured, QUERY_EXTENSION, QueryResult};

use super::Blackboard;
use super::judge::{Judge, Next};
use super::senses::{AiTeam, Attitude, Awareness, Sight, TeamRelations};
use crate::nav::{CurrentNavMesh, NavAgent, NavMesh};

/// A `.oxquery` of the Content.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct QueryAsset(pub Arc<AiQuery>);

#[derive(Default, TypePath)]
struct QueryLoader;

impl AssetLoader for QueryLoader {
    type Asset = QueryAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<QueryAsset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        AiQuery::from_ron(&String::from_utf8_lossy(&bytes))
            .map(|query| QueryAsset(Arc::new(query)))
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }

    fn extensions(&self) -> &[&str] {
        &[QUERY_EXTENSION]
    }
}

/// What queries and senses may take of a frame: more agents wait longer for their answers,
/// the game does not slow down.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Default)]
pub struct AiBudget {
    /// For the queries, in microseconds.
    pub query_micros: u32,
    /// Rays of the senses.
    pub sight_rays: u32,
}

impl Default for AiBudget {
    fn default() -> Self {
        Self { query_micros: 500, sight_rays: 200 }
    }
}

/// A question.
#[derive(Clone, Debug, Default)]
pub struct QueryAsk {
    /// The file under Content, or the name of a query made in code ([`Queries`]).
    pub query: String,
    /// The query itself, when it has no name.
    pub given: Option<Arc<AiQuery>>,
    /// Under which name the answer is kept, also in the [`Blackboard`].
    pub key: String,
    /// Who the question is about ([`Around::Target`]).
    pub target: Option<Entity>,
    /// The places of [`Around::Named`].
    pub places: HashMap<String, Vec<Vec3>>,
    /// Every candidate measured to the end, to show them.
    pub full: bool,
}

impl QueryAsk {
    /// The answer is kept under `key`.
    pub fn new(query: impl Into<String>, key: impl Into<String>) -> Self {
        Self { query: query.into(), key: key.into(), ..default() }
    }

    pub fn target(mut self, target: Entity) -> Self {
        self.target = Some(target);
        self
    }

    pub fn places(mut self, name: impl Into<String>, places: impl IntoIterator<Item = Vec3>) -> Self {
        self.places.insert(name.into(), places.into_iter().collect());
        self
    }
}

/// A candidate that was not dropped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QueryPlace {
    pub place: Vec3,
    /// The object it stands for, when candidates are objects.
    pub entity: Option<Entity>,
    /// 0–1.
    pub score: f32,
}

#[derive(Clone, Debug)]
pub struct QueryAnswer {
    pub key: String,
    /// `None`: no candidate was good.
    pub best: Option<QueryPlace>,
    /// With `Pick::All` all of them, from the best; else the ones measured to the end.
    pub all: Vec<QueryPlace>,
    /// How it was found, for the editor.
    pub result: Arc<QueryResult>,
}

/// On who asks: its questions and their last answers.
#[derive(Component, Clone, Debug, Default)]
pub struct AiQueries {
    asked: Vec<QueryAsk>,
    waiting: Vec<String>,
    /// The latest first, one for each key.
    answers: Vec<QueryAnswer>,
}

impl AiQueries {
    /// Asks, unless a question with this key is waiting for its answer.
    pub fn ask(&mut self, ask: QueryAsk) {
        if !self.is_waiting(&ask.key) {
            self.waiting.push(ask.key.clone());
            self.asked.push(ask);
        }
    }

    /// The questions without an answer yet.
    pub fn waiting(&self) -> impl Iterator<Item = &str> {
        self.waiting.iter().map(String::as_str)
    }

    pub fn is_waiting(&self, key: &str) -> bool {
        self.waiting.iter().any(|waiting| waiting == key)
    }

    /// The last answer to the question with this key.
    pub fn answer(&self, key: &str) -> Option<&QueryAnswer> {
        self.answers.iter().find(|answer| answer.key == key)
    }

    pub fn answers(&self) -> &[QueryAnswer] {
        &self.answers
    }
}

/// An answer arrived.
#[derive(Message, Clone, Debug)]
pub struct QueryAnswered {
    pub entity: Entity,
    pub key: String,
    pub best: Option<QueryPlace>,
}

/// The queries made in code, by name.
#[derive(Resource, Default)]
pub struct Queries(pub HashMap<String, Arc<AiQuery>>);

/// What a generator or a test of the game is given.
#[derive(Clone, Debug)]
pub struct QueryInput {
    pub asker: Entity,
    pub target: Option<Entity>,
    /// For a test, the candidates to measure, in the order of its answer; for a generator, none.
    pub candidates: Vec<QueryPlace>,
}

type MakePlaces = SystemId<In<QueryInput>, Vec<QueryPlace>>;
type MeasurePlaces = SystemId<In<QueryInput>, Vec<Option<f32>>>;

/// The generators and the tests written by the game.
#[derive(Resource, Default)]
pub struct CustomQueries {
    generators: HashMap<String, MakePlaces>,
    tests: HashMap<String, MeasurePlaces>,
}

impl CustomQueries {
    pub fn generators(&self) -> impl Iterator<Item = &String> {
        self.generators.keys()
    }

    pub fn tests(&self) -> impl Iterator<Item = &String> {
        self.tests.keys()
    }
}

/// To register queries, generators and tests while building the app.
pub trait QueryAppExt {
    fn add_query(&mut self, name: impl Into<String>, query: AiQuery) -> &mut Self;
    /// `Generator::Custom(name)`: a system that gives candidates.
    fn add_query_generator<M>(&mut self, name: impl Into<String>, system: impl IntoSystem<In<QueryInput>, Vec<QueryPlace>, M> + 'static) -> &mut Self;
    /// `Measure::Custom(name)`: a system that gives a number for each candidate; `None`
    /// drops it.
    fn add_query_test<M>(&mut self, name: impl Into<String>, system: impl IntoSystem<In<QueryInput>, Vec<Option<f32>>, M> + 'static) -> &mut Self;
}

impl QueryAppExt for App {
    fn add_query(&mut self, name: impl Into<String>, query: AiQuery) -> &mut Self {
        self.world_mut().get_resource_or_init::<Queries>().0.insert(name.into(), Arc::new(query));
        self
    }

    fn add_query_generator<M>(&mut self, name: impl Into<String>, system: impl IntoSystem<In<QueryInput>, Vec<QueryPlace>, M> + 'static) -> &mut Self {
        let system = self.world_mut().register_system(system);
        self.world_mut().get_resource_or_init::<CustomQueries>().generators.insert(name.into(), system);
        self
    }

    fn add_query_test<M>(&mut self, name: impl Into<String>, system: impl IntoSystem<In<QueryInput>, Vec<Option<f32>>, M> + 'static) -> &mut Self {
        let system = self.world_mut().register_system(system);
        self.world_mut().get_resource_or_init::<CustomQueries>().tests.insert(name.into(), system);
        self
    }
}

/// A question being answered.
struct Job {
    asker: Entity,
    ask: QueryAsk,
    asset: Option<Handle<QueryAsset>>,
    since: Instant,
    work: Option<Work>,
    micros: f32,
    frames: u32,
}

/// After the candidates are made.
struct Work {
    judge: Judge,
    places: Vec<QueryPlace>,
    /// Who and where each [`Around`] is, looked for once.
    around: Vec<(Around, Vec<Spot>)>,
    navmesh: Arc<NavMesh>,
    rays: u32,
    paths: u32,
    problem: String,
}

/// Somebody or some place of an [`Around`]: on the ground.
#[derive(Clone, Copy, Debug)]
struct Spot {
    place: Vec3,
    entity: Option<Entity>,
}

#[derive(Resource, Default)]
pub(super) struct Jobs {
    running: VecDeque<Job>,
    /// Kept in memory as long as somebody may ask again.
    assets: HashMap<String, Handle<QueryAsset>>,
    dice: u64,
    /// What the queries took in this frame.
    pub micros: f32,
}

/// A file that does not arrive is not there.
const WAITS_FOR_FILE: std::time::Duration = std::time::Duration::from_secs(5);
/// The answers kept in the component, one for each key.
const ANSWERS_KEPT: usize = 16;
/// The candidates written in a result: the best ones are first.
const CANDIDATES_KEPT: usize = 500;

pub(super) fn plugin(app: &mut App) {
    if app.is_plugin_added::<AssetPlugin>() {
        app.init_asset::<QueryAsset>().register_asset_loader(QueryLoader);
    }
    app.init_resource::<Jobs>()
        .init_resource::<Queries>()
        .init_resource::<CustomQueries>()
        .init_resource::<AiBudget>()
        .register_type::<AiBudget>()
        .add_message::<QueryAnswered>();
}

type Needs<'w, 's> = (Sight<'w, 's>, Option<Res<'w, CurrentNavMesh>>);

/// Answers the questions, as many as fit in the time of a frame.
pub(super) fn answer(world: &mut World, needs: &mut SystemState<Needs>, asking: &mut QueryState<(Entity, &mut AiQueries), Changed<AiQueries>>) {
    let started = Instant::now();
    let mut jobs = std::mem::take(&mut *world.resource_mut::<Jobs>());
    for (asker, mut queries) in asking.iter_mut(world) {
        if queries.asked.is_empty() {
            continue;
        }
        for ask in std::mem::take(&mut queries.asked) {
            jobs.running.push_back(Job { asker, ask, asset: None, since: started, work: None, micros: 0.0, frames: 0 });
        }
    }
    let budget = world.resource::<AiBudget>().query_micros as f32;
    let (mut unfinished, mut worked) = (VecDeque::new(), false);
    while let Some(mut job) = jobs.running.pop_front() {
        let spent = |since: Instant| since.elapsed().as_secs_f32() * 1e6;
        // Something is done in every frame, however little time there is.
        if worked && spent(started) >= budget {
            unfinished.push_back(job);
            continue;
        }
        worked = true;
        let begun = Instant::now();
        job.frames += 1;
        let result = loop {
            match step(world, needs, &mut jobs, &mut job) {
                Step::More if spent(started) >= budget => break Step::Later,
                Step::More => {}
                other => break other,
            }
        };
        job.micros += spent(begun);
        match result {
            Step::Done => {
                jobs.dice = jobs.dice.wrapping_add(1);
                let dice = jobs.dice;
                finish(world, job, dice);
            }
            Step::Gone => {}
            _ => unfinished.push_back(job),
        }
    }
    jobs.running = unfinished;
    jobs.micros = started.elapsed().as_secs_f32() * 1e6;
    *world.resource_mut::<Jobs>() = jobs;
}

enum Step {
    More,
    /// It waits for its file, or for the next frame.
    Later,
    Done,
    /// Who asked is no more.
    Gone,
}

fn step(world: &mut World, needs: &mut SystemState<Needs>, jobs: &mut Jobs, job: &mut Job) -> Step {
    if world.get::<AiQueries>(job.asker).is_none() {
        return Step::Gone;
    }
    let Some(work) = &mut job.work else {
        let query = match find(world, jobs, job) {
            Ok(Some(query)) => query,
            Ok(None) => return Step::Later,
            Err(problem) => {
                warn!("ai: {problem}");
                job.work = Some(Work {
                    judge: Judge::new(default(), 0, false, |_| 0.0),
                    places: Vec::new(),
                    around: Vec::new(),
                    navmesh: Arc::new(NavMesh::empty(default())),
                    rays: 0,
                    paths: 0,
                    problem,
                });
                return Step::Done;
            }
        };
        job.work = Some(begin(world, jobs, job.asker, &job.ask, query));
        return Step::More;
    };
    match work.judge.next() {
        Next::Done => Step::Done,
        Next::All(test) => {
            let query = work.judge.query.clone();
            let going = work.judge.going();
            let values = match &query.tests[test].measure {
                Measure::Custom(name) => {
                    let input = QueryInput { asker: job.asker, target: job.ask.target, candidates: going.iter().map(|index| work.places[*index]).collect() };
                    let system = world.resource::<CustomQueries>().tests.get(name).copied();
                    match system.map(|system| world.run_system_with(system, input)) {
                        Some(Ok(values)) => values,
                        Some(Err(error)) => {
                            work.problem = format!("the test \"{name}\" of the game: {error}");
                            Vec::new()
                        }
                        None => {
                            work.problem = format!("the game has no test \"{name}\"");
                            Vec::new()
                        }
                    }
                }
                measure => going.iter().map(|index| cheap(&work.around, measure, work.places[*index])).collect(),
            };
            work.judge.all(test, &values);
            Step::More
        }
        Next::One { candidate, test } => {
            let query = work.judge.query.clone();
            let place = work.places[candidate];
            let value = match &query.tests[test].measure {
                Measure::Sight { to, eyes, aim } => {
                    let (sight, _) = needs.get(world).expect("the parameters of the senses are valid");
                    let from = place.place + UP * *eyes;
                    let others = spots(&work.around, to);
                    let seen = others.iter().filter(|other| {
                        work.rays += 1;
                        let ignore = [Some(job.asker), other.entity, place.entity];
                        sight.between(from, other.place + UP * *aim, &ignore).0 > 0.5
                    });
                    let seen = seen.count();
                    (!others.is_empty()).then(|| seen as f32 / others.len() as f32)
                }
                Measure::Path { from } => {
                    let mut shortest: Option<f32> = None;
                    for from in spots(&work.around, from) {
                        work.paths += 1;
                        if let Some(way) = work.navmesh.find_path(from.place, place.place) {
                            let length = way.windows(2).map(|pair| pair[0].distance(pair[1])).sum::<f32>();
                            shortest = Some(shortest.map_or(length, |shortest| shortest.min(length)));
                        }
                    }
                    shortest
                }
                measure => cheap(&work.around, measure, place),
            };
            work.judge.one(candidate, test, value);
            Step::More
        }
    }
}

/// The query of a question; `None`: its file is on its way.
fn find(world: &World, jobs: &mut Jobs, job: &mut Job) -> Result<Option<Arc<AiQuery>>, String> {
    if let Some(given) = &job.ask.given {
        return Ok(Some(given.clone()));
    }
    if let Some(query) = world.resource::<Queries>().0.get(&job.ask.query) {
        return Ok(Some(query.clone()));
    }
    let path = &job.ask.query;
    if path.is_empty() {
        return Err("a question without a query".to_owned());
    }
    let (Some(server), Some(assets)) = (world.get_resource::<AssetServer>(), world.get_resource::<Assets<QueryAsset>>()) else {
        return Err(format!("there is no query \"{path}\""));
    };
    let handle = job.asset.get_or_insert_with(|| jobs.assets.entry(path.clone()).or_insert_with(|| server.load(path.clone())).clone());
    if let Some(QueryAsset(query)) = assets.get(&*handle) {
        return Ok(Some(query.clone()));
    }
    let failed = server.load_state(&*handle).is_failed();
    if failed || job.since.elapsed() > WAITS_FOR_FILE {
        jobs.assets.remove(path);
        return Err(format!("the query \"{path}\" cannot be read"));
    }
    Ok(None)
}

fn begin(world: &mut World, jobs: &mut Jobs, asker: Entity, ask: &QueryAsk, query: Arc<AiQuery>) -> Work {
    let navmesh = world.get_resource::<CurrentNavMesh>().map_or_else(|| Arc::new(NavMesh::empty(default())), |mesh| mesh.0.clone());
    let mut work = Work { judge: Judge::new(query.clone(), 0, false, |_| 0.0), places: Vec::new(), around: Vec::new(), navmesh, rays: 0, paths: 0, problem: String::new() };
    let mut wanted: Vec<&Around> = query.generators.iter().filter_map(Generator::around).collect();
    for test in query.tests.iter().filter(|test| test.enabled) {
        match &test.measure {
            Measure::Distance { to, .. } | Measure::Sight { to, .. } => wanted.push(to),
            Measure::Height { over } => wanted.push(over),
            Measure::Crowding { of, .. } => wanted.push(of),
            Measure::Path { from } => wanted.push(from),
            Measure::Direction { at, towards } => wanted.extend([at, towards]),
            Measure::Custom(_) => {}
        }
    }
    for around in wanted {
        if !work.around.iter().any(|(known, _)| known == around) {
            let spots = who_is(world, asker, ask, around, &mut work.problem);
            work.around.push((around.clone(), spots));
        }
    }
    let mut roll = || {
        // SplitMix64.
        jobs.dice = jobs.dice.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = jobs.dice;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1_u64 << 24) as f32
    };
    for generator in &query.generators {
        let left = AiQuery::MOST_CANDIDATES.saturating_sub(work.places.len());
        let places = make(world, &mut work, asker, ask, generator, &mut roll);
        work.places.extend(places.into_iter().take(left));
    }
    if work.places.is_empty() && work.problem.is_empty() {
        work.problem = "no candidates here".to_owned();
    }
    let farthest = |measure: &Measure| match measure {
        Measure::Path { from } => {
            let from = spots(&work.around, from);
            work.places.iter().filter_map(|place| nearest(from, place.place)).fold(0.0, f32::max)
        }
        _ => 0.0,
    };
    work.judge = Judge::new(query, work.places.len(), ask.full, farthest);
    work
}

fn spots<'a>(around: &'a [(Around, Vec<Spot>)], which: &Around) -> &'a [Spot] {
    around.iter().find(|(known, _)| known == which).map_or(&[], |(_, spots)| spots)
}

fn nearest(spots: &[Spot], place: Vec3) -> Option<f32> {
    spots.iter().map(|spot| spot.place.distance(place)).reduce(f32::min)
}

/// The candidates of a generator.
fn make(world: &mut World, work: &mut Work, asker: Entity, ask: &QueryAsk, generator: &Generator, roll: &mut impl FnMut() -> f32) -> Vec<QueryPlace> {
    let at = |place: Vec3| QueryPlace { place, entity: None, score: 0.0 };
    let around: Vec<Spot> = generator.around().map(|around| spots(&work.around, around).to_vec()).unwrap_or_default();
    let mesh = work.navmesh.clone();
    let needs_mesh = matches!(generator, Generator::Grid { on_navmesh: true, .. } | Generator::Ring { on_navmesh: true, .. } | Generator::Navmesh { .. });
    if needs_mesh && mesh.grid_size().is_none() {
        work.problem = "there is no navmesh in this level".to_owned();
        return Vec::new();
    }
    // The ground can rise and fall from there to here.
    let put = |centre: Vec3, offset: Vec2, on_navmesh: bool| {
        let place = over_ground(ground(centre) + offset, centre.z);
        if on_navmesh { mesh.surface_at(place, 2.0 + offset.length()) } else { Some(place) }
    };
    let mut out = Vec::new();
    match generator {
        Generator::Grid { half_size, spacing, on_navmesh, .. } => {
            let steps = (half_size / spacing).floor() as i32;
            for spot in &around {
                for x in -steps..=steps {
                    for y in -steps..=steps {
                        out.extend(put(spot.place, Vec2::new(x as f32, y as f32) * *spacing, *on_navmesh).map(at));
                    }
                }
            }
        }
        Generator::Ring { inner, outer, rings, points, on_navmesh, .. } => {
            for spot in &around {
                for ring in 0..*rings {
                    let radius = if *rings > 1 { inner + (outer - inner) * ring as f32 / (*rings - 1) as f32 } else { *outer };
                    for point in 0..*points {
                        // Every other circle is turned by half a step: the points do not line up.
                        let angle = (point as f32 + (ring % 2) as f32 * 0.5) / *points as f32 * std::f32::consts::TAU;
                        out.extend(put(spot.place, Vec2::from_angle(angle) * radius, *on_navmesh).map(at));
                    }
                }
            }
        }
        Generator::Navmesh { radius, count, .. } => {
            for spot in &around {
                let mut found = 0;
                // Where there is little ground to walk on, many tries fall outside of it.
                for _ in 0..count * 6 {
                    let offset = Vec2::from_angle(roll() * std::f32::consts::TAU) * roll().sqrt() * *radius;
                    if let Some(place) = put(spot.place, offset, true) {
                        out.push(at(place));
                        found += 1;
                        if found == *count {
                            break;
                        }
                    }
                }
            }
        }
        Generator::Objects { component, radius, .. } => {
            let Some(objects) = with_component(world, component) else {
                work.problem = format!("no component is called \"{component}\"");
                return Vec::new();
            };
            for entity in objects {
                let Some(place) = feet(world, entity) else { continue };
                if *radius <= 0.0 || nearest(&around, place).is_some_and(|distance| distance <= *radius) {
                    out.push(QueryPlace { place, entity: Some(entity), score: 0.0 });
                }
            }
        }
        Generator::Custom(name) => {
            let system = world.resource::<CustomQueries>().generators.get(name).copied();
            let input = QueryInput { asker, target: ask.target, candidates: Vec::new() };
            match system.map(|system| world.run_system_with(system, input)) {
                Some(Ok(places)) => out = places,
                Some(Err(error)) => work.problem = format!("the generator \"{name}\" of the game: {error}"),
                None => work.problem = format!("the game has no generator \"{name}\""),
            }
        }
    }
    out
}

/// The component with this name, short or whole.
fn component_named(world: &World, name: &str) -> Option<ComponentId> {
    let registry = world.get_resource::<AppTypeRegistry>()?.read();
    let registration = registry.get_with_short_type_path(name).or_else(|| registry.get_with_type_path(name))?;
    world.components().get_id(registration.type_id())
}

fn with_component(world: &mut World, name: &str) -> Option<Vec<Entity>> {
    let component = component_named(world, name)?;
    let mut query = QueryBuilder::<Entity>::new(world).with_id(component).build();
    Some(query.iter(world).collect())
}

/// Where an object stands: a character has its origin in the middle of its body.
pub(super) fn feet_of(at: &GlobalTransform, collider: Option<&Collider>, character: bool) -> Vec3 {
    let half = match collider {
        Some(Collider::Capsule { height, .. } | Collider::Cylinder { height, .. }) if character => height / 2.0,
        Some(Collider::Cuboid { size }) if character => size.z / 2.0,
        Some(Collider::Sphere { radius }) if character => *radius,
        _ => 0.0,
    };
    at.translation() - UP * half
}

fn feet(world: &World, entity: Entity) -> Option<Vec3> {
    let entity = world.get_entity(entity).ok()?;
    Some(feet_of(entity.get::<GlobalTransform>()?, entity.get::<Collider>(), entity.contains::<CharacterController>()))
}

fn who_is(world: &mut World, asker: Entity, ask: &QueryAsk, around: &Around, problem: &mut String) -> Vec<Spot> {
    let aware = world.get::<Awareness>(asker).cloned();
    let known_target = aware.as_ref().and_then(Awareness::target);
    let object = |world: &World, entity: Entity| feet(world, entity).map(|place| Spot { place, entity: Some(entity) });
    match around {
        Around::Asker => object(world, asker).into_iter().collect(),
        Around::Target => match ask.target {
            Some(target) => object(world, target).into_iter().collect(),
            None => known_target.map(|known| Spot { place: known.place, entity: Some(known.entity) }).into_iter().collect(),
        },
        Around::LastKnown => {
            let known = match (ask.target, &aware) {
                (Some(target), Some(aware)) => aware.knows(target),
                _ => known_target,
            };
            match known {
                Some(known) => vec![Spot { place: known.place, entity: Some(known.entity) }],
                None => ask.target.and_then(|target| object(world, target)).into_iter().collect(),
            }
        }
        Around::Enemies => match &aware {
            Some(aware) => aware.known().iter().filter(|known| known.attitude == Attitude::Enemy && known.is_noticed()).map(|known| Spot { place: known.place, entity: Some(known.entity) }).collect(),
            None => of_team(world, asker, Attitude::Enemy).into_iter().filter_map(|entity| object(world, entity)).collect(),
        },
        Around::Friends => {
            let mut spots = Vec::new();
            for entity in of_team(world, asker, Attitude::Friend) {
                spots.extend(object(world, entity));
                let goal = world.get::<NavAgent>(entity).and_then(|agent| agent.destination);
                spots.extend(goal.map(|place| Spot { place, entity: Some(entity) }));
            }
            spots
        }
        Around::With(name) => match with_component(world, name) {
            Some(objects) => objects.into_iter().filter(|entity| *entity != asker).filter_map(|entity| object(world, entity)).collect(),
            None => {
                *problem = format!("no component is called \"{name}\"");
                Vec::new()
            }
        },
        Around::Named(name) => ask.places.get(name).map(|places| places.iter().map(|place| Spot { place: *place, entity: None }).collect()).unwrap_or_default(),
    }
}

/// The others who are friends, or enemies, of who asks.
fn of_team(world: &mut World, asker: Entity, wanted: Attitude) -> Vec<Entity> {
    let mine = world.get::<AiTeam>(asker).cloned();
    let relations = world.get_resource::<TeamRelations>().cloned().unwrap_or_default();
    let mut teams = world.query::<(Entity, &AiTeam)>();
    teams.iter(world).filter(|(entity, team)| *entity != asker && relations.between(mine.as_ref(), Some(team)) == wanted).map(|(entity, _)| entity).collect()
}

/// The measures that only need the places.
fn cheap(around: &[(Around, Vec<Spot>)], measure: &Measure, candidate: QueryPlace) -> Option<f32> {
    let place = candidate.place;
    match measure {
        Measure::Distance { to, flat } => {
            let to = spots(around, to);
            if *flat { to.iter().map(|spot| ground(spot.place).distance(ground(place))).reduce(f32::min) } else { nearest(to, place) }
        }
        Measure::Height { over } => {
            let over = spots(around, over).iter().min_by(|a, b| a.place.distance_squared(place).total_cmp(&b.place.distance_squared(place)))?;
            Some(place.z - over.place.z)
        }
        Measure::Crowding { of, radius } => Some(spots(around, of).iter().filter(|spot| spot.place.distance(place) <= *radius && (candidate.entity.is_none() || spot.entity != candidate.entity)).count() as f32),
        Measure::Direction { at, towards } => {
            let at = nearest_spot(spots(around, at), place)?;
            let towards = nearest_spot(spots(around, towards), at)?;
            let (one, other) = (ground(place - at).try_normalize()?, ground(towards - at).try_normalize()?);
            Some(one.dot(other).clamp(-1.0, 1.0).acos().to_degrees())
        }
        Measure::Sight { .. } | Measure::Path { .. } | Measure::Custom(_) => None,
    }
}

fn nearest_spot(spots: &[Spot], place: Vec3) -> Option<Vec3> {
    spots.iter().map(|spot| spot.place).min_by(|a, b| a.distance_squared(place).total_cmp(&b.distance_squared(place)))
}

fn finish(world: &mut World, job: Job, dice: u64) {
    let Some(work) = job.work else { return };
    let judge = &work.judge;
    let ranking = judge.ranking();
    let roll = (dice.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as f32 / (1_u64 << 24) as f32;
    let picked = judge.pick(roll);
    let whole = |index: usize| judge.score(index).map(|score| QueryPlace { score, ..work.places[index] });
    let best = picked.and_then(whole);
    let tests = judge.query.tests.iter().map(|test| test.measure.label().to_owned()).collect();
    let candidates = ranking.iter().take(CANDIDATES_KEPT).map(|index| {
        let judged = &judge.candidates[*index];
        Candidate {
            place: work.places[*index].place.to_array(),
            entity: work.places[*index].entity.map(Entity::to_bits),
            score: judge.score(*index),
            measured: judged.given.iter().map(|given| given.map(|given| Measured { value: given.value, score: given.score })).collect(),
            dropped_by: judged.dropped_by.map(|test| test as u32),
        }
    });
    let result = QueryResult {
        query: job.ask.query.clone(),
        key: job.ask.key.clone(),
        at: world.get_resource::<Time>().map_or(0.0, Time::elapsed_secs_f64),
        micros: job.micros as u32,
        frames: job.frames,
        rays: work.rays,
        paths: work.paths,
        tests,
        candidates: candidates.collect(),
        picked: picked.and_then(|picked| ranking.iter().position(|index| *index == picked)).map(|index| index as u32),
        problem: work.problem.clone(),
    };
    let answer = QueryAnswer { key: job.ask.key.clone(), best, all: ranking.iter().filter_map(|index| whole(*index)).collect(), result: Arc::new(result) };
    if let Some(mut blackboard) = world.get_mut::<Blackboard>(job.asker)
        && !answer.key.is_empty()
    {
        match best {
            Some(best) => blackboard.set(answer.key.clone(), best.place),
            None => blackboard.remove(&answer.key),
        }
    }
    let Some(mut queries) = world.get_mut::<AiQueries>(job.asker) else { return };
    queries.waiting.retain(|key| *key != answer.key);
    queries.answers.retain(|old| old.key != answer.key);
    queries.answers.insert(0, answer);
    queries.answers.truncate(ANSWERS_KEPT);
    world.write_message(QueryAnswered { entity: job.asker, key: job.ask.key, best });
}

/// Runs a query to the end at once, whatever it takes: for the editor and for tests.
pub fn run_now(world: &mut World, asker: Entity, ask: QueryAsk) -> Option<QueryAnswer> {
    let key = ask.key.clone();
    if world.get::<AiQueries>(asker).is_none() {
        world.get_entity_mut(asker).ok()?.insert(AiQueries::default());
    }
    let budget = world.resource::<AiBudget>().clone();
    world.resource_mut::<AiBudget>().query_micros = u32::MAX;
    // The questions of the others wait for the next frame.
    let others = std::mem::take(&mut world.resource_mut::<Jobs>().running);
    let mut queries = world.get_mut::<AiQueries>(asker)?;
    queries.waiting.retain(|waiting| *waiting != key);
    queries.answers.retain(|answer| answer.key != key);
    queries.ask(ask);
    let done = world.run_system_cached(answer);
    world.resource_mut::<Jobs>().running.extend(others);
    *world.resource_mut::<AiBudget>() = budget;
    done.ok()?;
    world.get::<AiQueries>(asker)?.answer(&key).cloned()
}

#[cfg(test)]
mod tests {
    use super::super::{AiSenses, How};
    use super::*;
    use crate::nav::NavMeshSettings;
    use crate::nav::build::{NavGeometry, NavShape, build};
    use oxide_protocol::ai::{Pick, QueryTest, Score};

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    struct Shelter;

    /// Forty by forty metres of floor with a wall across the middle, that leaves a passage
    /// at the sides.
    fn world() -> World {
        bevy::tasks::ComputeTaskPool::get_or_init(default);
        let mut app = App::new();
        app.add_plugins((plugin, super::super::senses::plugin)).register_type::<Shelter>().init_resource::<Time>();
        let shape = |centre: Vec3, half: Vec3| NavShape::Box { center: centre, rotation: Quat::IDENTITY, half };
        let geometry = NavGeometry { shapes: vec![shape(Vec3::new(0.0, 0.0, -0.5), Vec3::new(20.0, 20.0, 0.5)), shape(Vec3::new(0.0, 0.0, 1.5), Vec3::new(0.5, 12.0, 1.5))] };
        app.insert_resource(CurrentNavMesh(Arc::new(build(&geometry, &NavMeshSettings::default()))));
        std::mem::take(app.world_mut())
    }

    fn at(world: &mut World, place: Vec3, bundle: impl Bundle) -> Entity {
        world.spawn((GlobalTransform::from_translation(place), bundle)).id()
    }

    fn ask(query: AiQuery) -> QueryAsk {
        QueryAsk { given: Some(Arc::new(query)), key: "goal".into(), ..default() }
    }

    fn grid(half_size: f32) -> Generator {
        Generator::Grid { around: Around::Asker, half_size, spacing: 1.0, on_navmesh: true }
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = world();
        IntoSystem::into_system(answer).initialize(&mut world);
    }

    /// The way round the wall counts, not the distance through it.
    #[test]
    fn the_nearest_place_is_the_one_with_the_shortest_way() {
        let mut world = world();
        let asker = at(&mut world, Vec3::new(-2.0, 0.0, 0.0), Blackboard::default());
        let mut query = AiQuery { generators: vec![grid(6.0)], tests: vec![], pick: Pick::Best, note: String::new() };
        query.tests = vec![
            QueryTest::new(Measure::Direction { at: Around::Asker, towards: Around::Named("door".into()) }).keep(None, 60.0),
            QueryTest::new(Measure::Distance { to: Around::Asker, flat: true }).keep(3.0, None),
            QueryTest::new(Measure::Path { from: Around::Asker }).score(Score { range: Some((40.0, 0.0)), ..default() }),
        ];
        let asked = ask(query).places("door", [Vec3::new(10.0, 0.0, 0.0)]);
        let answer = run_now(&mut world, asker, asked).unwrap();
        let best = answer.best.unwrap();
        assert!(best.place.x > 0.8, "beyond the wall there is only the other side: {best:?}");
        // Around the wall: at least up to its end and back.
        let way = answer.result.candidates[answer.result.picked.unwrap() as usize].measured[2].unwrap().value;
        assert!(way > 20.0, "{way}");
        assert_eq!(world.get::<Blackboard>(asker).unwrap().vec3("goal"), Some(best.place));
        assert!(!world.get::<AiQueries>(asker).unwrap().is_waiting("goal"));
    }

    #[test]
    fn a_question_does_not_stop_the_frame() {
        let mut world = world();
        world.resource_mut::<AiBudget>().query_micros = 0;
        let query = AiQuery {
            generators: vec![grid(8.0)],
            tests: vec![QueryTest::new(Measure::Path { from: Around::Asker }).score(Score { less_is_better: true, ..default() })],
            pick: Pick::All,
            note: String::new(),
        };
        let askers: Vec<Entity> = (0..2)
            .map(|index| {
                let mut queries = AiQueries::default();
                queries.ask(ask(query.clone()));
                // While it waits, asking again changes nothing.
                queries.ask(ask(query.clone()));
                at(&mut world, Vec3::new(-10.0, index as f32, 0.0), queries)
            })
            .collect();
        let mut frames = 0;
        while askers.iter().any(|asker| world.get::<AiQueries>(*asker).unwrap().is_waiting("goal")) {
            world.run_system_cached(answer).unwrap();
            frames += 1;
            assert!(frames < 5000);
        }
        assert!(frames > 100, "one step each: {frames}");
        let answers = askers.iter().map(|asker| world.get::<AiQueries>(*asker).unwrap().answer("goal").unwrap().all.len());
        assert!(answers.min().unwrap() > 200);
        // Who asked is gone: nobody waits for the answer.
        let mut queries = AiQueries::default();
        queries.ask(ask(query));
        let asker = at(&mut world, Vec3::ZERO, queries);
        world.run_system_cached(answer).unwrap();
        world.despawn(asker);
        world.run_system_cached(answer).unwrap();
        assert!(world.resource::<Jobs>().running.is_empty());
    }

    /// The four questions of a team shooter: cover, a way around the enemy, where
    /// to come back into the game. Nothing here is made for them.
    #[test]
    fn a_shooter_asks_for_a_flank_and_for_a_safe_return() {
        let mut world = world();
        let enemy = at(&mut world, Vec3::new(8.0, 0.0, 0.0), AiTeam::new("Red"));
        let mut aware = Awareness::default();
        aware.learn(enemy, Attitude::Enemy, Vec3::new(8.0, 0.0, 0.0), How::Seen);
        let me = at(&mut world, Vec3::new(-8.0, 0.0, 0.0), (AiTeam::new("Blue"), AiSenses::default(), aware));
        let flank = AiQuery {
            generators: vec![Generator::Ring { around: Around::Enemies, inner: 8.0, outer: 8.0, rings: 1, points: 12, on_navmesh: true }],
            tests: vec![
                QueryTest::new(Measure::Direction { at: Around::Enemies, towards: Around::Asker }).keep(60.0, 130.0),
                QueryTest::new(Measure::Path { from: Around::Asker }).score(Score { less_is_better: true, ..default() }),
            ],
            pick: Pick::Best,
            note: String::new(),
        };
        let place = run_now(&mut world, me, ask(flank)).unwrap().best.unwrap().place;
        assert!(place.y.abs() > 6.0 && (place.distance(Vec3::new(8.0, 0.0, 0.0)) - 8.0).abs() < 0.1, "{place}");

        // The doors to come back from: far from the enemies, not where a friend stands.
        let doors = [Vec3::new(-15.0, 10.0, 0.0), Vec3::new(-15.0, -10.0, 0.0), Vec3::new(15.0, 0.0, 0.0)].map(|place| at(&mut world, place, Shelter));
        at(&mut world, Vec3::new(-15.0, 9.0, 0.0), AiTeam::new("Blue"));
        let safest = AiQuery {
            generators: vec![Generator::Objects { component: "Shelter".into(), around: Around::Asker, radius: 0.0 }],
            tests: vec![
                QueryTest::new(Measure::Distance { to: Around::Enemies, flat: false }).score(default()),
                QueryTest::new(Measure::Crowding { of: Around::Friends, radius: 4.0 }).keep(None, 0.0),
            ],
            pick: Pick::Best,
            note: String::new(),
        };
        let answer = run_now(&mut world, me, ask(safest)).unwrap();
        assert_eq!(answer.best.unwrap().entity, Some(doors[1]));
        assert_eq!(answer.result.candidates.last().unwrap().dropped_by, Some(1));
    }

    #[test]
    fn what_the_game_adds_and_what_is_not_there() {
        let mut app = App::new();
        app.init_resource::<Time>().add_plugins((plugin, super::super::senses::plugin));
        app.add_query_generator("zones", |In(input): In<QueryInput>| (0..4).map(|x| QueryPlace { place: Vec3::X * x as f32, entity: Some(input.asker), score: 0.0 }).collect::<Vec<_>>());
        app.add_query_test("losses", |In(input): In<QueryInput>| input.candidates.iter().map(|place| (place.place.x < 2.5).then_some(place.place.x)).collect::<Vec<_>>());
        let world = app.world_mut();
        let asker = at(world, Vec3::ZERO, ());
        let query = |generator: &str, test: &str| AiQuery {
            generators: vec![Generator::Custom(generator.into())],
            tests: vec![QueryTest::new(Measure::Custom(test.into())).score(default())],
            pick: Pick::Best,
            note: String::new(),
        };
        let answer = run_now(world, asker, ask(query("zones", "losses"))).unwrap();
        assert_eq!(answer.best.unwrap().place, Vec3::X * 2.0);
        assert_eq!(answer.result.candidates.last().unwrap().dropped_by, Some(0));
        for (query, problem) in [(query("nothing", "losses"), "no generator \"nothing\""), (query("zones", "nothing"), "no test \"nothing\"")] {
            let answer = run_now(world, asker, ask(query)).unwrap();
            assert!(answer.best.is_none() && answer.result.problem.contains(problem), "{}", answer.result.problem);
        }
        let on_navmesh = run_now(world, asker, ask(AiQuery::example())).unwrap();
        assert!(on_navmesh.result.problem.contains("navmesh"));
        let unknown = run_now(world, asker, QueryAsk::new("nowhere.oxquery", "goal")).unwrap();
        assert!(unknown.best.is_none() && unknown.result.problem.contains("nowhere.oxquery"));
    }
}
