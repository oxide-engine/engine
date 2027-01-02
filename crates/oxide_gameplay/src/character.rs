//! Ready-made player controllers, for first person and third
//! person games. They are components, so a level says who the player is
//! and the game code adds nothing:
//!
//! - [`FirstPersonController`] on the player (a [`CharacterController`]
//!   capsule) and [`FirstPersonCamera`] on a camera: WASD to walk, Shift to
//!   run, Space to jump, the mouse to look. The camera sits at the player's
//!   eyes.
//! - [`ThirdPersonController`] on the player and a
//!   [`Cameraman`](crate::cameraman::Cameraman) on a camera: the same keys,
//!   relative to the camera; the player turns towards where it walks. The
//!   Cameraman orbits it, or looks from above (`docs/cameraman.md`): in its
//!   top-down views the keys walk the player only while the camera follows
//!   it, and in Point and Click clicks walk it instead.
//!
//! A level with a player and none of these cameras is played through its own camera, which
//! follows the player until the game ends (one of an actor needs no camera placed for it).
//!
//! Movement is relative to where the camera looks. The keys are input
//! actions ([`actions`], context [`CONTEXT`]), so they can be rebound like any
//! other, work with a gamepad and can be injected (`oxide.input.inject`); the
//! context is active only while a level has one of these controllers, so
//! other games keep their keys. The controllers run in `FixedUpdate`
//! (only in a match) and, inside the editor, only during Play: each moves its
//! character with the [`PlayerInput`] of the player who controls it.
//! While they run they capture the mouse (in third person only while the
//! Cameraman orbits: from above the pointer stays); the editor frees it with
//! Shift+F1, a game running on its own with Esc (a click captures it again).

use bevy::math::DVec2;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use oxide_physics::{CharacterController, CharacterInput, CharacterPresentationSystems, CharacterState, Collider};
use oxide_axes::{UP, angles_of, facing, front, look, look_angles, over_ground};
use oxide_remote::editor::EditorState;

use crate::camera_rail::CameraRail;
use crate::cameraman::{CameraMode, Cameraman, CameramanRig, ThirdPersonView};
use crate::flow::{GameState, GameplaySystems};
use crate::input::{ActionDef, ActionKind, ActionState, Binding, InputAppExt, InputMap, InputSource};
use crate::player::{ControlledBy, LocalInput, LocalPawns, LocalPlayer, PlayerInput};
use crate::split_screen::{PlayerView, is_view_of};
use crate::view::GameView;

/// The input context of the controllers' actions.
pub const CONTEXT: &str = "character";

/// The actions the controllers read, with their default bindings.
pub mod actions {
    /// 2D: WASD, left stick (x is right, y is forward).
    pub const MOVE: &str = "character.move";
    /// 2D: the mouse, in pixels (y is up).
    pub const LOOK: &str = "character.look";
    /// 2D: the right stick, how fast to turn (-1..1).
    pub const LOOK_STICK: &str = "character.look_stick";
    /// Button: Shift, left stick press.
    pub const RUN: &str = "character.run";
    /// Button: Space, gamepad south.
    pub const JUMP: &str = "character.jump";
    /// 1D: the mouse wheel (third person; positive: closer).
    pub const ZOOM: &str = "character.zoom";
}

/// A first-person player: walks where its [`FirstPersonCamera`] looks.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(CharacterController, Collider = Collider::Capsule { radius: 0.4, height: 1.8 })]
pub struct FirstPersonController {
    /// Speed when walking, in m/s.
    pub walk_speed: f32,
    /// Speed with Shift held, in m/s.
    pub run_speed: f32,
    /// Upward speed of a jump, in m/s (0: no jumping).
    pub jump_speed: f32,
    /// Height of the eyes above the centre of the player, in m.
    pub eye_height: f32,
}

impl Default for FirstPersonController {
    fn default() -> Self {
        Self { walk_speed: 5.0, run_speed: 10.0, jump_speed: 6.0, eye_height: 0.7 }
    }
}

/// The camera of a first-person player: follows the [`FirstPersonController`] of its player
/// at its eyes and turns with the mouse, or the right stick of a gamepad.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Camera3d)]
pub struct FirstPersonCamera {
    /// Radians per pixel of mouse movement.
    pub sensitivity: f32,
    /// How fast the right stick turns it, in degrees per second.
    pub stick_speed_degrees: f32,
    /// How far it looks up and down, in degrees.
    pub max_pitch_degrees: f32,
}

