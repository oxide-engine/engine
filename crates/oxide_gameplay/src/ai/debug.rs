//! What the editor shows of the AI: the senses in the viewport with their handles, the
//! candidates of the queries, the Query Tester, and the last seconds of every agent for the
//! AI Debugger (`docs/ai.md`).

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use oxide_axes::{UP, front, ground};
use oxide_physics::{CharacterController, Collider};
use oxide_protocol::ai::{AiQuery, DebugAgent, DebugAnswer, DebugAsk, DebugDetail, DebugKnown, DebugNode, QueryResult};
use oxide_remote::EditorOnly;
use oxide_remote::editor::component_handles::component_edit;
use oxide_remote::editor::{EditorCamera, EditorHandles, EditorState, Handle, HandleId, HandleSystems, Handles, Motion, RadiusHandle, RadiusHandles, ViewportLabels};

use super::query::{AiQueries, QueryAsk, feet_of};
use super::senses::{AiNoise, AiNoiseMaker, AiSenses, AiSightBlocker, AiTeam, Awareness, Hidden, How, Known, SensesCost};
use super::{BbValue, BehaviorTreeRunner, BehaviorTrees, Blackboard, BtStatus, StateMachine};
use crate::character::game_running;

/// Runs a query from where it stands, while the level is edited, and shows its answer: to
/// make a query without playing. It does nothing in the game.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
#[require(Transform)]
pub struct AiQueryTester {
    /// The `.oxquery` under Content.
    pub query: String,
    /// The name of the object the question is about; empty: nobody.
    pub target: String,
}

/// The name a tester keeps its answer under.
pub const TESTER_KEY: &str = "tester";

/// The seconds that can be gone back.
const KEPT_SECS: f64 = 20.0;
const REMEMBERS_EVERY: f64 = 0.2;
const MOST_AGENTS: usize = 64;
/// The queries of an agent that can be looked at.
const QUERIES_KEPT: usize = 8;
/// How long a noise stays on the screen (s).
const NOISE_SECS: f32 = 0.7;
/// A tester asks again this often: the level under it may have changed.
const ASKS_EVERY: Duration = Duration::from_millis(400);

const SIGHT: Color = Color::srgb(0.95, 0.85, 0.35);
const HEARING: Color = Color::srgb(0.35, 0.75, 0.95);
const SEEN: Color = Color::srgb(1.0, 0.3, 0.2);
const TOLD: Color = Color::srgb(0.75, 0.5, 1.0);
const DROPPED: Color = Color::srgba(0.35, 0.55, 1.0, 0.8);
const SMOKE: Color = Color::srgb(0.7, 0.72, 0.78);

/// An agent in one moment: what is drawn and what the debugger tells.
#[derive(Clone, Debug)]
struct Moment {
    entity: Entity,
    name: String,
    team: String,
    eyes: Vec3,
    ahead: Vec3,
    senses: Option<AiSenses>,
    known: Vec<(Known, String)>,
    hidden: Vec<(Entity, Hidden, Vec3)>,
    blackboard: Vec<(String, BbValue)>,
    machine: Option<(String, String, f32)>,
    tree: String,
    action: Option<String>,
    nodes: Vec<BtStatus>,
    queries: Vec<Arc<QueryResult>>,
}

/// The last seconds of a game played in the editor.
#[derive(Resource, Default)]
pub struct AiHistory {
    /// Time of the game, from the oldest.
    moments: VecDeque<(f64, Vec<Moment>)>,
    /// The agent the debugger looks at, how long ago, and until when that is current.
    looks_at: Option<(Entity, f32, Duration)>,
    query_micros: f32,
    senses_micros: f32,
    query_peak: f32,
    senses_peak: f32,
}

impl AiHistory {
    /// What queries and senses take of a frame, in microseconds: the average and the most of
    /// the last seconds.
    pub fn cost(&self) -> [(f32, f32); 2] {
        [(self.query_micros, self.query_peak), (self.senses_micros, self.senses_peak)]
    }
}

/// The query that is being edited in its window.
#[derive(Resource, Default)]
pub struct EditedQuery {
    pub path: String,
    pub query: Option<Arc<AiQuery>>,
    pub chosen: Option<u32>,
    /// Who asks when no tester has this query.
    stand_in: Option<Entity>,
}

impl EditedQuery {
    /// The answer to show in the window.
    pub fn result(&self, world: &mut World) -> Option<Arc<QueryResult>> {
        self.query.as_ref()?;
        let tester = world.query::<(&AiQueryTester, &AiQueries)>().iter(world).find(|(tester, _)| tester.query == self.path && !self.path.is_empty()).map(|(_, queries)| queries);
        let queries = tester.or_else(|| self.stand_in.and_then(|entity| world.get::<AiQueries>(entity)))?;
        queries.answer(TESTER_KEY).map(|answer| answer.result.clone())
    }
}

