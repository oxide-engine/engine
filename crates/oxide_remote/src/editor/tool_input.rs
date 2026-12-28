//! During Play: keyboard, mouse and gamepad from the control API, so that a script or an
//! AI agent can play the game.
//!
//! The game reads the same Bevy messages a player would cause. The editor tools read them
//! too, for the shortcuts and the focus: they ask [`ToolInput`] which ones come from here
//! and skip them. Nothing touches the user's own keyboard and pointer: the pointer of a tool
//! is seen by the game alone, for as long as the frame lasts.

use super::{EditorOnly, EditorState};
use bevy::ecs::message::{MessageId, MessageUpdateSystems};
use bevy::ecs::system::SystemParam;
use bevy::input::gamepad::{
    GamepadConnection, GamepadConnectionEvent, RawGamepadAxisChangedEvent, RawGamepadButtonChangedEvent, RawGamepadEvent,
};
use bevy::input::keyboard::{Key, KeyboardInput, NativeKeyCode};
use bevy::input::mouse::{MouseButtonInput, MouseMotion, MouseScrollUnit, MouseWheel};
use bevy::input::touch::TouchPhase;
use bevy::input::{ButtonState, InputSystems};
use bevy::math::DVec2;
use bevy::picking::PickingSystems;
use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::window::{CursorMoved, PrimaryWindow, RawHandleWrapper, WindowEvent};
use oxide_protocol::editing::{InputStep, PlayInput, PlayInputState, Press};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::VecDeque;
use oxide_platform::time::{Duration, Instant};

/// How long a tap lasts when nobody says: long enough for a game that looks at its
/// keys in the fixed step.
const TAP_SECONDS: f32 = 0.05;
/// The most one request may take: the `oxide` command waits a minute for its answer.
const MAX_SECONDS: f32 = 50.0;
/// Past this time without the editor nobody would let go of the keys.
const EDITOR_GONE: Duration = Duration::from_secs(5);

/// What a frame does; a frame ends at a [`Act::Wait`] or during a [`Act::Turn`].
#[derive(Debug, Clone, PartialEq)]
enum Act {
    Key(KeyCode, bool),
    Text(String),
    Pointer(Vec2),
    Click(MouseButton, bool),
    /// Mouse movement still to do, and the time left for it.
    Turn(Vec2, f32),
    Scroll(Vec2),
    /// The gamepad is there from the frame after this one.
    Gamepad,
    PadButton(GamepadButton, f32),
    PadAxis(GamepadAxis, f32),
    Wait(f32),
    /// The request with this number is over.
    Done(u64),
}

#[derive(Resource)]
pub(crate) struct ToolInput {
    acts: VecDeque<Act>,
    /// The last request received and the last one that is over.
    asked: u64,
    finished: u64,
    /// The requests from the first number to the second ended before their time.
    interrupted: Option<(u64, u64, String)>,
    /// Everything must be let go in the next frame.
    release: bool,
    keys: Vec<KeyCode>,
    buttons: Vec<MouseButton>,
    pad_buttons: Vec<GamepadButton>,
    pad_axes: Vec<GamepadAxis>,
    gamepad: Option<Entity>,
    connected: bool,
    /// Where the game sees the pointer, in physical pixels of its window.
    pointer: Option<Vec2>,
    /// The real pointer, while a frame shows the one above.
    real_pointer: Option<Option<Vec2>>,
    wrote_keys: Vec<MessageId<KeyboardInput>>,
    wrote_clicks: Vec<MessageId<MouseButtonInput>>,
    wrote_move: Option<MessageId<CursorMoved>>,
    heard: Instant,
}

impl Default for ToolInput {
    fn default() -> Self {
        Self {
            acts: VecDeque::new(),
            asked: 0,
            finished: 0,
            interrupted: None,
            release: false,
            keys: Vec::new(),
            buttons: Vec::new(),
            pad_buttons: Vec::new(),
            pad_axes: Vec::new(),
            gamepad: None,
            connected: false,
            pointer: None,
            real_pointer: None,
            wrote_keys: Vec::new(),
            wrote_clicks: Vec::new(),
            wrote_move: None,
            heard: Instant::now(),
        }
    }
}

impl ToolInput {
    /// This message of the current frame comes from a tool.
    pub(crate) fn wrote_key(&self, id: MessageId<KeyboardInput>) -> bool {
        self.wrote_keys.contains(&id)
    }

