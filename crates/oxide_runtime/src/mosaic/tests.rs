use super::level::Mosaic;
use super::*;
use crate::numbers::{LevelObject, LevelObjects};
use crate::scene;
use bevy::time::TimeUpdateStrategy;
use oxide_remote::editor::{EditorCamera, EditorState};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Points at another object, near or far.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component)]
struct Points {
    #[entities]
    to: Option<Entity>,
}

/// A folder of its own for the test, and the level in it.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("oxide-mosaic-{}-{count}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn level(&self) -> PathBuf {
        self.0.join("city.scn.ron")
    }

    /// The files of the level and what is in them.
    fn files(&self) -> std::collections::BTreeMap<String, String> {
        let mut out = std::collections::BTreeMap::new();
        for folder in [self.0.clone(), self.0.join("city.tiles")] {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten().filter(|entry| entry.path().is_file()) {
                out.insert(entry.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(entry.path()).unwrap());
            }
        }
        out
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TransformPlugin)).insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(50)));
    app.register_type::<Name>().register_type::<Visibility>().register_type::<crate::primitives::Shape>().register_type::<Points>().register_type::<crate::folders::EditorFolder>();
    crate::numbers::plugin(&mut app);
    crate::actors::plugin(&mut app);
    plugin(&mut app);
    // The tests do not wait for the clock.
    app.world_mut().resource_mut::<stream::MosaicSettings>().budget_ms = 1000.0;
    app.finish();
    app.cleanup();
    app
}

/// The same, as the editor has it: with its camera.
fn editor() -> App {
    let mut app = app();
    app.init_resource::<EditorState>();
    app.world_mut().spawn((EditorCamera::default(), Transform::default(), oxide_remote::EditorOnly));
    app
}

/// Lamps every 50 m along X, up to 5 km from the origin; each points at the next one. A
/// table with a cup on it stands at 1010 m.
const LAMPS: usize = 100;

fn street(app: &mut App, folder: &Folder) {
    let world = app.world_mut();
    world.spawn((Name::new("World"), Transform::default(), LargeWorld::default()));
    world.spawn((Name::new("Sun"), Transform::from_xyz(3000.0, 0.0, 50.0), AlwaysLoaded));
    let lamps: Vec<Entity> = (0..LAMPS).map(|i| world.spawn((Name::new(format!("Lamp {i}")), Transform::from_xyz(i as f32 * 50.0 + 5.0, 3.0, 0.0), Visibility::default())).id()).collect();
    for (lamp, next) in lamps.iter().zip(lamps[1..].iter().map(Some).chain([None])) {
        world.entity_mut(*lamp).insert(Points { to: next.copied() });
    }
    let table = world.spawn((Name::new("Table"), Transform::from_xyz(1010.0, 8.0, 0.0), Visibility::default())).id();
    world.spawn((Name::new("Cup"), Transform::from_xyz(0.0, 0.5, 0.8), Visibility::default(), ChildOf(table)));
    // One file: it is cut in tiles when it is saved as a large world.
    let (text, _) = scene::serialize(world).unwrap();
    std::fs::write(folder.level(), text).unwrap();
}

/// A street in tiles on disk.
fn town() -> Folder {
    let folder = Folder::new();
    let mut maker = editor();
    street(&mut maker, &folder);
    open(&mut maker, &folder.level());
    scene::save(maker.world_mut(), &folder.level()).unwrap();
    folder
}

fn open(app: &mut App, level: &Path) {
    scene::load(app.world_mut(), level).unwrap();
}

fn look_from(app: &mut App, x: f32) {
    let world = app.world_mut();
    if let Some(mut at) = world.query_filtered::<&mut Transform, With<EditorCamera>>().iter_mut(world).next() {
        at.translation.x = x;
        return;
    }
    let source = world.query_filtered::<Entity, With<Viewer>>().iter(world).next();
    let source = source.unwrap_or_else(|| world.spawn((Viewer, StreamingSource::default(), oxide_remote::AssetPart { instance: Entity::PLACEHOLDER })).id());
    world.entity_mut(source).insert(Transform::from_xyz(x, 0.0, 1.0));
}

/// Who the world is loaded around in the tests without an editor.
#[derive(Component)]
struct Viewer;

/// The lines that are different, when some are.
fn assert_same(files: &std::collections::BTreeMap<String, String>, before: &std::collections::BTreeMap<String, String>, why: &str) {
    let mut lines = Vec::new();
    for name in files.keys().chain(before.keys()).collect::<std::collections::BTreeSet<_>>() {
        let (new, old) = (files.get(name).map_or("", String::as_str), before.get(name).map_or("", String::as_str));
        lines.extend(old.lines().filter(|line| !new.lines().any(|other| other == *line)).map(|line| format!("{name} - {line}")));
        lines.extend(new.lines().filter(|line| !old.lines().any(|other| other == *line)).map(|line| format!("{name} + {line}")));
    }
    lines.truncate(20);
    assert!(files == before, "{why}:\n{}", lines.join("\n"));
}

/// Some time for the other threads: a sleep lasts much longer than it is asked to.
fn breathe(time: Duration) {
    let begun = Instant::now();
    while begun.elapsed() < time {
        std::thread::yield_now();
    }
}

/// Until nothing arrives and nothing leaves.
fn settle(app: &mut App) {
    // Whoever moved is seen at the next frame, and the world is looked at ten times a second.
    for _ in 0..4 {
        app.update();
    }
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_secs(60) {
        app.update();
        let mosaic = app.world().resource::<Mosaic>();
        let (_, arriving, leaving) = mosaic.stream.count();
        if arriving + leaving == 0 && mosaic.stream.is_settled() {
            return;
        }
        std::thread::yield_now();
    }
    panic!("it never ends: {:?}", app.world().resource::<Mosaic>().stream.count());
}

fn object(app: &App, name: &str) -> (u64, Option<Entity>) {
    let mosaic = app.world().resource::<Mosaic>();
    let number = mosaic.index().objects().find(|object| object.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("no {name}")).number;
    (number, app.world().resource::<LevelObjects>().entity(number))
}

fn is_there(app: &App, name: &str) -> bool {
    object(app, name).1.is_some_and(|entity| app.world().get::<Transform>(entity).is_some())
}

fn lamps(app: &App) -> Vec<usize> {
    (0..LAMPS).filter(|i| is_there(app, &format!("Lamp {i}"))).collect()
}

#[test]
fn the_system_has_no_access_conflicts() {
    let mut app = app();
    app.update();
    IntoSystem::into_system(level::keep_ticks).initialize(app.world_mut());
}

#[test]
fn a_large_world_is_written_in_tiles() {
    let folder = town();
    let files = folder.files();
    // 5 km in squares of 256 m.
    assert_eq!(files.len(), 1 + 20, "{:?}", files.keys());
    let whole = &files["city.scn.ron"];
    assert!(whole.contains("LargeWorld") && whole.contains("Sun") && !whole.contains("Lamp"));
    assert!(files["x0_y0.oxtile"].contains("\"Lamp 0\"") && files["x1024_y0.oxtile"].contains("\"Lamp 21\""));
    let table = files.values().find(|text| text.contains("\"Table\"")).unwrap();
    assert!(table.contains("\"Cup\""), "with what hangs from it");

    // Opened by somebody else, who touches nothing: not a letter changes.
    let mut other = editor();
    open(&mut other, &folder.level());
    look_from(&mut other, 1000.0);
    settle(&mut other);
    let stamp = |name: &str| std::fs::metadata(folder.0.join("city.tiles").join(name)).unwrap().modified().unwrap();
    let before = stamp("x1024_y0.oxtile");
    scene::save(other.world_mut(), &folder.level()).unwrap();
    assert_eq!(folder.files(), files);
    assert_eq!(stamp("x1024_y0.oxtile"), before, "a file that is the same is not written");
}

