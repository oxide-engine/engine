//! The players of other machines (`docs/multiplayer.md`).
//!
//! - **On the server** everybody who joins gets a [`PlayerState`], and what they press
//!   arrives as an [`InputPacket`] and becomes their [`PlayerInput`] at the step it was
//!   pressed for. From there on the rules do not know who sits where.
//! - **On a client** the player of this machine is the one that the server says
//!   ([`YouAre`]); their input is sent, and everything else is shown as it arrives.
//!
//! What a client sends is only input, and it is checked: there is no message with which it
//! says where its character is.

use bevy::ecs::entity::MapEntities;
use bevy::prelude::*;
use oxide_net::online::replicon::prelude::*;
use oxide_net::online::{MatchLevel, NetClock, NetPlugin, Peer, PeerLeft, PeerReady, PlayersNow, SEND_EVERY, SessionEnded, WhoIAm};
use oxide_net::{Copied, ObjectId, OnlyHere, Predicted, Role, ShareAppExt, Step, StepSystems, StillPlace, has_authority};
use oxide_physics::{CharacterController, CharacterHistory, CharacterNow, CharacterState, RigidBody};
use oxide_remote::EditorOnly;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

use crate::flow::{GameState, MatchState};
use crate::mechanisms::DoorLeaf;
use crate::character::{FirstPersonController, ThirdPersonController};
use crate::player::{ControlledBy, Controls, LocalPlayer, PlayerInput, PlayerState, PlayerSystems, StepAction, StepActions, free_number};

/// On the server, on the [`PlayerState`] of somebody who plays at another machine.
#[derive(Component, Clone, Debug)]
pub struct RemotePlayer {
    /// Their connection.
    pub peer: Entity,
}

/// Who a player is, for what is kept of them after they leave. Only the server knows: with
/// it one could pass for somebody else.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerIdentity(pub u64);

/// The input of the last steps of a client. Every packet repeats those before: one that is
/// lost on the way takes nothing away.
#[derive(Message, Serialize, Deserialize, Clone, Debug)]
pub struct InputPacket {
    /// The step of the last one.
    step: u32,
    /// [`NetClock::leap`]: after one the steps may have lower numbers.
    leap: u8,
    /// From the newest back, each with how many steps in a row were like it.
    inputs: Vec<(u8, WireInput)>,
}

/// How many steps a packet goes back: a quarter of a second.
const REPEATED: usize = 16;

/// More than this is not input: whoever sends it wants something else.
const MOST_ACTIONS: usize = 64;

/// Input this far ahead of the server is of a clock that is wrong (steps).
const TOO_EARLY: i32 = 64;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct WireInput {
    yaw: u16,
    pitch: i16,
    steer: Option<[i16; 2]>,
    /// Which actions are not at rest, by number, and how.
    actions: Vec<(u8, u8, [i16; 2])>,
}

impl WireInput {
    fn new(input: &PlayerInput) -> Self {
        let actions = input
            .actions
            .iter()
            .enumerate()
            .filter(|(_, action)| **action != StepAction::default())
            .map(|(index, action)| (index as u8, action.pressed as u8 | (action.just_pressed as u8) << 1 | (action.just_released as u8) << 2, action.value))
            .collect();
        Self { yaw: input.yaw, pitch: input.pitch, steer: input.steer, actions }
    }

    fn read(&self, names: &StepActions) -> PlayerInput {
        let mut actions = Vec::new();
        for (index, flags, value) in self.actions.iter().take(MOST_ACTIONS) {
            let index = *index as usize;
            if index >= names.names.len() {
                continue;
            }
            if actions.len() <= index {
                actions.resize(index + 1, StepAction::default());
            }
            actions[index] = StepAction { value: *value, pressed: flags & 1 != 0, just_pressed: flags & 2 != 0, just_released: flags & 4 != 0 };
        }
        PlayerInput::made_of(actions, self.yaw, self.pitch, self.steer, names)
    }
}

/// On the server: what arrived from a player for the steps to come.
#[derive(Component, Default, Debug)]
pub struct InputQueue {
    /// By step, the nearest first.
    waiting: VecDeque<(u32, PlayerInput)>,
    /// Presses that came too late for their step: they count in the next one.
    late: Option<PlayerInput>,
    /// Steps in a row for which nothing arrived.
    pub missing: u32,
}

