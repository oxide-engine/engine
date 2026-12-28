//! What an agent knows of the others: sight, hearing, memory, and what its team tells it
//! (`docs/ai.md`).
//!
//! - [`AiSenses`] goes on who looks and listens, [`AiVisible`] on who can be seen (the
//!   player too), [`AiTeam`] says who is whose enemy.
//! - Nobody is seen at once: noticing takes longer far away, at the edge of the eye, and
//!   for who stands still or shows little of itself. Walls hide, and so do
//!   [`AiSightBlocker`]s (smoke, tall grass), which are not solid.
//! - Noises come from [`AiNoise`] messages (a shot) and from [`AiNoiseMaker`]s (steps).
//! - [`Awareness`], on the agent while the game runs, has the last known place of everybody,
//!   how old it is and how it is known. The most important of it is in the
//!   [`Blackboard`]: `enemy_known`, `enemy_in_sight`, `enemy_place`, `enemy_distance`,
//!   `heard_place`.
//!
//! The rays of a frame have a limit ([`super::AiBudget`]): who looked longest ago goes first.

use std::collections::VecDeque;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use oxide_axes::{UP, front};
use oxide_physics::{CharacterController, Collider, PhysicsQuery, QueryFilter};

use super::query::feet_of;
use super::{AiBudget, Blackboard};
use crate::flow::PlayerPawn;

/// The side somebody is on. The same name: friends; another one: enemies, unless
/// [`TeamRelations`] says otherwise. No name: neutral to all.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct AiTeam {
    pub name: String,
}

impl AiTeam {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Attitude {
    Enemy,
    Friend,
    #[default]
    Neutral,
}

/// Two teams with something else than "all against all".
#[derive(Reflect, Clone, Debug, Default, PartialEq, Eq)]
pub struct Relation {
    pub one: String,
    pub other: String,
    pub attitude: Attitude,
}

#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq, Eq)]
#[reflect(Resource, Default)]
pub struct TeamRelations(pub Vec<Relation>);

impl TeamRelations {
    pub fn between(&self, one: Option<&AiTeam>, other: Option<&AiTeam>) -> Attitude {
        let (Some(one), Some(other)) = (one, other) else { return Attitude::Neutral };
        if one.name.is_empty() || other.name.is_empty() {
            return Attitude::Neutral;
        }
        let said = self.0.iter().find(|relation| (relation.one == one.name && relation.other == other.name) || (relation.one == other.name && relation.other == one.name));
        match said {
            Some(relation) => relation.attitude,
            None if one.name == other.name => Attitude::Friend,
            None => Attitude::Enemy,
        }
    }
}

/// The eyes, the ears and the memory of an agent.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct AiSenses {
    /// How far it sees (m). 0: it is blind.
    pub sight_range: f32,
    /// How wide it sees, from one side to the other (degrees).
    pub sight_angle: f32,
    /// Closer than this (m) it feels who is there, behind it too.
    pub near_range: f32,
    /// How high its eyes are above the ground (m).
    pub eye_height: f32,
    /// How long it takes to notice somebody close, in front of it and in full view (s).
    pub notice_secs: f32,
    /// The farthest it hears a noise (m). 0: it is deaf.
    pub hearing_range: f32,
    /// What is left of the reach of a noise behind a wall (0–1).
    pub through_walls: f32,
    /// After how long it forgets who it does not see any more (s).
    pub memory_secs: f32,
    /// How far away its team hears of the enemies it sees (m). 0: it says nothing.
    pub report_range: f32,
    /// How long it takes to say it (s).
    pub report_delay: f32,
}

impl Default for AiSenses {
    fn default() -> Self {
        Self {
            sight_range: 35.0,
            sight_angle: 110.0,
            near_range: 1.5,
            eye_height: 1.6,
            notice_secs: 0.5,
            hearing_range: 30.0,
            through_walls: 0.5,
            memory_secs: 20.0,
            report_range: 40.0,
            report_delay: 0.8,
        }
    }
}

/// Agents can see this.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct AiVisible {
    /// How tall it is (m): agents look at its head, its chest and its feet.
    pub height: f32,
    /// How much it stands out: 1 as usual, 0.5 noticed in twice the time (crouched, in the
    /// dark), 0 not seen at all.
    pub stands_out: f32,
}

impl Default for AiVisible {
    fn default() -> Self {
        Self { height: 1.7, stands_out: 1.0 }
    }
}

/// Hides without being solid: smoke, tall grass, a curtain. A sphere, as large as the scale
/// of the object makes it.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct AiSightBlocker {
    pub radius: f32,
    /// How much each metre of it hides: at 1, two metres let 13% through.
    pub density: f32,
}

impl Default for AiSightBlocker {
    fn default() -> Self {
        Self { radius: 2.0, density: 1.0 }
    }
}

/// Makes a noise while it moves: steps, wheels.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct AiNoiseMaker {
    /// How far it can be heard (m).
    pub radius: f32,
    /// Slower than this it makes no noise (m/s): who sneaks is not heard.
    pub min_speed: f32,
    /// Seconds between a noise and the next.
    pub every_secs: f32,
}

