//! What moves and reacts in a level without any code: doors, moving platforms,
//! jump pads and things to pick up. The engine's Actors are made of these
//! components, and a game's own can be too.
//!
//! - [`Door`] opens its [`DoorLeaf`]s when a character comes near (someone inside a
//!   sensor below it), or when the game sets [`Door::open`];
//! - [`Mover`] takes its entity back and forth: whoever stands on it goes along;
//! - [`JumpPad`] throws up what enters its sensor;
//! - [`Pickup`] is taken by the player who touches it: a [`PickedUp`] message, and
//!   one more item in the player's [`Inventory`].
//!
//! They work during Play only, and start from where the level has them: the place
//! an entity has when Play begins is its place at rest.

use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;
use oxide_axes::UP;
use oxide_physics::{CharacterController, CharacterState, CharacterSystems, Forces, PhysicsSystems, RigidBody, StandingOn, TriggerEntered, TriggerExited};
use oxide_spline::EaseCurve;

use crate::character::{FirstPersonController, ThirdPersonController, game_running};
use crate::flow::{GameplaySystems, PlayerPawn, rules_run};
use oxide_net::{Copied, ShareAppExt, Step, StepSystems, StillPlace, has_authority};

/// A door: its leaves are the objects below it with a [`DoorLeaf`].
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Door {
    /// Opens for the characters inside the sensors below it.
    pub automatic: bool,
    /// Nobody gets through, however near.
    pub locked: bool,
    /// The game wants it open, whoever is near.
    pub open: bool,
    /// From closed to open (s).
    pub seconds: f32,
    /// How long it stays open when nobody is near any more (s).
    pub closes_after: f32,
    /// The leaves that turn go away from who opens it, on either side.
    pub away: bool,
}

impl Default for Door {
    fn default() -> Self {
        Self { automatic: true, locked: false, open: false, seconds: 0.8, closes_after: 1.0, away: true }
    }
}

/// A part of a [`Door`] that moves: how far it is from its place when the
/// door is open.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct DoorLeaf {
    /// Turn around its own vertical, in degrees, for who comes from the front (+X) of the
    /// door: put its origin at the hinge.
    pub turn_degrees: f32,
    /// Slide along its own axes (m).
    pub slide: Vec3,
}

impl Default for DoorLeaf {
    fn default() -> Self {
        Self { turn_degrees: 90.0, slide: Vec3::ZERO }
    }
}

/// How a [`Mover`] goes on when it gets there.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum MoverRun {
    /// There and back, for ever.
    #[default]
    BackAndForth,
    /// There, and it stays.
    Once,
    /// There, and again from the start: for what goes round.
    Again,
}

#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum MoverStart {
    #[default]
    AtOnce,
    /// The first time a character stands on it.
    WhenStoodOn,
}

/// Moves its entity from its place in the level to another one. With a kinematic
/// body it carries the characters standing on it and pushes the rest.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Mover {
    /// How far it goes, along its own axes (m).
    pub offset: Vec3,
    /// How much it turns around its own vertical on the way, in degrees.
    pub turn_degrees: f32,
    /// One way (s).
    pub seconds: f32,
    /// How long it waits at each end (s).
    pub wait: f32,
    pub run: MoverRun,
    pub start: MoverStart,
    pub curve: EaseCurve,
    /// The game holds it where it is.
    pub stopped: bool,
}

impl Default for Mover {
    fn default() -> Self {
        Self {
            offset: Vec3::new(4.0, 0.0, 0.0),
            turn_degrees: 0.0,
            seconds: 3.0,
            wait: 1.0,
            run: MoverRun::BackAndForth,
            start: MoverStart::AtOnce,
            curve: EaseCurve::SMOOTH,
            stopped: false,
        }
    }
}

/// Throws up the characters and the bodies that enter it: on an entity with a
/// [`Sensor`](oxide_physics::Sensor), or above one.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct JumpPad {
    /// How high they get (m).
    pub height: f32,
}

impl Default for JumpPad {
    fn default() -> Self {
        Self { height: 4.0 }
    }
}

/// Something the player takes by touching it: on an entity with a
/// [`Sensor`](oxide_physics::Sensor), or above one.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Pickup {
    /// What it is: the name it has in the [`Inventory`].
    pub item: String,
    pub amount: f32,
    /// It comes back after this long (s). 0: it does not.
    pub respawn_seconds: f32,
    /// How fast it turns, in degrees per second.
    pub spin_degrees: f32,
    /// How far up and down it floats (m).
    pub float_height: f32,
}