impl InputQueue {
    fn hear(&mut self, now: Step, step: u32, input: PlayerInput) {
        let ahead = Step(step).since(now.0);
        if ahead > TOO_EARLY {
            return;
        }
        if ahead <= 0 {
            // Its step is over. The way back cannot be walked, but no press is lost.
            if ahead > -(REPEATED as i32) && self.missing > 0 && input.actions.iter().any(|action| action.just_pressed) {
                self.late = Some(input);
            }
            return;
        }
        match self.waiting.binary_search_by(|(other, _)| (other.wrapping_sub(step) as i32).cmp(&0)) {
            Ok(_) => {}
            Err(place) => self.waiting.insert(place, (step, input)),
        }
    }

    /// The input of `step`; without one, what was held stays held for a while.
    fn take(&mut self, step: Step, last: &PlayerInput) -> PlayerInput {
        while self.waiting.front().is_some_and(|(waiting, _)| step.since(*waiting) > 0) {
            self.waiting.pop_front();
        }
        let mut input = match self.waiting.front() {
            Some((waiting, _)) if *waiting == step.0 => {
                self.missing = 0;
                self.waiting.pop_front().map(|(_, input)| input).unwrap_or_default()
            }
            _ => {
                self.missing += 1;
                if self.missing > HELD_STEPS { last.at_rest() } else { last.held() }
            }
        };
        if let Some(late) = self.late.take() {
            input.also_press(&late);
        }
        input
    }
}

/// A player of whom nothing is heard stops after half a second, instead of walking on for ever.
const HELD_STEPS: u32 = 32;

/// To a client: which of the players it is.
#[derive(Event, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct YouAre {
    pub number: u32,
}

/// On a client: the number the server gave to who plays here.
#[derive(Resource, Default)]
struct Me(Option<u32>);

/// What the others need to know of a character to draw it as it moves, besides where it is.
/// It is also what the machine that moves it compares its own prediction with.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct CharacterNews {
    /// Centimetres a second.
    velocity: [i16; 3],
    grounded: bool,
}

impl CharacterNews {
    fn new(state: &CharacterState) -> Self {
        let velocity = (state.velocity * 100.0).round().clamp(Vec3::splat(i16::MIN as f32), Vec3::splat(i16::MAX as f32));
        Self { velocity: velocity.to_array().map(|value| value as i16), grounded: state.grounded }
    }

    pub fn velocity(&self) -> Vec3 {
        Vec3::from_array(self.velocity.map(|value| value as f32 / 100.0))
    }

    pub fn grounded(&self) -> bool {
        self.grounded
    }
}

/// To a client, with every state: where its own character was after a step, exactly. It
/// arrives also when nothing changes: a prediction can be wrong about one that stands still.
#[derive(Message, Serialize, Deserialize, Clone, Copy, Debug, MapEntities)]
struct PawnNews {
    #[entities]
    pawn: Entity,
    step: u32,
    translation: Vec3,
    rotation: Quat,
    velocity: Vec3,
    grounded: bool,
}

pub(crate) fn plugin(app: &mut App) {
    if !app.is_plugin_added::<NetPlugin>() {
        app.add_plugins(NetPlugin);
    }
    app.init_resource::<Me>()
        .add_client_message::<InputPacket>(Channel::Unreliable)
        .add_server_event::<YouAre>(Channel::Ordered)
        .make_event_independent::<YouAre>()
        .add_mapped_server_message::<PawnNews>(Channel::Unreliable)
        .share_too::<CharacterNews>()
        // What a client needs to move its character as the server does.
        .share_too::<CharacterController>()
        .share_too::<FirstPersonController>()
        .share_too::<ThirdPersonController>()
        // Everything that physics or the game moves around is seen by the others.
        .add_systems(FixedPostUpdate, share_bodies.before(oxide_net::online::PlaceSystems::Take).run_if(in_state(ServerState::Running)))
        .add_observer(somebody_is_ready)
        .add_observer(somebody_left)
        .add_observer(that_is_me)
        .add_observer(back_alone)
        .add_observer(another_level)
        .add_systems(Update, my_name.run_if(resource_changed::<WhoIAm>.or_else(any_match_filter::<Added<LocalPlayer>>)).run_if(has_authority))
        .add_systems(Update, count_players.run_if(has_authority))
        .add_systems(PreUpdate, hear_input.after(ServerSystems::Receive).run_if(in_state(ServerState::Running)))
        .add_systems(PreUpdate, (hear_of_my_pawn, take_my_place, whose_is_what, show_characters).chain().after(oxide_net::online::PlaceSystems::Show).run_if(is_client))
        .add_systems(FixedFirst, input_of_the_others.in_set(PlayerSystems::Step).after(StepSystems).run_if(in_state(ServerState::Running)))
        .add_systems(FixedLast, send_input.run_if(is_client))
        .add_systems(FixedPostUpdate, (tell_characters, tell_owners).before(oxide_net::online::ClockSystems::Send).run_if(in_state(ServerState::Running)))
        .add_systems(Update, tell_ping.run_if(in_state(ServerState::Running)).run_if(bevy::time::common_conditions::on_timer(std::time::Duration::from_secs(1))));
}

