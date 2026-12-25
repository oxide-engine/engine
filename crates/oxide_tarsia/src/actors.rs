//! The actors of a game as its scripts know them: which ones `spawn` can name,
//! and what it can write on them.
//!
//! The running game tells all of it. The import, the editor and the command line check
//! the scripts without the game, so they read the files of the actors and the
//! Rust sources of the project.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::types::{ComponentSchema, FieldSchema, RustLocation, Type};

/// Extension of the files of the actors.
pub const EXTENSION: &str = "oxactor";

/// An actor that a script can put in the world.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActorSchema {
    /// Content path of its file, or the name of an actor declared in code.
    pub actor: String,
    pub doc: Option<String>,
    /// What can be written on it; `None` if it is not known.
    pub root: Option<ActorRoot>,
    /// Where the code declares it.
    pub source: Option<RustLocation>,
}

/// What the top object of an actor has.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActorRoot {
    pub script: Option<ActorScript>,
    /// The Rust components, by short name.
    pub components: Vec<ComponentSchema>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorScript {
    /// Content path of the `.ox` file.
    pub script: String,
    /// Empty for the first component of the file.
    pub component: String,
}

/// How much of the actors a [`crate::types::WorldSchema`] knows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ActorsKnown {
    #[default]
    Nothing,
    /// All the files; of the ones declared in code, those of the project.
    Files,
    /// The game was asked: what is not in the schema does not exist.
    All,
}

pub fn is_file(actor: &str) -> bool {
    actor.rsplit_once('.').is_some_and(|(_, extension)| extension.eq_ignore_ascii_case(EXTENSION))
}

/// `enemies/orc.oxactor` → `orc`, `Enemies/Turret` → `Turret`.
pub fn label(actor: &str) -> &str {
    let file = actor.rsplit('/').next().unwrap_or(actor);
    if is_file(file) { file.rsplit_once('.').map_or(file, |(stem, _)| stem) } else { file }
}

/// The actors that `name` can mean: the one with that path, or else those with that
/// label. If no label is written the same, capitals, spaces and `_` do not count:
/// `WoodenDoor` is `wooden_door.oxactor`.
pub fn named<'a>(name: &str, actors: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let loose = |text: &str| -> String { text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() };
    let wanted = loose(name);
    let (mut exact, mut similar) = (Vec::new(), Vec::new());
    for actor in actors {
        if actor == name {
            return vec![actor];
        }
        if label(actor) == name {
            exact.push(actor);
        } else if !wanted.is_empty() && loose(label(actor)) == wanted {
            similar.push(actor);
        }
    }
    if exact.is_empty() { similar } else { exact }
}

/// The files of the actors under `content` and the ones that the Rust sources of the project declare.
pub(crate) fn scan(content: &Path) -> Vec<ActorSchema> {
    let mut files: BTreeMap<String, ActorFile> = BTreeMap::new();
    let mut folders = vec![content.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if let Ok(name) = path.strip_prefix(content)
                && let name = name.to_string_lossy().replace('\\', "/")
                && is_file(&name)
            {
                let file = std::fs::read_to_string(&path).ok().and_then(|text| ActorFile::read(&text)).unwrap_or_default();
                files.insert(name, file);
            }
        }
    }
    let mut actors: Vec<ActorSchema> = files
        .iter()
        .map(|(actor, file)| ActorSchema {
            actor: actor.clone(),
            doc: Some(file.description.clone()).filter(|text| !text.is_empty()),
            root: file.root(&files, &mut BTreeSet::new()),
            source: None,
        })
        .collect();
    for (name, source) in content.parent().map(crate::rust_fns::scan_actors).unwrap_or_default() {
        if !actors.iter().any(|actor| actor.actor == name) {
            actors.push(ActorSchema { actor: name, source: Some(source), ..Default::default() });
        }
    }
    actors
}

/// What a file says of the top object of its actor.
#[derive(Debug, Default)]
struct ActorFile {
    /// The file could be read.
    read: bool,
    description: String,
    /// The actor it is a variant of.
    base: Option<String>,
    /// The components it takes away from its base.
    without: Vec<String>,
    /// The script, if the file sets it.
    script: ActorScript,
    components: Vec<ComponentSchema>,
}

