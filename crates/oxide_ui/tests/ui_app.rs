//! The UI in a real app without a system window: documents, bindings, actions,
//! screens, navigation, languages, hot reload.

use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use bevy::ui_widgets::{Activate, SliderValue, ValueChange};
use bevy::window::ExitCondition;
use oxide_gameplay::OxideGameplayPlugin;
use oxide_protocol::ui::{UiNavigate, WidgetKind};
use oxide_gameplay::input::{InjectedInput, InputMap};
use oxide_ui::nav::{self, InjectedNav};
use oxide_ui::prelude::*;
use oxide_ui::root::{UiCovered, UiRootState, UiWidget};
use oxide_ui::{UiActionQueue, UiDocumentAsset, UiValue};

#[derive(Resource, Reflect, Default)]
#[reflect(Resource)]
struct TestData {
    volume: f32,
    health: f32,
    enabled: bool,
    items: Vec<Item>,
    mode: Mode,
}

#[derive(Reflect, Default, Clone)]
struct Item {
    name: String,
}

#[derive(Reflect, Default, Clone, Copy, PartialEq, Debug)]
enum Mode {
    #[default]
    Easy,
    Hard,
}

const MENU: &str = r##"(
    on_back: [Event("back")],
    root: (
        id: "screen",
        class: ["screen"],
        children: [(
            id: "card",
            class: ["card"],
            children: [
                (id: "title", kind: Text(text: "@menu.play")),
                (id: "play", kind: Button(text: "@menu.play"), on_click: [Event("play")]),
                (id: "volume", kind: Slider(min: 0, max: 1, step: 0.1), bind: [(path: "TestData.volume", write: true)], focus: true),
                (id: "health", kind: ProgressBar(min: 0, max: 100), bind: [(path: "TestData.health")]),
                (id: "health_text", kind: Text(), bind: [(to: Text, path: "TestData.health", format: "HP {:.0} / {TestData.volume:.1}")]),
                (id: "enabled", kind: Toggle(text: "On"), bind: [(path: "TestData.enabled", write: true)]),
                (id: "mode", kind: Dropdown(options: [(value: "Easy"), (value: "Hard")]), bind: [(path: "TestData.mode", write: true)]),
                (id: "list", kind: List(source: "TestData.items"), children: [
                    (kind: Button(text: "{item.name}"), on_click: [Event("pick {item.name}")]),
                ]),
                (id: "more", kind: Button(text: "More"), on_click: [Open("test/sub.oxui")]),
                (id: "hidden_when_hard", kind: Text(text: "easy"), bind: [(to: Visible, path: "TestData.mode", equals: "Easy")]),
            ],
        )],
    ),
)"##;

const SUB: &str = r##"(
    root: (class: ["screen"], children: [
        (id: "sub_ok", kind: Button(text: "OK"), on_click: [Close]),
    ]),
)"##;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins((
            TransformPlugin,
            AssetPlugin::default(),
            bevy::image::ImagePlugin::default(),
            bevy::image::TextureAtlasPlugin,
            bevy::input::InputPlugin,
            bevy::state::app::StatesPlugin,
            WindowPlugin {
                primary_window: Some(Window { resolution: (1280, 720).into(), ..default() }),
                exit_condition: ExitCondition::DontExit,
                close_when_requested: false,
                ..default()
            },
            bevy::camera::CameraPlugin,
            bevy::text::TextPlugin,
            bevy::ui::UiPlugin,
            bevy::picking::DefaultPickingPlugins,
            bevy::input_focus::InputFocusPlugin,
            bevy::input_focus::InputDispatchPlugin,
            bevy::ui_widgets::UiWidgetsPlugins,
        ))
        .add_plugins((oxide_physics::OxidePhysicsPlugin, OxideGameplayPlugin, OxideUiPlugin))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(16)))
        .register_type::<TestData>()
        .insert_resource(TestData {
            volume: 0.5,
            health: 75.0,
            items: vec![Item { name: "a".into() }, Item { name: "b".into() }],
            ..default()
        })
        .embed_ui_file("test/menu.oxui", MENU)
        .embed_ui_file("test/sub.oxui", SUB)
        .init_resource::<Seen>()
        .add_observer(|event: On<UiEvent>, mut events: ResMut<Seen>| events.0.push(event.name.clone()));
    app.finish();
    app.cleanup();
    app.world_mut().spawn(Camera2d);
    app
}

