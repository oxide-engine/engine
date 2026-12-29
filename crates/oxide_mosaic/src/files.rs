//! Which file of a level every object is written in, and which files a save has to write.
//!
//! A level in tiles is a file with what belongs to the whole of it (the sun, the sky, the
//! terrain, who starts where) and a file for each square of the world that has something in
//! it. An object is in the tile where the one at the top of its hierarchy stands: what hangs
//! from it is always written with it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::grid::Tile;
use crate::index::{self, Index};
use crate::text::{self, Block, Error};

/// How a level is cut in files.
#[derive(Clone, Copy)]
pub struct Layout<'a> {
    /// The side of a tile, in metres. `None`: all in one file.
    pub side: Option<f32>,
    pub whole: Whole<'a>,
}

/// What belongs to the whole level, and not to a place in it.
#[derive(Clone, Copy)]
pub struct Whole<'a> {
    /// Whether what has a component of this type does.
    pub component: &'a dyn Fn(&str) -> bool,
    /// Whether an instance of this actor does, for what the actor is made of.
    pub actor: &'a dyn Fn(&str) -> bool,
}

/// What changed since the files were written.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    /// The new text of an object, new or not.
    pub written: Vec<(u64, String)>,
    pub removed: Vec<u64>,
}

/// What is to be done with the files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Files {
    /// `None` is the file of the level itself.
    pub write: Vec<(Option<Tile>, Arc<str>)>,
    pub delete: Vec<Tile>,
}

impl Index {
    /// The file an object at the top of a hierarchy goes in, with all that hangs from it.
    pub fn file_of(&self, root: u64, layout: &Layout<'_>) -> Option<Tile> {
        let side = layout.side?;
        if self.whole_because(root, &layout.whole).is_some() {
            return None;
        }
        self.get(root).map(|root| Tile::at([root.place.translation[0], root.place.translation[1]], side))
    }

    /// The object, of those that hang from `root`, and the type of the component or the actor
    /// for which the hierarchy belongs to the whole level.
    pub fn whole_because(&self, root: u64, whole: &Whole<'_>) -> Option<(u64, &str)> {
        self.with_descendants(root).into_iter().find_map(|number| {
            let object = self.get(number)?;
            let actor = object.actor.map(|actor| self.word(actor)).filter(|actor| (whole.actor)(actor));
            actor.or_else(|| self.types(object).iter().find(|path| (whole.component)(path)).map(|path| &**path)).map(|because| (number, because))
        })
    }

