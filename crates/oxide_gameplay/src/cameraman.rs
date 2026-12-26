//! Cameraman: the camera rig of the gameplay framework (`docs/cameraman.md`).
//!
//! One component on a camera, three views and smooth transitions between them:
//!
//! - [`CameraMode::ThirdPerson`]: a spring arm that orbits the target, with a
//!   collision probe against the physics world, position and rotation lag,
//!   socket and target offsets, zoom;
//! - [`CameraMode::TopDown`]: a tilted view from above, following the target
//!   or free (pan with WASD, the arrows and the edges of the screen, rotate
//!   with Q/E or the middle mouse, zoom along a height/pitch curve, bounds);
//! - [`CameraMode::PointAndClick`]: the top-down view, and a click on the
//!   ground walks the target there (on the navmesh when there is one).
//!
//! Changing [`Cameraman::mode`] (or the target) during play blends the pose
//! (position, rotation, field of view) into the new one over
//! [`Cameraman::transition_seconds`]. Rust code writes the component or sends
//! a [`CameramanCommand`]; Tarsia (`camera.*`) and BRP (`oxide.camera.*`)
//! go through the same commands.
//!
//! The input is read in `Update`, in [`CameramanSystems`] (inside
//! [`CharacterControlSystems`]); the pose is written in `PostUpdate`, after
//! the characters get their position between two physics steps and before
//! transforms propagate, so the camera follows what is drawn.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use oxide_axes::{UP, angles_of, facing, front, ground, look, look_angles, look_direction, look_right, over_ground};
use oxide_spline::EaseCurve;
use oxide_physics::{CharacterController, CharacterInput, CharacterPresentationSystems, CharacterState, Collider, PhysicsQuery, QueryFilter};

use crate::character::{FirstPersonCamera, FirstPersonController, FreedCursor, PlayerControlSystems, PlayerControls, ThirdPersonController, game_running};
use crate::flow::{GameState, GameplaySystems, PlayerPawn, PlayerStart};
use crate::player::{LocalInput, LocalPawns};
use crate::split_screen::PlayerView;
use crate::input::{ActionDef, ActionKind, Binding, InputActionSystems, InputAppExt, InputMap, InputSource};
use crate::nav::{CurrentNavMesh, NavMeshIgnore};

/// The input context of the top-down actions (rotate, zoom, click).
pub const CONTEXT: &str = "camera";
/// The input context of panning: above the controllers' one, so WASD pans a
/// free top-down camera instead of walking.
pub const PAN_CONTEXT: &str = "camera_pan";

/// The actions of the top-down views, with their default bindings. Third
/// Person reads `character.look` and `character.zoom`.
pub mod actions {
    /// 2D: WASD, the arrows, the left stick (x is right, y is forward).
    pub const PAN: &str = "camera.pan";
    /// 1D: Q (left) and E (right).
    pub const ROTATE: &str = "camera.rotate";
    /// Button: the middle mouse; while held, `camera.drag` rotates.
    pub const ORBIT: &str = "camera.orbit";
    /// 2D: the mouse, in pixels.
    pub const DRAG: &str = "camera.drag";
    /// 1D: the mouse wheel (positive: closer).
    pub const ZOOM: &str = "camera.zoom";
    /// Button: the left mouse (Point and Click).
    pub const CLICK: &str = "camera.click";
}

/// The view of a [`Cameraman`].
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[reflect(Default)]
pub enum CameraMode {
    /// A spring arm that orbits the target.
    #[default]
    ThirdPerson,
    /// From above, like a strategy game.
    TopDown,
    /// From above, and a click on the ground walks the target there.
    PointAndClick,
}

impl CameraMode {
    /// The two views from above.
    pub fn is_top_down(self) -> bool {
        !matches!(self, Self::ThirdPerson)
    }

    /// `ThirdPerson`, `third_person` or `Third Person`.
    pub fn parse(text: &str) -> Option<Self> {
        let key: String = text.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        match key.as_str() {
            "thirdperson" => Some(Self::ThirdPerson),
            "topdown" => Some(Self::TopDown),
            "pointandclick" => Some(Self::PointAndClick),
            _ => None,
        }
    }

    /// The name in BRP replies: `third_person`, `top_down`, `point_and_click`.
    pub fn name(self) -> &'static str {
        match self {
            Self::ThirdPerson => "third_person",
            Self::TopDown => "top_down",
            Self::PointAndClick => "point_and_click",
        }
    }
}

/// The camera rig. See the module and `docs/cameraman.md`.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Camera3d, CameramanRig)]
pub struct Cameraman {
    /// The view. Changing it during play blends to the new one.
    pub mode: CameraMode,
    /// The name of the entity to follow; empty: the player.
    pub target: String,
    /// Length of the blend when the mode or the target changes (0: a cut).
    pub transition_seconds: f32,
    /// How the camera moves during that blend.
    pub transition_curve: EaseCurve,
    pub third_person: ThirdPersonView,
    /// Also the view of Point and Click.
    pub top_down: TopDownView,
    pub point_and_click: PointAndClickSettings,
}

impl Default for Cameraman {
    fn default() -> Self {
        Self {
            mode: CameraMode::ThirdPerson,
            target: String::new(),
            transition_seconds: 0.8,
            transition_curve: EaseCurve::SMOOTH,
            third_person: default(),
            top_down: default(),
            point_and_click: default(),
        }
    }
}

impl Cameraman {
    /// A Cameraman in this mode, with the defaults.
    pub fn new(mode: CameraMode) -> Self {
        Self { mode, ..default() }
    }

    /// Whether the movement keys walk the target (Third Person, a top-down
    /// view that follows it) or not (a free top-down view pans, Point and
    /// Click walks on clicks).
    pub fn keys_move_target(&self) -> bool {
        match self.mode {
            CameraMode::ThirdPerson => true,
            CameraMode::TopDown => self.top_down.follow_target,
            CameraMode::PointAndClick => false,
        }
    }

    /// Whether the movement keys pan the camera.
    pub fn pans(&self) -> bool {
        self.mode.is_top_down() && !self.top_down.follow_target
    }
}

/// The settings of Third Person: a spring arm.
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default)]
pub struct ThirdPersonView {
    /// Length of the arm, in m (the wheel changes it).
    pub arm_length: f32,
    pub min_arm_length: f32,
    pub max_arm_length: f32,
    /// Fraction of the length per wheel step.
    pub zoom_step: f32,
    /// Where the arm starts, from the target's origin, in world axes (Z up), in m.
    pub target_offset: Vec3,
    /// Moves the camera at the end of the arm, in the picture's axes (X
    /// forward, Y right, Z up), in m: `(0, 0.5, 0)` looks over the shoulder.
    pub socket_offset: Vec3,
    /// Around the target, in degrees (0: looking towards +X, positive: right).
    pub yaw_degrees: f32,
    /// Up and down, in degrees (negative: from above).
    pub pitch_degrees: f32,
    pub min_pitch_degrees: f32,
    pub max_pitch_degrees: f32,
    /// Radians per pixel of mouse movement.
    pub sensitivity: f32,
    /// How fast the right stick of a gamepad turns it, in degrees per second.
    pub stick_speed_degrees: f32,
    /// Sweeps a sphere along the arm so the camera never goes through walls.
    pub collide: bool,
    /// Radius of that sphere, in m.
    pub probe_radius: f32,
    /// How fast the arm goes back out after an obstacle (1/s; 0: at once).
    pub collision_recovery_speed: f32,
    /// How fast the camera catches up with the target (1/s; 0: no lag).
    pub position_lag_speed: f32,
    /// How far behind the target the lag can leave it, in m (0: no limit).
    pub max_lag_distance: f32,
    /// How fast the arm turns to where it is aimed (1/s; 0: no lag).
    pub rotation_lag_speed: f32,
    /// Vertical field of view, in degrees.
    pub fov_degrees: f32,
}

impl Default for ThirdPersonView {
    fn default() -> Self {
        Self {
            arm_length: 4.0,
            min_arm_length: 1.5,
            max_arm_length: 10.0,
            zoom_step: 0.1,
            target_offset: Vec3::new(0.0, 0.0, 0.6),
            socket_offset: Vec3::ZERO,
            yaw_degrees: 0.0,
            pitch_degrees: -15.0,
            min_pitch_degrees: -70.0,
            max_pitch_degrees: 40.0,
            sensitivity: 0.002,
            stick_speed_degrees: 170.0,
            collide: true,
            probe_radius: 0.15,
            collision_recovery_speed: 6.0,
            position_lag_speed: 14.0,
            max_lag_distance: 1.5,
            rotation_lag_speed: 0.0,
            fov_degrees: 50.0,
        }
    }
}

