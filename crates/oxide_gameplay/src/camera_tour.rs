//! Camera Tour: a Camera Rail the player goes into and out of with a key
//! (`docs/camera-rail.md`).
//!
//! With a [`CameraTour`] on the camera of a rail, a key (C) takes the player
//! into the shot, along the `blend_in` of the rail, and the run starts by
//! itself. Meanwhile the player's controls are off and the mouse is free;
//! Space holds the run and lets it go on, and the same key (or the end of the
//! rail) goes back to the player along `blend_out`, for example through black.
//! Any moment of the run can be reached by moving the bar, and the places worth
//! seeing ([`TourStop`]) with a click or with the arrows.
//!
//! What the screen shows is a document of the game UI: it reads
//! [`CameraTourState`], writes its `time` and presses the input actions
//! ([`actions`]), so a game draws its own by copying the file.

use bevy::prelude::*;

use crate::camera_rail::{CameraRail, CameraRailCommand, CameraRailSystems, RailAction, RailEnd, RailPlayer};
use crate::character::game_running;
use crate::flow::GameState;
use crate::input::{ActionDef, ActionKind, ActionState, InputActionSystems, InputAppExt, InputMap};
use crate::view::{GameView, ViewCommand};

/// The input actions of a tour. They are rebound like all the others.
pub mod actions {
    /// Into the tour and out of it.
    pub const TOGGLE: &str = "camera_tour";
    /// Holds the run, lets it go on.
    pub const PLAY_PAUSE: &str = "camera_tour_play";
    /// To the next stop.
    pub const NEXT: &str = "camera_tour_next";
    /// To the start of this stop, or to the one before when it has just begun.
    pub const PREVIOUS: &str = "camera_tour_previous";
}

const CONTEXT: &str = "camera_tour";
const RUNNING_CONTEXT: &str = "camera_tour_running";

/// Moving the bar never gets closer to the end than this, in seconds: the end
/// is the way out, and nobody wants to leave by dragging a little too far.
const BEFORE_THE_END: f32 = 0.25;
/// "Previous" goes to the start of the stop one is at, unless it began less
/// than this ago.
const JUST_BEGUN: f32 = 2.0;

/// Lets the player go into this Camera Rail and out of it. One per level: with
/// more, the first one counts.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(CameraRail)]
pub struct CameraTour {
    /// What the invitation says next to the key (`@key`: a string of the game).
    pub title: String,
    /// The UI document with the invitation and the controls (`.oxui`); empty: none.
    pub document: String,
    /// The places the player can go straight to, in the order of the run.
    pub stops: Vec<TourStop>,
}

/// A place of a tour with a name.
#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default)]
pub struct TourStop {
    /// What the screen calls it (`@key`: a string of the game).
    pub title: String,
    /// When the run gets there, in seconds from its start.
    pub seconds: f32,
}

/// The document that comes with the engine.
pub const DOCUMENT: &str = "ui/screens/camera_tour.oxui";

