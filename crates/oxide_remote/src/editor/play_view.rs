//! During Play: detaching from the game camera (F8, "Eject") and freeing
//! the mouse (Shift+F1), as in Unreal.
//!
//! The game and the editor tools read the same keyboard. Here
//! the editor keeps a key state of its own ([`EditorInput`]), and when the input
//! is not for the game Bevy's is emptied before the game reads it.

use super::{EditorCamera, EditorOnly, EditorState};
use bevy::input::ButtonState;
use bevy::input::InputSystems;
use bevy::input::keyboard::{KeyboardFocusLost, KeyboardInput};
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseButtonInput};
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use oxide_protocol::editing::{PlayView, ViewHint};

/// The keyboard and mouse for the editor tools: they are there even when
/// the game does not receive them.
#[derive(Resource, Default)]
pub struct EditorInput {
    pub keys: ButtonInput<KeyCode>,
    pub buttons: ButtonInput<MouseButton>,
    pub motion: Vec2,
    pub scroll: Vec2,
}

/// How the game's cursor was before freeing it.
#[derive(Resource, Default)]
struct GameCursor(Option<(CursorGrabMode, bool)>);

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<EditorInput>()
        .init_resource::<GameCursor>()
        .add_systems(
            PreUpdate,
            (read_input, mask_game_input)
                .chain()
                .in_set(InputSystems)
                .after(bevy::input::keyboard::keyboard_input_system)
                .after(bevy::input::mouse::mouse_button_input_system)
                .after(bevy::input::mouse::accumulate_mouse_motion_system)
                .after(bevy::input::mouse::accumulate_mouse_scroll_system),
        )
        .add_systems(Update, leave_after_stop.before(super::camera::choose_active_camera))
        .add_systems(PostUpdate, (fade_hint, overlay_camera).chain().before(bevy::ui::UiSystems::Prepare))
        .add_systems(Last, free_cursor);
}

/// A top-level node drawn over the viewport by the editor: it sits on the
/// camera being looked through, the game's or the editor's.
#[derive(Component)]
pub struct ViewportOverlay;

/// A short caption in the viewport, which disappears by itself.
#[derive(Component)]
pub(super) struct Hint(Timer);

const HINT_SECONDS: f32 = 4.0;
const HINT_FADE: f32 = 0.5;
/// The same font as the editor.
const HINT_FONT: &[u8] = include_bytes!("../../../oxide_ui/builtin/ui/fonts/Roboto-Regular.ttf");

/// Says what is being controlled and how to go back; only one at a time. Empty text: away.
pub(super) fn show_hint(
    In(params): In<Option<serde_json::Value>>,
    old: Query<Entity, With<Hint>>,
    scale: Option<Res<UiScale>>,
    mut fonts: ResMut<Assets<Font>>,
    mut font: Local<Option<Handle<Font>>>,
    mut commands: Commands,
) -> bevy::remote::BrpResult {
    let request: ViewHint = crate::parse_params(params)?;
    for entity in &old {
        commands.entity(entity).despawn();
    }
    if !request.text.is_empty() {
        // The game's interface may be scaled: the caption is not.
        let px = |size: f32| size / scale.as_ref().map_or(1.0, |scale| scale.0.max(0.01));
        let font = font.get_or_insert_with(|| fonts.add(Font::from_bytes(HINT_FONT.to_vec()))).clone();
        commands.spawn((
            Name::new("Viewport Hint"),
            EditorOnly,
            ViewportOverlay,
            Hint(Timer::from_seconds(HINT_SECONDS, TimerMode::Once)),
            Node { position_type: PositionType::Absolute, top: Val::Px(px(20.0)), width: Val::Percent(100.0), justify_content: JustifyContent::Center, ..default() },
            GlobalZIndex(i32::MAX - 1),
            bevy::picking::Pickable::IGNORE,
            children![(
                Node { padding: UiRect::axes(Val::Px(px(14.0)), Val::Px(px(7.0))), border_radius: BorderRadius::all(Val::Px(px(6.0))), ..default() },
                BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.7)),
                bevy::picking::Pickable::IGNORE,
                children![(Text::new(request.text), TextFont { font: font.into(), font_size: FontSize::Px(px(16.0)), ..default() }, TextColor(Color::WHITE), bevy::picking::Pickable::IGNORE)],
            )],
        ));
    }
    Ok(serde_json::Value::Null)
}

