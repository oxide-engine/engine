//! Camera Tour: a Camera Rail the player goes into and out of with a key
//! (`docs/camera-rail.md`).
//!
//! With a [`CameraTour`] on the camera of a rail, a key (C) takes the player
//! into the shot, along the `blend_in` of the rail, and the run starts by
//! itself. Meanwhile the player's controls are off and the mouse is free;
//! Space holds the run and lets it go on, and the same key (or the end of the
//! rail) goes back to the player along `blend_out`, for example through black.
//!
//! What the screen shows is a document of the game UI: it reads
//! [`CameraTourState`] and presses the two input actions
//! ([`actions`]), so a game draws its own by copying the file.

use bevy::prelude::*;

use crate::camera_rail::{CameraRail, CameraRailCommand, CameraRailSystems, RailAction, RailPlayer};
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
}

const CONTEXT: &str = "camera_tour";
const RUNNING_CONTEXT: &str = "camera_tour_running";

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
}

/// The document that comes with the engine.
pub const DOCUMENT: &str = "ui/screens/camera_tour.oxui";

impl Default for CameraTour {
    fn default() -> Self {
        Self { title: "@camera_tour.enter".into(), document: DOCUMENT.into() }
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
    /// Seconds from the start, and of the whole run.
    pub time: f32,
    pub seconds: f32,
    /// 0..1 of the way.
    pub progress: f32,
    #[reflect(ignore)]
    stage: Stage,
}

/// The tours, in `Update`: after the input of the frame, before the rails move.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CameraTourSystems;

pub(crate) fn plugin(app: &mut App) {
    // Above the controllers: during a tour Space does not jump.
    app.add_input_context(CONTEXT, 20, false)
        .add_input_context(RUNNING_CONTEXT, 21, false)
        .add_input_action(ActionDef::new(actions::TOGGLE, ActionKind::Button, CONTEXT).bind(KeyCode::KeyC).bind(GamepadButton::North))
        .add_input_action(ActionDef::new(actions::PLAY_PAUSE, ActionKind::Button, RUNNING_CONTEXT).bind(KeyCode::Space).bind(GamepadButton::South))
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

fn run_tour(
    input: Res<ActionState>,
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
                if input.just_pressed(actions::PLAY_PAUSE) {
                    let playing = tours.get(tour).is_ok_and(|(_, player)| player.is_playing());
                    rails.write(CameraRailCommand::new(tour, if playing { RailAction::Pause } else { RailAction::Play }));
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
    let mut shown = CameraTourState { stage: state.stage, ..default() };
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
    }
    if let Some((_, _, rail, player)) = current {
        let run = player.run(rail);
        shown.running = true;
        shown.playing = player.is_playing();
        shown.time = player.time();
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

    #[test]
    fn without_a_path_there_is_no_tour() {
        let mut game = Game::new(CameraRail { spline: "Nowhere".into(), ..rail() });
        assert!(!game.state().available);
        game.press(actions::TOGGLE);
        game.step(0.1);
        assert!(!game.state().running && game.controls().active());
    }
}
