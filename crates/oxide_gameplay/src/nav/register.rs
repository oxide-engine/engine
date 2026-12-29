//! What stands still in the level, and which squares of the navmesh it reaches: the main
//! thread writes here what changes, and who makes the squares reads it a square at a time.
//!
//! An object that is not loaded any more stays here as it was ([`crate::nav::NotLoaded`]): the
//! ground is the same whether somebody is near or not, so a square does not have to be made
//! again when its cell comes back, and a way goes through where nothing is loaded.

use std::sync::Arc;

use bevy::ecs::entity::EntityHashMap;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use super::NavMeshSettings;
use super::shape::NavShape;
use super::tile;

/// A shape that reaches more squares than this is not written in each of them: the floor of a
/// whole world is one box.
const EVERYWHERE: i32 = 4096;

/// The squares a shape reaches, from the first to the last along both axes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reach {
    first: IVec2,
    last: IVec2,
}

impl Reach {
    fn count(&self) -> i64 {
        let size = (self.last - self.first + 1).as_i64vec2();
        size.x * size.y
    }

    fn holds(&self, at: IVec2) -> bool {
        at.cmpge(self.first).all() && at.cmple(self.last).all()
    }

    fn squares(self) -> impl Iterator<Item = IVec2> {
        (self.first.y..=self.last.y).flat_map(move |y| (self.first.x..=self.last.x).map(move |x| IVec2::new(x, y)))
    }
}

struct Known {
    shape: Arc<NavShape>,
    reach: Reach,
}

/// When a square changed the first time and the last one, since it was made (real time, s).
#[derive(Clone, Copy, Debug)]
struct Changed {
    first: f32,
    last: f32,
}

#[derive(Default)]
pub(super) struct Register {
    /// The side of a square, and how far around it a shape matters to it, in metres.
    length: f32,
    margin: f32,
    shapes: EntityHashMap<Known>,
    squares: HashMap<IVec2, Vec<Entity>>,
    everywhere: Vec<Entity>,
    changed: HashMap<IVec2, Changed>,
    /// What reaches everywhere changed: the squares that were made, whichever they are, are old.
    all_changed: Option<Changed>,
    /// How many times something changed.
    news: u64,
}

/// How long who makes the squares waits before one that changes.
#[derive(Clone, Copy, Debug)]
pub(super) struct Patience {
    /// Since the last change.
    pub calm: f32,
    /// Since the first one, for a square that is there and for one that was never made.
    pub longest: f32,
    pub longest_first: f32,
}

impl Register {
    /// The size of the squares follows the settings; everything has to be made again.
    pub fn set_up(&mut self, settings: &NavMeshSettings, now: f32) {
        (self.length, self.margin) = (tile::length(settings), tile::margin(settings));
        self.squares.clear();
        self.everywhere.clear();
        self.changed.clear();
        let shapes: Vec<(Entity, Known)> = self.shapes.drain().collect();
        for (entity, known) in shapes {
            self.put(entity, known.shape, now);
        }
    }

    fn reach(&self, shape: &NavShape) -> Reach {
        let (low, high) = shape.aabb();
        // Far beyond any world: numbers that are no place.
        let square = |at: Vec2| (at / self.length).floor().clamp(Vec2::splat(-1e6), Vec2::splat(1e6)).as_ivec2();
        Reach { first: square(low.xy() - self.margin), last: square(high.xy() + self.margin) }
    }

    /// `entity` stands there with this shape. Returns whether that is news.
    pub fn set(&mut self, entity: Entity, shape: NavShape, now: f32) -> bool {
        if self.shapes.get(&entity).is_some_and(|known| known.shape.is_like(&shape)) {
            return false;
        }
        self.remove(entity, now);
        self.put(entity, Arc::new(shape), now);
        true
    }

    fn put(&mut self, entity: Entity, shape: Arc<NavShape>, now: f32) {
        let reach = self.reach(&shape);
        if reach.count() > i64::from(EVERYWHERE) {
            self.everywhere.push(entity);
        } else {
            for at in reach.squares() {
                self.squares.entry(at).or_default().push(entity);
            }
        }
        self.shapes.insert(entity, Known { shape, reach });
        self.touch(reach, now);
    }