#[test]
fn the_world_is_loaded_around_who_looks_at_it() {
    let folder = town();
    let mut app = app();
    open(&mut app, &folder.level());
    assert!(is_there(&app, "Sun") && lamps(&app).is_empty(), "at the start what is of the whole level");
    look_from(&mut app, 0.0);
    settle(&mut app);
    let near = lamps(&app);
    assert!(near.contains(&0) && near.contains(&5) && !near.contains(&10), "{near:?}");
    // The next one is not there yet, but who it is is known.
    let last = *near.last().unwrap();
    let next = app.world().get::<Points>(object(&app, &format!("Lamp {last}")).1.unwrap()).unwrap().to.unwrap();
    assert!(app.world().get::<Away>(next).is_some());
    let first = object(&app, "Lamp 0").1.unwrap();

    look_from(&mut app, 1000.0);
    settle(&mut app);
    let near = lamps(&app);
    assert!(near.contains(&20) && !near.contains(&0) && !near.contains(&40), "{near:?}");
    assert!(app.world().get::<Away>(first).is_some() && app.world().get::<Name>(first).is_none(), "nothing of it is left");
    let (table, cup) = (object(&app, "Table").1.unwrap(), object(&app, "Cup").1.unwrap());
    assert_eq!(app.world().get::<ChildOf>(cup).map(ChildOf::parent), Some(table));
    assert_eq!(app.world().get::<GlobalTransform>(cup).unwrap().translation(), Vec3::new(1010.0, 8.5, 0.8));

    look_from(&mut app, 0.0);
    settle(&mut app);
    assert_eq!(object(&app, "Lamp 0").1, Some(first), "it is the same entity");
    assert_eq!(app.world().get::<Name>(first).unwrap().as_str(), "Lamp 0");
    assert!(app.world().get_entity(cup).is_ok() && app.world().get::<Away>(cup).is_some());
}

/// Two places far from each other can be worked on without going back and forth.
#[test]
fn a_place_that_is_kept_stays_wherever_the_camera_goes() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    look_from(&mut app, 0.0);
    app.world_mut().resource_mut::<Mosaic>().stream.keep([1000.0, 0.0]).unwrap();
    settle(&mut app);
    let near = lamps(&app);
    assert!(near.contains(&0) && near.contains(&20) && !near.contains(&40), "{near:?}");
    let around = methods::state(app.world_mut(), false).around;
    assert_eq!(around.iter().map(|around| around.kept).collect::<Vec<_>>(), [false, true], "the camera is the first");
    look_from(&mut app, 4000.0);
    settle(&mut app);
    let near = lamps(&app);
    assert!(near.contains(&20) && near.contains(&80) && !near.contains(&0), "{near:?}");
    let mut mosaic = app.world_mut().resource_mut::<Mosaic>();
    assert!(!mosaic.stream.let_go([2000.0, 0.0], 256.0), "there is nothing there");
    assert!(mosaic.stream.let_go([1100.0, 0.0], 256.0));
    settle(&mut app);
    assert!(!is_there(&app, "Lamp 20"));
    let mut mosaic = app.world_mut().resource_mut::<Mosaic>();
    assert!((0..20).any(|_| mosaic.stream.keep([0.0; 2]).is_err()), "not without end");
}

#[test]
fn what_is_in_a_square_is_known_also_from_afar() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    look_from(&mut app, 4000.0);
    settle(&mut app);
    // From 960 to 1024 m: the lamp at 1005 and the table, whose cup is not a hierarchy of its own.
    let names = ["Lamp 20", "Table"].map(|name| object(&app, name).1.unwrap());
    let mut here = methods::inside(app.world(), [1000.0, 10.0]);
    here.sort();
    let mut wanted: Vec<Entity> = names.into();
    wanted.sort();
    assert_eq!(here, wanted);
    assert!(here.iter().all(|entity| app.world().get::<Away>(*entity).is_some()));
    assert_eq!(methods::inside(app.world(), [1000.0, 5000.0]), []);
}

#[test]
fn who_goes_fast_finds_the_world_there() {
    let folder = town();
    let mut app = app();
    open(&mut app, &folder.level());
    look_from(&mut app, 0.0);
    settle(&mut app);
    // 200 m/s: 10 m for every frame of the test.
    for step in 0..450 {
        let x = step as f32 * 10.0;
        look_from(&mut app, x);
        app.update();
        breathe(Duration::from_millis(2));
        let here = ((x - 5.0) / 50.0).round().max(0.0) as usize;
        assert!(step < 20 || is_there(&app, &format!("Lamp {here}")), "at {x} m there is no Lamp {here}");
    }
}

/// In play, what goes along with a player where the level has nothing does not vanish on the
/// way. Left there alone it goes, and it is there when somebody comes back.
#[test]
fn what_goes_along_stays() {
    let folder = town();
    let mut app = app();
    open(&mut app, &folder.level());
    look_from(&mut app, 1000.0);
    settle(&mut app);
    let table = object(&app, "Table").1.unwrap();
    let go = |app: &mut App, y: f32| {
        let world = app.world_mut();
        let viewer = world.query_filtered::<Entity, With<Viewer>>().single(world).unwrap();
        world.get_mut::<Transform>(viewer).unwrap().translation = Vec3::new(1000.0, y, 1.0);
    };
    for step in 1..=90 {
        let y = step as f32 * 10.0;
        go(&mut app, y);
        app.world_mut().get_mut::<Transform>(table).unwrap().translation.y = y + 8.0;
        app.update();
        breathe(Duration::from_millis(1));
        assert!(app.world().get::<Name>(table).is_some(), "at {y} m the table is not there any more");
    }
    settle(&mut app);
    assert!(is_there(&app, "Table") && is_there(&app, "Cup") && lamps(&app).is_empty());

    // In a game that saves nothing it is then where the level has it, once somebody is there.
    let world = app.world_mut();
    let viewer = world.query_filtered::<Entity, With<Viewer>>().single(world).unwrap();
    world.get_mut::<Transform>(viewer).unwrap().translation = Vec3::new(3000.0, 900.0, 1.0);
    settle(&mut app);
    assert!(!is_there(&app, "Table") && !is_there(&app, "Cup"));
    go(&mut app, 900.0);
    settle(&mut app);
    assert!(!is_there(&app, "Table"));
    go(&mut app, 0.0);
    settle(&mut app);
    assert!(is_there(&app, "Table") && lamps(&app).contains(&20));
    assert!(app.world().get::<Transform>(table).unwrap().translation.y < 100.0);
    assert_eq!(app.world().get::<ChildOf>(object(&app, "Cup").1.unwrap()).map(ChildOf::parent), Some(table));
}

#[test]
fn a_change_outlives_the_cell_it_was_made_in() {
    let folder = town();
    let files = folder.files();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let lamp = object(&app, "Lamp 2").1.unwrap();
    let gone = object(&app, "Lamp 3").1.unwrap();
    app.world_mut().get_mut::<Transform>(lamp).unwrap().translation.z = 7.0;
    app.world_mut().despawn(gone);
    let new = app.world_mut().spawn((Name::new("Bench"), Transform::from_xyz(40.0, 0.0, 0.0), Visibility::default())).id();
    look_from(&mut app, 3000.0);
    settle(&mut app);
    assert!(app.world().get::<Away>(lamp).is_some());
    assert_eq!(folder.files(), files, "nothing is written until the level is saved");
    look_from(&mut app, 0.0);
    settle(&mut app);
    assert_eq!(app.world().get::<Transform>(lamp).unwrap().translation.z, 7.0);

    look_from(&mut app, 3000.0);
    settle(&mut app);
    scene::save(app.world_mut(), &folder.level()).unwrap();
    let after = folder.files();
    let changed: Vec<&String> = after.iter().filter(|(name, text)| files.get(*name) != Some(text)).map(|(name, _)| name).collect();
    assert_eq!(changed, ["x0_y0.oxtile"], "only the file of what changed");
    let text = &after["x0_y0.oxtile"];
    assert!(text.contains("Bench") && !text.contains("\"Lamp 3\"") && text.contains("7.0"), "{text}");
    // Now that it is saved the bench goes with its cell, far as it is.
    settle(&mut app);
    for _ in 0..10 {
        app.update();
    }
    assert!(app.world().get::<Away>(new).is_some());
}

#[test]
fn what_moves_far_changes_file() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let lamp = object(&app, "Lamp 1").1.unwrap();
    app.world_mut().get_mut::<Transform>(lamp).unwrap().translation.x = 4000.0;
    scene::save(app.world_mut(), &folder.level()).unwrap();
    let files = folder.files();
    assert!(!files["x0_y0.oxtile"].contains("\"Lamp 1\"") && files["x3840_y0.oxtile"].contains("\"Lamp 1\""));
    settle(&mut app);
    for _ in 0..10 {
        app.update();
    }
    assert!(!is_there(&app, "Lamp 1"), "it is loaded where it stands now");
}