/// The noises on the screen, and how old they are.
#[derive(Resource, Default)]
struct Rings(Vec<(AiNoise, f32)>);

/// The component as it was when the drag of its angle began.
#[derive(Resource, Default)]
struct Grabbed(Option<(Entity, AiSenses)>);

pub(super) fn plugin(app: &mut App) {
    app.register_type::<AiQueryTester>()
        .init_resource::<AiHistory>()
        .init_resource::<EditedQuery>()
        .init_resource::<Rings>()
        .init_resource::<Grabbed>()
        .add_systems(Update, (test_queries, collect_noises).before(super::AiSystems))
        .add_systems(Update, (offer_radii.before(EditorHandles), offer_angle.in_set(HandleSystems::Offer), drag_angle.in_set(HandleSystems::Apply)))
        .add_systems(Last, (measure, remember.run_if(game_running), forget.run_if(not(game_running))))
        .add_systems(PostUpdate, draw.after(TransformSystems::Propagate));
}

/// The questions of the testers and of the window of a query.
fn test_queries(
    mut commands: Commands,
    editor: Option<Res<EditorState>>,
    time: Res<Time<Real>>,
    mut edited: ResMut<EditedQuery>,
    mut testers: Query<(Entity, &AiQueryTester, Option<&mut AiQueries>)>,
    names: Query<(Entity, &Name), Without<EditorOnly>>,
    mut stand_ins: Query<(&mut Transform, &mut AiQueries), Without<AiQueryTester>>,
    view: Query<&GlobalTransform, With<EditorCamera>>,
    mut asked: Local<Option<Duration>>,
) {
    let Some(editor) = editor else { return };
    let again = asked.is_none_or(|asked| time.elapsed().saturating_sub(asked) >= ASKS_EVERY) || edited.is_changed();
    if !again {
        return;
    }
    *asked = Some(time.elapsed());
    let shown = |entity: Entity| editor.selection.contains(&entity) || (editor.show.ai_queries && editor.show.ai_all);
    let mut has_tester = false;
    for (entity, tester, queries) in &mut testers {
        let is_edited = edited.query.is_some() && tester.query == edited.path;
        has_tester |= is_edited;
        if tester.query.is_empty() || !(is_edited || shown(entity)) {
            continue;
        }
        let Some(mut queries) = queries else {
            commands.entity(entity).try_insert(AiQueries::default());
            continue;
        };
        let target = names.iter().find(|(_, name)| !tester.target.is_empty() && name.as_str() == tester.target).map(|(entity, _)| entity);
        let given = edited.query.clone().filter(|_| is_edited);
        queries.ask(QueryAsk { query: tester.query.clone(), given, key: TESTER_KEY.to_owned(), target, full: true, ..default() });
    }
    // Without a tester the question is asked from the selected object, or from the middle of
    // what the camera sees.
    let Some(query) = edited.query.clone().filter(|_| !has_tester) else {
        if let Some(stand_in) = edited.bypass_change_detection().stand_in.take() {
            commands.entity(stand_in).try_despawn();
        }
        return;
    };
    let Some(stand_in) = edited.stand_in else {
        let stand_in = commands.spawn((Name::new("AI Query Preview"), EditorOnly, Transform::default(), AiQueries::default())).id();
        edited.bypass_change_detection().stand_in = Some(stand_in);
        return;
    };
    let Ok((mut place, mut queries)) = stand_ins.get_mut(stand_in) else {
        edited.bypass_change_detection().stand_in = None;
        return;
    };
    if let Ok(view) = view.single() {
        let (eye, ahead) = (view.translation(), view.forward().as_vec3());
        // Where the middle of the picture meets the ground, not farther than one can see.
        let distance = if ahead.z < -0.05 { (eye.z / -ahead.z).clamp(2.0, 30.0) } else { 10.0 };
        place.translation = eye + ahead * distance;
    }
    queries.ask(QueryAsk { given: Some(query), key: TESTER_KEY.to_owned(), full: true, ..default() });
}

fn collect_noises(time: Res<Time>, editor: Option<Res<EditorState>>, mut noises: MessageReader<AiNoise>, mut rings: ResMut<Rings>) {
    if editor.is_none_or(|editor| !editor.show.ai_noises) {
        noises.clear();
        rings.0.clear();
        return;
    }
    for (_, age) in &mut rings.0 {
        *age += time.delta_secs();
    }
    rings.0.retain(|(_, age)| *age < NOISE_SECS);
    rings.0.extend(noises.read().map(|noise| (*noise, 0.0)));
}

