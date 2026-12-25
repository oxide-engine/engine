//! An actor open in its window: what is read, written and moved, without a picture.

use super::tests::{DOOR, DOOR_TEXT, Door, HOUSE, app, part, save};
use super::window;
use super::*;
use crate::editing;
use bevy::ecs::entity_disabling::Disabled;
use bevy::ecs::system::IntoSystem;
use oxide_protocol::actors::{ActorTree, MoveObjects, OpenActor, SavedActor};
use oxide_protocol::editing::SpawnEntities;
use serde_json::to_value;

const SESSION: &str = "window";

fn app_with_window() -> App {
    let mut app = app();
    app.init_resource::<Assets<Image>>().init_resource::<Assets<Mesh>>().init_resource::<Assets<StandardMaterial>>();
    app
}

fn open(world: &mut World, path: &str, text: Option<String>) -> (Entity, String) {
    let opened = window::open(world, &OpenActor { session: SESSION.into(), path: path.into(), text }).unwrap();
    (Entity::from_bits(opened.root), opened.text)
}

fn text(world: &mut World) -> String {
    let saved = window::save_method(In(Some(serde_json::json!({ "session": SESSION }))), world).unwrap();
    serde_json::from_value::<SavedActor>(saved).unwrap().text
}

fn find(tree: &ActorTree, name: &str) -> Entity {
    Entity::from_bits(tree.objects.iter().find(|object| object.name == name).unwrap_or_else(|| panic!("no {name} in {tree:?}")).entity)
}

#[test]
fn the_systems_of_the_windows_agree_with_each_other() {
    let mut world = World::new();
    IntoSystem::into_system(window::bury).initialize(&mut world);
    IntoSystem::into_system(window::drive).initialize(&mut world);
}

#[test]
fn opening_and_saving_changes_nothing() {
    let mut app = app_with_window();
    let world = app.world_mut();
    for path in [DOOR, HOUSE] {
        let (_, first) = open(world, path, None);
        assert_eq!(text(world), first, "{path}: saved again");
        let (_, again) = open(world, path, Some(first.clone()));
        assert_eq!(again, first, "{path}: opened again from its text");
    }
}

#[test]
fn an_open_actor_is_not_in_the_level() {
    let mut app = app_with_window();
    let world = app.world_mut();
    let empty = save(world);
    let (root, _) = open(world, HOUSE, None);
    app.update();
    let world = app.world_mut();
    assert_eq!(save(world), empty);
    assert_eq!(world.query::<&Door>().iter(world).count(), 0, "no system of the game sees it");
    let tree = window::tree(world, root);
    let lamp = find(&tree, "Lamp");
    assert!(world.get::<Disabled>(lamp).is_some());
    assert_eq!(window::document_of(world, lamp), Some(root));
    window::close(world, SESSION);
    assert!(world.get_entity(root).is_err() && world.get_entity(lamp).is_err());
}

#[test]
fn what_is_edited_is_saved_and_reopens() {
    let mut app = app_with_window();
    let world = app.world_mut();
    let (root, before) = open(world, DOOR, None);
    let lamp = find(&window::tree(world, root), "Lamp");
    world.get_mut::<Door>(root).unwrap().speed = 7.0;
    // A copy of the lamp, and an instance of another actor would be the same command.
    let copied = editing::serialize(world, &[lamp]).unwrap();
    let request = SpawnEntities { data: copied.data, roots: copied.roots, parts: copied.parts, offset: None };
    let copy = Entity::from_bits(editing::spawn(world, &request).unwrap().roots[0].1);
    assert!(world.get::<Disabled>(copy).is_some(), "it sleeps like the others");
    world.entity_mut(copy).insert(Name::new("Second lamp"));

    let after = text(world);
    assert_ne!(after, before);
    assert_eq!(text(world), after, "the new object keeps its number");
    let keys: Vec<String> = window::tree(world, root).objects.into_iter().map(|object| object.key).collect();
    let (root, again) = open(world, DOOR, Some(after.clone()));
    assert_eq!(again, after);
    let tree = window::tree(world, root);
    assert_eq!(tree.objects.iter().map(|object| object.key.clone()).collect::<Vec<_>>(), keys, "the selection finds its objects after an undo");
    assert_eq!(tree.objects.len(), 4);
    assert_eq!(world.get::<Door>(root).unwrap().speed, 7.0);
    // The original kept its number: the instances find it.
    assert!(tree.objects.iter().any(|object| object.name == "Lamp" && object.key == "20"));
}