#[derive(Deserialize)]
struct SceneText {
    entities: BTreeMap<u64, ObjectText>,
}

#[derive(Deserialize)]
struct ObjectText {
    components: BTreeMap<String, ron::Value>,
}

const CHILD_OF: &str = "bevy_ecs::hierarchy::ChildOf";
const ACTOR: &str = "oxide_runtime::actors::Actor";
const ACTOR_CLASS: &str = "oxide_runtime::actors::ActorClass";
const SCRIPT: &str = "oxide_tarsia::bevy_runtime::TarsiaScript";

/// `oxide_physics::body::RigidBody` → `RigidBody`.
fn short(component: &str) -> &str {
    component.rsplit("::").next().unwrap_or(component)
}

fn field<'a>(value: &'a ron::Value, name: &str) -> Option<&'a ron::Value> {
    let ron::Value::Map(map) = value else { return None };
    map.iter().find(|(key, _)| matches!(key, ron::Value::String(key) if key == name)).map(|(_, value)| value)
}

fn text(value: &ron::Value, name: &str) -> String {
    match field(value, name) {
        Some(ron::Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

impl ActorFile {
    fn read(text_of_file: &str) -> Option<Self> {
        let scene: SceneText = ron::from_str(text_of_file).ok()?;
        let root = scene.entities.into_values().find(|object| !object.components.contains_key(CHILD_OF))?;
        let mut file = Self { read: true, ..Self::default() };
        for (path, value) in &root.components {
            match path.as_str() {
                ACTOR_CLASS => file.description = text(value, "description"),
                SCRIPT => file.script = ActorScript { script: text(value, "script"), component: text(value, "component") },
                ACTOR => {
                    file.base = Some(text(value, "actor"));
                    let Some(ron::Value::Seq(changes)) = field(value, "changes") else { continue };
                    for change in changes.iter().filter(|change| text(change, "object").is_empty()) {
                        let (component, name) = (text(change, "component"), text(change, "field"));
                        let new = || ron::from_str::<String>(&text(change, "value")).unwrap_or_default();
                        match (component.as_str(), name.as_str()) {
                            (_, "") if matches!(field(change, "removed"), Some(ron::Value::Bool(true))) => file.without.push(component),
                            (SCRIPT, ".script") => file.script.script = new(),
                            (SCRIPT, ".component") => file.script.component = new(),
                            _ => {}
                        }
                    }
                }
                _ => file.components.push(component_of(path, value)),
            }
        }
        Some(file)
    }

    /// What the actor has, its base included; `None` if that is not in the files.
    fn root(&self, files: &BTreeMap<String, ActorFile>, inside: &mut BTreeSet<String>) -> Option<ActorRoot> {
        if !self.read {
            return None;
        }
        let mut root = match &self.base {
            Some(base) if inside.insert(base.clone()) => files.get(base)?.root(files, inside)?,
            Some(_) => return None,
            None => ActorRoot::default(),
        };
        root.components.retain(|component| !self.without.iter().any(|gone| short(gone) == component.name));
        if self.without.iter().any(|gone| gone == SCRIPT) {
            root.script = None;
        }
        for mine in &self.components {
            root.components.retain(|component| component.name != mine.name);
            root.components.push(mine.clone());
        }
        let script = &self.script;
        if !script.script.is_empty() {
            root.script = Some(script.clone());
        } else if let (Some(theirs), false) = (&mut root.script, script.component.is_empty()) {
            theirs.component.clone_from(&script.component);
        }
        Some(root)
    }
}

/// A component with the fields that the file writes: their types are told by the values.
fn component_of(path: &str, value: &ron::Value) -> ComponentSchema {
    let fields = match value {
        ron::Value::Map(map) => map
            .iter()
            .filter_map(|(name, value)| match name {
                ron::Value::String(name) => Some(FieldSchema { name: name.clone(), ty: type_of(value), doc: None, unit: None, range: None, cvar: None }),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    ComponentSchema { name: short(path).to_owned(), doc: None, fields, methods: Vec::new(), rust_source: None }
}

/// The type of a value in a file, when it can be only one.
fn type_of(value: &ron::Value) -> Type {
    match value {
        ron::Value::Bool(_) => Type::Bool,
        ron::Value::Number(_) => Type::Float,
        _ => Type::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_actor_is_found_by_path_label_or_likeness() {
        let actors = ["enemies/orc.oxactor", "bosses/Orc.oxactor", "doors/wooden_door.oxactor", "a/Lamp.oxactor", "b/Lamp.oxactor", "Enemies/Turret"];
        let find = |name| named(name, actors.into_iter());
        assert_eq!(find("Orc"), ["bosses/Orc.oxactor"]);
        assert_eq!(find("ORC"), ["enemies/orc.oxactor", "bosses/Orc.oxactor"]);
        assert_eq!(find("WoodenDoor"), ["doors/wooden_door.oxactor"]);
        assert_eq!(find("Lamp"), ["a/Lamp.oxactor", "b/Lamp.oxactor"]);
        assert_eq!(find("Turret"), ["Enemies/Turret"]);
        assert_eq!(find("Enemies/Turret"), ["Enemies/Turret"]);
        assert!(find("Goblin").is_empty() && find("").is_empty());
    }

    const ORC: &str = r#"(resources: {}, entities: {
        4294967290: (components: {
            "bevy_ecs::hierarchy::ChildOf": (4294967291),
            "game::Sword": (sharp: true),
        }),
        4294967291: (components: {
            "bevy_ecs::name::Name": "Orc",
            "bevy_transform::components::transform::Transform": (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
            "game::Health": (current: 3.0, armor: Some(Heavy(2)), tags: ["a"], owner: None, alive: true, kind: Boss),
            "oxide_runtime::actors::ActorClass": (icon: "", category: "", description: "Green and angry."),
            "oxide_tarsia::bevy_runtime::TarsiaScript": (script: "orc.ox", component: "Orc", enabled: true, overrides: [(name: "speed", value: "4")]),
        }),
    })"#;

    const CHIEF: &str = r#"(resources: {}, entities: {
        1: (components: {
            "game::Crown": (gold: 5),
            "oxide_runtime::actors::Actor": (actor: "enemies/orc.oxactor", changes: [
                (object: "", component: "game::Health", field: "", value: "", removed: true, entity: None),
                (object: "", component: "oxide_tarsia::bevy_runtime::TarsiaScript", field: ".component", value: "\"Chief\"", removed: false, entity: None),
            ]),
        }),
    })"#;

    #[test]
    fn a_file_tells_what_is_on_the_root() {
        let files = BTreeMap::from([
            ("enemies/orc.oxactor".to_owned(), ActorFile::read(ORC).unwrap()),
            ("enemies/chief.oxactor".to_owned(), ActorFile::read(CHIEF).unwrap()),
        ]);
        let root = |name: &str| files[name].root(&files, &mut BTreeSet::new()).unwrap();
        let orc = root("enemies/orc.oxactor");
        assert_eq!(files["enemies/orc.oxactor"].description, "Green and angry.");
        assert_eq!(orc.script, Some(ActorScript { script: "orc.ox".into(), component: "Orc".into() }));
        assert!(!orc.components.iter().any(|component| component.name == "Sword"), "it is on a child");
        let health = orc.components.iter().find(|component| component.name == "Health").unwrap();
        let types: BTreeMap<&str, &Type> = health.fields.iter().map(|field| (field.name.as_str(), &field.ty)).collect();
        assert_eq!(types.len(), 6);
        assert_eq!((types["current"], types["alive"], types["armor"]), (&Type::Float, &Type::Bool, &Type::Unknown));

        // A variant: what its base has, with its own changes.
        let chief = root("enemies/chief.oxactor");
        assert_eq!(chief.script, Some(ActorScript { script: "orc.ox".into(), component: "Chief".into() }));
        assert!(chief.components.iter().any(|component| component.name == "Crown"));
        assert!(!chief.components.iter().any(|component| component.name == "Health"));
    }
}
