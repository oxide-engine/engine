//! What is known of every object of a level without loading it: its number, its name, where it
//! is and what it is made of. It is read from the files, whose text stays as it is.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::grid::Tile;
use crate::text::{self, Error};

pub const NAME: &str = "bevy_ecs::name::Name";
pub const PARENT: &str = "bevy_ecs::hierarchy::ChildOf";
pub const TRANSFORM: &str = "bevy_transform::components::transform::Transform";
pub const MODEL: &str = "oxide_runtime::instances::AssetInstance";
pub const ACTOR: &str = "oxide_runtime::actors::Actor";
pub const FOLDER: &str = "oxide_runtime::folders::EditorFolder";
pub const SHAPE: &str = "oxide_runtime::primitives::Shape";
pub const COLLIDER: &str = "oxide_physics::components::Collider";
pub const BODY: &str = "oxide_physics::components::RigidBody";
pub const VISIBILITY: &str = "bevy_camera::visibility::Visibility";
/// The components that say what an object looks like: the first two draw it, the others are
/// about how.
pub const LOOK: [&str; 5] =
    [MODEL, SHAPE, "oxide_runtime::material::ModelMaterials", "oxide_runtime::primitives::BaseColor", "oxide_render::material_graph::runtime::GraphMaterial"];
/// The components with a size of their own, in metres.
const SIZED: [&str; 2] = [SHAPE, COLLIDER];

/// Position, rotation and scale, as they are written.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Place {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for Place {
    fn default() -> Self {
        Self { translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] }
    }
}

fn turn([x, y, z, w]: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = cross([x, y, z], v).map(|c| 2.0 * c);
    let u = cross([x, y, z], t);
    std::array::from_fn(|i| v[i] + w * t[i] + u[i])
}

impl Place {
    /// Where what is at `inner` in this place is.
    pub fn then(&self, inner: &Self) -> Self {
        let [ax, ay, az, aw] = self.rotation;
        let [bx, by, bz, bw] = inner.rotation;
        let moved = turn(self.rotation, std::array::from_fn(|i| inner.translation[i] * self.scale[i]));
        Self {
            translation: std::array::from_fn(|i| self.translation[i] + moved[i]),
            rotation: [
                aw * bx + ax * bw + ay * bz - az * by,
                aw * by - ax * bz + ay * bw + az * bx,
                aw * bz + ax * by - ay * bx + az * bw,
                aw * bw - ax * bx - ay * by - az * bz,
            ],
            scale: std::array::from_fn(|i| self.scale[i] * inner.scale[i]),
        }
    }

    pub fn largest_scale(&self) -> f32 {
        self.scale.iter().fold(0.0, |max: f32, s| max.max(s.abs()))
    }
}

/// An object of the level, loaded or not.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Object {
    pub number: u64,
    pub parent: Option<u64>,
    pub name: Option<Box<str>>,
    /// From its parent, as it is written.
    pub place: Place,
    /// Which list of [`Index::kinds`] its components are.
    pub kind: u32,
    /// The model (`AssetInstance`), as a place in [`Index::words`].
    pub model: Option<u32>,
    pub actor: Option<u32>,
    pub folder: Option<u32>,
    /// What it looks like: the text of an object that has only its components of [`LOOK`], as
    /// one of the words. Those that look the same have the same.
    pub look: Option<u32>,
    /// Whether it is seen, when it says so itself ([`VISIBILITY`]).
    pub shown: Option<bool>,
    /// The text of its collider, as one of the words.
    pub collider: Option<u32>,
    /// Whether its body moves, if it has one.
    pub moves: Option<bool>,
    /// How far from its origin it goes at most, for a shape and a collider (m, not scaled).
    pub size: f32,
    /// The file it is in: `None` for the level itself, which is always loaded.
    pub tile: Option<Tile>,
    /// Of a level that is ready to be played: which of its pieces has the text ([`crate::ready`]).
    pub piece: Option<u32>,
    /// Its text in that file, or in that piece.
    pub body: Range<u32>,
}

/// A file of the level: its text, and the objects that are in it.
#[derive(Clone, Debug, Default)]
struct File {
    text: Arc<str>,
    objects: Vec<u64>,
}