impl Default for FirstPersonCamera {
    fn default() -> Self {
        Self { sensitivity: 0.002, stick_speed_degrees: 170.0, max_pitch_degrees: 85.0 }
    }
}

/// A third-person player: walks relative to its camera (a
/// [`Cameraman`]) and turns towards where it goes.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(CharacterController, Collider = Collider::Capsule { radius: 0.35, height: 1.8 })]
pub struct ThirdPersonController {
    /// Speed when walking, in m/s.
    pub walk_speed: f32,
    /// Speed with Shift held, in m/s.
    pub run_speed: f32,
    /// Upward speed of a jump, in m/s (0: no jumping).
    pub jump_speed: f32,
    /// How fast it turns towards where it walks (1/s).
    pub turn_rate: f32,
}

impl Default for ThirdPersonController {
    fn default() -> Self {
        Self { walk_speed: 2.0, run_speed: 5.5, jump_speed: 6.0, turn_rate: 12.0 }
    }
}

/// The player's mouse in a game running on its own: freed with Esc, captured
/// again with a click.
#[derive(Resource, Default)]
pub(crate) struct FreedCursor(pub(crate) bool);

/// Whether the keys and the mouse play, or are for something else: a dialog,
/// an inventory, a shot. For the game's code and its scripts; the engine's
/// controllers and the Cameraman follow it, in the editor as in the packaged
/// game. Stopping Play and going back to the main menu reset it.
#[derive(Resource, Reflect, Clone, Copy, Debug, PartialEq, Eq)]
#[reflect(Resource, Default)]
pub struct PlayerControls {
    /// Off: the player stands still and the camera does not turn.
    pub enabled: bool,
    /// The mouse is free and visible, instead of turning the camera.
    pub show_mouse: bool,
    /// What a Camera Rail wants while the game is seen through it.
    #[reflect(ignore)]
    held: (bool, bool),
}

impl Default for PlayerControls {
    fn default() -> Self {
        Self { enabled: true, show_mouse: false, held: (false, false) }
    }
}

impl PlayerControls {
    /// The player's keys and mouse move the player.
    pub fn active(&self) -> bool {
        self.enabled && !self.held.0
    }

    /// The mouse is free and visible.
    pub fn mouse_shown(&self) -> bool {
        self.show_mouse || self.held.1
    }

    pub(crate) fn held(&self) -> (bool, bool) {
        self.held
    }

    /// Locks the player and shows the mouse on top of what the game asks.
    pub(crate) fn hold(&mut self, lock: bool, mouse: bool) {
        self.held = (lock, mouse);
    }
}

/// Where [`PlayerControls`] turns the players' input on and off, in
/// `PreUpdate`: write it before for it to count in the same frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlayerControlSystems;

/// The controllers' systems, in `FixedUpdate` before the characters move: each character
/// is moved by the [`PlayerInput`] of its player.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CharacterControlSystems;

pub(crate) fn plugin(app: &mut App) {
    app.add_input_context(CONTEXT, 0, false)
        .add_input_action(ActionDef::new(actions::MOVE, ActionKind::Axis2D, CONTEXT).bind(InputSource::WASD).bind(InputSource::LeftStick))
        .add_input_action(ActionDef::new(actions::LOOK, ActionKind::Axis2D, CONTEXT).bind(InputSource::MouseMotion).local())
        .add_input_action(ActionDef::new(actions::LOOK_STICK, ActionKind::Axis2D, CONTEXT).bind(InputSource::RightStick).local())
        .add_input_action(
            ActionDef::new(actions::RUN, ActionKind::Button, CONTEXT)
                .bind(KeyCode::ShiftLeft)
                .bind(KeyCode::ShiftRight)
                .bind(GamepadButton::LeftThumb),
        )
        .add_input_action(ActionDef::new(actions::JUMP, ActionKind::Button, CONTEXT).bind(KeyCode::Space).bind(GamepadButton::South))
        .add_input_action(ActionDef::new(actions::ZOOM, ActionKind::Axis1D, CONTEXT).bind(Binding::new(InputSource::MouseWheel)).local())
        .init_resource::<FreedCursor>()
        .register_type::<PlayerControls>()
        .init_resource::<PlayerControls>()
        .configure_sets(PreUpdate, PlayerControlSystems.before(crate::input::InputActionSystems))
        .add_systems(PreUpdate, (reset_controls.run_if(not(game_running)), activate_context).chain().in_set(PlayerControlSystems))
        .add_systems(OnEnter(GameState::MainMenu), reset_controls)
        .configure_sets(
            FixedUpdate,
            CharacterControlSystems.before(oxide_physics::CharacterSystems).before(oxide_physics::PhysicsSystems).run_if(crate::flow::rules_run).run_if(game_running),
        )
        .add_systems(Update, lend_camera.in_set(GameplaySystems).run_if(game_running))
        .add_systems(
            RunFixedMainLoop,
            (first_person_look, aim).chain().run_if(crate::flow::rules_run).run_if(game_running).in_set(RunFixedMainLoopSystems::BeforeFixedMainLoop),
        )
        .add_systems(FixedUpdate, (first_person_move, third_person_move).in_set(CharacterControlSystems))
        .add_systems(
            PostUpdate,
            first_person_follow
                .run_if(game_running)
                .after(CharacterPresentationSystems)
                .before(crate::view::GameViewSystems)
                .before(TransformSystems::Propagate),
        )
        .add_systems(OnEnter(GameState::Playing), |mut freed: ResMut<FreedCursor>| freed.0 = false)
        .add_systems(Last, capture_cursor);
}