impl Default for CameraTour {
    fn default() -> Self {
        Self { title: "@camera_tour.enter".into(), document: DOCUMENT.into(), stops: Vec::new() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Out,
    /// Asked for; the view is not there yet.
    Entering(Entity),
    In(Entity),
    /// The view is leaving: the rail stops once nobody sees it.
    Leaving(Entity),
}

/// How the tour of the level is going, for the UI and the scripts.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct CameraTourState {
    /// There is a tour and the player can go into it now.
    pub available: bool,
    /// The game is seen through it.
    pub running: bool,
    /// The run goes on (false: held).
    pub playing: bool,
    pub title: String,
    /// The keys as they are bound now ("C", "Space").
    pub key: String,
    pub play_key: String,
    /// Seconds from the start. Writing it goes to that moment: the bar does.
    pub time: f32,
    /// Seconds of the whole run.
    pub seconds: f32,
    /// 0..1 of the way.
    pub progress: f32,
    pub stops: Vec<TourStopState>,
    #[reflect(ignore)]
    stage: Stage,
    /// The `time` written here: another value is somebody asking to go there.
    #[reflect(ignore)]
    shown: f32,
    /// The run waits for the mouse to let go of the bar, then goes on.
    #[reflect(ignore)]
    held: bool,
}

/// A [`TourStop`], for the UI.
#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default)]
pub struct TourStopState {
    pub title: String,
    pub seconds: f32,
    /// 0..1 of the time of the run: where it goes on the bar.
    pub place: f32,
    /// The run is between this stop and the next.
    pub here: bool,
}

/// The tours, in `Update`: after the input of the frame, before the rails move.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CameraTourSystems;

pub(crate) fn plugin(app: &mut App) {
    // Above the controllers: during a tour Space does not jump.
    app.add_input_context(CONTEXT, 20, false)
        .add_input_context(RUNNING_CONTEXT, 21, false)
        .add_input_action(ActionDef::new(actions::TOGGLE, ActionKind::Button, CONTEXT).bind(KeyCode::KeyC).bind(GamepadButton::North).local())
        .add_input_action(ActionDef::new(actions::PLAY_PAUSE, ActionKind::Button, RUNNING_CONTEXT).bind(KeyCode::Space).bind(GamepadButton::South).local())
        .add_input_action(ActionDef::new(actions::NEXT, ActionKind::Button, RUNNING_CONTEXT).bind(KeyCode::ArrowRight).bind(GamepadButton::RightTrigger).local())
        .add_input_action(ActionDef::new(actions::PREVIOUS, ActionKind::Button, RUNNING_CONTEXT).bind(KeyCode::ArrowLeft).bind(GamepadButton::LeftTrigger).local())
        .register_type::<CameraTour>()
        .register_type::<CameraTourState>()
        .init_resource::<CameraTourState>()
        .add_systems(PreUpdate, activate_contexts.before(InputActionSystems))
        .add_systems(Update, (run_tour.run_if(game_running), forget_tour.run_if(not(game_running))).in_set(CameraTourSystems))
        // The UI is synchronised after the rails have moved.
        .add_systems(PostUpdate, show_tour.after(CameraRailSystems).run_if(game_running));
}

fn activate_contexts(state: Res<CameraTourState>, map: Option<ResMut<InputMap>>) {
    let Some(mut map) = map else { return };
    for (context, wanted) in [(CONTEXT, state.available || state.running), (RUNNING_CONTEXT, state.running)] {
        if map.is_context_active(context) != wanted {
            map.set_context_active(context, wanted);
        }
    }
}

/// The stop the run is at: the last one that has begun.
fn stop_at(stops: &[TourStopState], time: f32) -> Option<usize> {
    stops.iter().rposition(|stop| stop.seconds <= time)
}

/// Where "next" and "previous" go from a moment of the run; `None`: nowhere.
fn step(stops: &[TourStopState], time: f32, forward: bool) -> Option<f32> {
    let here = stop_at(stops, time);
    let to = match (here, forward) {
        (here, true) => here.map_or(0, |here| here + 1),
        (Some(here), false) if time - stops[here].seconds >= JUST_BEGUN => here,
        (Some(here), false) => here.saturating_sub(1),
        (None, false) => return (!stops.is_empty()).then_some(0.0),
    };
    stops.get(to).map(|stop| stop.seconds)
}

#[allow(clippy::too_many_arguments)]
fn run_tour(
    input: Res<ActionState>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    view: Res<GameView>,
    tours: Query<(Entity, &RailPlayer), With<CameraTour>>,
    mut state: ResMut<CameraTourState>,
    mut views: MessageWriter<ViewCommand>,
    mut rails: MessageWriter<CameraRailCommand>,
) {
    let toggle = input.just_pressed(actions::TOGGLE);
    let stage = match state.stage {
        // Another level: that tour is no longer there.
        Stage::Entering(tour) | Stage::In(tour) | Stage::Leaving(tour) if !tours.contains(tour) => Stage::Out,
        Stage::Out => {
            // A rail that opens the level by itself, or that a script starts, is a tour too.
            let on = tours.iter().map(|(entity, _)| entity).find(|entity| view.is_on(*entity));
            match on {
                Some(tour) => Stage::In(tour),
                None if toggle && state.available => match tours.iter().map(|(entity, _)| entity).min() {
                    Some(tour) => {
                        // From the start, also when a script left it halfway.
                        rails.write(CameraRailCommand::new(tour, RailAction::Stop));
                        rails.write(CameraRailCommand::play(tour));
                        Stage::Entering(tour)
                    }
                    None => Stage::Out,
                },
                None => Stage::Out,
            }
        }
        Stage::Entering(tour) if view.is_on(tour) => Stage::In(tour),
        // The rail has no spline, or does not take the view: there is no tour.
        Stage::Entering(_) => Stage::Out,
        Stage::In(tour) => {
            if toggle {
                views.write(ViewCommand::back());
                Stage::Leaving(tour)
            } else if view.camera() != Some(tour) {
                // At its end, or because the game went elsewhere.
                Stage::Leaving(tour)
            } else {
                let playing = tours.get(tour).is_ok_and(|(_, player)| player.is_playing());
                let pressed = mouse.is_some_and(|mouse| mouse.pressed(MouseButton::Left));
                // The bar, a stop on the screen or the arrows.
                let mut to = (state.time != state.shown).then_some(state.time);
                for (action, forward) in [(actions::NEXT, true), (actions::PREVIOUS, false)] {
                    if input.just_pressed(action) {
                        to = step(&state.stops, state.time, forward).or(to);
                    }
                }
                if let Some(to) = to {
                    let to = if to.is_finite() { to.clamp(0.0, (state.seconds - BEFORE_THE_END).max(0.0)) } else { 0.0 };
                    rails.write(CameraRailCommand::new(tour, RailAction::Seek(to)));
                    (state.time, state.shown) = (to, to);
                    // Under the mouse the bar would run away from it.
                    if pressed && playing {
                        rails.write(CameraRailCommand::new(tour, RailAction::Pause));
                        state.held = true;
                    }
                }
                if input.just_pressed(actions::PLAY_PAUSE) {
                    let playing = playing || state.held;
                    state.held = false;
                    rails.write(CameraRailCommand::new(tour, if playing { RailAction::Pause } else { RailAction::Play }));
                } else if state.held && !pressed {
                    state.held = false;
                    rails.write(CameraRailCommand::play(tour));
                }
                Stage::In(tour)
            }
        }
        // Until the black (or for the whole way back) the shot is still seen.
        Stage::Leaving(tour) if view.is_on(tour) || view.blending().is_some() => Stage::Leaving(tour),
        Stage::Leaving(tour) => {
            rails.write(CameraRailCommand::new(tour, RailAction::Stop));
            Stage::Out
        }
    };
    if state.stage != stage {
        state.stage = stage;
    }
}

fn show_tour(
    view: Res<GameView>,
    game: Option<Res<State<GameState>>>,
    map: Option<Res<InputMap>>,
    tours: Query<(Entity, &CameraTour, &CameraRail, &RailPlayer)>,
    mut state: ResMut<CameraTourState>,
) {
    let current = match state.stage {
        Stage::Entering(tour) | Stage::In(tour) => tours.get(tour).ok(),
        Stage::Out | Stage::Leaving(_) => None,
    };
    let next = tours.iter().min_by_key(|(entity, ..)| *entity);
    let key = |action: &str| {
        let binding = map.as_ref().and_then(|map| map.action(action)?.bindings.first().map(|binding| binding.source.label()));
        binding.unwrap_or_default()
    };
    let mut shown = CameraTourState { stage: state.stage, held: state.held && matches!(state.stage, Stage::In(_)), ..default() };
    if let Some((_, tour, rail, player)) = current.or(next) {
        let run = player.run(rail);
        shown.available = state.stage == Stage::Out
            && view.is_own()
            && player.track().is_some()
            && rail.take_view
            && game.is_none_or(|game| *game.get() == GameState::Playing);
        shown.title = tour.title.clone();
        shown.key = key(actions::TOGGLE);
        shown.play_key = key(actions::PLAY_PAUSE);
        shown.seconds = run.seconds;
        shown.stops = tour
            .stops
            .iter()
            .filter(|stop| (0.0..run.seconds).contains(&stop.seconds))
            .map(|stop| TourStopState { title: stop.title.clone(), seconds: stop.seconds, place: stop.seconds / run.seconds, here: false })
            .collect();
        shown.stops.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
    }
    if let Some((_, _, rail, player)) = current {
        let run = player.run(rail);
        shown.running = true;
        shown.playing = player.is_playing() || shown.held;
        let time = if rail.at_end == RailEnd::Loop && run.seconds > 0.0 { player.time().rem_euclid(run.seconds) } else { player.time() };
        // Written since the tour last looked: it goes there at the next frame.
        (shown.time, shown.shown) = if state.running && state.time != state.shown { (state.time, state.shown) } else { (time, time) };
        if let Some(here) = stop_at(&shown.stops, shown.time) {
            shown.stops[here].here = true;
        }
        shown.progress = if run.length > 0.0 { (player.distance(rail) / run.length).clamp(0.0, 1.0) } else { 0.0 };
    }
    state.set_if_neq(shown);
}

/// Play stopped.
fn forget_tour(mut state: ResMut<CameraTourState>) {
    state.set_if_neq(CameraTourState::default());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::PlayerControls;
    use crate::input::InjectedInput;
    use crate::view::ViewBlend;
    use bevy::state::app::StatesPlugin;
    use oxide_spline::Spline;
    use std::time::Duration;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(activate_contexts).initialize(&mut world);
        IntoSystem::into_system(run_tour).initialize(&mut world);
        IntoSystem::into_system(show_tour).initialize(&mut world);
        IntoSystem::into_system(forget_tour).initialize(&mut world);
    }

