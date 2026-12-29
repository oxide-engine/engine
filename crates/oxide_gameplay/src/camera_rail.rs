//! Camera Rail: a camera that travels along a spline (`docs/camera-rail.md`).
//!
//! A [`CameraRail`] on a camera reads a `Spline` (the one it hangs from, or
//! one by name) as a track measured in metres. Where the camera is and where
//! it looks depend only on [`CameraRail::distance`]: [`rail_pose`] is a pure
//! function, so any moment of the run can be asked for directly, forwards,
//! backwards or out of order.
//!
//! What moves `distance` is somebody else's business. The built-in playback
//! ([`RailRun`]: a duration or a speed, easing at the ends, loop or back and
//! forth) is one driver; it steps aside as soon as anything else writes the
//! field: game code, Tarsia, a sequencer.
//!
//! During play a rail takes the view of the game and gives it back when it
//! ends, with the transitions of [`crate::view`]. In the editor, outside Play,
//! the camera sits at `distance` and the playback can be previewed.

use std::sync::Arc;

use bevy::prelude::*;
use oxide_axes::{angles_of, look, look_angles};
use oxide_remote::editor::StandbyCamera;
use oxide_spline::{MeasuredSpline, Spline};

use crate::camera_tour::CameraTour;
use crate::character::{PlayerControls, game_running};
use crate::flow::GameState;
use crate::view::{GameView, GameViewSystems, ViewBlend, ViewCommand, local_place};

/// Where the camera of a rail looks.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum RailLook {
    /// Ahead on the rail.
    #[default]
    AlongPath,
    /// At an entity.
    Target,
    /// At a second spline, as far along it as the camera is along the rail.
    AimSpline,
}

/// What sets the pace.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum RailTiming {
    /// The whole rail in `seconds`.
    #[default]
    Duration,
    /// `speed` metres per second.
    Speed,
}

/// What happens at the end of the rail.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum RailEnd {
    #[default]
    Stop,
    /// From the start again; on a closed spline, round and round without a seam.
    Loop,
    /// Back the way it came, and so on.
    PingPong,
}

/// From a point of the rail on, the camera looks somewhere else: at the cliff it
/// passes by, or back at the whole valley while it climbs at the end.
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default)]
pub struct RailTurn {
    /// Where the turn begins, in metres from the start of the rail.
    pub from: f32,
    /// How many metres of rail it takes.
    pub over: f32,
    /// The name of the entity to look at; empty: back to where the rail looks.
    pub target: String,
}

impl Default for RailTurn {
    fn default() -> Self {
        Self { from: 0.0, over: 20.0, target: String::new() }
    }
}

/// From a point of the rail on, the camera goes faster or slower: calm by the
/// waterfall, quick up to the sky.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Default)]
pub struct RailPace {
    /// Where the change begins, in metres from the start of the rail.
    pub from: f32,
    /// How many metres of rail it takes.
    pub over: f32,
    /// How fast it goes from there, as a multiple of the pace of the rail (1: as fast).
    pub speed: f32,
}

impl Default for RailPace {
    fn default() -> Self {
        Self { from: 0.0, over: 20.0, speed: 1.0 }
    }
}

/// A camera on a rail. See the module and `docs/camera-rail.md`.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Camera3d, RailPlayer, StandbyCamera)]
pub struct CameraRail {
    /// The name of the entity with the spline; empty: the one the camera hangs from.
    pub spline: String,
    /// Where the camera is on the rail, in metres from its start.
    pub distance: f32,
    pub look: RailLook,
    /// Along Path: how far ahead on the rail it looks, in m.
    pub look_ahead: f32,
    /// Target: the name of the entity to look at.
    pub look_target: String,
    /// Target: from the origin of the entity, in world axes, in m.
    pub look_offset: Vec3,
    /// Aim Spline: the name of the entity with the second spline.
    pub aim_spline: String,
    /// Where it looks from some point on, one after the other.
    pub turns: Vec<RailTurn>,
    /// Tilts the picture, on top of the roll of the points of the spline
    /// (positive: the camera leans to its right).
    pub roll_degrees: f32,
    pub timing: RailTiming,
    /// Duration: how long the whole rail takes.
    pub seconds: f32,
    /// Speed: in m/s, once it is up to it.
    pub speed: f32,
    /// Where it goes faster or slower, one after the other. With a duration the
    /// whole rail takes as long as before.
    pub paces: Vec<RailPace>,
    /// How long it takes to get up to speed at the start (not in a loop).
    pub ease_in_seconds: f32,
    /// How long it takes to stop at the end (not in a loop).
    pub ease_out_seconds: f32,
    pub at_end: RailEnd,
    /// Runs by itself when the match starts (with a main menu: after it).
    pub play_on_start: bool,
    /// The game looks through this camera while the rail runs.
    pub take_view: bool,
    /// At the end the view goes back to the player's camera.
    pub return_view: bool,
    /// While the game is seen through this camera the player's controls are off.
    pub lock_player: bool,
    /// Meanwhile the mouse is free and visible, for the buttons of a UI.
    pub show_mouse: bool,
    /// How the view gets to this camera.
    pub blend_in: ViewBlend,
    /// How the view goes back.
    pub blend_out: ViewBlend,
}

impl Default for CameraRail {
    fn default() -> Self {
        Self {
            spline: String::new(),
            distance: 0.0,
            look: RailLook::AlongPath,
            look_ahead: 4.0,
            look_target: String::new(),
            look_offset: Vec3::ZERO,
            aim_spline: String::new(),
            turns: Vec::new(),
            roll_degrees: 0.0,
            timing: RailTiming::Duration,
            seconds: 10.0,
            speed: 4.0,
            paces: Vec::new(),
            ease_in_seconds: 1.0,
            ease_out_seconds: 1.0,
            at_end: RailEnd::Stop,
            play_on_start: true,
            take_view: true,
            return_view: true,
            lock_player: true,
            show_mouse: false,
            blend_in: default(),
            blend_out: default(),
        }
    }
}