/// The game is running: on its own, or in the editor during Play.
pub fn game_running(editor: Option<Res<EditorState>>) -> bool {
    editor.is_none_or(|editor| editor.playing)
}

fn reset_controls(mut controls: ResMut<PlayerControls>) {
    controls.set_if_neq(PlayerControls::default());
}

/// The frames a level can take to say which its camera is, before one is made.
const FRAMES_WITHOUT_CAMERA: u32 = 10;

/// A player without a camera of its own gets the level's, which has the look of the
/// level (indirect light, field of view, effects); in a level without cameras, a new one.
/// Stop gives the level back its camera as it was.
#[allow(clippy::type_complexity)]
fn lend_camera(
    view: Option<Res<GameView>>,
    pawns: LocalPawns,
    third_person: Query<(Entity, &GlobalTransform), With<ThirdPersonController>>,
    first_person: Query<(Entity, &GlobalTransform), With<FirstPersonController>>,
    following: Query<(), Or<(With<Cameraman>, With<FirstPersonCamera>)>>,
    rails: Query<(), With<CameraRail>>,
    mut without: Local<u32>,
    mut commands: Commands,
) {
    let third = third_person.iter().find(|(pawn, _)| pawns.may_follow(*pawn)).map(|(_, place)| (true, place));
    let player = third.or_else(|| first_person.iter().find(|(pawn, _)| pawns.may_follow(*pawn)).map(|(_, place)| (false, place)));
    let (Some(view), Some((third, player)), true) = (view, player, following.is_empty()) else {
        *without = 0;
        return;
    };
    *without += 1;
    let camera = match view.own_camera().filter(|camera| !rails.contains(*camera)) {
        Some(camera) => camera,
        None if *without > FRAMES_WITHOUT_CAMERA => commands.spawn((Name::new("Player Camera"), Camera3d::default(), Transform::default())).id(),
        None => return,
    };
    let forward = front(player.rotation());
    let mut camera = commands.entity(camera);
    // Both controllers write a place in the world.
    camera.remove::<ChildOf>();
    if third {
        let yaw_degrees = forward.y.atan2(forward.x).to_degrees();
        camera.insert(Cameraman { third_person: ThirdPersonView { yaw_degrees, ..default() }, ..default() });
    } else {
        camera.insert((FirstPersonCamera::default(), Transform::from_translation(player.translation()).with_rotation(look(forward))));
    }
}

/// The controllers' input context is on only while a level has one and the
/// player's controls are.
fn activate_context(
    controls: Res<PlayerControls>,
    controllers: Query<(), Or<(With<FirstPersonController>, With<ThirdPersonController>)>>,
    state: Option<Res<State<GameState>>>,
    map: Option<ResMut<InputMap>>,
) {
    let Some(mut map) = map else { return };
    // The menu of the pause has the keys, also when the match goes on behind it.
    let paused = state.is_some_and(|state| *state.get() == GameState::Paused);
    let wanted = !controllers.is_empty() && controls.active() && !paused;
    if map.is_context_active(CONTEXT) != wanted {
        map.set_context_active(CONTEXT, wanted);
    }
}

/// Where a player wants to go on the ground (length ≤ 1), from where they look, and whether
/// run is held.
fn wish_direction(input: &PlayerInput) -> (Vec3, bool) {
    let axis = input.axis2d(actions::MOVE).clamp_length_max(1.0);
    let forward = Vec2::from_angle(input.yaw());
    let right = forward.perp();
    (over_ground(forward * axis.y + right * axis.x, 0.0), input.pressed(actions::RUN))
}