    struct Game {
        app: App,
        player: Entity,
        tour: Entity,
    }

    impl Game {
        fn new(rail: CameraRail) -> Self {
            let mut app = App::new();
            app.add_plugins((bevy::app::TaskPoolPlugin::default(), bevy::transform::TransformPlugin, StatesPlugin, bevy::input::InputPlugin))
                .init_resource::<Time>()
                .init_resource::<Time<Real>>()
                .insert_state(GameState::Playing)
                .add_plugins((
                    crate::input::plugin,
                    crate::character::plugin,
                    crate::cameraman::plugin,
                    crate::camera_rail::plugin,
                    crate::view::plugin,
                    plugin,
                ));
            let player = app
                .world_mut()
                .spawn((Camera3d::default(), Projection::default(), crate::character::FirstPersonCamera::default(), Transform::from_xyz(-50.0, 0.0, 0.0)))
                .id();
            let path = app.world_mut().spawn((Spline::path([Vec3::ZERO, Vec3::new(20.0, 0.0, 0.0)]), Transform::default())).id();
            let tour = app.world_mut().spawn((CameraTour::default(), rail, Transform::default(), ChildOf(path))).id();
            let mut game = Self { app, player, tour };
            game.step(0.01);
            game.step(0.01);
            game
        }

        fn step(&mut self, seconds: f32) {
            self.app.world_mut().resource_mut::<Time>().advance_by(Duration::from_secs_f32(seconds));
            self.app.update();
        }