/// The working state of a [`CameraRail`]. Added by itself; not saved.
#[derive(Component, Default, Debug)]
pub struct RailPlayer {
    playing: bool,
    /// Seconds since the start of the run.
    time: f32,
    /// Where the playback has the camera; `None`: at the `distance` of the component.
    place: Option<f32>,
    /// The `distance` of the component when last seen: a change is somebody driving it.
    seen: Option<f32>,
    /// `play_on_start` was looked at.
    started: bool,
    /// Running in the editor, outside Play.
    preview: bool,
    track: Option<MeasuredSpline>,
    aim: Option<MeasuredSpline>,
    track_entity: Option<Entity>,
    aim_entity: Option<Entity>,
}

impl RailPlayer {
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Seconds since the start of the run.
    pub fn time(&self) -> f32 {
        self.time
    }

    /// The length of the rail in metres; `None` without a spline.
    pub fn length(&self) -> Option<f32> {
        self.track.as_ref().map(MeasuredSpline::length)
    }

    /// Where the camera is on the rail now, in metres from its start.
    pub fn distance(&self, rail: &CameraRail) -> f32 {
        self.place.unwrap_or(rail.distance)
    }

    /// The rail in the world.
    pub fn track(&self) -> Option<&MeasuredSpline> {
        self.track.as_ref()
    }

    /// The spline to look at in the world.
    pub fn aim(&self) -> Option<&MeasuredSpline> {
        self.aim.as_ref()
    }

    /// The entity with the spline of the rail.
    pub fn track_entity(&self) -> Option<Entity> {
        self.track_entity.filter(|_| self.track.is_some())
    }

    /// The entity with the spline to look at.
    pub fn aim_entity(&self) -> Option<Entity> {
        self.aim_entity.filter(|_| self.aim.is_some())
    }

    /// The timing of the rail as it is now.
    pub fn run(&self, rail: &CameraRail) -> RailRun {
        RailRun::new(rail, self.length().unwrap_or(0.0))
    }
}

/// What to ask of a rail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RailAction {
    /// Runs from where it is, or from the start when it was at the end.
    Play,
    Pause,
    /// Stops and gives up its place on the rail: the camera goes back to `distance`.
    Stop,
    /// Goes to a moment of the run, in seconds, playing or not.
    Seek(f32),
}

/// A request to a [`CameraRail`], or to all of them (`rail: None`).
#[derive(Message, Clone, Debug, PartialEq)]
pub struct CameraRailCommand {
    pub rail: Option<Entity>,
    /// Or the name of the entity, when there is no `rail`.
    pub name: Option<String>,
    pub action: RailAction,
}

impl CameraRailCommand {
    pub fn new(rail: Entity, action: RailAction) -> Self {
        Self { rail: Some(rail), name: None, action }
    }

    pub fn play(rail: Entity) -> Self {
        Self::new(rail, RailAction::Play)
    }

    pub fn named(name: impl Into<String>, action: RailAction) -> Self {
        Self { rail: None, name: Some(name.into()), action }
    }

    fn is_for(&self, entity: Entity, name: Option<&Name>) -> bool {
        match (&self.rail, &self.name) {
            (Some(rail), _) => *rail == entity,
            (None, Some(wanted)) => name.is_some_and(|name| name.as_str() == wanted),
            (None, None) => true,
        }
    }
}

// ---- pure math (tested on its own) ---------------------------------------------

/// How far a change that begins at `from` and takes `over` metres is, 0 to 1.
fn change(from: f32, over: f32, distance: f32) -> f32 {
    let done = distance - from;
    let part = if done <= 0.0 { 0.0 } else if over > done { done / over } else { 1.0 };
    part * part * (3.0 - 2.0 * part)
}

/// The rail as long as it feels: a metre that is crossed twice as fast counts
/// for half. Equal times are equal distances on it.
#[derive(Clone, Debug, PartialEq)]
struct Paced {
    /// The felt distance at regular steps along the rail, from 0.
    felt: Arc<[f32]>,
    /// Metres of rail between two of them.
    step: f32,
}

impl Paced {
    const STEPS: usize = 1024;
    /// No pace is slower than this: the camera would never get to the end.
    const SLOWEST: f32 = 0.05;

    fn new(paces: &[RailPace], length: f32) -> Option<Self> {
        if paces.is_empty() || length <= 0.0 {
            return None;
        }
        let step = length / Self::STEPS as f32;
        let mut sum = 0.0;
        let mut felt = vec![0.0];
        felt.extend((0..Self::STEPS).map(|i| {
            let at = (i as f32 + 0.5) * step;
            let pace = paces.iter().filter(|pace| pace.speed.is_finite()).fold(1.0, |own, pace| {
                own + (pace.speed.max(Self::SLOWEST) - own) * change(pace.from, pace.over, at)
            });
            sum += step / pace;
            sum
        }));
        Some(Self { felt: felt.into(), step })
    }

    fn length(&self) -> f32 {
        self.felt.last().copied().unwrap_or(0.0)
    }

    /// The metres of rail at a felt distance.
    fn on_the_rail(&self, felt: f32) -> f32 {
        let next = self.felt.partition_point(|at| *at <= felt).clamp(1, self.felt.len() - 1);
        let (low, high) = (self.felt[next - 1], self.felt[next]);
        let part = if high > low { ((felt - low) / (high - low)).clamp(0.0, 1.0) } else { 0.0 };
        (next as f32 - 1.0 + part) * self.step
    }
}

