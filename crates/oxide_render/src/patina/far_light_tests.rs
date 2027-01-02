//! The light of what is far from the camera (#244): which cards the floors and the terrains
//! have, which ones are captured first, which ones an object of the scene reads, what a ray
//! finds in them, and whether the rays that light them leave the surface. All on the processor:
//! the last parts are `sample_cards`, `wide_distance` and `trace_global_sdf` of `sdf_scene.wesl`
//! and the start of the rays of `lighting.wesl` once more. A card that is captured has a picture, not yet light.

use super::*;
use crate::patina::core::bvh::{TriangleBvh, Vec3 as Point};
use crate::patina::core::made::{self, Made, Nowhere, Want};
use crate::patina::core::mesh_sdf::{self, MeshSdf};
use crate::patina::lists::{ListedMesh, SceneLists, tests::asset};
use crate::patina::scene::Place;

const SCENE: &str = include_str!("shaders/sdf_scene.wesl");
const LIGHTING: &str = include_str!("shaders/lighting.wesl");
const COMPOSE: &str = include_str!("shaders/global_sdf_compose.wesl");

#[derive(Clone, Default)]
struct Shape {
    positions: Vec<Point>,
    indices: Vec<u32>,
}

impl Shape {
    /// A ground of cells of four metres, `side` cells a side.
    fn ground(side: u32, cell: f32, height: impl Fn(f32, f32) -> f32) -> Self {
        let count = side + 1;
        let at = |i: u32| i as f32 * cell;
        let positions = (0..count * count).map(|i| [at(i % count), at(i / count), height(at(i % count), at(i / count))]).collect();
        let quad = |i: u32| [i, i + 1, i + count + 1, i, i + count + 1, i + count];
        let indices = (0..side * side).flat_map(|i| quad(i / side * count + i % side)).collect();
        Self { positions, indices }
    }

    /// Adds a closed box between two corners.
    fn with_box(mut self, low: Vec3, high: Vec3) -> Self {
        let first = self.positions.len() as u32;
        self.positions.extend((0..8).map(|corner: u32| {
            Vec3::select(BVec3::new(corner & 1 == 0, corner & 2 == 0, corner & 4 == 0), low, high).to_array()
        }));
        let sides = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        self.indices.extend(sides.iter().flat_map(|[a, b, c, d]| [*a, *b, *c, *a, *c, *d]).map(|corner| first + corner));
        self
    }

    /// What Patina makes of it, with the coarsest field: only the cards count here.
    fn made(&self) -> Made {
        self.made_at(3)
    }

    /// With a field of voxels of 10 cm, doubled `level` times.
    fn made_at(&self, level: u8) -> Made {
        made::make(self.positions.clone(), &self.indices, Want { unit: 1.0, two_sided: false, foliage: false, level }, &Nowhere).unwrap()
    }
}

fn hills(x: f32, y: f32) -> f32 {
    8.0 * (x * std::f32::consts::TAU / 64.0).sin() * (y * std::f32::consts::TAU / 32.0).cos()
}

/// A scene with one mesh at some places, and the cache that follows it.
struct Level {
    library: MeshSdfLibrary,
    scene: SdfSceneSnapshot,
    cache: SurfaceCache,
    mesh: AssetId<Mesh>,
    camera: Vec3,
}

impl Level {
    fn new(made: Made, places: impl IntoIterator<Item = Mat4>) -> Self {
        let mesh = AssetId::from(bevy::asset::uuid::Uuid::from_u128(1));
        let mut library = MeshSdfLibrary::default();
        library.put_made(mesh, made);
        let places = places.into_iter().enumerate().map(|(index, world_from_local)| {
            let entity = Entity::from_raw_u32(index as u32 + 1).unwrap();
            Place { instance: Some(SdfInstance { entity, mesh, world_from_local }), changed: 1 }
        });
        let scene = SdfSceneSnapshot { places: places.collect(), revision: 1, ..default() };
        // No frame in which what is captured is captured again.
        Self { library, scene, cache: SurfaceCache { frame: 1, ..default() }, mesh, camera: Vec3::ZERO }
    }

    /// Every object is asked what it wants, seen from `camera`, and what is not wanted goes.
    fn look(&mut self, camera: Vec3) {
        self.camera = camera;
        self.cache.follow(&self.scene);
        for instance in self.scene.instances() {
            self.cache.ask(instance, &self.library, camera);
        }
        self.cache.let_go(&HashSet::default());
    }

    /// Takes pictures, at most `most`, and gives of whom: first of who has a changed material.
    fn capture(&mut self, most: usize) -> Vec<Entity> {
        self.cache.order_changed(&self.scene, self.camera);
        let shots = self.cache.captures(&self.scene, most, &mut HashSet::default(), |_, _| false, true, Instant::now());
        shots.into_iter().map(|shot| (shot.entity, self.cache.captured(&shot.job())).0).collect()
    }

    /// Takes pictures until no object is without coarse light, and gives how many.
    fn light(&mut self, camera: Vec3) -> usize {
        let mut pictures = 0;
        loop {
            self.look(camera);
            if self.cache.dark.is_empty() {
                return pictures;
            }
            let taken = self.capture(1).len();
            assert!(taken > 0, "something waits, and nothing is captured");
            pictures += taken;
        }
    }

    fn cards(&self, entity: u32) -> &Cards {
        &self.cache.cards[&Entity::from_raw_u32(entity).unwrap()]
    }

    /// For each object of the lists, how many of its own cards and of its coarse ones are in
    /// the atlas.
    fn captured_cards(&self) -> Vec<[usize; 2]> {
        let data = self.library.get(self.mesh).unwrap();
        let assets: Vec<_> = data.chunks.iter().map(|chunk| asset(&chunk.sdf)).collect();
        let numbers: Vec<u32> = (0..assets.len() as u32).collect();
        let mut lists = SceneLists::default();
        for (place, instance) in self.scene.instances().enumerate() {
            let states = self.cache.cards.get(&instance.entity).map(|cards| &cards.states[..]);
            lists.set(place, Some((instance, ListedMesh { data, assets: &numbers }, states)), &assets);
        }
        (0..lists.objects.len()).map(|object| lists.cards_of(object).map(|cards| cards.iter().filter(|card| card.atlas[3] > 0).count())).collect()
    }
}

#[test]
fn a_floor_seen_from_afar_has_captured_cards() {
    let mut level = Level::new(Shape::ground(16, 4.0, |_, _| 0.0).made(), [Mat4::IDENTITY]);
    let over = |height: f32| Vec3::new(32.0, 32.0, height);
    level.look(over(120.0));
    // Of its 256 chunks nothing is kept, not even what they would have.
    assert_eq!((level.cards(1).coarse, level.cards(1).states.len()), (4, 4));
    assert!(level.cache.dark.len() == 1 && level.captured_cards().iter().all(|lit| *lit == [0, 0]));
    // So far it does not stop a walk, nearer it does.
    assert!(level.cache.urgent.is_empty());
    level.look(over(40.0));
    assert!(level.cache.urgent.len() == 1);
    level.cache = SurfaceCache { frame: 1, ..default() };
    level.look(over(120.0));
    assert_eq!(level.light(over(120.0)), 1, "one picture for all of it");
    assert_eq!((level.cache.captured_cards, level.cache.captured_coarse, level.cache.pages_used()), (0, 4, 1));
    let lit = level.captured_cards();
    assert!(lit.len() == 256 && lit.iter().all(|lit| *lit == [0, 1]), "every chunk finds the card of its group");

    // Near it the chunks have their own, and the coarse ones stay.
    level.look(over(20.0));
    assert!(level.cache.dark.is_empty());
    for _ in 0..40 {
        level.capture(CAPTURE_CAMERAS);
        level.look(over(20.0));
    }
    assert!(level.captured_cards().iter().all(|lit| lit[0] > 0 && lit[1] == 1), "{:?}", level.captured_cards());
    // A step back from where they are wanted does not throw the list away, a few more do.
    level.look(over(52.0));
    assert!(level.cards(1).states.len() > 256 && level.cache.captured_cards == 0);
    level.look(over(52.0));
    assert!(level.cards(1).states.len() > 256);
    level.look(over(70.0));
    assert_eq!((level.cards(1).states.len(), level.cache.captured_coarse, level.cache.pages_used()), (4, 4, 1));
    assert!(level.captured_cards().iter().all(|lit| *lit == [0, 1]));

    // As far as the largest clipmap, and a little more once it is there.
    level.look(over(COARSE_REACH * 1.1));
    assert_eq!(level.cache.captured_coarse, 4);
    level.look(over(COARSE_REACH * KEEP + 2.0));
    assert_eq!((level.cache.captured_coarse, level.cache.pages_used(), level.cache.room.coarse), (0, 0, 0));
    level.look(over(COARSE_REACH * 1.1));
    assert!(level.cache.waiting.is_empty(), "it comes back only within the reach");
}

/// The same shape with another detail keeps its light; another shape under the same number, as
/// one that a script makes again, starts anew.
#[test]
fn a_mesh_that_changes_has_the_cards_of_what_it_is_now() {
    let mut level = Level::new(Shape::ground(16, 4.0, |_, _| 0.0).made(), [Mat4::IDENTITY]);
    let camera = Vec3::new(32.0, 32.0, 120.0);
    level.light(camera);
    level.library.put_made(level.mesh, Shape::ground(16, 4.0, |_, _| 0.0).made());
    level.look(camera);
    assert_eq!(level.cache.captured_coarse, 4);
    level.library.put_made(level.mesh, Shape::ground(20, 4.0, |_, _| 0.0).made());
    level.look(camera);
    assert_eq!((level.cache.captured_coarse, level.cards(1).coarse, level.cache.pages_used()), (0, 9, 0));
    level.light(camera);
    assert!(level.captured_cards().iter().all(|lit| *lit == [0, 1]));
}