/// The velocity on the ground a player asks for.
fn wish_velocity(input: &PlayerInput, walk_speed: f32, run_speed: f32) -> Vec3 {
    match input.steer() {
        // Sent by a machine that is not ours: no faster than the keys.
        Some(steer) => over_ground(steer.clamp_length_max(walk_speed.max(run_speed)), 0.0),
        None => {
            let (wish, running) = wish_direction(input);
            wish * if running { run_speed } else { walk_speed }
        }
    }
}

/// How fast the right stick asks to turn, 0..1: little near the middle, to aim.
pub(crate) fn stick_turn(input: &ActionState) -> Vec2 {
    let stick = input.axis2d(actions::LOOK_STICK);
    stick * stick.length().min(1.0)
}

fn first_person_look(
    time: Res<Time>,
    inputs: LocalInput,
    freed: Res<FreedCursor>,
    mut cameras: Query<(&FirstPersonCamera, &mut Transform, Option<&PlayerView>)>,
) {
    for (camera, mut transform, view) in &mut cameras {
        let input = inputs.of(view);
        let mouse = if freed.0 { Vec2::ZERO } else { input.axis2d(actions::LOOK) };
        let turn = mouse * camera.sensitivity + stick_turn(input) * camera.stick_speed_degrees.to_radians() * time.delta_secs();
        if turn == Vec2::ZERO {
            continue;
        }
        let (yaw, pitch) = angles_of(transform.rotation);
        let limit = camera.max_pitch_degrees.clamp(0.0, 89.0).to_radians();
        transform.rotation = look_angles(yaw + turn.x, (pitch + turn.y).clamp(-limit, limit));
    }
}

/// The players of this machine look where their camera does. A camera looking straight down
/// still has a forward: the top of its picture. In a divided window each has a camera, and
/// looks where that one does.
#[allow(clippy::type_complexity)]
fn aim(
    first_person: Query<(&Transform, Option<&PlayerView>), With<FirstPersonCamera>>,
    cameramen: Query<(&Transform, &Cameraman, &Camera, &CameramanRig, Option<&PlayerView>)>,
    pawns: LocalPawns,
    first_person_pawns: Query<(), With<FirstPersonController>>,
    mut players: Query<(Entity, &mut LocalPlayer)>,
) {
    for (player, mut local) in &mut players {
        let cameraman = cameramen.iter().find(|(_, _, camera, _, view)| camera.is_active && is_view_of(*view, player));
        let eyes = pawns.of(player).is_some_and(|pawn| first_person_pawns.contains(pawn));
        let first_person = first_person.iter().find(|(_, view)| is_view_of(*view, player)).map(|(place, _)| place);
        let (view, steer) = match (first_person.filter(|_| eyes || cameraman.is_none()), cameraman) {
            (Some(view), _) => (view, None),
            // The keys move the camera, or the clicks move the player.
            (None, Some((view, cameraman, _, rig, _))) if !cameraman.keys_move_target() => (view, Some(rig.steer())),
            (None, Some((view, ..))) => (view, None),
            (None, None) => continue,
        };
        let (yaw, pitch) = angles_of(view.rotation);
        if (local.yaw, local.pitch, local.steer) != (yaw, pitch, steer) {
            (local.yaw, local.pitch, local.steer) = (yaw, pitch, steer);
        }
    }
}

/// A character is moved where it is decided, and where its own player predicts it.
type Moved = Without<oxide_net::Copied>;

fn first_person_move(
    players: Query<&PlayerInput>,
    mut pawns: Query<(&FirstPersonController, &ControlledBy, &mut CharacterInput, &CharacterState, &mut Transform), Moved>,
) {
    for (controller, controlled, mut character, state, mut transform) in &mut pawns {
        let Ok(input) = players.get(controlled.0) else { continue };
        character.velocity = wish_velocity(input, controller.walk_speed, controller.run_speed);
        if input.steer().is_none() && state.grounded && input.just_pressed(actions::JUMP) && controller.jump_speed > 0.0 {
            character.jump_speed = controller.jump_speed;
        }
        // The body faces where the eyes look: who sees it from outside knows.
        let faces = Quat::from_rotation_z(input.yaw());
        if transform.rotation != faces {
            transform.rotation = faces;
        }
    }
}