/// Every object of a level.
#[derive(Clone, Debug, Default)]
pub struct Index {
    pub(crate) objects: HashMap<u64, Object>,
    files: HashMap<Option<Tile>, File>,
    /// The objects that hang from another one.
    children: HashMap<u64, Vec<u64>>,
    /// Lists of component types: thousands of objects have the same.
    kinds: Vec<Arc<[Arc<str>]>>,
    words: Vec<Arc<str>>,
    known: Known,
}

/// Where the lists and the words already are.
#[derive(Clone, Debug, Default)]
struct Known {
    kinds: HashMap<Arc<[Arc<str>]>, u32>,
    words: HashMap<Arc<str>, u32>,
}

impl Index {
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    pub fn get(&self, number: u64) -> Option<&Object> {
        self.objects.get(&number)
    }

    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.objects.values()
    }

    pub fn children(&self, number: u64) -> &[u64] {
        self.children.get(&number).map_or(&[], Vec::as_slice)
    }

    pub fn word(&self, word: u32) -> &str {
        self.words.get(word as usize).map_or("", |word| word)
    }

    /// All the words, in the order of [`Index::word`].
    pub fn words(&self) -> impl Iterator<Item = &str> {
        self.words.iter().map(|word| &**word)
    }

    /// The lists of component types that [`Object::kind`] names.
    pub fn kinds(&self) -> impl Iterator<Item = &[Arc<str>]> {
        self.kinds.iter().map(|kind| &**kind)
    }

    /// The types of the components of an object.
    pub fn types(&self, object: &Object) -> &[Arc<str>] {
        self.kinds.get(object.kind as usize).map_or(&[], |kind| kind)
    }

    pub fn has(&self, object: &Object, path: &str) -> bool {
        self.types(object).iter().any(|other| &**other == path)
    }

    /// The text of an object, as it is in its file.
    pub fn body(&self, object: &Object) -> &str {
        let text = self.files.get(&object.tile).map_or("", |file| &file.text);
        text.get(object.body.start as usize..object.body.end as usize).unwrap_or_default()
    }

    pub fn text(&self, tile: Option<Tile>) -> Option<&Arc<str>> {
        self.files.get(&tile).map(|file| &file.text)
    }

    /// The objects in a file.
    pub fn members(&self, tile: Option<Tile>) -> &[u64] {
        self.files.get(&tile).map_or(&[], |file| &file.objects)
    }

    pub fn tiles(&self) -> impl Iterator<Item = Tile> {
        self.files.keys().filter_map(|tile| *tile)
    }

    /// Where an object is in the world.
    pub fn place(&self, object: &Object) -> Place {
        let mut place = object.place;
        let mut parent = object.parent;
        // A chain that closes on itself does not hang the game.
        for _ in 0..64 {
            let Some(above) = parent.and_then(|parent| self.get(parent)) else { break };
            place = above.place.then(&place);
            parent = above.parent;
        }
        place
    }

    /// The object at the top of the hierarchy `number` is in.
    pub fn root_of(&self, number: u64) -> u64 {
        let mut root = number;
        for _ in 0..64 {
            match self.get(root).and_then(|object| object.parent).filter(|parent| self.objects.contains_key(parent)) {
                Some(parent) => root = parent,
                None => break,
            }
        }
        root
    }

    /// The objects at the top of a hierarchy, each of which is loaded with all that hangs from it.
    pub fn roots(&self) -> impl Iterator<Item = &Object> {
        self.objects.values().filter(|object| object.parent.is_none_or(|parent| !self.objects.contains_key(&parent)))
    }

    /// Those that hang from an object that is not there: a merge took it away from under them.
    /// They count as if they hung from nothing.
    pub fn left_behind(&self) -> impl Iterator<Item = &Object> {
        self.objects.values().filter(|object| object.parent.is_some_and(|parent| !self.objects.contains_key(&parent)))
    }

    /// `number` and all that hangs from it, parents first.
    pub fn with_descendants(&self, number: u64) -> Vec<u64> {
        let mut out = vec![number];
        // In a chain that closes on itself every object is there once.
        let mut seen = HashSet::from([number]);
        let mut next = 0;
        while next < out.len() {
            out.extend(self.children(out[next]).iter().filter(|child| seen.insert(**child)));
            next += 1;
        }
        out
    }

    /// How far from its origin a hierarchy goes, along the ground (m). `model` and `actor` say
    /// it of the models and of the actors.
    pub fn reach(&self, root: u64, model: &dyn Fn(&str) -> f32, actor: &dyn Fn(&str) -> f32) -> f32 {
        let Some(top) = self.get(root) else { return 0.0 };
        let at = top.place.translation;
        self.with_descendants(root).into_iter().filter_map(|number| self.get(number)).fold(0.0, |largest: f32, object| {
            let place = if object.number == root { object.place } else { self.place(object) };
            let model = object.model.map_or(0.0, |word| model(self.word(word)));
            let actor = object.actor.map_or(0.0, |word| actor(self.word(word)));
            let away = (place.translation[0] - at[0]).hypot(place.translation[1] - at[1]);
            largest.max(away + model.max(actor).max(object.size) * place.largest_scale())
        })
    }

    /// Takes the place of what was known of a file. Returns the numbers that are also in
    /// another file: an object cannot be in two, and the one already there stays.
    pub fn set(&mut self, tile: Option<Tile>, text: Arc<str>) -> Result<Vec<u64>, Error> {
        let parsed = parse(&text)?;
        self.remove(tile);
        let mut twice = Vec::new();
        let mut objects = Vec::with_capacity(parsed.len());
        for read in parsed {
            if self.objects.contains_key(&read.number) {
                twice.push(read.number);
                continue;
            }
            objects.push(read.number);
            self.put(read, tile);
        }
        self.files.insert(tile, File { text, objects });
        Ok(twice)
    }

    /// A file that is no longer part of the level.
    pub fn remove(&mut self, tile: Option<Tile>) {
        for number in self.files.remove(&tile).map(|file| file.objects).unwrap_or_default() {
            if self.objects.get(&number).is_some_and(|object| object.tile == tile) {
                self.take(number);
            }
        }
    }

    pub(crate) fn put(&mut self, read: Read<'_>, tile: Option<Tile>) {
        let object = Object {
            number: read.number,
            parent: read.parent,
            name: read.name,
            place: read.place,
            kind: self.kind(&read.types),
            model: read.model.map(|word| self.know(&word)),
            actor: read.actor.map(|word| self.know(&word)),
            folder: read.folder.map(|word| self.know(&word)),
            look: read.look.map(|word| self.know(&word)),
            shown: read.shown,
            collider: read.collider.map(|word| self.know(word)),
            moves: read.moves,
            size: read.size,
            tile,
            piece: None,
            body: read.body,
        };
        self.add(object);
    }

    pub(crate) fn add(&mut self, object: Object) {
        if let Some(parent) = object.parent {
            // In the order of the numbers, as in the files.
            let siblings = self.children.entry(parent).or_default();
            if let Err(at) = siblings.binary_search(&object.number) {
                siblings.insert(at, object.number);
            }
        }
        self.objects.insert(object.number, object);
    }

    /// An index with these words and lists of types, in this order.
    pub(crate) fn with_words(words: Vec<Arc<str>>, kinds: Vec<Arc<[Arc<str>]>>) -> Self {
        let known = Known {
            words: words.iter().cloned().zip(0..).collect(),
            kinds: kinds.iter().cloned().zip(0..).collect(),
        };
        Self { words, kinds, known, ..Self::default() }
    }

    pub(crate) fn take(&mut self, number: u64) -> Option<Object> {
        let object = self.objects.remove(&number)?;
        if let Some(parent) = object.parent
            && let Some(siblings) = self.children.get_mut(&parent)
        {
            if let Ok(at) = siblings.binary_search(&number) {
                siblings.remove(at);
            }
            if siblings.is_empty() {
                self.children.remove(&parent);
            }
        }
        Some(object)
    }

    fn know(&mut self, word: &str) -> u32 {
        if let Some(known) = self.known.words.get(word) {
            return *known;
        }
        let word: Arc<str> = word.into();
        self.words.push(word.clone());
        self.known.words.insert(word, self.words.len() as u32 - 1);
        self.words.len() as u32 - 1
    }

    fn kind(&mut self, types: &[&str]) -> u32 {
        let types: Arc<[Arc<str>]> = types.iter().map(|path| Arc::from(*path)).collect();
        if let Some(known) = self.known.kinds.get(&types) {
            return *known;
        }
        self.kinds.push(types.clone());
        self.known.kinds.insert(types, self.kinds.len() as u32 - 1);
        self.kinds.len() as u32 - 1
    }
}