/// One run along a rail: the distance as a function of time. Constant speed,
/// or that of its [`RailPace`]s, with a smooth start and stop.
#[derive(Clone, Debug, PartialEq)]
pub struct RailRun {
    /// In metres.
    pub length: f32,
    /// From one end to the other.
    pub seconds: f32,
    /// Between the two easings, in m/s, where no pace changes it.
    pub speed: f32,
    pub ease_in: f32,
    pub ease_out: f32,
    end: RailEnd,
    paced: Option<Paced>,
}

impl RailRun {
    pub fn new(rail: &CameraRail, length: f32) -> Self {
        let clean = |value: f32| if value.is_finite() { value.max(0.0) } else { 0.0 };
        let whole = clean(length);
        let paced = Paced::new(&rail.paces, whole);
        // From here on in felt metres.
        let length = paced.as_ref().map_or(whole, Paced::length);
        // A loop never stops, so it has nothing to ease.
        let easing = rail.at_end != RailEnd::Loop;
        let (mut ease_in, mut ease_out) = if easing { (clean(rail.ease_in_seconds), clean(rail.ease_out_seconds)) } else { (0.0, 0.0) };
        // While it eases it covers half of what it would at full speed.
        let (seconds, speed) = match rail.timing {
            RailTiming::Duration => {
                let seconds = clean(rail.seconds);
                if ease_in + ease_out > seconds {
                    let fit = seconds / (ease_in + ease_out);
                    (ease_in, ease_out) = (ease_in * fit, ease_out * fit);
                }
                let full = seconds - (ease_in + ease_out) * 0.5;
                (seconds, if full > 0.0 { length / full } else { 0.0 })
            }
            RailTiming::Speed => {
                let speed = clean(rail.speed);
                if speed <= 0.0 {
                    return Self { length: whole, seconds: 0.0, speed: 0.0, ease_in: 0.0, ease_out: 0.0, end: rail.at_end, paced };
                }
                let easing = (ease_in + ease_out) * 0.5 * speed;
                if easing > length {
                    let fit = length / easing;
                    (ease_in, ease_out) = (ease_in * fit, ease_out * fit);
                }
                (length / speed + (ease_in + ease_out) * 0.5, speed)
            }
        };
        Self { length: whole, seconds, speed, ease_in, ease_out, end: rail.at_end, paced }
    }

    /// The distance `time` seconds into one run, end to end.
    pub fn one_way(&self, time: f32) -> f32 {
        if time <= 0.0 || self.seconds <= 0.0 {
            return 0.0;
        }
        if time >= self.seconds {
            return self.length;
        }
        // The speed rises along a smoothstep: this is its area up to `u`.
        let eased = |u: f32| u * u * u - 0.5 * u * u * u * u;
        let left = self.seconds - time;
        let length = self.paced.as_ref().map_or(self.length, Paced::length);
        let distance = if time < self.ease_in {
            self.speed * self.ease_in * eased(time / self.ease_in)
        } else if left < self.ease_out {
            length - self.speed * self.ease_out * eased(left / self.ease_out)
        } else {
            self.speed * (time - self.ease_in * 0.5)
        };
        let distance = distance.clamp(0.0, length);
        self.paced.as_ref().map_or(distance, |paced| paced.on_the_rail(distance)).clamp(0.0, self.length)
    }

    /// The distance at a moment of the playback, over loops and returns.
    pub fn distance_at(&self, time: f32) -> f32 {
        if self.seconds <= 0.0 {
            return 0.0;
        }
        match self.end {
            RailEnd::Stop => self.one_way(time),
            RailEnd::Loop => self.one_way(time.rem_euclid(self.seconds)),
            RailEnd::PingPong => {
                let time = time.rem_euclid(self.seconds * 2.0);
                self.one_way(if time > self.seconds { self.seconds * 2.0 - time } else { time })
            }
        }
    }

    /// Whether the playback is over at this moment.
    pub fn is_over(&self, time: f32) -> bool {
        self.seconds <= 0.0 || (self.end == RailEnd::Stop && time >= self.seconds)
    }

    /// The first moment of a run at a distance (to put the playback where the
    /// slider is).
    pub fn time_at(&self, distance: f32) -> f32 {
        let (mut low, mut high) = (0.0, self.seconds);
        for _ in 0..32 {
            let middle = (low + high) * 0.5;
            if self.one_way(middle) < distance { low = middle } else { high = middle }
        }
        high
    }
}

/// The short way round, from -180 to 180 degrees.
fn around(angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (angle + PI).rem_euclid(TAU) - PI
}

/// Part of the way from one look to another, by the angles of a camera: the
/// horizon stays level. It goes round on the side of `side` (an angle): what was
/// the short way when the turn began can become the long one while the camera
/// travels, and the picture would jump to the other side.
fn turned(from: Quat, to: Quat, side: f32, part: f32) -> Quat {
    let ((yaw, pitch), (to_yaw, to_pitch)) = (angles_of(from), angles_of(to));
    let yaw_change = side + around(to_yaw - yaw - side);
    look_angles(yaw + yaw_change * part, pitch + (to_pitch - pitch) * part)
}