impl Default for Pickup {
    fn default() -> Self {
        Self { item: "coin".to_owned(), amount: 1.0, respawn_seconds: 0.0, spin_degrees: 90.0, float_height: 0.1 }
    }
}

/// What a player has picked up.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Inventory {
    pub items: Vec<InventoryItem>,
}

#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default)]
pub struct InventoryItem {
    pub item: String,
    pub amount: f32,
}

impl Inventory {
    pub fn amount(&self, item: &str) -> f32 {
        self.items.iter().find(|have| have.item == item).map_or(0.0, |have| have.amount)
    }

    pub fn add(&mut self, item: &str, amount: f32) {
        match self.items.iter_mut().find(|have| have.item == item) {
            Some(have) => have.amount += amount,
            None => self.items.push(InventoryItem { item: item.to_owned(), amount }),
        }
    }

    /// Takes that many away, if there are enough of them.
    pub fn take(&mut self, item: &str, amount: f32) -> bool {
        let Some(have) = self.items.iter_mut().find(|have| have.item == item && have.amount >= amount) else { return false };
        have.amount -= amount;
        true
    }
}

/// A player took a [`Pickup`].
#[derive(Message, Clone, Debug, PartialEq)]
pub struct PickedUp {
    pub pickup: Entity,
    pub player: Entity,
    pub item: String,
    pub amount: f32,
}

/// Where a moving entity is when nothing moves it: taken when Play begins.
#[derive(Component, Clone, Copy)]
struct Rest(Transform);

/// Where something that moves by itself comes back to, in the space of what it hangs from: a
/// platform, a coin. `None`: it does not, or has not begun.
pub fn rest(world: &World, entity: Entity) -> Option<Transform> {
    world.get::<Rest>(entity).map(|rest| rest.0)
}

/// It hangs from something else now: from here on what moves by itself comes back to `place`.
pub fn rest_at(world: &mut World, entity: Entity, place: Transform) {
    if let Some(mut rest) = world.get_mut::<Rest>(entity) {
        rest.0 = place;
    }
}

/// How far a [`Mover`] is. It changes only when the mover sets off or is held: where it is in
/// between is a function of the step, on every machine.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct MoverState {
    /// Seconds of its run, waits included, when it last set off.
    pub(crate) before: f32,
    /// The step at which it last set off; `None`: it stands still.
    pub(crate) since: Option<Step>,
    pub(crate) started: bool,
}

impl MoverState {
    fn time(&self, step: Step, step_secs: f32) -> f32 {
        self.before + self.since.map_or(0.0, |since| step.since(since.0).max(0) as f32 * step_secs)
    }
}

/// How far a [`Door`] is.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct DoorState {
    /// 0 closed, 1 open.
    opening: f32,
    /// Seconds since the last reason to be open.
    alone: f32,
    /// It has been open for someone: it does not open by itself at the start.
    used: bool,
    /// Who opened it was behind it: the leaves turn the other way.
    from_behind: bool,
    /// Where who opens it now is: a door caught while it closes on their side
    /// ends closing first, then opens away from them.
    wanted_from_behind: bool,
    /// Nothing keeps it open.
    closing: bool,
}

/// A [`Pickup`] that was taken, and the step when it was.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Taken(Step);

/// Who is inside each sensor.
#[derive(Resource, Default)]
struct Inside(EntityHashMap<EntityHashSet>);

/// The mechanisms, in `FixedUpdate` before the characters move.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct MechanismSystems;

