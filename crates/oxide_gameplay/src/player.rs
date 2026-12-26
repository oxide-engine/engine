//! Who plays, and what they do.
//!
//! - [`PlayerState`] is a person: one entity for each, with their name, score and lives. There
//!   is always one, also in a game played alone; in a match over the network there is one
//!   for everybody who is in it (`docs/multiplayer.md`).
//! - [`ControlledBy`] is on the character (the pawn) that a player moves, and [`Controls`]
//!   on the player.
//! - [`PlayerInput`] is what a player does in one fixed step: their actions and where they
//!   look. A character is moved in `FixedUpdate` by the input of its player, whoever that
//!   is and wherever they sit:
//!
//! ```ignore
//! fn steer(players: Query<&PlayerInput>, mut boats: Query<(&ControlledBy, &mut Boat)>) {
//!     for (controlled, mut boat) in &mut boats {
//!         let Ok(input) = players.get(controlled.0) else { continue };
//!         boat.throttle = input.axis2d("boat.steer").y;
//!         if input.just_pressed("boat.horn") { … }
//!     }
//! }
//! ```
//!
//! - [`LocalPlayer`] is on the players who sit at this machine, with the devices they hold.
//!   Actions declared [`ActionDef::local`](crate::input::ActionDef::local) (menus, the
//!   zoom of the camera) stay on this machine and are read from
//!   [`ActionState`](crate::input::ActionState).

use bevy::input::InputSystems;
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use oxide_net::{Role, ShareAppExt, StepSystems, has_authority};
use oxide_remote::EditorOnly;

use crate::character::{FirstPersonController, ThirdPersonController, game_running};
use crate::flow::{MatchScoped, PlayerPawn};
use crate::split_screen::PlayerView;
use crate::input::{ActionKind, ActionState, InjectedInput, InputActionSystems, InputMap, RawInput, Rebinding, evaluate};

/// A person who plays.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
#[require(PlayerInput)]
pub struct PlayerState {
    pub name: String,
    /// 1, 2, 3… in the order they came; the number of who left is given again.
    pub number: u32,
    pub score: i64,
    /// Meaningless when the [`GameMode`](crate::flow::GameMode) has infinite lives.
    pub lives_left: u32,
    /// Countdown to their next character (`None`: they have one, or no life is left).
    pub respawn_in: Option<f32>,
    /// There and back to the server (ms); 0 for who sits at it.
    pub ping_ms: f32,
}

/// On a player who sits at this machine.
#[derive(Component, Reflect, Clone, Debug, Default)]
#[reflect(Component, Default)]
pub struct LocalPlayer {
    pub devices: Devices,
    /// Their own actions, when they are not the first at this machine: the first one's are
    /// the resource [`ActionState`], which menus read too.
    pub actions: ActionState,
    /// As the resource [`InjectedInput`], for a player who is not the first.
    pub injected: InjectedInput,
    /// A velocity on the ground that replaces the keys (m/s): a click to walk to.
    pub steer: Option<Vec2>,
    /// Where they look, in radians. The engine takes it from their camera.
    pub yaw: f32,
    pub pitch: f32,
    #[reflect(ignore)]
    heard: Vec<Heard>,
}

/// What a player holds.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum Devices {
    /// All there is: who plays alone at a machine.
    #[default]
    All,
    KeyboardAndMouse,
    Gamepad(Entity),
    /// Nothing yet: a gamepad that is not there any more, or was never turned on.
    Nothing,
}