    pub(crate) fn wrote_click(&self, id: MessageId<MouseButtonInput>) -> bool {
        self.wrote_clicks.contains(&id)
    }

    pub(super) fn editor_is_there(&mut self) {
        self.heard = Instant::now();
    }

    /// Something is being played, or held.
    fn busy(&self) -> bool {
        !self.acts.is_empty() || self.connected || self.pointer.is_some() || !self.held().is_empty()
    }

    fn held(&self) -> Vec<String> {
        let mut held: Vec<String> = self.keys.iter().map(|key| format!("{key:?}")).collect();
        held.extend(self.buttons.iter().map(|button| format!("mouse {button:?}")));
        held.extend(self.pad_buttons.iter().map(|button| format!("gamepad {button:?}")));
        held.extend(self.pad_axes.iter().map(|axis| format!("gamepad {axis:?}")));
        held
    }

    fn interrupt(&mut self, why: &str) {
        if self.finished < self.asked {
            self.interrupted = Some((self.finished + 1, self.asked, why.to_owned()));
            self.finished = self.asked;
        }
        self.acts.clear();
        self.release = true;
    }

    fn state(&self, id: u64) -> PlayInputState {
        let interrupted = self.interrupted.as_ref().filter(|(first, last, _)| (*first..=*last).contains(&id)).map(|(.., why)| why.clone());
        PlayInputState { id, done: id <= self.finished, interrupted, held: self.held() }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<ToolInput>()
        // Bevy's picking reads the messages in `First`, everyone else later.
        .add_systems(First, (follow_the_user, play).chain().after(MessageUpdateSystems).before(PickingSystems::Input))
        .add_systems(PreUpdate, keep_held.after(InputSystems))
        // Before `Last`, where a pointer moved by the program moves the real one.
        .add_systems(PostUpdate, give_the_pointer_back);
}

/// The messages of a player.
#[derive(SystemParam)]
struct Out<'w> {
    window: MessageWriter<'w, WindowEvent>,
    keys: MessageWriter<'w, KeyboardInput>,
    clicks: MessageWriter<'w, MouseButtonInput>,
    motion: MessageWriter<'w, MouseMotion>,
    wheel: MessageWriter<'w, MouseWheel>,
    moved: MessageWriter<'w, CursorMoved>,
    pad: MessageWriter<'w, RawGamepadEvent>,
    pad_buttons: MessageWriter<'w, RawGamepadButtonChangedEvent>,
    pad_axes: MessageWriter<'w, RawGamepadAxisChangedEvent>,
    pad_connection: MessageWriter<'w, GamepadConnectionEvent>,
}