/// Where the camera of a rail is and how it is turned at a distance from the
/// start: nothing else counts, no matter how it got there. `target` is the
/// place to look at with [`RailLook::Target`]; without it (or without `aim`)
/// the camera looks along the path. `turns` are the places of the targets of
/// [`CameraRail::turns`], in their order.
pub fn rail_pose(
    rail: &CameraRail,
    track: &MeasuredSpline,
    aim: Option<&MeasuredSpline>,
    target: Option<Vec3>,
    turns: &[Option<Vec3>],
    distance: f32,
) -> (Vec3, Quat) {
    let distance = track.wrap(distance);
    let place = track.position(distance);
    // Where the rail itself looks from a point of it.
    let own = |distance: f32| {
        let place = track.position(distance);
        let towards = match rail.look {
            RailLook::AlongPath => None,
            RailLook::Target => target.map(|target| target + rail.look_offset - place),
            RailLook::AimSpline => aim.map(|aim| {
                let part = if track.length() > 0.0 { distance / track.length() } else { 0.0 };
                aim.position(aim.length() * part) - place
            }),
        };
        let ahead = || {
            let ahead = if rail.look_ahead.is_finite() { rail.look_ahead.max(0.0) } else { 0.0 };
            let seen = track.position(distance + ahead) - place;
            // On a small loop the place ahead can be this very one.
            if seen.length_squared() > 1e-6 { seen } else { track.direction(distance) }
        };
        look(towards.filter(|towards| towards.length_squared() > 1e-8).unwrap_or_else(ahead))
    };
    // From there to a target; without one, as the rail looks.
    let seen = |target: Option<Vec3>, distance: f32| {
        let towards = target.map(|target| target - track.position(distance)).filter(|towards| towards.length_squared() > 1e-8);
        towards.map_or_else(|| own(distance), look)
    };
    let mut upright = own(distance);
    let mut before = None;
    for (turn, target) in rail.turns.iter().zip(turns) {
        let part = change(turn.from, turn.over, distance);
        if part > 0.0 {
            let start = turn.from.max(0.0);
            let side = around(angles_of(seen(*target, start)).0 - angles_of(seen(before, start)).0);
            upright = turned(upright, seen(*target, distance), side, part);
        }
        before = *target;
    }
    let roll = track.roll(distance) + if rail.roll_degrees.is_finite() { rail.roll_degrees } else { 0.0 };
    if roll == 0.0 {
        return (place, upright);
    }
    // Around where it looks: the camera draws along its -Z, and a turn that
    // is positive around it brings the top of the picture to the left.
    (place, (upright * Quat::from_rotation_z(roll.to_radians())).normalize())
}

// ---- systems ------------------------------------------------------------------

/// The rails run and place their cameras here, in `PostUpdate`, before the view
/// is decided.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CameraRailSystems;

pub(crate) fn plugin(app: &mut App) {
    if !app.is_plugin_added::<oxide_spline::SplinePlugin>() {
        app.add_plugins(oxide_spline::SplinePlugin);
    }
    app.register_type::<CameraRail>()
        .register_type::<RailTurn>()
        .register_type::<RailPace>()
        .add_message::<CameraRailCommand>()
        .configure_sets(
            PostUpdate,
            CameraRailSystems
                .after(oxide_physics::CharacterPresentationSystems)
                .before(GameViewSystems)
                .before(oxide_remote::editor::LookThroughSystems),
        )
        .add_systems(
            PreUpdate,
            hold_player.run_if(game_running).before(crate::character::PlayerControlSystems).before(crate::input::InputActionSystems),
        )
        .add_systems(PostUpdate, (measure_rails, run_rails, place_rails).chain().in_set(CameraRailSystems));
}

/// The rail being looked through keeps the player still and frees the mouse.
fn hold_player(view: Option<Res<GameView>>, controls: Option<ResMut<PlayerControls>>, rails: Query<(Entity, &CameraRail, Has<CameraTour>)>) {
    let (Some(view), Some(mut controls)) = (view, controls) else { return };
    let mut held = (false, false);
    for (_, rail, tour) in rails.iter().filter(|(entity, ..)| view.is_on(*entity)) {
        held.0 |= rail.lock_player || tour;
        held.1 |= rail.show_mouse || tour;
    }
    if controls.held() != held {
        controls.hold(held.0, held.1);
    }
}

/// The spline of each rail, measured where it is now.
fn measure_rails(
    mut rails: Query<(Entity, &CameraRail, &mut RailPlayer)>,
    splines: Query<(Entity, &Spline, Option<&Name>)>,
    parents: Query<&ChildOf>,
    places: TransformHelper,
) {
    let measure = |entity: Option<Entity>, kept: Option<MeasuredSpline>| -> Option<MeasuredSpline> {
        let entity = entity?;
        let (_, spline, _) = splines.get(entity).ok()?;
        let place = places.compute_global_transform(entity).ok()?.affine();
        match kept {
            Some(kept) if kept.is_of(spline, &place) => Some(kept),
            _ => Some(MeasuredSpline::new(spline, place)),
        }
    };
    for (camera, rail, mut player) in &mut rails {
        // Its own spline would follow the camera it moves.
        let named = |name: &str| splines.iter().find(|(entity, _, found)| *entity != camera && found.is_some_and(|found| found.as_str() == name)).map(|(entity, ..)| entity);
        let track = if rail.spline.is_empty() { parents.iter_ancestors(camera).find(|ancestor| splines.contains(*ancestor)) } else { named(&rail.spline) };
        let kept = player.bypass_change_detection();
        kept.track_entity = track;
        kept.track = measure(track, kept.track.take());
        kept.aim_entity = if rail.look == RailLook::AimSpline { named(&rail.aim_spline) } else { None };
        kept.aim = measure(kept.aim_entity, kept.aim.take());
    }
}