/// Two people change two lamps of the same tile, and a third adds one.
#[test]
fn changes_to_different_objects_merge() {
    if std::process::Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let folder = town();
    let tile = folder.0.join("city.tiles").join("x0_y0.oxtile");
    let base = std::fs::read_to_string(&tile).unwrap();
    let edited = |change: &dyn Fn(&mut App)| {
        std::fs::write(&tile, &base).unwrap();
        let mut app = editor();
        open(&mut app, &folder.level());
        settle(&mut app);
        change(&mut app);
        scene::save(app.world_mut(), &folder.level()).unwrap();
        std::fs::read_to_string(&tile).unwrap()
    };
    let lift = |app: &mut App, name: &str| {
        let lamp = object(app, name).1.unwrap();
        app.world_mut().get_mut::<Transform>(lamp).unwrap().translation.z = 9.0;
    };
    let ours = edited(&|app| lift(app, "Lamp 1"));
    let theirs = edited(&|app| {
        lift(app, "Lamp 3");
        app.world_mut().spawn((Name::new("Bin"), Transform::from_xyz(30.0, 0.0, 0.0), Visibility::default()));
    });
    let paths = ["base", "ours", "theirs"].map(|name| folder.0.join(name));
    for (path, text) in paths.iter().zip([&base, &ours, &theirs]) {
        std::fs::write(path, text).unwrap();
    }
    let merged = std::process::Command::new("git").args(["merge-file", "-p"]).args([&paths[1], &paths[0], &paths[2]]).output().unwrap();
    assert_eq!(merged.status.code(), Some(0), "conflicts: {}", String::from_utf8_lossy(&merged.stdout));
    std::fs::write(&tile, &merged.stdout).unwrap();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    for name in ["Lamp 1", "Lamp 3"] {
        assert_eq!(app.world().get::<Transform>(object(&app, name).1.unwrap()).unwrap().translation.z, 9.0);
    }
    assert!(is_there(&app, "Bin"));
}

#[test]
fn a_tile_that_cannot_be_read_does_not_open_a_level_without_it() {
    let folder = town();
    let tile = folder.0.join("city.tiles").join("x512_y0.oxtile");
    let text = std::fs::read_to_string(&tile).unwrap();
    std::fs::write(&tile, format!("{}<<<<<<< HEAD\n", &text[..text.len() / 2])).unwrap();
    let mut app = editor();
    app.world_mut().spawn((Name::new("Here Before"), Transform::default()));
    let err = scene::load(app.world_mut(), &folder.level()).unwrap_err();
    assert!(err.contains("x512_y0.oxtile") && err.contains("line"), "{err}");
    assert!(app.world_mut().query::<&Name>().iter(app.world()).any(|name| name.as_str() == "Here Before"), "what was open stays");
}

#[test]
fn a_level_becomes_a_large_world_and_goes_back() {
    let folder = Folder::new();
    let mut app = editor();
    let world = app.world_mut();
    for i in 0..40 {
        world.spawn((Name::new(format!("Lamp {i}")), Transform::from_xyz(i as f32 * 50.0, 0.0, 0.0), Visibility::default()));
    }
    scene::save(world, &folder.level()).unwrap();
    let one = folder.files();
    assert_eq!(one.len(), 1);
    let settings = world.spawn((Name::new("Large World"), Transform::default(), LargeWorld::default())).id();
    app.update();
    settle(&mut app);
    assert!(is_there(&app, "Lamp 1") && !is_there(&app, "Lamp 30"));
    scene::save(app.world_mut(), &folder.level()).unwrap();
    assert_eq!(folder.files().len(), 1 + 8);

    app.world_mut().despawn(settings);
    for _ in 0..200 {
        app.update();
        breathe(Duration::from_millis(1));
        if !app.world().contains_resource::<Mosaic>() {
            break;
        }
    }
    assert!(!app.world().contains_resource::<Mosaic>());
    scene::save(app.world_mut(), &folder.level()).unwrap();
    let back = folder.files();
    assert_eq!(back.keys().collect::<Vec<_>>(), one.keys().collect::<Vec<_>>());
    assert_eq!(back, one, "the same file as before");
}

#[test]
fn stop_puts_back_a_large_world() {
    let folder = town();
    let files = folder.files();
    let mut app = editor();
    open(&mut app, &folder.level());
    app.init_resource::<oxide_remote::CurrentLevel>();
    settle(&mut app);
    // Not saved, and still there after a Play.
    let moved = object(&app, "Lamp 1").1.unwrap();
    app.world_mut().get_mut::<Transform>(moved).unwrap().translation.z = 4.0;
    crate::play::start(app.world_mut()).unwrap();
    let world = app.world_mut();
    let (pushed, broken) = (object_in(world, "Lamp 2"), object_in(world, "Lamp 4"));
    world.get_mut::<Transform>(moved).unwrap().translation.z = 100.0;
    world.get_mut::<Transform>(pushed).unwrap().translation.y = 30.0;
    world.despawn(broken);
    // Somebody plays, goes far and comes back.
    look_from_player(world, 0.0);
    settle(&mut app);
    look_from_player(app.world_mut(), 3000.0);
    settle(&mut app);
    assert!(app.world().get::<Away>(moved).is_some());
    look_from_player(app.world_mut(), 0.0);
    settle(&mut app);
    assert!(!is_there(&app, "Lamp 4"), "who was destroyed does not come back with its cell");
    for x in [3000.0, 0.0, 600.0] {
        look_from_player(app.world_mut(), x);
        settle(&mut app);
        assert!(!is_there(&app, "Lamp 4"), "nor when the one that names it is back");
    }

    crate::play::stop(app.world_mut()).unwrap();
    settle(&mut app);
    assert_eq!(app.world().get::<Transform>(moved).unwrap().translation.z, 4.0);
    assert_eq!(app.world().get::<Transform>(pushed).unwrap().translation.y, 3.0);
    assert!(is_there(&app, "Lamp 4"));
    assert_eq!(lamps(&app), (0..=lamps(&app).len() - 1).collect::<Vec<_>>(), "around the camera of the editor");
    app.world_mut().get_mut::<Transform>(moved).unwrap().translation.z = 0.0;
    scene::save(app.world_mut(), &folder.level()).unwrap();
    assert_eq!(folder.files(), files, "nothing of the play is in the level");
}

/// Who lays a file out in their own way finds it so, but for what somebody changes.
#[test]
fn a_save_does_not_lay_out_again_what_is_the_same() {
    let folder = town();
    let tile = folder.0.join("city.tiles/x0_y0.oxtile");
    let mut lines: Vec<String> = Vec::new();
    for line in std::fs::read_to_string(&tile).unwrap().lines() {
        // Each component on a line.
        let goes_on = line.starts_with("          ") || line.starts_with("        )") || line.starts_with("        ]");
        match lines.last_mut().filter(|_| goes_on) {
            Some(last) => last.push_str(line.trim()),
            None => lines.push(line.to_owned()),
        }
    }
    let mine = lines.join("\n");
    std::fs::write(&tile, &mine).unwrap();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let lamps: Vec<Entity> = (0..5).map(|i| object(&app, &format!("Lamp {i}")).1.unwrap()).collect();
    for lamp in &lamps {
        app.world_mut().get_mut::<Transform>(*lamp).unwrap().set_changed();
    }
    app.update();
    scene::save(app.world_mut(), &folder.level()).unwrap();
    assert!(std::fs::read_to_string(&tile).unwrap() == mine, "nothing changed");
    app.world_mut().get_mut::<Transform>(lamps[2]).unwrap().translation.z = 4.0;
    app.update();
    scene::save(app.world_mut(), &folder.level()).unwrap();
    let now = std::fs::read_to_string(&tile).unwrap();
    let lost = lines.iter().filter(|line| !now.contains(line.as_str())).count();
    assert!((1..=4).contains(&lost), "{lost} lines are another way, and one lamp moved");
}

#[test]
fn who_is_deleted_does_not_come_back_with_who_names_them() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let lamp = object(&app, "Lamp 4").1.unwrap();
    app.world_mut().despawn(lamp);
    for x in [3000.0, 0.0, 3000.0, 0.0] {
        look_from(&mut app, x);
        settle(&mut app);
        assert!(app.world_mut().query::<&Name>().iter(app.world()).all(|name| name.as_str() != "Lamp 4"));
        assert_eq!(is_there(&app, "Lamp 3"), x == 0.0);
    }
    scene::save(app.world_mut(), &folder.level()).unwrap();
    let files = folder.files();
    assert!(files.values().any(|text| text.contains("\"Lamp 3\"")) && !files.values().any(|text| text.contains("\"Lamp 4\"")));
}