impl Out<'_> {
    /// As the window system does: each message by itself, and all of them as [`WindowEvent`].
    fn key(&mut self, tool: &mut ToolInput, message: KeyboardInput) {
        self.window.write(message.clone().into());
        tool.wrote_keys.push(self.keys.write(message));
    }

    fn press_key(&mut self, tool: &mut ToolInput, code: KeyCode, down: bool, window: Entity) {
        if down == tool.keys.contains(&code) {
            return;
        }
        let shift = tool.keys.iter().any(|key| matches!(key, KeyCode::ShiftLeft | KeyCode::ShiftRight));
        let logical_key = logical_key(code, shift);
        let text = match &logical_key {
            Key::Character(text) => Some(text.clone()),
            Key::Space => Some(" ".into()),
            _ => None,
        };
        let state = if down { ButtonState::Pressed } else { ButtonState::Released };
        self.key(tool, KeyboardInput { key_code: code, logical_key, state, text: text.filter(|_| down), repeat: false, window });
        if down {
            tool.keys.push(code);
        } else {
            tool.keys.retain(|key| *key != code);
        }
    }

    fn click(&mut self, tool: &mut ToolInput, button: MouseButton, down: bool, window: Entity) {
        if down == tool.buttons.contains(&button) {
            return;
        }
        let state = if down { ButtonState::Pressed } else { ButtonState::Released };
        let message = MouseButtonInput { button, state, window };
        self.window.write(message.into());
        tool.wrote_clicks.push(self.clicks.write(message));
        if down {
            tool.buttons.push(button);
        } else {
            tool.buttons.retain(|held| *held != button);
        }
    }

    fn pad_button(&mut self, tool: &mut ToolInput, button: GamepadButton, value: f32) {
        let Some(gamepad) = tool.gamepad else { return };
        let message = RawGamepadButtonChangedEvent::new(gamepad, button, value);
        self.pad.write(message.into());
        self.pad_buttons.write(message);
        tool.pad_buttons.retain(|held| *held != button);
        if value != 0.0 {
            tool.pad_buttons.push(button);
        }
    }

    fn pad_axis(&mut self, tool: &mut ToolInput, axis: GamepadAxis, value: f32) {
        let Some(gamepad) = tool.gamepad else { return };
        let message = RawGamepadAxisChangedEvent::new(gamepad, axis, value);
        self.pad.write(message.into());
        self.pad_axes.write(message);
        tool.pad_axes.retain(|held| *held != axis);
        if value != 0.0 {
            tool.pad_axes.push(axis);
        }
    }

    fn connect(&mut self, gamepad: Entity, connection: GamepadConnection) {
        let message = GamepadConnectionEvent::new(gamepad, connection);
        self.pad.write(message.clone().into());
        self.pad_connection.write(message);
    }

    /// Everything goes up, as when a player leaves the room.
    fn let_go(&mut self, tool: &mut ToolInput, window: Entity) {
        for code in tool.keys.clone() {
            self.press_key(tool, code, false, window);
        }
        for button in tool.buttons.clone() {
            self.click(tool, button, false, window);
        }
        for button in tool.pad_buttons.clone() {
            self.pad_button(tool, button, 0.0);
        }
        for axis in tool.pad_axes.clone() {
            self.pad_axis(tool, axis, 0.0);
        }
        tool.pointer = None;
    }
}

/// The user's pointer over the game takes the place of the tool's.
fn follow_the_user(mut tool: ResMut<ToolInput>, mut moves: MessageReader<CursorMoved>) {
    if moves.read_with_id().any(|(_, id)| Some(id) != tool.wrote_move) {
        tool.pointer = None;
    }
}

/// Whether the game runs, and whether what is pressed is for the editor around it. A game
/// in a window of its own (that of another player of Play) always gets everything.
fn for_the_game(state: Option<&EditorState>) -> (bool, bool) {
    state.map_or((true, false), |state| (state.playing, state.input_is_for_editor()))
}

