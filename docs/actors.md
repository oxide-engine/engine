# Actors

An **Actor** is an object made once and used many times: a door with its frame, its sound and its script; a lamp;
an enemy. It lives in a file of the Content, `.oxactor`, made in the editor, or it is declared in Rust. A level, or
another Actor, holds *instances* of it: change the Actor and every instance changes with it, in every level.

The word shown to the user is "Actor" and appears in few places (`oxide_protocol::actors::LABEL`), so that it can
change one day without touching how things work.

## The file

`doors/wooden.oxactor` is a level in small: the same RON of `.scn.ron` (`docs/gameplay.md`), with exactly one object at
the top, the **root**. What tells it apart:

- the root may have an `ActorClass` (icon, category, description), which describes the Actor and never reaches the instances;
- every other object has an `ActorObject { id }`, a number that never changes: names and places in the tree can.

An object of the file that is itself an `Actor` is an instance inside the Actor (a lamp in a street). A *root* that is an
`Actor` makes a **variant**: the Actor it starts from, with what the file changes and adds.

## The instance

The level saves one entity:

```ron
"oxide_runtime::actors::Actor": (
  actor: "doors/wooden.oxactor",
  changes: [(object: "", component: "game::door::Door", field: ".speed", value: "3.0", …)],
)
```

plus its name, its place, the folder of the Outliner and the components that the instance has and the Actor has not.
`changes` holds only what differs, one value at a time: `object` is empty for the root, `"4177"` for an object of the
Actor, `"4177/82"` for an object of an Actor inside it.

Nobody keeps the list up to date while the level is edited. The components of an instance are ordinary components on
ordinary entities, changed by Details, by the gizmo, by code; the list is found by **comparing** them with the Actor when
the level is saved, copied or when the Actor changes (`actors::changes`). Every way of changing a value works, undo
included, and Details asks the same comparison to show what is changed and to put it back.

In the world an instance is:

- the root entity, with the components of the root of the Actor and `Actor`;
- one entity for each other object, with `ActorPart { instance, object }` and `AssetPart { instance }`: like the pieces
  of a glTF they are not listed in the Outliner, not saved, and a click on them selects the instance. Details shows them
  as a tree and can select one to change its values.

Rules of the root:

- place (translation, rotation), name, parent and folder belong to the instance;
- scale and visibility come from the Actor until the instance changes them (a scale of 1 means "the one of the Actor");
- a component put on the entity together with `Actor` wins over the one of the Actor.

References between objects of the Actor are mapped to the objects of the instance; an instance can point its own references at
objects of the level (`ActorChange::entity`).

## When an Actor changes

`actors::changed` takes the new text of a file: for every instance, in the level and in the open Actor windows, the changes
are read against the old Actor, then the instance is brought to the new one and the changes put back. Objects are matched
by id and keep their entity, so selection and undo go on working.

## In code

```rust
// Declared: it is listed, placed and spawned like the ones made in the editor.
app.add_actor(ActorInfo::new("Turret").category("Enemies"), |actor| {
    actor.insert((Turret::default(), Shape::Cylinder { radius: 0.5, height: 1.0 }));
    actor.with_child((Name::new("Barrel"), Shape::Cuboid { size: Vec3::new(1.0, 0.1, 0.1) }, Transform::from_xyz(0.5, 0.0, 0.6)));
});

// Placed, wherever it was made.
commands.spawn((Actor::new("Turret"), Transform::from_xyz(4.0, 0.0, 0.0)));
commands.spawn((Actor::new("doors/wooden.oxactor"), Door { speed: 3.0, ..default() }));
```

An Actor declared in code is built once in a world of its own and becomes data like a file: only components that can be
reflected reach the instances. For the rest there is `ActorInfo::on_spawn`. `ActorReady` is triggered on an instance when all
its objects are there; `World::spawn_actor` returns with the objects in place.

In Tarsia: `spawn Wooden { position: here, Door.speed: 3.0 }`, by name, or `spawn "doors/wooden.oxactor"` by path
(`docs/tarsia.md`). The values become changes of the instance.

## The window

A double click on an Actor opens it in a window of its own (a document, like a material: a tab that can be taken out). The
Actor is not in the level: the game keeps the objects being edited as entities that no system sees (`Disabled`), so scripts
and physics never run on them, not even during Play, and draws a copy of what can be seen in a studio far from the level.
Because the objects are entities, the window uses the same Details, the same undo and the same commands as the level.

Saving writes the file and updates the instances. An Actor declared in code opens its source instead.

## Actors of the engine

Declared in code by the runtime, they are in every project: see `crates/oxide_runtime/src/actors/native.rs`.
