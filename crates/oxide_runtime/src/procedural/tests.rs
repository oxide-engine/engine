use super::*;
use bevy::time::TimeUpdateStrategy;
use oxide_procedural::{Value, WeightedModel};
use std::path::PathBuf;

/// The Content of a test, in a folder of its own.
struct Folder(PathBuf);

impl Folder {
    fn new(graph: &Graph) -> Self {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("oxide-procedural-{}-{count}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("wood.oxproc"), graph.to_ron()).unwrap();
        Self(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Trees everywhere, seen from anywhere, and bushes around them that are seen up to 60 m.
fn wood() -> Graph {
    let mut graph = Graph::default();
    let model = |model: &str| Value::Models(vec![WeightedModel { model: model.into(), weight: 1.0 }]);
    let (scatter, trees) = (graph.add("scatter", [0.0; 2]), graph.add("models", [0.0; 2]));
    let (around, bushes) = (graph.add("around", [0.0; 2]), graph.add("models", [0.0; 2]));
    graph.link((scatter, "points"), (trees, "points"));
    graph.link((scatter, "points"), (around, "points"));
    graph.link((around, "points"), (bushes, "points"));
    graph.set(trees, "models", model("tree.glb"));
    graph.set(bushes, "models", model("bush.glb"));
    graph.set(bushes, "draw_distance", Value::Number(60.0));
    graph
}

fn app(folder: &Folder) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin { file_path: folder.0.to_string_lossy().into_owned(), ..default() }, TransformPlugin))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(50)))
        .init_resource::<Terrains>();
    plugin(&mut app);
    app.finish();
    app.cleanup();
    app
}

