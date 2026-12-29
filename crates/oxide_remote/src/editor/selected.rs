//! What is selected.

use std::ops::Deref;

use bevy::ecs::entity::EntityHashSet;
use bevy::prelude::*;

/// The selected objects, in the order in which they were selected; the last one is the main one.
/// Every tool of the viewport asks of every object whether it is one of them: that takes as long
/// when a whole large world is selected as when one object is.
#[derive(Clone, Default, Debug)]
pub struct Selected {
    list: Vec<Entity>,
    all: EntityHashSet,
}

impl Selected {
    pub fn contains(&self, entity: &Entity) -> bool {
        self.all.contains(entity)
    }
}

impl From<Vec<Entity>> for Selected {
    fn from(list: Vec<Entity>) -> Self {
        Self { all: list.iter().copied().collect(), list }
    }
}

impl Deref for Selected {
    type Target = [Entity];

    fn deref(&self) -> &[Entity] {
        &self.list
    }
}

impl<'a> IntoIterator for &'a Selected {
    type Item = &'a Entity;
    type IntoIter = std::slice::Iter<'a, Entity>;

    fn into_iter(self) -> Self::IntoIter {
        self.list.iter()
    }
}

impl AsRef<[Entity]> for Selected {
    fn as_ref(&self) -> &[Entity] {
        &self.list
    }
}

impl<T: AsRef<[Entity]>> PartialEq<T> for Selected {
    fn eq(&self, other: &T) -> bool {
        *self.list == *other.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_a_list_that_knows_at_once_what_is_in_it() {
        let mut world = World::new();
        let [a, b, c] = [(); 3].map(|()| world.spawn_empty().id());
        let selected = Selected::from(vec![b, a]);
        assert_eq!(selected, [b, a]);
        assert_eq!(selected.last(), Some(&a), "the main one");
        assert!(selected.contains(&b) && !selected.contains(&c));
    }
}