        fn press(&mut self, action: &str) {
            self.app.world_mut().resource_mut::<InjectedInput>().tap(action);
            self.step(0.01);
        }

        fn state(&self) -> CameraTourState {
            self.app.world().resource::<CameraTourState>().clone()
        }

        fn picture(&self) -> Vec3 {
            self.app.world().get::<GlobalTransform>(self.player).unwrap().translation()
        }

        fn controls(&self) -> PlayerControls {
            *self.app.world().resource::<PlayerControls>()
        }
    }

    fn rail() -> CameraRail {
        CameraRail { play_on_start: false, seconds: 10.0, blend_in: ViewBlend { seconds: 1.0, ..default() }, blend_out: ViewBlend::fade_to_black(1.0), ..default() }
    }

    #[test]
    fn in_with_a_key_out_through_black() {
        let mut game = Game::new(rail());
        let state = game.state();
        assert!(state.available && !state.running && state.key == "C" && state.play_key == "Space", "{state:?}");
        assert!(game.controls().active() && !game.controls().mouse_shown());

        game.press(actions::TOGGLE);
        for _ in 0..5 {
            game.step(0.1);
        }
        // Gliding there, with the rail already running.
        let picture = game.picture();
        assert!(picture.x > -49.0 && picture.x < -5.0, "{picture}");
        assert!(game.state().running && game.state().playing && !game.state().available);
        assert!(!game.controls().active() && game.controls().mouse_shown());
        for _ in 0..10 {
            game.step(0.1);
        }
        assert!(game.picture().x > 0.0);

        game.press(actions::PLAY_PAUSE);
        game.step(0.1);
        let held = game.picture();
        game.step(1.0);
        assert!(!game.state().playing && game.picture() == held, "held where it is");
        game.press(actions::PLAY_PAUSE);
        game.step(0.5);
        assert!(game.state().playing && game.picture().x > held.x);

        game.press(actions::TOGGLE);
        game.step(0.2);
        // Still the shot, getting darker; the controls come back with the player.
        assert!(!game.state().running && game.picture().x > 0.0 && !game.controls().active());
        assert!(game.app.world().resource::<GameView>().black() > 0.2);
        game.step(0.4);
        game.step(0.01);
        assert!(game.picture().x == -50.0 && game.controls().active() && !game.controls().mouse_shown());
        for _ in 0..5 {
            game.step(0.1);
        }
        game.step(0.01);
        assert!(game.state().available && game.app.world().resource::<GameView>().is_own());
        assert_eq!(game.app.world().get::<RailPlayer>(game.tour).unwrap().time(), 0.0, "ready for the next time");
    }