/// The settings of Top Down (and of the view of Point and Click).
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default)]
pub struct TopDownView {
    /// Keeps the target in the middle; off: a free camera that pans.
    pub follow_target: bool,
    /// The point on the ground it looks at, when free (live).
    pub focus: Vec3,
    /// 0 close, 1 far (the wheel changes it; live).
    pub zoom: f32,
    /// Distance from the focus when closest, in m.
    pub min_distance: f32,
    /// Distance from the focus when farthest, in m.
    pub max_distance: f32,
    /// Tilt when closest, in degrees (negative: looking down).
    pub near_pitch_degrees: f32,
    /// Tilt when farthest, in degrees.
    pub far_pitch_degrees: f32,
    /// Where it looks around the vertical, in degrees (live).
    pub yaw_degrees: f32,
    /// Pan speed in m/s at 20 m of distance; it grows with the distance.
    pub pan_speed: f32,
    /// Pans when the mouse is at the edges of the window.
    pub edge_scroll: bool,
    /// Width of those edges, as a fraction of the window.
    pub edge_size: f32,
    /// Q/E turn speed, in degrees per second.
    pub rotate_speed_degrees: f32,
    /// Degrees per pixel while the middle mouse is held.
    pub drag_sensitivity: f32,
    /// Fraction of the zoom range per wheel step.
    pub zoom_step: f32,
    /// How fast focus, zoom and yaw reach where they are sent (1/s; 0: at once).
    pub smoothing: f32,
    /// Keeps the focus between `bounds_min` and `bounds_max`.
    pub use_bounds: bool,
    /// Lowest X and Y of the focus, in m.
    pub bounds_min: Vec2,
    /// Highest X and Y of the focus, in m.
    pub bounds_max: Vec2,
    /// Vertical field of view, in degrees.
    pub fov_degrees: f32,
}

impl Default for TopDownView {
    fn default() -> Self {
        Self {
            follow_target: true,
            focus: Vec3::ZERO,
            zoom: 0.4,
            min_distance: 8.0,
            max_distance: 35.0,
            near_pitch_degrees: -45.0,
            far_pitch_degrees: -70.0,
            yaw_degrees: 0.0,
            pan_speed: 18.0,
            edge_scroll: true,
            edge_size: 0.02,
            rotate_speed_degrees: 90.0,
            drag_sensitivity: 0.3,
            zoom_step: 0.1,
            smoothing: 10.0,
            use_bounds: false,
            bounds_min: Vec2::splat(-50.0),
            bounds_max: Vec2::splat(50.0),
            fov_degrees: 40.0,
        }
    }
}

/// The settings of Point and Click (its view is [`TopDownView`]).
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default)]
pub struct PointAndClickSettings {
    /// Walking speed towards a click, in m/s.
    pub move_speed: f32,
    /// Walks around obstacles on the navmesh, when there is one.
    pub use_navmesh: bool,
    /// Arrived within this distance, in m.
    pub arrive_distance: f32,
    /// Gives up after this long without moving (an obstacle in the way), in s.
    pub stuck_seconds: f32,
    /// Shows a ring where it was clicked.
    pub marker: bool,
    pub marker_color: Color,
}

impl Default for PointAndClickSettings {
    fn default() -> Self {
        Self {
            move_speed: 3.5,
            use_navmesh: true,
            arrive_distance: 0.2,
            stuck_seconds: 0.5,
            marker: true,
            marker_color: Color::srgb(0.25, 0.85, 1.0),
        }
    }
}

/// Where a camera is and how it sees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub translation: Vec3,
    pub rotation: Quat,
    /// Vertical field of view, in radians.
    pub fov: f32,
}

#[derive(Clone, Debug, PartialEq)]
enum TargetChoice {
    Entity(Entity),
    Named(String),
}

#[derive(Clone, Copy, Debug)]
struct Blend {
    from: Pose,
    elapsed: f32,
    duration: f32,
    turn: BlendTurn,
}

#[derive(Clone, Debug)]
struct Walk {
    mover: Entity,
    destination: Vec3,
    points: Vec<Vec3>,
    next: usize,
    stuck_secs: f32,
}

/// The working state of a [`Cameraman`]: smoothing, blend, target,
/// point-and-click walk. Added by itself; not saved.
#[derive(Component, Default, Debug)]
pub struct CameramanRig {
    /// The mode and target the pose was last made for.
    applied: Option<(CameraMode, Option<Entity>)>,
    blend: Option<Blend>,
    /// The length of the next blend, chosen by a command.
    next_blend_seconds: Option<f32>,
    target_override: Option<TargetChoice>,
    /// The target found, and what it was found from.
    resolved: Option<(String, Entity)>,
    target: Option<Entity>,
    pivot: Option<Vec3>,
    arm_rotation: Option<Quat>,
    arm_zoom: Option<f32>,
    arm_length: Option<f32>,
    focus: Option<Vec3>,
    zoom: Option<f32>,
    yaw: Option<f32>,
    /// `follow_target` in the last frame.
    followed: Option<bool>,
    pose: Option<Pose>,
    clicks: Vec<Vec2>,
    goto: Option<Vec3>,
    walk: Option<Walk>,
    /// Where the walk takes a character moved by its player's input (m/s, on the ground).
    steer: Vec2,
    marker: Option<Entity>,
}

impl CameramanRig {
    /// The velocity on the ground that Point and Click asks for.
    pub(crate) fn steer(&self) -> Vec2 {
        self.steer
    }

    /// The pose written last.
    pub fn pose(&self) -> Option<Pose> {
        self.pose
    }

    /// How far a transition is, 0..1; `None` when there is none.
    pub fn blend_progress(&self) -> Option<f32> {
        self.blend.map(|blend| (blend.elapsed / blend.duration.max(1e-6)).clamp(0.0, 1.0))
    }

    /// The entity followed.
    pub fn target(&self) -> Option<Entity> {
        self.target
    }

    /// The arm's length after the collision probe (Third Person).
    pub fn arm_length(&self) -> Option<f32> {
        self.arm_length
    }

    /// Where the target is walking (Point and Click).
    pub fn destination(&self) -> Option<Vec3> {
        self.walk.as_ref().map(|walk| walk.destination)
    }

    /// The points of the walk, from the start (Point and Click).
    pub fn path(&self) -> &[Vec3] {
        self.walk.as_ref().map_or(&[], |walk| &walk.points)
    }

    /// Forgets the smoothing of the views, so the next pose is exact.
    fn reset_views(&mut self) {
        self.pivot = None;
        self.arm_rotation = None;
        self.arm_zoom = None;
        self.arm_length = None;
        self.focus = None;
        self.zoom = None;
        self.yaw = None;
    }
}

/// What to ask of a Cameraman from code, Tarsia or BRP.
#[derive(Clone, Debug, PartialEq)]
pub enum CameramanAction {
    /// Change the view, over `seconds` (default: `transition_seconds`).
    Mode { mode: CameraMode, seconds: Option<f32> },
    /// Follow an entity; `None`: back to the `target` of the component.
    Follow(Option<Entity>),
    /// Follow an entity by name; empty: back to the player.
    FollowNamed(String),
    /// Point and Click: walk the target to this point.
    MoveTo(Vec3),
    /// Point and Click: as a click at these pixels of the window.
    Click(Vec2),
}

/// A request to a Cameraman (`camera`) or to all of them (`None`).
#[derive(Message, Clone, Debug, PartialEq)]
pub struct CameramanCommand {
    pub camera: Option<Entity>,
    pub action: CameramanAction,
}

impl CameramanCommand {
    pub fn mode(mode: CameraMode) -> Self {
        Self { camera: None, action: CameramanAction::Mode { mode, seconds: None } }
    }

    /// The length of the transition of a [`Self::mode`] command.
    pub fn over(mut self, seconds: f32) -> Self {
        if let CameramanAction::Mode { seconds: wanted, .. } = &mut self.action {
            *wanted = Some(seconds);
        }
        self
    }

    pub fn follow(entity: Option<Entity>) -> Self {
        Self { camera: None, action: CameramanAction::Follow(entity) }
    }

    pub fn follow_named(name: impl Into<String>) -> Self {
        Self { camera: None, action: CameramanAction::FollowNamed(name.into()) }
    }

    pub fn move_to(point: Vec3) -> Self {
        Self { camera: None, action: CameramanAction::MoveTo(point) }
    }

    pub fn click(screen: Vec2) -> Self {
        Self { camera: None, action: CameramanAction::Click(screen) }
    }

    /// Only for this camera.
    pub fn on(mut self, camera: Entity) -> Self {
        self.camera = Some(camera);
        self
    }
}

/// Applies an action to a Cameraman (also used by the BRP methods).
pub fn apply_action(cameraman: &mut Mut<Cameraman>, rig: &mut CameramanRig, action: &CameramanAction) {
    match action {
        CameramanAction::Mode { mode, seconds } => {
            if cameraman.mode != *mode {
                cameraman.mode = *mode;
                rig.next_blend_seconds = *seconds;
            }
        }
        CameramanAction::Follow(entity) => rig.target_override = entity.map(TargetChoice::Entity),
        CameramanAction::FollowNamed(name) => {
            rig.target_override = (!name.is_empty()).then(|| TargetChoice::Named(name.clone()));
        }
        CameramanAction::MoveTo(point) => rig.goto = Some(*point),
        CameramanAction::Click(screen) => rig.clicks.push(*screen),
    }
}