/// Until everything that was asked for is there.
fn settle(app: &mut App) {
    let begun = std::time::Instant::now();
    loop {
        app.update();
        let procedural = app.world().resource::<Procedural>();
        let squares = || procedural.contents.values().flat_map(|content| &content.layers).flat_map(|layer| layer.squares.values());
        let waits = procedural.contents.is_empty() || procedural.contents.values().any(|content| content.waits) || procedural.ground.since.is_some();
        if !waits && squares().all(|square| square.asked.is_none() && square.task.is_none()) {
            return;
        }
        assert!(begun.elapsed() < Duration::from_secs(20), "it never ends");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The trees and the bushes, and where they are.
fn made(app: &App) -> [Vec<Placed>; 2] {
    let procedural = app.world().resource::<Procedural>();
    let content = procedural.contents.values().next().unwrap();
    [0, 1].map(|index| {
        let mut all: Vec<Placed> = content.layers[index].squares.values().flat_map(|square| square.placed.iter().copied()).collect();
        all.sort_by_key(|placed| placed.point.seed);
        all
    })
}

#[test]
fn systems_have_no_access_conflicts() {
    IntoSystem::into_system(notice).initialize(&mut World::new());
    IntoSystem::into_system(outline).initialize(&mut World::new());
    IntoSystem::into_system(how_large).initialize(&mut World::new());
    IntoSystem::into_system(points::draw_points).initialize(&mut World::new());
}

#[test]
fn a_wood_grows_around_who_looks() {
    let folder = Folder::new(&wood());
    let mut app = app(&folder);
    let camera = app.world_mut().spawn((Camera3d::default(), Transform::from_xyz(0.0, 0.0, 2.0))).id();
    let content = ProceduralContent { graph: "wood.oxproc".into(), size: Vec2::splat(1500.0), ..default() };
    let wood = app.world_mut().spawn((Name::new("Wood"), content, Transform::from_xyz(0.0, 0.0, 5.0))).id();
    settle(&mut app);
    let [trees, bushes] = made(&app);
    // 0.51 for each square of the distance between them.
    assert!((16_000..19_500).contains(&trees.len()), "{} trees", trees.len());
    assert!(trees.iter().all(|tree| tree.point.position.z == 5.0), "without a landscape the ground is as high as the object");
    let furthest = bushes.iter().map(|bush| bush.point.position.length()).fold(0.0, f32::max);
    assert!(!bushes.is_empty() && furthest < 120.0, "{} bushes, up to {furthest} m", bushes.len());

    // Who looks goes away: the trees are there already, the bushes come with him.
    let worked = app.world().resource::<Procedural>().worked;
    app.world_mut().get_mut::<Transform>(camera).unwrap().translation.x = 400.0;
    settle(&mut app);
    let [same, others] = made(&app);
    assert_eq!(same, trees);
    assert!(!others.is_empty() && others.iter().all(|bush| bush.point.position.x > 300.0));
    let squares = app.world().resource::<Procedural>().worked - worked;
    assert!(squares < 80, "{squares}: only squares of bushes, and only those near");

    // The object moves a little: only the edges of the wood are made again.
    let worked = app.world().resource::<Procedural>().worked;
    app.world_mut().get_mut::<Transform>(wood).unwrap().translation.x = 3.0;
    settle(&mut app);
    let squares = app.world().resource::<Procedural>().worked - worked;
    assert!((10..=24).contains(&squares), "{squares} of the 36 squares of trees");
    let [moved, _] = made(&app);
    let stay = moved.iter().filter(|tree| trees.binary_search_by_key(&tree.point.seed, |tree| tree.point.seed).is_ok()).count();
    assert!(stay as f32 > trees.len() as f32 * 0.99 && moved != trees);

    // It goes away, and nothing is left of it.
    app.world_mut().entity_mut(wood).despawn();
    app.update();
    assert!(app.world().resource::<Procedural>().contents.is_empty());
}

/// What is dragged along is told by how much, so that the picture has no trail of it.
#[test]
fn what_moves_with_its_object_says_how_far_it_has_come() {
    let place = |model: usize, seed: u64, x: f32| Placed { model, point: oxide_procedural::Point::new(Vec3::new(x, 0.0, 1.0), seed) };
    let seen = [place(0, 7, 10.0), place(0, 8, 20.0), place(1, 7, 30.0)];
    // One stays, one has moved, one is new; the same number in another model is something else.
    let placed = [place(0, 8, 20.0), place(0, 7, 12.5), place(1, 9, 5.0), place(1, 7, 29.0)];
    assert_eq!(shifts(&placed, &seen), [Vec3::ZERO, Vec3::X * 2.5, Vec3::ZERO, Vec3::NEG_X]);
    assert_eq!(shifts(&placed, &[]), [Vec3::ZERO; 4]);
}

#[test]
fn what_a_graph_makes_becomes_objects() {
    let folder = Folder::new(&wood());
    let mut app = app(&folder);
    app.world_mut().spawn((Camera3d::default(), Transform::from_xyz(0.0, 0.0, 2.0)));
    let content = ProceduralContent { graph: "wood.oxproc".into(), size: Vec2::splat(400.0), ..default() };
    let above = crate::folders::EditorFolder { path: "North".into() };
    let wood = app.world_mut().spawn((Name::new("Wood"), content, above, Transform::default())).id();
    settle(&mut app);
    let [trees, bushes] = made(&app);
    let objects = objects::make(app.world_mut(), wood).unwrap();
    let world = app.world();
    let named = |start: &str| objects.iter().filter(|object| world.get::<Name>(**object).unwrap().starts_with(start)).count();
    assert_eq!(named("tree "), trees.len(), "each tree is where it was");
    assert!(named("bush ") > bushes.len() * 4, "and there are the bushes that were too far to be seen, too");
    let places: Vec<Vec3> = objects.iter().map(|object| world.get::<Transform>(*object).unwrap().translation).collect();
    assert!(trees.iter().all(|tree| places.contains(&tree.point.position)));
    assert_eq!(world.get::<crate::folders::EditorFolder>(objects[0]).unwrap().path, "North/Wood");
    assert_eq!(world.get::<AssetInstance>(objects[0]).unwrap().path, "tree.glb");

    // One of eight kilometres would be a level that nobody edits by hand.
    app.world_mut().get_mut::<ProceduralContent>(wood).unwrap().size = Vec2::splat(8000.0);
    app.update();
    assert!(objects::make(app.world_mut(), wood).unwrap_err().contains("20,000"));
}

#[test]
fn the_points_of_a_node_are_shown_where_one_looks() {
    let graph = wood();
    let folder = Folder::new(&graph);
    let mut app = app(&folder);
    let view = Transform::from_xyz(0.0, 0.0, 40.0).looking_to(Vec3::new(1.0, 0.0, -0.4), Vec3::Z);
    app.world_mut().spawn((Camera3d::default(), oxide_remote::editor::EditorCamera::default(), view));
    let content = ProceduralContent { graph: "wood.oxproc".into(), size: Vec2::splat(1500.0), ..default() };
    app.world_mut().spawn((content, Transform::default()));
    settle(&mut app);
    let [trees, _] = made(&app);
    let shown = |app: &mut App, node: Option<u64>| {
        app.world_mut().resource_mut::<Procedural>().show(oxide_protocol::procedural::ShowPoints { graph: "wood.oxproc".into(), node });
        for _ in 0..400 {
            app.update();
            std::thread::sleep(Duration::from_millis(1));
        }
        app.world().resource::<Procedural>().looked.values().next().map(|looked| looked.points.clone()).unwrap_or_default()
    };
    // The middle of the view is on the ground, a hundred metres ahead.
    let points = shown(&mut app, Some(1));
    assert!((300..700).contains(&points.len()), "{} points", points.len());
    assert!(points.iter().all(|point| (point.position.x - 100.0).abs() < 140.0 && point.position.y.abs() < 140.0));
    let stands = |point: &oxide_procedural::Point| trees.binary_search_by_key(&point.seed, |tree| tree.point.seed).is_ok_and(|tree| trees[tree].point == *point);
    assert!(points.iter().all(stands), "where the trees are");
    assert_eq!(shown(&mut app, Some(2)), points, "and the node that places them is about the same");
    assert!(shown(&mut app, Some(3)).len() > points.len(), "the bushes are more");
    assert_eq!(shown(&mut app, None), []);
}

/// The area, or the spline as soon as there is one, and the area again without it.
#[test]
fn an_object_with_a_graph_says_how_large_it_is() {
    let mut app = App::new();
    app.add_systems(Update, how_large);
    let wood = app.world_mut().spawn(ProceduralContent { size: Vec2::new(300.0, 200.0), ..default() }).id();
    let mut size = |change: &dyn Fn(&mut EntityWorldMut)| {
        change(&mut app.world_mut().entity_mut(wood));
        app.update();
        let area = app.world().get::<FramedAs>(wood).unwrap().0;
        (Vec3::from(area.center), Vec3::from(area.half_extents) * 2.0)
    };
    assert_eq!(size(&|_| ()), (Vec3::ZERO, Vec3::new(300.0, 200.0, 0.0)));
    let round = Spline::outline([Vec3::ZERO, Vec3::new(40.0, 0.0, 2.0), Vec3::new(20.0, 30.0, 0.0)]);
    let of_the_spline = (Vec3::new(20.0, 15.0, 1.0), Vec3::new(40.0, 30.0, 2.0));
    let with_it = |wood: &mut EntityWorldMut| {
        wood.insert(round.clone());
    };
    assert_eq!(size(&with_it), of_the_spline);
    assert_eq!(size(&|wood| wood.get_mut::<ProceduralContent>().unwrap().size.x = 100.0), of_the_spline);
    let without_it = |wood: &mut EntityWorldMut| {
        wood.remove::<Spline>();
    };
    assert_eq!(size(&without_it).1, Vec3::new(100.0, 200.0, 0.0));
}

#[test]
fn what_is_wrong_can_be_read() {
    let mut graph = wood();
    graph.remove(NodeId(1));
    let folder = Folder::new(&graph);
    let mut app = app(&folder);
    let content = |graph: &str| ProceduralContent { graph: graph.into(), ..default() };
    app.world_mut().spawn((Camera3d::default(), Transform::default()));
    let [none, missing, broken] = ["", "nowhere.oxproc", "wood.oxproc"].map(|graph| app.world_mut().spawn(content(graph)).id());
    settle(&mut app);
    for _ in 0..200 {
        app.update();
        std::thread::sleep(Duration::from_millis(1));
        if app.world().resource::<Procedural>().contents[&missing].problems.len() == 1 {
            break;
        }
    }
    let contents = &app.world().resource::<Procedural>().contents;
    let said = |entity: Entity| contents[&entity].problems.iter().map(|problem| problem.text.clone()).collect::<Vec<_>>().join("; ");
    assert!(said(none).contains("No graph"), "{}", said(none));
    assert!(said(missing).contains("nowhere.oxproc"), "{}", said(missing));
    assert!(said(broken).contains("not connected"), "{}", said(broken));
}