/// What arrived while playing and was destroyed is of the level too, and so is everything when
/// the game went to another level.
#[test]
fn a_play_takes_nothing_away_from_the_level() {
    let folder = town();
    let files = folder.files();
    let mut app = editor();
    open(&mut app, &folder.level());
    app.init_resource::<oxide_remote::CurrentLevel>();
    settle(&mut app);
    crate::play::start(app.world_mut()).unwrap();
    look_from_player(app.world_mut(), 3000.0);
    settle(&mut app);
    let far = object_in(app.world_mut(), "Lamp 60");
    app.world_mut().despawn(far);
    crate::play::stop(app.world_mut()).unwrap();
    settle(&mut app);
    scene::save(app.world_mut(), &folder.level()).unwrap();
    assert_same(&folder.files(), &files, "a lamp that was broken while playing is still there");
    look_from(&mut app, 3000.0);
    settle(&mut app);
    assert!(is_there(&app, "Lamp 60"));

    // An edit that is not saved, and a game that opens another level.
    let lamp = object(&app, "Lamp 60").1.unwrap();
    app.world_mut().get_mut::<Transform>(lamp).unwrap().translation.z = 9.0;
    crate::play::start(app.world_mut()).unwrap();
    scene::replace_scene(app.world_mut(), "(resources: {}, entities: {})", "levels/cave.scn.ron").unwrap();
    for _ in 0..5 {
        app.update();
    }
    assert!(!app.world().contains_resource::<Mosaic>());
    let back = crate::play::stop(app.world_mut()).unwrap();
    settle(&mut app);
    let (_, now) = object(&app, "Lamp 60");
    assert_eq!(app.world().get::<Transform>(now.unwrap()).unwrap().translation.z, 9.0);
    assert!(back.entities.contains(&(lamp.to_bits(), now.unwrap().to_bits())), "the editor knows who it is now");
    app.world_mut().get_mut::<Transform>(now.unwrap()).unwrap().translation.z = 0.0;
    scene::save(app.world_mut(), &folder.level()).unwrap();
    assert_same(&folder.files(), &files, "it is the level it was");
}

fn object_in(world: &mut World, name: &str) -> Entity {
    world.query::<(Entity, &Name, &LevelObject)>().iter(world).find(|(_, n, _)| n.as_str() == name).unwrap().0
}

/// While playing the world is loaded around who plays, and not around the camera of the editor.
fn look_from_player(world: &mut World, x: f32) {
    let source = world.query_filtered::<Entity, With<Viewer>>().iter(world).next();
    let source = source.unwrap_or_else(|| world.spawn((Viewer, StreamingSource::default())).id());
    world.entity_mut(source).insert(Transform::from_xyz(x, 0.0, 1.0));
}

/// The game stops with changes that are not saved, near and far, and starts again.
#[test]
fn a_copy_puts_back_what_was_not_saved() {
    let folder = town();
    let files = folder.files();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let (moved, gone) = (object(&app, "Lamp 1").1.unwrap(), object(&app, "Lamp 2").1.unwrap());
    app.world_mut().get_mut::<Transform>(moved).unwrap().translation.z = 6.0;
    app.world_mut().despawn(gone);
    look_from(&mut app, 3000.0);
    settle(&mut app);
    let far = object(&app, "Lamp 60").1.unwrap();
    app.world_mut().get_mut::<Transform>(far).unwrap().translation.x = 4500.0;
    let copy = level::copy(app.world_mut()).unwrap();
    assert!(copy.len() < files.values().map(String::len).sum::<usize>() / 2, "only what changed");

    let mut again = editor();
    let copy = level::LevelCopy::from_text(&copy).unwrap();
    let map = level::recover(again.world_mut(), &copy).unwrap();
    settle(&mut again);
    assert_eq!(map[&moved], object(&again, "Lamp 1").1.unwrap());
    assert_eq!(again.world().get::<Transform>(map[&moved]).unwrap().translation.z, 6.0);
    assert!(again.world().get::<Away>(map[&far]).is_some());
    assert!(again.world().resource::<Mosaic>().index().objects().all(|object| object.name.as_deref() != Some("Lamp 2")));
    assert_eq!(folder.files(), files, "on disk nothing has changed");
    scene::save(app.world_mut(), &folder.level()).unwrap();
    let saved = folder.files();
    assert_ne!(saved, files);
    scene::save(again.world_mut(), &folder.level()).unwrap();
    assert_eq!(folder.files(), saved);
}

/// Play with several players: the others open the world that the editor has, with what was not
/// saved, and nothing twice.
#[cfg(feature = "net")]
#[test]
fn the_others_of_a_play_have_the_same_world() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let (moved, gone) = (object(&app, "Lamp 1"), object(&app, "Lamp 2").1.unwrap());
    app.world_mut().get_mut::<Transform>(moved.1.unwrap()).unwrap().translation.z = 6.0;
    app.world_mut().despawn(gone);
    let made = app.world_mut().spawn((Name::new("New Lamp"), Transform::from_xyz(20.0, 3.0, 0.0), Visibility::default())).id();
    let written = folder.0.join("play.txt");
    crate::net::write_played(app.world_mut(), &written).unwrap();
    let whole: usize = folder.files().iter().filter(|(name, _)| *name != "play.txt").map(|(_, text)| text.len()).sum();
    assert!(std::fs::metadata(&written).unwrap().len() < whole as u64 / 2, "only what changed");

    let mut other = self::app();
    crate::net::open_played(other.world_mut(), &written, "city").unwrap();
    look_from(&mut other, 0.0);
    settle(&mut other);
    assert_eq!(other.world().resource::<Mosaic>().index().len(), app.world().resource::<Mosaic>().index().len());
    let (number, entity) = object(&other, "Lamp 1");
    assert_eq!(number, moved.0, "the same object");
    assert_eq!(other.world().get::<Transform>(entity.unwrap()).unwrap().translation.z, 6.0);
    assert_eq!(object(&other, "New Lamp").0, app.world().get::<LevelObject>(made).unwrap().0);
    let twice = |app: &mut App, name: &str| app.world_mut().query::<&Name>().iter(app.world()).filter(|other| other.as_str() == name).count();
    assert_eq!((twice(&mut other, "Lamp 1"), twice(&mut other, "Lamp 2"), twice(&mut other, "New Lamp")), (1, 0, 1));
}

/// What is always there names an object that is far.
#[test]
fn what_is_always_there_can_name_what_is_far() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let far = object(&app, "Lamp 80").1.unwrap();
    let sun = object(&app, "Sun").1.unwrap();
    app.world_mut().entity_mut(sun).insert(Points { to: Some(far) });
    scene::save(app.world_mut(), &folder.level()).unwrap();
    for mut app in [editor(), self::app()] {
        open(&mut app, &folder.level());
        let named = app.world().get::<Points>(object(&app, "Sun").1.unwrap()).unwrap().to.unwrap();
        assert!(app.world().get::<Away>(named).is_some());
        look_from(&mut app, 4000.0);
        settle(&mut app);
        assert_eq!(app.world().get::<Name>(named).unwrap().as_str(), "Lamp 80");
    }
}

#[test]
fn an_edit_brings_the_object_it_is_about() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let far = object(&app, "Cup").1.unwrap();
    assert!(app.world().get::<Away>(far).is_some());
    assert!(stream::bring(app.world_mut(), &[far]).unwrap() >= 2);
    assert_eq!(app.world().get::<Name>(far).unwrap().as_str(), "Cup");
    app.world_mut().get_mut::<Transform>(far).unwrap().translation.z = 2.0;
    // It leaves by itself when nobody has asked for it for a while.
    for _ in 0..400 {
        app.update();
        breathe(Duration::from_millis(1));
    }
    assert!(app.world().get::<Away>(far).is_some());
    scene::save(app.world_mut(), &folder.level()).unwrap();
    assert!(folder.files().values().any(|text| text.contains("\"Cup\"") && text.contains("2.0")));
}

/// An edit of objects in every corner of the world loads them, and not the world.
#[test]
fn an_edit_of_many_does_not_bring_the_world() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let lamps: Vec<Entity> = (0..LAMPS).map(|i| object(&app, &format!("Lamp {i}")).1.unwrap()).collect();
    let table = object(&app, "Table").1.unwrap();
    let is_there = |app: &App, entity: Entity| app.world().get::<Away>(entity).is_none();
    stream::bring(app.world_mut(), &lamps).unwrap();
    assert!(lamps.iter().all(|lamp| is_there(&app, *lamp)));
    assert!(!is_there(&app, table), "it stands beside one of them");
    for lamp in &lamps {
        app.world_mut().get_mut::<Transform>(*lamp).unwrap().translation.z = 7.0;
    }
    // They leave as soon as the edit is over, changed as they are.
    settle(&mut app);
    assert!(lamps.iter().filter(|lamp| is_there(&app, **lamp)).count() < 20);
    stream::bring(app.world_mut(), &lamps).unwrap();
    assert!(lamps.iter().all(|lamp| app.world().get::<Transform>(*lamp).unwrap().translation.z == 7.0));

    // Deleted, and undone.
    let group = crate::editing::serialize(app.world_mut(), &lamps).unwrap();
    for lamp in &lamps {
        app.world_mut().despawn(*lamp);
    }
    settle(&mut app);
    let written = |app: &mut App| {
        scene::save(app.world_mut(), &folder.level()).unwrap();
        folder.files().values().map(|text| text.matches("\"Lamp ").count()).sum::<usize>()
    };
    assert_eq!(written(&mut app), 0);
    assert_eq!(app.world().resource::<Mosaic>().index().objects().count(), 4, "the settings, the sun, the table and the cup");
    let back = oxide_protocol::editing::SpawnEntities { data: group.data, roots: group.roots, parts: Vec::new(), offset: None };
    assert_eq!(crate::editing::spawn(app.world_mut(), &back).unwrap().roots.len(), LAMPS);
    settle(&mut app);
    assert_eq!(written(&mut app), LAMPS);
    assert_eq!(app.world().resource::<Mosaic>().index().objects().count(), LAMPS + 4);
}