/// The Cameraman systems in `Update` (input, commands, point and click).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CameramanSystems;

/// The pose is written by this system, in `PostUpdate`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CameramanPoseSystems;

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<Cameraman>()
        .add_message::<CameramanCommand>()
        .add_input_context(CONTEXT, 1, false)
        .add_input_context(PAN_CONTEXT, 2, false)
        .add_input_action(
            ActionDef::new(actions::PAN, ActionKind::Axis2D, PAN_CONTEXT)
                .bind(InputSource::WASD)
                .bind(InputSource::ARROWS)
                .bind(InputSource::LeftStick)
                .local(),
        )
        .add_input_action(
            ActionDef::new(actions::ROTATE, ActionKind::Axis1D, CONTEXT)
                .bind(InputSource::KeyAxis { negative: KeyCode::KeyQ, positive: KeyCode::KeyE })
                .local(),
        )
        .add_input_action(ActionDef::new(actions::ORBIT, ActionKind::Button, CONTEXT).bind(MouseButton::Middle).local())
        .add_input_action(ActionDef::new(actions::DRAG, ActionKind::Axis2D, CONTEXT).bind(InputSource::MouseMotion).local())
        .add_input_action(ActionDef::new(actions::ZOOM, ActionKind::Axis1D, CONTEXT).bind(Binding::new(InputSource::MouseWheel)).local())
        .add_input_action(ActionDef::new(actions::CLICK, ActionKind::Button, CONTEXT).bind(MouseButton::Left).local())
        .add_systems(PreUpdate, activate_contexts.in_set(PlayerControlSystems).before(InputActionSystems))
        .configure_sets(Update, CameramanSystems.in_set(GameplaySystems).run_if(game_running))
        .add_systems(
            Update,
            (
                (apply_commands, camera_input, point_and_click).chain(),
                animate_markers,
            )
                .in_set(CameramanSystems),
        )
        .configure_sets(
            PostUpdate,
            CameramanPoseSystems
                .after(CharacterPresentationSystems)
                .before(TransformSystems::Propagate)
                .run_if(game_running)
                .run_if(playing),
        )
        .add_systems(PostUpdate, (face_the_start, place_cameras).chain().in_set(CameramanPoseSystems));
}

/// In a match (or in a game without game states).
fn playing(state: Option<Res<State<GameState>>>) -> bool {
    state.is_none_or(|state| *state.get() == GameState::Playing)
}

// ---- pure math (tested on its own) ---------------------------------------------

/// The fraction of the way covered in `dt` by an exponential approach at
/// `speed` (1/s); 1 (at once) for a speed of 0.
pub fn approach(speed: f32, dt: f32) -> f32 {
    if speed <= 0.0 { 1.0 } else { 1.0 - (-speed * dt.max(0.0)).exp() }
}

/// Position lag: `current` follows `target` at `speed`, never more than
/// `max_distance` behind (0: no limit).
pub fn lag_position(current: Vec3, target: Vec3, speed: f32, dt: f32, max_distance: f32) -> Vec3 {
    let mut position = current.lerp(target, approach(speed, dt));
    if max_distance > 0.0 && position.distance(target) > max_distance {
        position = target + (position - target).normalize() * max_distance;
    }
    position
}

/// Rotation lag: `current` turns towards `target` at `speed`.
pub fn lag_rotation(current: Quat, target: Quat, speed: f32, dt: f32) -> Quat {
    current.slerp(target, approach(speed, dt)).normalize()
}

/// The arm's length after the collision probe: an obstacle at `hit` (from the
/// pivot) brings it in at once, a free arm goes back out to `wanted` at
/// `recovery` speed.
pub fn arm_after_probe(current: f32, wanted: f32, hit: Option<f32>, recovery: f32, dt: f32) -> f32 {
    let limit = hit.map_or(wanted, |hit| hit.clamp(0.0, wanted));
    if limit <= current { limit } else { current + (limit - current) * approach(recovery, dt) }
}

/// Where the arm puts the camera: back from `pivot` along where `rotation`
/// looks, then `socket` in the picture's axes (X forward, Y right, Z up).
pub fn arm_end(pivot: Vec3, rotation: Quat, length: f32, socket: Vec3) -> Vec3 {
    let forward = look_direction(rotation);
    let right = look_right(rotation);
    let top = rotation * Vec3::Y;
    pivot - forward * length + forward * socket.x + right * socket.y + top * socket.z
}

/// How far a transition turns sideways and leans (radians), kept from one frame
/// to the next: with both cameras moving, the short way round would otherwise
/// change sides half way.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlendTurn(Option<(f32, f32)>);

