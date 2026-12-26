//! The clock of a match: the number of the fixed step, the same on every machine.
//!
//! The server counts its steps. A client knows from the [`Beat`]s that arrive where the
//! server is, and keeps two times of its own:
//!
//! - [`Step`], **ahead** of the server: the input of a step must be there when the
//!   server gets to that step. The server says how early the input arrives, and the client
//!   runs a little faster or slower until it is early enough and no more;
//! - [`NetClock::shown`], **behind** the server: where other players and objects are drawn,
//!   between two positions that have already arrived.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use bevy_replicon::server::server_tick::ServerTick;
use serde::{Deserialize, Serialize};

use super::session::{Peer, SessionState};
use super::Session;
use crate::{Role, Step};

/// Steps between two states that the server sends: 32 a second at 64 steps.
pub const SEND_EVERY: u32 = 2;

/// How many steps before it is needed the input should reach the server, on a quiet network.
pub const STEPS_LEAD: f32 = 2.0;

/// The most that a client is drawn in the past, in steps: half a second.
const MOST_BEHIND: f32 = 32.0;

/// The clock of the match.
#[derive(Resource, Clone, Copy, Debug)]
pub struct NetClock {
    /// The time that is drawn, in steps of the server: what is not predicted is shown where
    /// it was then.
    pub shown: f64,
    /// The newest step of the server that was heard of.
    pub heard: u32,
    /// How many steps before it is needed the server gets our input. Negative: late.
    pub margin: f32,
    /// How unevenly the states arrive, in steps.
    pub jitter: f32,
    /// Where the server is as far as we know (what arrives now left it then), in steps.
    arrival: f64,
    synced: bool,
    /// Reports in a row that found the clock farther off than [`LEAP`].
    far_off: u32,
    /// A leap of the clock: predictions made before it are worth nothing.
    pub leaps: u32,
}

impl Default for NetClock {
    fn default() -> Self {
        Self { shown: 0.0, heard: 0, margin: 0.0, jitter: 0.0, arrival: 0.0, synced: false, far_off: 0, leaps: 0 }
    }
}

impl NetClock {
    /// The client knows what time it is on the server.
    pub fn is_synced(&self) -> bool {
        self.synced
    }

    /// Another server, another time.
    pub(crate) fn start_over(&mut self) {
        *self = Self { leaps: self.leaps.wrapping_add(1), ..default() };
    }

    /// The leaps, as they are written in what a client sends: the server can tell the steps
    /// before one from those after it, which may have lower numbers.
    pub fn leap(&self) -> u8 {
        self.leaps as u8
    }

    /// How far behind the server's news things are drawn, in steps.
    fn behind(&self) -> f32 {
        (SEND_EVERY as f32 + 1.0 + self.jitter * 3.0).min(MOST_BEHIND)
    }

    fn wanted_margin(&self) -> f32 {
        STEPS_LEAD + (self.jitter * 3.0).min(MOST_BEHIND)
    }
}

/// Sent by the server with every state, to each client its own.
#[derive(Message, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct Beat {
    pub step: u32,
    /// The newest input of this client, in steps after `step`.
    pub margin: Option<i16>,
    /// Since which leap of the client's clock ([`NetClock::leap`]) that input is.
    pub leap: Option<u8>,
}

/// The systems of the clock.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum ClockSystems {
    /// `PreUpdate`: what arrived is known, and what time it is.
    Listen,
    /// `FixedPostUpdate`: the state of this step leaves, if it is its turn.
    Send,
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<NetClock>()
        .add_server_message::<Beat>(Channel::Unreliable)
        .make_message_independent::<Beat>()
        .configure_sets(PreUpdate, ClockSystems::Listen.after(ClientSystems::Receive))
        .add_systems(PreUpdate, listen.in_set(ClockSystems::Listen))
        .add_systems(FixedPostUpdate, send.in_set(ClockSystems::Send).run_if(in_state(ServerState::Running)));
}