/// A body on a floor: it falls when what is around it is there, and stays where it is when what
/// is under it is about to go.
#[cfg(feature = "physics")]
#[test]
fn a_body_moves_when_what_is_around_it_is_there() {
    use oxide_physics::{Collider, Held, RigidBody};

    let folder = Folder::new();
    let whole = || {
        let mut app = app();
        app.register_type::<Collider>().register_type::<RigidBody>();
        app
    };
    let mut maker = whole();
    let world = maker.world_mut();
    world.spawn((Name::new("World"), Transform::default(), LargeWorld::default()));
    for i in 0..60 {
        world.spawn((Name::new(format!("Slab {i}")), Transform::from_xyz(i as f32 * 20.0, 0.0, -0.5), Collider::Cuboid { size: Vec3::new(20.0, 20.0, 1.0) }, RigidBody::Static));
        world.spawn((Name::new(format!("Crate {i}")), Transform::from_xyz(i as f32 * 20.0, 0.0, 1.0), Collider::Cuboid { size: Vec3::ONE }, RigidBody::Dynamic));
    }
    let (text, _) = scene::serialize(world).unwrap();
    std::fs::write(folder.level(), text).unwrap();

    let mut app = whole();
    open(&mut app, &folder.level());
    look_from(&mut app, 0.0);
    settle(&mut app);
    /// The crates that are there, and whether each can move.
    fn crates(app: &mut App) -> Vec<(usize, bool)> {
        let world = app.world_mut();
        let mut all: Vec<(usize, bool)> = world
            .query_filtered::<(&Name, Has<Held>), With<RigidBody>>()
            .iter(world)
            .filter_map(|(name, held)| Some((name.as_str().strip_prefix("Crate ")?.parse().ok()?, !held)))
            .collect();
        all.sort();
        all
    }
    for _ in 0..4 {
        app.update();
    }
    let near = crates(&mut app);
    let last = near.iter().map(|(i, _)| *i).max().unwrap();
    assert!(last > 12 && last < 20, "{near:?}");
    assert!(near.iter().filter(|(i, _)| i * 20 < 180).all(|(_, moves)| *moves), "{near:?}");
    // The cells of the last ones have a neighbour that is not there.
    assert!(near.iter().any(|(_, moves)| !moves) && !near.last().unwrap().1, "{near:?}");
    assert!(!near.iter().any(|(i, _)| app.world().get::<Held>(object(&app, &format!("Slab {i}")).1.unwrap()).is_some()), "only what falls");

    look_from(&mut app, 200.0);
    settle(&mut app);
    for _ in 0..4 {
        app.update();
    }
    let further = crates(&mut app);
    assert!(further.iter().filter(|(i, _)| i.abs_diff(10) < 9).all(|(_, moves)| *moves), "what was held moves when more has arrived: {further:?}");
    // One that a player makes and leaves behind does not fall through what goes away.
    let made = app.world_mut().spawn((Transform::from_xyz(0.0, 0.0, 1.0), Collider::Cuboid { size: Vec3::ONE }, RigidBody::Dynamic)).id();
    app.update();
    look_from(&mut app, 1100.0);
    settle(&mut app);
    for _ in 0..4 {
        app.update();
    }
    assert!(!is_there(&app, "Slab 0") && app.world().get::<Held>(made).is_some());
}

/// A road of 2 km on slabs of 40 m, with a wall across it at 1200 m that leaves a gap at its
/// left, and none of it loaded beyond the first hundreds of metres.
#[cfg(feature = "gameplay")]
#[test]
fn a_way_goes_through_where_nothing_is_loaded() {
    use oxide_gameplay::nav::{CurrentNavMesh, NavAgent, NavMeshStatus, NavPath, NavPathStatus};
    use oxide_physics::{Collider, RigidBody};

    let folder = Folder::new();
    let whole = || {
        let mut app = app();
        app.register_type::<Collider>().register_type::<RigidBody>().init_resource::<crate::collision::ModelCollisions>();
        oxide_gameplay::nav::plugin(&mut app);
        app
    };
    let mut maker = whole();
    let world = maker.world_mut();
    world.spawn((Name::new("World"), Transform::default(), LargeWorld::default()));
    for i in 0..50 {
        let slab = Collider::Cuboid { size: Vec3::new(40.0, 20.0, 1.0) };
        world.spawn((Name::new(format!("Slab {i}")), Transform::from_xyz(i as f32 * 40.0, 0.0, -0.5), slab, RigidBody::Static));
    }
    world.spawn((Name::new("Wall"), Transform::from_xyz(1200.0, 3.0, 1.5), Collider::Cuboid { size: Vec3::new(1.0, 17.0, 3.0) }, RigidBody::Static));
    // It moves: it is not part of the ground.
    world.spawn((Name::new("Lorry"), Transform::from_xyz(800.0, 0.0, 1.5), Collider::Cuboid { size: Vec3::new(1.0, 40.0, 3.0) }, RigidBody::Kinematic));
    let (text, _) = scene::serialize(world).unwrap();
    std::fs::write(folder.level(), text).unwrap();

    let mut app = whole();
    open(&mut app, &folder.level());
    look_from(&mut app, 0.0);
    settle(&mut app);
    assert!(is_there(&app, "Slab 1") && !is_there(&app, "Slab 20") && !is_there(&app, "Wall"));
    // Until it was told of everything that stands still.
    let begun = Instant::now();
    loop {
        let status = app.world().resource::<NavMeshStatus>();
        if status.shapes == 51 && !status.building {
            break;
        }
        assert!(begun.elapsed() < Duration::from_secs(30), "{status:?}");
        app.update();
        breathe(Duration::from_millis(1));
    }
    /// The way of somebody who stands at `from`, all of it, when it is made of steps at least
    /// until `sure`: the ground around them takes a moment.
    fn way(app: &mut App, from: f32, to: f32, sure: f32) -> NavPath {
        let goal = Vec3::new(to, 0.0, 0.0);
        let agent = app.world_mut().spawn((Transform::from_xyz(from, 0.0, 0.0), NavAgent { destination: Some(goal), speed: 0.0, ..default() })).id();
        let begun = Instant::now();
        loop {
            app.update();
            breathe(Duration::from_millis(1));
            let is_it = |path: &&NavPath| {
                path.status == NavPathStatus::Following && path.points.last().is_some_and(|last| last.x > to - 1.0) && path.points[..path.sure].iter().any(|point| point.x >= sure)
            };
            let path = app.world().get::<NavPath>(agent).filter(is_it);
            if let Some(path) = path {
                return path.clone();
            }
            assert!(begun.elapsed() < Duration::from_secs(30), "{:?}", app.world().get::<NavPath>(agent));
        }
    }
    let far = way(&mut app, 0.0, 1900.0, 0.0);
    assert!(far.sure < far.points.len(), "the end of it is only known roughly");
    // Somebody who is nearer to the wall sees where it can be passed.
    let near = way(&mut app, 1130.0, 1270.0, 1201.0);
    assert!(!is_there(&app, "Wall"), "nobody loaded it to know");
    let across = near.points.windows(2).find(|pair| pair[0].x <= 1200.0 && pair[1].x >= 1200.0).expect("it goes across the wall");
    let at = across[0].lerp(across[1], (1200.0 - across[0].x) / (across[1].x - across[0].x));
    assert!(at.y < -5.5 && at.y > -10.0, "through the gap: {at}");

    // The objects come and go: the ground is the same.
    let settled = |app: &mut App| {
        for _ in 0..40 {
            app.update();
            breathe(Duration::from_millis(1));
        }
        app.world().resource::<CurrentNavMesh>().0.generation
    };
    let before = settled(&mut app);
    look_from(&mut app, 1200.0);
    settle(&mut app);
    assert!(is_there(&app, "Wall") && !is_there(&app, "Slab 1"));
    assert_eq!(settled(&mut app), before, "nothing was made again");
}