#[test]
fn an_object_in_one_piece_keeps_its_rule() {
    let made = Shape::default().with_box(Vec3::ZERO, Vec3::splat(4.0)).made();
    assert!(made.chunks.len() == 1 && made.coarse.is_empty());
    let mut level = Level::new(made, [Mat4::IDENTITY]);
    level.look(Vec3::X * 40.0);
    assert!(level.cache.waiting_cards > 0 && level.cache.dark.is_empty());
    let mut level = Level::new(Shape::default().with_box(Vec3::ZERO, Vec3::splat(4.0)).made(), [Mat4::IDENTITY]);
    level.look(Vec3::X * 60.0);
    assert!(level.cache.cards.is_empty() && level.cache.waiting.is_empty());
}

/// The size of the cards is the one in the world, whatever the scale and the side.
#[test]
fn a_mesh_that_is_scaled_or_mirrored_has_coarse_light() {
    for scale in [Vec3::splat(0.5), Vec3::new(-2.0, 2.0, 2.0)] {
        let mut level = Level::new(Shape::ground(16, 4.0, |_, _| 0.0).made(), [Mat4::from_scale(scale)]);
        level.light(Vec3::Z * 120.0);
        let side = 32.0 * scale.y;
        let states = &level.cards(1).states;
        assert_eq!(states.len(), 4);
        assert!(states.iter().all(|(_, state)| state.rect.is_some_and(|rect| side / rect.w as f32 <= atlas::COARSE_TEXEL && side / rect.w as f32 > 0.5)));
        assert!(level.captured_cards().iter().all(|lit| *lit == [0, 1]));
    }
}

/// Cards, pages of the atlas and pictures of large grounds, with the camera in the middle.
#[test]
fn large_grounds_take_few_cards_and_pages() {
    let count = |name: &str, made: Made, places: Vec<Mat4>, camera: Vec3| {
        let chunks = made.chunks.len() * places.len();
        let mut level = Level::new(made, places);
        let pictures = level.light(camera);
        let cards: usize = level.cache.cards.values().map(|cards| cards.coarse).sum();
        let pages = level.cache.room.coarse.div_ceil(atlas::PAGE_SIZE * atlas::PAGE_SIZE);
        println!("{name}: {chunks} chunks, {cards} coarse cards near enough, {pages} pages of 256, {pictures} pictures, {} near cards in them", level.cache.captured_cards);
        (cards, pages, pictures)
    };
    // Above 96 m a mesh has few chunks, and they are all in one group.
    for (side, expected) in [(23, 9), (25, 1)] {
        let middle = Vec3::new(2.0 * side as f32, 2.0 * side as f32, 2.0);
        let (cards, pages, pictures) = count(&format!("floor of {} m", side * 4), Shape::ground(side, 4.0, |_, _| 0.0).made(), vec![Mat4::IDENTITY], middle);
        assert!(cards == expected && pages == 1 && pictures <= 2, "{cards} {pages} {pictures}");
    }

    // A terrain of a kilometre, in pieces of 64 m with their own mesh.
    let tiles = (0..256).map(|i| Mat4::from_translation(Vec3::new((i % 16) as f32, (i / 16) as f32, 0.0) * 64.0)).collect();
    let (cards, pages, pictures) = count("terrain in pieces of 64 m", Shape::ground(16, 4.0, |x, y| 0.5 * hills(x, y)).made(), tiles, Vec3::new(512.0, 512.0, 10.0));
    assert!(cards <= 64 * 4 * 3 && pages <= 32 && pictures <= 64 * 2 * 3, "{cards} {pages} {pictures}");

    // The stand-ins of `oxide_terrain`: 256 m a block, in units of 32 m.
    let block = Shape::ground(64, 0.125, |x, y| hills(x * 32.0, y * 32.0) / 32.0).made();
    let blocks = (0..16).map(|i| Mat4::from_translation(Vec3::new((i % 4) as f32, (i / 4) as f32, 0.0) * 256.0) * Mat4::from_scale(Vec3::splat(32.0))).collect();
    let (cards, pages, pictures) = count("terrain of stand-ins", block, blocks, Vec3::new(512.0, 512.0, 10.0));
    assert!(cards <= 16 * 12 && pages <= 32 && pictures <= 16 * 2 * 12, "{cards} {pages} {pictures}");
}

/// Forty by forty houses of this size, one every `step` metres, with the camera's in the middle.
fn town(size: Vec3, step: f32) -> Level {
    let house = Shape::default().with_box(Vec3::ZERO, size).made();
    Level::new(house, (0..1600).map(|i| Mat4::from_translation(Vec3::new((i % 40) as f32 - 20.0, (i / 40) as f32 - 20.0, 0.0) * step)))
}

/// A town of buildings of 16 m: most are too small from the camera to be urgent, and they
/// never take more than their part of the atlas.
#[test]
fn a_town_leaves_room_for_what_is_near() {
    let mut level = town(Vec3::new(16.0, 12.0, 10.0), 20.0);
    let camera = Vec3::new(3.0, -3.0, 2.0);
    level.look(camera);
    let waiting = level.cache.waiting.len();
    assert!(level.cache.dark.len() < waiting && waiting < 1600, "{} of {waiting}", level.cache.dark.len());
    // Far objects do not keep the lists of their chunks.
    assert!(level.cache.cards.values().filter(|cards| cards.states.len() > cards.coarse).count() < 200);
    for _ in 0..2000 {
        if level.capture(CAPTURE_CAMERAS).is_empty() {
            break;
        }
        level.look(camera);
    }
    assert!(level.cache.room.coarse <= COARSE_SHARE[1] + 4 * atlas::COARSE_MAX_SIZE * atlas::COARSE_MAX_SIZE);
    assert!(level.cache.dark.is_empty() && level.cache.urgent.is_empty());
}

/// Thousands of far houses wait, and the wall in front of the camera gets another material.
#[test]
fn a_changed_material_does_not_wait_for_a_town() {
    let mut level = town(Vec3::new(16.0, 12.0, 10.0), 20.0);
    let camera = Vec3::new(3.0, -3.0, 2.0);
    level.look(camera);
    while !level.cache.dark.is_empty() || !level.cache.urgent.is_empty() {
        assert!(level.capture(1).len() == 1);
        level.look(camera);
    }
    assert!(level.cache.waiting_small > 500, "{}", level.cache.waiting_small);
    // The house at the origin.
    let near = Entity::from_raw_u32(20 * 40 + 20 + 1).unwrap();
    level.cache.recapture(near, Instant::now());
    // It takes turns with the cards near the camera, and the far houses have one in eight.
    let waits = |cache: &SurfaceCache| cache.waiting_cards > cache.waiting_small;
    let camera = camera + Vec3::new(-12.0, 5.0, 0.0);
    level.look(camera);
    assert!(waits(&level.cache));
    let mut who = Vec::new();
    while level.cache.redo.contains(&near) {
        who.extend(level.capture(1));
        level.look(camera);
    }
    let pictures = who.iter().filter(|entity| **entity == near).count();
    assert!(pictures > 0 && who.len() <= 2 * pictures + 2, "{pictures} of {}", who.len());
    // One that changes in every frame does not stop the others, not even the small ones.
    let others = |level: &mut Level, pictures: usize| {
        let mut count = 0;
        for _ in 0..pictures {
            level.cache.recapture(near, Instant::now());
            count += usize::from(level.capture(1) != [near]);
            level.look(camera);
        }
        count
    };
    let count = others(&mut level, 16);
    assert!((7..=9).contains(&count), "{count}");
    while waits(&level.cache) {
        others(&mut level, 1);
    }
    let small = level.cache.waiting_small;
    assert_eq!(others(&mut level, 32), 4);
    assert!(level.cache.waiting_small < small);
    // With something large without light they take turns.
    let far = level.cache.cards.iter().find(|(entity, cards)| **entity != near && cards.states[0].1.captured).map(|(entity, _)| *entity).unwrap();
    level.cache.forget(far);
    level.cache.recapture(near, Instant::now());
    let urgent = |card| Request { priority: 0.0, card, size: Some((8, 8)), urgent: true, at_once: true, coarse: true, seen: true, lit: false };
    level.cache.cards.insert(far, Cards { mesh: level.mesh, of: Weak::new(), coarse: 6, states: level.library.get(level.mesh).unwrap().coarse.iter().map(|card| (*card, CardState::NEW)).collect() });
    let who: Vec<Entity> = (0..4)
        .map(|_| {
            // As it is asked again after each capture.
            level.cache.stop_waiting(far);
            let dark = (0..6).filter(|card| !level.cache.cards[&far].states[*card as usize].1.captured).map(urgent).collect();
            level.cache.wait_for(far, dark);
            level.capture(1)[0]
        })
        .collect();
    assert!(who.windows(2).all(|two| two[0] != two[1]) && who[..2].contains(&near) && who[..2].contains(&far), "{who:?}");

    // What is captured already is looked at again when only small things wait.
    level.cache.redo.clear();
    level.look(camera);
    for _ in 0..2000 {
        if level.cache.waiting_cards == level.cache.waiting_small {
            break;
        }
        level.capture(1);
        level.look(camera);
    }
    let coarse = level.cache.captured_coarse;
    level.cache.turns = Turns::default();
    level.cache.frame = REFRESH_INTERVAL;
    level.capture(1);
    assert_eq!(level.cache.captured_coarse, coarse);
    level.cache.frame = 1;
    level.capture(1);
    assert!(level.cache.captured_coarse > coarse);
}