impl Default for AiNoiseMaker {
    fn default() -> Self {
        Self { radius: 12.0, min_speed: 2.5, every_secs: 0.4 }
    }
}

/// Something that can be heard: a shot, a door, a stone that falls.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub struct AiNoise {
    /// Who made it: who hears it knows where they are.
    pub by: Option<Entity>,
    pub at: Vec3,
    /// How far it can be heard (m).
    pub radius: f32,
}

/// How an agent knows of somebody.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum How {
    #[default]
    Seen,
    Heard,
    /// By another of its team.
    Told,
}

/// What an agent knows of somebody.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
pub struct Known {
    pub entity: Entity,
    pub attitude: Attitude,
    /// Where it was the last time, on the ground.
    pub place: Vec3,
    pub velocity: Vec3,
    pub how: How,
    /// It sees it now.
    pub in_sight: bool,
    /// 0–1: at 1 it is noticed.
    pub noticed: f32,
    /// It was noticed, or heard, or told: before, the agent does not know.
    pub known: bool,
    /// How old this is (s).
    pub age: f32,
    /// How long ago it was last in sight (s).
    pub unseen_secs: f32,
}

impl Known {
    pub fn is_noticed(&self) -> bool {
        self.known
    }

    /// How much the place can still be trusted: 1 now, 0 when it is about to be forgotten.
    pub fn sure(&self, memory_secs: f32) -> f32 {
        if self.in_sight { 1.0 } else { (1.0 - self.age / memory_secs.max(0.01)).clamp(0.0, 1.0) }
    }
}

/// Why somebody in range is not seen.
#[derive(Reflect, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hidden {
    Angle,
    Wall,
    Smoke,
}

/// On an agent with [`AiSenses`] while the game runs: what it knows.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Awareness {
    known: Vec<Known>,
    target: Option<Entity>,
    /// The last noise, and how long ago (s).
    pub heard: Option<(Vec3, f32)>,
    /// Where it looks, when it is not where its body is turned (its front, +X).
    pub looks_towards: Option<Vec3>,
    /// Who is in range and not seen: why, and where the sight stops.
    #[reflect(ignore)]
    pub hidden: Vec<(Entity, Hidden, Vec3)>,
    /// Since it last looked around (s).
    #[reflect(ignore)]
    looked: f32,
}

impl Awareness {
    /// Everybody it is aware of, noticed or about to be.
    pub fn known(&self) -> &[Known] {
        &self.known
    }

    /// What it knows of somebody it noticed.
    pub fn knows(&self, entity: Entity) -> Option<&Known> {
        self.known.iter().find(|known| known.entity == entity && known.known)
    }

    /// Whether it sees somebody now, and noticed them.
    pub fn sees(&self, entity: Entity) -> bool {
        self.knows(entity).is_some_and(|known| known.in_sight)
    }

    /// The enemy that matters most: the nearest in sight, or else the one it is surest of.
    pub fn target(&self) -> Option<&Known> {
        self.target.and_then(|target| self.knows(target))
    }

    /// The enemies it noticed.
    pub fn enemies(&self) -> impl Iterator<Item = &Known> {
        self.known.iter().filter(|known| known.known && known.attitude == Attitude::Enemy)
    }

    /// As if it had seen it itself: a shot that hits it says where it comes from.
    pub fn learn(&mut self, entity: Entity, attitude: Attitude, place: Vec3, how: How) {
        match self.known.iter_mut().find(|known| known.entity == entity) {
            Some(known) if known.in_sight && known.known => {}
            Some(known) => {
                (known.attitude, known.place, known.how, known.known, known.age) = (attitude, place, how, true, 0.0);
            }
            None => self.known.push(Known { entity, attitude, place, velocity: Vec3::ZERO, how, in_sight: false, noticed: 0.0, known: true, age: 0.0, unseen_secs: f32::MAX }),
        }
    }

    /// Who it is about is no more: a dead enemy.
    pub fn forget(&mut self, entity: Entity) {
        self.known.retain(|known| known.entity != entity);
        if self.target == Some(entity) {
            self.target = None;
        }
    }

    fn choose_target(&mut self, from: Vec3, memory_secs: f32) {
        let worth = |known: &Known| {
            let distance = known.place.distance(from);
            // Who it is after stays the one, unless another is much closer.
            let distance = if self.target == Some(known.entity) { distance * 0.7 } else { distance };
            (!known.in_sight, if known.in_sight { distance } else { -known.sure(memory_secs) })
        };
        self.target = self.enemies().min_by(|a, b| worth(a).partial_cmp(&worth(b)).unwrap_or(std::cmp::Ordering::Equal)).map(|known| known.entity);
    }
}

/// Something changed in what an agent knows.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub struct AiSensed {
    pub agent: Entity,
    pub what: Sensed,
    /// `None`: a noise nobody made.
    pub who: Option<Entity>,
    pub place: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensed {
    /// It saw somebody and now knows them.
    Noticed,
    /// It does not see them any more.
    Lost,
    Heard,
    /// Another of its team told it.
    Told,
    /// Too long without news.
    Forgotten,
}