/// The playback: requests, time, and what happens at the ends.
#[allow(clippy::too_many_arguments)]
fn run_rails(
    time: Res<Time>,
    real: Option<Res<Time<Real>>>,
    editor: Option<Res<oxide_remote::editor::EditorState>>,
    state: Option<Res<State<GameState>>>,
    view: Option<Res<GameView>>,
    mut asked: MessageReader<CameraRailCommand>,
    mut asks: MessageWriter<ViewCommand>,
    mut rails: Query<(Entity, Option<&Name>, &CameraRail, &mut RailPlayer)>,
) {
    let in_game = editor.is_none_or(|editor| editor.playing);
    // `play_on_start` waits for the match; a rail started by the game runs
    // behind the main menu too. A pause stops the time, and with it the rails.
    let in_match = in_game && state.is_none_or(|state| *state.get() == GameState::Playing);
    let asked: Vec<&CameraRailCommand> = asked.read().collect();
    for (entity, name, rail, mut player) in &mut rails {
        let player = player.bypass_change_detection();
        // From the editor to the game and back: what was going on is over.
        if player.preview == in_game && (player.preview || player.started) {
            *player = RailPlayer {
                track: player.track.take(),
                aim: player.aim.take(),
                track_entity: player.track_entity,
                aim_entity: player.aim_entity,
                ..default()
            };
        }
        // Somebody else moves the camera along the rail: the playback leaves it to them.
        if player.seen.is_some_and(|seen| seen != rail.distance) {
            player.place = None;
            player.playing = false;
        }
        player.seen = Some(rail.distance);

        let run = player.run(rail);
        let mut takes_view = false;
        let mut starts = false;
        if in_match && !player.started {
            player.started = true;
            starts = rail.play_on_start;
        }
        let mut leaves = false;
        for command in asked.iter().filter(|command| command.is_for(entity, name)) {
            match command.action {
                RailAction::Play => starts = true,
                RailAction::Pause => player.playing = false,
                RailAction::Stop => {
                    (player.playing, player.place, player.time) = (false, None, 0.0);
                    player.preview = false;
                    leaves = true;
                }
                RailAction::Seek(seconds) => {
                    player.time = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
                    // A rail that stops has nothing past its end.
                    if rail.at_end == RailEnd::Stop && run.seconds > 0.0 {
                        player.time = player.time.min(run.seconds);
                    }
                    player.place = Some(run.distance_at(player.time));
                    player.preview = !in_game;
                }
            }
        }
        if starts && player.track.is_some() {
            if player.place.is_none() {
                // From where the camera has been put.
                player.time = if run.length > 0.0 { run.time_at(rail.distance.clamp(0.0, run.length)) } else { 0.0 };
            }
            if run.is_over(player.time) {
                player.time = 0.0;
            }
            player.place = Some(run.distance_at(player.time));
            player.playing = true;
            player.preview = !in_game;
            takes_view = in_game && rail.take_view;
        }

        if player.playing && !starts && (in_game || player.preview) {
            // The editor's time stands still: a preview runs on the clock on the wall.
            let dt = if player.preview { real.as_ref().map_or(0.0, |real| real.delta_secs().min(0.1)) } else { time.delta_secs() };
            player.time += dt;
            player.place = Some(run.distance_at(player.time));
            if run.is_over(player.time) {
                player.playing = false;
                player.time = run.seconds;
                leaves |= rail.return_view;
            }
        }
        if takes_view {
            asks.write(ViewCommand::through(entity));
        } else if leaves && in_game && view.as_ref().is_some_and(|view| view.camera() == Some(entity)) {
            asks.write(ViewCommand::back());
        }
    }
}