/// Towers side by side, in five layers: their coarse cards are more than the atlas can hold. The
/// farthest go without, and what is near has its own cards.
#[test]
fn a_dense_city_leaves_room_for_what_is_near() {
    let tower = Shape::default().with_box(Vec3::ZERO, Vec3::splat(30.0)).made();
    let texels: u32 = tower.coarse.iter().map(|card| atlas::coarse_resolution([card.extent[0], card.extent[1]])).map(|(w, h)| w * h).sum();
    let at = |i: usize| Vec3::new((i % 14) as f32 - 7.0, (i / 14 % 14) as f32 - 7.0, (i / 196) as f32 - 2.0) * 33.0;
    let mut level = Level::new(tower, (0..980).map(|i| Mat4::from_translation(at(i))));
    assert!(texels * 980 / 2 > COARSE_SHARE[0], "{texels}");
    for camera in [Vec3::new(-1.5, -1.5, 15.0), Vec3::new(97.5, -1.5, 15.0)] {
        for _ in 0..400 {
            level.look(camera);
            level.capture(CAPTURE_CAMERAS);
            level.cache.frame = 2 * VISIT_FRAMES as u64;
            level.cache.settle_reach();
            level.cache.frame = 1;
        }
        level.look(camera);
        println!("{} of {} texels, reach {:?}", level.cache.room.coarse, COARSE_SHARE[0], level.cache.coarse_reach);
        assert!(level.cache.room.coarse <= COARSE_SHARE[0] + 12 * 64 * 64 && level.cache.coarse_reach[0] < COARSE_REACH);
        assert!(level.cache.waiting.values().flatten().all(|request| request.coarse), "a near card has no place");
        assert!(level.cache.captured_cards > 1000, "{}", level.cache.captured_cards);
        // Of the towers, those with light are the nearest.
        let distance = |i: usize| ((camera - at(i) - 15.0).abs() - 15.0).max_element();
        let (mut lit, mut dark) = (0.0f32, f32::MAX);
        for i in 0..980 {
            let has = level.cache.cards.get(&Entity::from_raw_u32(i as u32 + 1).unwrap()).is_some_and(|cards| cards.states[..cards.coarse].iter().any(|(_, state)| state.captured));
            if has { lit = lit.max(distance(i)) } else { dark = dark.min(distance(i)) }
        }
        println!("light to {lit} m, none from {dark} m, reach {:?}", level.cache.coarse_reach);
        assert!(dark > 80.0 && lit < dark * 1.6, "{lit} {dark}");
    }
    // With nothing in the way it goes as far as it did.
    level.look(Vec3::X * 2000.0);
    for _ in 0..40 {
        level.cache.frame = 2 * VISIT_FRAMES as u64;
        level.cache.settle_reach();
    }
    assert_eq!(level.cache.coarse_reach, [COARSE_REACH; 2]);
}

/// The near cards fill the atlas: the ground far away has its part all the same. Where they took
/// all of it before there was any, it does not lose the light it has, and gets the rest later.
#[test]
fn an_atlas_full_of_near_cards_leaves_light_far_away() {
    let camera = Vec3::new(512.0, 512.0, 10.0);
    let tiles = || (0..256).map(|i| Mat4::from_translation(Vec3::new((i % 16) as f32, (i / 16) as f32, 0.0) * 64.0));
    let page = atlas::PAGE_SIZE * atlas::PAGE_SIZE;
    let fill = |level: &mut Level| -> Vec<AtlasRect> { std::iter::from_fn(|| level.cache.room.take((atlas::PAGE_SIZE, atlas::PAGE_SIZE), false)).collect() };
    let settle = |level: &mut Level| {
        level.cache.frame = 2 * VISIT_FRAMES as u64;
        level.cache.settle_reach();
        level.cache.frame = 1;
    };
    let mut level = Level::new(Shape::ground(16, 4.0, |_, _| 0.0).made(), tiles());
    level.cache.room.shared = true;
    assert_eq!(fill(&mut level).len() as u32, (ATLAS_SIZE * ATLAS_SIZE - COARSE_LEAST) / page);
    for _ in 0..100 {
        level.look(camera);
        level.capture(1);
        settle(&mut level);
    }
    assert!(level.cache.dark.is_empty() && level.cache.coarse_reach == [COARSE_REACH; 2], "{} {:?}", level.cache.dark.len(), level.cache.coarse_reach);

    let mut level = Level::new(Shape::ground(16, 4.0, |_, _| 0.0).made(), tiles());
    level.look(camera);
    (0..20).for_each(|_| _ = level.capture(1));
    let lit = level.cache.captured_coarse;
    level.cache.room.shared = false;
    let near = fill(&mut level);
    for _ in 0..100 {
        level.look(camera);
        level.capture(1);
        settle(&mut level);
    }
    assert!(level.cache.captured_coarse >= lit && level.cache.coarse_reach == [COARSE_REACH; 2] && !level.cache.dark.is_empty());
    // The near cards leave: not for others like them.
    near.into_iter().take(16).for_each(|rect| level.cache.room.leave(rect, false));
    assert!(level.cache.room.take((32, 32), false).is_none());
    level.light(camera);
}

// A camera that moves, with the cameras and the frames of the game.

/// A level in which time passes: sixty frames a second.
struct Walk {
    level: Level,
    now: Instant,
    /// The captures at work, and for how many frames.
    jobs: Vec<(CaptureJob, usize)>,
}

const FRAMES: f32 = 60.0;

impl Walk {
    fn new(level: Level) -> Self {
        Self { level, now: Instant::now(), jobs: Vec::new() }
    }

    /// A frame of [`update_surface_cache`]: how many captures start.
    fn frame(&mut self, camera: Vec3) -> usize {
        let Level { library, scene, cache, .. } = &mut self.level;
        self.now += Duration::from_secs_f32(1.0 / FRAMES);
        for (job, _) in self.jobs.extract_if(.., |(_, frames)| (*frames -= 1, *frames == 0).1) {
            cache.captured(&job);
        }
        let still = cache.look_around(scene, library, camera, self.now);
        cache.recapture_due(self.now);
        cache.keep_changed_in_order(scene, camera);
        cache.frame += 1;
        let (cameras, starts) = cache.pace(still, self.now, |_, _| false);
        let free = cameras.saturating_sub(self.jobs.len()).min(starts);
        let mut in_flight = self.jobs.iter().flat_map(|(job, _)| job.cards.iter().map(|taken| (job.entity, taken.card))).collect();
        cache.let_go(&in_flight);
        cache.settle_reach();
        let shots = cache.captures(scene, free, &mut in_flight, |_, _| false, still, self.now);
        let count = shots.len();
        self.jobs.extend(shots.into_iter().map(|shot| (shot.job(), 3)));
        count
    }

    /// How far is the nearest object of which no coarse card that can be seen has light, and the
    /// nearest of which one has not.
    fn dark_from(&self, camera: Vec3) -> [f32; 2] {
        let data = self.level.library.get(self.level.mesh).unwrap();
        let far = |instance: &SdfInstance| {
            let states = self.level.cache.cards.get(&instance.entity).map(|cards| &cards.states[..cards.coarse]);
            let is_lit = |card: &Card| states.is_some_and(|states| states.iter().any(|(other, state)| other == card && state.captured));
            let seen = data.coarse.iter().map(|card| (card, Seen::from(card, &instance.world_from_local, camera))).filter(|(_, seen)| seen.in_view);
            let (lit, dark): (Vec<_>, Vec<_>) = seen.map(|(card, seen)| (is_lit(card), (seen.offset.abs() - seen.half).max_element())).partition(|(is_lit, _)| *is_lit);
            let nearest = dark.into_iter().map(|(_, far)| far).fold(f32::MAX, f32::min);
            [if lit.is_empty() { nearest } else { f32::MAX }, nearest]
        };
        self.level.scene.instances().map(far).fold([f32::MAX; 2], |all, one| [all[0].min(one[0]), all[1].min(one[1])])
    }
}

/// The ground ahead has light before a hit can look for it, on foot and at the speed of a car, and
/// what a walk leaves is captured one picture at a time.
#[test]
fn a_camera_that_moves_finds_light_ahead() {
    // A terrain of a kilometre and a half in pieces of 64 m, and a town.
    let terrain = || Level::new(Shape::ground(16, 4.0, |x, y| 0.5 * hills(x, y)).made(), (0..576).map(|i| Mat4::from_translation(Vec3::new((i % 24) as f32, (i / 24) as f32, 0.0) * 64.0)));
    let houses = || town(Vec3::new(16.0, 12.0, 10.0), 20.0);
    let mut found = Vec::new();
    let most = |far: f32| far.min(units::GLOBAL_SDF_CLIPMAP_EXTENT * 8.0);
    for (name, level, from, speed, expected) in [
        ("terrain", terrain(), Vec3::new(400.0, 768.0, 10.0), 5.0, 200.0),
        ("terrain", terrain(), Vec3::new(400.0, 768.0, 10.0), 40.0, 200.0),
        // (A house is in the cube of the clipmap at 142 m along each axis, and 200 m away.)
        ("town", houses(), Vec3::new(-150.0, -3.0, 2.0), 5.0, 140.0),
        ("town", houses(), Vec3::new(-150.0, -3.0, 2.0), 15.0, 120.0),
        // Of so many houses not all have their turn, at the speed of a race.
        ("town", houses(), Vec3::new(-150.0, -3.0, 2.0), 40.0, 40.0),
    ] {
        let mut walk = Walk::new(level);
        let mut frames = 0;
        while walk.dark_from(from)[1] < 200.0 {
            for _ in 0..30 {
                walk.frame(from);
            }
            frames += 30;
            assert!(frames < 3600, "{name}: no light");
        }
        let (mut nearest, mut starts) = ([f32::MAX; 2], 0);
        let along = |frame: usize| from + Vec3::X * speed * frame as f32 / FRAMES;
        let seconds = if speed > 10.0 { 7 } else { 20 };
        for frame in 1..=60 * seconds {
            let taken = walk.frame(along(frame));
            assert!(taken <= 1);
            starts += taken;
            if frame % 30 == 0 {
                let now = walk.dark_from(along(frame));
                nearest = [nearest[0].min(now[0]), nearest[1].min(now[1])];
            }
        }
        // It stops.
        let stop = along(60 * seconds);
        let mut rest = 0;
        while walk.dark_from(stop)[1] < 200.0 {
            assert!(walk.frame(stop) <= 1, "all the cameras at once");
            rest += 1;
            assert!(rest < 1800);
        }
        found.push((name, speed, most(nearest[0]), expected));
        println!("{name} at {speed} m/s: light after {frames} frames, dark from {:.0} m, a side from {:.0} m, {:.1} pictures a second, all lit {rest} frames after it stops", most(nearest[0]), most(nearest[1]), starts as f32 / seconds as f32);
    }
    assert!(found.iter().all(|(_, _, far, expected)| far >= expected), "{found:?}");
}