fn is_client(role: Res<Role>) -> bool {
    *role == Role::Client
}

/// For the list of servers.
fn count_players(players: Query<(), With<PlayerState>>, mut now: ResMut<PlayersNow>) {
    now.set_if_neq(PlayersNow(players.iter().count() as u32));
}

type NotShared = (Without<Replicated>, Without<OnlyHere>, Without<StillPlace>, Without<DoorLeaf>);

fn share_bodies(bodies: Query<(Entity, &RigidBody), NotShared>, mut commands: Commands) {
    for (entity, _) in bodies.iter().filter(|(_, body)| **body != RigidBody::Static) {
        commands.entity(entity).try_insert(Replicated);
    }
}

// ---- on the server

fn somebody_is_ready(
    ready: On<PeerReady>,
    peers: Query<&Peer>,
    players: Query<(Entity, &PlayerState, Option<&RemotePlayer>)>,
    (identities, here, who): (Query<&PlayerIdentity>, Query<(), With<LocalPlayer>>, Res<WhoIAm>),
    mut commands: Commands,
) {
    let Ok(peer) = peers.get(ready.peer) else { return };
    let known = players.iter().find(|(_, _, remote)| remote.is_some_and(|remote| remote.peer == ready.peer));
    let number = match known {
        Some((_, player, _)) => player.number,
        None => {
            let number = free_number(players.iter().map(|(_, player, _)| player));
            // The game opened twice by the same person, or somebody who says to be another:
            // the things of who is already here are not touched.
            let taken = identities.iter().any(|other| other.0 == peer.identity) || (!here.is_empty() && who.identity == peer.identity);
            let identity = if taken { ObjectId(peer.identity).part(&format!("again {number}")).0 } else { peer.identity };
            commands.spawn((
                Name::new(format!("Player {number}")),
                PlayerState { name: if peer.name.is_empty() { format!("Player {number}") } else { peer.name.clone() }, number, ..default() },
                PlayerIdentity(identity),
                RemotePlayer { peer: ready.peer },
                InputQueue::default(),
                EditorOnly,
            ));
            number
        }
    };
    commands.server_trigger(ToClients { targets: SendTargets::Single(ClientId::Client(ready.peer)), message: YouAre { number } });
}

fn somebody_left(left: On<PeerLeft>, players: Query<(Entity, &RemotePlayer)>, mut commands: Commands) {
    for (player, _) in players.iter().filter(|(_, remote)| remote.peer == left.peer) {
        commands.queue(move |world: &mut World| {
            // What they had is theirs when they come back.
            crate::save::remember(world, player);
            world.despawn(player);
        });
    }
}

/// Who sits at the server has their name too.
fn my_name(who: Res<WhoIAm>, mut here: Query<&mut PlayerState, With<LocalPlayer>>) {
    if who.name.is_empty() {
        return;
    }
    if let Some(mut first) = here.iter_mut().min_by_key(|player| player.number)
        && first.name != who.name
    {
        first.name = who.name.clone();
    }
}

