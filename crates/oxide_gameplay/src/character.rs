//! Ready-made player controllers, as in Unreal's First Person and Third
//! Person templates. They are components, so a level says who the player is
//! and the game code adds nothing:
//!
//! - [`FirstPersonController`] on the player (a [`CharacterController`]
//!   capsule) and [`FirstPersonCamera`] on a camera: WASD to walk, Shift to
//!   run, Space to jump, the mouse to look. The camera sits at the player's
//!   eyes.
//! - [`ThirdPersonController`] on the player and [`ThirdPersonCamera`] on a
//!   camera: the same keys, the camera orbits the player with the mouse and
//!   zooms with the wheel; the player turns towards where it walks.
//!
//! Movement is relative to where the camera looks. The keys are input
//! actions ([`actions`], context [`CONTEXT`]), so they can be rebound like any
//! other, work with a gamepad and can be injected (`oxide.input.inject`); the
//! context is active only while a level has one of these controllers, so
//! other games keep their keys. The controllers run in [`GameplaySystems`]
//! (only in [`GameState::Playing`]) and, inside the editor, only during Play.
//! While they run they capture the mouse; the editor frees it with Shift+F1,
//! a game running on its own with Esc (a click captures it again).

use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use oxide_physics::{CharacterController, CharacterInput, CharacterState, Collider};
use oxide_axes::{UP, angles_of, facing, ground, look_angles, look_direction, look_right, over_ground};
use oxide_remote::editor::EditorState;

use crate::flow::{GameState, GameplaySystems};
use crate::input::{ActionDef, ActionKind, ActionState, Binding, InputAppExt, InputMap, InputSource};

/// The input context of the controllers' actions.
pub const CONTEXT: &str = "character";