/// What the AI costs, averaged over a second or so.
fn measure(jobs: Res<super::query::Jobs>, senses: Res<SensesCost>, mut history: ResMut<AiHistory>) {
    let history = &mut *history;
    history.query_micros += (jobs.micros - history.query_micros) * 0.03;
    history.senses_micros += (senses.micros - history.senses_micros) * 0.03;
    history.query_peak = (history.query_peak * 0.99).max(jobs.micros);
    history.senses_peak = (history.senses_peak * 0.99).max(senses.micros);
}

type Agent<'w> = (
    (Entity, Option<&'w Name>, &'w GlobalTransform, Option<&'w Collider>, Has<CharacterController>, Option<&'w AiTeam>),
    (Option<&'w AiSenses>, Option<&'w Awareness>, Option<&'w AiQueries>, Option<&'w Blackboard>, Option<&'w StateMachine>, Option<&'w BehaviorTreeRunner>),
);
type IsAgent = Or<(With<AiSenses>, With<BehaviorTreeRunner>, With<StateMachine>, With<AiQueries>)>;

/// Whoever has something of the AI; the testers and the stand-in are not agents.
type Agents<'w, 's> = Query<'w, 's, Agent<'static>, (IsAgent, Without<EditorOnly>, Without<AiQueryTester>)>;

fn moment(agent: <Agent<'static> as bevy::ecs::query::QueryData>::Item<'_, '_>, names: &Query<&Name>) -> Moment {
    let ((entity, name, at, collider, character, team), (senses, aware, queries, blackboard, machine, runner)) = agent;
    let name_of = |entity: Entity| names.get(entity).map_or_else(|_| entity.to_string(), |name| name.to_string());
    let eye_height = senses.map_or(1.6, |senses| senses.eye_height);
    let mut values: Vec<(String, BbValue)> = blackboard.map(|blackboard| blackboard.values.iter().map(|(key, value)| (key.clone(), value.clone())).collect()).unwrap_or_default();
    values.sort_by(|a, b| a.0.cmp(&b.0));
    Moment {
        entity,
        name: name.map_or_else(|| entity.to_string(), |name| name.to_string()),
        team: team.map(|team| team.name.clone()).unwrap_or_default(),
        eyes: feet_of(at, collider, character) + UP * eye_height,
        ahead: aware.and_then(|aware| aware.looks_towards).and_then(Vec3::try_normalize).unwrap_or_else(|| front(at.rotation())),
        senses: senses.cloned(),
        known: aware.map(|aware| aware.known().iter().map(|known| (*known, name_of(known.entity))).collect()).unwrap_or_default(),
        hidden: aware.map(|aware| aware.hidden.clone()).unwrap_or_default(),
        blackboard: values,
        machine: machine.map(|machine| (machine.machine.clone(), machine.current.clone(), machine.time_in_state)),
        tree: runner.map(|runner| runner.tree.clone()).unwrap_or_default(),
        action: runner.and_then(|runner| runner.action.clone()),
        nodes: runner.map(|runner| runner.node_status.clone()).unwrap_or_default(),
        queries: queries.map(|queries| queries.answers().iter().take(QUERIES_KEPT).map(|answer| answer.result.clone()).collect()).unwrap_or_default(),
    }
}

/// Keeps the last seconds, while the game goes on: on pause they stay.
fn remember(editor: Option<Res<EditorState>>, time: Res<Time<Virtual>>, agents: Agents, names: Query<&Name>, mut history: ResMut<AiHistory>) {
    let now = time.elapsed_secs_f64();
    if editor.is_none() || time.is_paused() || history.moments.back().is_some_and(|(last, _)| (now - last).abs() < REMEMBERS_EVERY) {
        return;
    }
    let moments = agents.iter().take(MOST_AGENTS).map(|agent| moment(agent, &names)).collect();
    history.moments.push_back((now, moments));
    while history.moments.front().is_some_and(|(at, _)| now - at > KEPT_SECS || *at > now) {
        history.moments.pop_front();
    }
}

fn forget(mut history: ResMut<AiHistory>) {
    if !history.moments.is_empty() {
        history.moments.clear();
    }
}

impl AiHistory {
    /// The agents some seconds ago.
    fn at(&self, ago: f32) -> Option<&(f64, Vec<Moment>)> {
        let last = self.moments.back()?.0;
        self.moments.iter().rev().find(|(at, _)| last - at >= f64::from(ago.max(0.0)) - 1e-3).or(self.moments.front())
    }
}