/// How long the houses of a town take, that look small from the camera: the sides that are seen.
#[test]
fn the_far_houses_of_a_town_have_light_soon() {
    let mut walk = Walk::new(town(Vec3::new(8.0, 7.0, 6.0), 20.0));
    let camera = Vec3::new(-3.0, -3.0, 2.0);
    let mut frames = 0;
    while walk.dark_from(camera)[1] < 200.0 {
        for _ in 0..30 {
            walk.frame(camera);
        }
        frames += 30;
        assert!(frames < 7200, "{:?}", walk.dark_from(camera));
    }
    println!("light in {frames} frames, {} coarse cards, {} small ones wait", walk.level.cache.captured_coarse, walk.level.cache.waiting_small);
    assert!(frames <= 1800);
}

/// All the houses share a material, and somebody changes it.
#[test]
fn a_material_of_the_whole_town_begins_with_what_is_near() {
    let mut level = town(Vec3::new(16.0, 12.0, 10.0), 20.0);
    let camera = Vec3::new(3.0, -3.0, 2.0);
    level.look(camera);
    while level.cache.waiting_cards > level.cache.waiting_small {
        level.capture(4);
        level.look(camera);
    }
    (0..200).for_each(|_| _ = level.capture(4));
    let near = Entity::from_raw_u32(20 * 40 + 20 + 1).unwrap();
    let mut walk = Walk::new(level);
    (0..10).for_each(|_| _ = walk.frame(camera));
    let entities: Vec<Entity> = walk.level.cache.cards.keys().copied().collect();
    for &entity in &entities {
        walk.level.cache.recapture(entity, walk.now);
    }
    // The side in front of the camera.
    let waits = |walk: &Walk| {
        let cards = &walk.level.cache.cards[&near];
        let world = walk.level.scene.instances().find(|instance| instance.entity == near).unwrap().world_from_local;
        cards.states[cards.coarse..].iter().filter(|(card, state)| state.is_to_redo() && Seen::from(card, &world, camera).in_view).count()
    };
    assert!(waits(&walk) > 10);
    let mut frames = 0;
    while waits(&walk) > 0 {
        assert!(walk.frame(camera) <= 1);
        frames += 1;
    }
    println!("the near house is done in {frames} frames");
    assert!(frames < 60);
    // What is far goes on at the pace of what can wait, and the small ones too.
    while !walk.level.cache.changed[0].left().is_empty() {
        walk.frame(camera);
        frames += 1;
        assert!(frames < 1200);
    }
    println!("all that is near in {frames}");
    let (small, far) = (walk.level.cache.captured_coarse, walk.level.cache.changed[1].left().len());
    (0..64).for_each(|_| _ = walk.frame(camera));
    assert!(far > 500 && walk.level.cache.captured_coarse > small && walk.level.cache.changed[1].left().len() < far);
}

// What a ray finds. The pictures are rays through the centres of the texels.

/// A card with the depths of its picture (1: no surface).
struct Picture {
    card: Card,
    size: UVec2,
    depths: Vec<f32>,
}

impl Picture {
    fn take(card: &Card, surface: &TriangleBvh) -> Self {
        Self::of(card, surface, atlas::coarse_resolution([card.extent[0], card.extent[1]]))
    }

    fn of(card: &Card, surface: &TriangleBvh, (w, h): (u32, u32)) -> Self {
        let size = UVec2::new(w, h);
        let depths = (0..h).flat_map(|y| (0..w).map(move |x| UVec2::new(x, y))).map(|texel| {
            let at = Self::center(card, size, texel);
            let axes = card.axes().map(Vec3::from_array);
            let front = Vec3::from_array(card.center) + axes[0] * at.x + axes[1] * at.y + axes[2] * card.extent[2];
            let hit = surface.ray_closest(front.to_array(), (-axes[2]).to_array(), 0.0, 2.0 * card.extent[2], u32::MAX);
            hit.map_or(1.0, |hit| (hit.t / (2.0 * card.extent[2])).min(0.99998))
        });
        Self { card: *card, size, depths: depths.collect() }
    }

    /// The centre of a texel from that of the card, in its plane.
    fn center(card: &Card, size: UVec2, texel: UVec2) -> Vec2 {
        let extent = Vec2::new(card.extent[0], card.extent[1]);
        let size_of = 2.0 * extent / size.as_vec2();
        let at = texel.as_vec2() + 0.5;
        Vec2::new(at.x * size_of.x - extent.x, extent.y - at.y * size_of.y)
    }
}

fn coarse_rise(normal: Vec3, offset: Vec2, texel: f32) -> f32 {
    (-normal.truncate().dot(offset) / normal.z.max(0.1)).clamp(-texel, texel)
}

fn coarse_visibility(behind: f32, rise: f32, tolerance: f32, most: f32) -> f32 {
    let room = (most - tolerance).max(0.0);
    let slope = rise.clamp(-room, room);
    let out = (slope.min(0.0) - behind).max(behind - slope.max(0.0));
    1.0 - ((out - tolerance) / (0.25 * tolerance)).clamp(0.0, 1.0)
}

/// What a texel of this width adds, and how deep a slope goes.
const SLACK: f32 = 0.5;
const DEPTH: f32 = 2.4;

/// The points of the surface whose light a hit takes, and how much of each.
fn sample(pictures: &[Picture], p: Vec3, n: Vec3, bias: f32) -> Vec<(Vec3, Vec3, f32)> {
    let mut found = Vec::new();
    for Picture { card, size, depths } in pictures {
        let axes = card.axes().map(Vec3::from_array);
        let along = |v: Vec3| Vec3::from_array(axes.map(|axis| v.dot(axis)));
        let (normal, extent) = (along(n), Vec3::from_array(card.extent));
        let local = along(p - Vec3::from_array(card.center));
        if normal.z <= 0.0 || local.abs().cmpgt(extent + 0.5 * bias).any() {
            continue;
        }
        let uv = Vec2::new(local.x / extent.x * 0.5 + 0.5, 0.5 - local.y / extent.y * 0.5).clamp(Vec2::ZERO, Vec2::ONE);
        let coord = (uv * size.as_vec2()).clamp(Vec2::splat(0.5), size.as_vec2() - 0.5 - 1.0 / 512.0) - 0.5;
        let (base, f) = (coord.floor(), coord.fract());
        let widest = (2.0 * extent.truncate() / size.as_vec2()).max_element();
        for o in [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::ONE] {
            let texel = (base + o).clamp(Vec2::ZERO, size.as_vec2() - 1.0).as_uvec2();
            let depth = depths[(texel.y * size.x + texel.x) as usize];
            if depth >= 1.0 {
                continue;
            }
            let bilinear = (o * f + (1.0 - o) * (1.0 - f)).element_product();
            let center = Picture::center(card, *size, texel);
            let z = extent.z * (1.0 - 2.0 * depth);
            let weight = bilinear * coarse_visibility(z - local.z, coarse_rise(normal, center - local.truncate(), widest), bias.max((0.25 * widest).min(SLACK)), DEPTH);
            if weight > 0.0 {
                let at = Vec3::from_array(card.center) + axes[0] * center.x + axes[1] * center.y + axes[2] * z;
                found.push((at, axes[2], weight * normal.z * normal.z));
            }
        }
    }
    found
}

fn pictures_of(shape: &Shape) -> Vec<Picture> {
    let surface = TriangleBvh::new(&shape.positions, &shape.indices);
    shape.made().coarse.iter().map(|card| Picture::take(card, &surface)).collect()
}

/// How far from a surface a hit looks for it: the one of the meshes, and the voxels of the four
/// clipmaps.
const BIASES: [f32; 5] = [0.2, 0.26, 0.52, 1.04, 2.08];

/// Every point of a level surface between two corners has light, and only that of the surface.
fn has_its_own_light(pictures: &[Picture], low: Vec3, high: Vec3, n: Vec3) {
    for bias in BIASES {
        for (i, j) in (0..12).flat_map(|i| (0..12).map(move |j| (i as f32 / 11.0, j as f32 / 11.0))) {
            // Two of the three axes change, and the third is the same.
            let t = if n.x != 0.0 { Vec3::new(0.0, i, j) } else if n.y != 0.0 { Vec3::new(i, 0.0, j) } else { Vec3::new(i, j, 0.0) };
            let p = low + (high - low) * t;
            let found = sample(pictures, p, n, bias);
            assert!(found.iter().map(|(.., weight)| weight).sum::<f32>() > 0.2, "no light at {p} {n}, {bias}");
            for (at, towards, _) in found {
                assert!((at - p).dot(n).abs() < 0.05 && towards.dot(n) > 0.9, "{p} {n} takes the light of {at} {towards}, {bias}");
            }
        }
    }
}