/// The pawn is moved by this player.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq, Eq)]
#[reflect(Component)]
#[relationship(relationship_target = Controls)]
pub struct ControlledBy(#[entities] pub Entity);

/// What a player moves.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq, Eq)]
#[reflect(Component)]
#[relationship_target(relationship = ControlledBy)]
pub struct Controls(Vec<Entity>);

impl Controls {
    /// The character of the player.
    pub fn pawn(&self) -> Option<Entity> {
        self.0.first().copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = Entity> + '_ {
        self.0.iter().copied()
    }
}

/// What the players of this machine do, for what belongs to one screen: their camera, a menu.
#[derive(SystemParam)]
pub struct LocalInput<'w, 's> {
    first: Res<'w, ActionState>,
    players: Query<'w, 's, (Entity, &'static PlayerState, &'static LocalPlayer)>,
}

impl LocalInput<'_, '_> {
    /// The actions of the player a camera belongs to; a camera of nobody is of the first.
    pub fn of(&self, view: Option<&PlayerView>) -> &ActionState {
        let Some(view) = view else { return &self.first };
        let first = self.players.iter().min_by_key(|(_, player, _)| player.number).map(|(entity, ..)| entity);
        match self.players.get(view.player) {
            Ok((entity, _, local)) if Some(entity) != first => &local.actions,
            _ => &self.first,
        }
    }

    /// Of everybody at this machine, the first player before the others.
    pub fn all(&self) -> impl Iterator<Item = &ActionState> {
        let first = self.players.iter().map(|(_, player, _)| player.number).min();
        std::iter::once(&*self.first).chain(self.players.iter().filter(move |(_, player, _)| Some(player.number) != first).map(|(.., local)| &local.actions))
    }

    /// Somebody at this machine pressed it.
    pub fn just_pressed(&self, action: &str) -> bool {
        self.all().any(|actions| actions.just_pressed(action))
    }
}

/// Whose character is whose, for what follows the player on the screen.
#[derive(SystemParam)]
pub struct LocalPawns<'w, 's> {
    local: Query<'w, 's, (&'static PlayerState, Option<&'static Controls>), With<LocalPlayer>>,
    controls: Query<'w, 's, &'static Controls>,
    controlled: Query<'w, 's, (), With<ControlledBy>>,
}

impl LocalPawns<'_, '_> {
    /// The character of the first player at this machine.
    pub fn first(&self) -> Option<Entity> {
        self.local.iter().min_by_key(|(player, _)| player.number).and_then(|(_, controls)| controls?.pawn())
    }

    /// The character of a player.
    pub fn of(&self, player: Entity) -> Option<Entity> {
        self.controls.get(player).ok()?.pawn()
    }

    /// The camera with this view follows this one: it is of its player.
    pub fn seen_by(&self, view: Option<&PlayerView>, pawn: Entity) -> bool {
        match view {
            Some(view) => self.of(view.player) == Some(pawn),
            None => self.may_follow(pawn),
        }
    }

    /// The camera follows this one: it is of the first player here, or, as long as they
    /// have none, one that nobody moves. Never that of somebody else.
    pub fn may_follow(&self, pawn: Entity) -> bool {
        match self.first() {
            Some(first) => first == pawn,
            None => !self.controlled.contains(pawn),
        }
    }
}

/// Values are kept in steps of this size: every machine reads the same number.
const VALUE_STEPS: f32 = 1000.0;
const ANGLE_STEPS: f32 = 65536.0 / std::f32::consts::TAU;

/// An action in a step.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepAction {
    pub(crate) value: [i16; 2],
    pub(crate) pressed: bool,
    pub(crate) just_pressed: bool,
    pub(crate) just_released: bool,
}

/// What a player does in one fixed step. On the server it is what arrived from them for
/// that step.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct PlayerInput {
    /// One for each action of [`StepActions`], in that order; those after the last are at rest.
    pub(crate) actions: Vec<StepAction>,
    pub(crate) yaw: u16,
    pub(crate) pitch: i16,
    /// Centimetres a second.
    pub(crate) steer: Option<[i16; 2]>,
    #[reflect(ignore)]
    names: std::sync::Arc<Vec<String>>,
}

impl PlayerInput {
    fn get(&self, action: &str) -> Option<&StepAction> {
        let index = self.names.binary_search_by(|name| name.as_str().cmp(action)).ok()?;
        self.actions.get(index)
    }

