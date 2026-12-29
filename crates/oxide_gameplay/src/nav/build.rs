//! Who makes the squares of the navmesh: aside, a few at a time, the nearest to whoever walks
//! first.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, ComputeTaskPool, ParallelSlice, Task};
use oxide_platform::time::{Duration, Instant};

pub use super::shape::{NavGeometry, NavShape};
use super::register::{Patience, Register};
use super::tile::{self, Ground, Outline};
use super::{NavMesh, NavMeshSettings};

/// The navmesh of a geometry, all of it and at once. It can run on any thread; it uses Bevy's
/// compute pool.
pub fn build(geometry: &NavGeometry, settings: &NavMeshSettings) -> NavMesh {
    let started = Instant::now();
    let mut register = Register::default();
    register.set_up(settings, 0.0);
    for (index, shape) in geometry.shapes.iter().enumerate() {
        register.set(Entity::from_raw_u32(index as u32 + 1).expect("few shapes"), shape.clone(), 0.0);
    }
    let squares: Vec<_> = register.squares().collect::<Vec<_>>().into_iter().map(|at| (at, register.take(at))).collect();
    let made = squares.par_chunk_map(ComputeTaskPool::get(), 1, |_, squares| {
        squares.iter().map(|(at, shapes)| (*at, Some(tile::build(*at, shapes, settings)))).collect::<Vec<_>>()
    });
    let mut mesh = NavMesh::empty(settings.clone()).with(made.into_iter().flatten(), |_| true);
    mesh.build_ms = started.elapsed().as_secs_f32() * 1000.0;
    mesh
}

/// Somebody, and where they are going: the ground is made around them, and what lies on their
/// way is known before the rest of the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Interest {
    pub from: Vec2,
    pub to: Vec2,
}

impl Interest {
    /// From their way.
    fn distance_squared(&self, at: Vec2) -> f32 {
        let way = self.to - self.from;
        let along = if way == Vec2::ZERO { 0.0 } else { ((at - self.from).dot(way) / way.length_squared()).clamp(0.0, 1.0) };
        at.distance_squared(self.from + way * along)
    }
}

/// In a world too large to be known in detail everywhere: how many squares around somebody
/// have their ground, and how many away it is let go.
const NEAR: i32 = 3;
const HOLD: i32 = 5;

/// How long the squares are made for before what was made is shown.
#[cfg(not(target_family = "wasm"))]
const AT_ONCE: Duration = Duration::from_millis(60);
/// There it is the thread that draws who makes them.
#[cfg(target_family = "wasm")]
const AT_ONCE: Duration = Duration::from_millis(3);

/// Squares made at once, at most.
const BATCH: usize = 512;

/// When it is worth looking again at what there is to do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Again {
    /// There is more.
    Now,
    /// Something changed, but it is not calm yet.
    Soon,
    #[default]
    WhenSomethingChanges,
}

pub(super) struct Done {
    /// `None`: the one there was is still good.
    pub mesh: Option<NavMesh>,
    pub again: Again,
    /// [`Register::news`] when it was looked at.
    pub news: u64,
}

/// A look at what there is to do, and some of it done.
pub(super) struct Job {
    pub mesh: Arc<NavMesh>,
    /// If they are not those of the mesh, it starts again from nothing.
    pub settings: NavMeshSettings,
    pub register: Arc<Mutex<Register>>,
    pub interests: Vec<Interest>,
    /// Somebody walks in this level, or asked for a way that goes where nobody is: all the world
    /// has to be known.
    pub everywhere: bool,
    pub now: f32,
    pub patience: Patience,
}

/// The squares to make, for the threads that make them.
struct Queue {
    todo: Vec<IVec2>,
    next: AtomicUsize,
    until: Instant,
    register: Arc<Mutex<Register>>,
    settings: NavMeshSettings,
}

type Made = Vec<(IVec2, Option<(Outline, Ground)>)>;