#[test]
fn a_slab_and_two_storeys_do_not_share_their_light() {
    let storey = |z: f32| (Vec3::new(0.0, 0.0, z), Vec3::new(64.0, 48.0, z + 0.3));
    let shape = [0.0, 3.0].into_iter().fold(Shape::default(), |shape, z| shape.with_box(storey(z).0, storey(z).1));
    let pictures = pictures_of(&shape);
    for z in [0.0, 3.0] {
        let (low, high) = (Vec3::new(1.0, 1.0, z), Vec3::new(63.0, 47.0, z));
        has_its_own_light(&pictures, low + Vec3::Z * 0.3, high + Vec3::Z * 0.3, Vec3::Z);
        has_its_own_light(&pictures, low, high, Vec3::NEG_Z);
    }
}

const HOUSE: Vec3 = Vec3::new(12.0, 8.0, 3.2);
const WALL: f32 = 0.2;

fn house() -> Shape {
    let (low, high, thick) = (Vec3::ZERO, HOUSE, WALL);
    Shape::default()
        .with_box(low, Vec3::new(high.x, high.y, thick))
        .with_box(Vec3::new(low.x, low.y, high.z - thick), high)
        .with_box(Vec3::new(low.x, low.y, thick), Vec3::new(thick, high.y, high.z - thick))
        .with_box(Vec3::new(high.x - thick, low.y, thick), Vec3::new(high.x, high.y, high.z - thick))
        .with_box(Vec3::new(thick, low.y, thick), Vec3::new(high.x - thick, thick, high.z - thick))
        .with_box(Vec3::new(thick, high.y - thick, thick), Vec3::new(high.x - thick, high.y, high.z - thick))
}

/// A house with walls of 20 cm: the street in the sun, and the room behind.
#[test]
fn a_wall_does_not_give_its_light_to_the_room_behind() {
    let (high, thick) = (HOUSE, WALL);
    let pictures = pictures_of(&house());
    let (a, b) = (Vec3::splat(0.8), high - 0.8);
    // Outside.
    has_its_own_light(&pictures, a.with_x(0.0), b.with_x(0.0), Vec3::NEG_X);
    has_its_own_light(&pictures, a.with_x(high.x), b.with_x(high.x), Vec3::X);
    has_its_own_light(&pictures, a.with_y(0.0), b.with_y(0.0), Vec3::NEG_Y);
    has_its_own_light(&pictures, a.with_z(high.z), b.with_z(high.z), Vec3::Z);
    // Inside.
    has_its_own_light(&pictures, a.with_x(thick), b.with_x(thick), Vec3::X);
    has_its_own_light(&pictures, a.with_x(high.x - thick), b.with_x(high.x - thick), Vec3::NEG_X);
    has_its_own_light(&pictures, a.with_y(thick), b.with_y(thick), Vec3::Y);
    has_its_own_light(&pictures, a.with_z(thick), b.with_z(thick), Vec3::Z);
}

/// A road that winds has coarse light where a card for the whole of it would be mostly empty,
/// and so does a floor with holes.
#[test]
fn a_road_and_a_floor_with_holes_have_light_everywhere() {
    let floor = Shape::ground(32, 2.0, |_, _| 0.0);
    let road = |x: f32, y: f32| (y - 32.0 - 24.0 * (x * 0.1).sin()).abs() < 4.0;
    let hole = |x: f32, y: f32| (x % 16.0) < 4.0 && (y % 16.0) < 4.0;
    for keep in [&road as &dyn Fn(f32, f32) -> bool, &|x, y| !hole(x, y)] {
        let middle = |t: &[u32]| t.iter().map(|&i| Vec3::from_array(floor.positions[i as usize])).sum::<Vec3>() / 3.0;
        let kept: Vec<&[u32]> = floor.indices.chunks_exact(3).filter(|t| keep(middle(t).x, middle(t).y)).collect();
        let shape = Shape { positions: floor.positions.clone(), indices: kept.concat() };
        let pictures = pictures_of(&shape);
        let dark = kept.iter().filter(|t| sample(&pictures, middle(t), Vec3::Z, 0.52).is_empty()).count();
        assert!(dark * 50 <= kept.len(), "{dark} of {} without light", kept.len());
    }
}

#[test]
fn hills_have_light_everywhere() {
    let shape = Shape::ground(16, 4.0, hills);
    let pictures = pictures_of(&shape);
    for bias in BIASES {
        let (mut dark, mut wrong, mut all) = (0, 0, 0);
        for t in shape.indices.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(shape.positions[t[k] as usize]));
            let n = (b - a).cross(c - a).normalize();
            for (u, v) in [(0.33, 0.33), (0.1, 0.1), (0.8, 0.1), (0.1, 0.8)] {
                let p = a + (b - a) * u + (c - a) * v;
                let found = sample(&pictures, p, n, bias);
                let weight: f32 = found.iter().map(|(.., weight)| weight).sum();
                all += 1;
                dark += usize::from(weight < 0.2);
                wrong += found.iter().filter(|(at, ..)| at.distance(p) > 4.0 + bias).count();
            }
        }
        assert!(dark * 100 <= all && wrong == 0, "{bias}: {dark} dark and {wrong} wrong of {all}");
    }
}

#[test]
fn slopes_pass_the_depth_test_and_the_storey_below_does_not() {
    let slope = |degrees: f32| Vec3::new(degrees.to_radians().sin(), 0.0, degrees.to_radians().cos());
    for texel in [0.75, 1.0, atlas::COARSE_TEXEL, 6.0, 16.0] {
        for tolerance in BIASES.map(|bias| bias.max((0.25 * texel).min(SLACK))) {
            for degrees in [0.0f32, 20.0, 45.0] {
                for offset in [-texel, -0.5 * texel, 0.5 * texel, texel].map(|x| Vec2::new(x, 0.3 * texel)) {
                    let rise = coarse_rise(slope(degrees), offset, texel);
                    if texel <= atlas::COARSE_TEXEL {
                        // The surface at the other texel.
                        let behind = -degrees.to_radians().tan() * offset.x;
                        assert_eq!(coarse_visibility(behind, rise, tolerance, DEPTH), 1.0, "{degrees} {offset} {tolerance}");
                    }
                    // Three metres are another storey, above and below, at any distance, and also where
                    // the normal is bent, as at the edge of a balcony. So they are for a giant mesh.
                    for behind in [3.0, -3.0] {
                        assert_eq!(coarse_visibility(behind, rise, tolerance, DEPTH), 0.0, "{degrees} {offset} {tolerance}");
                    }
                }
            }
        }
    }
    // A slope of 80 degrees has no more than one texel.
    assert_eq!(coarse_rise(slope(80.0), Vec2::X, 1.0), -1.0);
}

/// A thing of the scene, scaled: its field, and the pictures of the cards it has.
struct Thing {
    sdfs: Vec<MeshSdf>,
    scale: f32,
    at: Vec3,
    own: Vec<Picture>,
    coarse: Vec<Picture>,
}

impl Thing {
    fn local(&self, p: Vec3) -> Vec3 {
        (p - self.at) / self.scale
    }

    /// The shortest of `wide_distance` for its chunks.
    fn distance(&self, p: Vec3) -> f32 {
        let p = self.local(p).to_array();
        self.sdfs.iter().map(|sdf| sdf.distance(p)).fold(f32::MAX, f32::min) * self.scale
    }

    /// The same as the finest clipmap has it: `object_distance`.
    fn distance_near(&self, p: Vec3) -> f32 {
        let p = self.local(p);
        let of = |sdf: &MeshSdf| {
            let (low, high) = (Vec3::from_array(sdf.volume_min), Vec3::from_array(sdf.volume_max()));
            let outside = p.cmplt(low).any() || p.cmpgt(high).any();
            if outside { (low + sdf.band() - p).max(p - high + sdf.band()).max(Vec3::ZERO).length() } else { sdf.sample(p.to_array()) }
        };
        self.sdfs.iter().map(of).fold(f32::MAX, f32::min) * self.scale
    }

    /// As `global_sdf_compose.wesl` asks.
    fn distance_in(&self, clipmap: usize, p: Vec3) -> f32 {
        if clipmap == 0 { self.distance_near(p) } else { self.distance(p) }
    }

    /// How much light a hit finds, and how far from it on average the surface is.
    fn light(&self, pictures: &[Picture], p: Vec3, n: Vec3, bias: f32) -> (f32, f32) {
        let found = sample(pictures, self.local(p), n, (bias / self.scale).max(self.sdfs[0].voxel_size));
        let weight: f32 = found.iter().map(|(.., weight)| weight).sum();
        (weight, found.iter().map(|(at, _, weight)| (*at - self.local(p)).dot(n).abs() * weight).sum::<f32>() * self.scale / weight.max(1e-6))
    }
}

/// The order of `sample_global_hit` beyond the finest clipmap: which thing gives its light.
fn lit_by(things: &[Thing], p: Vec3, n: Vec3, voxel: f32) -> Option<usize> {
    let nearest = (0..things.len()).filter(|&i| things[i].distance(p) < 2.0 * voxel).min_by(|a, b| things[*a].distance(p).total_cmp(&things[*b].distance(p)));
    if let Some(nearest) = nearest {
        let thing = &things[nearest];
        if thing.light(&thing.own, p, n, voxel).0 > 0.25 {
            return Some(nearest);
        }
        let has_own_light = thing.own.iter().any(|picture| Vec3::from_array(picture.card.axes()[2]).dot(n) > 0.5);
        if !has_own_light && thing.light(&thing.coarse, p, n, voxel).0 > 0.0 {
            return Some(nearest);
        }
    }
    let with_own = (0..things.len()).find(|&i| things[i].distance(p) < 2.0 * voxel && things[i].light(&things[i].own, p, n, voxel).0 > 0.0);
    with_own.or_else(|| of_groups(things, p, n, voxel))
}