/// Not seen for this long, somebody is lost: not at every tree they run behind.
const LOST_AFTER: f32 = 1.0;
/// How often an agent looks around, when the rays are enough (s).
const LOOKS_EVERY: f32 = 0.1;
/// While it sees an enemy it tells its team again after this (s).
const TELLS_EVERY: f32 = 1.0;
/// Where a body is looked at, as shares of its height: head, chest, feet.
const LOOKED_AT: [f32; 3] = [0.93, 0.6, 0.12];
/// Less than this share of the light through the smoke is as good as nothing.
const SEEN_THROUGH: f32 = 0.15;

/// What can be seen from where.
#[derive(SystemParam)]
pub struct Sight<'w, 's> {
    physics: PhysicsQuery<'w, 's>,
    blockers: Query<'w, 's, (&'static AiSightBlocker, &'static GlobalTransform)>,
    bodies: Query<'w, 's, (), With<AiVisible>>,
    parents: Query<'w, 's, &'static ChildOf>,
}

impl Sight<'_, '_> {
    /// How much of the light gets from one place to the other (0–1), and what stops it.
    /// People do not hide people: who is [`AiVisible`] is not a wall, and neither is who is
    /// in `ignore`.
    pub fn between(&self, from: Vec3, to: Vec3, ignore: &[Option<Entity>]) -> (f32, Option<(Hidden, Vec3)>) {
        let way = to - from;
        let length = way.length();
        let Ok(direction) = Dir3::new(way) else { return (1.0, None) };
        let mut filter = QueryFilter::excluding(ignore.iter().flatten().copied()).without_sensors();
        // Each body on the way is taken out and the ray tried again: a crowd is not endless.
        for _ in 0..24 {
            let Some(hit) = self.physics.raycast(from, direction, length, &filter) else { break };
            if !self.is_body(hit.entity, ignore) {
                return (0.0, Some((Hidden::Wall, hit.point)));
            }
            filter.exclude.push(hit.entity);
        }
        let mut thick = 0.0;
        let mut first = to;
        for (blocker, at) in &self.blockers {
            let radius = blocker.radius * at.compute_transform().scale.max_element();
            if let Some((enter, leave)) = through(from, *direction, length, at.translation(), radius) {
                thick += (leave - enter) * blocker.density.max(0.0);
                if enter < from.distance(first) {
                    first = from + direction * enter;
                }
            }
        }
        let light = (-thick).exp();
        (light, (light < SEEN_THROUGH).then_some((Hidden::Smoke, first)))
    }

    /// The collider is of a body, or of a part of it.
    fn is_body(&self, entity: Entity, ignore: &[Option<Entity>]) -> bool {
        std::iter::once(entity).chain(self.parents.iter_ancestors(entity)).any(|entity| self.bodies.contains(entity) || ignore.contains(&Some(entity)))
    }
}

/// Where a segment enters a sphere and where it leaves it.
fn through(from: Vec3, direction: Vec3, length: f32, centre: Vec3, radius: f32) -> Option<(f32, f32)> {
    let along = (centre - from).dot(direction);
    let aside = (from + direction * along).distance_squared(centre);
    let half = (radius * radius - aside).max(0.0).sqrt();
    let (enter, leave) = ((along - half).max(0.0), (along + half).min(length));
    (half > 0.0 && leave > enter).then_some((enter, leave))
}

/// News on their way to who is of the same team.
#[derive(Resource, Default)]
pub(super) struct Reports(VecDeque<Report>);

struct Report {
    to: Entity,
    from: Entity,
    about: Entity,
    attitude: Attitude,
    place: Vec3,
    velocity: Vec3,
    /// Until it arrives (s).
    wait: f32,
    /// How old the news is (s).
    age: f32,
}

/// The rays made in this frame, for the Profiler.
#[derive(Resource, Default)]
pub(super) struct SensesCost {
    pub micros: f32,
}

pub(super) fn plugin(app: &mut App) {
    app.register_type::<AiTeam>()
        .register_type::<TeamRelations>()
        .register_type::<AiSenses>()
        .register_type::<AiVisible>()
        .register_type::<AiSightBlocker>()
        .register_type::<AiNoiseMaker>()
        .register_type::<Awareness>()
        .init_resource::<TeamRelations>()
        .init_resource::<Reports>()
        .init_resource::<SensesCost>()
        .add_message::<AiNoise>()
        .add_message::<AiSensed>();
}

/// Gives a head to who has senses.
pub(super) fn wake(mut commands: Commands, new: Query<(Entity, Has<Blackboard>), (With<AiSenses>, Without<Awareness>)>) {
    for (agent, has_blackboard) in &new {
        let mut agent = commands.entity(agent);
        // Agents that start together do not all look in the same frame.
        agent.try_insert(Awareness { looked: agent.id().index_u32() as f32 % 7.0 / 7.0 * LOOKS_EVERY, ..default() });
        if !has_blackboard {
            agent.try_insert(Blackboard::default());
        }
    }
}