    pub fn pressed(&self, action: &str) -> bool {
        self.get(action).is_some_and(|action| action.pressed)
    }

    /// In this step, however short the press was: none is lost between two steps.
    pub fn just_pressed(&self, action: &str) -> bool {
        self.get(action).is_some_and(|action| action.just_pressed)
    }

    pub fn just_released(&self, action: &str) -> bool {
        self.get(action).is_some_and(|action| action.just_released)
    }

    pub fn axis2d(&self, action: &str) -> Vec2 {
        self.get(action).map_or(Vec2::ZERO, |action| Vec2::new(action.value[0] as f32, action.value[1] as f32) / VALUE_STEPS)
    }

    /// Value of a 1D axis (or of a button: 0 to 1).
    pub fn value(&self, action: &str) -> f32 {
        self.axis2d(action).x
    }

    /// Where the player looks, turned around the vertical (radians).
    pub fn yaw(&self) -> f32 {
        self.yaw as f32 / ANGLE_STEPS
    }

    /// Up is positive (radians).
    pub fn pitch(&self) -> f32 {
        self.pitch as f32 / ANGLE_STEPS
    }

    /// The direction the player looks in.
    pub fn look(&self) -> Vec3 {
        let (sin, cos) = self.pitch().sin_cos();
        let ground = Vec2::from_angle(self.yaw()) * cos;
        ground.extend(sin)
    }

    /// The velocity on the ground asked for by a click, instead of the keys (m/s).
    pub fn steer(&self) -> Option<Vec2> {
        self.steer.map(|steer| Vec2::new(steer[0] as f32, steer[1] as f32) / 100.0)
    }

    /// The step after this one if nothing else is known: what is held stays held.
    pub fn held(&self) -> Self {
        let mut next = self.clone();
        for action in &mut next.actions {
            (action.just_pressed, action.just_released) = (false, false);
        }
        next
    }

    /// Looks where it did, and does nothing.
    #[cfg(feature = "online")]
    pub(crate) fn at_rest(&self) -> Self {
        Self { actions: Vec::new(), steer: None, ..self.clone() }
    }

    /// The presses of `other` count too.
    #[cfg(feature = "online")]
    pub(crate) fn also_press(&mut self, other: &Self) {
        for (index, late) in other.actions.iter().enumerate().filter(|(_, action)| action.just_pressed) {
            if self.actions.len() <= index {
                self.actions.resize(index + 1, StepAction::default());
            }
            let action = &mut self.actions[index];
            if !action.just_pressed {
                *action = StepAction { just_pressed: true, pressed: true, value: if action.pressed { action.value } else { late.value }, just_released: false };
            }
        }
    }

    #[cfg(feature = "online")]
    pub(crate) fn made_of(actions: Vec<StepAction>, yaw: u16, pitch: i16, steer: Option<[i16; 2]>, names: &StepActions) -> Self {
        Self { actions, yaw, pitch, steer, names: names.names.clone() }
    }
}

/// The names of the actions that are part of a [`PlayerInput`], sorted: all but the local ones.
#[derive(Resource, Clone, Debug, Default)]
pub struct StepActions {
    pub(crate) names: std::sync::Arc<Vec<String>>,
}

/// What was heard of an action since the last step.
#[derive(Clone, Copy, Debug, Default)]
struct Heard {
    value: Vec2,
    pressed: bool,
    just_pressed: bool,
    just_released: bool,
    /// Adds up until a step takes it (the mouse).
    sum: bool,
}

fn whole(value: f32, steps: f32) -> i16 {
    (value * steps).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16
}