fn first_person_follow(
    pawns: LocalPawns,
    players: Query<(Entity, &FirstPersonController, &Transform), Without<FirstPersonCamera>>,
    mut cameras: Query<(&mut Transform, Option<&PlayerView>), With<FirstPersonCamera>>,
) {
    for (mut camera, view) in &mut cameras {
        if let Some((_, controller, player)) = players.iter().find(|(pawn, ..)| pawns.seen_by(view, *pawn)) {
            camera.translation = player.translation + UP * controller.eye_height;
        }
    }
}

/// Walks a character relative to where its player looks, or where they clicked
/// ([`crate::cameraman`]).
fn third_person_move(
    time: Res<Time>,
    players: Query<&PlayerInput>,
    mut pawns: Query<(&ThirdPersonController, &ControlledBy, &mut CharacterInput, &CharacterState, &mut Transform), Moved>,
) {
    for (controller, controlled, mut character, state, mut transform) in &mut pawns {
        let Ok(input) = players.get(controlled.0) else { continue };
        let wanted = wish_velocity(input, controller.walk_speed, controller.run_speed);
        if character.velocity != wanted {
            character.velocity = wanted;
        }
        if input.steer().is_none() && state.grounded && input.just_pressed(actions::JUMP) && controller.jump_speed > 0.0 {
            character.jump_speed = controller.jump_speed;
        }
        // Its front (+X) goes where it walks.
        if wanted.length_squared() > 1e-4 {
            let rate = controller.turn_rate.max(0.0) * (1.0 - character.root_motion.turns.clamp(0.0, 1.0));
            let t = 1.0 - (-rate * time.delta_secs()).exp();
            transform.rotation = transform.rotation.slerp(facing(wanted), t);
        }
    }
}

fn bring_to_the_middle(window: &mut Window) {
    let middle = (window.physical_size() / 2).as_dvec2();
    // Bevy moves the mouse only to a place that is not the one it knows.
    let there = window.physical_cursor_position().is_some_and(|now| now.as_dvec2().distance(middle) < 0.5);
    window.set_physical_cursor_position(Some(if there { middle + DVec2::X } else { middle }));
}