fn play(
    mut tool: ResMut<ToolInput>,
    state: Option<Res<EditorState>>,
    time: Res<Time<Real>>,
    mut window: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    pads: Query<(), With<EditorOnly>>,
    mut out: Out,
    mut commands: Commands,
) {
    let tool = &mut *tool;
    tool.wrote_keys.clear();
    tool.wrote_clicks.clear();
    if !tool.busy() && !tool.release {
        return;
    }
    let Ok((entity, mut window)) = window.single_mut() else { return };
    let (playing, for_editor) = for_the_game(state.as_deref());
    if !playing {
        tool.interrupt("Play ended");
    } else if for_editor {
        tool.interrupt("the game no longer receives the input (`play.possess` gives it back)");
    } else if tool.heard.elapsed() > EDITOR_GONE {
        tool.interrupt("the editor went away");
    }
    if std::mem::take(&mut tool.release) {
        out.let_go(tool, entity);
        if !playing
            && std::mem::take(&mut tool.connected)
            && let Some(gamepad) = tool.gamepad.filter(|gamepad| pads.contains(*gamepad))
        {
            out.connect(gamepad, GamepadConnection::Disconnected);
        }
    }

    let dt = time.delta_secs();
    if let Some(Act::Wait(left)) = tool.acts.front_mut() {
        *left -= dt;
        if *left <= 0.0 {
            tool.acts.pop_front();
        }
    }
    while let Some(act) = tool.acts.pop_front() {
        match act {
            Act::Key(code, down) => out.press_key(tool, code, down, entity),
            Act::Text(text) => {
                for character in text.chars() {
                    let (key_code, logical_key) = match character {
                        '\n' => (KeyCode::Enter, Key::Enter),
                        '\t' => (KeyCode::Tab, Key::Tab),
                        // No place on the keyboard: a game that walks with W stands still.
                        ' ' => (KeyCode::Unidentified(NativeKeyCode::Unidentified), Key::Space),
                        other => (KeyCode::Unidentified(NativeKeyCode::Unidentified), Key::Character(other.to_string().into())),
                    };
                    let text = (!character.is_control()).then(|| character.to_string().into());
                    for state in [ButtonState::Pressed, ButtonState::Released] {
                        let text = text.clone().filter(|_| state.is_pressed());
                        out.key(tool, KeyboardInput { key_code, logical_key: logical_key.clone(), state, text, repeat: false, window: entity });
                    }
                }
            }
            Act::Pointer(at) => {
                let scale = window.scale_factor();
                let from = tool.pointer.or(window.physical_cursor_position());
                let message = CursorMoved { window: entity, position: at / scale, delta: from.map(|from| (at - from) / scale) };
                out.window.write(message.clone().into());
                tool.wrote_move = Some(out.moved.write(message));
                tool.pointer = Some(at);
            }
            Act::Click(button, down) => out.click(tool, button, down, entity),
            Act::Turn(by, left) => {
                let part = if left <= dt { by } else { by * dt / left };
                let message = MouseMotion { delta: part };
                out.window.write(message.into());
                out.motion.write(message);
                // The last part has its frame too.
                tool.acts.push_front(if left <= dt { Act::Wait(0.0) } else { Act::Turn(by - part, left - dt) });
                break;
            }
            Act::Scroll(by) => {
                let message = MouseWheel { unit: MouseScrollUnit::Line, x: by.x, y: by.y, window: entity, phase: TouchPhase::Moved };
                out.window.write(message.into());
                out.wheel.write(message);
            }
            Act::Gamepad => {
                if tool.connected && tool.gamepad.is_some_and(|gamepad| pads.contains(gamepad)) {
                    continue;
                }
                let gamepad = tool.gamepad.filter(|gamepad| pads.contains(*gamepad)).unwrap_or_else(|| commands.spawn(EditorOnly).id());
                out.connect(gamepad, GamepadConnection::Connected { name: "Oxide tool gamepad".into(), vendor_id: None, product_id: None });
                tool.gamepad = Some(gamepad);
                tool.connected = true;
                tool.acts.push_front(Act::Wait(0.0));
                break;
            }
            Act::PadButton(button, value) => out.pad_button(tool, button, value),
            Act::PadAxis(axis, value) => out.pad_axis(tool, axis, value),
            Act::Wait(left) => {
                tool.acts.push_front(Act::Wait(left));
                break;
            }
            Act::Done(id) => tool.finished = tool.finished.max(id),
        }
    }

    if let Some(at) = tool.pointer {
        // What Bevy's UI and the games ask the window for.
        let window = window.bypass_change_detection();
        tool.real_pointer = Some(window.physical_cursor_position());
        window.set_physical_cursor_position(Some(at.as_dvec2()));
    }
}

/// The user going to another window makes Bevy let go of every key; the ones a tool
/// holds stay down.
fn keep_held(tool: Res<ToolInput>, state: Option<Res<EditorState>>, mut keys: ResMut<ButtonInput<KeyCode>>) {
    if state.is_some_and(|state| !state.viewing_game() || state.input_is_for_editor()) {
        return;
    }
    for key in &tool.keys {
        if !keys.pressed(*key) {
            keys.press(*key);
            keys.clear_just_pressed(*key);
            keys.clear_just_released(*key);
        }
    }
}

fn give_the_pointer_back(mut tool: ResMut<ToolInput>, mut window: Query<&mut Window, With<PrimaryWindow>>) {
    if tool.real_pointer.is_none() {
        return;
    }
    let real = tool.real_pointer.take().flatten();
    let Ok(mut window) = window.single_mut() else { return };
    // Where the game itself put the pointer in the meantime, it stays.
    if window.physical_cursor_position() == tool.pointer {
        window.bypass_change_detection().set_physical_cursor_position(real.map(|at: Vec2| -> DVec2 { at.as_dvec2() }));
    }
}