impl LocalPlayer {
    fn hear(&mut self, map: &InputMap, names: &[String], actions: &ActionState) {
        self.heard.resize(names.len(), Heard::default());
        for (name, heard) in names.iter().zip(&mut self.heard) {
            let Some(now) = actions.get(name) else { continue };
            let sum = now.kind != ActionKind::Button && map.action(name).is_some_and(|action| action.bindings.iter().any(|binding| binding.source.is_unbounded()));
            heard.value = if sum { heard.value + now.value } else { now.value };
            heard.sum = sum;
            heard.pressed = now.pressed;
            heard.just_pressed |= now.just_pressed;
            heard.just_released |= now.just_released;
        }
    }

    /// The input of a step. A press and a release between the same two steps become two steps.
    fn take_step(&mut self, names: &std::sync::Arc<Vec<String>>) -> PlayerInput {
        let mut actions: Vec<StepAction> = self
            .heard
            .iter_mut()
            .map(|heard| {
                let just_pressed = std::mem::take(&mut heard.just_pressed);
                let just_released = !just_pressed && std::mem::take(&mut heard.just_released);
                let value = if just_pressed && heard.value == Vec2::ZERO { Vec2::X } else { heard.value };
                if heard.sum {
                    heard.value = Vec2::ZERO;
                }
                let value = [whole(value.x, VALUE_STEPS), whole(value.y, VALUE_STEPS)];
                StepAction { value, pressed: heard.pressed || just_pressed, just_pressed, just_released }
            })
            .collect();
        // What is at rest at the end does not have to be said.
        while actions.last().is_some_and(|action| *action == StepAction::default()) {
            actions.pop();
        }
        PlayerInput {
            actions,
            yaw: (self.yaw.rem_euclid(std::f32::consts::TAU) * ANGLE_STEPS).round() as u32 as u16,
            pitch: whole(self.pitch, ANGLE_STEPS),
            steer: self.steer.map(|steer| [whole(steer.x, 100.0), whole(steer.y, 100.0)]),
            names: names.clone(),
        }
    }
}

/// How many play at this machine: a second one needs a gamepad. Set it at any time.
#[derive(Resource, Reflect, Clone, Copy, Debug, PartialEq, Eq)]
#[reflect(Resource, Default)]
pub struct LocalPlayers(pub u32);

impl Default for LocalPlayers {
    fn default() -> Self {
        Self(1)
    }
}

/// The systems of the players.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum PlayerSystems {
    /// `PreUpdate`: who is at this machine, what they hold, what they press.
    Listen,
    /// `FixedFirst`: every local player has the input of the step.
    Step,
}

pub(crate) fn plugin(app: &mut App) {
    crate::net_core(app);
    app.init_resource::<LocalPlayers>()
        .init_resource::<StepActions>()
        .register_type::<PlayerState>()
        .register_type::<LocalPlayer>()
        .register_type::<LocalPlayers>()
        .register_type::<PlayerInput>()
        .register_type::<ControlledBy>()
        .register_type::<Controls>()
        .configure_sets(PreUpdate, PlayerSystems::Listen.after(InputActionSystems).after(InputSystems))
        .add_systems(PreStartup, (seat_players, share_devices).chain())
        .add_systems(
            PreUpdate,
            (
                (seat_players, share_devices).chain().before(InputActionSystems),
                (name_actions, listen).chain().in_set(PlayerSystems::Listen),
            ),
        )
        .configure_sets(FixedFirst, PlayerSystems::Step.after(StepSystems))
        .add_systems(FixedFirst, step.in_set(PlayerSystems::Step))
        .share::<PlayerState>()
        .share_too::<ControlledBy>()
        .add_systems(
            RunFixedMainLoop,
            (possess.run_if(game_running).run_if(has_authority), release.run_if(not(game_running))).in_set(RunFixedMainLoopSystems::BeforeFixedMainLoop),
        )
        .add_observer(stop_when_released)
        .add_observer(take_pawns_away);
}