/// The state of the world leaves with the number of the step it was taken at.
fn send(step: Res<Step>, mut tick: ResMut<ServerTick>, peers: Query<(Entity, &Peer)>, mut beats: MessageWriter<ToClients<Beat>>) {
    if !step.0.is_multiple_of(SEND_EVERY) {
        return;
    }
    let ahead = step.0.wrapping_sub(tick.get());
    if ahead != 0 {
        tick.increment_by(ahead);
    }
    for (entity, peer) in &peers {
        let margin = peer.newest_input.map(|newest| (newest.wrapping_sub(step.0) as i32).clamp(-999, 999) as i16);
        beats.write(ToClients { targets: SendTargets::Single(ClientId::Client(entity)), message: Beat { step: step.0, margin, leap: peer.leap } });
    }
}

/// More than this from where it should be, and the clock leaps instead of running (steps).
const LEAP: f32 = 16.0;

/// After so many reports in a row that say so (a quarter of a second): the network held its
/// breath is not a reason to leap there, and back.
const SURE: u32 = 8;

fn listen(
    mut beats: MessageReader<Beat>,
    role: Res<Role>,
    session: Res<Session>,
    stats: Res<ClientStats>,
    real: Res<Time<Real>>,
    mut fixed: ResMut<Time<Fixed>>,
    mut clock: ResMut<NetClock>,
    mut step: ResMut<Step>,
) {
    if *role != Role::Client {
        if !beats.is_empty() {
            beats.clear();
        }
        let shown = step.0 as f64;
        if clock.synced || clock.shown != shown {
            clock.bypass_change_detection().shown = shown;
            clock.synced = false;
        }
        return;
    }
    let step_secs = fixed.timestep().as_secs_f64();
    let passed = real.delta_secs_f64() / step_secs;
    clock.arrival += passed;
    clock.shown += passed;

    let mut newest = None;
    for beat in beats.read() {
        if newest.is_none_or(|newest: Beat| beat.step.wrapping_sub(newest.step) as i32 > 0) {
            newest = Some(*beat);
        }
    }
    if let Some(beat) = newest.filter(|beat| !clock.synced || beat.step.wrapping_sub(clock.heard) as i32 > 0) {
        clock.heard = beat.step;
        let error = beat.step as f64 - clock.arrival;
        if !clock.synced || error.abs() > 64.0 {
            clock.arrival = beat.step as f64;
            clock.shown = clock.arrival - clock.behind() as f64;
            // Without a report of the server yet: the input takes as long as the news did.
            let there_and_back = (stats.rtt / step_secs) as f32;
            step.0 = beat.step.wrapping_add((there_and_back + clock.wanted_margin()).ceil() as u32);
            clock.synced = true;
            clock.leaps = clock.leaps.wrapping_add(1);
            clock.margin = clock.wanted_margin();
        } else {
            let part = clock.jitter;
            clock.jitter = part + (error.abs() as f32 - part) * 0.05;
            clock.arrival += error * 0.05;
            // What was sent before the last leap says nothing of where the clock is now: to
            // believe it is to leap again, and again.
            if let Some(margin) = beat.margin.filter(|_| beat.leap == Some(clock.leap())) {
                clock.margin += (margin as f32 - clock.margin) * 0.2;
                let off = clock.wanted_margin() - margin as f32;
                clock.far_off = if off.abs() > LEAP { clock.far_off + 1 } else { 0 };
                if clock.far_off >= SURE && session.state == SessionState::Playing {
                    step.0 = step.0.wrapping_add_signed(off.round() as i32);
                    clock.margin = clock.wanted_margin();
                    clock.leaps = clock.leaps.wrapping_add(1);
                    clock.far_off = 0;
                }
            }
        }
    }
    if !clock.synced {
        return;
    }

    // Early or late, the steps run a little faster or slower: nobody sees 3%.
    let off = clock.wanted_margin() - clock.margin;
    if off.abs() > 0.5 {
        let nudge = real.delta().mul_f32(((off.abs() - 0.5) * 0.01).min(0.03));
        if off > 0.0 {
            fixed.accumulate_overstep(nudge);
        } else {
            let left = fixed.overstep();
            fixed.discard_overstep(nudge.min(left));
        }
        // The report of what changes now comes back later: it is not asked for twice.
        let moved = (nudge.as_secs_f64() / step_secs) as f32;
        clock.margin += if off > 0.0 { moved } else { -moved };
    }
    let wanted = clock.arrival - clock.behind() as f64;
    let error = wanted - clock.shown;
    clock.shown = if error.abs() > 64.0 { wanted } else { clock.shown + error.clamp(-passed * 0.1, passed * 0.1) };
}