#[test]
fn an_actor_inside_saves_only_its_changes() {
    let mut app = app_with_window();
    let world = app.world_mut();
    let (root, _) = open(world, HOUSE, None);
    let tree = window::tree(world, root);
    let (entrance, lamp) = (find(&tree, "Entrance"), find(&tree, "Lamp"));
    assert_eq!(world.get::<Door>(entrance).unwrap().speed, 9.0);
    let object = tree.objects.iter().find(|object| object.name == "Lamp").unwrap();
    assert!(object.inside && object.changed.is_empty());
    world.get_mut::<Transform>(lamp).unwrap().translation.z = 4.0;
    let changed = window::tree(world, root).objects.into_iter().find(|object| object.name == "Lamp").unwrap().changed;
    assert_eq!(changed.len(), 1, "{changed:?}");
    let saved = text(world);
    assert!(!saved.contains("\"Lamp\""), "the lamp is the door's: {saved}");
    let (root, _) = open(world, HOUSE, Some(saved));
    let lamp = find(&window::tree(world, root), "Lamp");
    assert_eq!(world.get::<Transform>(lamp).unwrap().translation.z, 4.0);
}

#[test]
fn a_variant_opens_with_the_objects_of_its_base() {
    let mut app = app_with_window();
    let world = app.world_mut();
    let base = r#"(resources: {}, entities: { 1: (components: {
        "bevy_ecs::name::Name": "Iron door",
        "bevy_transform::components::transform::Transform": (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
        "oxide_runtime::actors::Actor": (actor: "doors/door.oxactor", changes: []),
    }) })"#;
    world.resource_mut::<ActorLibrary>().add_text("doors/iron.oxactor", base);
    let (root, first) = open(world, "doors/iron.oxactor", None);
    let tree = window::tree(world, root);
    assert_eq!(tree.objects.len(), 3, "{tree:?}");
    let lamp = find(&tree, "Lamp");
    world.get_mut::<Transform>(lamp).unwrap().translation.z = 6.0;
    let saved = text(world);
    assert_ne!(saved, first);
    world.resource_mut::<ActorLibrary>().add_text("doors/iron.oxactor", &saved);
    let placed = world.spawn_actor("doors/iron.oxactor", Transform::default()).unwrap();
    assert_eq!(world.get::<Transform>(part(world, placed, "20")).unwrap().translation.z, 6.0);
    assert_eq!(world.get::<Door>(placed).unwrap().speed, 2.0);
}

#[test]
fn an_actor_does_not_open_inside_itself() {
    let mut app = app_with_window();
    let world = app.world_mut();
    let text = DOOR_TEXT.replace("\"oxide_runtime::actors::tests::Target\": (entity: Some(2)),", "\"oxide_runtime::actors::Actor\": (actor: \"house.oxactor\", changes: []),");
    let error = window::open(world, &OpenActor { session: SESSION.into(), path: DOOR.into(), text: Some(text) }).unwrap_err();
    assert!(error.contains("contains itself"), "{error}");
}

#[test]
fn a_drag_is_counted_from_where_it_began() {
    let mut app = app_with_window();
    let world = app.world_mut();
    let (root, _) = open(world, DOOR, None);
    let tree = window::tree(world, root);
    let (frame, lamp) = (find(&tree, "Frame"), find(&tree, "Lamp"));
    let drag = |world: &mut World, start: bool, by: [f32; 3], turn: Option<([f32; 3], f32)>| {
        // The lamp follows its frame: it is not moved twice.
        let request = MoveObjects { session: SESSION.into(), entities: vec![lamp.to_bits(), frame.to_bits()], start, by, turn, scale: None };
        window::move_method(In(Some(to_value(request).unwrap())), world).unwrap();
    };
    drag(world, true, [1.0, 0.0, 0.0], None);
    drag(world, false, [2.0, 0.0, 0.0], None);
    assert_eq!(world.get::<Transform>(frame).unwrap().translation, Vec3::new(2.0, 0.0, 1.0));
    assert_eq!(world.get::<Transform>(lamp).unwrap().translation, Vec3::new(0.0, 0.0, 2.0));
    drag(world, false, [0.0; 3], None);
    assert_eq!(world.get::<Transform>(frame).unwrap().translation, Vec3::new(0.0, 0.0, 1.0), "a cancelled drag leaves no trace");
    drag(world, true, [0.0; 3], Some(([0.0, 0.0, 1.0], std::f32::consts::FRAC_PI_2)));
    let turned = world.get::<Transform>(frame).unwrap().rotation * Vec3::X;
    assert!(turned.abs_diff_eq(Vec3::Y, 1e-5), "{turned}");
}