/// An object as it was read, before it is part of an index.
pub(crate) struct Read<'a> {
    pub number: u64,
    parent: Option<u64>,
    name: Option<Box<str>>,
    place: Place,
    types: Vec<&'a str>,
    model: Option<String>,
    actor: Option<String>,
    folder: Option<String>,
    look: Option<String>,
    shown: Option<bool>,
    collider: Option<&'a str>,
    moves: Option<bool>,
    size: f32,
    body: Range<u32>,
}

fn parse(text: &str) -> Result<Vec<Read<'_>>, Error> {
    let level = text::split(text)?;
    level.objects.iter().map(|block| read(text, block)).collect()
}

/// The actor an object with this text is an instance of.
pub fn actor_in(body: &str) -> Option<String> {
    let components = text::components(body).ok()?;
    let (_, value) = components.into_iter().find(|(path, _)| *path == ACTOR)?;
    text::field(value, "actor").and_then(text::string).filter(|actor| !actor.is_empty())
}

/// The largest number in a value.
fn largest(value: &str) -> f32 {
    let numbers = value.split(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | 'e'))).filter_map(|number| number.parse::<f32>().ok());
    numbers.filter(|number| number.is_finite()).fold(0.0, |largest, number| largest.max(number.abs()))
}

/// `file`: the text that the one of the object is a piece of.
pub(crate) fn read<'a>(file: &'a str, block: &text::Block<'a>) -> Result<Read<'a>, Error> {
    let start = block.body.as_ptr() as usize - file.as_ptr() as usize;
    let components = text::components(block.body).map_err(|error| {
        let before = file[..start].bytes().filter(|byte| *byte == b'\n').count();
        Error { line: before + error.line, message: format!("object {}: {}", block.number, error.message) }
    })?;
    let mut out = Read {
        number: block.number,
        parent: None,
        name: None,
        place: Place::default(),
        types: Vec::with_capacity(components.len()),
        model: None,
        actor: None,
        folder: None,
        look: None,
        shown: None,
        collider: None,
        moves: None,
        size: 0.0,
        body: start as u32..(start + block.body.len()) as u32,
    };
    let word = |value: &str, field: &str| text::field(value, field).and_then(text::string).filter(|word| !word.is_empty());
    if components.iter().any(|(path, _)| LOOK[..2].contains(path)) {
        let of_the_look = components.iter().filter(|(path, _)| LOOK.contains(path)).map(|(path, value)| format!("\"{path}\": {value},"));
        out.look = Some(format!("(components: {{{}}})", of_the_look.collect::<String>()));
    }
    for (path, value) in components {
        out.types.push(path);
        match path {
            NAME => out.name = text::string(value).map(Into::into),
            PARENT => out.parent = value.trim_matches(|c: char| !c.is_ascii_digit()).parse().ok(),
            TRANSFORM => out.place = ron::from_str(value).unwrap_or_default(),
            MODEL => out.model = word(value, "path"),
            ACTOR => out.actor = word(value, "actor"),
            FOLDER => out.folder = word(value, "path"),
            VISIBILITY => {
                out.shown = match value.trim() {
                    "Visible" => Some(true),
                    "Hidden" => Some(false),
                    _ => None,
                }
            }
            COLLIDER => out.collider = Some(value),
            BODY => out.moves = Some(value.trim() != "Static"),
            _ => {}
        }
        if SIZED.contains(&path) {
            // Whatever the shape, nothing of it is farther than its largest side.
            out.size = out.size.max(largest(value));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(number: u64, name: &str, at: [f32; 3], more: &str) -> (u64, String) {
        let [x, y, z] = at;
        let body = format!(
            "(components: {{\"{NAME}\": {name:?}, \"{TRANSFORM}\": (translation: ({x:?}, {y:?}, {z:?}), rotation: (0.0, 0.0, 0.70710677, 0.70710677), scale: (2.0, 2.0, 2.0)), {more}}})"
        );
        (number, body)
    }

    fn file(objects: &[(u64, String)]) -> Arc<str> {
        text::join("{}", objects.iter().map(|(number, body)| (*number, body.as_str()))).into()
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    #[test]
    fn every_object_is_known_without_loading_it() {
        let mut index = Index::default();
        let tile = Tile { x: 1, y: 0 };
        let house = object(5, "House", [300.0, 10.0, 1.0], &format!("\"{MODEL}\": (path: \"houses/a.gltf\"), \"{FOLDER}\": (path: \"Town\")"));
        let door = object(9, "Door", [1.0, 0.0, 0.0], &format!("\"{PARENT}\": (5)"));
        let lock = object(7, "Lock", [0.0, 1.0, 0.0], &format!("\"{PARENT}\": (9)"));
        assert!(index.set(Some(tile), file(&[house.clone(), door, lock])).unwrap().is_empty());
        assert!(index.set(None, file(&[object(1, "Sky", [0.0; 3], "")])).unwrap().is_empty());
        assert_eq!(index.len(), 4);

        let found = index.get(5).unwrap();
        assert_eq!((found.name.as_deref(), found.tile), (Some("House"), Some(tile)));
        assert_eq!((index.word(found.model.unwrap()), index.word(found.folder.unwrap())), ("houses/a.gltf", "Town"));
        assert_eq!(index.body(found), house.1);
        assert!(index.has(found, MODEL) && !index.has(found, ACTOR));

        // A quarter of a turn and twice as large, twice.
        assert!(close(index.place(index.get(9).unwrap()).translation, [300.0, 12.0, 1.0]));
        assert!(close(index.place(index.get(7).unwrap()).translation, [300.0, 8.0, 1.0]));
        assert_eq!(index.root_of(7), 5);
        assert_eq!(index.with_descendants(5), [5, 9, 7]);
        let mut roots: Vec<u64> = index.roots().map(|object| object.number).collect();
        roots.sort();
        assert_eq!(roots, [1, 5]);
    }

    #[test]
    fn what_a_far_world_and_a_way_need_is_known_too() {
        let mut index = Index::default();
        let lamp = format!("\"{}\": (names: [\"Glass\"]), \"{MODEL}\": (path: \"lamp.gltf\")", LOOK[2]);
        let wall = format!("\"{COLLIDER}\": Cuboid(size: (1.0, 2.0, 3.0)), \"{BODY}\": Static, \"{VISIBILITY}\": Hidden");
        let cart = format!("\"{BODY}\": Dynamic, \"{VISIBILITY}\": Inherited");
        index.set(None, file(&[object(1, "A", [0.0; 3], &lamp), object(2, "B", [9.0; 3], &lamp), object(3, "C", [0.0; 3], &wall), object(4, "D", [0.0; 3], &cart)])).unwrap();
        let [a, b, c, d] = [1, 2, 3, 4].map(|number| index.get(number).unwrap());
        assert!(a.look.is_some() && a.look == b.look, "the same look, wherever they are");
        let look = text::components(index.word(a.look.unwrap())).unwrap();
        assert_eq!(look, [(LOOK[2], "(names: [\"Glass\"])"), (MODEL, "(path: \"lamp.gltf\")")]);
        assert_eq!((c.look, c.shown, c.moves), (None, Some(false), Some(false)));
        assert_eq!((index.word(c.collider.unwrap()), c.size), ("Cuboid(size: (1.0, 2.0, 3.0))", 3.0));
        assert_eq!((d.shown, d.moves), (None, Some(true)));
    }

    #[test]
    fn a_shape_has_a_size_of_its_own() {
        let mut index = Index::default();
        index.set(None, file(&[object(1, "Floor", [0.0; 3], "\"oxide_runtime::primitives::Shape\": Cuboid(size: (30.0, 1.0e1, 0.5))"), object(2, "Point", [0.0; 3], "")])).unwrap();
        assert_eq!([1, 2].map(|number| index.get(number).unwrap().size), [30.0, 0.0]);
    }

    #[test]
    fn who_hangs_from_nobody_is_known() {
        let mut index = Index::default();
        let hung = |number, name, from: u64| object(number, name, [0.0; 3], &format!("\"{PARENT}\": ({from})"));
        index.set(None, file(&[object(1, "House", [0.0; 3], ""), hung(2, "Door", 1), hung(3, "Lamp", 9)])).unwrap();
        assert_eq!(index.left_behind().map(|object| object.name.as_deref()).collect::<Vec<_>>(), [Some("Lamp")]);
        assert_eq!(index.root_of(3), 3);
    }

    /// The sample is written by `tools/large_world/valley.py`, and not by the editor.
    #[test]
    fn the_large_world_sample_is_in_order() {
        let level = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/large_world/Content/levels/main.scn.ron");
        let mut index = Index::default();
        let read = |file: &std::path::Path| Arc::<str>::from(std::fs::read_to_string(file).unwrap());
        assert!(index.set(None, read(&level)).unwrap().is_empty());
        for entry in std::fs::read_dir(level.with_file_name("main.tiles")).unwrap() {
            let entry = entry.unwrap();
            let tile = Tile::from_file(&entry.file_name().to_string_lossy(), 256.0).expect("a tile of 256 m");
            assert!(index.set(Some(tile), read(&entry.path())).unwrap().is_empty(), "every object is there once");
        }
        assert!(index.len() > 4000);
        assert_eq!(index.left_behind().map(|object| object.name.clone()).collect::<Vec<_>>(), []);
        for object in index.roots().filter(|object| object.tile.is_some()) {
            let at = index.place(object).translation;
            assert_eq!(object.tile, Some(Tile::at([at[0], at[1]], 256.0)), "{:?}", object.name);
        }
    }

    #[test]
    fn a_file_read_again_takes_the_place_of_the_old_one() {
        let mut index = Index::default();
        let (a, b) = (Tile { x: 0, y: 0 }, Tile { x: 1, y: 0 });
        index.set(Some(a), file(&[object(1, "One", [0.0; 3], ""), object(2, "Two", [0.0; 3], &format!("\"{PARENT}\": (1)"))])).unwrap();
        assert_eq!(index.set(Some(b), file(&[object(2, "Copy", [0.0; 3], ""), object(3, "Three", [0.0; 3], "")])).unwrap(), [2], "a number is of one object");
        assert_eq!(index.get(2).unwrap().name.as_deref(), Some("Two"));
        index.set(Some(a), file(&[object(1, "Uno", [0.0; 3], "")])).unwrap();
        assert_eq!((index.len(), index.children(1).len()), (2, 0));
        assert_eq!(index.get(1).unwrap().name.as_deref(), Some("Uno"));
        index.remove(Some(b));
        assert_eq!((index.len(), index.tiles().collect::<Vec<_>>()), (1, vec![a]));
        assert!(index.set(Some(a), "(entities: {".into()).is_err());
        assert_eq!(index.len(), 1, "a file that cannot be read changes nothing");
    }

    #[test]
    fn a_chain_of_parents_that_closes_does_not_hang() {
        let mut index = Index::default();
        index.set(None, file(&[object(1, "A", [1.0; 3], &format!("\"{PARENT}\": (2)")), object(2, "B", [1.0; 3], &format!("\"{PARENT}\": (1)"))])).unwrap();
        index.place(index.get(1).unwrap());
        index.root_of(1);
        assert_eq!(index.with_descendants(1), [1, 2]);
    }

    #[test]
    fn an_error_names_the_object_and_the_line() {
        let error = Index::default().set(None, "(entities: {\n  1: (components: {\n    \"a\": 1,\n    b: 2,\n  }),\n})".into()).unwrap_err();
        assert_eq!((error.line, error.message.starts_with("object 1: ")), (4, true));
    }
}