pub(crate) fn plugin(app: &mut App) {
    crate::net_core(app);
    app.register_type::<Door>()
        .register_type::<DoorLeaf>()
        .register_type::<Mover>()
        .register_type::<JumpPad>()
        .register_type::<Pickup>()
        .register_type::<Inventory>()
        .init_resource::<Inside>()
        .add_message::<PickedUp>()
        .add_message::<TriggerEntered>()
        .add_message::<TriggerExited>()
        // Not in `GameplaySystems`: what is only shown moves on every machine.
        .configure_sets(FixedUpdate, MechanismSystems.after(StepSystems).before(CharacterSystems).before(PhysicsSystems).run_if(rules_run).run_if(game_running))
        // Always: what is inside at Stop still is when the next Play begins, and
        // the physics tells only the changes.
        .add_systems(FixedUpdate, who_is_inside.before(MechanismSystems))
        .add_systems(
            FixedUpdate,
            (take_rest, start_movers.run_if(has_authority), (move_movers, (open_doors.run_if(has_authority), move_leaves).chain(), throw_up, (pick_up, come_back).run_if(has_authority)))
                .chain()
                .in_set(MechanismSystems),
        )
        .add_systems(Update, (hide_taken, show_pickups).chain().in_set(GameplaySystems).run_if(game_running))
        .add_observer(shown_again)
        // Others see them move as we do: what they need to know of each is little.
        .share::<Door>()
        .share::<DoorState>()
        .share::<Mover>()
        .share::<MoverState>()
        .share::<Pickup>()
        .share::<Taken>()
        .share::<Inventory>()
        .register_required_components::<Mover, StillPlace>()
        .register_required_components::<Pickup, StillPlace>()
        .add_systems(Update, forget.run_if(not(game_running)));
}

type Moving = Or<(With<Mover>, With<DoorLeaf>, With<Pickup>)>;

fn take_rest(moving: Query<(Entity, &Transform), (Moving, Without<Rest>)>, doors: Query<Entity, (With<Door>, Without<DoorState>)>, movers: Query<Entity, (With<Mover>, Without<MoverState>)>, mut commands: Commands) {
    for (entity, place) in &moving {
        commands.entity(entity).try_insert(Rest(*place));
    }
    for door in &doors {
        commands.entity(door).try_insert(DoorState::default());
    }
    for mover in &movers {
        commands.entity(mover).try_insert(MoverState::default());
    }
}

type Played = Or<(With<Rest>, With<DoorState>, With<MoverState>, With<Taken>)>;

/// Back in the editor: the next Play starts from what the level has then.
fn forget(played: Query<Entity, Played>, mut commands: Commands) {
    for entity in &played {
        commands.entity(entity).try_remove::<(Rest, DoorState, MoverState, Taken)>();
    }
}

fn who_is_inside(mut entered: MessageReader<TriggerEntered>, mut exited: MessageReader<TriggerExited>, existing: Query<()>, mut inside: ResMut<Inside>) {
    for message in entered.read() {
        inside.0.entry(message.sensor).or_default().insert(message.other);
    }
    for message in exited.read() {
        if let Some(who) = inside.0.get_mut(&message.sensor) {
            who.remove(&message.other);
        }
    }
    inside.0.retain(|sensor, who| {
        who.retain(|entity| existing.contains(*entity));
        !who.is_empty() && existing.contains(*sensor)
    });
}

/// `entity` and what is above it, up to the first with `T`.
fn owner<T: Component>(entity: Entity, parents: &Query<&ChildOf>, wanted: &Query<(), With<T>>) -> Option<Entity> {
    std::iter::once(entity).chain(parents.iter_ancestors(entity)).find(|entity| wanted.contains(*entity))
}

/// Where a mover is after `time` seconds: 0 at its place, 1 at the other end.
fn way(mover: &Mover, time: f32) -> f32 {
    let (seconds, wait) = (mover.seconds.max(0.01), mover.wait.max(0.0));
    let leg = seconds + wait;
    // It waits before it leaves.
    let along = |time: f32| ((time - wait) / seconds).clamp(0.0, 1.0);
    let part = match mover.run {
        MoverRun::Once => along(time),
        MoverRun::Again => along(time.rem_euclid(leg)),
        MoverRun::BackAndForth => {
            let time = time.rem_euclid(2.0 * leg);
            if time < leg { along(time) } else { 1.0 - along(time - leg) }
        }
    };
    mover.curve.at(part)
}

pub(crate) fn moved(rest: &Transform, offset: Vec3, turn_degrees: f32, part: f32) -> Transform {
    Transform {
        translation: rest.translation + rest.rotation * offset * part,
        rotation: rest.rotation * Quat::from_axis_angle(UP, (turn_degrees * part).to_radians()),
        scale: rest.scale,
    }
}

fn place(transform: &mut Mut<Transform>, wanted: Transform) {
    if transform.translation != wanted.translation || transform.rotation != wanted.rotation {
        transform.translation = wanted.translation;
        transform.rotation = wanted.rotation;
    }
}