#[derive(Resource, Default)]
struct Seen(Vec<String>);

fn run(app: &mut App, frames: usize) {
    for _ in 0..frames {
        app.update();
    }
}

/// Waits for the root to be built (asynchronous loading of the files).
fn open(app: &mut App, path: &str) -> Entity {
    let root = app.world_mut().spawn((UiRoot::new(path).with_layer(100), UiScreen::default())).id();
    for _ in 0..200 {
        app.update();
        if app.world().get::<UiRootState>(root).is_some_and(|s| s.tree.is_some()) {
            run(app, 3);
            return root;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("{path} not built: {:?}", app.world().get::<UiRootState>(root).and_then(|s| s.error.clone()));
}

fn widget(app: &mut App, id: &str) -> Entity {
    let mut query = app.world_mut().query::<(Entity, &UiWidget)>();
    query.iter(app.world()).find(|(_, w)| w.id == id).map(|(e, _)| e).unwrap_or_else(|| panic!("no widget {id}"))
}

fn value(app: &mut App, id: &str) -> UiValue {
    let entity = widget(app, id);
    oxide_ui::widgets::current_value(app.world(), entity).unwrap()
}

fn focused_id(app: &App) -> Option<String> {
    let focus = app.world().resource::<UiFocus>().entity?;
    app.world().get::<UiWidget>(focus).map(|w| w.id.clone())
}

#[test]
fn documents_build_with_bindings_lists_and_localized_text() {
    let mut app = app();
    let root = open(&mut app, "test/menu.oxui");
    let state = app.world().get::<UiRootState>(root).unwrap();
    assert_eq!(state.error, None);
    assert_eq!(value(&mut app, "title"), UiValue::Text("Play".into()));
    assert_eq!(value(&mut app, "volume"), UiValue::Number(0.5));
    assert_eq!(value(&mut app, "health"), UiValue::Number(75.0));
    assert_eq!(value(&mut app, "health_text"), UiValue::Text("HP 75 / 0.5".into()));
    assert_eq!(value(&mut app, "mode"), UiValue::Text("Easy".into()));
    // The list has one button per element, with the element's text.
    let mut query = app.world_mut().query::<&UiWidget>();
    let items: Vec<_> = query.iter(app.world()).filter(|w| w.item.is_some()).map(|w| w.item.clone().unwrap()).collect();
    assert_eq!(items, vec!["TestData.items[0]".to_owned(), "TestData.items[1]".to_owned()]);
    // The widget with `focus: true` has focus.
    assert_eq!(focused_id(&app).as_deref(), Some("volume"));
    // The game changes the data: the UI follows.
    app.world_mut().resource_mut::<TestData>().health = 20.0;
    app.world_mut().resource_mut::<TestData>().mode = Mode::Hard;
    run(&mut app, 2);
    assert_eq!(value(&mut app, "health"), UiValue::Number(20.0));
    assert_eq!(value(&mut app, "health_text"), UiValue::Text("HP 20 / 0.5".into()));
    assert_eq!(value(&mut app, "mode"), UiValue::Text("Hard".into()));
    let hidden = widget(&mut app, "hidden_when_hard");
    assert_eq!(app.world().get::<Node>(hidden).unwrap().display, Display::None);
    // A longer list rebuilds the tree.
    app.world_mut().resource_mut::<TestData>().items.push(Item { name: "c".into() });
    run(&mut app, 3);
    let mut query = app.world_mut().query::<&UiWidget>();
    assert_eq!(query.iter(app.world()).filter(|w| w.item.is_some()).count(), 3);
    // And so does another element in the same place: its button acts on what it shows.
    app.world_mut().resource_mut::<TestData>().items[0].name = "z".into();
    run(&mut app, 3);
    let mut query = app.world_mut().query::<(&UiWidget, &oxide_ui::actions::UiActions)>();
    let first = query.iter(app.world()).find(|(widget, _)| widget.item.as_deref() == Some("TestData.items[0]")).unwrap().1;
    assert_eq!(first.click, [oxide_ui::model::UiAction::Event("pick z".into())]);
}

#[test]
fn widgets_write_back_and_run_actions() {
    let mut app = app();
    open(&mut app, "test/menu.oxui");
    let slider = widget(&mut app, "volume");
    app.world_mut().trigger(ValueChange { source: slider, value: 0.8f32, is_final: true });
    run(&mut app, 2);
    assert_eq!(app.world().resource::<TestData>().volume, 0.8);
    assert_eq!(app.world().get::<SliderValue>(slider).unwrap().0, 0.8);
    let toggle = widget(&mut app, "enabled");
    app.world_mut().trigger(ValueChange { source: toggle, value: true, is_final: true });
    run(&mut app, 2);
    assert!(app.world().resource::<TestData>().enabled);
    let play = widget(&mut app, "play");
    app.world_mut().trigger(Activate { entity: play });
    run(&mut app, 2);
    let list_item = {
        let mut query = app.world_mut().query::<(Entity, &UiWidget)>();
        query.iter(app.world()).find(|(_, w)| w.item.as_deref() == Some("TestData.items[1]")).map(|(e, _)| e).unwrap()
    };
    app.world_mut().trigger(Activate { entity: list_item });
    run(&mut app, 2);
    assert_eq!(app.world().resource::<Seen>().0, vec!["play".to_owned(), "pick b".to_owned()]);
}

#[test]
fn dropdown_writes_enum_variants() {
    let mut app = app();
    open(&mut app, "test/menu.oxui");
    let dropdown = widget(&mut app, "mode");
    // Opens the dropdown and picks the second entry.
    app.world_mut().trigger(Activate { entity: dropdown });
    run(&mut app, 2);
    let option = {
        let mut query = app.world_mut().query::<(Entity, &oxide_ui::widgets::UiDropdownOption)>();
        query.iter(app.world()).find(|(_, o)| o.index == 1).map(|(e, _)| e).expect("dropdown open")
    };
    app.world_mut().trigger(Activate { entity: option });
    run(&mut app, 2);
    assert_eq!(app.world().resource::<TestData>().mode, Mode::Hard);
    assert!(app.world().get::<oxide_ui::widgets::UiDropdown>(dropdown).unwrap().popup.is_none());
}

#[test]
fn screens_stack_and_back_returns() {
    let mut app = app();
    let menu = open(&mut app, "test/menu.oxui");
    let more = widget(&mut app, "more");
    app.world_mut().trigger(Activate { entity: more });
    for _ in 0..100 {
        app.update();
        if app.world().resource::<UiFocus>().entity.and_then(|e| app.world().get::<UiWidget>(e)).is_some_and(|w| w.id == "sub_ok") {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(app.world().get::<UiCovered>(menu).is_some(), "the menu below is covered");
    assert_eq!(focused_id(&app).as_deref(), Some("sub_ok"));
    // Back (without `on_back`): the screen opened by another closes.
    app.world_mut().resource_mut::<InjectedNav>().0.push(UiNavigate::Back);
    run(&mut app, 3);
    assert!(app.world().get::<UiCovered>(menu).is_none());
    assert_eq!(focused_id(&app).as_deref(), Some("volume"));
    // Back on the menu: its `on_back` actions.
    app.world_mut().resource_mut::<InjectedNav>().0.push(UiNavigate::Back);
    run(&mut app, 2);
    assert_eq!(app.world().resource::<Seen>().0, vec!["back".to_owned()]);
}

#[test]
fn a_screen_opened_by_code_is_over_the_ones_opened_by_buttons() {
    let mut app = app();
    let menu = open(&mut app, "test/menu.oxui");
    let button = widget(&mut app, "more");
    app.world_mut().commands().trigger(Activate { entity: button });
    run(&mut app, 3);
    // "Joining…", over the list where the match was chosen.
    let joining = app.world_mut().commands().open_screen("test/sub.oxui").id();
    run(&mut app, 3);
    let mut screens = app.world_mut().query_filtered::<(Entity, &UiRoot), With<UiScreen>>();
    let mut layers: Vec<(i32, Entity)> = screens.iter(app.world()).map(|(entity, root)| (root.layer, entity)).collect();
    layers.sort_unstable();
    assert_eq!(layers.len(), 3);
    assert_eq!((layers[0].1, layers[2].1), (menu, joining), "{layers:?}");
    assert!(layers[2].0 > layers[1].0, "{layers:?}");
}

#[test]
fn keyboard_and_gamepad_navigation() {
    let mut app = app();
    open(&mut app, "test/menu.oxui");
    assert_eq!(focused_id(&app).as_deref(), Some("volume"));
    // Right/left on the slider change the value (step 0.1).
    app.world_mut().resource_mut::<InjectedNav>().0.push(UiNavigate::Right);
    run(&mut app, 2);
    assert!((app.world().resource::<TestData>().volume - 0.6).abs() < 1e-5);
    // Down: the activatable widget below (the toggle; the bar is not).
    app.world_mut().resource_mut::<InjectedNav>().0.push(UiNavigate::Down);
    run(&mut app, 2);
    assert_eq!(focused_id(&app).as_deref(), Some("enabled"));
    app.world_mut().resource_mut::<InjectedNav>().0.push(UiNavigate::Confirm);
    run(&mut app, 2);
    assert!(app.world().resource::<TestData>().enabled);
    app.world_mut().resource_mut::<InjectedNav>().0.push(UiNavigate::Up);
    app.world_mut().resource_mut::<InjectedNav>().0.push(UiNavigate::Up);
    run(&mut app, 2);
    assert_eq!(focused_id(&app).as_deref(), Some("play"));
    // The `ui` context input is on with a screen open.
    assert!(app.world().resource::<oxide_gameplay::input::InputMap>().is_context_active("ui"));
}

#[test]
fn language_changes_texts_and_hot_reload_rebuilds() {
    let mut app = app();
    let root = open(&mut app, "test/menu.oxui");
    app.world_mut().resource_mut::<GameSettings>().language = "it".into();
    run(&mut app, 3);
    assert_eq!(value(&mut app, "title"), UiValue::Text("Gioca".into()));
    // A new version of the document (as after a reimport).
    let handle = app.world().get::<UiRootState>(root).unwrap().handle.clone();
    let mut doc = oxide_protocol::ui::UiDocument::from_ron(MENU).unwrap();
    doc.root.children[0].children.push(oxide_protocol::ui::Widget::new(WidgetKind::Text { text: "new".into() }).with_id("added"));
    app.world_mut().resource_mut::<Assets<UiDocumentAsset>>().insert(&handle, UiDocumentAsset { document: Ok(doc) }).unwrap();
    run(&mut app, 3);
    assert_eq!(value(&mut app, "added"), UiValue::Text("new".into()));
    // The focus stays on the widget from before.
    assert_eq!(focused_id(&app).as_deref(), Some("volume"));
    // A wrong document leaves the tree as it was and reports the error.
    let broken = oxide_protocol::ui::UiDocument::from_ron("(root: (kind: Nope))");
    app.world_mut().resource_mut::<Assets<UiDocumentAsset>>().insert(&handle, UiDocumentAsset { document: broken }).unwrap();
    run(&mut app, 3);
    assert!(app.world().get::<UiRootState>(root).unwrap().error.is_some());
    assert_eq!(value(&mut app, "added"), UiValue::Text("new".into()));
}

/// A level with a Camera Tour shows the key to press, then its controls, whose
/// buttons press the same actions; the keys stay with the game.
#[test]
fn a_camera_tour_has_its_controls_on_the_screen() {
    use oxide_gameplay::camera_tour::{CameraTour, CameraTourState, TourStop};
    use oxide_gameplay::prelude::{CameraRail, FirstPersonCamera, GameState, Spline};
    use oxide_ui::UiMouseOnly;

    let mut app = app();
    app.world_mut().spawn((Camera3d::default(), FirstPersonCamera::default(), Transform::from_xyz(-50.0, 0.0, 0.0)));
    let path = app.world_mut().spawn((Spline::path([Vec3::ZERO, Vec3::X * 20.0]), Transform::default())).id();
    let stop = |title: &str, seconds: f32| TourStop { title: title.into(), seconds };
    let tour = CameraTour { stops: vec![stop("Pier", 0.0), stop("@camera_tour.exit", 6.0)], ..default() };
    app.world_mut().spawn((tour, CameraRail { play_on_start: false, ..default() }, ChildOf(path)));
    let built = |app: &mut App| {
        let mut roots = app.world_mut().query_filtered::<&UiRootState, With<UiMouseOnly>>();
        roots.iter(app.world()).any(|state| state.tree.is_some())
    };
    for _ in 0..200 {
        app.update();
        if built(&mut app) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    app.world_mut().resource_mut::<NextState<GameState>>().set(GameState::Playing);
    run(&mut app, 5);
    let shown = |app: &mut App, id: &str| {
        let entity = widget(app, id);
        app.world().get::<Node>(entity).unwrap().display != Display::None
    };
    let state = app.world().resource::<CameraTourState>().clone();
    assert!(shown(&mut app, "tour_invitation") && !shown(&mut app, "tour_controls"), "{state:?}");
    assert!(!app.world().resource::<InputMap>().is_context_active(nav::UI_CONTEXT), "Space is still the game's");

    app.world_mut().resource_mut::<InjectedInput>().tap("camera_tour");
    run(&mut app, 5);
    assert!(!shown(&mut app, "tour_invitation") && shown(&mut app, "tour_controls"));
    assert!(shown(&mut app, "tour_pause") && !shown(&mut app, "tour_play"));
    let pause = widget(&mut app, "tour_pause");
    app.world_mut().resource_mut::<UiActionQueue>().click(pause);
    run(&mut app, 5);
    assert!(!app.world().resource::<CameraTourState>().playing);
    assert!(!shown(&mut app, "tour_pause") && shown(&mut app, "tour_play"));

    // The bar goes to a moment; the stops have their names, and a mark on the bar.
    assert!(shown(&mut app, "tour_stops"));
    let time = |app: &App| app.world().resource::<CameraTourState>().time;
    let slider = widget(&mut app, "tour_time");
    let range = *app.world().get::<bevy::ui_widgets::SliderRange>(slider).unwrap();
    assert_eq!((range.start(), range.end()), (0.0, 10.0));
    app.world_mut().trigger(ValueChange { source: slider, value: 4.0f32, is_final: true });
    run(&mut app, 5);
    assert_eq!(time(&app), 4.0);
    assert_eq!(value(&mut app, "tour_time"), UiValue::Number(4.0));
    let children = |app: &mut App, name: &str| {
        let list = widget(app, name);
        app.world().get::<Children>(list).unwrap().iter().collect::<Vec<_>>()
    };
    let stops = children(&mut app, "tour_stops");
    assert_eq!(stops.len(), 2);
    app.world_mut().resource_mut::<UiActionQueue>().click(stops[1]);
    run(&mut app, 5);
    assert_eq!(time(&app), 6.0);
    let marks = children(&mut app, "tour_marks");
    let places: Vec<Val> = marks.iter().map(|mark| app.world().get::<Node>(*mark).unwrap().left).collect();
    assert_eq!(places, [Val::Percent(0.0), Val::Percent(60.000004)]);

    let exit = widget(&mut app, "tour_exit");
    app.world_mut().resource_mut::<UiActionQueue>().click(exit);
    run(&mut app, 5);
    assert!(!app.world().resource::<CameraTourState>().running);
}