fn hear_input(
    now: Res<Step>,
    names: Res<StepActions>,
    mut packets: MessageReader<FromClient<InputPacket>>,
    mut players: Query<(&RemotePlayer, &mut InputQueue)>,
    mut peers: Query<&mut Peer>,
) {
    for packet in packets.read() {
        let Some(from) = packet.client_id.entity() else { continue };
        let Some((_, mut queue)) = players.iter_mut().find(|(remote, _)| remote.peer == from) else { continue };
        let Ok(mut peer) = peers.get_mut(from) else { continue };
        // The clock of that machine leapt: what waits was meant for other steps. One from
        // before the leap that comes now is late.
        let leap = packet.message.leap;
        match peer.leap.map(|known| leap.wrapping_sub(known) as i8) {
            Some(0) => {}
            Some(..0) => continue,
            Some(1..) | None => {
                (peer.leap, peer.newest_input) = (Some(leap), None);
                queue.waiting.clear();
            }
        }
        let mut step = packet.message.step;
        let mut left = REPEATED;
        for (times, input) in packet.message.inputs.iter().take(REPEATED) {
            let input = input.read(&names);
            for _ in 0..(*times as usize).min(left) {
                queue.hear(*now, step, input.clone());
                step = step.wrapping_sub(1);
            }
            left = left.saturating_sub(*times as usize);
        }
        if peer.newest_input.is_none_or(|newest| packet.message.step.wrapping_sub(newest) as i32 > 0) {
            peer.newest_input = Some(packet.message.step);
        }
    }
}

fn input_of_the_others(step: Res<Step>, mut players: Query<(&mut InputQueue, &mut PlayerInput)>) {
    for (mut queue, mut input) in &mut players {
        let next = queue.take(*step, &input);
        input.set_if_neq(next);
    }
}

fn tell_characters(step: Res<Step>, mut characters: Query<(Entity, &CharacterState, Option<&mut CharacterNews>), With<Replicated>>, mut commands: Commands) {
    if !step.0.is_multiple_of(SEND_EVERY) {
        return;
    }
    for (entity, state, news) in &mut characters {
        let now = CharacterNews::new(state);
        match news {
            Some(mut news) => {
                news.set_if_neq(now);
            }
            None => {
                commands.entity(entity).try_insert(now);
            }
        }
    }
}

fn tell_owners(
    step: Res<Step>,
    players: Query<(&RemotePlayer, &Controls)>,
    characters: Query<(&Transform, &CharacterState), With<CharacterController>>,
    mut news: MessageWriter<ToClients<PawnNews>>,
) {
    if !step.0.is_multiple_of(SEND_EVERY) {
        return;
    }
    for (remote, controls) in &players {
        let Some((pawn, (at, state))) = controls.pawn().and_then(|pawn| Some((pawn, characters.get(pawn).ok()?))) else { continue };
        let message = PawnNews { pawn, step: step.0, translation: at.translation, rotation: at.rotation, velocity: state.velocity, grounded: state.grounded };
        news.write(ToClients { targets: SendTargets::Single(ClientId::Client(remote.peer)), message });
    }
}

fn tell_ping(connections: Query<&ConnectedClientStats>, mut players: Query<(&RemotePlayer, &mut PlayerState)>) {
    for (remote, mut player) in &mut players {
        let Ok(stats) = connections.get(remote.peer) else { continue };
        let ping = (stats.rtt * 1000.0).round() as f32;
        if player.ping_ms != ping {
            player.ping_ms = ping;
        }
    }
}

// ---- on a client

fn that_is_me(you: On<YouAre>, role: Res<Role>, mut me: ResMut<Me>) {
    if *role == Role::Client {
        me.0 = Some(you.number);
    }
}

/// The players that were here before joining go; the one that the server made for us is ours.
fn take_my_place(
    me: Res<Me>,
    who: Res<WhoIAm>,
    here: Query<(Entity, &PlayerState, Has<Remote>, Has<LocalPlayer>)>,
    mut commands: Commands,
) {
    for (entity, player, arrived, local) in &here {
        if !arrived {
            commands.entity(entity).try_despawn();
        } else if !local && me.0 == Some(player.number) {
            debug!("match: {} is player {}", who.name, player.number);
            commands.entity(entity).try_insert((LocalPlayer::default(), EditorOnly));
        } else if local && me.0 != Some(player.number) {
            commands.entity(entity).try_remove::<LocalPlayer>();
        }
    }
}