/// The first number that nobody has.
pub(crate) fn free_number<'a>(players: impl Iterator<Item = &'a PlayerState>) -> u32 {
    let mut taken: Vec<u32> = players.map(|player| player.number).collect();
    taken.sort_unstable();
    let mut number = 1;
    for taken in taken {
        if taken == number {
            number += 1;
        }
    }
    number
}

/// A player for each who sits here. On somebody else's server they are made over there, and
/// arrive.
fn seat_players(wanted: Res<LocalPlayers>, role: Res<Role>, players: Query<(Entity, &PlayerState, Has<LocalPlayer>)>, mut commands: Commands) {
    if *role == Role::Client {
        return;
    }
    let count = if role.has_local_players() { wanted.0.clamp(1, 8) as usize } else { 0 };
    let mut local: Vec<(u32, Entity)> = players.iter().filter(|(.., local)| *local).map(|(entity, player, _)| (player.number, entity)).collect();
    if local.len() == count {
        return;
    }
    local.sort_unstable();
    for (_, entity) in local.iter().skip(count) {
        commands.entity(*entity).despawn();
    }
    let mut all: Vec<PlayerState> = players.iter().map(|(_, player, _)| player.clone()).collect();
    for _ in local.len()..count {
        let number = free_number(all.iter());
        let player = PlayerState { name: format!("Player {number}"), number, ..default() };
        all.push(player.clone());
        // It is not part of the level that is edited.
        commands.spawn((Name::new(player.name.clone()), player, LocalPlayer::default(), EditorOnly));
    }
}

/// Alone at a machine one has everything. With more of them, the gamepads go first to who
/// comes after the first, who has the keyboard and the mouse, and what is left.
fn share_devices(gamepads: Query<Entity, With<Gamepad>>, mut players: Query<(&PlayerState, &mut LocalPlayer)>) {
    let mut local: Vec<_> = players.iter_mut().collect();
    local.sort_by_key(|(player, _)| player.number);
    let count = local.len();
    let mut free: Vec<Entity> = gamepads.iter().collect();
    free.sort_unstable();
    if count <= 1 {
        for (_, player) in &mut local {
            if player.devices != Devices::All {
                player.devices = Devices::All;
            }
        }
        return;
    }
    // Who has a gamepad keeps it.
    free.retain(|gamepad| !local.iter().skip(1).any(|(_, player)| player.devices == Devices::Gamepad(*gamepad)));
    for (index, (_, player)) in local.iter_mut().enumerate() {
        let wanted = match player.devices {
            _ if index == 0 => Devices::KeyboardAndMouse,
            Devices::Gamepad(gamepad) if gamepads.contains(gamepad) => continue,
            _ if free.is_empty() => Devices::Nothing,
            _ => Devices::Gamepad(free.remove(0)),
        };
        if player.devices != wanted {
            player.devices = wanted;
        }
    }
}

/// The gamepads that move the first player: all, or those that nobody else holds.
pub(crate) fn gamepads_of_the_first<'a>(gamepads: &'a Query<(Entity, &Gamepad)>, players: &Query<&LocalPlayer>) -> Vec<&'a Gamepad> {
    gamepads.iter().filter(|(entity, _)| !players.iter().any(|player| player.devices == Devices::Gamepad(*entity))).map(|(_, gamepad)| gamepad).collect()
}