/// The editor, that draws.
#[cfg(feature = "render")]
fn that_draws() -> App {
    let mut app = editor();
    app.init_resource::<Assets<Mesh>>().init_resource::<Assets<StandardMaterial>>().init_resource::<Assets<oxide_render::facet::FacetAsset>>();
    app.register_type::<crate::primitives::BaseColor>();
    crate::primitives::plugin(&mut app);
    app
}

/// Boxes along a road, one every 50 metres.
#[cfg(feature = "render")]
fn road(folder: &Folder) {
    use crate::primitives::{BaseColor, Shape};
    let mut maker = that_draws();
    let world = maker.world_mut();
    world.spawn((Name::new("World"), Transform::default(), LargeWorld::default()));
    for i in 0..60 {
        let size = if i % 2 == 0 { Vec3::ONE } else { Vec3::splat(4.0) };
        world.spawn((Name::new(format!("Box {i}")), Transform::from_xyz(i as f32 * 50.0 + 5.0, 0.0, 0.0), Visibility::default(), Shape::Cuboid { size }, BaseColor(Color::WHITE)));
    }
    world.spawn((Name::new("Nobody"), Transform::from_xyz(900.0, 0.0, 0.0), Visibility::Hidden, Shape::Cuboid { size: Vec3::ONE }, BaseColor(Color::WHITE)));
    let (text, _) = scene::serialize(world).unwrap();
    std::fs::write(folder.level(), text).unwrap();
}

/// Where the copies are that are drawn.
#[cfg(feature = "render")]
fn seen(app: &mut App) -> Vec<i32> {
    use oxide_render::facet::{FacetInstances, FarCopies};
    let world = app.world_mut();
    let mut seen = Vec::new();
    for (list, far) in world.query::<(&FacetInstances, &FarCopies)>().iter(world) {
        let is_hidden = |copy: usize| far.hidden.iter().any(|range| range.contains(&(copy as u32)));
        seen.extend(list.instances.iter().enumerate().filter(|(copy, _)| !is_hidden(*copy)).map(|(_, copy)| copy.world_from_local.translation.x as i32));
    }
    seen.sort();
    seen
}

/// The boxes that are not there, where the level puts them.
#[cfg(feature = "render")]
fn far_from(app: &App) -> Vec<i32> {
    (0..60).filter(|i| !is_there(app, &format!("Box {i}"))).map(|i| i * 50 + 5).collect()
}

#[cfg(feature = "render")]
fn wait_to_see(app: &mut App) {
    let begun = Instant::now();
    while seen(app) != far_from(app) {
        app.update();
        breathe(Duration::from_millis(1));
        assert!(begun.elapsed() < Duration::from_secs(30), "{:?} for {:?}", seen(app), far_from(app));
    }
}

/// Those that are not loaded are drawn all the same, those that are only by themselves, and what
/// the editor changes is seen from afar too.
#[cfg(feature = "render")]
#[test]
fn what_is_not_loaded_is_seen_from_afar() {
    use oxide_render::facet::FarCopies;

    let folder = Folder::new();
    road(&folder);
    let mut app = that_draws();
    open(&mut app, &folder.level());
    settle(&mut app);
    wait_to_see(&mut app);
    assert!((40..58).contains(&seen(&mut app).len()), "a few are near: {:?}", seen(&mut app));
    let lists = app.world_mut().query::<&FarCopies>().iter(app.world()).len();
    assert!(lists <= 7 * 2, "two shapes in seven squares: {lists}");

    // A click selects what is far too: Box 41, of 4 metres, from above.
    let (_, far_box) = object(&app, "Box 41");
    let ray = Ray3d::new(Vec3::new(2056.0, 1.0, 50.0), -Dir3::Z);
    assert_eq!(super::far::cast(app.world(), ray), Some((far_box.unwrap(), 48.0)));
    assert_eq!(super::far::cast(app.world(), Ray3d::new(Vec3::new(2060.0, 1.0, 50.0), -Dir3::Z)), None);

    // Nobody waits for them to come and go.
    look_from(&mut app, 1500.0);
    settle(&mut app);
    for _ in 0..3 {
        app.update();
    }
    assert!(is_there(&app, "Box 30"));
    assert_eq!(seen(&mut app), far_from(&app));

    // Moved while it was there.
    let moved = object(&app, "Box 30").1.unwrap();
    app.world_mut().get_mut::<Transform>(moved).unwrap().translation.x = 1512.0;
    look_from(&mut app, 0.0);
    settle(&mut app);
    for _ in 0..3 {
        app.update();
    }
    let now = seen(&mut app);
    assert!(now.contains(&1512) && !now.contains(&1505), "{now:?}");
    assert_eq!(now.len(), far_from(&app).len());
}

/// What an edit has loaded without its cell, and what play has only turned, is seen once and as
/// it is.
#[cfg(feature = "render")]
#[test]
fn what_is_there_alone_is_not_seen_twice() {
    let folder = Folder::new();
    road(&folder);
    let mut app = that_draws();
    open(&mut app, &folder.level());
    settle(&mut app);
    wait_to_see(&mut app);
    let alone = object(&app, "Box 40").1.unwrap();
    let leaves = |app: &mut App| {
        let begun = Instant::now();
        while app.world().get::<Away>(alone).is_none() {
            app.update();
            breathe(Duration::from_millis(1));
            assert!(begun.elapsed() < Duration::from_secs(30), "it stays for ever");
        }
        for _ in 0..3 {
            app.update();
        }
    };
    // As a command does with objects in every corner of the world.
    let bring = |app: &mut App| {
        let world = app.world_mut();
        let (number, mut mosaic) = (world.get::<LevelObject>(alone).unwrap().0, world.remove_resource::<Mosaic>().unwrap());
        assert_eq!(stream::bring_alone(world, &mut mosaic, vec![number]).unwrap(), 1);
        world.insert_resource(mosaic);
    };
    assert!(seen(&mut app).contains(&2005));
    // Nobody keeps it there: one looks before it goes away again.
    let begun = Instant::now();
    loop {
        bring(&mut app);
        app.update();
        if app.world().get::<Away>(alone).is_none() {
            break;
        }
        assert!(begun.elapsed() < Duration::from_secs(30), "it never stays");
    }
    assert!(!seen(&mut app).contains(&2005) && seen(&mut app).contains(&2055), "it is there, and what is beside it is not");
    leaves(&mut app);
    assert!(seen(&mut app).contains(&2005));
    bring(&mut app);
    app.world_mut().get_mut::<Transform>(alone).unwrap().translation.x = 2030.0;
    leaves(&mut app);
    let now = seen(&mut app);
    assert!(now.contains(&2030) && !now.contains(&2005), "where it is now: {now:?}");
    bring(&mut app);
    app.world_mut().get_mut::<Transform>(alone).unwrap().translation.x = 2005.0;
    leaves(&mut app);

    // A door that play opens turns around where it stands: its copy does not show it.
    app.init_resource::<oxide_remote::CurrentLevel>();
    crate::play::start(app.world_mut()).unwrap();
    look_from_player(app.world_mut(), 0.0);
    settle(&mut app);
    let is_as_placed = |app: &App, name: &str| far::is_as_placed(app.world(), app.world().resource::<Mosaic>(), object(app, name).0);
    let door = object_in(app.world_mut(), "Box 2");
    assert!(is_as_placed(&app, "Box 2"));
    app.world_mut().get_mut::<Transform>(door).unwrap().rotate_z(1.0);
    app.update();
    assert!(!is_as_placed(&app, "Box 2") && is_as_placed(&app, "Box 1") && is_as_placed(&app, "Box 3"));
    // Nothing is remembered here, there are no saves: once it has gone it is closed again.
    look_from_player(app.world_mut(), 2500.0);
    settle(&mut app);
    assert!(app.world().get::<Away>(door).is_some());
    wait_to_see(&mut app);
    crate::play::stop(app.world_mut()).unwrap();
    settle(&mut app);
    wait_to_see(&mut app);
}