impl Queue {
    fn make(&self) -> Made {
        let mut made = Vec::new();
        loop {
            // At least one each: a slow machine goes on too.
            if !made.is_empty() && Instant::now() >= self.until {
                return made;
            }
            let Some(at) = self.todo.get(self.next.fetch_add(1, Ordering::Relaxed)).copied() else { return made };
            let shapes = self.register.lock().unwrap_or_else(PoisonError::into_inner).take(at);
            made.push((at, (!shapes.is_empty()).then(|| tile::build(at, &shapes, &self.settings))));
        }
    }
}

impl Job {
    pub fn start(self) -> Task<Done> {
        AsyncComputeTaskPool::get().spawn(self.run())
    }

    async fn run(self) -> Done {
        let started = Instant::now();
        let same = self.mesh.settings.makes_the_same_as(&self.settings);
        let old = if same { self.mesh.clone() } else { Arc::new(NavMesh::empty(self.settings.clone())) };
        // How many squares can have their ground.
        let most = ((self.settings.memory_mb.max(16) as usize) << 20) / tile::usual_bytes();
        let near: HashSet<IVec2> = self.interests.iter().map(|interest| old.square_of(interest.from)).collect();
        let within = |at: IVec2, squares: i32| near.iter().any(|other| (*other - at).abs().max_element() <= squares);
        // Those with their ground, the nearest to somebody first if they are too many.
        let nearest = |squares: HashSet<IVec2>| {
            let far = |at: IVec2| near.iter().map(|other| (*other - at).length_squared()).min().unwrap_or(0);
            let mut squares: Vec<_> = squares.into_iter().map(|at| (far(at), at.y, at.x)).collect();
            squares.sort_unstable();
            squares.into_iter().map(|(_, y, x)| IVec2::new(x, y))
        };
        let wanted: HashSet<IVec2> = nearest(near.iter().flat_map(|at| around(*at, NEAR)).collect()).take(most * 3 / 4).collect();

        let mut todo = Vec::new();
        let (small, waiting, news) = {
            let mut register = self.register.lock().unwrap_or_else(PoisonError::into_inner);
            register.take_all_changed(old.squares(), self.now, self.patience);
            let small = register.squares().count().max(old.count()) <= most;
            let mut ready = 0;
            todo.extend(register.ready(self.now, self.patience, |at| old.has(at)).inspect(|_| ready += 1).filter(|at| small || self.everywhere || old.has(*at) || within(*at, HOLD)));
            let waiting = register.changes() > ready;
            // What stands everywhere is in no list of squares, and in a large world the ground
            // that was let go is made again when somebody comes back.
            let mut look = |at: IVec2, ground: bool| {
                let missing = if ground { !old.has_ground(at) } else { !old.has(at) };
                if missing && register.has(at) {
                    todo.push(at);
                }
            };
            wanted.iter().for_each(|at| look(*at, true));
            if register.is_somewhere_endless() {
                for interest in &self.interests {
                    let steps = (interest.from.distance(interest.to) / old.length()).min(256.0) as usize;
                    for step in 0..=steps {
                        let at = interest.from.lerp(interest.to, step as f32 / steps.max(1) as f32);
                        around(old.square_of(at), 1).for_each(|at| look(at, false));
                    }
                }
            }
            (small, waiting, register.news())
        };
        let calm = if waiting { Again::Soon } else { Again::WhenSomethingChanges };

        // The nearest to somebody, or to where they go, first.
        let distance = |at: IVec2| {
            let middle = (at.as_vec2() + 0.5) * old.length();
            self.interests.iter().map(|interest| interest.distance_squared(middle)).fold(f32::MAX, f32::min)
        };
        todo.sort_unstable_by_key(|at| (at.y, at.x));
        todo.dedup();
        let mut todo: Vec<(f32, IVec2)> = todo.into_iter().map(|at| (distance(at), at)).collect();
        let more = todo.len() > BATCH;
        if more {
            todo.select_nth_unstable_by(BATCH, |a, b| a.0.total_cmp(&b.0));
            todo.truncate(BATCH);
        }
        todo.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        if todo.is_empty() && same {
            return Done { mesh: None, again: calm, news };
        }

        let pool = AsyncComputeTaskPool::get();
        let count = todo.len();
        let queue = Arc::new(Queue {
            todo: todo.into_iter().map(|(_, at)| at).collect(),
            next: AtomicUsize::new(0),
            until: started + AT_ONCE,
            register: self.register.clone(),
            settings: self.settings.clone(),
        });
        // Not all the threads: who loads the world needs them too.
        let threads = (pool.thread_num() / 2).clamp(1, 3);
        let one_more = |_| {
            let queue = queue.clone();
            pool.spawn(async move { queue.make() })
        };
        let others: Vec<_> = (1..threads).map(one_more).collect();
        let mut made = queue.make();
        for other in others {
            made.extend(other.await);
        }
        let again = if more || made.len() < count { Again::Now } else { calm };

        // Which grounds stay: those of who is there, and what is just outside as long as there is
        // room, for who goes back and forth.
        let hold: Option<HashSet<IVec2>> = (!small).then(|| {
            let there = old.squares().filter(|at| old.has_ground(*at)).chain(made.iter().map(|(at, _)| *at));
            let outside = there.filter(|at| within(*at, HOLD) && !wanted.contains(at)).collect();
            wanted.iter().copied().chain(nearest(outside).take(most - wanted.len())).collect()
        });
        let mut mesh = old.with(made, |at| hold.as_ref().is_none_or(|hold| hold.contains(&at)));
        mesh.build_ms = started.elapsed().as_secs_f32() * 1000.0;
        // Counted here and not by who asks: in a large world it takes a while.
        if again != Again::Now || mesh.count() <= 1024 {
            mesh.region_count();
        }
        Done { mesh: Some(mesh), again, news }
    }
}