fn name_actions(map: Res<InputMap>, mut actions: ResMut<StepActions>) {
    if !map.is_changed() {
        return;
    }
    let mut names: Vec<&str> = map.actions.iter().filter(|action| !action.local).map(|action| action.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    if !names.iter().eq(actions.names.iter().map(String::as_str).collect::<Vec<_>>().iter()) {
        actions.names = std::sync::Arc::new(names.into_iter().map(str::to_owned).collect());
    }
}

#[allow(clippy::too_many_arguments)]
fn listen(
    map: Res<InputMap>,
    names: Res<StepActions>,
    first: Res<ActionState>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    motion: Option<Res<AccumulatedMouseMotion>>,
    wheel: Option<Res<AccumulatedMouseScroll>>,
    gamepads: Query<&Gamepad>,
    rebinding: Res<Rebinding>,
    time: Res<Time<Real>>,
    mut players: Query<(&PlayerState, &mut LocalPlayer)>,
) {
    let first_number = players.iter().map(|(player, _)| player.number).min();
    for (player, mut local) in &mut players {
        let local = &mut *local;
        if Some(player.number) == first_number {
            local.hear(&map, &names.names, &first);
            continue;
        }
        let with_keys = matches!(local.devices, Devices::All | Devices::KeyboardAndMouse) && !rebinding.is_listening();
        let raw = RawInput {
            keys: keys.as_deref().filter(|_| with_keys),
            mouse: mouse.as_deref().filter(|_| with_keys),
            motion: motion.as_ref().filter(|_| with_keys).map_or(Vec2::ZERO, |motion| motion.delta),
            wheel: wheel.as_ref().filter(|_| with_keys).map_or(Vec2::ZERO, |wheel| wheel.delta),
            gamepads: match local.devices {
                Devices::Gamepad(entity) if !rebinding.is_listening() => gamepads.get(entity).into_iter().collect(),
                _ => Vec::new(),
            },
        };
        let mut actions = std::mem::take(&mut local.actions);
        evaluate(&map, &raw, &local.injected, &mut actions, time.delta_secs());
        local.injected.taps.clear();
        local.hear(&map, &names.names, &actions);
        local.actions = actions;
    }
}

fn step(names: Res<StepActions>, mut players: Query<(&mut LocalPlayer, &mut PlayerInput)>) {
    for (mut local, mut input) in &mut players {
        let next = local.take_step(&names.names);
        input.set_if_neq(next);
    }
}

type Loose = (Or<(With<PlayerPawn>, With<FirstPersonController>, With<ThirdPersonController>)>, Without<ControlledBy>);

/// A player of this machine without a character takes one that nobody moves: the one that
/// the level has. A Player Start gives its own to everybody (`crate::flow`).
fn possess(players: Query<(Entity, &PlayerState, Option<&Controls>), With<LocalPlayer>>, loose: Query<(Entity, Has<MatchScoped>, Has<PlayerPawn>), Loose>, mut commands: Commands) {
    if loose.is_empty() {
        return;
    }
    let mut without: Vec<(u32, Entity)> = players.iter().filter(|(.., controls)| controls.is_none()).map(|(entity, player, _)| (player.number, entity)).collect();
    if without.is_empty() {
        return;
    }
    without.sort_unstable();
    let mut pawns: Vec<_> = loose.iter().collect();
    pawns.sort_by_key(|(entity, made, pawn)| (!made, !pawn, *entity));
    for ((_, player), (pawn, ..)) in without.into_iter().zip(pawns) {
        commands.entity(pawn).try_insert(ControlledBy(player));
    }
}

/// Back in the editor nobody moves anything.
fn release(controlled: Query<Entity, With<ControlledBy>>, mut commands: Commands) {
    for pawn in &controlled {
        commands.entity(pawn).try_remove::<ControlledBy>();
    }
}

/// A character nobody moves any more stands still.
fn stop_when_released(released: On<Remove<ControlledBy>>, mut characters: Query<&mut oxide_physics::CharacterInput>) {
    if let Ok(mut input) = characters.get_mut(released.entity) {
        input.velocity = Vec3::ZERO;
        input.jump_speed = 0.0;
    }
}

/// Who leaves takes along the character that was made for them.
fn take_pawns_away(left: On<Remove<PlayerState>>, players: Query<&Controls>, made: Query<(), With<MatchScoped>>, mut commands: Commands) {
    let Ok(controls) = players.get(left.entity) else { return };
    for pawn in controls.iter() {
        if made.contains(pawn) {
            commands.entity(pawn).try_despawn();
        }
    }
}