    #[test]
    fn the_end_of_the_rail_is_the_way_out() {
        let mut game = Game::new(CameraRail { seconds: 2.0, ..rail() });
        game.press(actions::TOGGLE);
        for _ in 0..22 {
            game.step(0.1);
        }
        assert!(!game.state().running && game.app.world().resource::<GameView>().black() > 0.0);
        for _ in 0..14 {
            game.step(0.1);
        }
        assert!(game.state().available && game.picture().x == -50.0);
        // And again, from the start.
        game.press(actions::TOGGLE);
        game.step(0.1);
        game.step(0.1);
        assert!(game.state().running && game.state().progress < 0.1);
    }

    /// What a UI does: it writes the time.
    fn write_time(game: &mut Game, seconds: f32) {
        game.app.world_mut().resource_mut::<CameraTourState>().time = seconds;
        game.step(0.01);
        game.step(0.01);
    }

    fn mouse(game: &mut Game, down: bool) {
        let mut buttons = game.app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
        if down { buttons.press(MouseButton::Left) } else { buttons.release(MouseButton::Left) }
    }

    #[test]
    fn moving_the_bar_goes_there_and_the_run_waits_for_the_mouse() {
        let mut game = Game::new(rail());
        game.press(actions::TOGGLE);
        for _ in 0..12 {
            game.step(0.1);
        }
        write_time(&mut game, 6.0);
        assert!((game.state().time - 6.0).abs() < 0.1, "{:?}", game.state());
        assert!(game.state().playing && (game.picture().x - 12.0).abs() < 1.5, "{}", game.picture());

        // Held under the mouse, and on again from there.
        mouse(&mut game, true);
        write_time(&mut game, 3.0);
        for _ in 0..5 {
            game.step(0.1);
        }
        assert!(game.state().playing && (game.state().time - 3.0).abs() < 1e-3, "{:?}", game.state());
        write_time(&mut game, 4.0);
        mouse(&mut game, false);
        game.step(0.01);
        game.step(0.5);
        assert!(game.state().playing && game.state().time > 4.3, "{:?}", game.state());

        // Held by Space before: it stays held.
        game.press(actions::PLAY_PAUSE);
        game.step(0.01);
        mouse(&mut game, true);
        write_time(&mut game, 7.0);
        mouse(&mut game, false);
        game.step(0.5);
        assert!(!game.state().playing && (game.state().time - 7.0).abs() < 1e-3, "{:?}", game.state());

        // All the way: still in the tour.
        write_time(&mut game, 1000.0);
        assert!(game.state().running && game.state().time < 10.0, "{:?}", game.state());
    }

    #[test]
    fn the_stops_are_a_click_or_an_arrow_away() {
        let mut game = Game::new(rail());
        let stop = |title: &str, seconds: f32| TourStop { title: title.into(), seconds };
        // Out of order, and one past the end.
        game.app.world_mut().get_mut::<CameraTour>(game.tour).unwrap().stops = vec![stop("b", 5.0), stop("a", 0.0), stop("no", 30.0), stop("c", 8.0)];
        game.press(actions::TOGGLE);
        for _ in 0..12 {
            game.step(0.1);
        }
        let here = |game: &Game| game.state().stops.iter().filter(|stop| stop.here).map(|stop| stop.title.clone()).collect::<Vec<_>>().join(",");
        assert_eq!(game.state().stops.iter().map(|stop| (stop.title.as_str(), stop.place)).collect::<Vec<_>>(), [("a", 0.0), ("b", 0.5), ("c", 0.8)]);
        assert_eq!(here(&game), "a");
        game.press(actions::NEXT);
        game.step(0.01);
        assert!(here(&game) == "b" && (game.state().time - 5.0).abs() < 0.1, "{:?}", game.state());
        game.press(actions::NEXT);
        game.step(0.01);
        assert_eq!(here(&game), "c");
        game.press(actions::NEXT);
        game.step(0.01);
        assert_eq!(here(&game), "c", "there is no other");
        game.press(actions::PREVIOUS);
        game.step(0.01);
        assert_eq!(here(&game), "b", "c had just begun");
        write_time(&mut game, 7.5);
        game.press(actions::PREVIOUS);
        game.step(0.01);
        assert!(here(&game) == "b" && game.state().time < 5.2, "back to its start: {:?}", game.state());
    }

    #[test]
    fn without_a_path_there_is_no_tour() {
        let mut game = Game::new(CameraRail { spline: "Nowhere".into(), ..rail() });
        assert!(!game.state().available);
        game.press(actions::TOGGLE);
        game.step(0.1);
        assert!(!game.state().running && game.controls().active());
    }
}