/// `oxide.ai.debug`.
pub(crate) fn tell(world: &mut World, ask: DebugAsk) -> DebugAnswer {
    let playing = world.get_resource::<EditorState>().is_none_or(|editor| editor.playing);
    let now = world.resource::<Time<Real>>().elapsed();
    let trees = world.resource::<BehaviorTrees>().clone();
    let mut history = world.resource_mut::<AiHistory>();
    let chosen = ask.entity.and_then(Entity::try_from_bits);
    history.looks_at = chosen.map(|entity| (entity, ask.ago.max(0.0), now));
    let kept = history.moments.back().zip(history.moments.front()).map_or(0.0, |(last, first)| (last.0 - first.0) as f32);
    let mut answer = DebugAnswer { playing, kept, query_micros: history.query_micros, senses_micros: history.senses_micros, ..default() };
    let Some((_, moments)) = history.at(ask.ago) else { return answer };
    answer.agents = moments.iter().map(row).collect();
    answer.chosen = moments.iter().find(|moment| Some(moment.entity) == chosen).map(|moment| detail(moment, &trees));
    answer
}

fn row(moment: &Moment) -> DebugAgent {
    let doing = moment.machine.as_ref().map(|(_, state, _)| state.clone()).filter(|state| !state.is_empty()).or_else(|| moment.action.clone());
    let enemies = || moment.known.iter().filter(|(known, _)| known.known && known.attitude == super::Attitude::Enemy);
    DebugAgent {
        entity: moment.entity.to_bits(),
        name: moment.name.clone(),
        team: moment.team.clone(),
        doing: doing.unwrap_or_default(),
        sees: enemies().filter(|(known, _)| known.in_sight).count() as u32,
        knows: enemies().count() as u32,
    }
}

fn shown_value(value: &BbValue) -> String {
    match value {
        BbValue::Bool(value) => value.to_string(),
        BbValue::Float(value) => format!("{value:.2}"),
        BbValue::Int(value) => value.to_string(),
        BbValue::Vec3(value) => format!("{:.1}, {:.1}, {:.1}", value.x, value.y, value.z),
        BbValue::Text(value) => value.clone(),
    }
}

fn why(hidden: Hidden) -> &'static str {
    match hidden {
        Hidden::Angle => "Out of the Angle",
        Hidden::Wall => "Wall",
        Hidden::Smoke => "Smoke",
    }
}

fn detail(moment: &Moment, trees: &BehaviorTrees) -> DebugDetail {
    let memory = moment.senses.as_ref().map_or(1.0, |senses| senses.memory_secs);
    let known = moment.known.iter().map(|(known, name)| DebugKnown {
        entity: known.entity.to_bits(),
        name: name.clone(),
        attitude: format!("{:?}", known.attitude),
        how: format!("{:?}", known.how),
        in_sight: known.in_sight,
        noticed: if known.known { 1.0 } else { known.noticed },
        sure: if known.known { known.sure(memory) } else { 0.0 },
        age: known.age,
        place: known.place.to_array(),
        hidden_by: match moment.hidden.iter().find(|(entity, ..)| *entity == known.entity) {
            Some((_, hidden, _)) => why(*hidden).to_owned(),
            None if known.in_sight => String::new(),
            None => "Too Far".to_owned(),
        },
    });
    let tree = trees.get(&moment.tree);
    DebugDetail {
        entity: moment.entity.to_bits(),
        known: known.collect(),
        blackboard: moment.blackboard.iter().map(|(key, value)| (key.clone(), shown_value(value))).collect(),
        machine: moment.machine.clone(),
        tree: moment.tree.clone(),
        nodes: tree
            .map(|tree| tree.nodes.iter().enumerate().map(|(index, node)| DebugNode { label: node.label(), depth: node.depth, status: format!("{:?}", moment.nodes.get(index).copied().unwrap_or_default()) }).collect())
            .unwrap_or_default(),
        queries: moment.queries.iter().map(|result| (**result).clone()).collect(),
    }
}

const SENSES: &str = "oxide_gameplay::ai::senses::AiSenses";
const NOISE_MAKER: &str = "oxide_gameplay::ai::senses::AiNoiseMaker";
const BLOCKER: &str = "oxide_gameplay::ai::senses::AiSightBlocker";
const SIGHT_FIELD: &str = ".sight_range";
const HEARING_FIELD: &str = ".hearing_range";
const RADIUS_FIELD: &str = ".radius";

type Placed<'w> = (Entity, &'w GlobalTransform, Option<&'w Collider>, Has<CharacterController>, Option<&'w AiSenses>, Option<&'w AiNoiseMaker>, Option<&'w AiSightBlocker>);