/// The names are those that the files of a level have.
#[test]
fn some_things_belong_to_the_whole_level() {
    let whole = [
        "oxide_runtime::mosaic::LargeWorld",
        "oxide_runtime::mosaic::AlwaysLoaded",
        "bevy_camera::components::Camera3d",
        "bevy_light::directional_light::DirectionalLight",
        #[cfg(feature = "render")]
        "oxide_render::sky::Sky",
        #[cfg(feature = "render")]
        "oxide_render::settings::RenderSettings",
        #[cfg(feature = "terrain")]
        "oxide_terrain::Terrain",
        #[cfg(feature = "terrain")]
        "oxide_terrain::LandscapeSpline",
        #[cfg(feature = "gameplay")]
        "oxide_gameplay::camera_rail::CameraRail",
        #[cfg(feature = "gameplay")]
        "oxide_gameplay::flow::PlayerStart",
    ];
    for path in whole {
        assert!(super::belongs_to_the_level(path), "{path}");
    }
    assert!(!super::belongs_to_the_level("bevy_light::point_light::PointLight"));
}

/// What a level is called without a project: the path of its file.
fn called(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn on_disk(app: &mut App) -> Vec<String> {
    let value = scene::on_disk_method(In(None), app.world_mut()).unwrap();
    serde_json::from_value::<oxide_protocol::LevelOnDisk>(value).unwrap().changed
}

/// What is there while playing is of the match, and may even be another level.
#[test]
fn a_level_is_not_saved_while_it_is_played() {
    let folder = town();
    let files = folder.files();
    let mut app = editor();
    open(&mut app, &folder.level());
    app.init_resource::<oxide_remote::CurrentLevel>();
    settle(&mut app);
    crate::play::start(app.world_mut()).unwrap();
    let lamp = object(&app, "Lamp 1").1.unwrap();
    app.world_mut().get_mut::<Transform>(lamp).unwrap().translation.z = 50.0;
    let save = |app: &mut App| scene::save_method(In(Some(serde_json::json!({ "path": folder.level() }))), app.world_mut());
    assert!(save(&mut app).unwrap_err().message.contains("stop Play"));
    scene::replace_scene(app.world_mut(), "(resources: {}, entities: {})", "levels/cave.scn.ron").unwrap();
    assert!(save(&mut app).is_err());
    assert_eq!(folder.files(), files);
    crate::play::stop(app.world_mut()).unwrap();
    settle(&mut app);
    save(&mut app).unwrap();
    assert_same(&folder.files(), &files, "it is saved as it was before Play");
}

/// The files of the open level have another name, and the game stops before it is saved again.
#[test]
fn a_level_that_changes_name_keeps_all_of_its_files() {
    let folder = town();
    let files = folder.files();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let moved = folder.0.join("town.scn.ron");
    std::fs::rename(folder.level(), &moved).unwrap();
    std::fs::rename(folder.0.join("city.tiles"), folder.0.join("town.tiles")).unwrap();
    // The game does not know yet: all of the level is in the copy.
    let whole = level::copy(app.world_mut()).unwrap();
    level::follow_moves(app.world_mut(), &[(called(&folder.level()), called(&moved))]);
    assert_eq!(on_disk(&mut app), [""; 0], "they are the same files");
    let copy = level::copy(app.world_mut()).unwrap();
    assert!(copy.len() < whole.len() / 4);

    let mut again = editor();
    for copy in [&whole, &copy] {
        level::recover(again.world_mut(), &level::LevelCopy::from_text(copy).unwrap()).unwrap();
        settle(&mut again);
        assert_eq!(again.world().resource::<Mosaic>().index().len(), LAMPS + 4);
    }
    for app in [&mut app, &mut again] {
        scene::save(app.world_mut(), &moved).unwrap();
        let there = |name: &str| std::fs::read_dir(folder.0.join(name)).map_or(0, |entries| entries.count());
        assert_eq!((there("town.tiles"), there("city.tiles")), (files.len() - 1, 0));
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), files["city.scn.ron"]);
    }
    // Neither here nor there: nothing is opened without what is missing.
    std::fs::remove_dir_all(folder.0.join("town.tiles")).unwrap();
    let copy = level::LevelCopy::from_text(&copy).unwrap();
    assert!(level::recover(again.world_mut(), &copy).unwrap_err().contains("not there any more"));
    std::fs::remove_file(&moved).unwrap();
    assert!(level::recover(again.world_mut(), &copy).is_err());
}

/// The game goes from an ordinary level to a large world, and Play ends there.
#[test]
fn a_large_world_opened_by_a_match_goes_with_it() {
    let folder = town();
    let mut app = editor();
    app.init_resource::<oxide_remote::CurrentLevel>();
    app.world_mut().spawn((Name::new("Door"), Transform::from_xyz(1.0, 0.0, 0.0), Visibility::default()));
    let house = folder.0.join("house.scn.ron");
    scene::save(app.world_mut(), &house).unwrap();
    let text = std::fs::read_to_string(&house).unwrap();
    crate::play::start(app.world_mut()).unwrap();
    scene::replace_scene(app.world_mut(), &std::fs::read_to_string(folder.level()).unwrap(), &called(&folder.level())).unwrap();
    look_from_player(app.world_mut(), 0.0);
    settle(&mut app);
    assert!(is_there(&app, "Lamp 1"));
    crate::play::stop(app.world_mut()).unwrap();
    for _ in 0..5 {
        app.update();
    }
    assert!(!app.world().contains_resource::<Mosaic>());
    assert_eq!(app.world_mut().query::<&LevelObject>().iter(app.world()).count(), 1, "the door");
    scene::save(app.world_mut(), &house).unwrap();
    assert_eq!(std::fs::read_to_string(&house).unwrap(), text);
}

/// The level was deleted, and is saved again; somebody else changes some of its files while it
/// is open here.
#[test]
fn a_save_knows_what_is_on_disk() {
    let folder = town();
    let files = folder.files();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    assert_eq!(on_disk(&mut app), [""; 0]);
    std::fs::remove_dir_all(folder.0.join("city.tiles")).unwrap();
    std::fs::remove_file(folder.level()).unwrap();
    assert_eq!(on_disk(&mut app).len(), files.len());
    scene::save(app.world_mut(), &folder.level()).unwrap();
    assert_same(&folder.files(), &files, "all of it is written");
    assert_eq!(on_disk(&mut app), [""; 0]);

    // Written again as it was: nothing has changed.
    let tile = |name: &str| folder.0.join("city.tiles").join(name);
    let far = files["x2048_y0.oxtile"].clone();
    std::fs::write(tile("x2048_y0.oxtile"), &far).unwrap();
    assert_eq!(on_disk(&mut app), [""; 0]);
    // Somebody else moves a lamp there, and adds one where there was no file.
    let lamp = object(&app, "Lamp 42").0;
    let theirs = far.replace("Lamp 42", "Their Lamp");
    assert_ne!(theirs, far);
    std::fs::write(tile("x2048_y0.oxtile"), &theirs).unwrap();
    let written = oxide_mosaic::text::split(&far).unwrap().objects.into_iter().find(|object| object.number == lamp).unwrap().body.replace("Lamp 42", "Added");
    std::fs::write(tile("x2048_y512.oxtile"), oxide_mosaic::text::join("{}", [(7777, written.as_str())])).unwrap();
    assert_eq!(on_disk(&mut app), ["x2048_y0.oxtile", "x2048_y512.oxtile"]);
    // Here another one is moved, and the level is saved before anybody looks.
    let mine = object(&app, "Lamp 1").1.unwrap();
    app.world_mut().get_mut::<Transform>(mine).unwrap().translation.z = 5.0;
    scene::save(app.world_mut(), &folder.level()).unwrap();
    let saved = folder.files();
    assert_eq!(saved["x2048_y0.oxtile"], theirs, "what was not changed here is theirs");
    assert!(saved.contains_key("x2048_y512.oxtile") && saved["x0_y0.oxtile"].contains("5.0"));

    // With another change, not saved: the level is as they left it, with what was done here.
    app.world_mut().get_mut::<Transform>(mine).unwrap().translation.z = 6.0;
    let copy = level::LevelCopy::from_text(&level::copy(app.world_mut()).unwrap()).unwrap();
    let map = level::recover(app.world_mut(), &copy).unwrap();
    settle(&mut app);
    assert_eq!(app.world().get::<Transform>(map[&mine]).unwrap().translation.z, 6.0);
    assert_eq!(object(&app, "Their Lamp").0, lamp);
    assert_eq!(object(&app, "Added").0, 7777);
    assert_eq!(on_disk(&mut app), [""; 0]);
}