fn hear_of_my_pawn(clock: Res<NetClock>, mut leaps: Local<u32>, mut news: MessageReader<PawnNews>, mut histories: Query<&mut CharacterHistory>) {
    if std::mem::replace(&mut *leaps, clock.leaps) != clock.leaps {
        for mut history in &mut histories {
            history.forget();
        }
    }
    for news in news.read() {
        if let Ok(mut history) = histories.get_mut(news.pawn) {
            history.hear(news.step, CharacterNow { translation: news.translation, rotation: news.rotation, velocity: news.velocity, grounded: news.grounded });
        }
    }
}

/// The character of who plays here answers at once; the rest is shown as it arrives. Only
/// a character can be predicted: something else that a player moves answers after the way
/// to the server and back.
fn whose_is_what(
    mine: Query<Entity, With<LocalPlayer>>,
    copies: Query<(Entity, &ControlledBy), (With<Copied>, With<CharacterController>)>,
    predicted: Query<(Entity, Option<&ControlledBy>), With<Predicted>>,
    mut commands: Commands,
) {
    for (pawn, _) in copies.iter().filter(|(_, by)| mine.contains(by.0)) {
        commands.entity(pawn).try_remove::<Copied>().try_insert((Predicted, CharacterHistory::default()));
    }
    for (pawn, _) in predicted.iter().filter(|(_, by)| by.is_none_or(|by| !mine.contains(by.0))) {
        commands.entity(pawn).try_remove::<(Predicted, CharacterHistory)>().try_insert(Copied);
    }
}

fn show_characters(mut characters: Query<(&CharacterNews, &mut CharacterState), (With<Copied>, Changed<CharacterNews>)>) {
    for (news, mut state) in &mut characters {
        state.velocity = news.velocity();
        state.grounded = news.grounded;
    }
}

fn send_input(
    step: Res<Step>,
    clock: Res<NetClock>,
    mine: Query<&PlayerInput, With<LocalPlayer>>,
    mut sent: Local<VecDeque<(u32, WireInput)>>,
    mut packets: MessageWriter<InputPacket>,
) {
    let Some(input) = mine.iter().next().filter(|_| clock.is_synced()) else {
        sent.clear();
        return;
    };
    // The clock leapt: what was meant for other steps is worth nothing.
    if sent.front().is_some_and(|(last, _)| step.since(*last) != 1) {
        sent.clear();
    }
    sent.push_front((step.0, WireInput::new(input)));
    sent.truncate(REPEATED);
    if !step.0.is_multiple_of(SEND_EVERY) {
        return;
    }
    let mut inputs: Vec<(u8, WireInput)> = Vec::new();
    for (_, input) in sent.iter() {
        match inputs.last_mut() {
            Some((times, last)) if last == input => *times += 1,
            _ => inputs.push((1, input.clone())),
        }
    }
    packets.write(InputPacket { step: step.0, leap: clock.leap(), inputs });
}

/// Another level: what was in the old one is not there any more.
fn another_level(_: On<MatchLevel>, role: Res<Role>, arrived: Query<Entity, (With<Remote>, Without<bevy::ecs::resource::IsResource>)>, mut commands: Commands) {
    if *role != Role::Client {
        return;
    }
    for entity in &arrived {
        commands.entity(entity).try_despawn();
    }
}

/// The match is over for us: what came from the server goes with it.
fn back_alone(
    _: On<SessionEnded>,
    mut me: ResMut<Me>,
    arrived: Query<(Entity, Option<&ObjectId>), (With<Remote>, Without<bevy::ecs::resource::IsResource>)>,
    mut matches: ResMut<MatchState>,
    mut next: ResMut<NextState<GameState>>,
    mut commands: Commands,
) {
    if me.0.take().is_none() {
        // It was ours: the others are gone, and we play on.
        return;
    }
    for (entity, id) in &arrived {
        // An object of the level stays, and is moved here again.
        if id.is_some_and(|id| !id.is_made()) {
            commands.entity(entity).try_remove::<(Copied, Predicted, CharacterHistory)>();
        } else {
            commands.entity(entity).try_despawn();
        }
    }
    *matches = MatchState { match_index: matches.match_index, ..default() };
    next.set(GameState::MainMenu);
}

#[cfg(test)]
mod tests;
