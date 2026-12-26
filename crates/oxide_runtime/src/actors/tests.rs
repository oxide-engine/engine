use super::instance::{changed, objects};
use super::*;
use crate::{editing, scene};
use bevy::ecs::system::IntoSystem;
use oxide_protocol::editing::SpawnEntities;

#[derive(Component, Reflect, Default, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub(super) struct Door {
    pub speed: f32,
    pub tags: Vec<String>,
}

/// Points at an object of the actor, or of the level.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component)]
struct Target {
    #[entities]
    entity: Option<Entity>,
}

/// Cannot be written: only `on_spawn` can put it on an instance.
#[derive(Component)]
struct Native;

pub(super) const DOOR: &str = "doors/door.oxactor";
pub(super) const HOUSE: &str = "house.oxactor";

/// A door: a frame with a lamp that points at it.
pub(super) const DOOR_TEXT: &str = r#"(resources: {}, entities: {
    1: (components: {
        "bevy_ecs::name::Name": "Door",
        "bevy_transform::components::transform::Transform": (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
        "oxide_runtime::actors::ActorClass": (icon: "door", category: "Buildings", description: ""),
        "oxide_runtime::actors::tests::Door": (speed: 2.0, tags: ["wood"]),
    }),
    2: (components: {
        "bevy_ecs::name::Name": "Frame",
        "bevy_transform::components::transform::Transform": (translation: (0.0, 0.0, 1.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
        "bevy_ecs::hierarchy::ChildOf": (1),
        "oxide_runtime::actors::ActorObject": (id: 10),
    }),
    3: (components: {
        "bevy_ecs::name::Name": "Lamp",
        "bevy_transform::components::transform::Transform": (translation: (0.0, 0.0, 2.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
        "bevy_ecs::hierarchy::ChildOf": (2),
        "oxide_runtime::actors::ActorObject": (id: 20),
        "oxide_runtime::actors::tests::Target": (entity: Some(2)),
    }),
})"#;

/// A house with a door that opens faster.
const HOUSE_TEXT: &str = r#"(resources: {}, entities: {
    7: (components: {
        "bevy_ecs::name::Name": "House",
        "bevy_transform::components::transform::Transform": (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
    }),
    8: (components: {
        "bevy_ecs::name::Name": "Entrance",
        "bevy_transform::components::transform::Transform": (translation: (3.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
        "bevy_ecs::hierarchy::ChildOf": (7),
        "oxide_runtime::actors::ActorObject": (id: 5),
        "oxide_runtime::actors::Actor": (actor: "doors/door.oxactor", changes: [
            (object: "", component: "oxide_runtime::actors::tests::Door", field: ".speed", value: "9.0", removed: false, entity: None),
        ]),
    }),
})"#;

pub(crate) fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TransformPlugin));
    app.register_type::<Name>()
        .register_type::<Visibility>()
        .register_type::<Door>()
        .register_type::<Target>()
        .register_type::<oxide_remote::EditorOnly>()
        .register_type::<crate::folders::EditorFolder>();
    plugin(&mut app);
    let mut library = app.world_mut().resource_mut::<ActorLibrary>();
    library.add_text(DOOR, DOOR_TEXT);
    library.add_text(HOUSE, HOUSE_TEXT);
    app
}

pub(super) fn part(world: &World, root: Entity, key: &str) -> Entity {
    *objects(world, root).get(key).unwrap_or_else(|| panic!("no object {key:?} in {:?}", objects(world, root)))
}

pub(super) fn save(world: &mut World) -> String {
    scene::serialize(world).unwrap().0
}

fn instances(world: &mut World) -> Vec<Entity> {
    let mut found: Vec<Entity> = world.query_filtered::<Entity, (With<Actor>, Without<ActorPart>)>().iter(world).collect();
    found.sort();
    found
}

fn change(object: &str, component: &str, field: &str, value: &str) -> ActorChange {
    let component = format!("oxide_runtime::actors::tests::{component}");
    ActorChange { object: object.into(), component, field: field.into(), value: value.into(), ..default() }
}

#[test]
fn an_instance_has_the_objects_of_its_actor() {
    let mut app = app();
    let root = app.world_mut().spawn((Actor::new(DOOR), Transform::from_xyz(4.0, 0.0, 0.0))).id();
    app.update();
    let world = app.world_mut();
    assert_eq!(world.get::<Door>(root).unwrap().speed, 2.0);
    assert_eq!(world.get::<Transform>(root).unwrap().translation.x, 4.0);
    assert!(world.get::<ActorClass>(root).is_none());
    let (frame, lamp) = (part(world, root, "10"), part(world, root, "20"));
    assert_eq!(world.get::<ChildOf>(frame).unwrap().parent(), root);
    assert_eq!(world.get::<ChildOf>(lamp).unwrap().parent(), frame);
    assert_eq!(world.get::<Target>(lamp).unwrap().entity, Some(frame), "references stay inside the instance");
    assert!(changes(world, root).is_empty());
    assert_eq!(world.get::<GlobalTransform>(lamp).unwrap().translation(), Vec3::new(4.0, 0.0, 3.0));
}

#[test]
fn a_component_put_with_the_actor_wins() {
    let mut app = app();
    let root = app.world_mut().spawn((Actor::new(DOOR), Door { speed: 5.0, tags: vec![] })).id();
    app.update();
    assert_eq!(app.world().get::<Door>(root).unwrap().speed, 5.0);
}

#[test]
fn a_level_saves_only_what_an_instance_changes() {
    let mut app = app();
    let world = app.world_mut();
    let root = world.spawn_actor(DOOR, Transform::from_xyz(1.0, 2.0, 3.0)).unwrap();
    let goal = world.spawn((Name::new("Goal"), Transform::default())).id();
    let lamp = part(world, root, "20");
    world.get_mut::<Door>(root).unwrap().speed = 7.0;
    world.get_mut::<Transform>(lamp).unwrap().translation.z = 5.0;
    world.get_mut::<Target>(lamp).unwrap().entity = Some(goal);
    let text = save(world);
    assert!(!text.contains("Lamp") && !text.contains("wood"), "{text}");

    scene::replace_scene(world, &text, "levels/test.scn.ron").unwrap();
    let [root] = instances(world)[..] else { panic!("one instance") };
    let lamp = part(world, root, "20");
    assert_eq!(*world.get::<Door>(root).unwrap(), Door { speed: 7.0, tags: vec!["wood".into()] });
    assert_eq!(world.get::<Transform>(root).unwrap().translation, Vec3::new(1.0, 2.0, 3.0));
    assert_eq!(world.get::<Transform>(lamp).unwrap().translation.z, 5.0);
    let goal = world.get::<Target>(lamp).unwrap().entity.unwrap();
    assert_eq!(world.get::<Name>(goal).unwrap().as_str(), "Goal");
    assert!(world.get::<Actor>(root).unwrap().changes.is_empty(), "applied, not kept");
    assert_eq!(changes(world, root).len(), 3);
    assert_eq!(save(world).matches("ActorChange").count(), text.matches("ActorChange").count());
}

#[test]
fn lists_can_get_shorter_and_components_can_go() {
    let mut app = app();
    let world = app.world_mut();
    let root = world.spawn_actor(DOOR, Transform::default()).unwrap();
    world.get_mut::<Door>(root).unwrap().tags.clear();
    let lamp = part(world, root, "20");
    world.entity_mut(lamp).remove::<Target>();
    let text = save(world);
    scene::replace_scene(world, &text, "levels/test.scn.ron").unwrap();
    let root = instances(world)[0];
    assert!(world.get::<Door>(root).unwrap().tags.is_empty());
    assert!(world.get::<Target>(part(world, root, "20")).is_none());
}

#[test]
fn a_new_version_reaches_the_instances_and_keeps_what_they_change() {
    let mut app = app();
    let world = app.world_mut();
    let plain = world.spawn_actor(DOOR, Transform::default()).unwrap();
    let fast = world.spawn_actor(DOOR, Transform::from_xyz(9.0, 0.0, 0.0)).unwrap();
    world.get_mut::<Door>(fast).unwrap().speed = 7.0;
    let (frame, lamp) = (part(world, fast, "10"), part(world, fast, "20"));

    // Slower, painted, and the lamp is not there any more: there is a bell.
    let text = DOOR_TEXT.replace("speed: 2.0", "speed: 1.0").replace("\"wood\"", "\"red\"").replace("Lamp", "Bell").replace("id: 20", "id: 30");
    assert_eq!(changed(world, DOOR, Some(text)), 2);
    assert_eq!(*world.get::<Door>(plain).unwrap(), Door { speed: 1.0, tags: vec!["red".into()] });
    assert_eq!(*world.get::<Door>(fast).unwrap(), Door { speed: 7.0, tags: vec!["red".into()] });
    assert_eq!(world.get::<Transform>(fast).unwrap().translation.x, 9.0);
    assert_eq!(part(world, fast, "10"), frame, "what is in both is the same entity");
    assert!(world.get_entity(lamp).is_err());
    let bell = part(world, fast, "30");
    assert_eq!(world.get::<Name>(bell).unwrap().as_str(), "Bell");
    assert_eq!(world.get::<Target>(bell).unwrap().entity, Some(frame));
    assert_eq!(changes(world, fast), vec![change("", "Door", ".speed", "7.0")]);
}

#[test]
fn a_broken_version_leaves_the_instances_as_they_are() {
    let mut app = app();
    let world = app.world_mut();
    let root = world.spawn_actor(DOOR, Transform::default()).unwrap();
    assert_eq!(changed(world, DOOR, Some("(what".into())), 0);
    assert_eq!(world.get::<Door>(root).unwrap().speed, 2.0);
    assert!(save(world).contains(DOOR));
    assert_eq!(changed(world, DOOR, Some(DOOR_TEXT.replace("speed: 2.0", "speed: 3.0"))), 1);
    assert_eq!(world.get::<Door>(root).unwrap().speed, 3.0);
}

#[test]
fn scale_and_visibility_are_the_ones_of_the_actor_until_they_are_changed() {
    let mut app = app();
    let world = app.world_mut();
    let big = DOOR_TEXT.replacen("scale: (1.0, 1.0, 1.0)", "scale: (2.0, 2.0, 2.0)", 1);
    changed(world, DOOR, Some(big));
    let follows = world.spawn_actor(DOOR, Transform::default()).unwrap();
    let small = world.spawn_actor(DOOR, Transform::default()).unwrap();
    assert_eq!(world.get::<Transform>(follows).unwrap().scale, Vec3::splat(2.0));
    world.get_mut::<Transform>(small).unwrap().scale = Vec3::ONE;
    world.entity_mut(small).insert(Name::new("Small"));
    let text = save(world);
    scene::replace_scene(world, &text, "levels/test.scn.ron").unwrap();
    let scales: Vec<(bool, Vec3)> = instances(world)
        .into_iter()
        .map(|e| (world.get::<Name>(e).unwrap().as_str() == "Small", world.get::<Transform>(e).unwrap().scale))
        .collect();
    assert!(scales.contains(&(false, Vec3::splat(2.0))) && scales.contains(&(true, Vec3::ONE)), "{scales:?}");
    changed(world, DOOR, Some(DOOR_TEXT.replacen("scale: (1.0, 1.0, 1.0)", "scale: (3.0, 3.0, 3.0)", 1)));
    let mut scales: Vec<f32> = instances(world).into_iter().map(|e| world.get::<Transform>(e).unwrap().scale.x).collect();
    scales.sort_by(f32::total_cmp);
    assert_eq!(scales, [1.0, 3.0]);
}

#[test]
fn an_actor_inside_another_follows_its_own_file() {
    let mut app = app();
    let world = app.world_mut();
    let house = world.spawn_actor(HOUSE, Transform::default()).unwrap();
    let door = part(world, house, "5");
    let lamp = part(world, house, "5/20");
    assert_eq!(*world.get::<Door>(door).unwrap(), Door { speed: 9.0, tags: vec!["wood".into()] });
    assert_eq!(world.get::<Actor>(door).unwrap().actor, DOOR);
    assert_eq!(world.get::<ActorPart>(lamp).unwrap().instance, house);
    assert_eq!(world.get::<Target>(lamp).unwrap().entity, Some(part(world, house, "5/10")));
    assert!(changes(world, house).is_empty());

    world.get_mut::<Transform>(lamp).unwrap().translation.z = 4.0;
    let text = save(world);
    assert!(text.contains("5/20") && !text.contains(DOOR), "only the house is in the level: {text}");
    scene::replace_scene(world, &text, "levels/test.scn.ron").unwrap();
    let house = instances(world)[0];
    assert_eq!(world.get::<Transform>(part(world, house, "5/20")).unwrap().translation.z, 4.0);

    changed(world, DOOR, Some(DOOR_TEXT.replace("wood", "red").replace("speed: 2.0", "speed: 1.0")));
    assert_eq!(*world.get::<Door>(part(world, house, "5")).unwrap(), Door { speed: 9.0, tags: vec!["red".into()] });
    assert_eq!(world.get::<Transform>(part(world, house, "5/20")).unwrap().translation.z, 4.0);
}

#[test]
fn a_variant_follows_its_base() {
    let mut app = app();
    let world = app.world_mut();
    let root = world.spawn_actor(DOOR, Transform::default()).unwrap();
    world.get_mut::<Door>(root).unwrap().speed = 7.0;
    let made = methods::create(world, &[root], "doors/fast.oxactor").unwrap();
    let root = Entity::from_bits(made.entity);
    assert_eq!(definition::get(world, "doors/fast.oxactor").unwrap().base.as_deref(), Some(DOOR));
    assert_eq!(definition::get(world, "doors/fast.oxactor").unwrap().class.icon, "door", "as the base");
    assert_eq!(world.get::<Actor>(root).unwrap().actor, "doors/fast.oxactor");
    assert_eq!(world.get::<Door>(root).unwrap().speed, 7.0);
    assert!(changes(world, root).is_empty(), "it is the actor that is fast: {:?}", changes(world, root));
    assert!(!made.text.contains("Lamp"));
    changed(world, DOOR, Some(DOOR_TEXT.replace("wood", "red").replace("speed: 2.0", "speed: 1.0")));
    assert_eq!(*world.get::<Door>(root).unwrap(), Door { speed: 7.0, tags: vec!["red".into()] });
}

/// The values one instance changes become the actor's, and the others follow.
#[test]
fn an_instance_gives_its_changes_to_its_actor() {
    let mut app = app();
    let world = app.world_mut();
    let level = world.spawn(Name::new("Outside")).id();
    let one = world.spawn_actor(DOOR, Transform::from_xyz(5.0, 0.0, 0.0)).unwrap();
    let other = world.spawn_actor(DOOR, Transform::default()).unwrap();
    let (frame, lamp) = (part(world, one, "10"), part(world, one, "20"));
    world.get_mut::<Door>(one).unwrap().speed = 7.0;
    world.get_mut::<Transform>(lamp).unwrap().translation.z = 4.0;
    world.get_mut::<Target>(lamp).unwrap().entity = Some(level);
    world.entity_mut(other).get_mut::<Door>().unwrap().tags = vec!["mine".into()];

    // Only an object of it.
    let done = methods::apply(world, lamp).unwrap();
    assert_eq!(done.path, DOOR);
    assert_eq!(done.left.len(), 1, "a value that names an object of the level stays: {:?}", done.left);
    assert_eq!(world.get::<Transform>(part(world, other, "20")).unwrap().translation.z, 4.0);
    assert_eq!(world.get::<Door>(other).unwrap().speed, 2.0);
    assert_eq!(world.get::<Target>(lamp).unwrap().entity, Some(level));

    // All of it.
    let done = methods::apply(world, one).unwrap();
    assert_eq!(*world.get::<Door>(other).unwrap(), Door { speed: 7.0, tags: vec!["mine".into()] });
    assert_eq!(world.get::<Transform>(one).unwrap().translation.x, 5.0);
    assert!(done.text.contains("id: 10") && done.text.contains("id: 20") && !done.text.contains("ActorPart"), "{}", done.text);
    assert_eq!(changes(world, one).len(), 1);
    world.get_mut::<Target>(lamp).unwrap().entity = Some(frame);
    assert_eq!(changes(world, one), []);
    assert!(methods::apply(world, one).is_err(), "nothing is left to give");
}

/// What is changed in an actor inside another one, or in what a variant takes from its
/// base, stays out of their files.
#[test]
fn changes_go_to_the_actor_that_was_placed() {
    let mut app = app();
    let world = app.world_mut();
    let house = world.spawn_actor(HOUSE, Transform::default()).unwrap();
    world.get_mut::<Door>(part(world, house, "5")).unwrap().speed = 4.0;
    world.get_mut::<Transform>(part(world, house, "5/20")).unwrap().translation.z = 6.0;
    let done = methods::apply(world, house).unwrap();
    assert_eq!(done.path, HOUSE);
    assert!(done.text.contains("4.0") && !done.text.contains("9.0"), "the change takes the place of the old one: {}", done.text);
    let again = world.spawn_actor(HOUSE, Transform::default()).unwrap();
    assert_eq!(world.get::<Door>(part(world, again, "5")).unwrap().speed, 4.0);
    assert_eq!(world.get::<Transform>(part(world, again, "5/20")).unwrap().translation.z, 6.0);
    let door = world.spawn_actor(DOOR, Transform::default()).unwrap();
    assert_eq!(world.get::<Door>(door).unwrap().speed, 2.0);

    world.get_mut::<Door>(door).unwrap().speed = 7.0;
    let fast = Entity::from_bits(methods::create(world, &[door], "doors/fast.oxactor").unwrap().entity);
    world.get_mut::<Transform>(part(world, fast, "20")).unwrap().translation.z = 1.0;
    let done = methods::apply(world, fast).unwrap();
    assert_eq!(done.path, "doors/fast.oxactor");
    assert_eq!(changes(world, fast), []);
    let base = world.spawn_actor(DOOR, Transform::default()).unwrap();
    assert_eq!(world.get::<Transform>(part(world, base, "20")).unwrap().translation.z, 2.0);
}

#[test]
fn an_actor_cannot_contain_itself() {
    let mut app = app();
    let world = app.world_mut();
    world.resource_mut::<ActorLibrary>().add_text(DOOR, HOUSE_TEXT.replace("doors/door", "house"));
    world.resource_mut::<ActorLibrary>().add_text(HOUSE, HOUSE_TEXT);
    let err = world.spawn_actor(HOUSE, Transform::default()).unwrap_err();
    assert!(err.contains("contains itself"), "{err}");
}

#[test]
fn objects_of_the_level_become_an_actor() {
    let mut app = app();
    let world = app.world_mut();
    let parent = world.spawn((Name::new("Parent"), Transform::from_xyz(100.0, 0.0, 0.0))).id();
    let table = world.spawn((Name::new("Table"), Transform::from_xyz(1.0, 0.0, 2.0), Door { speed: 1.0, tags: vec![] }, ChildOf(parent))).id();
    world.spawn((Name::new("Leg"), Transform::from_xyz(0.5, 0.0, 0.0), ChildOf(table)));
    let made = methods::create(world, &[table], "table.oxactor").unwrap();
    let root = Entity::from_bits(made.entity);
    assert!(world.get_entity(table).is_err());
    assert_eq!(world.get::<ChildOf>(root).unwrap().parent(), parent);
    assert_eq!(world.get::<Transform>(root).unwrap().translation, Vec3::new(1.0, 0.0, 2.0));
    assert_eq!(world.get::<Name>(root).unwrap().as_str(), "Table");
    assert_eq!(objects(world, root).len(), 2);
    assert!(made.text.contains("ActorObject"));
    assert!(changes(world, root).is_empty(), "{:?}", changes(world, root));

    // Two objects: they hang from a new one.
    let a = world.spawn((Name::new("A"), Transform::from_xyz(0.0, 0.0, 1.0))).id();
    let b = world.spawn((Name::new("B"), Transform::from_xyz(4.0, 0.0, 3.0))).id();
    let made = methods::create(world, &[a, b], "props/pair.oxactor").unwrap();
    let root = Entity::from_bits(made.entity);
    assert_eq!(world.get::<Transform>(root).unwrap().translation, Vec3::new(2.0, 0.0, 1.0));
    assert_eq!(world.get::<Name>(root).unwrap().as_str(), "pair");
    let mut places: Vec<Vec3> =
        objects(world, root).iter().filter(|(key, _)| !key.is_empty()).map(|(_, e)| world.get::<Transform>(*e).unwrap().translation).collect();
    places.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(places, [Vec3::new(-2.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 2.0)]);
}

#[test]
fn an_unpacked_instance_is_ordinary_objects() {
    let mut app = app();
    let world = app.world_mut();
    let house = world.spawn_actor(HOUSE, Transform::default()).unwrap();
    let (door, lamp) = (part(world, house, "5"), part(world, house, "5/20"));
    instance::unpack(world, house);
    assert!(world.get::<Actor>(house).is_none());
    assert!(world.get::<ActorPart>(door).is_none());
    assert_eq!(*world.get::<ActorPart>(lamp).unwrap(), ActorPart { instance: door, object: "20".into() }, "the door is still a door");
    assert_eq!(changes(world, door), vec![change("", "Door", ".speed", "9.0")]);
    let text = save(world);
    assert!(text.contains("House") && text.contains(DOOR), "{text}");
}

#[test]
fn a_copy_of_an_instance_is_an_instance() {
    let mut app = app();
    let world = app.world_mut();
    let root = world.spawn_actor(DOOR, Transform::default()).unwrap();
    let lamp = part(world, root, "20");
    world.get_mut::<Transform>(lamp).unwrap().translation.z = 5.0;
    let copied = editing::serialize(world, &[root]).unwrap();
    assert_eq!(copied.parts.len(), 2);
    let request = SpawnEntities { data: copied.data, roots: copied.roots, parts: copied.parts, offset: None };
    let spawned = editing::spawn(world, &request).unwrap();
    let copy = Entity::from_bits(spawned.roots[0].1);
    let new_lamp = part(world, copy, "20");
    assert_ne!(new_lamp, lamp);
    assert_eq!(world.get::<Transform>(new_lamp).unwrap().translation.z, 5.0);
    assert!(spawned.all.contains(&(lamp.to_bits(), new_lamp.to_bits())), "undo finds the lamp again");
}

#[test]
fn actors_declared_in_code() {
    let mut app = app();
    app.add_actor(ActorInfo::new("Enemies/Turret").icon("turret").category("Enemies").on_spawn(|entity| { entity.insert(Native); }), |actor| {
        actor.insert(Door { speed: 3.0, tags: vec![] }).with_child((Name::new("Barrel"), Transform::from_xyz(0.0, 0.0, 1.0)));
    });
    let world = app.world_mut();
    let root = world.spawn_actor("Enemies/Turret", Transform::default()).unwrap();
    assert_eq!(world.get::<Name>(root).unwrap().as_str(), "Turret");
    assert_eq!(world.get::<Door>(root).unwrap().speed, 3.0);
    assert!(world.get::<Native>(root).is_some());
    let barrel = objects(world, root).into_iter().find(|(key, _)| !key.is_empty()).unwrap();
    world.get_mut::<Transform>(barrel.1).unwrap().translation.z = 2.0;
    let text = save(world);
    scene::replace_scene(world, &text, "levels/test.scn.ron").unwrap();
    let root = instances(world)[0];
    assert_eq!(world.get::<Transform>(part(world, root, &barrel.0)).unwrap().translation.z, 2.0, "the number of an object is the same at every start");
    let entry = methods::list(world).into_iter().find(|entry| entry.actor == "Enemies/Turret").unwrap();
    assert_eq!((entry.label.as_str(), entry.icon.as_str(), entry.engine), ("Turret", "turret", false));
    assert!(entry.source.unwrap().file.ends_with("actors/tests.rs"));
}

#[test]
fn the_tree_says_what_is_changed() {
    let mut app = app();
    let world = app.world_mut();
    let house = world.spawn_actor(HOUSE, Transform::default()).unwrap();
    let lamp = part(world, house, "5/20");
    world.get_mut::<Transform>(lamp).unwrap().translation.z = 5.0;
    let reply = world.run_system_cached_with(methods::tree_method, Some(serde_json::json!({ "entity": lamp.to_bits() }))).unwrap().unwrap();
    let tree: oxide_protocol::actors::ActorTree = serde_json::from_value(reply).unwrap();
    assert_eq!(tree.values["bevy_transform::components::transform::Transform"]["translation"], serde_json::json!([0.0, 0.0, 2.0]));
    assert_eq!(tree.values["oxide_runtime::actors::tests::Target"]["entity"], serde_json::json!(part(world, house, "5/10").to_bits()));
    let seen: Vec<(&str, u32, bool, usize)> = tree.objects.iter().map(|o| (o.name.as_str(), o.depth, o.inside, o.changed.len())).collect();
    assert_eq!(seen, [("House", 0, false, 0), ("Entrance", 1, false, 0), ("Frame", 2, true, 0), ("Lamp", 3, true, 1)]);
    assert_eq!(tree.objects[1].actor.as_deref(), Some(DOOR));
}

#[test]
fn play_puts_the_objects_back() {
    let mut app = app();
    app.init_resource::<oxide_remote::editor::EditorState>();
    let world = app.world_mut();
    let root = world.spawn_actor(DOOR, Transform::default()).unwrap();
    let (frame, lamp) = (part(world, root, "10"), part(world, root, "20"));
    crate::play::start(world).unwrap();
    world.entity_mut(lamp).despawn();
    world.get_mut::<Transform>(frame).unwrap().translation.z = 50.0;
    world.get_mut::<Door>(root).unwrap().speed = 50.0;
    let spawned = world.spawn_actor(DOOR, Transform::default()).unwrap();
    crate::play::stop(world).unwrap();
    assert!(world.get_entity(spawned).is_err(), "made while playing");
    assert_eq!(objects(world, root).len(), 3);
    assert_eq!(world.get::<Transform>(part(world, root, "10")).unwrap().translation.z, 1.0);
    let lamp = part(world, root, "20");
    assert_eq!(world.get::<Target>(lamp).unwrap().entity, Some(part(world, root, "10")));
    assert!(changes(world, root).is_empty(), "{:?}", changes(world, root));
}

#[test]
fn systems_initialize() {
    let mut world = World::new();
    IntoSystem::into_system(instance::any_waiting).initialize(&mut world);
    IntoSystem::into_system(instance::spawn_waiting).initialize(&mut world);
}

#[test]
fn a_renamed_actor_keeps_its_instances_and_their_changes() {
    let mut app = app();
    let door = app.world_mut().spawn((Actor::new(DOOR), Transform::default())).id();
    let house = app.world_mut().spawn((Actor::new(HOUSE), Transform::from_xyz(9.0, 0.0, 0.0))).id();
    app.update();
    let world = app.world_mut();
    world.get_mut::<Door>(door).unwrap().speed = 7.0;
    let (before, inside) = (objects(world, door), objects(world, house));
    let moved = [(DOOR.to_owned(), "gates/old.oxactor".to_owned())];
    crate::used_assets::follow_moves(world, &moved);
    super::definition::follow_moves(world, &moved);
    app.update();
    let world = app.world_mut();
    assert_eq!((objects(world, door), objects(world, house)), (before, inside), "nothing was made again");
    assert_eq!(changes(world, door).len(), 1);
    assert_eq!(changes(world, house), [], "the door inside is the same door");
    let text = save(world);
    assert!(text.contains("gates/old.oxactor") && !text.contains(DOOR), "{text}");
    // It still follows its file; the editor has written the new name in the others.
    world.resource_mut::<ActorLibrary>().add_text(HOUSE, HOUSE_TEXT.replace(DOOR, "gates/old.oxactor"));
    let new = DOOR_TEXT.replace("speed: 2.0", "speed: 3.0");
    assert_eq!(super::instance::changed(world, "gates/old.oxactor", Some(new)), 2);
    assert_eq!(world.get::<Door>(door).unwrap().speed, 7.0);
}