    /// Takes in what changed and says which files are different from before. `all`: the level
    /// was cut in another way, and every object may have to go elsewhere.
    ///
    /// An object that did not change goes back letter by letter.
    pub fn change(&mut self, changes: Changes, layout: &Layout<'_>, all: bool) -> Result<Files, Error> {
        let Changes { written, removed } = changes;
        // First what can go wrong: after an error everything is as it was.
        let mut read = Vec::with_capacity(written.len());
        for (number, body) in &written {
            read.push(index::read(body, &Block { number: *number, body })?);
        }
        let mut dirty = BTreeSet::new();
        // The hierarchies whose place has to be looked at again.
        let mut roots = HashSet::new();
        for number in removed.iter().chain(written.iter().map(|(number, _)| number)) {
            if let Some(object) = self.get(*number) {
                dirty.insert(object.tile);
                roots.insert(self.root_of(*number));
            }
        }
        for number in &removed {
            self.take(*number);
        }
        let mut new = HashSet::new();
        for read in read {
            let was = self.take(read.number);
            if was.is_none() {
                new.insert(read.number);
            }
            self.put(read, was.and_then(|object| object.tile));
        }
        let mut bodies: HashMap<u64, String> = written.into_iter().collect();
        roots.extend(bodies.keys().map(|number| self.root_of(*number)));
        if all {
            roots = self.roots().map(|object| object.number).collect();
        }
        dirty.insert(None);
        for root in roots {
            let to = self.file_of(root, layout);
            for number in self.with_descendants(root) {
                let Some(object) = self.get(number) else { continue };
                if object.tile == to && !new.contains(&number) {
                    continue;
                }
                if !bodies.contains_key(&number) {
                    bodies.insert(number, self.body(object).to_owned());
                }
                dirty.extend([object.tile, to]);
                if let Some(object) = self.objects.get_mut(&number) {
                    object.tile = to;
                }
            }
        }

        let mut members: BTreeMap<Option<Tile>, Vec<u64>> = dirty.iter().map(|tile| (*tile, self.members(*tile).to_vec())).collect();
        for number in bodies.keys() {
            let tile = self.get(*number).and_then(|object| object.tile);
            members.entry(tile).or_default().push(*number);
        }
        let mut files = Files::default();
        let mut texts = Vec::new();
        for (tile, mut numbers) in members {
            numbers.retain(|number| self.get(*number).is_some_and(|object| object.tile == tile));
            numbers.sort_unstable();
            numbers.dedup();
            let old = self.text(tile).cloned();
            if numbers.is_empty() && tile.is_some() {
                if old.is_some() {
                    texts.push((tile, None, numbers));
                    files.delete.extend(tile);
                }
                continue;
            }
            let resources = old.as_deref().and_then(|text| text::split(text).ok().map(|level| level.resources.to_owned()));
            let body = |number: &u64| {
                let kept = || self.get(*number).map_or("", |object| self.body(object));
                (*number, bodies.get(number).map_or_else(kept, String::as_str))
            };
            let text: Arc<str> = text::join(resources.as_deref().unwrap_or("{}"), numbers.iter().map(body)).into();
            if old.as_ref() != Some(&text) {
                files.write.push((tile, text.clone()));
            }
            texts.push((tile, Some(text), numbers));
        }
        // All out before any goes back: a number is in one file at a time.
        for (tile, _, numbers) in &texts {
            for number in numbers {
                self.take(*number);
            }
            self.remove(*tile);
        }
        for (tile, text, _) in texts {
            if let Some(text) = text {
                self.set(tile, text)?;
            }
        }
        Ok(files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{NAME, PARENT, TRANSFORM};

    const SUN: &str = "bevy_light::directional_light::DirectionalLight";

    fn body(name: &str, at: [f32; 2], more: &str) -> String {
        let [x, y] = at;
        format!("(\n      components: {{\n        \"{NAME}\": {name:?},\n        \"{TRANSFORM}\": (translation: ({x:?}, {y:?}, 0.0)),\n{more}      }},\n    )")
    }

    fn child(name: &str, of: u64) -> String {
        body(name, [1.0, 0.0], &format!("        \"{PARENT}\": ({of}),\n"))
    }

    const WHOLE: Whole<'static> = Whole { component: &whole, actor: &|actor| actor == "Player" };

    fn whole(path: &str) -> bool {
        path == SUN
    }

    fn tiles() -> Layout<'static> {
        Layout { side: Some(256.0), whole: WHOLE }
    }

    fn written(objects: &[(u64, String)]) -> Changes {
        Changes { written: objects.to_vec(), removed: Vec::new() }
    }

    /// A town over two tiles, with the sun.
    fn town() -> (Index, Files) {
        let mut index = Index::default();
        index.set(None, text::join("{}", []).into()).unwrap();
        let sun = body("Sun", [9000.0, 0.0], &format!("        \"{SUN}\": (),\n"));
        let files = index
            .change(written(&[(1, sun), (2, body("House", [10.0, 10.0], "")), (3, child("Door", 2)), (4, body("Barn", [300.0, 10.0], "")), (5, body("Well", [12.0, 40.0], ""))]), &tiles(), false)
            .unwrap();
        (index, files)
    }

    fn names(files: &Files) -> Vec<Option<(i32, i32)>> {
        files.write.iter().map(|(tile, _)| tile.map(|tile| (tile.x, tile.y))).collect()
    }

    #[test]
    fn what_is_of_the_whole_level_stays_in_its_file() {
        let (index, files) = town();
        assert_eq!(names(&files), [None, Some((0, 0)), Some((1, 0))]);
        assert_eq!(index.members(None), [1]);
        assert_eq!(index.members(Some(Tile { x: 0, y: 0 })), [2, 3, 5], "the door with its house");
        assert_eq!(index.whole_because(1, &WHOLE), Some((1, SUN)));
        assert_eq!(index.whole_because(2, &WHOLE), None);
    }

    #[test]
    fn a_change_writes_the_file_it_is_in_and_no_other() {
        let (mut index, _) = town();
        let before = index.text(Some(Tile { x: 0, y: 0 })).unwrap().clone();
        let files = index.change(written(&[(5, body("Old Well", [12.0, 40.0], ""))]), &tiles(), false).unwrap();
        assert_eq!(names(&files), [Some((0, 0))]);
        let changed: Vec<(&str, &str)> = before.lines().zip(files.write[0].1.lines()).filter(|(a, b)| a != b).collect();
        assert_eq!(changed.len(), 1, "one line: {changed:?}");
        let again = index.change(written(&[(5, body("Old Well", [12.0, 40.0], ""))]), &tiles(), false).unwrap();
        assert_eq!(again, Files::default(), "the same text is not written twice");
    }

    #[test]
    fn an_actor_belongs_to_the_level_for_what_is_in_it() {
        let (mut index, _) = town();
        let actor = |name: &str| format!("        \"{}\": (actor: {name:?}, changes: []),\n", crate::index::ACTOR);
        let objects = [(11, body("Anna", [600.0, 0.0], &actor("Player"))), (12, body("Lamp", [600.0, 0.0], &actor("Lamp")))];
        index.change(written(&objects), &tiles(), false).unwrap();
        assert_eq!(index.whole_because(11, &WHOLE), Some((11, "Player")));
        assert_eq!([11, 12].map(|number| index.get(number).unwrap().tile.is_some()), [false, true]);
    }

    #[test]
    fn a_hierarchy_moves_whole() {
        let (mut index, _) = town();
        let files = index.change(written(&[(2, body("House", [310.0, 10.0], ""))]), &tiles(), false).unwrap();
        assert_eq!(names(&files), [Some((0, 0)), Some((1, 0))]);
        assert_eq!(index.members(Some(Tile { x: 1, y: 0 })), [2, 3, 4]);
        assert!(index.body(index.get(3).unwrap()).contains("Door"));
        // The last one leaves: the file goes. What it leaves is a file less, not an empty one.
        let files = index.change(written(&[(5, body("Well", [600.0, 40.0], ""))]), &tiles(), false).unwrap();
        assert_eq!((names(&files), files.delete), (vec![Some((2, 0))], vec![Tile { x: 0, y: 0 }]));
    }

    #[test]
    fn a_child_that_leaves_and_one_that_belongs_to_the_whole_level() {
        let (mut index, _) = town();
        index.change(written(&[(3, body("Door", [700.0, 0.0], ""))]), &tiles(), false).unwrap();
        assert_eq!(index.members(Some(Tile { x: 2, y: 0 })), [3], "on its own it is where it stands");
        // The sun hung from the well: the well is always there.
        let sun = format!("{}        \"{SUN}\": (),\n", format_args!("        \"{PARENT}\": (5),\n"));
        index.change(written(&[(1, body("Sun", [0.0, 0.0], &sun))]), &tiles(), false).unwrap();
        assert_eq!(index.members(None), [1, 5]);
        let files = index.change(Changes { removed: vec![1], ..Changes::default() }, &tiles(), false).unwrap();
        assert_eq!(names(&files), [None, Some((0, 0))]);
        assert_eq!((index.members(None), index.members(Some(Tile { x: 0, y: 0 }))), (&[][..], &[2, 5][..]));
        assert!(index.get(1).is_none());
    }

    #[test]
    fn a_level_is_cut_and_put_together_again() {
        let (mut index, _) = town();
        let whole_text = |index: &mut Index, side: Option<f32>| index.change(Changes::default(), &Layout { side, whole: WHOLE }, true).unwrap();
        let one = whole_text(&mut index, None);
        assert_eq!((names(&one), one.delete.len()), (vec![None], 2));
        assert_eq!(index.members(None), [1, 2, 3, 4, 5]);
        let small = whole_text(&mut index, Some(32.0));
        assert_eq!(small.write.len(), 4, "{:?}", names(&small));
        whole_text(&mut index, None);
        assert_eq!(index.text(None), Some(&one.write[0].1), "letter by letter");
    }

    #[test]
    fn a_text_that_cannot_be_read_changes_nothing() {
        let (mut index, _) = town();
        let before = index.text(Some(Tile { x: 0, y: 0 })).unwrap().clone();
        assert!(index.change(Changes { written: vec![(2, "(components: {".into())], removed: vec![5] }, &tiles(), false).is_err());
        assert_eq!((index.len(), index.text(Some(Tile { x: 0, y: 0 }))), (5, Some(&before)));
    }
}