/// The ranges of the selected objects can be dragged.
fn offer_radii(editor: Option<Res<EditorState>>, handles: Option<ResMut<RadiusHandles>>, placed: Query<Placed>) {
    let (Some(editor), Some(mut handles)) = (editor, handles) else { return };
    if editor.viewing_game() || editor.show.game_view {
        return;
    }
    let mut offer = |entity, component, field, label, centre, radius| {
        handles.offer(RadiusHandle { entity, component, field, label, centre, radius, min: 0.0, max: 10_000.0 });
    };
    for entity in &editor.selection {
        let Ok((entity, at, collider, character, senses, noise, blocker)) = placed.get(*entity) else { continue };
        if let Some(senses) = senses {
            let eyes = feet_of(at, collider, character) + UP * senses.eye_height;
            offer(entity, SENSES, SIGHT_FIELD, "Sight Range", eyes, senses.sight_range);
            offer(entity, SENSES, HEARING_FIELD, "Hearing Range", eyes, senses.hearing_range);
        }
        if let Some(noise) = noise {
            offer(entity, NOISE_MAKER, RADIUS_FIELD, "Noise Radius", at.translation(), noise.radius);
        }
        // A scaled one is as large as its scale makes it: the handle would lie.
        if let Some(blocker) = blocker
            && (at.compute_transform().scale.max_element() - 1.0).abs() < 1e-3
        {
            offer(entity, BLOCKER, RADIUS_FIELD, "Smoke Radius", at.translation(), blocker.radius);
        }
    }
}

/// Where the handle of the angle is: on the edge of the sight, to its right.
fn edge(eyes: Vec3, ahead: Vec3, senses: &AiSenses, side: f32) -> Vec3 {
    let half = (senses.sight_angle.clamp(0.0, 360.0) / 2.0).to_radians();
    eyes + Quat::from_rotation_z(half * side) * flat(ahead) * senses.sight_range
}

fn flat(direction: Vec3) -> Vec3 {
    ground(direction).extend(0.0).normalize_or(Vec3::X)
}

type Looking<'w> = (Entity, &'w GlobalTransform, Option<&'w Collider>, Has<CharacterController>, &'w mut AiSenses);

fn offer_angle(editor: Option<Res<EditorState>>, handles: Option<ResMut<Handles>>, agents: Query<Looking>) {
    let (Some(editor), Some(mut handles)) = (editor, handles) else { return };
    if editor.viewing_game() || editor.show.game_view {
        return;
    }
    for entity in &editor.selection {
        let Ok((entity, at, collider, character, senses)) = agents.get(*entity) else { continue };
        if senses.sight_range <= 0.0 {
            continue;
        }
        let eyes = feet_of(at, collider, character) + UP * senses.eye_height;
        handles.offer(Handle {
            id: HandleId { entity, index: 0 },
            position: edge(eyes, front(at.rotation()), senses, 1.0),
            motion: Motion::Free,
            color: SIGHT,
            selectable: false,
            label: Some(format!("{:.0}°", senses.sight_angle)),
        });
    }
}

fn drag_angle(editor: Option<ResMut<EditorState>>, handles: Option<Res<Handles>>, registry: Res<AppTypeRegistry>, mut grabbed: ResMut<Grabbed>, mut agents: Query<Looking>) {
    let (Some(mut editor), Some(handles)) = (editor, handles) else { return };
    if let Some(drag) = handles.drag()
        && let Ok((entity, at, collider, character, mut senses)) = agents.get_mut(drag.id.entity)
    {
        if drag.started {
            grabbed.0 = Some((entity, senses.clone()));
        }
        let eyes = feet_of(at, collider, character);
        let to = ground(drag.position - eyes).extend(0.0);
        if to.length() > 0.01 {
            let angle = (flat(front(at.rotation())).angle_between(to).to_degrees() * 2.0).round();
            if senses.sight_angle != angle {
                senses.sight_angle = angle;
            }
        }
    }
    if let Some(finished) = handles.finished()
        && let Some((entity, before)) = grabbed.0.take_if(|(entity, _)| *entity == finished.drag.id.entity)
        && let Ok((.., mut senses)) = agents.get_mut(entity)
    {
        if finished.cancelled {
            *senses = before;
        } else {
            editor.component_edits.extend(component_edit(&registry, entity, "Change the Angle of the Sight", &before, &senses));
        }
    }
}

fn faded(color: Color, alpha: f32) -> Color {
    color.with_alpha(color.alpha() * alpha)
}

/// From red (0) through yellow to green (1).
fn score_color(score: f32) -> Color {
    Color::hsl(score.clamp(0.0, 1.0) * 125.0, 0.9, 0.5)
}