pub(super) fn input(
    In(params): In<Option<Value>>,
    state: Option<Res<EditorState>>,
    tool: Option<ResMut<ToolInput>>,
    window: Query<(&Window, Option<&RawHandleWrapper>), With<PrimaryWindow>>,
) -> BrpResult {
    let request: PlayInput = crate::parse_params(params)?;
    let (playing, for_editor) = for_the_game(state.as_deref());
    let mut tool = tool.ok_or_else(|| crate::internal_error("editor tools are not active"))?;
    tool.editor_is_there();
    if request.release {
        tool.interrupt("everything was released");
    }
    if request.steps.is_empty() {
        return super::to_json(PlayInputState { id: tool.finished, done: true, ..default() });
    }
    if !playing {
        return Err(crate::invalid_params("the game receives input only during Play: use `play.start`"));
    }
    if for_editor {
        return Err(crate::invalid_params(
            "the game does not receive input now: its camera is detached (F8) or the mouse is free (Shift+F1); `play.possess` gives it back",
        ));
    }
    let (window, handle) = window.single().map_err(|_| crate::internal_error("the game has no window"))?;
    let corner = handle.and_then(crate::host_window::hwnd_of).and_then(crate::host_window::place_in_host).unwrap_or(IVec2::ZERO);
    let size = window.physical_size();
    let acts = acts(&request.steps, |[x, y]| {
        let at = Vec2::new(x, y) - corner.as_vec2();
        if at.cmplt(Vec2::ZERO).any() || at.cmpge(size.as_vec2()).any() {
            let end = corner + size.as_ivec2();
            return Err(format!("({x}, {y}) is outside the game, that goes from ({}, {}) to ({}, {}) in the picture", corner.x, corner.y, end.x, end.y));
        }
        Ok(at)
    })
    .map_err(crate::invalid_params)?;
    tool.asked += 1;
    let id = tool.asked;
    tool.acts.extend(acts);
    tool.acts.push_back(Act::Done(id));
    super::to_json(tool.state(id))
}

pub(super) fn input_state(In(params): In<Option<Value>>, tool: Option<ResMut<ToolInput>>) -> BrpResult {
    let asked: PlayInputState = crate::parse_params(params)?;
    let mut tool = tool.ok_or_else(|| crate::internal_error("editor tools are not active"))?;
    tool.editor_is_there();
    super::to_json(tool.state(asked.id))
}

/// The steps of a request as things a frame can do. All of them are checked before the
/// first one happens.
fn acts(steps: &[InputStep], place: impl Fn([f32; 2]) -> Result<Vec2, String>) -> Result<Vec<Act>, String> {
    let mut acts = Vec::new();
    let mut total = 0.0;
    let mut lasts = |seconds: Option<f32>, default: f32| {
        let seconds = seconds.unwrap_or(default);
        if !seconds.is_finite() || seconds < 0.0 {
            return Err(format!("{seconds} is not a time in seconds"));
        }
        total += seconds;
        if total > MAX_SECONDS {
            return Err(format!("a request lasts at most {MAX_SECONDS} seconds: hold a key with press \"down\", or send more than one"));
        }
        Ok(seconds)
    };
    for step in steps {
        match step {
            InputStep::Key { key, press, seconds } => {
                let code = key_code(key)?;
                match press {
                    Press::Tap => acts.extend([Act::Key(code, true), Act::Wait(lasts(*seconds, TAP_SECONDS)?), Act::Key(code, false)]),
                    Press::Down => acts.extend([Act::Key(code, true), Act::Wait(lasts(*seconds, 0.0)?)]),
                    Press::Up => acts.push(Act::Key(code, false)),
                }
            }
            InputStep::Mouse { at, by, button, press, scroll, seconds } => {
                if at.is_none() && by.is_none() && button.is_none() && scroll.is_none() {
                    return Err("the mouse has nothing to do: give `at`, `by`, `button` or `scroll`".into());
                }
                if let Some(at) = at {
                    // A frame over the button before the click, as with a hand.
                    acts.extend([Act::Pointer(place(*at)?), Act::Wait(0.0)]);
                }
                let button = button.as_deref().map(|name| named::<MouseButton>("mouse button", name, "Left, Right, Middle, Back or Forward")).transpose()?;
                if let Some(button) = button.filter(|_| *press != Press::Up) {
                    acts.push(Act::Click(button, true));
                }
                match by {
                    Some(by) => acts.push(Act::Turn(vector(*by)?, lasts(*seconds, 0.0)?)),
                    None if button.is_some() && *press == Press::Tap => acts.push(Act::Wait(lasts(*seconds, TAP_SECONDS)?)),
                    None => acts.push(Act::Wait(lasts(*seconds, 0.0)?)),
                }
                if let Some(button) = button.filter(|_| *press != Press::Down) {
                    acts.push(Act::Click(button, false));
                }
                if let Some(scroll) = scroll {
                    acts.push(Act::Scroll(vector(*scroll)?));
                }
            }
            InputStep::Text { text } => acts.push(Act::Text(text.clone())),
            InputStep::Gamepad { button, axis, value, press, seconds } => {
                let value = value.unwrap_or(1.0);
                if !(-1.0..=1.0).contains(&value) {
                    return Err(format!("{value} is not between -1 and 1"));
                }
                let act: Box<dyn Fn(f32) -> Act> = match (button, axis) {
                    (Some(button), None) => {
                        let button = named("gamepad button", button, "South, East, North, West, Start, Select, DPadUp, LeftTrigger or RightTrigger2")?;
                        Box::new(move |value| Act::PadButton(button, value))
                    }
                    (None, Some(axis)) => {
                        let axis = named("gamepad axis", axis, "LeftStickX, LeftStickY, RightStickX or RightStickY")?;
                        Box::new(move |value| Act::PadAxis(axis, value))
                    }
                    _ => return Err("give the gamepad either a `button` or an `axis`".into()),
                };
                acts.push(Act::Gamepad);
                match press {
                    Press::Tap => acts.extend([act(value), Act::Wait(lasts(*seconds, TAP_SECONDS)?), act(0.0)]),
                    Press::Down => acts.extend([act(value), Act::Wait(lasts(*seconds, 0.0)?)]),
                    Press::Up => acts.push(act(0.0)),
                }
            }
            InputStep::Wait { seconds } => acts.push(Act::Wait(lasts(Some(*seconds), 0.0)?)),
        }
        // Each step has at least a frame of its own.
        acts.push(Act::Wait(0.0));
    }
    Ok(acts)
}