/// The actions the controllers read, with their default bindings.
pub mod actions {
    /// 2D: WASD, left stick (x is right, y is forward).
    pub const MOVE: &str = "character.move";
    /// 2D: the mouse, in pixels (y is up).
    pub const LOOK: &str = "character.look";
    /// Button: Shift, left stick press.
    pub const RUN: &str = "character.run";
    /// Button: Space, gamepad south.
    pub const JUMP: &str = "character.jump";
    /// 1D: the mouse wheel (third person).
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

/// The camera of a first-person player: follows the (first)
/// [`FirstPersonController`] at its eyes and turns with the mouse.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Camera3d)]
pub struct FirstPersonCamera {
    /// Radians per pixel of mouse movement.
    pub sensitivity: f32,
    /// How far it looks up and down, in degrees.
    pub max_pitch_degrees: f32,
}

impl Default for FirstPersonCamera {
    fn default() -> Self {
        Self { sensitivity: 0.002, max_pitch_degrees: 85.0 }
    }
}

/// A third-person player: walks relative to its [`ThirdPersonCamera`] and
/// turns towards where it goes.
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

/// The camera of a third-person player: orbits the (first)
/// [`ThirdPersonController`] with the mouse, zooms with the wheel.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Camera3d)]
pub struct ThirdPersonCamera {
    /// Distance from the point it looks at, in m.
    pub distance: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    /// The point it looks at, above the centre of the player, in m.
    pub target_height: f32,
    /// Around the player, in degrees (0: looking towards +X, positive: to the
    /// right).
    pub yaw_degrees: f32,
    /// Up and down, in degrees (negative: from above).
    pub pitch_degrees: f32,
    pub min_pitch_degrees: f32,
    pub max_pitch_degrees: f32,
    /// Radians per pixel of mouse movement.
    pub sensitivity: f32,
    /// Fraction of the distance per wheel step.
    pub zoom_step: f32,
}

impl Default for ThirdPersonCamera {
    fn default() -> Self {
        Self {
            distance: 4.0,
            min_distance: 1.5,
            max_distance: 10.0,
            target_height: 0.6,
            yaw_degrees: 0.0,
            pitch_degrees: -15.0,
            min_pitch_degrees: -70.0,
            max_pitch_degrees: 40.0,
            sensitivity: 0.002,
            zoom_step: 0.1,
        }
    }
}

/// The player's mouse in a game running on its own: freed with Esc, captured
/// again with a click.
#[derive(Resource, Default)]
struct FreedCursor(bool);

/// The controllers' systems, in [`GameplaySystems`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CharacterControlSystems;

pub(crate) fn plugin(app: &mut App) {
    app.add_input_context(CONTEXT, 0, false)
        .add_input_action(ActionDef::new(actions::MOVE, ActionKind::Axis2D, CONTEXT).bind(InputSource::WASD).bind(InputSource::LeftStick))
        .add_input_action(ActionDef::new(actions::LOOK, ActionKind::Axis2D, CONTEXT).bind(InputSource::MouseMotion))
        .add_input_action(
            ActionDef::new(actions::RUN, ActionKind::Button, CONTEXT)
                .bind(KeyCode::ShiftLeft)
                .bind(KeyCode::ShiftRight)
                .bind(GamepadButton::LeftThumb),
        )
        .add_input_action(ActionDef::new(actions::JUMP, ActionKind::Button, CONTEXT).bind(KeyCode::Space).bind(GamepadButton::South))
        .add_input_action(ActionDef::new(actions::ZOOM, ActionKind::Axis1D, CONTEXT).bind(Binding::new(InputSource::MouseWheel)))
        .init_resource::<FreedCursor>()
        .add_systems(PreUpdate, activate_context.before(crate::input::InputActionSystems))
        .configure_sets(Update, CharacterControlSystems.in_set(GameplaySystems).run_if(game_running))
        .add_systems(
            Update,
            (
                (first_person_look, first_person_move, first_person_follow).chain(),
                (third_person_orbit, third_person_move, third_person_follow).chain(),
            )
                .in_set(CharacterControlSystems),
        )
        .add_systems(OnEnter(GameState::Playing), |mut freed: ResMut<FreedCursor>| freed.0 = false)
        .add_systems(Last, capture_cursor);
}

/// The game is running: on its own, or in the editor during Play.
pub fn game_running(editor: Option<Res<EditorState>>) -> bool {
    editor.is_none_or(|editor| editor.playing)
}

/// The controllers' input context is on only while a level has one.
fn activate_context(
    controllers: Query<(), Or<(With<FirstPersonController>, With<ThirdPersonController>)>>,
    map: Option<ResMut<InputMap>>,
) {
    let Some(mut map) = map else { return };
    let wanted = !controllers.is_empty();
    if map.is_context_active(CONTEXT) != wanted {
        map.set_context_active(CONTEXT, wanted);
    }
}

/// The move action as a direction on the ground plane relative to `view`
/// (length ≤ 1), and whether run is held.
fn wish_direction(input: &ActionState, view: &Transform) -> (Vec3, bool) {
    let axis = input.axis2d(actions::MOVE).clamp_length_max(1.0);
    let forward = ground(look_direction(view.rotation)).normalize_or_zero();
    let right = ground(look_right(view.rotation)).normalize_or_zero();
    (over_ground(forward * axis.y + right * axis.x, 0.0), input.pressed(actions::RUN))
}

fn first_person_look(input: Res<ActionState>, freed: Res<FreedCursor>, mut cameras: Query<(&FirstPersonCamera, &mut Transform)>) {
    let look = input.axis2d(actions::LOOK);
    if freed.0 || look == Vec2::ZERO {
        return;
    }
    for (camera, mut transform) in &mut cameras {
        let (yaw, pitch) = angles_of(transform.rotation);
        let limit = camera.max_pitch_degrees.clamp(0.0, 89.0).to_radians();
        let yaw = yaw + look.x * camera.sensitivity;
        let pitch = (pitch + look.y * camera.sensitivity).clamp(-limit, limit);
        transform.rotation = look_angles(yaw, pitch);
    }
}

fn first_person_move(
    input: Res<ActionState>,
    camera: Query<&Transform, (With<FirstPersonCamera>, Without<FirstPersonController>)>,
    mut players: Query<(&FirstPersonController, &mut CharacterInput, &CharacterState)>,
) {
    let Some(view) = camera.iter().next() else { return };
    let (wish, running) = wish_direction(&input, view);
    for (controller, mut character, state) in &mut players {
        let speed = if running { controller.run_speed } else { controller.walk_speed };
        character.velocity = wish * speed;
        if state.grounded && input.just_pressed(actions::JUMP) && controller.jump_speed > 0.0 {
            character.jump_speed = controller.jump_speed;
        }
    }
}

fn first_person_follow(
    players: Query<(&FirstPersonController, &Transform), Without<FirstPersonCamera>>,
    mut cameras: Query<&mut Transform, With<FirstPersonCamera>>,
) {
    let Some((controller, player)) = players.iter().next() else { return };
    for mut camera in &mut cameras {
        camera.translation = player.translation + UP * controller.eye_height;
    }
}

fn third_person_orbit(input: Res<ActionState>, freed: Res<FreedCursor>, mut cameras: Query<&mut ThirdPersonCamera>) {
    if freed.0 {
        return;
    }
    let look = input.axis2d(actions::LOOK);
    let zoom = input.value(actions::ZOOM);
    for mut camera in &mut cameras {
        if look != Vec2::ZERO {
            let degrees_per_pixel = camera.sensitivity.to_degrees();
            camera.yaw_degrees = (camera.yaw_degrees + look.x * degrees_per_pixel).rem_euclid(360.0);
            let (low, high) = (camera.min_pitch_degrees.max(-89.0), camera.max_pitch_degrees.min(89.0));
            camera.pitch_degrees = (camera.pitch_degrees + look.y * degrees_per_pixel).clamp(low.min(high), high);
        }
        if zoom != 0.0 {
            let factor = (1.0 - camera.zoom_step * zoom.signum()).max(0.1);
            let (near, far) = (camera.min_distance.max(0.1), camera.max_distance);
            camera.distance = (camera.distance * factor).clamp(near, far.max(near));
        }
    }
}

fn third_person_move(
    time: Res<Time>,
    input: Res<ActionState>,
    camera: Query<&Transform, (With<ThirdPersonCamera>, Without<ThirdPersonController>)>,
    mut players: Query<(&ThirdPersonController, &mut CharacterInput, &CharacterState, &mut Transform)>,
) {
    let Some(view) = camera.iter().next() else { return };
    let (wish, running) = wish_direction(&input, view);
    for (controller, mut character, state, mut transform) in &mut players {
        let speed = if running { controller.run_speed } else { controller.walk_speed };
        character.velocity = wish * speed;
        if state.grounded && input.just_pressed(actions::JUMP) && controller.jump_speed > 0.0 {
            character.jump_speed = controller.jump_speed;
        }
        // Its front (+X) goes where it walks.
        if wish.length_squared() > 1e-4 {
            let t = 1.0 - (-controller.turn_rate.max(0.0) * time.delta_secs()).exp();
            transform.rotation = transform.rotation.slerp(facing(wish), t);
        }
    }
}

fn third_person_follow(
    players: Query<&Transform, (With<ThirdPersonController>, Without<ThirdPersonCamera>)>,
    mut cameras: Query<(&ThirdPersonCamera, &mut Transform)>,
) {
    let Some(player) = players.iter().next() else { return };
    for (camera, mut transform) in &mut cameras {
        let target = player.translation + UP * camera.target_height;
        let rotation = look_angles(camera.yaw_degrees.to_radians(), camera.pitch_degrees.to_radians());
        transform.translation = target - look_direction(rotation) * camera.distance;
        transform.rotation = rotation;
    }
}

/// While a controller plays, the mouse is captured (hidden and kept in the
/// window); otherwise, and when the editor or Esc frees it, it is left alone.
#[allow(clippy::too_many_arguments)]
fn capture_cursor(
    editor: Option<Res<EditorState>>,
    state: Option<Res<State<GameState>>>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    controllers: Query<(), Or<(With<FirstPersonController>, With<ThirdPersonController>)>>,
    mut freed: ResMut<FreedCursor>,
    mut window: Query<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut captured: Local<bool>,
) {
    let Ok((window, mut cursor)) = window.single_mut() else { return };
    let playing = state.is_none_or(|state| *state.get() == GameState::Playing);
    let wanted = match &editor {
        // The editor frees the mouse itself (Shift+F1, Eject).
        Some(editor) => editor.playing && !editor.input_is_for_editor(),
        None => {
            if keys.just_pressed(KeyCode::Escape) {
                freed.0 = true;
            } else if freed.0 && buttons.just_pressed(MouseButton::Left) {
                freed.0 = false;
            }
            !freed.0
        }
    };
    let wanted = wanted && playing && window.focused && !controllers.is_empty();
    if wanted {
        if cursor.grab_mode != CursorGrabMode::Locked || cursor.visible {
            cursor.grab_mode = CursorGrabMode::Locked;
            cursor.visible = false;
        }
        *captured = true;
    } else if std::mem::take(&mut *captured) && editor.as_ref().is_none_or(|editor| !editor.input_is_for_editor()) {
        cursor.grab_mode = CursorGrabMode::None;
        cursor.visible = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_axes::{FORWARD, RIGHT, front, look};

    fn initializes<M>(system: impl IntoSystem<(), (), M>) {
        IntoSystem::into_system(system).initialize(&mut World::new());
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        initializes(first_person_look);
        initializes(first_person_move);
        initializes(first_person_follow);
        initializes(third_person_orbit);
        initializes(third_person_move);
        initializes(third_person_follow);
        initializes(capture_cursor);
        initializes(activate_context);
        let mut world = World::new();
        IntoSystem::into_system(game_running).initialize(&mut world);
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin, bevy::input::InputPlugin))
            .init_state::<GameState>()
            .add_plugins(crate::input::plugin)
            .configure_sets(Update, GameplaySystems.run_if(in_state(GameState::Playing)))
            .add_plugins(plugin);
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
            .spawn((ThirdPersonCamera { pitch_degrees: 0.0, distance: 4.0, target_height: 0.5, ..default() }, Transform::default()))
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
        let orbit = app.world_mut().spawn((ThirdPersonCamera { pitch_degrees: 0.0, ..default() }, Transform::default())).id();
        app.update();
        app.world_mut().resource_mut::<crate::input::InjectedInput>().hold(actions::LOOK, Vec2::new(50.0, 20.0));
        app.update();
        let view = app.world().get::<Transform>(eyes).unwrap().rotation;
        let direction = look_direction(view);
        assert!(direction.y > 0.05 && direction.z > 0.02 && direction.x > 0.9, "{direction}");
        assert!((view * Vec3::Y).z > 0.9 && look_right(view).z.abs() < 1e-5, "the horizon stays level: {view}");
        let orbit = app.world().get::<ThirdPersonCamera>(orbit).unwrap();
        assert!(orbit.yaw_degrees > 0.0 && orbit.yaw_degrees < 90.0 && orbit.pitch_degrees > 0.0, "{orbit:?}");
    }