fn cross(gizmos: &mut Gizmos, at: Vec3, size: f32, color: Color) {
    for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
        gizmos.line(at - axis * size, at + axis * size, color);
    }
}

/// Reads as a ball from every side and over every ground, with few lines: a query draws
/// hundreds of them.
fn ball(gizmos: &mut Gizmos, at: Vec3, radius: f32, color: Color) {
    const SIDES: usize = 10;
    for ring in 0..4 {
        let (side, up) = match ring {
            0 => (Vec3::X, Vec3::Y),
            1 => (Vec3::X, UP),
            2 => (Vec3::Y, UP),
            _ => (Vec3::new(0.707, 0.707, 0.0), UP),
        };
        gizmos.linestrip((0..=SIDES).map(|point| {
            let (sin, cos) = (point as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
            at + (side * cos + up * sin) * radius
        }), color);
    }
    cross(gizmos, at, radius, color);
}

fn ring(gizmos: &mut Gizmos, at: Vec3, radius: f32, color: Color) {
    let points = ((radius * 6.0) as usize).clamp(16, 96);
    gizmos.linestrip((0..=points).map(|point| at + (Vec2::from_angle(point as f32 / points as f32 * std::f32::consts::TAU) * radius).extend(0.0)), color);
}

/// The wedge an agent sees, at the height of its eyes.
fn draw_sight(gizmos: &mut Gizmos, moment: &Moment, senses: &AiSenses, alpha: f32) {
    let color = faded(if moment.known.iter().any(|(known, _)| known.known && known.in_sight) { SEEN } else { SIGHT }, alpha);
    if senses.sight_range > 0.0 {
        let half = senses.sight_angle.clamp(0.0, 360.0) / 2.0;
        let steps = (half / 3.0).ceil().max(2.0) as i32;
        let arc = |radius: f32| {
            let ahead = flat(moment.ahead);
            (-steps..=steps).map(move |step| moment.eyes + Quat::from_rotation_z((half * step as f32 / steps as f32).to_radians()) * ahead * radius)
        };
        gizmos.linestrip(arc(senses.sight_range), color);
        gizmos.linestrip(arc(senses.sight_range / 2.0), faded(color, 0.3));
        if half < 179.5 {
            for side in [-1.0, 1.0] {
                gizmos.line(moment.eyes, edge(moment.eyes, moment.ahead, senses, side), color);
            }
        }
    }
    if senses.near_range > 0.0 {
        ring(gizmos, moment.eyes, senses.near_range, faded(color, 0.6));
    }
}

/// What it sees, and what stops it from seeing the others.
fn draw_seen(gizmos: &mut Gizmos, moment: &Moment) {
    for (known, _) in moment.known.iter().filter(|(known, _)| known.in_sight) {
        let color = if known.known { SEEN } else { SIGHT.mix(&SEEN, known.noticed) };
        let to = known.place + UP;
        gizmos.line(moment.eyes, to, color);
        if !known.known {
            // How far it is from noticing it.
            let across = (to - moment.eyes).cross(UP).normalize_or_zero() * 0.25;
            let at = moment.eyes.lerp(to, known.noticed);
            gizmos.line(at - across, at + across, SEEN);
        }
    }
    for (_, hidden, at) in moment.hidden.iter().filter(|(_, hidden, _)| *hidden != Hidden::Angle) {
        let color = faded(if *hidden == Hidden::Smoke { SMOKE } else { DROPPED }, 0.9);
        gizmos.line(moment.eyes, *at, color);
        cross(gizmos, *at, 0.12, color);
    }
}

/// Where it thinks the others are.
fn draw_memory(gizmos: &mut Gizmos, labels: &mut Option<ResMut<ViewportLabels>>, moment: &Moment) {
    let memory = moment.senses.as_ref().map_or(1.0, |senses| senses.memory_secs);
    for (known, name) in moment.known.iter().filter(|(known, _)| known.known && !known.in_sight) {
        let color = match known.how {
            How::Seen => SEEN,
            How::Heard => HEARING,
            How::Told => TOLD,
        };
        let color = color.with_alpha(0.25 + 0.75 * known.sure(memory));
        let at = known.place + UP * 0.05;
        ring(gizmos, at, 0.45, color);
        gizmos.line(at, at + UP * 1.7, color);
        cross(gizmos, at + UP * 1.7, 0.15, color);
        // Dashes: it is not looking at it.
        let way = at - (moment.eyes - UP);
        let dashes = (way.length() / 0.8).clamp(1.0, 60.0) as i32;
        for dash in 0..dashes {
            let from = moment.eyes - UP + way * (dash as f32 / dashes as f32);
            gizmos.line(from, from + way / dashes as f32 * 0.5, faded(color, 0.7));
        }
        if let Some(labels) = labels {
            let how = match known.how {
                How::Seen => "seen",
                How::Heard => "heard",
                How::Told => "told",
            };
            labels.add(at + UP * 2.0, format!("{name}: {how} {:.0} s ago", known.age), color);
        }
    }
}

/// The candidates by score, with the reason of the one under the cursor.
fn draw_result(gizmos: &mut Gizmos, labels: &mut Option<ResMut<ViewportLabels>>, result: &QueryResult, chosen: Option<u32>, on_screen: Option<&dyn Fn(Vec3) -> Option<f32>>) {
    const LIFT: Vec3 = Vec3::new(0.0, 0.0, 0.12);
    let mut under: Option<(f32, usize)> = None;
    for (index, candidate) in result.candidates.iter().enumerate() {
        let at = Vec3::from_array(candidate.place) + LIFT;
        match candidate.score {
            Some(score) => {
                let color = score_color(score);
                ball(gizmos, at, 0.2, color);
            }
            None => ball(gizmos, at, 0.08, DROPPED),
        }
        if let Some(distance) = on_screen.and_then(|on_screen| on_screen(at)).filter(|distance| *distance < 14.0)
            && under.is_none_or(|(nearest, _)| distance < nearest)
        {
            under = Some((distance, index));
        }
    }
    let picked = result.picked.map(|index| index as usize);
    if let Some(picked) = picked.and_then(|index| result.candidates.get(index)) {
        let at = Vec3::from_array(picked.place) + LIFT;
        ring(gizmos, at, 0.4, Color::WHITE);
        ring(gizmos, at, 0.45, Color::WHITE);
        gizmos.line(at, at + UP * 2.0, Color::WHITE);
    }
    let Some(labels) = labels else { return };
    let looked_at = under.map(|(_, index)| index).or(chosen.map(|index| index as usize));
    for index in [picked, looked_at].into_iter().flatten() {
        let Some(candidate) = result.candidates.get(index) else { continue };
        let at = Vec3::from_array(candidate.place) + LIFT;
        if Some(index) == looked_at {
            ring(gizmos, at, 0.3, SIGHT);
            labels.add(at + UP * 0.4, reasons(result, index), candidate.score.map_or(DROPPED.with_alpha(1.0), score_color));
        } else {
            labels.add(at + UP * 2.0, candidate.score.map_or_else(String::new, |score| format!("{score:.2}")), Color::WHITE);
        }
    }
}

/// `0.82   Distance 4.1 → 0.90   Path 6.3`, or which test dropped it.
fn reasons(result: &QueryResult, index: usize) -> String {
    let candidate = &result.candidates[index];
    let mut text = match (candidate.score, candidate.dropped_by) {
        (Some(score), _) => format!("{score:.2}"),
        (None, Some(test)) => format!("dropped by {}", result.tests.get(test as usize).map_or("a test", String::as_str)),
        (None, None) => "could not win".to_owned(),
    };
    for (test, measured) in result.tests.iter().zip(&candidate.measured) {
        let Some(measured) = measured else { continue };
        text += &format!("   {test} {:.1}", measured.value);
        if let Some(score) = measured.score {
            text += &format!(" → {score:.2}");
        }
    }
    text
}

#[allow(clippy::too_many_arguments)]
fn draw(
    editor: Option<Res<EditorState>>,
    time: Res<Time<Real>>,
    history: Res<AiHistory>,
    edited: Res<EditedQuery>,
    rings: Res<Rings>,
    agents: Agents,
    names: Query<&Name>,
    testers: Query<(Entity, Option<&AiQueryTester>, &AiQueries), Or<(With<AiQueryTester>, With<EditorOnly>)>>,
    placed: Query<(Entity, &GlobalTransform, Option<&AiNoiseMaker>, Option<&AiSightBlocker>)>,
    radii: Option<Res<RadiusHandles>>,
    view: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    window: Query<&Window, With<PrimaryWindow>>,
    (gizmos, labels): (Option<Gizmos>, Option<ResMut<ViewportLabels>>),
) {
    let (Some(editor), Some(mut gizmos)) = (editor, gizmos) else { return };
    if editor.show.game_view {
        return;
    }
    let show = &editor.show;
    let editing = !editor.viewing_game();
    let mut labels = labels.filter(|_| editing);
    let selected = |entity: Entity| editor.selection.contains(&entity);
    let looks_at = history.looks_at.filter(|(_, _, asked)| time.elapsed().saturating_sub(*asked) < Duration::from_secs(2));
    let cursor = window.single().ok().and_then(Window::cursor_position).filter(|_| editing);
    let near_cursor = cursor.zip(view.single().ok()).map(|(cursor, (camera, at))| move |place: Vec3| camera.world_to_viewport(at, place).ok().map(|on_screen| on_screen.distance(cursor)));
    let on_screen = near_cursor.as_ref().map(|near| near as &dyn Fn(Vec3) -> Option<f32>);

    for agent in &agents {
        let entity = agent.0.0;
        let chosen = looks_at.filter(|(looked_at, ..)| *looked_at == entity);
        if !(selected(entity) || show.ai_all || chosen.is_some()) {
            continue;
        }
        let ago = chosen.map_or(0.0, |(_, ago, _)| ago);
        let past = (ago > 0.0).then(|| history.at(ago)).flatten().and_then(|(_, moments)| moments.iter().find(|moment| moment.entity == entity));
        let now;
        let moment = match past {
            Some(past) => past,
            None => {
                now = moment(agent, &names);
                &now
            }
        };
        if past.is_some() {
            // Where it was.
            ring(&mut gizmos, moment.eyes - UP * 1.5, 0.4, SIGHT);
            gizmos.line(moment.eyes - UP * 1.5, moment.eyes, SIGHT);
        }
        if let Some(senses) = &moment.senses {
            let settings = editing && selected(entity);
            if show.ai_sight || settings || chosen.is_some() {
                draw_sight(&mut gizmos, moment, senses, if settings || chosen.is_some() { 1.0 } else { 0.5 });
            }
            if settings && senses.hearing_range > 0.0 {
                let color = if radii.as_ref().is_some_and(|radii| radii.highlighted(entity, HEARING_FIELD)) { Color::WHITE } else { HEARING };
                ring(&mut gizmos, moment.eyes, senses.hearing_range, color);
                if let Some(labels) = &mut labels {
                    labels.add(moment.eyes - flat(moment.ahead) * senses.hearing_range, format!("Hearing {:.0} m", senses.hearing_range), HEARING);
                    labels.add(moment.eyes + flat(moment.ahead) * senses.sight_range, format!("Sight {:.0} m", senses.sight_range), SIGHT);
                }
            }
        }
        if show.ai_sight || chosen.is_some() {
            draw_seen(&mut gizmos, moment);
        }
        if show.ai_memory || chosen.is_some() {
            draw_memory(&mut gizmos, &mut labels, moment);
        }
        if show.ai_queries || chosen.is_some() {
            // The latest one: two on each other could not be read.
            if let Some(result) = moment.queries.first() {
                draw_result(&mut gizmos, &mut labels, result, None, on_screen);
            }
        }
    }
    for (entity, tester, queries) in &testers {
        let is_edited = edited.query.is_some() && tester.is_none_or(|tester| tester.query == edited.path);
        if !(is_edited || selected(entity) || show.ai_queries && show.ai_all) || !editing {
            continue;
        }
        if let Some(answer) = queries.answer(TESTER_KEY) {
            draw_result(&mut gizmos, &mut labels, &answer.result, edited.chosen.filter(|_| is_edited), on_screen);
            if !answer.result.problem.is_empty()
                && let Some(labels) = &mut labels
                && let Ok((_, at, ..)) = placed.get(entity)
            {
                labels.add(at.translation() + UP * 0.5, answer.result.problem.clone(), SEEN);
            }
        }
    }
    for (entity, at, noise, blocker) in &placed {
        let (centre, own) = (at.translation(), editing && selected(entity));
        if let Some(noise) = noise.filter(|_| own) {
            ring(&mut gizmos, centre, noise.radius, if radii.as_ref().is_some_and(|radii| radii.highlighted(entity, RADIUS_FIELD)) { Color::WHITE } else { HEARING });
        }
        if let Some(blocker) = blocker.filter(|_| own || show.ai_sight || editing && show.volumes) {
            let radius = blocker.radius * at.compute_transform().scale.max_element();
            let color = if own { SMOKE } else { faded(SMOKE, 0.4) };
            for turn in [Quat::IDENTITY, Quat::from_rotation_x(std::f32::consts::FRAC_PI_2), Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)] {
                let points = 48;
                gizmos.linestrip((0..=points).map(|point| centre + turn * (Vec2::from_angle(point as f32 / points as f32 * std::f32::consts::TAU) * radius).extend(0.0)), color);
            }
        }
    }
    for (noise, age) in &rings.0 {
        let part = (age / NOISE_SECS).clamp(0.0, 1.0);
        for share in [part, part * 0.6] {
            ring(&mut gizmos, noise.at + UP * 0.1, noise.radius * share, HEARING.with_alpha(1.0 - part));
        }
    }
}