/// Players can be seen without asking for it: who puts an agent in a level expects it. An
/// [`AiVisible`] that does not stand out hides one, an [`AiTeam`] says on which side they are.
pub(super) fn show_players(mut commands: Commands, players: Query<(Entity, Has<AiVisible>, Has<AiTeam>), (With<PlayerPawn>, Or<(Without<AiVisible>, Without<AiTeam>)>)>, agents: Query<(), With<AiSenses>>) {
    if agents.is_empty() {
        return;
    }
    for (player, is_visible, has_team) in &players {
        if !is_visible {
            commands.entity(player).try_insert(AiVisible::default());
        }
        if !has_team {
            commands.entity(player).try_insert(AiTeam::new("Players"));
        }
    }
}

/// The game stopped: nobody knows anything.
pub(super) fn sleep(mut commands: Commands, agents: Query<Entity, With<Awareness>>, mut reports: ResMut<Reports>) {
    for agent in &agents {
        commands.entity(agent).try_remove::<Awareness>();
    }
    reports.0.clear();
}

/// Steps, for who has an [`AiNoiseMaker`].
pub(super) fn make_noise(time: Res<Time>, mut makers: Query<(Entity, &AiNoiseMaker, &GlobalTransform, Local2)>, mut commands: Commands, mut noises: MessageWriter<AiNoise>) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    for (entity, maker, at, steps) in &mut makers {
        let place = at.translation();
        let Some(mut steps) = steps else {
            commands.entity(entity).try_insert(Steps { place, wait: 0.0 });
            continue;
        };
        let speed = place.distance(steps.place) / dt;
        steps.place = place;
        steps.wait -= dt;
        // Faster than anything that walks: it was put somewhere else.
        if (maker.min_speed..200.0).contains(&speed) && steps.wait <= 0.0 && maker.radius > 0.0 {
            steps.wait = maker.every_secs.max(0.05);
            noises.write(AiNoise { by: Some(entity), at: place, radius: maker.radius });
        }
    }
}

type Local2<'w> = Option<&'w mut Steps>;

/// Where a noise maker was, and until when it is silent.
#[derive(Component)]
pub(super) struct Steps {
    place: Vec3,
    wait: f32,
}

type Agent<'w> = (Entity, &'w AiSenses, &'w mut Awareness, &'w GlobalTransform, Option<&'w Collider>, Has<CharacterController>, Option<&'w AiTeam>, Option<&'w mut Blackboard>);
type Visible<'w> = (Entity, &'w AiVisible, &'w GlobalTransform, Option<&'w Collider>, Has<CharacterController>, Option<&'w AiTeam>);