/// While a first-person controller plays, or a Cameraman orbits in third
/// person, the mouse is captured (hidden and kept in the window); otherwise,
/// and when the game ([`PlayerControls`]), the editor or Esc frees it, it is
/// left alone.
#[allow(clippy::too_many_arguments)]
fn capture_cursor(
    editor: Option<Res<EditorState>>,
    state: Option<Res<State<GameState>>>,
    controls: Res<PlayerControls>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    (first_person, pawns): (Query<Entity, With<FirstPersonController>>, LocalPawns),
    cameras: Query<(&Cameraman, &Camera)>,
    mut freed: ResMut<FreedCursor>,
    mut window: Query<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut captured: Local<bool>,
    mut centred: Local<bool>,
) {
    let Ok((mut window, mut cursor)) = window.single_mut() else { return };
    let playing = state.is_none_or(|state| *state.get() == GameState::Playing);
    let wanted = match &editor {
        // The editor frees the mouse itself (Shift+F1, Eject). A Play that starts from the
        // command line leaves it to the program the user is in.
        Some(editor) => editor.playing && editor.in_front && !editor.input_is_for_editor(),
        None => {
            if keys.just_pressed(KeyCode::Escape) {
                freed.0 = true;
            } else if freed.0 && buttons.just_pressed(MouseButton::Left) {
                freed.0 = false;
            }
            !freed.0
        }
    };
    let orbiting = cameras.iter().any(|(cameraman, camera)| camera.is_active && cameraman.mode == CameraMode::ThirdPerson);
    let wanted = wanted && playing && !controls.mouse_shown() && window.focused && (first_person.iter().any(|pawn| pawns.may_follow(pawn)) || orbiting);
    if wanted {
        if cursor.grab_mode != CursorGrabMode::Locked && !*centred && window.physical_width() > 0 {
            // Windows locks the mouse where it is: after a click on Play that is the button,
            // now Pause, and in a game on its own it can be another program. Every shot
            // would be a click there. It goes to the middle of the game first, and is
            // locked at the next frame, when it has arrived.
            bring_to_the_middle(&mut window);
            *centred = true;
            return;
        }
        if cursor.grab_mode != CursorGrabMode::Locked || cursor.visible {
            cursor.grab_mode = CursorGrabMode::Locked;
            cursor.visible = false;
        }
        *centred = false;
        *captured = true;
        return;
    }
    *centred = false;
    if std::mem::take(&mut *captured) && editor.as_ref().is_none_or(|editor| !editor.input_is_for_editor()) {
        cursor.grab_mode = CursorGrabMode::None;
        cursor.visible = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cameraman::ThirdPersonView;
    use oxide_axes::{FORWARD, RIGHT, front, look, look_direction, look_right};

    fn initializes<M>(system: impl IntoSystem<(), (), M>) {
        IntoSystem::into_system(system).initialize(&mut World::new());
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        initializes(first_person_look);
        initializes(lend_camera);
        initializes(first_person_move);
        initializes(first_person_follow);
        initializes(aim);
        initializes(third_person_move);
        initializes(capture_cursor);
        initializes(activate_context);
        initializes(reset_controls);
        let mut world = World::new();
        IntoSystem::into_system(game_running).initialize(&mut world);
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin, bevy::input::InputPlugin))
            .init_state::<GameState>()
            // Every frame is a step.
            .insert_resource(Time::<Fixed>::from_hz(60.0))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(std::time::Duration::from_secs_f64(1.0 / 60.0)))
            .add_plugins((crate::input::plugin, crate::player::plugin))
            .configure_sets(Update, GameplaySystems.run_if(in_state(GameState::Playing)))
            .add_plugins((plugin, crate::cameraman::plugin));
        app.world_mut().resource_mut::<NextState<GameState>>().set(GameState::Playing);
        app
    }

    #[test]
    fn first_person_walks_where_the_camera_looks() {
        let mut app = app();
        let player = app
            .world_mut()
            .spawn((FirstPersonController::default(), CharacterInput::default(), CharacterState { grounded: true, ..default() }, Transform::from_xyz(1.0, 2.0, 3.0)))
            .id();
        let camera = app.world_mut().spawn((FirstPersonCamera::default(), Transform::from_rotation(look(RIGHT)))).id();
        app.update();
        assert!(app.world().resource::<InputMap>().is_context_active(CONTEXT));
        // As `oxide.input.inject` does: forward held, a tap of jump.
        let mut injected = app.world_mut().resource_mut::<crate::input::InjectedInput>();
        injected.hold(actions::MOVE, Vec2::Y);
        injected.tap(actions::JUMP);
        app.update();
        let input = *app.world().get::<CharacterInput>(player).unwrap();
        assert!((input.velocity - RIGHT * 5.0).length() < 1e-4, "{input:?}");
        assert_eq!(input.jump_speed, 6.0);
        let eyes = app.world().get::<Transform>(camera).unwrap().translation;
        assert!((eyes - Vec3::new(1.0, 2.0, 3.7)).length() < 1e-4, "{eyes}");
    }

    #[test]
    fn the_game_takes_the_controls_and_the_mouse() {
        let mut app = app();
        app.world_mut().spawn((FirstPersonController::default(), CharacterInput::default(), CharacterState::default(), Transform::default()));
        let window = app.world_mut().spawn((Window { focused: true, ..default() }, PrimaryWindow)).id();
        app.update();
        app.update();
        let cursor = |app: &App| {
            let cursor = app.world().get::<CursorOptions>(window).unwrap();
            (cursor.grab_mode, cursor.visible)
        };
        assert_eq!(cursor(&app), (CursorGrabMode::Locked, false));
        *app.world_mut().resource_mut::<PlayerControls>() = PlayerControls { enabled: false, show_mouse: true, ..default() };
        app.update();
        assert!(!app.world().resource::<InputMap>().is_context_active(CONTEXT));
        assert_eq!(cursor(&app), (CursorGrabMode::None, true));
        // The mouse is on a button of the menu: it goes to the middle, then it is locked.
        app.world_mut().get_mut::<Window>(window).unwrap().set_cursor_position(Some(Vec2::new(10.0, 10.0)));
        *app.world_mut().resource_mut::<PlayerControls>() = PlayerControls::default();
        app.update();
        assert!(app.world().resource::<InputMap>().is_context_active(CONTEXT));
        assert_eq!(cursor(&app), (CursorGrabMode::None, true));
        let place = |app: &App| app.world().get::<Window>(window).unwrap().cursor_position();
        assert_eq!(place(&app), Some(Vec2::new(640.0, 360.0)));
        app.update();
        assert_eq!(cursor(&app), (CursorGrabMode::Locked, false));
        // While it is locked nobody moves it.
        app.world_mut().get_mut::<Window>(window).unwrap().set_cursor_position(Some(Vec2::new(11.0, 10.0)));
        app.update();
        assert_eq!(place(&app), Some(Vec2::new(11.0, 10.0)));
        // In the editor, only while the user is in it.
        for in_front in [false, true, false] {
            app.insert_resource(EditorState { playing: true, in_front, ..default() });
            app.update();
            app.update();
            assert_eq!(cursor(&app).0 == CursorGrabMode::Locked, in_front);
        }
        // Back in the editor nothing stays of what the game asked.
        app.world_mut().resource_mut::<PlayerControls>().enabled = false;
        app.insert_resource(EditorState::default());
        app.update();
        assert!(app.world().resource::<PlayerControls>().enabled);
    }

    /// The level's own camera follows a player that has none; without any, one is made.
    #[test]
    fn a_player_without_a_camera_gets_one() {
        for (third, with_camera) in [(true, true), (false, true), (true, false)] {
            let mut app = app();
            app.add_plugins(crate::view::plugin);
            let level = with_camera.then(|| app.world_mut().spawn((Camera3d::default(), Camera::default(), Transform::from_xyz(50.0, 0.0, 9.0))).id());
            let place = Transform::from_xyz(1.0, 2.0, 0.9).with_rotation(facing(RIGHT));
            let mut player = app.world_mut().spawn((CharacterInput::default(), CharacterState::default(), place, GlobalTransform::from(place)));
            if third {
                player.insert(ThirdPersonController::default());
            } else {
                player.insert(FirstPersonController::default());
            }
            for _ in 0..20 {
                app.update();
            }
            let (camera, at) = app.world_mut().query_filtered::<(Entity, &Transform), With<Camera3d>>().single(app.world()).unwrap();
            let what = format!("third person: {third}, camera in the level: {with_camera}");
            assert!(level.is_none_or(|level| level == camera), "{what}");
            assert_eq!(app.world().get::<Cameraman>(camera).is_some(), third, "{what}");
            assert!(look_direction(at.rotation).dot(RIGHT) > 0.8, "{what}: behind the player, looking where it does");
            assert!(at.translation.distance(place.translation) < 6.0, "{what}: {}", at.translation);
        }
    }

    #[test]
    fn the_context_is_off_without_controllers() {
        let mut app = app();
        app.update();
        assert!(!app.world().resource::<InputMap>().is_context_active(CONTEXT));
    }

    #[test]
    fn third_person_camera_orbits_behind_the_player() {
        let mut app = app();
        app.world_mut().spawn((ThirdPersonController::default(), CharacterInput::default(), CharacterState::default(), Transform::default()));
        let camera = app
            .world_mut()
            .spawn((
                Cameraman {
                    third_person: ThirdPersonView { pitch_degrees: 0.0, arm_length: 4.0, target_offset: Vec3::new(0.0, 0.0, 0.5), ..default() },
                    ..default()
                },
                Transform::default(),
            ))
            .id();
        app.update();
        app.update();
        let transform = *app.world().get::<Transform>(camera).unwrap();
        // Yaw 0: behind the player on -X, looking towards +X.
        assert!((transform.translation - Vec3::new(-4.0, 0.0, 0.5)).length() < 1e-4, "{transform:?}");
        assert!(look_direction(transform.rotation).dot(FORWARD) > 0.999);
    }

    /// The mouse to the right and upwards turns the view right and up.
    #[test]
    fn the_mouse_turns_right_and_up() {
        let mut app = app();
        app.world_mut().spawn((FirstPersonController::default(), CharacterInput::default(), CharacterState::default(), Transform::default()));
        let eyes = app.world_mut().spawn((FirstPersonCamera::default(), Transform::from_rotation(look(FORWARD)))).id();
        let orbit = app
            .world_mut()
            .spawn((Cameraman { third_person: ThirdPersonView { pitch_degrees: 0.0, ..default() }, ..default() }, Transform::default()))
            .id();
        app.update();
        app.world_mut().resource_mut::<crate::input::InjectedInput>().hold(actions::LOOK, Vec2::new(50.0, 20.0));
        app.update();
        let view = app.world().get::<Transform>(eyes).unwrap().rotation;
        let direction = look_direction(view);
        assert!(direction.y > 0.05 && direction.z > 0.02 && direction.x > 0.9, "{direction}");
        assert!((view * Vec3::Y).z > 0.9 && look_right(view).z.abs() < 1e-5, "the horizon stays level: {view}");
        let orbit = &app.world().get::<Cameraman>(orbit).unwrap().third_person;
        assert!(orbit.yaw_degrees > 0.0 && orbit.yaw_degrees < 90.0 && orbit.pitch_degrees > 0.0, "{orbit:?}");
    }

    #[test]
    fn a_third_person_player_walks_right_and_turns_there() {
        let mut app = app();
        let player = app
            .world_mut()
            .spawn((ThirdPersonController { turn_rate: 1000.0, ..default() }, CharacterInput::default(), CharacterState::default(), Transform::default()))
            .id();
        app.world_mut().spawn((Cameraman::default(), Transform::default()));
        app.update();
        app.update();
        app.world_mut().resource_mut::<crate::input::InjectedInput>().hold(actions::MOVE, Vec2::X);
        for _ in 0..3 {
            app.update();
        }
        let velocity = app.world().get::<CharacterInput>(player).unwrap().velocity;
        assert!((velocity - RIGHT * 2.0).length() < 1e-4, "{velocity}");
        let body = app.world().get::<Transform>(player).unwrap().rotation;
        assert!(front(body).dot(RIGHT) > 0.99 && (body * UP).dot(UP) > 0.999, "{body}");
    }

    /// Two people at one machine: the keys move the first, the gamepad the second.
    #[test]
    fn two_players_move_their_own_characters() {
        let mut app = app();
        app.insert_resource(crate::player::LocalPlayers(2));
        let bundle = || (ThirdPersonController::default(), CharacterInput::default(), CharacterState { grounded: true, ..default() }, Transform::default());
        let mut pawns = [app.world_mut().spawn(bundle()).id(), app.world_mut().spawn(bundle()).id()];
        app.world_mut().spawn((Cameraman::default(), Transform::default()));
        let gamepad = app.world_mut().spawn(Gamepad::default()).id();
        for _ in 0..3 {
            app.update();
        }
        let number = |app: &App, pawn: Entity| app.world().get::<crate::player::PlayerState>(app.world().get::<ControlledBy>(pawn).unwrap().0).unwrap().number;
        pawns.sort_by_key(|pawn| number(&app, *pawn));
        assert_eq!(pawns.map(|pawn| number(&app, pawn)), [1, 2]);
        app.world_mut().resource_mut::<ButtonInput<KeyCode>>().press(KeyCode::KeyW);
        app.world_mut().get_mut::<Gamepad>(gamepad).unwrap().analog_mut().set(GamepadAxis::LeftStickX, 1.0);
        app.update();
        app.update();
        let velocity = |app: &App, pawn: Entity| app.world().get::<CharacterInput>(pawn).unwrap().velocity;
        assert!((velocity(&app, pawns[0]) - FORWARD * 2.0).length() < 0.01, "{}", velocity(&app, pawns[0]));
        assert!((velocity(&app, pawns[1]) - RIGHT * 2.0).length() < 0.01, "{}", velocity(&app, pawns[1]));
    }

    /// More frames than steps, and more steps than frames: a press is there in one step, and
    /// only in one.
    #[test]
    fn a_press_is_in_one_step() {
        #[derive(Resource, Default)]
        struct Jumps(u32, u32);
        for frames_a_second in [240.0, 60.0, 15.0] {
            let mut app = app();
            app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(std::time::Duration::from_secs_f64(1.0 / frames_a_second)))
                .init_resource::<Jumps>()
                .add_systems(FixedUpdate, |players: Query<&PlayerInput>, mut jumps: ResMut<Jumps>| {
                    for input in &players {
                        jumps.0 += input.just_pressed(actions::JUMP) as u32;
                        jumps.1 += input.just_released(actions::JUMP) as u32;
                    }
                });
            app.world_mut().spawn((ThirdPersonController::default(), Transform::default()));
            for _ in 0..8 {
                app.update();
            }
            // Pressed for one frame.
            app.world_mut().resource_mut::<crate::input::InjectedInput>().tap(actions::JUMP);
            for _ in 0..16 {
                app.update();
            }
            let jumps = app.world().resource::<Jumps>();
            assert_eq!((jumps.0, jumps.1), (1, 1), "{frames_a_second} frames a second");
        }
    }

    #[test]
    fn nothing_moves_in_the_editor_outside_play() {
        let mut app = app();
        app.insert_resource(EditorState::default());
        let camera = app.world_mut().spawn((Cameraman::default(), Transform::from_xyz(9.0, 9.0, 9.0))).id();
        app.world_mut().spawn((ThirdPersonController::default(), CharacterInput::default(), CharacterState::default(), Transform::default()));
        app.update();
        app.update();
        assert_eq!(app.world().get::<Transform>(camera).unwrap().translation, Vec3::splat(9.0));
    }
}