/// `sample_groups`.
fn of_groups(things: &[Thing], p: Vec3, n: Vec3, voxel: f32) -> Option<usize> {
    let gaps = things.iter().map(|thing| thing.light(&thing.coarse, p, n, voxel)).enumerate().filter(|(_, (weight, _))| *weight > 0.0);
    gaps.min_by(|a, b| a.1.1.total_cmp(&b.1.1)).map(|(i, _)| i)
}

/// A road on the ground that stands for a terrain, which is in one piece of 128 m with voxels of
/// three metres and keeps its own cards for a kilometre. From 80 m the road has only coarse ones.
#[test]
fn a_road_has_its_own_light_and_not_that_of_the_ground_under_it() {
    let seen_from = |extent: f32| atlas::desired_resolution([extent; 2], 80.0, atlas::PAGE_SIZE);
    assert!(seen_from(64.0).is_some() && seen_from(2.0).is_none());
    let ground = Shape::ground(4, 1.0, |_, _| 0.0);
    let road = Shape::ground(8, 4.0, |_, _| 0.0);
    let ground_made = ground.made_at(0);
    assert_eq!(ground_made.chunks.len(), 1);
    let surface = TriangleBvh::new(&ground.positions, &ground.indices);
    let own = |card: &Card| Picture::of(card, &surface, seen_from(card.extent[0].max(card.extent[1]) * 32.0).unwrap());
    let things = [
        Thing {
            own: ground_made.chunks[0].cards.iter().map(own).collect(),
            // As if it had coarse ones too.
            coarse: ground_made.chunks[0].cards.iter().map(own).collect(),
            sdfs: ground_made.chunks.into_iter().map(|chunk| chunk.sdf).collect(),
            scale: 32.0,
            at: Vec3::ZERO,
        },
        Thing { own: Vec::new(), coarse: pictures_of(&road), sdfs: road.made_at(0).chunks.into_iter().map(|chunk| chunk.sdf).collect(), scale: 1.0, at: Vec3::new(40.0, 40.0, 0.8) },
    ];
    for voxel in [0.52, 1.04, 2.08] {
        for (i, j, k) in (0..6).flat_map(|i| (0..6).flat_map(move |j| (0..5).map(move |k| (i as f32, j as f32, k as f32)))) {
            // A ray stops within half a voxel of the surface.
            let p = Vec3::new(41.0 + i * 5.9, 41.0 + j * 5.9, 0.8 + k * 0.12 * voxel);
            assert_eq!(lit_by(&things, p, Vec3::Z, voxel), Some(1), "{p} {voxel}");
            assert_eq!(of_groups(&things, p, Vec3::Z, voxel), Some(1), "{p} {voxel}");
            // Beside the road.
            let p = p.with_z(k * 0.12 * voxel) - Vec3::X * 34.0;
            assert_eq!(lit_by(&things, p, Vec3::Z, voxel), Some(0), "{p} {voxel}");
        }
        // What was wrong: the ground sees the points of the road too.
        let p = Vec3::new(50.0, 50.0, 0.8 + 0.1 * voxel);
        assert!(voxel < 1.0 || things[0].distance(p) < 2.0 * voxel && things[0].light(&things[0].own, p, Vec3::Z, voxel).0 > 0.75);
    }
}

/// The same with a ground in chunks of four metres, flat or on a slope, that comes first in the
/// cell: both have only coarse cards. Within the band of their fields nobody could say which of the
/// two was closer, and over the low end of a slope the box of the ground is.
#[test]
fn a_road_on_a_ground_in_chunks_has_its_own_light() {
    for slope in [0.0f32, 0.3, 0.7] {
        let n = Vec3::new(-slope, 0.0, 1.0).normalize();
        let height = |x: f32| slope * (x - 16.0);
        let ground = Shape::ground(8, 4.0, |x, _| height(x));
        // A road of eight metres across it, level with its own chunks a little above.
        let road = Shape::ground(4, 2.0, |x, _| slope * x);
        let chunks = |shape: &Shape| shape.made_at(0).chunks.into_iter().map(|chunk| chunk.sdf).collect::<Vec<_>>();
        let things = [
            Thing { own: Vec::new(), coarse: pictures_of(&ground), sdfs: chunks(&ground), scale: 1.0, at: Vec3::ZERO },
            Thing { own: Vec::new(), coarse: pictures_of(&road), sdfs: chunks(&road), scale: 1.0, at: Vec3::new(12.0, 12.0, height(12.0)) + n * 0.3 },
        ];
        assert!(things.iter().all(|thing| thing.sdfs.len() > 1));
        for voxel in [0.52, 1.04, 2.08] {
            for (i, j, k) in (0..5).flat_map(|i| (0..5).flat_map(move |j| (0..5).map(move |k| (i as f32, j as f32, k as f32)))) {
                let p = Vec3::new(13.0 + i * 1.5, 13.0 + j * 1.5, height(13.0 + i * 1.5)) + n * (0.3 + k * 0.12 * voxel);
                assert_eq!(lit_by(&things, p, n, voxel), Some(1), "slope {slope}, {p} {voxel}");
                // Beside it, where the ground is the closest.
                let p = p.with_y(4.0 + j * 0.5) - n * 0.3;
                assert_eq!(lit_by(&things, p, n, voxel), Some(0), "slope {slope}, {p} {voxel}");
            }
        }
    }
}

// Whether the rays that light a card leave its surface.

/// The global field around a camera: four cubes of 192 voxels a side, each twice as large as the
/// one before.
struct Field<'a> {
    thing: &'a Thing,
    camera: Vec3,
}

const CLIPMAPS: usize = 4;

impl Field<'_> {
    fn half(clipmap: usize) -> f32 {
        units::GLOBAL_SDF_CLIPMAP_EXTENT * (1 << clipmap) as f32
    }

    fn voxel(clipmap: usize) -> f32 {
        2.0 * Self::half(clipmap) / 192.0
    }

    /// From the corner of a clipmap, in voxels.
    fn at(&self, clipmap: usize, p: Vec3) -> Vec3 {
        let snap = Self::half(clipmap) / 8.0;
        let center = (self.camera / snap).round() * snap;
        (p - center) / Self::voxel(clipmap) + 96.0
    }

    fn holds(&self, clipmap: usize, p: Vec3) -> bool {
        let at = self.at(clipmap, p);
        at.min_element() >= 1.0 && at.max_element() <= 191.0
    }

    fn sample(&self, clipmap: usize, p: Vec3) -> f32 {
        let voxel = Self::voxel(clipmap);
        let at = self.at(clipmap, p) - 0.5;
        let (base, f) = (at.floor(), at - at.floor());
        let corners = (0..8).map(|corner| Vec3::new((corner & 1) as f32, (corner >> 1 & 1) as f32, (corner >> 2) as f32));
        corners.map(|o| (o * f + (1.0 - o) * (1.0 - f)).element_product() * self.thing.distance_in(clipmap, p + (base + o - at) * voxel).clamp(-4.0 * voxel, 4.0 * voxel)).sum()
    }

    /// `trace_global_sdf`: whether something is in the way.
    fn blocks(&self, origin: Vec3, dir: Vec3, t_max: f32) -> bool {
        let mut t = 0.0;
        for clipmap in 0..CLIPMAPS {
            let voxel = Self::voxel(clipmap);
            for _ in 0..256 {
                let p = origin + dir * t;
                if !self.holds(clipmap, p) {
                    break;
                }
                let distance = self.sample(clipmap, p);
                if distance < 0.5 * voxel {
                    return true;
                }
                t += distance.max(0.25 * voxel);
                if t >= t_max {
                    return false;
                }
            }
        }
        false
    }

    /// `lift_of`.
    fn lift(&self, p: Vec3, n: Vec3) -> f32 {
        let mut lift = BIAS;
        for clipmap in 1..CLIPMAPS {
            if self.holds(clipmap - 1, p + n * lift) {
                break;
            }
            lift = 1.25 * Self::voxel(clipmap);
        }
        lift
    }

    /// Whether the sun reaches a texel, and whether the sky does along the same direction.
    fn reached(&self, p: Vec3, n: Vec3, towards: Vec3, lift: f32) -> [bool; 2] {
        let offset = BIAS + 2.0 * BIAS * (1.0 - n.dot(towards).clamp(0.0, 1.0));
        [p + n * lift + towards * offset, p + n * lift].map(|origin| !self.blocks(origin, towards, 50.0))
    }
}

impl Field<'_> {
    /// Whether the light of a lamp reaches a texel of the far clipmaps.
    fn sees(&self, p: Vec3, n: Vec3, lamp: Vec3) -> bool {
        let lift = self.lift(p, n);
        assert!(lift > BIAS);
        let (voxel, distance) = (lift / 1.25, p.distance(lamp));
        let origin = p + n * lift.min((0.5 * distance).max(0.75 * voxel));
        let to_lamp = lamp - origin;
        !self.blocks(origin, to_lamp / to_lamp.length().max(1e-4), (to_lamp.length() - 0.5 * voxel).max(0.0))
    }
}

/// The bias of `light_surface_cache`.
const BIAS: f32 = 2.0 * units::GLOBAL_SDF_CLIPMAP_EXTENT / 192.0;
/// How far the camera is for a point to be in each clipmap.
const AWAY: [f32; CLIPMAPS] = [10.0, 37.0, 75.0, 150.0];

fn towards(elevation: f32, around: f32) -> Vec3 {
    let (up, flat) = elevation.to_radians().sin_cos();
    let (y, x) = around.to_radians().sin_cos();
    Vec3::new(flat * x, flat * y, up)
}

fn field_of(shape: &Shape, level: u8) -> Thing {
    Thing { sdfs: shape.made_at(level).chunks.into_iter().map(|chunk| chunk.sdf).collect(), scale: 1.0, at: Vec3::ZERO, own: Vec::new(), coarse: Vec::new() }
}