/// `angle` by whole turns, as near as it gets to `near`.
fn unwrapped(angle: f32, near: f32) -> f32 {
    near + (angle - near + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

/// How much a camera leans, from its rotation and its angles.
fn lean(rotation: Quat, yaw: f32, pitch: f32) -> f32 {
    let rest = look_angles(yaw, pitch).inverse() * rotation;
    unwrapped(2.0 * rest.z.atan2(rest.w), 0.0)
}

/// The pose `t` (already eased) of the way from `from` to `to`. It turns by the
/// angles of a camera, as a person would turn it: between two level pictures
/// the horizon stays level.
pub fn blend_pose(from: Pose, to: Pose, t: f32, turn: &mut BlendTurn) -> Pose {
    let ((yaw, pitch), (to_yaw, to_pitch)) = (angles_of(from.rotation), angles_of(to.rotation));
    let (roll, to_roll) = (lean(from.rotation, yaw, pitch), lean(to.rotation, to_yaw, to_pitch));
    let near = turn.0.unwrap_or_default();
    let (sideways, leaning) = (unwrapped(to_yaw - yaw, near.0), unwrapped(to_roll - roll, near.1));
    turn.0 = Some((sideways, leaning));
    // A curve that goes past the end does not go over the top.
    let pitch = (pitch + (to_pitch - pitch) * t).clamp(-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2);
    Pose {
        translation: from.translation.lerp(to.translation, t),
        rotation: (look_angles(yaw + sideways * t, pitch) * Quat::from_rotation_z(roll + leaning * t)).normalize(),
        fov: from.fov + (to.fov - from.fov) * t,
    }
}

/// The pose of a top-down view looking at `focus`.
pub fn top_down_pose(view: &TopDownView, focus: Vec3, yaw_degrees: f32, zoom: f32) -> Pose {
    let zoom = zoom.clamp(0.0, 1.0);
    let distance = view.min_distance + (view.max_distance - view.min_distance) * zoom;
    let pitch = view.near_pitch_degrees + (view.far_pitch_degrees - view.near_pitch_degrees) * zoom;
    let rotation = look_angles(yaw_degrees.to_radians(), pitch.clamp(-89.9, 89.9).to_radians());
    Pose { translation: focus - look_direction(rotation) * distance.max(0.0), rotation, fov: view.fov_degrees.to_radians() }
}

/// The current distance of a top-down view from its focus.
pub fn top_down_distance(view: &TopDownView, zoom: f32) -> f32 {
    view.min_distance + (view.max_distance - view.min_distance) * zoom.clamp(0.0, 1.0)
}

/// Screen-edge scrolling: with the cursor at `cursor` (pixels from the top
/// left) in a window of `size`, the pan direction (x right, y forward), each
/// in -1..1 and growing towards the edge, inside bands `edge` (fraction of the
/// smaller side) wide. Zero outside the window.
pub fn edge_scroll(cursor: Vec2, size: Vec2, edge: f32) -> Vec2 {
    if size.min_element() <= 0.0 || cursor.x < 0.0 || cursor.y < 0.0 || cursor.x > size.x || cursor.y > size.y {
        return Vec2::ZERO;
    }
    let band = (size.min_element() * edge.clamp(0.0, 0.5)).max(1.0);
    let ramp = |low_distance: f32, high_distance: f32| {
        if low_distance < band {
            -(1.0 - low_distance / band)
        } else if high_distance < band {
            1.0 - high_distance / band
        } else {
            0.0
        }
    };
    // The top of the window is forward.
    Vec2::new(ramp(cursor.x, size.x - cursor.x), -ramp(cursor.y, size.y - cursor.y))
}

/// The yaw `current` moved towards `target` by `t`, the short way round (degrees).
fn lerp_degrees(current: f32, target: f32, t: f32) -> f32 {
    let delta = (target - current + 180.0).rem_euclid(360.0) - 180.0;
    current + delta * t
}

/// Forward and right on the ground for a yaw in degrees.
fn ground_axes(yaw_degrees: f32) -> (Vec3, Vec3) {
    let (sin, cos) = yaw_degrees.to_radians().sin_cos();
    (Vec3::new(cos, sin, 0.0), Vec3::new(-sin, cos, 0.0))
}

// ---- systems ------------------------------------------------------------------

/// The top-down contexts are on only while a camera needs them and the
/// player's controls are on.
fn activate_contexts(controls: Res<PlayerControls>, cameras: Query<(&Cameraman, &Camera)>, map: Option<ResMut<InputMap>>) {
    let Some(mut map) = map else { return };
    let active: Vec<&Cameraman> = cameras.iter().filter(|(_, camera)| camera.is_active && controls.active()).map(|(cameraman, _)| cameraman).collect();
    let top_down = active.iter().any(|cameraman| cameraman.mode.is_top_down());
    let pan = active.iter().any(|cameraman| cameraman.pans());
    if map.is_context_active(CONTEXT) != top_down {
        map.set_context_active(CONTEXT, top_down);
    }
    if map.is_context_active(PAN_CONTEXT) != pan {
        map.set_context_active(PAN_CONTEXT, pan);
    }
}

fn apply_commands(mut commands: MessageReader<CameramanCommand>, mut cameras: Query<(Entity, &mut Cameraman, &mut CameramanRig)>) {
    for command in commands.read() {
        for (entity, mut cameraman, mut rig) in &mut cameras {
            if command.camera.is_none_or(|camera| camera == entity) {
                apply_action(&mut cameraman, &mut rig, &command.action);
            }
        }
    }
}

/// Mouse, wheel and keys change the live fields of the current view.
fn camera_input(
    time: Res<Time>,
    inputs: LocalInput,
    freed: Res<FreedCursor>,
    controls: Res<PlayerControls>,
    window: Query<&Window, With<PrimaryWindow>>,
    mut cameras: Query<(&mut Cameraman, &Camera, Option<&PlayerView>)>,
) {
    let dt = time.delta_secs();
    let window = window.single().ok().filter(|window| window.focused);
    for (mut cameraman, camera, player) in &mut cameras {
        if !camera.is_active {
            continue;
        }
        let input = inputs.of(player);
        if cameraman.mode == CameraMode::ThirdPerson {
            // The mouse was let go: the stick still turns.
            let mouse = if freed.0 { Vec2::ZERO } else { input.axis2d(crate::character::actions::LOOK) };
            let zoom = if freed.0 { 0.0 } else { input.value(crate::character::actions::ZOOM) };
            let stick = crate::character::stick_turn(input) * cameraman.third_person.stick_speed_degrees * dt;
            let turn = mouse * cameraman.third_person.sensitivity.to_degrees() + stick;
            if turn != Vec2::ZERO {
                let view = &mut cameraman.third_person;
                view.yaw_degrees = (view.yaw_degrees + turn.x).rem_euclid(360.0);
                let (low, high) = (view.min_pitch_degrees.max(-89.0), view.max_pitch_degrees.min(89.0));
                view.pitch_degrees = (view.pitch_degrees + turn.y).clamp(low.min(high), high);
            }
            if zoom != 0.0 {
                let view = &mut cameraman.third_person;
                let factor = (1.0 - view.zoom_step * zoom.signum()).max(0.1);
                let (near, far) = (view.min_arm_length.max(0.1), view.max_arm_length);
                view.arm_length = (view.arm_length * factor).clamp(near, far.max(near));
            }
            continue;
        }
        let pans = cameraman.pans();
        let mut turn = input.value(actions::ROTATE) * cameraman.top_down.rotate_speed_degrees * dt;
        if input.pressed(actions::ORBIT) {
            turn += input.axis2d(actions::DRAG).x * cameraman.top_down.drag_sensitivity;
        }
        if turn != 0.0 {
            let view = &mut cameraman.top_down;
            view.yaw_degrees = (view.yaw_degrees + turn).rem_euclid(360.0);
        }
        let zoom = input.value(actions::ZOOM);
        if zoom != 0.0 {
            let view = &mut cameraman.top_down;
            view.zoom = (view.zoom - view.zoom_step * zoom.signum()).clamp(0.0, 1.0);
        }
        if pans {
            let mut wish = input.axis2d(actions::PAN);
            if let Some(window) = window.filter(|_| cameraman.top_down.edge_scroll && controls.active())
                && let Some(cursor) = window.cursor_position()
            {
                // In a divided window, the edges of their own part.
                let (at, size) = player.map_or((cursor, window.size()), |view| (cursor - view.area.min, view.area.size()));
                wish += edge_scroll(at, size, cameraman.top_down.edge_size);
            }
            let wish = wish.clamp_length_max(1.0);
            if wish != Vec2::ZERO {
                let view = &mut cameraman.top_down;
                let (forward, right) = ground_axes(view.yaw_degrees);
                let speed = view.pan_speed * top_down_distance(view, view.zoom) / 20.0;
                view.focus += (forward * wish.y + right * wish.x) * speed * dt;
            }
        }
        if cameraman.top_down.use_bounds {
            let view = &cameraman.top_down;
            let (low, high) = (view.bounds_min.min(view.bounds_max), view.bounds_max.max(view.bounds_min));
            let clamped = ground(view.focus).clamp(low, high);
            if clamped != ground(view.focus) {
                let height = view.focus.z;
                cameraman.top_down.focus = over_ground(clamped, height);
            }
        }
    }
}

type Players<'w, 's> = Query<
    'w,
    's,
    (Entity, Has<ThirdPersonController>, Has<FirstPersonController>),
    Or<(With<ThirdPersonController>, With<FirstPersonController>, With<PlayerPawn>)>,
>;

/// The entity a Cameraman follows: the one chosen by a command, else the one
/// named in `target`, else the character of the player whose camera it is.
fn resolve_target(
    cameraman: &Cameraman,
    rig: &mut CameramanRig,
    view: Option<&PlayerView>,
    names: &Query<(Entity, &Name)>,
    players: &Players,
    pawns: &LocalPawns,
) -> Option<Entity> {
    let named = |name: &str| names.iter().find(|(_, n)| n.as_str() == name).map(|(entity, _)| entity);
    let spec = match &rig.target_override {
        Some(TargetChoice::Entity(entity)) => return Some(*entity),
        Some(TargetChoice::Named(name)) => name.clone(),
        None => cameraman.target.clone(),
    };
    if spec.is_empty() {
        // Not remembered: a character is given to its player after it appears.
        let candidates = players.iter().filter(|(entity, ..)| pawns.seen_by(view, *entity));
        return candidates.max_by_key(|(entity, third, first)| (*third, *first, std::cmp::Reverse(*entity))).map(|(entity, ..)| entity);
    }
    if let Some((cached, entity)) = &rig.resolved
        && *cached == spec
        && names.get(*entity).is_ok_and(|(_, name)| name.as_str() == spec)
    {
        return Some(*entity);
    }
    let found = named(&spec);
    rig.resolved = found.map(|entity| (spec, entity));
    found
}

/// Where an entity is drawn: its own transform for a root entity (it may hold
/// the in-between position of a character right now), the last propagated
/// one for a child.
fn drawn_position(transform: &Transform, global: &GlobalTransform, parent: Option<&ChildOf>) -> Vec3 {
    if parent.is_some() { global.translation() } else { transform.translation }
}

/// Who gets a character at a [`PlayerStart`] looks where that does, at the beginning and
/// every time they come back. In a level without one the camera stays as the level has it.
#[allow(clippy::type_complexity)]
fn face_the_start(
    starts: Query<(), With<PlayerStart>>,
    pawns: LocalPawns,
    places: Query<&Transform, (With<PlayerPawn>, Without<Camera3d>)>,
    mut cameras: Query<(Entity, Option<&mut Cameraman>, &mut Transform, Option<&PlayerView>), (With<Camera3d>, Or<(With<Cameraman>, With<FirstPersonCamera>)>)>,
    mut seen: Local<bevy::ecs::entity::EntityHashMap<Entity>>,
) {
    if starts.is_empty() {
        return;
    }
    for (camera, cameraman, mut transform, view) in &mut cameras {
        let Some(pawn) = view.map_or_else(|| pawns.first(), |view| pawns.of(view.player)) else { continue };
        let Ok(place) = places.get(pawn) else { continue };
        if seen.insert(camera, pawn) == Some(pawn) {
            continue;
        }
        let front = front(place.rotation);
        match cameraman {
            Some(mut cameraman) if cameraman.mode == CameraMode::ThirdPerson => {
                cameraman.third_person.yaw_degrees = front.y.atan2(front.x).to_degrees().rem_euclid(360.0);
            }
            Some(_) => {}
            None => transform.rotation = look(front),
        }
    }
    seen.retain(|camera, _| cameras.contains(*camera));
}

/// The pose of every Cameraman: its view, the collision probe, the lags and
/// the blend of a transition.
#[allow(clippy::type_complexity)]
fn place_cameras(
    time: Res<Time>,
    physics: PhysicsQuery,
    names: Query<(Entity, &Name)>,
    (players, pawns, characters): (Players, LocalPawns, Query<Entity, With<CharacterController>>),
    targets: Query<(&Transform, &GlobalTransform, Option<&ChildOf>), Without<Cameraman>>,
    mut cameras: Query<(&mut Cameraman, &mut CameramanRig, &mut Transform, Option<&mut Projection>, Option<&PlayerView>)>,
) {
    let dt = time.delta_secs();
    // Who walks behind the player is not a wall.
    let walking: Vec<Entity> = characters.iter().collect();
    for (mut cameraman, mut rig, mut transform, projection, view) in &mut cameras {
        let target = resolve_target(&cameraman, &mut rig, view, &names, &players, &pawns);
        rig.target = target;
        let target_position = target.and_then(|entity| targets.get(entity).ok()).map(|(t, g, p)| drawn_position(t, g, p));
        let fov = match projection.as_deref() {
            Some(Projection::Perspective(perspective)) => perspective.fov,
            _ => 45f32.to_radians(),
        };
        let current = rig.pose.unwrap_or(Pose { translation: transform.translation, rotation: transform.rotation, fov });

        // A new mode or target: blend from where the camera is.
        let key = (cameraman.mode, target);
        let applied = rig.applied;
        match applied {
            None => rig.reset_views(),
            Some(previous) if previous != key => {
                let seconds = rig.next_blend_seconds.take().unwrap_or(cameraman.transition_seconds);
                rig.blend = (seconds > 0.0).then_some(Blend { from: current, elapsed: 0.0, duration: seconds, turn: BlendTurn::default() });
                if previous.0 != cameraman.mode {
                    // The new view starts facing where the camera faces.
                    let yaw = angles_of(current.rotation).0.to_degrees().rem_euclid(360.0);
                    let mode = cameraman.mode;
                    match mode {
                        CameraMode::ThirdPerson => cameraman.third_person.yaw_degrees = yaw,
                        _ if !previous.0.is_top_down() => {
                            cameraman.top_down.yaw_degrees = yaw;
                            if !cameraman.top_down.follow_target
                                && let Some(position) = target_position
                            {
                                cameraman.top_down.focus = position;
                            }
                        }
                        _ => {}
                    }
                    rig.reset_views();
                }
            }
            _ => {}
        }
        rig.applied = Some(key);
        rig.next_blend_seconds = None;
        // Following turned off: the free camera starts where it was looking.
        let follows = cameraman.top_down.follow_target;
        if rig.followed == Some(true)
            && !follows
            && cameraman.mode.is_top_down()
            && let Some(focus) = rig.focus
        {
            cameraman.top_down.focus = focus;
        }
        rig.followed = Some(follows);

        let desired = match cameraman.mode {
            CameraMode::ThirdPerson => match target_position {
                Some(position) => third_person_pose(&cameraman.third_person, &mut rig, position, target.into_iter().chain(walking.iter().copied()), &physics, dt),
                None => current,
            },
            _ => {
                let view = &cameraman.top_down;
                let goal = match (view.follow_target, target_position) {
                    (true, Some(position)) => position,
                    _ => view.focus,
                };
                let t = approach(view.smoothing, dt);
                let focus = rig.focus.map_or(goal, |focus| focus.lerp(goal, t));
                let zoom = rig.zoom.map_or(view.zoom, |zoom| zoom + (view.zoom - zoom) * t);
                let yaw = rig.yaw.map_or(view.yaw_degrees, |yaw| lerp_degrees(yaw, view.yaw_degrees, t));
                (rig.focus, rig.zoom, rig.yaw) = (Some(focus), Some(zoom), Some(yaw));
                top_down_pose(view, focus, yaw, zoom)
            }
        };

        let blend = rig.blend;
        let pose = match blend {
            Some(mut blend) => {
                blend.elapsed += dt;
                let t = blend.elapsed / blend.duration.max(1e-6);
                let pose = if t < 1.0 { blend_pose(blend.from, desired, cameraman.transition_curve.at(t), &mut blend.turn) } else { desired };
                rig.blend = (t < 1.0).then_some(blend);
                pose
            }
            None => desired,
        };
        rig.pose = Some(pose);
        if transform.translation != pose.translation || transform.rotation != pose.rotation {
            transform.translation = pose.translation;
            transform.rotation = pose.rotation;
        }
        if let Some(mut projection) = projection
            && let Projection::Perspective(perspective) = projection.as_ref()
            && (perspective.fov - pose.fov).abs() > 1e-5
            && let Projection::Perspective(perspective) = projection.as_mut()
        {
            perspective.fov = pose.fov;
        }
    }
}

/// Third Person: lagged pivot, lagged arm rotation, smoothed zoom, collision.
fn third_person_pose(
    view: &ThirdPersonView,
    rig: &mut CameramanRig,
    target_position: Vec3,
    seen_through: impl Iterator<Item = Entity>,
    physics: &PhysicsQuery,
    dt: f32,
) -> Pose {
    let pivot_now = target_position + view.target_offset;
    let pivot = rig.pivot.map_or(pivot_now, |pivot| lag_position(pivot, pivot_now, view.position_lag_speed, dt, view.max_lag_distance));
    let (low, high) = (view.min_pitch_degrees.max(-89.0), view.max_pitch_degrees.min(89.0));
    let pitch = view.pitch_degrees.clamp(low.min(high), high);
    let aimed = look_angles(view.yaw_degrees.to_radians(), pitch.to_radians());
    let rotation = rig.arm_rotation.map_or(aimed, |rotation| lag_rotation(rotation, aimed, view.rotation_lag_speed, dt));
    let zoom = rig.arm_zoom.map_or(view.arm_length, |zoom| zoom + (view.arm_length - zoom) * approach(ZOOM_SPEED, dt));
    let end = arm_end(pivot, rotation, zoom, view.socket_offset);
    let offset = end - pivot;
    let wanted = offset.length();
    let hit = match Dir3::new(offset) {
        Ok(direction) if view.collide => {
            let filter = QueryFilter::excluding(seen_through).without_sensors();
            let probe = Collider::Sphere { radius: view.probe_radius.max(0.01) };
            physics.shape_cast(&probe, pivot, Quat::IDENTITY, direction, wanted, &filter).map(|hit| hit.distance)
        }
        _ => None,
    };
    let length = arm_after_probe(rig.arm_length.unwrap_or(wanted), wanted, hit, view.collision_recovery_speed, dt);
    (rig.pivot, rig.arm_rotation, rig.arm_zoom, rig.arm_length) = (Some(pivot), Some(rotation), Some(zoom), Some(length));
    let translation = if wanted > 1e-4 { pivot + offset / wanted * length } else { end };
    Pose { translation, rotation, fov: view.fov_degrees.to_radians() }
}

/// How fast the arm follows the wheel (1/s).
const ZOOM_SPEED: f32 = 12.0;

/// The ring shown where the player clicked.
#[derive(Component, Debug)]
pub struct ClickMarker {
    age: f32,
    /// Seconds since it started fading, once the walk ended.
    fading: Option<f32>,
}

#[derive(Resource)]
struct MarkerMesh(Handle<Mesh>);

/// Point and Click: clicks become destinations, the target walks there.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn point_and_click(
    mut commands: Commands,
    time: Res<Time>,
    inputs: LocalInput,
    physics: PhysicsQuery,
    navmesh: Option<Res<CurrentNavMesh>>,
    window: Query<&Window, With<PrimaryWindow>>,
    mut cameras: Query<(&Cameraman, &mut CameramanRig, &Camera, &GlobalTransform, Option<&PlayerView>)>,
    mut movers: Query<
        (&mut Transform, Option<&mut CharacterInput>, Option<&CharacterState>, Option<&ThirdPersonController>),
        (Without<Cameraman>, Without<ClickMarker>),
    >,
    mut markers: Query<(&mut Transform, &mut ClickMarker, &mut Visibility), Without<Cameraman>>,
    mut assets: (Option<ResMut<Assets<Mesh>>>, Option<ResMut<Assets<StandardMaterial>>>, Option<Res<MarkerMesh>>),
) {
    let dt = time.delta_secs();
    let cursor = window.single().ok().and_then(Window::cursor_position);
    for (cameraman, mut rig, camera, camera_global, view) in &mut cameras {
        let settings = &cameraman.point_and_click;
        if cameraman.mode != CameraMode::PointAndClick {
            rig.clicks.clear();
            rig.goto = None;
            rig.steer = Vec2::ZERO;
            if let Some(walk) = rig.walk.take()
                && let Ok((_, Some(mut character), ..)) = movers.get_mut(walk.mover)
            {
                character.velocity = Vec3::ZERO;
            }
            fade_marker(&mut rig, &mut markers);
            continue;
        }
        rig.steer = Vec2::ZERO;
        let Some(mover) = rig.target else { continue };

        // New destinations: the last click (or point) of the frame wins.
        let mut screens = std::mem::take(&mut rig.clicks);
        if camera.is_active
            && inputs.of(view).just_pressed(actions::CLICK)
            && let Some(cursor) = cursor.and_then(|cursor| view.map_or(Some(cursor), |view| view.point(camera, cursor)))
        {
            screens.push(cursor);
        }
        let mut destination = rig.goto.take();
        for screen in screens {
            let Ok(ray) = camera.viewport_to_world(camera_global, screen) else { continue };
            let filter = QueryFilter::excluding([mover]).without_sensors();
            if let Some(hit) = physics.raycast(ray.origin, ray.direction, CLICK_DISTANCE, &filter) {
                destination = Some(hit.point);
            }
        }
        if let Some(destination) = destination
            && let Ok((transform, ..)) = movers.get(mover)
        {
            let from = transform.translation;
            let path = navmesh.as_ref().filter(|_| settings.use_navmesh).and_then(|mesh| mesh.0.find_path(from, destination));
            let points = path.filter(|points| points.len() >= 2).unwrap_or_else(|| vec![from, destination]);
            rig.walk = Some(Walk { mover, destination, points, next: 1, stuck_secs: 0.0 });
            if settings.marker {
                show_marker(&mut commands, &mut rig, &mut markers, &mut assets, destination, settings.marker_color);
            }
        }

        // The walk.
        let Ok((mut transform, mut character, state, controller)) = movers.get_mut(mover) else {
            rig.walk = None;
            continue;
        };
        let mut velocity = Vec3::ZERO;
        let mut ended = false;
        if let Some(walk) = rig.walk.as_mut().filter(|walk| walk.mover == mover) {
            let (step, done) = steer(walk, transform.translation, settings, dt);
            velocity = step;
            ended = done;
            // Blocked by an obstacle: it gives up.
            if let Some(state) = state
                && !ended
            {
                let moving = ground(state.velocity).length() > settings.move_speed * 0.25;
                walk.stuck_secs = if moving { 0.0 } else { walk.stuck_secs + dt };
                ended = walk.stuck_secs > settings.stuck_seconds.max(0.05);
            }
        } else if rig.walk.is_some() {
            ended = true;
        }
        if ended {
            rig.walk = None;
            velocity = Vec3::ZERO;
            fade_marker(&mut rig, &mut markers);
        }
        // It goes the way of the keys: through the input of the player.
        if controller.is_some() {
            rig.steer = ground(velocity);
            continue;
        }
        if velocity.length_squared() > 1e-6 {
            let rate = 12.0;
            transform.rotation = transform.rotation.slerp(facing(velocity), approach(rate, dt));
        }
        match character.as_mut() {
            Some(character) => {
                if character.velocity != velocity {
                    character.velocity = velocity;
                }
            }
            None => transform.translation += velocity * dt,
        }
    }
}

/// How far a click can reach, in m.
const CLICK_DISTANCE: f32 = 5000.0;

/// The velocity along a walk from `here`, and whether it arrived.
fn steer(walk: &mut Walk, here: Vec3, settings: &PointAndClickSettings, dt: f32) -> (Vec3, bool) {
    let last = walk.points.len().saturating_sub(1);
    while walk.next < last && ground(walk.points[walk.next] - here).length() < 0.15 {
        walk.next += 1;
    }
    let Some(target) = walk.points.get(walk.next.min(last)) else { return (Vec3::ZERO, true) };
    let to = ground(*target - here);
    if walk.next >= last && to.length() <= settings.arrive_distance.max(0.01) {
        return (Vec3::ZERO, true);
    }
    // Slows down on the last stretch so as not to overshoot.
    let speed = if walk.next >= last { settings.move_speed.min(to.length() / dt.max(1e-3)) } else { settings.move_speed };
    (over_ground(to.normalize_or_zero(), 0.0) * speed.max(0.0), false)
}

fn show_marker(
    commands: &mut Commands,
    rig: &mut CameramanRig,
    markers: &mut Query<(&mut Transform, &mut ClickMarker, &mut Visibility), Without<Cameraman>>,
    assets: &mut (Option<ResMut<Assets<Mesh>>>, Option<ResMut<Assets<StandardMaterial>>>, Option<Res<MarkerMesh>>),
    at: Vec3,
    color: Color,
) {
    let place = Transform::from_translation(at + UP * 0.03);
    if let Some(entity) = rig.marker
        && let Ok((mut transform, mut marker, mut visibility)) = markers.get_mut(entity)
    {
        *transform = place;
        *marker = ClickMarker { age: 0.0, fading: None };
        *visibility = Visibility::Inherited;
        return;
    }
    let (Some(meshes), Some(materials)) = (assets.0.as_mut(), assets.1.as_mut()) else { return };
    let mesh = match &assets.2 {
        Some(mesh) => mesh.0.clone(),
        None => {
            // Lies on the ground (XY) facing up.
            let mesh = meshes.add(Annulus::new(0.28, 0.4));
            commands.insert_resource(MarkerMesh(mesh.clone()));
            mesh
        }
    };
    let material = materials.add(StandardMaterial {
        base_color: color,
        emissive: color.to_linear() * 2.0,
        unlit: true,
        cull_mode: None,
        ..default()
    });
    let entity = commands
        .spawn((place, ClickMarker { age: 0.0, fading: None }, Mesh3d(mesh), MeshMaterial3d(material), NavMeshIgnore))
        .id();
    rig.marker = Some(entity);
}

fn fade_marker(rig: &mut CameramanRig, markers: &mut Query<(&mut Transform, &mut ClickMarker, &mut Visibility), Without<Cameraman>>) {
    if let Some(entity) = rig.marker
        && let Ok((_, mut marker, _)) = markers.get_mut(entity)
        && marker.fading.is_none()
    {
        marker.fading = Some(0.0);
    }
}

/// The ring pulses when it appears and shrinks away when the walk ends.
fn animate_markers(time: Res<Time>, mut markers: Query<(&mut Transform, &mut ClickMarker, &mut Visibility)>) {
    let dt = time.delta_secs();
    for (mut transform, mut marker, mut visibility) in &mut markers {
        if *visibility == Visibility::Hidden {
            continue;
        }
        marker.age += dt;
        let pulse = 1.0 + 0.35 * (1.0 - (marker.age / 0.25).min(1.0));
        let fade = match marker.fading.as_mut() {
            Some(fading) => {
                *fading += dt;
                1.0 - (*fading / 0.3).min(1.0)
            }
            None => 1.0,
        };
        transform.scale = Vec3::splat(pulse * fade);
        if fade <= 0.0 {
            *visibility = Visibility::Hidden;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_axes::{FORWARD, RIGHT};

    fn initializes<M>(system: impl IntoSystem<(), (), M>) {
        IntoSystem::into_system(system).initialize(&mut World::new());
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        initializes(activate_contexts);
        initializes(apply_commands);
        initializes(camera_input);
        initializes(place_cameras);
        initializes(point_and_click);
        initializes(animate_markers);
    }

    #[test]
    fn the_probe_brings_the_arm_in_at_once_and_lets_it_out_slowly() {
        // An obstacle at 1.5 m on a 4 m arm: in at once.
        assert_eq!(arm_after_probe(4.0, 4.0, Some(1.5), 6.0, 0.016), 1.5);
        // A hit beyond the arm changes nothing.
        assert_eq!(arm_after_probe(4.0, 4.0, Some(9.0), 6.0, 0.016), 4.0);
        // Free again: part of the way back each frame, never past the arm.
        let out = arm_after_probe(1.5, 4.0, None, 6.0, 0.1);
        assert!(out > 1.5 && out < 4.0, "{out}");
        let expected = 1.5 + 2.5 * (1.0 - (-0.6f32).exp());
        assert!((out - expected).abs() < 1e-5, "{out} vs {expected}");
        // Recovery 0: at once.
        assert_eq!(arm_after_probe(1.5, 4.0, None, 0.0, 0.1), 4.0);
        // A probe that starts inside a wall puts the camera on the pivot.
        assert_eq!(arm_after_probe(4.0, 4.0, Some(0.0), 6.0, 0.1), 0.0);
    }

    #[test]
    fn position_lag_trails_and_is_limited() {
        let target = Vec3::new(10.0, 0.0, 0.0);
        let lagged = lag_position(Vec3::ZERO, target, 10.0, 0.016, 0.0);
        assert!(lagged.x > 0.0 && lagged.x < 10.0, "{lagged}");
        // Never farther than max_distance behind.
        let limited = lag_position(Vec3::ZERO, target, 10.0, 0.016, 1.5);
        assert!((limited.distance(target) - 1.5).abs() < 1e-5, "{limited}");
        // Speed 0: no lag.
        assert_eq!(lag_position(Vec3::ZERO, target, 0.0, 0.016, 0.0), target);
        // Frame-rate independent: two half steps make one step.
        let half = lag_position(lag_position(Vec3::ZERO, target, 8.0, 0.01, 0.0), target, 8.0, 0.01, 0.0);
        let whole = lag_position(Vec3::ZERO, target, 8.0, 0.02, 0.0);
        assert!(half.distance(whole) < 1e-4, "{half} vs {whole}");
    }

    #[test]
    fn rotation_lag_turns_part_of_the_way() {
        let from = look_angles(0.0, 0.0);
        let to = look_angles(90f32.to_radians(), 0.0);
        let lagged = lag_rotation(from, to, 5.0, 0.05);
        let (yaw, _) = angles_of(lagged);
        assert!(yaw > 0.1 && yaw < 90f32.to_radians() - 0.1, "{}", yaw.to_degrees());
        assert!(lag_rotation(from, to, 0.0, 0.05).angle_between(to) < 1e-4);
    }

    #[test]
    fn the_arm_puts_the_camera_behind_and_over_the_shoulder() {
        let rotation = look_angles(0.0, 0.0);
        let end = arm_end(Vec3::new(0.0, 0.0, 1.0), rotation, 4.0, Vec3::new(0.0, 0.5, 0.2));
        assert!((end - Vec3::new(-4.0, 0.5, 1.2)).length() < 1e-5, "{end}");
    }

    #[test]
    fn transitions_ease_from_one_pose_to_the_other() {
        let curve = Cameraman::default().transition_curve;
        assert_eq!((curve.at(0.0), curve.at(1.0), curve.at(2.0)), (0.0, 1.0, 1.0));
        assert!(curve.at(0.1) < 0.1 && curve.at(0.9) > 0.9, "slow at both ends");
        let a = Pose { translation: Vec3::ZERO, rotation: look_angles(0.0, 0.0), fov: 0.5 };
        let b = Pose { translation: Vec3::new(0.0, 0.0, 10.0), rotation: look_angles(0.0, -1.2), fov: 1.0 };
        let middle = blend_pose(a, b, 0.5, &mut BlendTurn::default());
        assert!((middle.translation.z - 5.0).abs() < 1e-5 && (middle.fov - 0.75).abs() < 1e-6);
        let end = blend_pose(a, b, 1.0, &mut BlendTurn::default());
        assert_eq!(end.translation, b.translation);
        assert!(end.rotation.angle_between(b.rotation) < 1e-3);
    }

    #[test]
    fn the_horizon_stays_level_between_two_level_cameras() {
        let pose = |yaw: f32, pitch: f32, roll: f32| Pose { translation: Vec3::ZERO, rotation: look_angles(yaw, pitch) * Quat::from_rotation_z(roll), fov: 1.0 };
        let (a, b) = (pose(0.3, -0.7, 0.0), pose(2.9, -0.5, 0.0));
        for step in 0..=20 {
            let pose = blend_pose(a, b, step as f32 / 20.0 * 1.2, &mut BlendTurn::default());
            assert!(look_right(pose.rotation).z.abs() < 1e-4, "level at {step}");
        }
        // A lean of its own is reached little by little.
        let leaning = blend_pose(a, pose(2.9, -0.5, 0.4), 0.5, &mut BlendTurn::default());
        let (yaw, pitch) = angles_of(leaning.rotation);
        assert!((lean(leaning.rotation, yaw, pitch) - 0.2).abs() < 1e-3);
        // Straight down is an end like the others.
        let down = pose(1.0, -std::f32::consts::FRAC_PI_2, 0.0);
        assert!(blend_pose(a, down, 1.0, &mut BlendTurn::default()).rotation.angle_between(down.rotation) < 2e-3);
    }

    #[test]
    fn a_turn_does_not_change_sides_half_way() {
        let look = |yaw: f32| Pose { translation: Vec3::ZERO, rotation: look_angles(yaw, 0.0), fov: 1.0 };
        let (mut turn, mut last) = (BlendTurn::default(), look(0.0).rotation);
        // The other camera turns past the opposite direction during the blend.
        for step in 0..=100 {
            let t = step as f32 / 100.0;
            let now = blend_pose(look(0.0), look(3.0 + 0.4 * t), t, &mut turn).rotation;
            assert!(now.angle_between(last) < 0.06, "a jump at {t}");
            last = now;
        }
    }

    #[test]
    fn top_down_zoom_moves_along_the_height_and_pitch_curve() {
        let view = TopDownView::default();
        let near = top_down_pose(&view, Vec3::ZERO, 0.0, 0.0);
        let far = top_down_pose(&view, Vec3::ZERO, 0.0, 1.0);
        assert!((near.translation.length() - view.min_distance).abs() < 1e-4);
        assert!((far.translation.length() - view.max_distance).abs() < 1e-3);
        let (_, near_pitch) = angles_of(near.rotation);
        let (_, far_pitch) = angles_of(far.rotation);
        assert!((near_pitch.to_degrees() - view.near_pitch_degrees).abs() < 0.01);
        assert!((far_pitch.to_degrees() - view.far_pitch_degrees).abs() < 0.01);
        // Behind the focus (yaw 0 looks along +X) and above it.
        assert!(near.translation.x < 0.0 && near.translation.z > 0.0 && near.translation.y.abs() < 1e-4);
        assert!(look_direction(near.rotation).dot(FORWARD) > 0.0);
    }

    #[test]
    fn edge_scroll_pans_towards_the_edge_under_the_mouse() {
        let size = Vec2::new(1000.0, 500.0);
        // In the middle: nothing.
        assert_eq!(edge_scroll(Vec2::new(500.0, 250.0), size, 0.02), Vec2::ZERO);
        // Band of 10 px: at the right edge, full right; half-way in, half.
        assert_eq!(edge_scroll(Vec2::new(1000.0, 250.0), size, 0.02), Vec2::new(1.0, 0.0));
        let half = edge_scroll(Vec2::new(995.0, 250.0), size, 0.02);
        assert!((half.x - 0.5).abs() < 1e-5 && half.y == 0.0, "{half}");
        // The top is forward, the left is left, corners do both.
        assert_eq!(edge_scroll(Vec2::new(500.0, 0.0), size, 0.02), Vec2::new(0.0, 1.0));
        assert_eq!(edge_scroll(Vec2::new(0.0, 500.0), size, 0.02), Vec2::new(-1.0, -1.0));
        // Outside the window: nothing.
        assert_eq!(edge_scroll(Vec2::new(-5.0, 250.0), size, 0.02), Vec2::ZERO);
    }

    #[test]
    fn modes_parse_from_every_spelling() {
        assert_eq!(CameraMode::parse("TopDown"), Some(CameraMode::TopDown));
        assert_eq!(CameraMode::parse("point_and_click"), Some(CameraMode::PointAndClick));
        assert_eq!(CameraMode::parse("Third Person"), Some(CameraMode::ThirdPerson));
        assert_eq!(CameraMode::parse("orbit"), None);
        for mode in [CameraMode::ThirdPerson, CameraMode::TopDown, CameraMode::PointAndClick] {
            assert_eq!(CameraMode::parse(mode.name()), Some(mode));
        }
    }

    /// A game with real physics, one fixed step of 1/60 s per update.
    fn game() -> App {
        use bevy::time::TimeUpdateStrategy;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin, bevy::input::InputPlugin, TransformPlugin))
            .add_plugins(oxide_physics::OxidePhysicsPlugin)
            .insert_resource(Time::<Fixed>::from_hz(60.0))
            .insert_resource(TimeUpdateStrategy::ManualDuration(std::time::Duration::from_secs_f64(1.0 / 60.0)))
            .init_state::<GameState>()
            .add_plugins((crate::input::plugin, crate::player::plugin))
            .configure_sets(Update, crate::flow::GameplaySystems.run_if(in_state(GameState::Playing)))
            .add_plugins((crate::character::plugin, plugin));
        app.world_mut().resource_mut::<NextState<GameState>>().set(GameState::Playing);
        app.world_mut().spawn((oxide_physics::RigidBody::Static, Collider::Cuboid { size: Vec3::new(40.0, 40.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5)));
        app.update();
        app
    }

    fn player(app: &mut App) -> Entity {
        app.world_mut().spawn((ThirdPersonController::default(), Name::new("Player"), Transform::from_xyz(0.0, 0.0, 0.9))).id()
    }

    fn wall(app: &mut App, at: Vec3, size: Vec3) {
        app.world_mut().spawn((oxide_physics::RigidBody::Static, Collider::Cuboid { size }, Transform::from_translation(at)));
    }

    fn steps(app: &mut App, n: usize) {
        for _ in 0..n {
            app.update();
        }
    }

    fn level_view() -> Cameraman {
        Cameraman { third_person: ThirdPersonView { pitch_degrees: 0.0, position_lag_speed: 0.0, ..default() }, ..default() }
    }

    #[test]
    fn the_spring_arm_stops_at_a_wall() {
        let mut app = game();
        player(&mut app);
        let camera = app.world_mut().spawn(level_view()).id();
        steps(&mut app, 10);
        let free = app.world().get::<CameramanRig>(camera).unwrap().arm_length().unwrap();
        assert!((free - 4.0).abs() < 0.05, "a free arm is as long as asked: {free}");
        // A wall between the camera (4 m behind, on -X) and the player.
        wall(&mut app, Vec3::new(-2.0, 0.0, 2.0), Vec3::new(0.5, 8.0, 4.0));
        steps(&mut app, 3);
        let rig = app.world().get::<CameramanRig>(camera).unwrap();
        let arm = rig.arm_length().unwrap();
        let at = app.world().get::<Transform>(camera).unwrap().translation;
        // The wall's face is at x = -1.75; the probe keeps 0.15 m from it.
        assert!(arm < 1.75 && at.x > -1.75 + 0.1, "in front of the wall: arm {arm}, camera {at}");
        // The wall goes: the arm goes back out, smoothly.
        let walls: Vec<Entity> = app.world_mut().query_filtered::<Entity, (With<Collider>, Without<ThirdPersonController>)>().iter(app.world()).collect();
        let wall = *walls.iter().max_by_key(|entity| entity.index()).unwrap();
        app.world_mut().despawn(wall);
        steps(&mut app, 2);
        let between = app.world().get::<CameramanRig>(camera).unwrap().arm_length().unwrap();
        assert!(between > arm && between < 4.0, "on its way out: {between}");
        steps(&mut app, 120);
        let back = app.world().get::<CameramanRig>(camera).unwrap().arm_length().unwrap();
        assert!((back - 4.0).abs() < 0.05, "out again: {back}");
    }

    #[test]
    fn a_mode_change_blends_into_the_new_view() {
        let mut app = game();
        player(&mut app);
        let camera = app.world_mut().spawn(Cameraman { transition_seconds: 0.5, ..level_view() }).id();
        steps(&mut app, 5);
        let behind = app.world().get::<Transform>(camera).unwrap().translation;
        app.world_mut().write_message(CameramanCommand::mode(CameraMode::TopDown));
        steps(&mut app, 2);
        let rig = app.world().get::<CameramanRig>(camera).unwrap();
        let progress = rig.blend_progress().expect("blending");
        assert!(progress > 0.0 && progress < 0.2, "{progress}");
        assert!(app.world().resource::<InputMap>().is_context_active(CONTEXT));
        assert!(!app.world().resource::<InputMap>().is_context_active(PAN_CONTEXT), "it follows the player: no pan");
        steps(&mut app, 12);
        let middle = app.world().get::<Transform>(camera).unwrap().translation;
        assert!(middle.z > behind.z + 0.5, "rising: {behind} -> {middle}");
        steps(&mut app, 30);
        let player_at = app.world_mut().query_filtered::<&Transform, With<ThirdPersonController>>().single(app.world()).unwrap().translation;
        let world = app.world();
        let (cameraman, rig) = (world.get::<Cameraman>(camera).unwrap(), world.get::<CameramanRig>(camera).unwrap());
        assert!(rig.blend_progress().is_none(), "the blend is over");
        // It lands on the top-down view of the player, facing the same way.
        let wanted = top_down_pose(&cameraman.top_down, player_at, cameraman.top_down.yaw_degrees, cameraman.top_down.zoom);
        let at = world.get::<Transform>(camera).unwrap();
        assert!(at.translation.distance(wanted.translation) < 0.05, "{} vs {}", at.translation, wanted.translation);
        assert!(cameraman.top_down.yaw_degrees.abs() < 0.5 || (cameraman.top_down.yaw_degrees - 360.0).abs() < 0.5);
    }

    #[test]
    fn a_free_top_down_camera_pans_with_the_keys() {
        let mut app = game();
        player(&mut app);
        let view = TopDownView { follow_target: false, smoothing: 0.0, ..default() };
        let camera = app.world_mut().spawn(Cameraman { mode: CameraMode::TopDown, top_down: view, ..default() }).id();
        steps(&mut app, 2);
        assert!(app.world().resource::<InputMap>().is_context_active(PAN_CONTEXT));
        app.world_mut().resource_mut::<crate::input::InjectedInput>().hold(actions::PAN, Vec2::Y);
        steps(&mut app, 30);
        let focus = app.world().get::<Cameraman>(camera).unwrap().top_down.focus;
        // Yaw 0: forward is +X; half a second at the default speed and zoom.
        let distance = top_down_distance(&TopDownView::default(), 0.4);
        let expected = 18.0 * distance / 20.0 * 0.5;
        assert!((focus.x - expected).abs() < 0.5 && focus.y.abs() < 1e-3, "{focus} vs {expected}");
    }

    #[test]
    fn turning_follow_off_keeps_the_view() {
        let mut app = game();
        player(&mut app);
        let view = TopDownView { focus: Vec3::new(30.0, 30.0, 0.0), ..default() };
        let camera = app.world_mut().spawn(Cameraman { mode: CameraMode::TopDown, top_down: view, ..default() }).id();
        steps(&mut app, 5);
        let before = app.world().get::<Transform>(camera).unwrap().translation;
        app.world_mut().get_mut::<Cameraman>(camera).unwrap().top_down.follow_target = false;
        steps(&mut app, 5);
        let after = app.world().get::<Transform>(camera).unwrap().translation;
        assert!(before.distance(after) < 0.05, "{before} -> {after}");
        let focus = app.world().get::<Cameraman>(camera).unwrap().top_down.focus;
        assert!(ground(focus).length() < 0.05, "the free focus starts on the player: {focus}");
    }

    #[test]
    fn point_and_click_walks_the_player_there() {
        let mut app = game();
        let player = player(&mut app);
        let camera = app.world_mut().spawn(Cameraman { mode: CameraMode::PointAndClick, ..default() }).id();
        steps(&mut app, 30);
        app.world_mut().write_message(CameramanCommand::move_to(Vec3::new(3.0, 1.0, 0.0)));
        steps(&mut app, 3);
        let rig = app.world().get::<CameramanRig>(camera).unwrap();
        assert_eq!(rig.destination(), Some(Vec3::new(3.0, 1.0, 0.0)));
        steps(&mut app, 120);
        let at = app.world().get::<Transform>(player).unwrap().translation;
        assert!(ground(at - Vec3::new(3.0, 1.0, 0.0)).length() < 0.3, "arrived: {at}");
        assert!(app.world().get::<CameramanRig>(camera).unwrap().destination().is_none());
        assert_eq!(app.world().get::<CharacterInput>(player).unwrap().velocity, Vec3::ZERO);
        // It faces where it walked.
        let facing = oxide_axes::front(app.world().get::<Transform>(player).unwrap().rotation);
        assert!(facing.dot(Vec3::new(3.0, 1.0, 0.0).normalize()) > 0.9, "{facing}");
    }

    #[test]
    fn without_a_navmesh_a_click_walk_stops_at_a_wall() {
        let mut app = game();
        let player = player(&mut app);
        let camera = app.world_mut().spawn(Cameraman { mode: CameraMode::PointAndClick, ..default() }).id();
        wall(&mut app, Vec3::new(2.0, 0.0, 1.0), Vec3::new(0.4, 6.0, 2.0));
        steps(&mut app, 30);
        app.world_mut().write_message(CameramanCommand::move_to(Vec3::new(5.0, 0.0, 0.0)));
        steps(&mut app, 180);
        let at = app.world().get::<Transform>(player).unwrap().translation;
        assert!(at.x < 1.8 && at.x > 1.0, "stopped at the wall: {at}");
        assert!(app.world().get::<CameramanRig>(camera).unwrap().destination().is_none(), "it gave up");
        assert_eq!(app.world().get::<CharacterInput>(player).unwrap().velocity, Vec3::ZERO);
    }

    #[test]
    fn the_target_can_be_named_or_chosen() {
        let mut app = game();
        player(&mut app);
        let other = app.world_mut().spawn((Name::new("Tower"), Transform::from_xyz(10.0, 0.0, 0.0))).id();
        let camera = app.world_mut().spawn(Cameraman { target: "Tower".into(), ..level_view() }).id();
        steps(&mut app, 2);
        assert_eq!(app.world().get::<CameramanRig>(camera).unwrap().target(), Some(other));
        app.world_mut().write_message(CameramanCommand::follow_named(""));
        steps(&mut app, 2);
        let rig = app.world().get::<CameramanRig>(camera).unwrap();
        assert_eq!(rig.target(), Some(other), "an empty name goes back to the component's own target");
        app.world_mut().get_mut::<Cameraman>(camera).unwrap().target.clear();
        steps(&mut app, 2);
        let player = app.world_mut().query_filtered::<Entity, With<ThirdPersonController>>().single(app.world()).unwrap();
        let rig = app.world().get::<CameramanRig>(camera).unwrap();
        assert_eq!(rig.target(), Some(player), "no name: the player");
        assert!(rig.blend_progress().is_some(), "a new target blends too");
    }

    #[test]
    fn a_walk_follows_its_points_and_stops_at_the_end() {
        let settings = PointAndClickSettings::default();
        let mut walk = Walk {
            mover: Entity::PLACEHOLDER,
            destination: Vec3::new(4.0, 4.0, 0.0),
            points: vec![Vec3::ZERO, Vec3::new(4.0, 0.0, 0.0), Vec3::new(4.0, 4.0, 0.0)],
            next: 1,
            stuck_secs: 0.0,
        };
        let (velocity, done) = steer(&mut walk, Vec3::ZERO, &settings, 0.016);
        assert!(!done && (velocity - FORWARD * settings.move_speed).length() < 1e-4, "{velocity}");
        // At the corner it turns right.
        let (velocity, done) = steer(&mut walk, Vec3::new(3.95, 0.0, 0.0), &settings, 0.016);
        assert!(!done && velocity.normalize().dot(RIGHT) > 0.99 && walk.next == 2, "{velocity}");
        // Near the end it slows down, then arrives.
        let (velocity, _) = steer(&mut walk, Vec3::new(4.0, 3.7, 0.0), &settings, 0.1);
        assert!(velocity.length() <= 3.0 + 1e-4, "{velocity}");
        assert!(steer(&mut walk, Vec3::new(4.0, 3.9, 0.0), &settings, 0.1).1);
    }
}