/// Which movers set off or are held in this step.
fn start_movers(
    (time, step): (Res<Time>, Res<Step>),
    standing: Query<&StandingOn>,
    parents: Query<&ChildOf>,
    all: Query<(), With<Mover>>,
    mut movers: Query<(Entity, &Mover, &mut MoverState)>,
) {
    let stood_on: EntityHashSet = standing.iter().filter_map(|on| owner(on.entity?, &parents, &all)).collect();
    for (entity, mover, mut state) in &mut movers {
        let started = state.started || mover.start == MoverStart::AtOnce || stood_on.contains(&entity);
        let goes = started && !mover.stopped;
        if started != state.started || goes != state.since.is_some() {
            // The step that begins now is already on its way.
            let last = step.0.wrapping_sub(1);
            let before = state.time(Step(last), time.delta_secs());
            *state = MoverState { before, since: goes.then_some(Step(last)), started };
        }
    }
}

fn move_movers((time, step): (Res<Time>, Res<Step>), mut movers: Query<(&Mover, &MoverState, &Rest, &mut Transform)>) {
    for (mover, state, rest, mut transform) in &mut movers {
        if state.since.is_some() {
            place(&mut transform, moved(&rest.0, mover.offset, mover.turn_degrees, way(mover, state.time(*step, time.delta_secs()))));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn open_doors(
    time: Res<Time>,
    inside: Res<Inside>,
    parents: Query<&ChildOf>,
    all: Query<(), With<Door>>,
    characters: Query<&GlobalTransform, With<CharacterController>>,
    mut doors: Query<(Entity, &Door, &GlobalTransform, &mut DoorState)>,
    leaves: Query<(Entity, &DoorLeaf)>,
) {
    // The side only matters to the leaves that turn.
    let turning: EntityHashSet = leaves.iter().filter(|(_, leaf)| leaf.turn_degrees != 0.0).filter_map(|(leaf, _)| owner(leaf, &parents, &all)).collect();
    // The first who came near each door.
    let mut near: EntityHashMap<Vec3> = EntityHashMap::default();
    for (sensor, who) in &inside.0 {
        if let Some(place) = who.iter().find_map(|entity| characters.get(*entity).ok())
            && let Some(door) = owner(*sensor, &parents, &all)
        {
            near.insert(door, place.translation());
        }
    }
    let dt = time.delta_secs();
    for (door, settings, place, mut known) in &mut doors {
        let mut state = *known;
        let visitor = near.get(&door).filter(|_| settings.automatic && !settings.locked);
        let asked = settings.open || visitor.is_some();
        // Not while it is open: it would close on who is going through.
        if asked && (state.opening == 0.0 || state.closing) {
            let behind = |visitor: &Vec3| place.affine().inverse().transform_point3(*visitor).x < 0.0;
            state.wanted_from_behind = settings.away && visitor.is_some_and(behind);
        }
        if state.opening == 0.0 || !turning.contains(&door) {
            state.from_behind = state.wanted_from_behind;
        }
        if asked {
            state.alone = 0.0;
            state.used = true;
        } else {
            state.alone += dt;
        }
        // One the game closes does so at once; one people leave waits a little.
        let waits = settings.automatic && !settings.locked && state.used && state.alone < settings.closes_after;
        let step = dt / settings.seconds.max(0.01);
        state.closing = !(asked || waits);
        let opens = !state.closing && state.from_behind == state.wanted_from_behind;
        state.opening = (state.opening + if opens { step } else { -step }).clamp(0.0, 1.0);
        // How long it has been alone matters only until it closes: the others do not hear of
        // every step in which nothing happens.
        state.alone = state.alone.min(settings.closes_after.max(0.0));
        known.set_if_neq(state);
    }
}

fn move_leaves(parents: Query<&ChildOf>, all: Query<(), With<Door>>, doors: Query<&DoorState>, mut leaves: Query<(Entity, &DoorLeaf, &Rest, &mut Transform)>) {
    for (leaf, moves, rest, mut transform) in &mut leaves {
        let Some(state) = owner(leaf, &parents, &all).and_then(|door| doors.get(door).ok()) else { continue };
        let turn = if state.from_behind { -moves.turn_degrees } else { moves.turn_degrees };
        place(&mut transform, moved(&rest.0, moves.slide, turn, EaseCurve::SMOOTH.at(state.opening)));
    }
}

/// The speed that gets something `height` metres up.
fn speed_for(height: f32, gravity: f32) -> f32 {
    (2.0 * gravity.max(0.0) * height.max(0.0)).sqrt()
}

fn throw_up(
    inside: Res<Inside>,
    parents: Query<&ChildOf>,
    all: Query<(), With<JumpPad>>,
    pads: Query<&JumpPad>,
    // Not the ones that are only shown: who plays here is thrown up at once, too.
    mut characters: Query<(&CharacterController, &mut CharacterState), Without<Copied>>,
    mut bodies: Query<(&RigidBody, Option<&mut Forces>), (Without<CharacterController>, Without<Copied>)>,
    settings: Option<Res<oxide_physics::PhysicsSettings>>,
    mut commands: Commands,
) {
    let gravity = settings.map_or(9.81, |settings| -settings.gravity.z);
    for (sensor, who) in &inside.0 {
        let Some(pad) = owner(*sensor, &parents, &all).and_then(|pad| pads.get(pad).ok()) else { continue };
        for &entity in who {
            if let Ok((controller, mut state)) = characters.get_mut(entity) {
                // On its way up already: thrown a moment ago, and still inside.
                if state.velocity.z <= 0.1 {
                    state.velocity.z = speed_for(pad.height, controller.gravity);
                    state.grounded = false;
                }
            } else if let Ok((RigidBody::Dynamic, forces)) = bodies.get_mut(entity) {
                match forces {
                    Some(mut forces) => {
                        let speed = forces.linear_velocity().z;
                        if speed <= 0.1 {
                            let mass = forces.mass();
                            forces.add_impulse(UP * (speed_for(pad.height, gravity) - speed) * mass);
                        }
                    }
                    // Its mass and speed are known from the next step.
                    None => {
                        commands.entity(entity).try_insert(Forces::default());
                    }
                }
            }
        }
    }
}

type Player = Or<(With<PlayerPawn>, With<ThirdPersonController>, With<FirstPersonController>)>;

fn pick_up(
    inside: Res<Inside>,
    parents: Query<&ChildOf>,
    all: Query<(), With<Pickup>>,
    step: Res<Step>,
    pickups: Query<&Pickup, Without<Taken>>,
    mut players: Query<Option<&mut Inventory>, Player>,
    mut messages: MessageWriter<PickedUp>,
    mut commands: Commands,
) {
    let mut taken = EntityHashSet::default();
    for (sensor, who) in &inside.0 {
        let Some(entity) = owner(*sensor, &parents, &all) else { continue };
        let Some(&player) = who.iter().find(|who| players.contains(**who)) else { continue };
        let Ok(pickup) = pickups.get(entity) else { continue };
        if !taken.insert(entity) {
            continue;
        }
        if let Ok(Some(mut inventory)) = players.get_mut(player) {
            inventory.add(&pickup.item, pickup.amount);
        }
        messages.write(PickedUp { pickup: entity, player, item: pickup.item.clone(), amount: pickup.amount });
        commands.entity(entity).try_insert(Taken(*step));
    }
}

fn come_back((time, step): (Res<Time>, Res<Step>), taken: Query<(Entity, &Pickup, &Taken)>, mut commands: Commands) {
    for (entity, pickup, taken) in &taken {
        if pickup.respawn_seconds > 0.0 && step.since(taken.0.0) as f32 * time.delta_secs() >= pickup.respawn_seconds {
            commands.entity(entity).try_remove::<Taken>();
        }
    }
}

fn hide_taken(mut taken: Query<&mut Visibility, Added<Taken>>) {
    for mut visibility in &mut taken {
        *visibility = Visibility::Hidden;
    }
}

fn shown_again(back: On<Remove<Taken>>, mut pickups: Query<&mut Visibility>) {
    if let Ok(mut visibility) = pickups.get_mut(back.entity) {
        *visibility = Visibility::Inherited;
    }
}

fn show_pickups(time: Res<Time>, mut pickups: Query<(&Pickup, &Rest, &mut Transform), Without<Taken>>) {
    let now = time.elapsed_secs();
    for (pickup, rest, mut transform) in &mut pickups {
        // Not all together.
        let phase = rest.0.translation.x + rest.0.translation.y * 1.7;
        let turned = moved(&rest.0, Vec3::ZERO, pickup.spin_degrees * now, 1.0);
        let up = UP * pickup.float_height * (now * 2.0 + phase).sin();
        place(&mut transform, Transform { translation: turned.translation + up, ..turned });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::GameState;
    use bevy::time::TimeUpdateStrategy;
    use oxide_axes::{FORWARD, RIGHT};
    use oxide_physics::{CharacterInput, Collider, OxidePhysicsPlugin, Sensor};
    use oxide_remote::editor::EditorState;
    use std::time::Duration;

    /// A floor, and a character standing at the origin.
    fn app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, OxidePhysicsPlugin, bevy::state::app::StatesPlugin))
            .init_state::<GameState>()
            .configure_sets(FixedUpdate, GameplaySystems.run_if(in_state(GameState::Playing)))
            .add_plugins(plugin)
            .insert_resource(Time::<Fixed>::from_hz(60.0))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)));
        app.world_mut().resource_mut::<NextState<GameState>>().set(GameState::Playing);
        app.world_mut().spawn((RigidBody::Static, Collider::Cuboid { size: Vec3::new(60.0, 60.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5)));
        let player = app.world_mut().spawn((CharacterController::default(), PlayerPawn, Inventory::default(), Transform::from_xyz(0.0, 0.0, 0.92))).id();
        steps(&mut app, 5);
        (app, player)
    }

    fn steps(app: &mut App, n: usize) {
        for _ in 0..n {
            app.update();
        }
    }

    fn at(app: &App, entity: Entity) -> Transform {
        *app.world().get::<Transform>(entity).unwrap()
    }

    fn walk(app: &mut App, who: Entity, velocity: Vec3) {
        app.world_mut().get_mut::<CharacterInput>(who).unwrap().velocity = velocity;
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        fn initializes<M>(system: impl IntoSystem<(), (), M>) {
            IntoSystem::into_system(system).initialize(&mut World::new());
        }
        initializes(take_rest);
        initializes(forget);
        initializes(who_is_inside);
        initializes(move_movers);
        initializes(open_doors);
        initializes(move_leaves);
        initializes(start_movers);
        initializes(hide_taken);
        initializes(throw_up);
        initializes(pick_up);
        initializes(come_back);
        initializes(show_pickups);
    }

    #[test]
    fn the_way_of_a_mover() {
        let mover = Mover { seconds: 2.0, wait: 1.0, curve: EaseCurve::LINEAR, ..default() };
        let along = |mover: &Mover, times: &[f32]| times.iter().map(|t| (way(mover, *t) * 100.0).round() / 100.0).collect::<Vec<_>>();
        assert_eq!(along(&mover, &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0]), [0.0, 0.0, 0.5, 1.0, 1.0, 0.5, 0.0, 0.5]);
        assert_eq!(along(&Mover { run: MoverRun::Once, ..mover.clone() }, &[2.0, 3.0, 50.0]), [0.5, 1.0, 1.0]);
        assert_eq!(along(&Mover { run: MoverRun::Again, ..mover }, &[2.0, 3.5, 5.0]), [0.5, 0.0, 0.5]);
    }

    #[test]
    fn a_platform_waits_for_who_steps_on_it_and_takes_them_along() {
        let (mut app, player) = app();
        // Its own axes are turned: its X is the level's Y.
        let platform = app
            .world_mut()
            .spawn((
                Mover { offset: Vec3::new(6.0, 0.0, 0.0), seconds: 1.0, wait: 0.2, run: MoverRun::Once, start: MoverStart::WhenStoodOn, ..default() },
                RigidBody::Kinematic,
                Collider::Cuboid { size: Vec3::new(3.0, 3.0, 0.2) },
                Transform::from_xyz(3.0, 0.0, 0.1).with_rotation(Quat::from_rotation_z(90f32.to_radians())),
            ))
            .id();
        steps(&mut app, 60);
        assert_eq!(at(&app, platform).translation, Vec3::new(3.0, 0.0, 0.1), "nobody is on it");
        walk(&mut app, player, FORWARD * 3.0);
        steps(&mut app, 50);
        walk(&mut app, player, Vec3::ZERO);
        steps(&mut app, 90);
        let platform = at(&app, platform).translation;
        assert!(platform.distance(Vec3::new(3.0, 6.0, 0.1)) < 0.01, "{platform}");
        let player = at(&app, player).translation;
        assert!((player.y - 6.0).abs() < 0.15 && player.z > 1.0, "{player}");
    }

    #[test]
    fn a_door_opens_for_who_comes_and_closes_behind_them() {
        let (mut app, player) = app();
        let door = app.world_mut().spawn((Door { seconds: 0.3, closes_after: 0.3, ..default() }, Transform::from_xyz(5.0, 0.0, 0.0), Visibility::default())).id();
        app.world_mut().spawn((Sensor, Collider::Cuboid { size: Vec3::new(4.0, 2.0, 2.0) }, Transform::from_xyz(0.0, 0.0, 1.0), ChildOf(door)));
        let hinge = app.world_mut().spawn((DoorLeaf::default(), RigidBody::Kinematic, Transform::from_xyz(0.0, -0.5, 0.0), ChildOf(door))).id();
        app.world_mut().spawn((Collider::Cuboid { size: Vec3::new(0.1, 1.0, 2.0) }, Transform::from_xyz(0.0, 0.5, 1.0), ChildOf(hinge)));
        let sliding = app.world_mut().spawn((DoorLeaf { turn_degrees: 0.0, slide: RIGHT }, Transform::from_xyz(0.0, 1.0, 0.0), ChildOf(door))).id();
        let turned = |app: &App| at(app, hinge).rotation.to_euler(EulerRot::ZYX).0.to_degrees();
        steps(&mut app, 60);
        assert_eq!((turned(&app), at(&app, sliding).translation.y), (0.0, 1.0));
        walk(&mut app, player, FORWARD * 4.0);
        steps(&mut app, 60);
        assert!((turned(&app) + 90.0).abs() < 0.5, "away from who comes from behind: {}", turned(&app));
        assert!((at(&app, sliding).translation.y - 2.0).abs() < 1e-3);
        steps(&mut app, 120);
        assert!(at(&app, player).translation.x > 9.0, "went through: {}", at(&app, player).translation);
        assert!(turned(&app).abs() < 0.5, "closed again: {}", turned(&app));
        // Locked, only the game opens it.
        app.world_mut().get_mut::<Door>(door).unwrap().locked = true;
        walk(&mut app, player, -FORWARD * 4.0);
        steps(&mut app, 90);
        assert!(turned(&app).abs() < 0.5 && at(&app, player).translation.x > 5.0, "locked");
        app.world_mut().get_mut::<Door>(door).unwrap().open = true;
        steps(&mut app, 30);
        assert!((turned(&app) - 90.0).abs() < 0.5);
    }

    /// Someone who comes back while the door still closes finds it on their side:
    /// it does not open in their face (#119).
    #[test]
    fn a_door_caught_while_it_closes_opens_away_from_who_comes() {
        let (mut app, player) = app();
        let door = app.world_mut().spawn((Door { seconds: 1.0, closes_after: 0.1, ..default() }, Transform::from_xyz(5.0, 0.0, 0.0), Visibility::default())).id();
        app.world_mut().spawn((Sensor, Collider::Cuboid { size: Vec3::new(4.0, 2.0, 2.0) }, Transform::from_xyz(0.0, 0.0, 1.0), ChildOf(door)));
        // Only the hinge: nothing in the way.
        let hinge = app.world_mut().spawn((DoorLeaf::default(), Transform::from_xyz(0.0, -0.5, 0.0), ChildOf(door))).id();
        let turned = |app: &App| at(app, hinge).rotation.to_euler(EulerRot::ZYX).0.to_degrees();
        let put = |app: &mut App, x: f32| app.world_mut().get_mut::<Transform>(player).unwrap().translation.x = x;
        put(&mut app, 4.0);
        steps(&mut app, 80);
        assert!((turned(&app) + 90.0).abs() < 0.5, "open towards the front: {}", turned(&app));
        // Out by the front, and back in from there while it is halfway.
        put(&mut app, 20.0);
        steps(&mut app, 36);
        let halfway = turned(&app);
        assert!((-80.0..-10.0).contains(&halfway), "closing: {halfway}");
        put(&mut app, 6.0);
        let mut before = halfway;
        for _ in 0..110 {
            app.update();
            let now = turned(&app);
            assert!(now >= before - 0.5, "never back towards who comes: {before} → {now}");
            before = now;
        }
        assert!((before - 90.0).abs() < 0.5, "open, away from them: {before}");
        // Open, someone from the other side does not make it close on them.
        put(&mut app, 4.0);
        steps(&mut app, 20);
        assert!((turned(&app) - 90.0).abs() < 0.5, "{}", turned(&app));
    }

    #[test]
    fn a_jump_pad_throws_characters_and_bodies_as_high_as_it_says() {
        let (mut app, player) = app();
        let pad = |app: &mut App, x: f32| {
            let pad = app.world_mut().spawn((JumpPad { height: 3.0 }, Transform::from_xyz(x, 0.0, 0.0), Visibility::default())).id();
            app.world_mut().spawn((Sensor, Collider::Cylinder { radius: 0.8, height: 0.4 }, Transform::from_xyz(0.0, 0.0, 0.2), ChildOf(pad)));
        };
        pad(&mut app, 2.0);
        pad(&mut app, -6.0);
        let ball = app.world_mut().spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.3 }, Transform::from_xyz(-6.0, 0.0, 2.0))).id();
        walk(&mut app, player, FORWARD * 2.0);
        let (mut highest, mut ball_highest) = (0f32, 0f32);
        for step in 0..150 {
            app.update();
            highest = highest.max(at(&app, player).translation.z);
            if step > 60 {
                ball_highest = ball_highest.max(at(&app, ball).translation.z);
            }
        }
        assert!((highest - 0.91 - 3.0).abs() < 0.2, "the character got to {highest}");
        assert!((ball_highest - 0.5 - 3.0).abs() < 0.4, "the ball got to {ball_highest}");
    }

    #[test]
    fn the_player_picks_things_up_and_they_come_back() {
        let (mut app, player) = app();
        #[derive(Resource, Default)]
        struct Seen(Vec<PickedUp>);
        app.init_resource::<Seen>().add_systems(Update, |mut picked: MessageReader<PickedUp>, mut seen: ResMut<Seen>| seen.0.extend(picked.read().cloned()));
        let coin = app
            .world_mut()
            .spawn((
                Pickup { item: "gem".into(), amount: 5.0, respawn_seconds: 2.0, ..default() },
                Sensor,
                Collider::Sphere { radius: 0.5 },
                Transform::from_xyz(2.0, 0.0, 1.0),
                Visibility::default(),
            ))
            .id();
        // Someone who is not a player walks through it.
        let other = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(2.0, -3.0, 0.92))).id();
        walk(&mut app, other, RIGHT * 4.0);
        steps(&mut app, 90);
        assert!(app.world().resource::<Seen>().0.is_empty());
        let turned = at(&app, coin).rotation;
        assert!(turned.angle_between(Quat::IDENTITY) > 0.1, "it turns");
        walk(&mut app, player, FORWARD * 4.0);
        steps(&mut app, 60);
        assert_eq!(app.world().resource::<Seen>().0, [PickedUp { pickup: coin, player, item: "gem".into(), amount: 5.0 }]);
        assert_eq!(app.world().get::<Inventory>(player).unwrap().amount("gem"), 5.0);
        assert_eq!(app.world().get::<Visibility>(coin), Some(&Visibility::Hidden));
        steps(&mut app, 120);
        assert_eq!(app.world().get::<Visibility>(coin), Some(&Visibility::Inherited));
        let mut inventory = app.world_mut().get_mut::<Inventory>(player).unwrap();
        assert!(inventory.take("gem", 3.0) && !inventory.take("gem", 3.0));
        assert_eq!(inventory.amount("gem"), 2.0);
    }

    /// In the editor the level stays as it is, and the next Play starts from
    /// where things are then.
    #[test]
    fn nothing_moves_outside_play() {
        let (mut app, _) = app();
        app.insert_resource(EditorState { playing: true, ..default() });
        let platform = app.world_mut().spawn((Mover { wait: 0.0, ..default() }, Transform::from_xyz(0.0, 0.0, 9.0))).id();
        steps(&mut app, 90);
        assert!(at(&app, platform).translation.x > 0.5);
        app.world_mut().resource_mut::<EditorState>().playing = false;
        app.update();
        // As Stop and then the author do.
        app.world_mut().get_mut::<Transform>(platform).unwrap().translation = Vec3::new(20.0, 0.0, 9.0);
        steps(&mut app, 30);
        assert_eq!(at(&app, platform).translation.x, 20.0);
        app.world_mut().resource_mut::<EditorState>().playing = true;
        steps(&mut app, 2);
        assert!((at(&app, platform).translation.x - 20.0).abs() < 0.1);
    }
}