/// The ground was lit by nothing beyond 50 m: the rays that left it stopped where they started.
#[test]
fn the_sun_and_the_sky_reach_a_floor_in_every_clipmap() {
    let sheet = Shape::ground(6, 4.0, |_, _| 0.0);
    let slab = Shape::default().with_box(Vec3::new(0.0, 0.0, -0.3), Vec3::new(24.0, 24.0, 0.0));
    // The field of a shape can have larger voxels where the atlas is full.
    for (shape, level) in [(&sheet, 0), (&sheet, 1), (&sheet, 2), (&slab, 0), (&slab, 1)] {
        let mut floor = field_of(shape, level);
        for (clipmap, away) in AWAY.into_iter().enumerate() {
            let (mut all, mut with_one_bias) = (0, [0; 2]);
            for step in 0..26 {
                // At every height against the voxels, in the middle of a chunk and where four meet.
                floor.at = Vec3::new(0.0, 0.0, step as f32 * 0.17);
                for at in [Vec2::new(10.1, 9.7), Vec2::new(8.0, 12.0), Vec2::new(11.3, 12.6)] {
                    let p = at.extend(0.0) + floor.at;
                    let field = Field { thing: &floor, camera: p - Vec3::X * away + Vec3::Z * 2.0 };
                    let lift = field.lift(p, Vec3::Z);
                    assert!(lift == if clipmap == 0 { BIAS } else { 1.25 * Field::voxel(clipmap) });
                    for towards in [towards(20.0, 0.0), towards(20.0, 100.0), towards(45.0, 200.0), towards(60.0, 30.0), towards(90.0, 0.0)] {
                        assert_eq!(field.reached(p, Vec3::Z, towards, lift), [true; 2], "level {level}, clipmap {clipmap}, {p} {towards}");
                        all += 1;
                        let before = field.reached(p, Vec3::Z, towards, BIAS);
                        (0..2).for_each(|ray| with_one_bias[ray] += usize::from(before[ray]));
                    }
                }
            }
            println!("level {level}, clipmap {clipmap}: with one bias the sun reached {} and the sky {} of {all}", with_one_bias[0], with_one_bias[1]);
            assert!(clipmap < 2 || with_one_bias[1] < all, "the test would not see the defect");
        }
    }
}

/// The rays that start higher do not start outside a room: nor do they on a hillside.
#[test]
fn a_room_far_from_the_camera_stays_in_the_shade() {
    let house = field_of(&house(), 0);
    let (a, b) = (Vec3::splat(0.8), HOUSE - 0.8);
    let sides = [(Vec3::Z, 2, WALL), (Vec3::X, 0, WALL), (Vec3::NEG_X, 0, HOUSE.x - WALL), (Vec3::Y, 1, WALL), (Vec3::NEG_Y, 1, HOUSE.y - WALL)];
    for (clipmap, away) in AWAY.into_iter().enumerate() {
        let (mut all, mut leaks) = (0, 0);
        for (n, axis, at) in sides {
            for (i, j, shift) in (0..5).flat_map(|i| (0..5).flat_map(move |j| (0..4).map(move |k| (i as f32 / 4.0, j as f32 / 4.0, k as f32 * 0.5)))) {
                let t = [Vec3::new(0.0, i, j), Vec3::new(i, 0.0, j), Vec3::new(i, j, 0.0)][axis];
                let mut p = a + (b - a) * t;
                p[axis] = at;
                let field = Field { thing: &house, camera: p - Vec3::new(away, shift, shift - 2.0) };
                let lift = field.lift(p, n);
                for towards in [towards(30.0, 20.0), towards(45.0, 110.0), towards(45.0, 200.0), towards(60.0, 290.0), towards(90.0, 0.0)] {
                    if towards.dot(n) > 0.05 {
                        all += 2;
                        leaks += field.reached(p, n, towards, lift).iter().filter(|reached| **reached).count();
                    }
                }
            }
        }
        println!("clipmap {clipmap}: {leaks} of {all} rays leave the room");
        assert_eq!(leaks, 0, "clipmap {clipmap}, of {all}");
    }
}

#[test]
fn the_light_reaches_hills_far_from_the_camera() {
    let hills = field_of(&Shape::ground(8, 4.0, hills), 0);
    let mut lit = [0; CLIPMAPS];
    let mut all = 0;
    for (x, y) in (0..12).flat_map(|i| (0..12).map(move |j| (4.0 + i as f32 * 2.1, 4.0 + j as f32 * 2.1))) {
        let height = |x: f32, y: f32| self::hills(x, y);
        let (p, e) = (Vec3::new(x, y, height(x, y)), 0.5);
        let n = Vec3::new(height(x - e, y) - height(x + e, y), height(x, y - e) - height(x, y + e), 2.0 * e).normalize();
        all += 1;
        for (clipmap, away) in AWAY.into_iter().enumerate() {
            let field = Field { thing: &hills, camera: p - Vec3::X * away };
            lit[clipmap] += usize::from(field.reached(p, n, Vec3::Z, field.lift(p, n))[0]);
        }
    }
    println!("the sun reaches {lit:?} of {all}");
    assert!(lit.iter().all(|lit| lit * 100 >= all * 90), "{lit:?} of {all}");
}

/// The functions of above are those of the shader, which is valid, and counts as the code does.
#[test]
fn the_shader_says_the_same() {
    for line in [
        "return clamp(-dot(normal.xy, offset) / max(normal.z, 0.1), -texel, texel);",
        "let slope = clamp(rise, -room, room);",
        "let out = max(min(slope, 0.0) - behind, behind - max(slope, 0.0));",
        "const COARSE_SLACK: f32 = 0.5;",
        "const COARSE_DEPTH: f32 = 2.4;",
        "let tolerance = max(bias, min(0.25 * widest, COARSE_SLACK / object.scale.y));",
        "return 1.0 - saturate((out - tolerance) / (0.25 * tolerance));",
        "let offset = vec2(at.x * texel_size.x - extent.x, extent.y - at.y * texel_size.y) - local.xy;",
        "let behind = extent.z * (1.0 - 2.0 * d) - local.z;",
        "visibility = coarse_visibility(behind, coarse_rise(n_hit, offset, widest), tolerance, COARSE_DEPTH / object.scale.y);",
        "return vec2(info.y - (info.w >> 7u), (info.w >> 1u) & 63u);",
    ] {
        assert!(SCENE.contains(line), "{line}");
    }
    for line in [
        "let distance = distance_within(clipmap, object, p, nearest_distance);",
        "if own.weight > 0.25 {",
        "if card.atlas.w > 0u && dot(n, card_axes(u32(card.center_direction.w))[2]) > 0.5 {",
        "if s.weight > 0.0 && s.gap < gap {",
        "if distance < 0.5 * voxel {",
        "t += max(distance, 0.25 * voxel);",
    ] {
        assert!(SCENE.contains(line), "{line}");
    }
    for line in [
        "var lift = params.values.y;",
        "if starts_in(clipmap - 1u, p + n * lift) {",
        "const LIFT: f32 = 1.25;",
        "lift = LIFT * global_voxel_size(clipmap);",
        "const LAMP_LIFT: f32 = 0.75;",
        "let offset = bias + 2.0 * bias * (1.0 - saturate(n_dot_l));",
        "var origin = t.p + t.n * lift + l * offset;",
        "origin = t.p + t.n * min(lift, max(0.5 * distance, LAMP_LIFT * voxel));",
        "reach = length(to_lamp) - 0.5 * voxel;",
        "let origin = t.p + t.n * lift_of(t.p, t.n);",
    ] {
        assert!(LIGHTING.contains(line), "{line}");
    }
    // The cards of the chunks as they always were.
    assert!(SCENE.contains("visibility = 1.0 - saturate((abs(hit_depth - d) - threshold) / max(falloff, 1e-5));"));
    valid(SCENE);
}

fn valid(source: &str) {
    wgsl_parse::parse_str(source).unwrap_or_else(|error| panic!("{error}"));
    let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
}

/// A shader without what it imports.
fn own(source: &str) -> String {
    let mut out = String::new();
    let mut importing = false;
    for line in source.lines() {
        importing |= line.starts_with("import ");
        if !importing {
            out.push_str(line);
            out.push('\n');
        }
        importing &= !line.trim_end().ends_with(';');
    }
    out
}

/// The three passes that light the cards, each with what it imports and without the others.
#[test]
fn the_passes_of_the_light_are_valid() {
    for pass in ["@if(PASS_DIRECT)", "@if(PASS_RADIOSITY)", "@if(PASS_COMBINE)"] {
        let (mut out, mut skips, mut passes) = (own(SCENE), false, 0);
        for line in own(LIGHTING).lines() {
            if line.starts_with("@if(") {
                skips = line != pass;
                passes += usize::from(!skips);
                continue;
            }
            if !skips {
                out.push_str(line);
                out.push('\n');
            }
            // The end of a variable or of a function.
            skips &= !(line == "}" || line.starts_with(['@', 'v']) && line.ends_with(';'));
        }
        assert!(passes > 1);
        valid(&out);
    }
}