    /// `entity` is not there any more. Returns whether it was.
    pub fn remove(&mut self, entity: Entity, now: f32) -> bool {
        let Some(known) = self.shapes.remove(&entity) else { return false };
        if known.reach.count() > i64::from(EVERYWHERE) {
            self.everywhere.retain(|other| *other != entity);
        } else {
            for at in known.reach.squares() {
                if let Some(square) = self.squares.get_mut(&at) {
                    if let Some(index) = square.iter().position(|other| *other == entity) {
                        square.swap_remove(index);
                    }
                    if square.is_empty() {
                        self.squares.remove(&at);
                    }
                }
            }
        }
        self.touch(known.reach, now);
        true
    }

    fn touch(&mut self, reach: Reach, now: f32) {
        self.news += 1;
        let again = |changed: &mut Changed| changed.last = now;
        if reach.count() > i64::from(EVERYWHERE) {
            self.all_changed.get_or_insert(Changed { first: now, last: now }).last = now;
            return;
        }
        for at in reach.squares() {
            self.changed.entry(at).and_modify(again).or_insert(Changed { first: now, last: now });
        }
    }

    pub fn knows(&self, entity: Entity) -> bool {
        self.shapes.contains_key(&entity)
    }

    pub fn len(&self) -> usize {
        self.shapes.len()
    }

    /// How many squares are to be made again, now or in a moment.
    pub fn changes(&self) -> usize {
        self.changed.len() + usize::from(self.all_changed.is_some())
    }

    /// A number that is another when something has changed.
    pub fn news(&self) -> u64 {
        self.news
    }

    /// Whether something reaches more squares than it is worth writing it in.
    pub fn is_somewhere_endless(&self) -> bool {
        !self.everywhere.is_empty()
    }

    /// What changed does not wait for calm any more.
    pub fn hurry(&mut self) {
        self.news += 1;
        self.changed.values_mut().chain(&mut self.all_changed).for_each(|changed| (changed.first, changed.last) = (f32::MIN, f32::MIN));
    }

    /// Whether something stands in a square or near it.
    pub fn has(&self, at: IVec2) -> bool {
        self.squares.contains_key(&at) || self.everywhere.iter().any(|entity| self.shapes[entity].reach.holds(at))
    }