/// Objects put under one that is far, which leaves before anybody has looked at the level.
#[test]
fn what_is_put_under_somebody_goes_away_with_them() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    look_from(&mut app, 3000.0);
    settle(&mut app);
    let (lamp, other) = (object(&app, "Lamp 60").1.unwrap(), object(&app, "Lamp 61").1.unwrap());
    app.world_mut().entity_mut(other).insert((ChildOf(lamp), Transform::from_xyz(0.0, 0.0, 2.0)));
    app.world_mut().spawn((Name::new("Bulb"), Transform::from_xyz(0.0, 0.0, 3.0), Visibility::default(), ChildOf(lamp)));
    let gone = app.world_mut().spawn((Name::new("Moth"), Transform::default(), Visibility::default(), ChildOf(other))).id();
    app.world_mut().despawn(gone);
    look_from(&mut app, 0.0);
    settle(&mut app);
    assert!(!is_there(&app, "Lamp 60"));
    scene::save(app.world_mut(), &folder.level()).unwrap();
    let mut again = editor();
    open(&mut again, &folder.level());
    look_from(&mut again, 3000.0);
    settle(&mut again);
    let lamp = object(&again, "Lamp 60").1.unwrap();
    for name in ["Lamp 61", "Bulb"] {
        assert_eq!(again.world().get::<ChildOf>(object(&again, name).1.unwrap()).map(ChildOf::parent), Some(lamp), "{name}");
    }
    assert!(!folder.files().values().any(|text| text.contains("Moth")));
}

/// It is about to be a level like the others when the game stops; and it is one, loses some
/// objects, and is a large world again.
#[test]
fn a_large_world_can_be_turned_off_and_on() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let settings = object(&app, "World").1.unwrap();
    app.world_mut().despawn(settings);
    app.world_mut().resource_mut::<stream::MosaicSettings>().budget_ms = 0.1;
    app.update();
    assert!(app.world().contains_resource::<Mosaic>());
    let copy = level::LevelCopy::from_text(&level::copy(app.world_mut()).unwrap()).unwrap();
    let mut again = editor();
    level::recover(again.world_mut(), &copy).unwrap();
    for app in [&mut again, &mut app] {
        app.world_mut().resource_mut::<stream::MosaicSettings>().budget_ms = 1000.0;
        let begun = Instant::now();
        while app.world().contains_resource::<Mosaic>() && begun.elapsed() < Duration::from_secs(30) {
            app.update();
            breathe(Duration::from_millis(1));
        }
        assert_eq!(app.world_mut().query_filtered::<&LevelObject, With<Transform>>().iter(app.world()).count(), LAMPS + 3);
    }
    for name in ["Lamp 5", "Lamp 60"] {
        let lamp = object_in(app.world_mut(), name);
        app.world_mut().despawn(lamp);
    }
    app.insert_resource(oxide_remote::CurrentLevel { path: Some(called(&folder.level())), generation: 1 });
    app.world_mut().spawn((Name::new("World"), Transform::default(), LargeWorld::default()));
    app.update();
    settle(&mut app);
    assert_eq!(app.world().resource::<Mosaic>().index().len(), LAMPS - 2 + 4);
    assert_eq!(on_disk(&mut app), [""; 0], "nobody else has changed it");
    scene::save(app.world_mut(), &folder.level()).unwrap();
    let mut again = editor();
    open(&mut again, &folder.level());
    assert_eq!(again.world().resource::<Mosaic>().index().len(), LAMPS - 2 + 4);
}

/// Its cell could not be read, and an edit wrote in it all the same.
#[test]
fn what_is_not_loaded_is_what_its_text_says() {
    let folder = town();
    let files = folder.files();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    let far = object(&app, "Lamp 80").1.unwrap();
    app.world_mut().entity_mut(far).insert(Transform::from_xyz(1.0, 2.0, 3.0));
    scene::save(app.world_mut(), &folder.level()).unwrap();
    assert_same(&folder.files(), &files, "nobody has changed it");
}

/// The cup is taken from its table, which came while playing or was there since before.
#[test]
fn what_play_takes_from_where_it_hung_is_back() {
    let folder = town();
    let files = folder.files();
    for from in [0.0, 1010.0] {
        let mut app = editor();
        open(&mut app, &folder.level());
        app.init_resource::<oxide_remote::CurrentLevel>();
        look_from(&mut app, from);
        settle(&mut app);
        crate::play::start(app.world_mut()).unwrap();
        for x in [1010.0, 3000.0, 1010.0] {
            look_from_player(app.world_mut(), x);
            settle(&mut app);
        }
        let hand = app.world_mut().spawn((Name::new("Hand"), Transform::from_xyz(1012.0, 8.0, 1.0), Visibility::default())).id();
        let cup = object(&app, "Cup").1.unwrap();
        app.world_mut().entity_mut(cup).insert(ChildOf(hand));
        crate::play::stop(app.world_mut()).unwrap();
        look_from(&mut app, 1010.0);
        settle(&mut app);
        let (cup, table) = (object(&app, "Cup").1.unwrap(), object(&app, "Table").1.unwrap());
        assert_eq!(app.world().get::<ChildOf>(cup).map(ChildOf::parent), Some(table));
        scene::save(app.world_mut(), &folder.level()).unwrap();
        assert_same(&folder.files(), &files, "nothing of the play is in the level");
    }
}

/// Play names again who it named: also who is far, and who was destroyed meanwhile.
#[test]
fn stop_does_not_forget_who_is_named() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    app.init_resource::<oxide_remote::CurrentLevel>();
    settle(&mut app);
    let (far, sun) = (object(&app, "Lamp 80").1.unwrap(), object(&app, "Sun").1.unwrap());
    app.world_mut().entity_mut(sun).insert(Points { to: Some(far) });
    scene::save(app.world_mut(), &folder.level()).unwrap();
    let files = folder.files();
    crate::play::start(app.world_mut()).unwrap();
    look_from_player(app.world_mut(), 0.0);
    let broken = object(&app, "Lamp 2").1.unwrap();
    app.world_mut().despawn(broken);
    app.update();
    crate::play::stop(app.world_mut()).unwrap();
    assert_eq!(app.world().get::<Points>(sun).unwrap().to, Some(far));
    let (before, again) = (object(&app, "Lamp 1").1.unwrap(), object(&app, "Lamp 2").1.unwrap());
    assert_eq!(app.world().get::<Points>(before).unwrap().to, Some(again));
    settle(&mut app);
    scene::save(app.world_mut(), &folder.level()).unwrap();
    assert_same(&folder.files(), &files, "the same level");
}

/// An asset changes name while what names it is being read.
#[test]
fn what_is_being_read_follows_a_new_name() {
    let folder = town();
    let mut app = editor();
    open(&mut app, &folder.level());
    settle(&mut app);
    look_from(&mut app, 3000.0);
    let begun = Instant::now();
    while app.world().resource::<Mosaic>().stream.count().1 == 0 {
        app.update();
        assert!(begun.elapsed() < Duration::from_secs(10), "nothing is read");
    }
    level::follow_moves(app.world_mut(), &[("Lamp 60".to_owned(), "Sixtieth".to_owned())]);
    settle(&mut app);
    let (_, lamp) = object(&app, "Sixtieth");
    assert_eq!(app.world().get::<Name>(lamp.unwrap()).unwrap().as_str(), "Sixtieth");
    assert_eq!(on_disk(&mut app), ["x2816_y0.oxtile"], "who gives the name writes the file too");
}

/// A level in one file: whether somebody else has written it.
#[test]
fn a_level_in_one_file_knows_who_wrote_it() {
    let folder = Folder::new();
    let mut app = editor();
    app.world_mut().spawn((Name::new("Door"), Transform::from_xyz(1.0, 0.0, 0.0)));
    assert_eq!(on_disk(&mut app), [""; 0], "it has no file");
    scene::save(app.world_mut(), &folder.level()).unwrap();
    assert_eq!(on_disk(&mut app), [""; 0]);
    let text = std::fs::read_to_string(folder.level()).unwrap();
    std::fs::write(folder.level(), text.replace("Door", "Gate")).unwrap();
    assert_eq!(on_disk(&mut app), [""]);
    std::fs::write(folder.level(), &text).unwrap();
    assert_eq!(on_disk(&mut app), [""; 0], "as it was");
    std::fs::write(folder.level(), text.replace("Door", "Gate")).unwrap();
    open(&mut app, &folder.level());
    assert_eq!(on_disk(&mut app), [""; 0]);
    // Who gives an asset another name writes the level too, and may move it.
    let moved = folder.0.join("house.scn.ron");
    std::fs::rename(folder.level(), &moved).unwrap();
    std::fs::write(&moved, text.replace("Door", "Porch")).unwrap();
    scene::follow_moves(app.world_mut(), &[(called(&folder.level()), called(&moved))]);
    assert_eq!(on_disk(&mut app), [""; 0]);
}
