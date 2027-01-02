//! The light of what is far from the camera (#244): which cards the floors and the terrains
//! have, which ones are captured first, which ones an object of the scene reads, and what a
//! ray finds in them. All on the processor: the last part is `sample_cards` of
//! `sdf_scene.wesl` once more.

use super::*;
use crate::patina::core::bvh::{TriangleBvh, Vec3 as Point};
use crate::patina::core::made::{self, Made, Nowhere, Want};
use crate::patina::lists::{ListedMesh, SceneLists, tests::asset};
use crate::patina::scene::Place;

const SCENE: &str = include_str!("shaders/sdf_scene.wesl");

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
        made::make(self.positions.clone(), &self.indices, Want { unit: 1.0, two_sided: false, foliage: false, level: 3 }, &Nowhere).unwrap()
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
        Self { library, scene, cache: SurfaceCache::default(), mesh }
    }

    /// Every object is asked what it wants, seen from `camera`, and what is not wanted goes.
    fn look(&mut self, camera: Vec3) {
        self.cache.follow(&self.scene);
        for instance in self.scene.instances() {
            self.cache.ask(instance, &self.library, camera);
        }
        self.cache.let_go(&HashSet::default());
    }

    /// Takes pictures, at most `most`, and gives how many.
    fn capture(&mut self, most: usize) -> usize {
        let shots = self.cache.first_captures(&self.scene, most, &mut HashSet::default(), |_, _| false, Instant::now());
        let count = shots.len();
        for shot in shots {
            self.cache.captured(&shot.job());
        }
        count
    }

    /// Takes pictures until no object is without coarse light, and gives how many.
    fn light(&mut self, camera: Vec3) -> usize {
        let mut pictures = 0;
        loop {
            self.look(camera);
            if self.cache.dark.is_empty() {
                return pictures;
            }
            let taken = self.capture(1);
            assert!(taken > 0, "something waits, and nothing is captured");
            pictures += taken;
        }
    }

    fn cards(&self, entity: u32) -> &Cards {
        &self.cache.cards[&Entity::from_raw_u32(entity).unwrap()]
    }

    /// For each object of the lists, how many of its own cards and of its coarse ones are in
    /// the atlas.
    fn lit_cards(&self) -> Vec<[usize; 2]> {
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
fn a_floor_seen_from_afar_has_light() {
    let mut level = Level::new(Shape::ground(16, 4.0, |_, _| 0.0).made(), [Mat4::IDENTITY]);
    let over = |height: f32| Vec3::new(32.0, 32.0, height);
    level.look(over(120.0));
    // Of its 256 chunks nothing is kept, not even what they would have.
    assert_eq!((level.cards(1).coarse, level.cards(1).states.len()), (4, 4));
    assert!(level.cache.dark.len() == 1 && level.lit_cards().iter().all(|lit| *lit == [0, 0]));
    assert_eq!(level.light(over(120.0)), 1, "one picture for all of it");
    assert_eq!((level.cache.captured_cards, level.cache.captured_coarse, level.cache.pages_used()), (0, 4, 1));
    let lit = level.lit_cards();
    assert!(lit.len() == 256 && lit.iter().all(|lit| *lit == [0, 1]), "every chunk finds the card of its group");

    // Near it the chunks have their own, and the coarse ones stay.
    level.look(over(20.0));
    assert!(level.cache.dark.is_empty());
    for _ in 0..40 {
        level.capture(CAPTURE_CAMERAS);
        level.look(over(20.0));
    }
    assert!(level.lit_cards().iter().all(|lit| lit[0] > 0 && lit[1] == 1), "{:?}", level.lit_cards());
    // A step back from where they are wanted does not throw the list away, a few more do.
    level.look(over(52.0));
    assert!(level.cards(1).states.len() > 256 && level.cache.captured_cards == 0);
    level.look(over(52.0));
    assert!(level.cards(1).states.len() > 256);
    level.look(over(70.0));
    assert_eq!((level.cards(1).states.len(), level.cache.captured_coarse, level.cache.pages_used()), (4, 4, 1));
    assert!(level.lit_cards().iter().all(|lit| *lit == [0, 1]));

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
    assert!(level.lit_cards().iter().all(|lit| *lit == [0, 1]));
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
        assert!(level.lit_cards().iter().all(|lit| *lit == [0, 1]));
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

/// A town of buildings of 16 m: most are too small from the camera to be urgent, and they
/// never take more than their part of the atlas.
#[test]
fn a_town_leaves_room_for_what_is_near() {
    let building = Shape::default().with_box(Vec3::ZERO, Vec3::new(16.0, 12.0, 10.0)).made();
    let places = (0..1600).map(|i| Mat4::from_translation(Vec3::new((i % 40) as f32 - 20.0, (i / 40) as f32 - 20.0, 0.0) * 20.0));
    let mut level = Level::new(building, places);
    let camera = Vec3::new(3.0, -3.0, 2.0);
    level.look(camera);
    let waiting = level.cache.waiting.len();
    assert!(level.cache.dark.len() < waiting && waiting < 1600, "{} of {waiting}", level.cache.dark.len());
    // Far objects do not keep the lists of their chunks.
    assert!(level.cache.cards.values().filter(|cards| cards.states.len() > cards.coarse).count() < 200);
    for _ in 0..2000 {
        if level.capture(CAPTURE_CAMERAS) == 0 {
            break;
        }
        level.look(camera);
    }
    assert!(level.cache.room.coarse <= COARSE_SHARE + 4 * atlas::COARSE_MAX_SIZE * atlas::COARSE_MAX_SIZE);
    assert!(level.cache.dark.is_empty() && level.cache.urgent.is_empty());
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
        let (w, h) = atlas::coarse_resolution([card.extent[0], card.extent[1]]);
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

fn coarse_visibility(behind: f32, rise: f32, tolerance: f32) -> f32 {
    let out = (rise.min(0.0) - behind).max(behind - rise.max(0.0));
    1.0 - ((out - tolerance) / (0.25 * tolerance)).clamp(0.0, 1.0)
}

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
            let weight = bilinear * coarse_visibility(z - local.z, coarse_rise(normal, center - local.truncate(), widest), bias.max(0.25 * widest));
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

/// A house with walls of 20 cm: the street in the sun, and the room behind.
#[test]
fn a_wall_does_not_give_its_light_to_the_room_behind() {
    let (low, high, thick) = (Vec3::ZERO, Vec3::new(12.0, 8.0, 3.2), 0.2);
    let shape = Shape::default()
        .with_box(low, Vec3::new(high.x, high.y, thick))
        .with_box(Vec3::new(low.x, low.y, high.z - thick), high)
        .with_box(Vec3::new(low.x, low.y, thick), Vec3::new(thick, high.y, high.z - thick))
        .with_box(Vec3::new(high.x - thick, low.y, thick), Vec3::new(high.x, high.y, high.z - thick))
        .with_box(Vec3::new(thick, low.y, thick), Vec3::new(high.x - thick, thick, high.z - thick))
        .with_box(Vec3::new(thick, high.y - thick, thick), Vec3::new(high.x - thick, high.y, high.z - thick));
    let pictures = pictures_of(&shape);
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
    for texel in [0.75, 1.0, atlas::COARSE_TEXEL] {
        for tolerance in BIASES.map(|bias| bias.max(0.25 * texel)) {
            for degrees in [0.0f32, 20.0, 45.0] {
                for offset in [-texel, -0.5 * texel, 0.5 * texel, texel].map(|x| Vec2::new(x, 0.3 * texel)) {
                    // The surface at the other texel.
                    let behind = -degrees.to_radians().tan() * offset.x;
                    let rise = coarse_rise(slope(degrees), offset, texel);
                    assert_eq!(coarse_visibility(behind, rise, tolerance), 1.0, "{degrees} {offset} {tolerance}");
                }
            }
            // On level ground three metres are another storey, above and below, at any distance.
            for behind in [3.0, -3.0] {
                assert_eq!(coarse_visibility(behind, 0.0, tolerance), 0.0, "{tolerance}");
            }
        }
    }
    // Near the camera also from a slope: at the edge of a balcony the normal is bent.
    for offset in [-1.0, 1.0] {
        assert_eq!(coarse_visibility(-3.0, coarse_rise(slope(45.0), Vec2::X * offset, 1.0), 0.52), 0.0);
    }
    // A slope of 80 degrees has no more than one texel.
    assert_eq!(coarse_rise(slope(80.0), Vec2::X, 1.0), -1.0);
}

/// The functions of above are those of the shader, which is valid, and counts as the code does.
#[test]
fn the_shader_says_the_same() {
    for line in [
        "return clamp(-dot(normal.xy, offset) / max(normal.z, 0.1), -texel, texel);",
        "let out = max(min(rise, 0.0) - behind, behind - max(rise, 0.0));",
        "return 1.0 - saturate((out - tolerance) / (0.25 * tolerance));",
        "let offset = vec2(at.x * texel_size.x - extent.x, extent.y - at.y * texel_size.y) - local.xy;",
        "let behind = extent.z * (1.0 - 2.0 * d) - local.z;",
        "visibility = coarse_visibility(behind, coarse_rise(n_hit, offset, widest), max(bias, 0.25 * widest));",
        "return vec2(info.y - (info.w >> 7u), (info.w >> 1u) & 63u);",
    ] {
        assert!(SCENE.contains(line), "{line}");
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

/// The visualizer with what it imports, in one source.
#[test]
fn the_visualizer_is_valid() {
    let own = |source: &str| {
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
    };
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