fn fade_hint(
    time: Res<Time<Real>>,
    mut hints: Query<(Entity, &mut Hint)>,
    children: Query<&Children>,
    mut texts: Query<&mut TextColor>,
    mut backgrounds: Query<&mut BackgroundColor>,
    mut commands: Commands,
) {
    for (entity, mut hint) in &mut hints {
        if hint.0.tick(time.delta()).just_finished() {
            commands.entity(entity).despawn();
            continue;
        }
        let alpha = (hint.0.remaining_secs() / HINT_FADE).min(1.0);
        if alpha < 1.0 {
            for part in children.iter_descendants(entity) {
                if let Ok(mut color) = texts.get_mut(part) {
                    color.0.set_alpha(alpha);
                }
                if let Ok(mut color) = backgrounds.get_mut(part) {
                    color.0.set_alpha(alpha * 0.7);
                }
            }
        }
    }
}

fn overlay_camera(
    cameras: Query<(Entity, &Camera, &bevy::camera::RenderTarget)>,
    overlays: Query<(Entity, Option<&UiTargetCamera>), With<ViewportOverlay>>,
    mut commands: Commands,
) {
    if overlays.is_empty() {
        return;
    }
    let camera = cameras
        .iter()
        .filter(|(_, camera, target)| camera.is_active && matches!(target, bevy::camera::RenderTarget::Window(_)))
        .max_by_key(|(entity, camera, _)| (camera.order, *entity))
        .map(|(entity, ..)| entity);
    let Some(camera) = camera else { return };
    for (entity, current) in &overlays {
        if current.is_none_or(|current| current.0 != camera) {
            commands.entity(entity).insert(UiTargetCamera(camera));
        }
    }
}

fn read_input(
    mut input: ResMut<EditorInput>,
    tool: Res<super::ToolInput>,
    mut keyboard: MessageReader<KeyboardInput>,
    mut mouse: MessageReader<MouseButtonInput>,
    mut focus_lost: MessageReader<KeyboardFocusLost>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
) {
    input.keys.clear();
    input.buttons.clear();
    for (event, _) in keyboard.read_with_id().filter(|(_, id)| !tool.wrote_key(*id)) {
        match event.state {
            ButtonState::Pressed => input.keys.press(event.key_code),
            ButtonState::Released => input.keys.release(event.key_code),
        }
    }
    for (event, _) in mouse.read_with_id().filter(|(_, id)| !tool.wrote_click(*id)) {
        match event.state {
            ButtonState::Pressed => input.buttons.press(event.button),
            ButtonState::Released => input.buttons.release(event.button),
        }
    }
    if focus_lost.read().count() > 0 {
        input.keys.release_all();
    }
    input.motion = motion.delta;
    input.scroll = scroll.delta;
}

/// With the camera detached or the mouse free the game sees neither keys nor mouse. A
/// click in the viewport with the mouse free gives it back (and does not reach the game).
fn mask_game_input(
    mut state: ResMut<EditorState>,
    input: Res<EditorInput>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut buttons: ResMut<ButtonInput<MouseButton>>,
    mut motion: ResMut<AccumulatedMouseMotion>,
    mut scroll: ResMut<AccumulatedMouseScroll>,
    pointer: Option<ResMut<bevy::picking::input::PointerInputSettings>>,
    mut masked: Local<bool>,
) {
    let mask = state.input_is_for_editor();
    if mask {
        if *masked {
            keys.reset_all();
            buttons.reset_all();
        } else {
            // The game sees the releases of the keys it was holding pressed.
            keys.release_all();
            buttons.release_all();
        }
        motion.delta = Vec2::ZERO;
        scroll.delta = Vec2::ZERO;
    }
    if mask != *masked
        && let Some(mut pointer) = pointer
    {
        // The game UI buttons do not react to the editor's mouse.
        pointer.is_mouse_enabled = !mask;
    }
    *masked = mask;
    if state.mouse_released && !state.ejected && input.buttons.just_pressed(MouseButton::Left) {
        state.mouse_released = false;
    }
}