/// Everything an agent learns in a frame.
#[allow(clippy::too_many_arguments)]
pub(super) fn sense(
    time: Res<Time>,
    budget: Res<AiBudget>,
    relations: Res<TeamRelations>,
    sight: Sight,
    visible: Query<Visible>,
    mut agents: Query<Agent>,
    mut noises: MessageReader<AiNoise>,
    mut reports: ResMut<Reports>,
    mut cost: ResMut<SensesCost>,
    mut sensed: MessageWriter<AiSensed>,
    mut places: Local<Vec<(Entity, Vec3)>>,
) {
    let started = oxide_platform::time::Instant::now();
    let dt = time.delta_secs();
    if dt <= 0.0 {
        cost.micros = 0.0;
        return; // paused
    }
    struct Shown {
        entity: Entity,
        feet: Vec3,
        height: f32,
        stands_out: f32,
        velocity: Vec3,
        team: Option<AiTeam>,
    }
    let before = std::mem::take(&mut *places);
    let shown: Vec<Shown> = visible
        .iter()
        .map(|(entity, visible, at, collider, character, team)| {
            let feet = feet_of(at, collider, character);
            let old = before.iter().find(|(known, _)| *known == entity).map_or(feet, |(_, place)| *place);
            let velocity = (feet - old) / dt;
            let velocity = if velocity.length() > 200.0 { Vec3::ZERO } else { velocity };
            places.push((entity, feet));
            Shown { entity, feet, height: visible.height, stands_out: visible.stands_out.max(0.0), velocity, team: team.cloned() }
        })
        .collect();

    // What the ears and the others say.
    let noises: Vec<AiNoise> = noises.read().copied().collect();
    let team_of = |entity: Entity| visible.get(entity).ok().and_then(|(.., team)| team.cloned());
    for noise in &noises {
        let maker_team = noise.by.and_then(team_of);
        for (agent, senses, mut aware, at, collider, character, team, _) in &mut agents {
            let attitude = relations.between(team, maker_team.as_ref());
            if noise.by == Some(agent) || attitude == Attitude::Friend {
                continue;
            }
            let ears = feet_of(at, collider, character) + UP * senses.eye_height;
            let distance = ears.distance(noise.at);
            if distance > noise.radius.min(senses.hearing_range) {
                continue;
            }
            if distance > noise.radius * senses.through_walls {
                let behind = sight.between(ears, noise.at + UP * 0.3, &[Some(agent), noise.by]).1.is_some_and(|(why, _)| why == Hidden::Wall);
                if behind {
                    continue;
                }
            }
            aware.heard = Some((noise.at, 0.0));
            if let Some(by) = noise.by {
                aware.learn(by, attitude, noise.at, How::Heard);
            }
            sensed.write(AiSensed { agent, what: Sensed::Heard, who: noise.by, place: noise.at });
        }
    }
    for report in &mut reports.0 {
        report.wait -= dt;
        report.age += dt;
    }
    for index in (0..reports.0.len()).rev() {
        if reports.0[index].wait > 0.0 {
            continue;
        }
        let Some(report) = reports.0.remove(index) else { continue };
        let Ok((agent, _, mut aware, ..)) = agents.get_mut(report.to) else { continue };
        // Its own eyes, and fresher news, count more.
        if aware.knows(report.about).is_some_and(|known| known.in_sight || known.age <= report.age) {
            continue;
        }
        let was_known = aware.knows(report.about).is_some();
        aware.learn(report.about, report.attitude, report.place, How::Told);
        if let Some(known) = aware.known.iter_mut().find(|known| known.entity == report.about) {
            (known.age, known.velocity) = (report.age, report.velocity);
        }
        if !was_known {
            sensed.write(AiSensed { agent, what: Sensed::Told, who: Some(report.about), place: report.place });
        }
    }

    // The eyes: who looked longest ago goes first.
    let mut order: Vec<(f32, Entity)> = Vec::new();
    for (agent, _, mut aware, ..) in &mut agents {
        aware.looked += dt;
        if let Some((_, age)) = &mut aware.heard {
            *age += dt;
        }
        for known in &mut aware.known {
            known.age += dt;
            known.unseen_secs += dt;
        }
        if aware.looked >= LOOKS_EVERY {
            order.push((aware.looked, agent));
        }
    }
    order.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut rays = budget.sight_rays;
    let mut told: Vec<(Entity, Known)> = Vec::new();
    for (looked, agent) in order {
        if rays == 0 {
            break;
        }
        let Ok((agent, senses, mut aware, at, collider, character, team, _)) = agents.get_mut(agent) else { continue };
        let since = looked.min(0.5);
        aware.looked = 0.0;
        aware.hidden.clear();
        let eyes = feet_of(at, collider, character) + UP * senses.eye_height;
        let ahead = aware.looks_towards.and_then(Vec3::try_normalize).unwrap_or_else(|| front(at.rotation()));
        for other in &shown {
            let attitude = relations.between(team, other.team.as_ref());
            if other.entity == agent || attitude == Attitude::Friend || other.stands_out <= 0.0 {
                continue;
            }
            let chest = other.feet + UP * other.height * LOOKED_AT[1];
            let distance = eyes.distance(chest);
            let near = distance <= senses.near_range;
            let mut share = 0.0;
            if distance <= senses.sight_range || near {
                let angle = ahead.angle_between(chest - eyes).to_degrees();
                let half = senses.sight_angle.clamp(0.0, 360.0) / 2.0;
                if angle > half && !near {
                    aware.hidden.push((other.entity, Hidden::Angle, chest));
                } else {
                    let mut stopped = None;
                    for part in LOOKED_AT {
                        rays = rays.saturating_sub(1);
                        let (light, stop) = sight.between(eyes, other.feet + UP * other.height * part, &[Some(agent), Some(other.entity)]);
                        match stop {
                            Some(stop) => stopped = stopped.or(Some(stop)),
                            None => share += light / LOOKED_AT.len() as f32,
                        }
                    }
                    if share <= 0.0 {
                        if let Some((why, place)) = stopped {
                            aware.hidden.push((other.entity, why, place));
                        }
                    } else if !near {
                        // Slower far away, at the edge of the eye and for who stands still.
                        let far = distance / senses.sight_range.max(0.01);
                        share *= 1.0 / (1.0 + 5.0 * far * far);
                        share *= 1.0 - 0.6 * (angle / half.max(0.01)).clamp(0.0, 1.0).powi(2);
                        share *= 0.6 + 0.4 * (other.velocity.length() / 2.0).min(1.0);
                    }
                }
            }
            let index = match aware.known.iter().position(|known| known.entity == other.entity) {
                Some(index) => index,
                None if share > 0.0 => {
                    let new = Known { entity: other.entity, attitude, place: other.feet, velocity: other.velocity, how: How::Seen, in_sight: true, noticed: 0.0, known: false, age: 0.0, unseen_secs: 0.0 };
                    aware.known.push(new);
                    aware.known.len() - 1
                }
                None => continue,
            };
            let known = &mut aware.known[index];
            known.attitude = attitude;
            if share > 0.0 {
                known.noticed = (known.noticed + since * share * other.stands_out / senses.notice_secs.max(0.001)).min(1.0);
                known.in_sight = true;
                known.unseen_secs = 0.0;
                if known.noticed >= 1.0 || known.known && known.how == How::Seen {
                    let first = !known.known || known.how != How::Seen;
                    (known.place, known.velocity, known.how, known.known, known.age) = (other.feet, other.velocity, How::Seen, true, 0.0);
                    known.noticed = 1.0;
                    if first {
                        sensed.write(AiSensed { agent, what: Sensed::Noticed, who: Some(other.entity), place: other.feet });
                    }
                    if attitude == Attitude::Enemy {
                        told.push((agent, *known));
                    }
                }
            } else {
                known.in_sight = false;
                if known.unseen_secs > LOST_AFTER {
                    known.noticed = (known.noticed - since * 0.5).max(0.0);
                }
            }
        }
    }

    // What is over, who matters, and what the trees read.
    for (agent, senses, mut aware, at, _, _, _, blackboard) in &mut agents {
        let aware = &mut *aware;
        for known in &aware.known {
            let gone = !visible.contains(known.entity);
            if known.known && !gone && known.how == How::Seen && known.unseen_secs > LOST_AFTER && known.unseen_secs - dt <= LOST_AFTER {
                sensed.write(AiSensed { agent, what: Sensed::Lost, who: Some(known.entity), place: known.place });
            }
        }
        aware.known.retain(|known| {
            let forgotten = !visible.contains(known.entity) || known.age > senses.memory_secs || !known.known && !known.in_sight && known.noticed <= 0.0;
            if forgotten && known.known {
                sensed.write(AiSensed { agent, what: Sensed::Forgotten, who: Some(known.entity), place: known.place });
            }
            !forgotten
        });
        if aware.heard.is_some_and(|(_, age)| age > senses.memory_secs) {
            aware.heard = None;
        }
        aware.choose_target(at.translation(), senses.memory_secs);
        let Some(mut blackboard) = blackboard else { continue };
        let blackboard = blackboard.bypass_change_detection();
        let target = aware.target();
        blackboard.set("enemy_known", target.is_some());
        blackboard.set("enemy_in_sight", target.is_some_and(|target| target.in_sight));
        match target {
            Some(target) => {
                blackboard.set("enemy_place", target.place);
                blackboard.set("enemy_distance", target.place.distance(at.translation()));
            }
            None => {
                blackboard.remove("enemy_place");
                blackboard.remove("enemy_distance");
            }
        }
        match aware.heard {
            Some((place, _)) => blackboard.set("heard_place", place),
            None => blackboard.remove("heard_place"),
        }
    }

    // Who sees an enemy says it to the others.
    for (from, news) in told {
        if reports.0.iter().any(|report| report.from == from && report.about == news.entity) {
            continue;
        }
        let Ok((_, senses, _, at, _, _, team, _)) = agents.get(from) else { continue };
        if senses.report_range <= 0.0 {
            continue;
        }
        for (to, _, other, there, _, _, their, _) in &agents {
            let told_lately = other.knows(news.entity).is_some_and(|known| known.in_sight || known.age < TELLS_EVERY);
            let near = at.translation().distance(there.translation()) <= senses.report_range;
            if to == from || told_lately || !near || relations.between(team, their) != Attitude::Friend {
                continue;
            }
            reports.0.push_back(Report { to, from, about: news.entity, attitude: relations.between(their, team_of(news.entity).as_ref()), place: news.place, velocity: news.velocity, wait: senses.report_delay.max(0.0), age: 0.0 });
        }
    }
    cost.micros = started.elapsed().as_secs_f32() * 1e6;
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use oxide_physics::{OxidePhysicsPlugin, RigidBody};
    use std::time::Duration;

    #[derive(Resource, Default)]
    struct Said(Vec<AiSensed>);

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, OxidePhysicsPlugin, plugin))
            .init_resource::<AiBudget>()
            .init_resource::<Said>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
            .add_systems(Update, ((wake, show_players, make_noise, sense).chain(), |mut said: ResMut<Said>, mut news: MessageReader<AiSensed>| said.0.extend(news.read().copied())).chain());
        app.update();
        app
    }

    fn steps(app: &mut App, secs: f32) {
        for _ in 0..(secs * 60.0) as usize {
            app.update();
        }
    }

    /// Looks along +X.
    fn agent(app: &mut App, team: &str, at: Vec3, senses: AiSenses) -> Entity {
        app.world_mut().spawn((AiTeam::new(team), senses, Transform::from_translation(at))).id()
    }

    fn somebody(app: &mut App, team: &str, at: Vec3) -> Entity {
        app.world_mut().spawn((AiTeam::new(team), AiVisible::default(), Transform::from_translation(at))).id()
    }

    #[test]
    fn a_player_is_seen_without_asking_for_it() {
        let mut app = app();
        let me = agent(&mut app, "Enemies", Vec3::ZERO, AiSenses::default());
        let player = app.world_mut().spawn((PlayerPawn, Transform::from_xyz(6.0, 0.0, 0.0))).id();
        steps(&mut app, 2.0);
        assert!(aware(&app, me).sees(player));
        assert_eq!(aware(&app, me).target().unwrap().attitude, Attitude::Enemy);
    }

    fn wall(app: &mut App, at: Vec3, size: Vec3) -> Entity {
        app.world_mut().spawn((RigidBody::Static, Collider::Cuboid { size }, Transform::from_translation(at))).id()
    }

    fn aware(app: &App, agent: Entity) -> &Awareness {
        app.world().get::<Awareness>(agent).unwrap()
    }

    fn said(app: &App, agent: Entity) -> Vec<Sensed> {
        app.world().resource::<Said>().0.iter().filter(|news| news.agent == agent).map(|news| news.what).collect()
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(wake).initialize(&mut world);
        IntoSystem::into_system(show_players).initialize(&mut world);
        IntoSystem::into_system(sleep).initialize(&mut world);
        IntoSystem::into_system(make_noise).initialize(&mut world);
        IntoSystem::into_system(sense).initialize(&mut world);
    }

    #[test]
    fn the_same_team_is_friend_and_the_others_are_enemies() {
        let (red, blue, none) = (AiTeam::new("Red"), AiTeam::new("Blue"), AiTeam::default());
        let mut relations = TeamRelations::default();
        assert_eq!(relations.between(Some(&red), Some(&red)), Attitude::Friend);
        assert_eq!(relations.between(Some(&red), Some(&blue)), Attitude::Enemy);
        assert_eq!(relations.between(Some(&red), Some(&none)), Attitude::Neutral);
        assert_eq!(relations.between(Some(&red), None), Attitude::Neutral);
        relations.0.push(Relation { one: "Blue".into(), other: "Red".into(), attitude: Attitude::Friend });
        assert_eq!(relations.between(Some(&red), Some(&blue)), Attitude::Friend);
    }

    #[test]
    fn who_is_near_is_noticed_before_who_is_far_and_nobody_at_once() {
        let mut app = app();
        let senses = AiSenses { report_range: 0.0, ..default() };
        let watches_near = agent(&mut app, "Red", Vec3::ZERO, senses.clone());
        somebody(&mut app, "Blue", Vec3::X * 5.0);
        let watches_far = agent(&mut app, "Red", Vec3::Y * 200.0, senses);
        let far = somebody(&mut app, "Blue", Vec3::new(30.0, 200.0, 0.0));
        steps(&mut app, 0.2);
        assert!(aware(&app, watches_near).target().is_none(), "nobody is seen at once");
        steps(&mut app, 1.3);
        assert!(aware(&app, watches_near).target().is_some_and(|known| known.in_sight && known.how == How::Seen));
        assert!(aware(&app, watches_far).target().is_none());
        steps(&mut app, 5.0);
        assert!(aware(&app, watches_far).sees(far));
        assert_eq!(said(&app, watches_near), [Sensed::Noticed], "it is said once");
    }

    #[test]
    fn behind_a_wall_behind_the_back_and_in_the_smoke_nobody_is_seen() {
        let mut app = app();
        let senses = AiSenses { report_range: 0.0, ..default() };
        let places = [0.0, 100.0, 200.0, 300.0].map(|y| Vec3::Y * y);
        let agents = places.map(|place| agent(&mut app, "Red", place, senses.clone()));
        let others = [10.0, -10.0, 10.0, 10.0].iter().zip(places).map(|(x, place)| somebody(&mut app, "Blue", place + Vec3::X * *x)).collect::<Vec<_>>();
        wall(&mut app, places[0] + Vec3::new(5.0, 0.0, 2.0), Vec3::new(0.5, 6.0, 4.0));
        let smoke = app.world_mut().spawn((AiSightBlocker::default(), Transform::from_translation(places[2] + Vec3::new(5.0, 0.0, 1.0)))).id();
        // A low wall: the head is over it.
        wall(&mut app, places[3] + Vec3::new(5.0, 0.0, 0.5), Vec3::new(0.5, 6.0, 1.0));
        steps(&mut app, 3.0);
        for (index, why) in [Hidden::Wall, Hidden::Angle, Hidden::Smoke].into_iter().enumerate() {
            let aware = aware(&app, agents[index]);
            assert!(aware.known().is_empty(), "{why:?}");
            assert_eq!(aware.hidden.iter().find(|(entity, ..)| *entity == others[index]).map(|(_, why, _)| *why), Some(why));
        }
        assert!(aware(&app, agents[3]).sees(others[3]));
        app.world_mut().despawn(smoke);
        steps(&mut app, 3.0);
        assert!(aware(&app, agents[2]).sees(others[2]));
    }

    #[test]
    fn who_hides_is_remembered_where_it_was_and_then_forgotten() {
        let mut app = app();
        let me = agent(&mut app, "Red", Vec3::ZERO, AiSenses { memory_secs: 4.0, ..default() });
        let other = somebody(&mut app, "Blue", Vec3::X * 8.0);
        steps(&mut app, 2.0);
        assert!(aware(&app, me).sees(other));
        app.world_mut().get_mut::<Transform>(other).unwrap().translation = Vec3::X * -30.0;
        steps(&mut app, 2.0);
        let known = *aware(&app, me).target().unwrap();
        assert!(!known.in_sight && known.place.distance(Vec3::X * 8.0) < 0.1 && known.age > 1.5, "{known:?}");
        assert!(known.sure(4.0) < 0.7);
        assert_eq!(app.world().get::<Blackboard>(me).unwrap().vec3("enemy_place"), Some(known.place));
        steps(&mut app, 3.0);
        assert!(aware(&app, me).known().is_empty());
        assert_eq!(said(&app, me), [Sensed::Noticed, Sensed::Lost, Sensed::Forgotten]);
        let blackboard = app.world().get::<Blackboard>(me).unwrap();
        assert!(blackboard.vec3("enemy_place").is_none() && !blackboard.flag("enemy_known"));
    }

    #[test]
    fn noises_are_heard_as_far_as_they_go_and_less_through_walls() {
        let mut app = app();
        let deaf = AiSenses { hearing_range: 0.0, ..default() };
        let back = Vec3::X * -10.0;
        let hears = agent(&mut app, "Red", Vec3::ZERO, AiSenses::default());
        let does_not = agent(&mut app, "Red", Vec3::Y * 3.0, deaf);
        let far = agent(&mut app, "Red", Vec3::X * 25.0, AiSenses { report_range: 0.0, ..default() });
        let friend = agent(&mut app, "Blue", Vec3::Y * -3.0, AiSenses::default());
        let shooter = somebody(&mut app, "Blue", back);
        let shot = AiNoise { by: Some(shooter), at: back, radius: 15.0 };
        app.world_mut().write_message(shot);
        app.update();
        app.update();
        let known = aware(&app, hears).knows(shooter).unwrap();
        assert!(known.how == How::Heard && !known.in_sight && known.place == back);
        assert_eq!(app.world().get::<Blackboard>(hears).unwrap().vec3("heard_place"), Some(back));
        for (agent, why) in [(does_not, "deaf"), (far, "too far"), (friend, "a friend's")] {
            assert!(aware(&app, agent).heard.is_none(), "{why}");
        }
        // Another one, with a wall between: ten metres of fifteen are too many.
        wall(&mut app, Vec3::new(-5.0, 0.0, 5.0), Vec3::new(0.5, 60.0, 10.0));
        steps(&mut app, 0.1);
        app.world_mut().get_mut::<Awareness>(hears).unwrap().heard = None;
        app.world_mut().write_message(shot);
        app.update();
        app.update();
        assert!(aware(&app, hears).heard.is_none());
        app.world_mut().write_message(AiNoise { radius: 25.0, ..shot });
        app.update();
        app.update();
        assert!(aware(&app, hears).heard.is_some());
    }

    #[test]
    fn who_runs_is_heard_and_who_walks_slowly_is_not() {
        let mut app = app();
        let me = agent(&mut app, "Red", Vec3::ZERO, AiSenses { sight_range: 0.0, near_range: 0.0, ..default() });
        let other = app.world_mut().spawn((AiTeam::new("Blue"), AiVisible::default(), AiNoiseMaker::default(), Transform::from_xyz(-6.0, 0.0, 0.0))).id();
        let mut go = |speed: f32| {
            for _ in 0..40 {
                app.world_mut().get_mut::<Transform>(other).unwrap().translation.y += speed / 60.0;
                app.update();
            }
            aware(&app, me).knows(other).is_some()
        };
        assert!(!go(1.0));
        assert!(go(5.0));
    }

    #[test]
    fn the_team_is_told_after_a_while_and_only_nearby() {
        let mut app = app();
        let blind = AiSenses { sight_range: 0.0, near_range: 0.0, ..default() };
        let sees = agent(&mut app, "Red", Vec3::ZERO, AiSenses { report_range: 20.0, report_delay: 1.0, notice_secs: 0.0, ..default() });
        let near = agent(&mut app, "Red", Vec3::Y * 10.0, blind.clone());
        let far = agent(&mut app, "Red", Vec3::Y * 40.0, blind.clone());
        let enemy = agent(&mut app, "Blue", Vec3::Y * -5.0, blind);
        let other = somebody(&mut app, "Blue", Vec3::X * 8.0);
        steps(&mut app, 0.6);
        assert!(aware(&app, sees).sees(other));
        assert!(aware(&app, near).knows(other).is_none(), "not yet");
        steps(&mut app, 1.0);
        let told = aware(&app, near).knows(other).unwrap();
        assert!(told.how == How::Told && told.age >= 0.9, "it is as old as when it was seen: {told:?}");
        assert!(aware(&app, far).knows(other).is_none());
        assert!(aware(&app, enemy).knows(other).is_none());
        // It goes on being told while it is seen, and the news stay fresh.
        steps(&mut app, 6.0);
        assert!(aware(&app, near).knows(other).unwrap().age < 3.5);
        assert_eq!(said(&app, near), [Sensed::Told]);
    }

    /// With few rays everybody still gets to look, one after the other.
    #[test]
    fn a_crowd_takes_turns() {
        let mut app = app();
        app.world_mut().resource_mut::<AiBudget>().sight_rays = 6;
        let senses = AiSenses { sight_angle: 360.0, report_range: 0.0, ..default() };
        let agents: Vec<Entity> = (0..20).map(|index| agent(&mut app, "Red", Vec3::Y * index as f32, senses.clone())).collect();
        let other = somebody(&mut app, "Blue", Vec3::new(6.0, 10.0, 0.0));
        steps(&mut app, 6.0);
        assert!(agents.iter().all(|agent| aware(&app, *agent).sees(other)));
    }

    #[test]
    fn a_segment_goes_through_a_sphere() {
        let at = |centre: Vec3| through(Vec3::ZERO, Vec3::X, 10.0, centre, 2.0);
        assert_eq!(at(Vec3::X * 5.0), Some((3.0, 7.0)));
        assert_eq!(at(Vec3::X), Some((0.0, 3.0)), "from inside");
        assert_eq!(at(Vec3::X * 13.0), None);
        assert_eq!(at(Vec3::new(5.0, 3.0, 0.0)), None);
    }
}
