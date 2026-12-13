//! La UI in un'app vera senza finestra di sistema: documenti, binding, azioni,
//! schermate, navigazione, lingue, hot reload.

use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use bevy::ui_widgets::{Activate, SliderValue, ValueChange};
use bevy::window::ExitCondition;
use oxide_gameplay::OxideGameplayPlugin;
use oxide_protocol::ui::{UiNavigate, WidgetKind};
use oxide_ui::nav::InjectedNav;
use oxide_ui::prelude::*;
use oxide_ui::root::{UiCovered, UiRootState, UiWidget};
use oxide_ui::{UiDocumentAsset, UiValue};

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

/// Aspetta che la radice sia costruita (caricamento asincrono dei file).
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
    // La lista ha un bottone per elemento, col testo dell'elemento.
    let mut query = app.world_mut().query::<&UiWidget>();
    let items: Vec<_> = query.iter(app.world()).filter(|w| w.item.is_some()).map(|w| w.item.clone().unwrap()).collect();
    assert_eq!(items, vec!["TestData.items[0]".to_owned(), "TestData.items[1]".to_owned()]);
    // Il widget con `focus: true` ha il focus.
    assert_eq!(focused_id(&app).as_deref(), Some("volume"));
    // Il gioco cambia i dati: la UI li segue.
    app.world_mut().resource_mut::<TestData>().health = 20.0;
    app.world_mut().resource_mut::<TestData>().mode = Mode::Hard;
    run(&mut app, 2);
    assert_eq!(value(&mut app, "health"), UiValue::Number(20.0));
    assert_eq!(value(&mut app, "health_text"), UiValue::Text("HP 20 / 0.5".into()));
    assert_eq!(value(&mut app, "mode"), UiValue::Text("Hard".into()));
    let hidden = widget(&mut app, "hidden_when_hard");
    assert_eq!(app.world().get::<Node>(hidden).unwrap().display, Display::None);
    // Una lista più lunga rifà l'albero.
    app.world_mut().resource_mut::<TestData>().items.push(Item { name: "c".into() });
    run(&mut app, 3);
    let mut query = app.world_mut().query::<&UiWidget>();
    assert_eq!(query.iter(app.world()).filter(|w| w.item.is_some()).count(), 3);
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
    // Apre la tendina e sceglie la seconda voce.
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
    // Indietro (senza `on_back`): la schermata aperta da un'altra si chiude.
    app.world_mut().resource_mut::<InjectedNav>().0.push(UiNavigate::Back);
    run(&mut app, 3);
    assert!(app.world().get::<UiCovered>(menu).is_none());
    assert_eq!(focused_id(&app).as_deref(), Some("volume"));
    // Indietro sul menu: le sue azioni `on_back`.
    app.world_mut().resource_mut::<InjectedNav>().0.push(UiNavigate::Back);
    run(&mut app, 2);
    assert_eq!(app.world().resource::<Seen>().0, vec!["back".to_owned()]);
}

#[test]
fn keyboard_and_gamepad_navigation() {
    let mut app = app();
    open(&mut app, "test/menu.oxui");
    assert_eq!(focused_id(&app).as_deref(), Some("volume"));
    // Destra/sinistra sullo slider cambiano il valore (passo 0,1).
    app.world_mut().resource_mut::<InjectedNav>().0.push(UiNavigate::Right);
    run(&mut app, 2);
    assert!((app.world().resource::<TestData>().volume - 0.6).abs() < 1e-5);
    // Giù: il widget attivabile sotto (il toggle; la barra non lo è).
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
    // Il contesto di input `ui` è acceso con una schermata aperta.
    assert!(app.world().resource::<oxide_gameplay::input::InputMap>().is_context_active("ui"));
}

#[test]
fn language_changes_texts_and_hot_reload_rebuilds() {
    let mut app = app();
    let root = open(&mut app, "test/menu.oxui");
    app.world_mut().resource_mut::<GameSettings>().language = "it".into();
    run(&mut app, 3);
    assert_eq!(value(&mut app, "title"), UiValue::Text("Gioca".into()));
    // Una nuova versione del documento (come dopo un reimport).
    let handle = app.world().get::<UiRootState>(root).unwrap().handle.clone();
    let mut doc = oxide_protocol::ui::UiDocument::from_ron(MENU).unwrap();
    doc.root.children[0].children.push(oxide_protocol::ui::Widget::new(WidgetKind::Text { text: "new".into() }).with_id("added"));
    app.world_mut().resource_mut::<Assets<UiDocumentAsset>>().insert(&handle, UiDocumentAsset { document: Ok(doc) }).unwrap();
    run(&mut app, 3);
    assert_eq!(value(&mut app, "added"), UiValue::Text("new".into()));
    // Il focus resta sul widget di prima.
    assert_eq!(focused_id(&app).as_deref(), Some("volume"));
    // Un documento sbagliato lascia l'albero com'era e riporta l'errore.
    let broken = oxide_protocol::ui::UiDocument::from_ron("(root: (kind: Nope))");
    app.world_mut().resource_mut::<Assets<UiDocumentAsset>>().insert(&handle, UiDocumentAsset { document: broken }).unwrap();
    run(&mut app, 3);
    assert!(app.world().get::<UiRootState>(root).unwrap().error.is_some());
    assert_eq!(value(&mut app, "added"), UiValue::Text("new".into()));
}