/// The camera of every rail at its place, also in the editor.
#[allow(clippy::type_complexity)]
fn place_rails(
    rails: Query<(Entity, &CameraRail, &RailPlayer, Option<&ChildOf>)>,
    names: Query<(Entity, &Name), Without<CameraRail>>,
    mut places: ParamSet<(TransformHelper, Query<&mut Transform>)>,
    mut wanted: Local<Vec<(Entity, Vec3, Quat)>>,
) {
    wanted.clear();
    let helper = places.p0();
    let global = |entity: Entity| helper.compute_global_transform(entity).ok();
    for (camera, rail, player, parent) in &rails {
        let Some(track) = &player.track else { continue };
        let place_of = |wanted: &str| {
            let (target, _) = (!wanted.is_empty()).then(|| names.iter().find(|(_, name)| name.as_str() == wanted)).flatten()?;
            global(target).map(|place| place.translation())
        };
        let target = if rail.look == RailLook::Target { place_of(&rail.look_target) } else { None };
        let turns: Vec<Option<Vec3>> = rail.turns.iter().map(|turn| place_of(&turn.target)).collect();
        let (place, rotation) = rail_pose(rail, track, player.aim.as_ref(), target, &turns, player.distance(rail));
        let parent = parent.and_then(|parent| global(parent.parent()));
        let (place, rotation) = local_place(parent.as_ref(), place, rotation);
        wanted.push((camera, place, rotation));
    }
    let mut transforms = places.p1();
    for (camera, place, rotation) in wanted.drain(..) {
        if let Ok(mut transform) = transforms.get_mut(camera)
            && (transform.translation != place || transform.rotation != rotation)
        {
            transform.translation = place;
            transform.rotation = rotation;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Affine3A;
    use oxide_axes::{RIGHT, UP, look_direction, look_right};
    use std::time::Duration;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(hold_player).initialize(&mut world);
        IntoSystem::into_system(measure_rails).initialize(&mut world);
        IntoSystem::into_system(run_rails).initialize(&mut world);
        IntoSystem::into_system(place_rails).initialize(&mut world);
        IntoSystem::into_system(crate::character::game_running).initialize(&mut world);
    }

    fn straight() -> MeasuredSpline {
        MeasuredSpline::new(&Spline::path([Vec3::ZERO, Vec3::new(20.0, 0.0, 0.0)]), Affine3A::IDENTITY)
    }

    #[test]
    fn a_run_eases_at_the_ends_and_keeps_its_speed_in_between() {
        let rail = CameraRail { seconds: 10.0, ease_in_seconds: 2.0, ease_out_seconds: 1.0, ..default() };
        let run = RailRun::new(&rail, 85.0);
        assert!((run.speed - 10.0).abs() < 1e-4, "{run:?}");
        assert_eq!((run.one_way(0.0), run.one_way(10.0), run.one_way(50.0)), (0.0, 85.0, 85.0));
        let speed = |time: f32| (run.one_way(time + 0.01) - run.one_way(time - 0.01)) / 0.02;
        assert!(speed(0.1) < 0.2 && speed(9.95) < 0.2, "{} {}", speed(0.1), speed(9.95));
        for time in [2.5, 5.0, 8.5] {
            assert!((speed(time) - 10.0).abs() < 0.02, "{time}: {}", speed(time));
        }
        // No jump in the speed anywhere.
        let mut previous = 0.0;
        for step in 1..999 {
            let now = speed(step as f32 * 0.01);
            assert!((now - previous).abs() < 0.2, "{step}: {previous} -> {now}");
            previous = now;
        }
        // A speed instead of a duration gives the same run.
        let by_speed = RailRun::new(&CameraRail { timing: RailTiming::Speed, speed: 10.0, ..rail.clone() }, 85.0);
        assert!((by_speed.seconds - 10.0).abs() < 1e-4);
        assert!((run.one_way(run.time_at(33.0)) - 33.0).abs() < 1e-3);
    }

    #[test]
    fn a_pace_changes_the_speed_and_not_the_duration() {
        let pace = |from: f32, speed: f32| RailPace { from, over: 10.0, speed };
        let rail = CameraRail { seconds: 20.0, ease_in_seconds: 2.0, ease_out_seconds: 2.0, paces: vec![pace(50.0, 4.0)], ..default() };
        let run = RailRun::new(&rail, 200.0);
        assert_eq!((run.one_way(0.0), run.one_way(20.0), run.seconds), (0.0, 200.0, 20.0));
        let speed = |time: f32| (run.one_way(time + 0.02) - run.one_way(time - 0.02)) / 0.04;
        let (slow, fast) = (run.time_at(30.0), run.time_at(120.0));
        assert!((speed(slow) - run.speed).abs() < run.speed * 0.03, "{} {}", speed(slow), run.speed);
        assert!((speed(fast) / speed(slow) - 4.0).abs() < 0.1, "{} {}", speed(fast), speed(slow));
        assert!(speed(0.05) < run.speed * 0.2 && speed(19.95) < run.speed * 0.2, "it still eases at the ends");
        // By speed: `speed` where nothing changes it, and less time in all.
        let by_speed = RailRun::new(&CameraRail { timing: RailTiming::Speed, speed: 10.0, ..rail }, 200.0);
        assert!(by_speed.speed == 10.0 && by_speed.seconds < 14.0, "{by_speed:?}");
        // A pace of nothing does not stop it for ever.
        let stuck = RailRun::new(&CameraRail { paces: vec![pace(0.0, 0.0), pace(5.0, f32::NAN)], ..default() }, 10.0);
        assert!(stuck.speed.is_finite() && stuck.one_way(stuck.seconds * 0.5) > 5.0 && stuck.one_way(stuck.seconds) == 10.0);
    }

    #[test]
    fn easings_that_do_not_fit_and_empty_rails_are_fine() {
        let short = RailRun::new(&CameraRail { seconds: 1.0, ease_in_seconds: 3.0, ease_out_seconds: 1.0, ..default() }, 10.0);
        assert!((short.ease_in - 0.75).abs() < 1e-5 && (short.one_way(0.9999) - 10.0).abs() < 0.01);
        let crawl = RailRun::new(&CameraRail { timing: RailTiming::Speed, speed: 100.0, ..default() }, 5.0);
        assert!((crawl.one_way(crawl.seconds * 0.5) - 2.5).abs() < 1e-3);
        for rail in [
            CameraRail { seconds: 0.0, ..default() },
            CameraRail { seconds: f32::NAN, at_end: RailEnd::Loop, ..default() },
            CameraRail { timing: RailTiming::Speed, speed: 0.0, at_end: RailEnd::PingPong, ..default() },
            CameraRail::default(),
        ] {
            for length in [0.0, 10.0] {
                let run = RailRun::new(&rail, length);
                for time in [0.0, 1.0, 1000.0] {
                    assert!(run.distance_at(time).is_finite(), "{rail:?}");
                }
            }
        }
    }

    #[test]
    fn loops_and_returns() {
        let mut rail = CameraRail { seconds: 4.0, at_end: RailEnd::Loop, ..default() };
        let run = RailRun::new(&rail, 20.0);
        assert!((run.distance_at(1.0) - 5.0).abs() < 1e-4 && (run.distance_at(9.0) - 5.0).abs() < 1e-4, "constant speed, lap after lap");
        assert!(!run.is_over(1e6));
        rail.at_end = RailEnd::PingPong;
        let run = RailRun::new(&rail, 20.0);
        assert!((run.distance_at(3.0) - run.distance_at(5.0)).abs() < 1e-4 && (run.distance_at(4.0) - 20.0).abs() < 1e-4);
    }

    #[test]
    fn the_camera_looks_ahead_at_a_target_or_at_the_aim_spline() {
        let track = straight();
        let mut rail = CameraRail::default();
        let (place, rotation) = rail_pose(&rail, &track, None, None, &[], 5.0);
        assert!(place.distance(Vec3::new(5.0, 0.0, 0.0)) < 1e-3 && look_direction(rotation).distance(Vec3::X) < 1e-4);
        // At the very end there is still an ahead.
        assert!(look_direction(rail_pose(&rail, &track, None, None, &[], 20.0).1).distance(Vec3::X) < 1e-4);
        rail.look = RailLook::Target;
        rail.look_offset = UP;
        let (_, rotation) = rail_pose(&rail, &track, None, Some(Vec3::new(5.0, 10.0, -1.0)), &[], 5.0);
        assert!(look_direction(rotation).distance(RIGHT) < 1e-3);
        rail.look = RailLook::AimSpline;
        let aim = MeasuredSpline::new(&Spline::path([Vec3::new(0.0, 5.0, 0.0), Vec3::new(40.0, 5.0, 0.0)]), Affine3A::IDENTITY);
        let (_, rotation) = rail_pose(&rail, &track, Some(&aim), None, &[], 5.0);
        assert!(look_direction(rotation).distance(Vec3::new(5.0, 5.0, 0.0).normalize()) < 1e-3, "a quarter of the way on both");
        // What it should look at is missing: ahead.
        assert!(look_direction(rail_pose(&rail, &track, None, None, &[], 5.0).1).distance(Vec3::X) < 1e-4);
    }

    #[test]
    fn a_turn_brings_the_look_to_its_target_and_back() {
        let turn = |from: f32, target: &str| RailTurn { from, over: 4.0, target: target.into() };
        let rail = CameraRail { turns: vec![turn(4.0, "Peak"), turn(14.0, "")], ..default() };
        // To the right and below: never out of level.
        let peak = Vec3::new(10.0, 10.0, -5.0);
        let at = |distance: f32| rail_pose(&rail, &straight(), None, None, &[Some(peak), None], distance);
        let sees = |distance: f32| look_direction(at(distance).1);
        assert!(sees(4.0).distance(Vec3::X) < 1e-4);
        assert!(sees(8.0).distance((peak - at(8.0).0).normalize()) < 1e-4 && sees(12.0).distance((peak - at(12.0).0).normalize()) < 1e-4);
        assert!(sees(18.0).distance(Vec3::X) < 1e-4, "ahead again");
        let mut before = sees(3.9);
        for step in 40..190 {
            let distance = step as f32 * 0.1;
            let now = sees(distance);
            assert!(now.angle_between(before) < 0.12, "{distance}: a jump");
            assert!(look_right(at(distance).1).z.abs() < 1e-4, "{distance}: out of level");
            before = now;
        }
        // A target right behind: the side it turns on is decided at the start.
        let behind = CameraRail { turns: vec![RailTurn { from: 2.0, over: 16.0, target: "Peak".into() }], ..default() };
        let path = MeasuredSpline::new(&Spline::path([Vec3::ZERO, Vec3::new(10.0, 1.0, 0.0), Vec3::new(20.0, -2.0, 0.0)]), Affine3A::IDENTITY);
        let mut before: Option<Vec3> = None;
        for step in 0..195 {
            let now = look_direction(rail_pose(&behind, &path, None, None, &[Some(Vec3::new(-30.0, 0.2, 0.0))], step as f32 * 0.1).1);
            assert!(before.is_none_or(|before| now.angle_between(before) < 0.12), "{step}: a jump");
            before = Some(now);
        }
        // All at once, and at a target that is not there.
        let cut = CameraRail { turns: vec![RailTurn { from: 5.0, over: 0.0, target: "Peak".into() }], ..default() };
        assert!(look_direction(rail_pose(&cut, &straight(), None, None, &[Some(peak)], 5.1).1).z < -0.1);
        assert!(look_direction(rail_pose(&cut, &straight(), None, None, &[None], 5.1).1).distance(Vec3::X) < 1e-4);
    }

    #[test]
    fn a_positive_roll_leans_right_and_keeps_the_direction() {
        let rail = CameraRail { roll_degrees: 20.0, ..default() };
        let (_, rotation) = rail_pose(&rail, &straight(), None, None, &[], 5.0);
        assert!(look_direction(rotation).distance(Vec3::X) < 1e-4);
        assert!((rotation * Vec3::Y).dot(RIGHT) > 0.3, "the top of the picture goes to the right");
        assert!(look_right(rotation).z < -0.3);
    }

    #[test]
    fn a_closed_rail_has_no_jump_at_the_seam() {
        let track = MeasuredSpline::new(&Spline::circle(10.0, 6), Affine3A::IDENTITY);
        let rail = CameraRail { at_end: RailEnd::Loop, seconds: 10.0, ..default() };
        let run = RailRun::new(&rail, track.length());
        let at = |time: f32| rail_pose(&rail, &track, None, None, &[], run.distance_at(time));
        let (before, after) = (at(9.999), at(10.001));
        assert!(before.0.distance(after.0) < 0.03 && before.1.angle_between(after.1) < 0.01, "{before:?} {after:?}");
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((bevy::app::TaskPoolPlugin::default(), bevy::transform::TransformPlugin))
            .init_resource::<Time>()
            .add_plugins((crate::view::plugin, plugin));
        app
    }

    fn step(app: &mut App, seconds: f32) {
        app.world_mut().resource_mut::<Time>().advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    /// A rail 20 m long at 5 m of height, and its camera hanging from it.
    fn rail(app: &mut App, rail: CameraRail) -> Entity {
        let track = app.world_mut().spawn((Spline::path([Vec3::ZERO, Vec3::new(20.0, 0.0, 0.0)]), Transform::from_xyz(0.0, 0.0, 5.0))).id();
        app.world_mut().spawn((rail, Projection::default(), Transform::default(), ChildOf(track))).id()
    }

    fn global(app: &App, entity: Entity) -> Vec3 {
        app.world().get::<GlobalTransform>(entity).unwrap().translation()
    }

    #[test]
    fn seeking_gives_the_pose_that_playing_gives() {
        let settings = CameraRail { take_view: false, ..default() };
        let (mut played, mut sought) = (app(), app());
        let a = rail(&mut played, settings.clone());
        let b = rail(&mut sought, CameraRail { play_on_start: false, ..settings });
        step(&mut played, 0.0);
        step(&mut sought, 0.0);
        // Uneven frames, as on a real machine.
        let mut time = 0.0;
        for frame in 0..40 {
            let dt = [0.004, 0.03, 0.016, 0.11][frame % 4];
            time += dt;
            step(&mut played, dt);
        }
        sought.world_mut().write_message(CameraRailCommand::new(b, RailAction::Seek(time)));
        step(&mut sought, 0.5);
        let (a, b) = (*played.world().get::<Transform>(a).unwrap(), *sought.world().get::<Transform>(b).unwrap());
        assert!(a.translation.distance(b.translation) < 1e-3 && a.rotation.angle_between(b.rotation) < 1e-3, "{a:?} {b:?}");
        assert!(a.translation.x > 1.0);
    }

    #[test]
    fn a_rail_opens_the_level_and_gives_the_view_back_to_the_player() {
        let mut app = app();
        let player = app
            .world_mut()
            .spawn((Camera3d::default(), Projection::default(), crate::character::FirstPersonCamera::default(), Transform::from_xyz(-50.0, 0.0, 0.0)))
            .id();
        let shot = rail(&mut app, CameraRail { seconds: 2.0, ..default() });
        step(&mut app, 0.016);
        step(&mut app, 0.016);
        // The level opens on the rail, with no blend from a picture nobody saw.
        assert!(app.world().get::<Camera>(player).unwrap().is_active && !app.world().get::<Camera>(shot).unwrap().is_active, "one camera draws");
        assert!(global(&app, player).distance(global(&app, shot)) < 1e-3 && global(&app, player).z > 4.9);
        for _ in 0..21 {
            step(&mut app, 0.1);
        }
        // The run is over and the view is on its way back.
        assert!(app.world().resource::<GameView>().blending().is_some());
        let picture = global(&app, player);
        assert!(picture.x > -50.0 && picture.x < 20.0, "{picture}");
        for _ in 0..12 {
            step(&mut app, 0.1);
        }
        assert_eq!(global(&app, player), Vec3::new(-50.0, 0.0, 0.0));
        // Asked again it starts over, this time blending in.
        app.world_mut().write_message(CameraRailCommand::play(shot));
        step(&mut app, 0.1);
        step(&mut app, 0.1);
        let picture = global(&app, player);
        assert!(picture.x > -50.0 && picture.x < -40.0, "{picture}");
    }

    #[test]
    fn behind_the_menu_only_the_rails_the_game_starts_run() {
        let mut app = app();
        app.insert_resource(State::new(GameState::MainMenu));
        let shot = rail(&mut app, CameraRail::default());
        step(&mut app, 0.1);
        step(&mut app, 1.0);
        assert!(!app.world().get::<RailPlayer>(shot).unwrap().is_playing(), "it waits for the match");
        app.world_mut().write_message(CameraRailCommand::play(shot));
        step(&mut app, 0.1);
        step(&mut app, 2.0);
        assert!(app.world().get::<RailPlayer>(shot).unwrap().time() > 1.9);
    }

    #[test]
    fn who_writes_the_distance_drives_the_rail() {
        let mut app = app();
        let shot = rail(&mut app, CameraRail { take_view: false, ..default() });
        step(&mut app, 0.1);
        step(&mut app, 1.0);
        assert!(app.world().get::<RailPlayer>(shot).unwrap().is_playing());
        // As a sequencer would, backwards too.
        for distance in [12.0, 3.0, 18.5] {
            app.world_mut().get_mut::<CameraRail>(shot).unwrap().distance = distance;
            step(&mut app, 0.1);
            assert!((global(&app, shot).x - distance).abs() < 1e-2);
        }
        assert!(!app.world().get::<RailPlayer>(shot).unwrap().is_playing(), "the playback stepped aside");
    }

    #[test]
    fn in_the_editor_the_camera_sits_at_its_distance_and_can_be_previewed() {
        let mut app = app();
        app.insert_resource(oxide_remote::editor::EditorState::default()).init_resource::<Time<Real>>();
        let shot = rail(&mut app, CameraRail { distance: 5.0, ease_in_seconds: 0.0, ease_out_seconds: 0.0, ..default() });
        step(&mut app, 0.1);
        step(&mut app, 3.0);
        assert!((global(&app, shot).x - 5.0).abs() < 1e-2, "it does not start by itself");
        app.world_mut().write_message(CameraRailCommand::play(shot));
        app.update();
        app.world_mut().resource_mut::<Time<Real>>().advance_by(Duration::from_millis(100));
        app.update();
        let x = global(&app, shot).x;
        assert!((x - 5.2).abs() < 0.02, "from where it was put: {x}");
        assert_eq!(app.world().get::<CameraRail>(shot).unwrap().distance, 5.0, "a preview changes nothing of the level");
        app.world_mut().write_message(CameraRailCommand::new(shot, RailAction::Stop));
        app.update();
        assert!((global(&app, shot).x - 5.0).abs() < 1e-2);
    }

    #[test]
    fn a_rail_without_a_spline_leaves_the_camera_alone() {
        let mut app = app();
        let place = Transform::from_xyz(1.0, 2.0, 3.0);
        let shot = app.world_mut().spawn((CameraRail::default(), place)).id();
        for _ in 0..3 {
            step(&mut app, 0.1);
        }
        assert_eq!(*app.world().get::<Transform>(shot).unwrap(), place);
    }
}