/// The squares around one, itself included.
fn around(at: IVec2, squares: i32) -> impl Iterator<Item = IVec2> {
    (-squares..=squares).flat_map(move |y| (-squares..=squares).map(move |x| at + IVec2::new(x, y)))
}

impl NavMeshSettings {
    /// The rest of the settings does not change where one can walk.
    fn makes_the_same_as(&self, other: &Self) -> bool {
        let of = |settings: &Self| Self { auto_rebuild: true, debug_draw: false, memory_mb: 0, ..settings.clone() };
        of(self) == of(other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Affine3A;
    use oxide_physics::Heightfield;

    fn chunk(x: f32, bump: f32) -> NavShape {
        let samples = UVec2::splat(17);
        let heights = (0..17 * 17).map(|i| if i == 8 * 17 + 8 { bump } else { ((i % 17) as f32 - 8.0).abs() * 0.05 }).collect();
        let field = Arc::new(Heightfield { samples, heights, extent: Vec2::splat(16.0) });
        NavShape::heightfield(field, Affine3A::from_translation(Vec3::new(x, 0.0, 0.0))).unwrap()
    }

    fn block(center: Vec3, half: Vec3) -> NavShape {
        NavShape::Box { center, rotation: Quat::IDENTITY, half }
    }

    fn pools() {
        ComputeTaskPool::get_or_init(Default::default);
        AsyncComputeTaskPool::get_or_init(Default::default);
    }

    fn job(mesh: &Arc<NavMesh>, register: &Arc<Mutex<Register>>, interests: &[Interest], everywhere: bool) -> Job {
        Job {
            mesh: mesh.clone(),
            settings: mesh.settings.clone(),
            register: register.clone(),
            interests: interests.to_vec(),
            everywhere,
            now: 100.0,
            patience: Patience { calm: 0.25, longest: 2.0, longest_first: 0.5 },
        }
    }

    /// Goes on until there is nothing to do.
    fn work(mesh: &mut Arc<NavMesh>, register: &Arc<Mutex<Register>>, interests: &[Interest], everywhere: bool) -> usize {
        let mut looks = 0;
        loop {
            let done = bevy::tasks::block_on(job(mesh, register, interests, everywhere).run());
            looks += 1;
            if let Some(new) = done.mesh {
                *mesh = Arc::new(new);
            }
            if done.again != Again::Now {
                return looks;
            }
        }
    }

    /// Pieces of terrain that meet, whatever square they are in, are one ground.
    #[test]
    fn the_ground_has_no_seams() {
        pools();
        let settings = NavMeshSettings::default();
        let wall = block(Vec3::new(4.0, 0.0, 1.0), Vec3::new(0.2, 5.0, 2.0));
        let geometry = NavGeometry { shapes: vec![chunk(0.0, 0.4), chunk(16.0, 0.4), chunk(32.0, 0.4), wall] };
        let mesh = build(&geometry, &settings);
        assert!(mesh.count() == 6 && mesh.walkable_nodes() > 8000 && mesh.region_count() == 1, "{} {}", mesh.walkable_nodes(), mesh.region_count());
        let path = mesh.find_path(Vec3::new(-6.0, 6.0, 0.0), Vec3::new(38.0, -6.0, 0.0)).expect("a path");
        assert!(path.len() <= 5, "{path:?}");
    }

    #[test]
    fn a_change_makes_only_its_squares_again() {
        pools();
        let register = Arc::new(Mutex::new(Register::default()));
        let mut mesh = Arc::new(NavMesh::empty(NavMeshSettings::default()));
        let entity = |index| Entity::from_raw_u32(index).unwrap();
        {
            let mut register = register.lock().unwrap();
            register.set_up(&mesh.settings, 0.0);
            register.set(entity(1), block(Vec3::new(64.0, 64.0, -0.5), Vec3::new(62.0, 62.0, 0.5)), 0.0);
            register.set(entity(2), block(Vec3::new(50.0, 16.0, 1.0), Vec3::ONE), 0.0);
        }
        work(&mut mesh, &register, &[], false);
        assert_eq!((mesh.count(), mesh.region_count()), (16, 2), "the floor and the top of the block");
        let part = |x: f32, z: f32| mesh.nearest_node(Vec3::new(x, 16.0, z), 1.0).map(|node| (node.square, mesh.region(node))).unwrap();
        assert_eq!((mesh.is_joined(part(8.0, 0.0), part(100.0, 0.0)), mesh.is_joined(part(8.0, 0.0), part(50.0, 2.0))), (Some(true), Some(false)));
        assert!(!mesh.is_on_mesh(Vec3::new(50.0, 16.0, 0.0)));
        let made = |mesh: &NavMesh| mesh.squares().map(|at| ((at.x, at.y), mesh.made(at).unwrap())).collect::<std::collections::BTreeMap<_, _>>();
        let before = made(&mesh);
        register.lock().unwrap().set(entity(2), block(Vec3::new(80.0, 16.0, 1.0), Vec3::ONE), 50.0);
        work(&mut mesh, &register, &[], false);
        assert!(mesh.is_on_mesh(Vec3::new(50.0, 16.0, 0.0)) && !mesh.is_on_mesh(Vec3::new(80.0, 16.0, 0.0)));
        let after = made(&mesh);
        let changed: Vec<_> = before.iter().zip(&after).filter(|(old, new)| old != new).map(|(old, _)| *old.0).collect();
        assert_eq!(changed, [(1, 0), (2, 0)]);
        // It goes away with all there was.
        let mut taken = register.lock().unwrap();
        taken.remove(entity(1), 60.0);
        taken.remove(entity(2), 60.0);
        drop(taken);
        work(&mut mesh, &register, &[], false);
        assert_eq!((mesh.count(), mesh.walkable_nodes()), (0, 0));
    }

    /// In a world too large for the memory it has, only who walks has the ground under them:
    /// of the rest it is known how it joins, and that is enough to find a way.
    #[test]
    fn a_large_world_is_known_in_detail_only_near_who_walks() {
        pools();
        let register = Arc::new(Mutex::new(Register::default()));
        let settings = NavMeshSettings { cell_size: 0.5, memory_mb: 16, ..default() };
        let mut mesh = Arc::new(NavMesh::empty(settings));
        {
            let mut register = register.lock().unwrap();
            register.set_up(&mesh.settings, 0.0);
            // Two kilometres by 256 metres, with a wall across it that leaves a passage at an end.
            register.set(Entity::from_raw_u32(1).unwrap(), block(Vec3::new(1024.0, 128.0, -0.5), Vec3::new(1022.0, 126.0, 0.5)), 0.0);
            register.set(Entity::from_raw_u32(2).unwrap(), block(Vec3::new(1000.0, 120.0, 1.0), Vec3::new(1.0, 118.0, 2.0)), 0.0);
        }
        let (from, to) = (Vec3::new(20.0, 20.0, 0.0), Vec3::new(2000.0, 20.0, 0.0));
        let here = [Interest { from: from.xy(), to: from.xy() }];
        work(&mut mesh, &register, &here, false);
        assert!(mesh.count() < 30 && mesh.detailed() == mesh.count(), "nobody asked for the rest: {}", mesh.count());
        assert!(mesh.find_path(from, to).is_none());
        work(&mut mesh, &register, &[Interest { from: from.xy(), to: to.xy() }], true);
        assert_eq!(mesh.count(), 32 * 4);
        assert!(mesh.detailed() < 40, "{} grounds", mesh.detailed());
        let start = mesh.start_of(from, |_| true).expect("it is on the ground");
        let route = mesh.find_route(from, start, to).expect("a way of two kilometres");
        assert!(route.sure >= 2 && route.sure < route.points.len(), "{} of {}", route.sure, route.points.len());
        assert!(route.points.iter().any(|point| (point.x - 1000.0).abs() < 100.0 && point.y > 180.0), "by the end of the wall: {:?}", route.points);
        assert_eq!(route.points.last().unwrap().xy(), to.xy());
        // Somewhere else the ground comes back, and here it is let go.
        let there = [Interest { from: to.xy(), to: to.xy() }];
        work(&mut mesh, &register, &there, true);
        assert!(!mesh.has_ground(IVec2::ZERO) && mesh.has_ground(mesh.square_of(to.xy())) && mesh.count() == 32 * 4);
    }

    #[test]
    fn polygons_follow_the_hills() {
        pools();
        // Waves along x and along y: one straight strip per row would cut them.
        let n = 65;
        let heights = (0..n * n).map(|i| ((i % n) as f32 * 0.15).sin() * 1.5 + ((i / n) as f32 * 0.1).cos()).collect();
        let field = Arc::new(Heightfield { samples: UVec2::splat(n as u32), heights, extent: Vec2::splat(64.0) });
        let geometry = NavGeometry { shapes: vec![NavShape::heightfield(field.clone(), Affine3A::IDENTITY).unwrap()] };
        let mesh = build(&geometry, &NavMeshSettings::default());
        assert!(mesh.polygons().count() > 0);
        let mut worst = 0.0f32;
        for polygon in mesh.polygons() {
            let [a, b, c, d] = polygon.corners;
            // The midpoints of the edges: the debug draw only draws the borders.
            for p in [(a + b) / 2.0, (b + c) / 2.0, (c + d) / 2.0, (d + a) / 2.0] {
                let Some((ground, _)) = field.sample(p.xy()) else { continue };
                worst = worst.max((p.z - ground).abs());
            }
        }
        // Tolerance plus half a cell of slope: the corners sit at the centre of the cells.
        assert!(worst < 0.4, "the drawing lifts off the terrain by {worst} m");
        assert!(mesh.polygons().count() < mesh.walkable_nodes() / 4, "{} polygons", mesh.polygons().count());
    }
}