/// Stop: back to the normal editor, with the camera where it was before detaching.
fn leave_after_stop(mut state: ResMut<EditorState>, mut camera: Query<(&mut Transform, &mut EditorCamera)>) {
    if state.playing || !(state.ejected || state.mouse_released || state.camera_before_eject.is_some()) {
        return;
    }
    state.ejected = false;
    state.simulating = false;
    state.mouse_released = false;
    if let Some(before) = state.camera_before_eject.take()
        && let Ok((mut transform, mut camera)) = camera.single_mut()
    {
        camera.look_from(&mut transform, before);
    }
}

/// A game that captures the mouse takes it back at every frame: it is kept free
/// and how it was is remembered.
fn free_cursor(state: Res<EditorState>, mut game: ResMut<GameCursor>, mut window: Query<&mut CursorOptions, With<PrimaryWindow>>) {
    let Ok(mut cursor) = window.single_mut() else { return };
    if state.input_is_for_editor() {
        if cursor.grab_mode != CursorGrabMode::None || !cursor.visible {
            game.0 = Some((cursor.grab_mode, cursor.visible));
            cursor.grab_mode = CursorGrabMode::None;
            cursor.visible = true;
        }
    } else if let Some((grab_mode, visible)) = game.0.take()
        && state.playing
    {
        cursor.grab_mode = grab_mode;
        cursor.visible = visible;
    }
}

/// The game camera that draws on the window, the one with the highest order.
type GameCameras<'w, 's> = Query<
    'w,
    's,
    (&'static Camera, &'static bevy::camera::RenderTarget, &'static GlobalTransform, Has<super::PartOfWindow>),
    (Without<EditorCamera>, Without<EditorOnly>, Without<super::StandbyCamera>),
>;

/// Changes who looks and who receives input during Play.
pub(super) fn set(
    In(params): In<Option<serde_json::Value>>,
    state: Option<ResMut<EditorState>>,
    cameras: GameCameras,
    mut editor: Query<(&mut Transform, &mut EditorCamera)>,
) -> bevy::remote::BrpResult {
    let request: PlayView = crate::parse_params(params)?;
    let mut state = super::editor_state(state)?;
    if !state.playing {
        return Err(crate::invalid_params("only available while playing"));
    }
    let game = cameras
        .iter()
        .filter(|(_, target, _, part)| *part || matches!(target, bevy::camera::RenderTarget::Window(_)))
        .max_by_key(|(camera, ..)| camera.order)
        .map(|(_, _, transform, _)| transform.compute_transform());
    match request.ejected {
        Some(true) if !state.ejected => {
            if let Ok((mut transform, mut camera)) = editor.single_mut() {
                if state.camera_before_eject.is_none() {
                    state.camera_before_eject = Some(*transform);
                }
                // Without a game camera, it starts from where the editor's was.
                if let Some(game) = game {
                    camera.look_from(&mut transform, game);
                }
            }
            state.ejected = true;
            state.mouse_released = false;
        }
        // The player comes now, and its camera with it.
        Some(false) if std::mem::take(&mut state.simulating) => state.ejected = false,
        // Without a game camera there is nowhere to go back to: it stays detached.
        Some(false) if state.ejected => state.ejected = game.is_none(),
        _ => {}
    }
    if let Some(released) = request.mouse_released {
        state.mouse_released = released && !state.ejected;
    }
    super::to_json(PlayView { ejected: Some(state.ejected), mouse_released: Some(state.mouse_released) })
}