    /// The squares with something in them, but for what is everywhere.
    pub fn squares(&self) -> impl Iterator<Item = IVec2> + '_ {
        self.squares.keys().copied()
    }

    /// What is everywhere changed, some time ago: every square is as if it had changed.
    pub fn take_all_changed(&mut self, made: impl Iterator<Item = IVec2>, now: f32, patience: Patience) {
        let Some(changed) = self.all_changed else { return };
        if now - changed.last >= patience.calm || now - changed.first >= patience.longest {
            self.all_changed = None;
            for at in made {
                self.changed.entry(at).or_insert(changed);
            }
        }
    }

    /// The squares that changed and have been waited for long enough.
    pub fn ready(&self, now: f32, patience: Patience, made: impl Fn(IVec2) -> bool) -> impl Iterator<Item = IVec2> {
        let ready = move |(at, changed): &(&IVec2, &Changed)| {
            let longest = if made(**at) { patience.longest } else { patience.longest_first };
            now - changed.last >= patience.calm || now - changed.first >= longest
        };
        self.changed.iter().filter(ready).map(|(at, _)| *at)
    }

    /// The shapes a square is made from, which from now on is not to be made again.
    pub fn take(&mut self, at: IVec2) -> Vec<Arc<NavShape>> {
        self.changed.remove(&at);
        let here = self.squares.get(&at).map_or(&[][..], Vec::as_slice);
        let everywhere = self.everywhere.iter().filter(|entity| self.shapes[*entity].reach.holds(at));
        here.iter().chain(everywhere).map(|entity| self.shapes[entity].shape.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::platform::collections::HashSet;

    const PATIENCE: Patience = Patience { calm: 0.25, longest: 2.0, longest_first: 0.5 };

    fn block(center: Vec3, half: f32) -> NavShape {
        NavShape::Box { center, rotation: Quat::IDENTITY, half: Vec3::splat(half) }
    }

    fn register() -> Register {
        let mut register = Register::default();
        register.set_up(&NavMeshSettings::default(), 0.0);
        register
    }

    #[test]
    fn a_change_touches_the_squares_it_leaves_and_those_it_enters() {
        let mut register = register();
        let [a, b] = [1, 2].map(|index| Entity::from_raw_u32(index).unwrap());
        assert!(register.set(a, block(Vec3::new(10.0, 10.0, 0.0), 1.0), 0.0));
        register.set(b, block(Vec3::new(32.0, 10.0, 0.0), 1.0), 0.0);
        let all = |register: &Register| register.ready(1.0, PATIENCE, |_| true).collect::<HashSet<_>>();
        assert_eq!(all(&register), HashSet::from_iter([IVec2::ZERO, IVec2::X]), "the second is on the border");
        assert_eq!((register.take(IVec2::ZERO).len(), register.take(IVec2::X).len()), (2, 1));
        assert_eq!(register.changes(), 0);
        // The same again, and the same said with other digits.
        assert!(!register.set(a, block(Vec3::new(10.0002, 10.0, 0.0), 1.0), 1.0) && register.changes() == 0);
        register.set(a, block(Vec3::new(10.0, 80.0, 0.0), 1.0), 1.0);
        assert_eq!(register.ready(2.0, PATIENCE, |_| true).collect::<HashSet<_>>(), HashSet::from_iter([IVec2::ZERO, IVec2::new(0, 2)]));
        assert!(register.remove(b, 1.0) && !register.remove(b, 1.0));
        assert!(!register.has(IVec2::X) && !register.has(IVec2::ZERO) && register.has(IVec2::new(0, 2)));
        assert!(register.take(IVec2::X).is_empty(), "nothing is left there: that too has to be known");
    }

    #[test]
    fn who_makes_the_squares_waits_for_calm_but_not_for_ever() {
        let mut register = register();
        let a = Entity::from_raw_u32(1).unwrap();
        for step in 0..10 {
            register.set(a, block(Vec3::new(10.0 + step as f32 * 0.1, 10.0, 0.0), 1.0), step as f32 * 0.1);
        }
        assert_eq!(register.ready(0.9, PATIENCE, |_| true).count(), 0, "somebody is dragging it");
        assert_eq!(register.ready(0.9, PATIENCE, |_| false).count(), 1, "nobody walks there without a first one");
        assert_eq!(register.ready(1.2, PATIENCE, |_| true).count(), 1);
        register.set(a, block(Vec3::new(20.0, 10.0, 0.0), 1.0), 5.0);
        register.hurry();
        assert_eq!(register.ready(5.0, PATIENCE, |_| true).count(), 1);
    }

    #[test]
    fn the_floor_of_a_world_is_everywhere() {
        let mut register = register();
        let [a, b] = [1, 2].map(|index| Entity::from_raw_u32(index).unwrap());
        register.set(a, block(Vec3::ZERO, 40_000.0), 0.0);
        register.set(b, block(Vec3::ZERO, 1.0), 0.0);
        assert!(register.has(IVec2::new(900, -900)) && !register.has(IVec2::new(1300, 0)));
        assert_eq!((register.take(IVec2::new(900, 0)).len(), register.take(IVec2::ZERO).len()), (1, 2));
        assert_eq!(register.squares().count(), 4);
        // It moves: the squares that were made are old.
        register.remove(a, 1.0);
        register.take_all_changed([IVec2::ZERO, IVec2::new(900, 0)].into_iter(), 1.1, PATIENCE);
        assert!(register.changes() > 3 && register.ready(1.1, PATIENCE, |_| true).count() == 3, "the four around the origin, but for the one that was made");
        register.take_all_changed([IVec2::ZERO, IVec2::new(900, 0)].into_iter(), 2.0, PATIENCE);
        assert!(register.ready(2.0, PATIENCE, |_| true).any(|at| at == IVec2::new(900, 0)));
    }
}