    #[test]
    fn a_third_person_player_walks_right_and_turns_there() {
        let mut app = app();
        let player = app
            .world_mut()
            .spawn((ThirdPersonController { turn_rate: 1000.0, ..default() }, CharacterInput::default(), CharacterState::default(), Transform::default()))
            .id();
        app.world_mut().spawn((ThirdPersonCamera::default(), Transform::default()));
        app.update();
        app.update();
        app.world_mut().resource_mut::<crate::input::InjectedInput>().hold(actions::MOVE, Vec2::X);
        for _ in 0..3 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.update();
        }
        let velocity = app.world().get::<CharacterInput>(player).unwrap().velocity;
        assert!((velocity - RIGHT * 2.0).length() < 1e-4, "{velocity}");
        let body = app.world().get::<Transform>(player).unwrap().rotation;
        assert!(front(body).dot(RIGHT) > 0.99 && (body * UP).dot(UP) > 0.999, "{body}");
    }

    #[test]
    fn nothing_moves_in_the_editor_outside_play() {
        let mut app = app();
        app.insert_resource(EditorState::default());
        let camera = app.world_mut().spawn((ThirdPersonCamera::default(), Transform::from_xyz(9.0, 9.0, 9.0))).id();
        app.world_mut().spawn((ThirdPersonController::default(), CharacterInput::default(), CharacterState::default(), Transform::default()));
        app.update();
        app.update();
        assert_eq!(app.world().get::<Transform>(camera).unwrap().translation, Vec3::splat(9.0));
    }
}