fn vector([x, y]: [f32; 2]) -> Result<Vec2, String> {
    let vector = Vec2::new(x, y);
    if vector.is_finite() { Ok(vector) } else { Err(format!("({x}, {y}) is not a movement")) }
}

/// A key or button by the name it has in the code.
fn named<T: DeserializeOwned>(what: &str, name: &str, some: &str) -> Result<T, String> {
    serde_json::from_value(Value::String(name.to_owned())).map_err(|_| format!("unknown {what} {name:?}: use a name such as {some}"))
}

/// `KeyW`; `w` and `1` too.
fn key_code(name: &str) -> Result<KeyCode, String> {
    let mut characters = name.chars();
    let full = match (characters.next(), characters.next()) {
        (Some(letter), None) if letter.is_ascii_alphabetic() => format!("Key{}", letter.to_ascii_uppercase()),
        (Some(digit), None) if digit.is_ascii_digit() => format!("Digit{digit}"),
        _ => name.to_owned(),
    };
    named("key", &full, "KeyW, Digit1, Space, Enter, Escape, ArrowUp, ShiftLeft or F1")
}

/// What the key writes on an English keyboard.
fn logical_key(code: KeyCode, shift: bool) -> Key {
    let name = format!("{code:?}");
    if let Some(letter) = name.strip_prefix("Key").filter(|letter| letter.len() == 1) {
        return Key::Character(if shift { letter.into() } else { letter.to_lowercase().into() });
    }
    if let Some(digit) = name.strip_prefix("Digit").or_else(|| name.strip_prefix("Numpad")).filter(|digit| digit.len() == 1) {
        return Key::Character(digit.into());
    }
    // `Enter`, `ArrowUp` and `F1` have the same name; `ShiftLeft` is `Shift`.
    let short = name.strip_suffix("Left").or_else(|| name.strip_suffix("Right")).filter(|_| !name.starts_with("Arrow")).unwrap_or(&name);
    serde_json::from_value(Value::String(short.to_owned())).unwrap_or(Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::InputPlugin;
    use bevy::time::TimeUpdateStrategy;

    const FRAME: f32 = 0.02;

    fn game() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, InputPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(FRAME)))
            .insert_resource(EditorState { playing: true, ..default() })
            .add_message::<WindowEvent>()
            .add_message::<CursorMoved>();
        plugin(&mut app);
        let mut window = Window::default();
        window.resolution.set_physical_resolution(800, 600);
        app.world_mut().spawn((window, PrimaryWindow));
        app.update();
        app
    }

    fn send(app: &mut App, steps: Value) -> Result<PlayInputState, String> {
        use bevy::ecs::system::RunSystemOnce;
        let reply = app.world_mut().run_system_once_with(input, Some(serde_json::json!({ "steps": steps }))).unwrap();
        reply.map(|reply| serde_json::from_value(reply).unwrap()).map_err(|err| err.message)
    }

    fn keys(app: &App) -> &ButtonInput<KeyCode> {
        app.world().resource::<ButtonInput<KeyCode>>()
    }

    fn tool(app: &App) -> &ToolInput {
        app.world().resource::<ToolInput>()
    }

    #[test]
    fn the_systems_start() {
        let mut world = World::new();
        IntoSystem::into_system(follow_the_user).initialize(&mut world);
        IntoSystem::into_system(play).initialize(&mut world);
        IntoSystem::into_system(keep_held).initialize(&mut world);
        IntoSystem::into_system(give_the_pointer_back).initialize(&mut world);
        IntoSystem::into_system(input).initialize(&mut world);
        IntoSystem::into_system(input_state).initialize(&mut world);
    }

    #[test]
    fn a_key_is_held_for_its_time_and_the_next_one_waits() {
        let mut app = game();
        let state = send(&mut app, serde_json::json!([{ "do": "key", "key": "w", "seconds": 0.2 }, { "do": "key", "key": "Space" }])).unwrap();
        assert!(!state.done);
        let mut held = 0;
        let mut both = false;
        let mut jumps = 0;
        for _ in 0..40 {
            app.update();
            held += usize::from(keys(&app).pressed(KeyCode::KeyW));
            both |= keys(&app).pressed(KeyCode::KeyW) && keys(&app).pressed(KeyCode::Space);
            jumps += usize::from(keys(&app).just_pressed(KeyCode::Space));
        }
        assert!((10..=11).contains(&held), "{held} frames");
        assert!(!both);
        assert_eq!(jumps, 1);
        let state = tool(&app).state(state.id);
        assert!(state.done && state.interrupted.is_none() && state.held.is_empty(), "{state:?}");
    }

    #[test]
    fn stop_lets_go_of_everything() {
        let mut app = game();
        send(&mut app, serde_json::json!([{ "do": "key", "key": "KeyW", "press": "down" }, { "do": "mouse", "button": "Left", "press": "down" }])).unwrap();
        let waiting = send(&mut app, serde_json::json!([{ "do": "wait", "seconds": 9.0 }])).unwrap();
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(tool(&app).held(), ["KeyW", "mouse Left"]);
        // The user goes to another window: what the tool holds stays down.
        app.world_mut().write_message(bevy::input::keyboard::KeyboardFocusLost);
        app.update();
        assert!(keys(&app).pressed(KeyCode::KeyW));
        app.world_mut().resource_mut::<EditorState>().playing = false;
        app.update();
        assert!(!keys(&app).pressed(KeyCode::KeyW));
        assert!(!app.world().resource::<ButtonInput<MouseButton>>().pressed(MouseButton::Left));
        let state = tool(&app).state(waiting.id);
        assert_eq!((state.done, state.interrupted.as_deref()), (true, Some("Play ended")));
        let refused = send(&mut app, serde_json::json!([{ "do": "key", "key": "KeyW" }])).unwrap_err();
        assert!(refused.contains("play.start"), "{refused}");
    }

    #[test]
    fn a_detached_camera_refuses_the_input() {
        let mut app = game();
        send(&mut app, serde_json::json!([{ "do": "key", "key": "KeyW", "press": "down" }])).unwrap();
        app.update();
        app.world_mut().resource_mut::<EditorState>().ejected = true;
        app.update();
        assert!(!keys(&app).pressed(KeyCode::KeyW));
        assert!(send(&mut app, serde_json::json!([{ "do": "key", "key": "KeyW" }])).unwrap_err().contains("play.possess"));
    }

    #[test]
    fn the_pointer_is_the_games_alone() {
        #[derive(Resource, Default)]
        struct Seen(Vec<Option<Vec2>>, Vec2);
        let mut app = game();
        app.init_resource::<Seen>().add_systems(
            Update,
            |mut seen: ResMut<Seen>, window: Query<&Window>, motion: Res<bevy::input::mouse::AccumulatedMouseMotion>| {
                seen.0.push(window.single().unwrap().physical_cursor_position());
                seen.1 += motion.delta;
            },
        );
        send(&mut app, serde_json::json!([{ "do": "mouse", "at": [400, 300], "button": "Left" }, { "do": "mouse", "by": [30, -12], "seconds": 0.1 }])).unwrap();
        for _ in 0..20 {
            app.update();
            let real = app.world_mut().query::<&Window>().single(app.world()).unwrap().physical_cursor_position();
            assert_eq!(real, None, "the real pointer never moves");
        }
        let seen = app.world().resource::<Seen>();
        assert!(seen.0.iter().all(|at| *at == Some(Vec2::new(400.0, 300.0))), "{:?}", seen.0);
        assert!((seen.1 - Vec2::new(30.0, -12.0)).length() < 1e-3, "{}", seen.1);
        assert!(send(&mut app, serde_json::json!([{ "do": "mouse", "at": [801, 3] }])).unwrap_err().contains("outside the game"));
        // The user's own mouse passes over the game.
        let window = app.world_mut().query_filtered::<Entity, With<Window>>().single(app.world()).unwrap();
        app.world_mut().write_message(CursorMoved { window, position: Vec2::ONE, delta: None });
        app.update();
        assert_eq!(tool(&app).pointer, None);
    }

    #[test]
    fn a_gamepad_comes_and_goes() {
        let mut app = game();
        send(&mut app, serde_json::json!([{ "do": "gamepad", "axis": "LeftStickY", "press": "down" }, { "do": "gamepad", "button": "South", "press": "down" }])).unwrap();
        for _ in 0..5 {
            app.update();
        }
        let pad = |app: &mut App| {
            app.world_mut().query::<&Gamepad>().iter(app.world()).map(|pad| (pad.pressed(GamepadButton::South), pad.get(GamepadAxis::LeftStickY))).collect::<Vec<_>>()
        };
        assert_eq!(pad(&mut app), [(true, Some(1.0))]);
        app.world_mut().resource_mut::<EditorState>().playing = false;
        app.update();
        app.update();
        assert_eq!(pad(&mut app), []);
        app.world_mut().resource_mut::<EditorState>().playing = true;
        send(&mut app, serde_json::json!([{ "do": "gamepad", "button": "South" }])).unwrap();
        app.update();
        app.update();
        assert_eq!(pad(&mut app), [(true, Some(0.0))]);
    }

    #[test]
    fn a_tool_without_an_editor_lets_go() {
        let mut app = game();
        send(&mut app, serde_json::json!([{ "do": "key", "key": "KeyW", "press": "down" }])).unwrap();
        app.update();
        app.world_mut().resource_mut::<ToolInput>().heard = Instant::now() - EDITOR_GONE * 2;
        app.update();
        assert!(!keys(&app).pressed(KeyCode::KeyW));
    }

    #[test]
    fn names_and_mistakes() {
        assert_eq!(key_code("w"), Ok(KeyCode::KeyW));
        assert_eq!(key_code("1"), Ok(KeyCode::Digit1));
        assert_eq!(key_code("ArrowUp"), Ok(KeyCode::ArrowUp));
        assert!(key_code("Forward").unwrap_err().contains("KeyW"));
        assert_eq!(logical_key(KeyCode::KeyW, true), Key::Character("W".into()));
        assert_eq!(logical_key(KeyCode::ShiftLeft, false), Key::Shift);
        assert_eq!(logical_key(KeyCode::ArrowLeft, false), Key::ArrowLeft);
        assert_eq!(logical_key(KeyCode::Escape, false), Key::Escape);
        let steps = |value: Value| serde_json::from_value::<Vec<InputStep>>(value).map_err(|err| err.to_string()).and_then(|steps| acts(&steps, |at| Ok(at.into())));
        assert!(steps(serde_json::json!([{ "do": "mouse" }])).is_err());
        assert!(steps(serde_json::json!([{ "do": "gamepad", "button": "South", "axis": "LeftStickX" }])).is_err());
        assert!(steps(serde_json::json!([{ "do": "wait", "seconds": 60 }])).is_err());
        assert!(steps(serde_json::json!([{ "do": "wait", "seconds": -1 }])).is_err());
        assert!(steps(serde_json::json!([{ "do": "key", "key": "KeyW", "second": 1 }])).is_err());
    }
}