/// A far clipmap knows how far a surface is where the field of the object does not say it.
#[test]
fn far_clipmaps_see_beyond_the_band_of_an_object() {
    // A plane that crosses the boxes of its chunks, at any angle. By how much it is said to be
    // farther than it is, in metres, and nearer where a ray would stop, in voxels.
    let mut worst = [(0.0f32, Vec2::ZERO, 0.0); 2];
    for (slope, around) in (0..8).flat_map(|i| (0..6).map(move |j| (i as f32 * 0.25, j as f32 * 0.6))) {
        let along = Vec2::from_angle(around) * slope;
        let sheet = field_of(&Shape::ground(6, 4.0, |x, y| along.dot(Vec2::new(x - 12.0, y - 12.0))), 0);
        let normal = Vec3::new(-along.x, -along.y, 1.0).normalize();
        for step in 1..24 {
            let (away, p) = (step as f32 * 0.125, Vec3::new(11.0, 12.7, along.dot(Vec2::new(-1.0, 0.7))));
            let said = sheet.distance(p + normal * away);
            for voxel in [2, 3].map(Field::voxel) {
                for (worst, by) in worst.iter_mut().zip([said - away, (away.min(0.55 * voxel) - said) / voxel]) {
                    if by > worst.0 {
                        *worst = (by, along, away);
                    }
                }
            }
        }
    }
    println!("farther {:?}, nearer {:?}", worst[0], worst[1]);
    assert!(worst[0].0 < 0.05 && worst[1].0 < 0.2, "farther {:?}, nearer {:?}", worst[0], worst[1]);

    // What is thin or has an edge: a pole, a column, a beam, the pier between two windows, a wall with
    // its top, a building with its corners. All around, from the band to where no ray stops.
    for (name, half) in [
        ("pole", Vec3::new(0.1, 0.1, 2.0)),
        ("column", Vec3::new(0.5, 0.5, 2.0)),
        ("beam", Vec3::new(2.5, 0.15, 0.25)),
        ("pier", Vec3::new(0.5, 0.1, 1.5)),
        ("wall", Vec3::new(4.0, 0.1, 1.5)),
        ("building", Vec3::new(5.0, 4.0, 3.0)),
    ] {
        let thing = field_of(&Shape::default().with_box(-half, half), 0);
        let (mut farther, mut nearer) = (0.0f32, 0.0f32);
        for k in 0..6000 {
            let p = (Vec3::new(0.618, 0.414, 0.732) * k as f32).fract() * 2.0 - 1.0;
            let p = p * (half + 2.5);
            let outside = p.abs() - half;
            let away = outside.max(Vec3::ZERO).length();
            if away > 0.3 {
                let said = thing.distance(p);
                farther = farther.max(said - away);
                nearer = nearer.max(away.min(1.2) - said);
            }
        }
        println!("{name}: farther by {farther}, nearer by {nearer}");
        assert!(farther < 0.1 && nearer < 0.15, "{name}: {farther} {nearer}");
    }
    let source = format!("{}{}", own(SCENE), own(COMPOSE)).replace("@if(GLOBAL_R16F)\n@group(0) @binding(0) var global_out: texture_storage_3d<r16float, write>;\n@if(!GLOBAL_R16F)\n", "");
    valid(&source);
    for line in [
        "let wide = max(sample_wide_sdf(asset, inside), 0.98 * band);",
        "return min(max(sqrt(wide * wide + out * (out + 2.0 * band)), of_box) * object.scale.x, most);",
        "if out == 0.0 && near < 0.98 * band {",
        "let of_box = length(max(max(box_min + band - p, p - box_max + band), vec3(0.0)));",
        "let value = (sdf_indirection[first + index / 4u] >> (8u * (index % 4u))) & 0xFFu;",
        &format!("const WIDE_PER_BRICK: u32 = {}u;", mesh_sdf::WIDE_PER_BRICK),
        &format!("const WIDE_STEPS: f32 = {:?};", mesh_sdf::WIDE_STEPS),
        &format!("const BAND_VOXELS: f32 = {:?};", mesh_sdf::BAND_VOXELS),
    ] {
        assert!(SCENE.contains(line), "{line}");
    }
    assert!(COMPOSE.contains("distance = wide_distance(cell_objects[first + i], p, distance);"));
}

/// Rays aimed at something thin are stopped by it almost as by its exact distance, which in the
/// farthest clipmap misses a few: a pole is there a tenth of a voxel.
#[test]
fn thin_things_stop_the_rays_of_the_far_clipmaps() {
    let facade = |windows: u32| {
        // Windows of a metre between piers of a metre, 20 cm thick, in one mesh.
        (0..=windows).fold(Shape::default(), |shape, i| shape.with_box(Vec3::new(i as f32 * 2.0, 0.0, 0.0), Vec3::new(i as f32 * 2.0 + 1.0, 0.2, 3.0)))
    };
    let column = |side: f32| Shape::default().with_box(Vec3::ZERO, Vec3::new(side, side, 4.0));
    for (name, shape, target, expected) in [
        ("pier", facade(4), Vec3::new(4.5, 0.1, 1.5), [100, 90]),
        ("column of 1 m", column(1.0), Vec3::new(0.5, 0.5, 2.0), [100, 98]),
        ("column of 50 cm", column(0.5), Vec3::new(0.25, 0.25, 2.0), [98, 85]),
    ] {
        let mut thing = field_of(&shape, 0);
        for (clipmap, expected) in [2, 3].into_iter().zip(expected) {
            let (mut stopped, mut all) = (0, 0);
            for k in 0..400 {
                let t = (Vec3::new(0.618, 0.414, 0.732) * k as f32).fract();
                // At any place against the voxels.
                thing.at = (Vec3::new(0.755, 0.57, 0.33) * k as f32).fract() * Field::voxel(clipmap);
                let target = thing.at + target + Vec3::Z * (t.z - 0.5);
                let dir = towards(-30.0 + 60.0 * t.x, 40.0 + 100.0 * t.y);
                let field = Field { thing: &thing, camera: thing.at - Vec3::X * AWAY[clipmap] };
                all += 1;
                stopped += usize::from(field.blocks(target - dir * 5.0, dir, 10.0));
            }
            println!("{name}, clipmap {clipmap}: {stopped} of {all} rays stop");
            assert!(stopped * 100 >= all * expected, "{name}, clipmap {clipmap}: {stopped} of {all}");
        }
    }
}

/// A lamp in the far clipmaps, where a ray starts metres from the texel: the ground around it has
/// its light, and the street behind a wall does not.
#[test]
fn a_lamp_far_from_the_camera_lights_what_it_sees() {
    let ground = |shape: Shape| shape.with_box(Vec3::new(0.0, 0.0, -0.3), Vec3::new(16.0, 16.0, 0.0));
    let open = ground(Shape::default());
    let walled = ground(Shape::default()).with_box(Vec3::new(8.0, 0.0, 0.0), Vec3::new(8.2, 16.0, 3.0));
    for (shape, has_wall) in [(&open, false), (&walled, true)] {
        let mut thing = field_of(shape, 0);
        for clipmap in [1, 2, 3] {
            let (mut lit, mut all) = (0, 0);
            for k in 0..12 {
                thing.at = (Vec3::new(0.755, 0.57, 0.33) * k as f32).fract() * Field::voxel(clipmap);
                for (height, behind, before) in [1.5, 2.5].into_iter().flat_map(|height| [0.5, 1.0, 2.0].into_iter().flat_map(move |behind| [0.5, 1.0, 2.0, 4.0].map(|before| (height, behind, before)))) {
                    let lamp = thing.at + Vec3::new(8.2 + behind, 8.0, height);
                    let p = thing.at + Vec3::new(8.0 - before, 8.0, 0.0);
                    let field = Field { thing: &thing, camera: p - Vec3::X * AWAY[clipmap] + Vec3::Z * 2.0 };
                    all += 1;
                    lit += usize::from(field.sees(p, Vec3::Z, lamp));
                }
            }
            println!("wall {has_wall}, clipmap {clipmap}: {lit} of {all} lit");
            // In the farthest clipmap a wall is a tenth of a voxel, and a lamp half a metre behind it is
            // sometimes seen.
            let (least, most) = if !has_wall { (all, all) } else { (0, if clipmap == 3 { all / 10 } else { 0 }) };
            assert!((least..=most).contains(&lit), "wall {has_wall}, clipmap {clipmap}: {lit} of {all}");
        }
    }
    // A lamp at the top of its post, which is closer to it than half a voxel: it stops some of the
    // rays, as in the finer clipmaps, and not all.
    let mut street = field_of(&ground(Shape::default()).with_box(Vec3::new(8.0, 8.0, 0.0), Vec3::new(8.2, 8.2, 4.7)), 0);
    let mut posts = Vec::new();
    for clipmap in [1, 2, 3] {
        let (mut lit, mut all) = (0, 0);
        for k in 0..12 {
            street.at = (Vec3::new(0.755, 0.57, 0.33) * k as f32).fract() * Field::voxel(clipmap);
            for before in [1.0, 2.0, 4.0, 6.0] {
                let (p, lamp) = (street.at + Vec3::new(8.1 - before, 8.1, 0.0), street.at + Vec3::new(8.1, 8.1, 5.0));
                all += 1;
                lit += usize::from(Field { thing: &street, camera: p - Vec3::X * AWAY[clipmap] + Vec3::Z * 2.0 }.sees(p, Vec3::Z, lamp));
            }
        }
        println!("post, clipmap {clipmap}: {lit} of {all} lit");
        posts.push((lit, all));
    }
    assert!(posts.iter().all(|(lit, all)| lit * 2 >= *all), "{posts:?}");
}

/// The visualizer with what it imports, in one source.
#[test]
fn the_visualizer_is_valid() {
    let view = "struct View { world_from_clip: mat4x4<f32>, clip_from_view: mat4x4<f32>, world_position: vec3<f32>, exposure: f32, }\n";
    let source = [
        view.to_owned(),
        own(SCENE),
        own(include_str!("shaders/radiance_cache_common.wesl")),
        // Two names that each of them has for itself.
        own(include_str!("shaders/radiance_cache_lookup.wesl")).replace("CacheSample", "RadianceSample"),
        own(include_str!("shaders/visualize.wesl")).replace("rgb9e5_to_vec3", "emissive_of"),
    ]
    .concat();
    valid(&source);
}
