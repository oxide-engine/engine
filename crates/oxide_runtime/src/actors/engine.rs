//! The actors that come with the engine: declared in code like those of a game, they are in
//! every project, ready to place, and a project makes its own variants of them.
//!
//! The Mannequin (`tools/mannequin`, with the skeleton and the clips of Quaternius' Universal
//! Animation Library, all CC0) is in the executable, so the
//! characters need nothing from the Content.

use super::{ActorAppExt, ActorInfo};
use crate::{BaseColor, Shape};
use bevy::prelude::*;
use oxide_physics::{Collider, RigidBody};

#[cfg(feature = "gameplay")]
use oxide_axes::UP;
#[cfg(feature = "gameplay")]
use oxide_gameplay::prelude::{AiSenses, AiTeam, AiVisible, Door, DoorLeaf, FirstPersonController, Inventory, JumpPad, Mover, NavAgent, Pickup, PlayerPawn, ThirdPersonController};
#[cfg(feature = "gameplay")]
use oxide_physics::{CharacterController, Sensor};

pub const CHARACTER: &str = "Character";
pub const THIRD_PERSON_PLAYER: &str = "Third Person Player";
pub const FIRST_PERSON_PLAYER: &str = "First Person Player";
pub const DOOR: &str = "Door";
pub const MOVING_PLATFORM: &str = "Moving Platform";
pub const JUMP_PAD: &str = "Jump Pad";
pub const PICKUP: &str = "Pickup";
pub const TRIGGER_VOLUME: &str = "Trigger Volume";
pub const LAMP: &str = "Lamp";
pub const AI_AGENT: &str = "AI Agent";

/// The model of the engine's characters, and its state machine.
pub const MANNEQUIN: &str = "embedded://oxide_runtime/mannequin/Mannequin.glb";
pub const MANNEQUIN_ANIMATIONS: &str = "embedded://oxide_runtime/mannequin/mannequin.oxanim";

/// As tall as the Mannequin (m).
#[cfg(feature = "gameplay")]
const HEIGHT: f32 = 1.8;

const STRUCTURE: Color = Color::srgb(0.62, 0.62, 0.65);
const DARK: Color = Color::srgb(0.16, 0.17, 0.2);
/// What moves or does something.
#[cfg(feature = "gameplay")]
const ACCENT: Color = Color::srgb(0.1, 0.32, 0.95);

pub(crate) fn plugin(app: &mut App) {
    #[cfg(feature = "animation")]
    embed(app);
    #[cfg(feature = "gameplay")]
    {
        characters(app);
        mechanisms(app);
    }
    lights(app);
}

/// The Mannequin as the import writes it (`the_mannequin_is_the_one_of_the_template` in
/// `oxide_import` checks it, and writes it again with `OXIDE_BLESS=1`).
#[cfg(feature = "animation")]
fn embed(app: &mut App) {
    use bevy::asset::io::embedded::EmbeddedAssetRegistry;
    use std::path::{Path, PathBuf};
    let Some(registry) = app.world().get_resource::<EmbeddedAssetRegistry>() else { return };
    let files: [(&str, &[u8]); 2] = [
        ("oxide_runtime/mannequin/Mannequin.glb", include_bytes!("../../assets/mannequin/Mannequin.glb")),
        ("oxide_runtime/mannequin/mannequin.oxanim", include_bytes!("../../assets/mannequin/mannequin.oxanim")),
    ];
    for (path, bytes) in files {
        registry.insert_asset(PathBuf::from(path), Path::new(path), bytes);
    }
}

fn engine(name: &str, icon: &str, category: &str, description: &str) -> ActorInfo {
    ActorInfo { engine: true, ..ActorInfo::new(name).icon(icon).category(category).description(description) }
}

/// A shape with its colour: something to see.
fn seen(name: &str, shape: Shape, color: Color, at: Vec3) -> impl Bundle {
    (Name::new(name.to_owned()), shape, BaseColor(color), Transform::from_translation(at), Visibility::default())
}

/// A shape that stops who walks into it.
fn solid(name: &str, shape: Shape, color: Color, at: Vec3) -> impl Bundle {
    (seen(name, shape, color, at), shape.collider())
}

#[cfg(feature = "gameplay")]
fn sensor(name: &str, collider: Collider, at: Vec3) -> impl Bundle {
    (Name::new(name.to_owned()), Sensor, collider, Transform::from_translation(at), Visibility::default())
}

#[cfg(feature = "gameplay")]
fn characters(app: &mut App) {
    /// The Mannequin, animated by how the character moves.
    fn body(root: &mut EntityWorldMut) {
        root.insert((CharacterController::default(), Collider::Capsule { radius: 0.35, height: HEIGHT }));
        #[cfg(feature = "animation")]
        root.insert((oxide_animation::Animator::new(MANNEQUIN_ANIMATIONS), oxide_animation::CharacterAnimation::default()));
        root.with_child((
            Name::new("Model"),
            crate::instances::AssetInstance { path: MANNEQUIN.to_owned() },
            Transform::from_translation(-UP * HEIGHT / 2.0),
            Visibility::default(),
        ));
    }
    app.add_actor(
        engine(CHARACTER, "character", "Characters", "The Mannequin with a character controller: it walks where the game tells it, and is animated by how it moves"),
        body,
    )
    .add_actor(
        engine(THIRD_PERSON_PLAYER, "player-third-person", "Players", "The Mannequin steered by the player, with the camera behind it"),
        |root| {
            body(root);
            root.insert((ThirdPersonController::default(), PlayerPawn, Inventory::default(), AiTeam::new("Players"), AiVisible::default()));
        },
    )
    .add_actor(
        engine(FIRST_PERSON_PLAYER, "player-first-person", "Players", "A player seen through its own eyes"),
        |root| {
            // Nothing to see, not even its shadow: the editor shows an icon.
            root.insert((FirstPersonController::default(), Collider::Capsule { radius: 0.4, height: HEIGHT }, PlayerPawn, Inventory::default()));
            root.insert((AiTeam::new("Players"), AiVisible::default()));
        },
    )
    .add_actor(
        engine(AI_AGENT, "ai-agent", "Characters", "The Mannequin with eyes, ears and a memory, that finds its way on the navmesh: give it a state machine, a behavior tree or a script"),
        |root| {
            body(root);
            root.insert((NavAgent::default(), AiSenses::default(), AiVisible::default(), AiTeam::new("Enemies")));
        },
    );
}

#[cfg(feature = "gameplay")]
fn mechanisms(app: &mut App) {
    app.add_actor(engine(DOOR, "door", "Mechanisms", "Opens for the characters that come near, and closes behind them"), |root| {
        const WIDTH: f32 = 1.1;
        const TALL: f32 = 2.2;
        const POST: f32 = 0.12;
        root.insert((Door::default(), RigidBody::Static));
        root.with_children(|door| {
            let side = (WIDTH + POST) / 2.0;
            let post = Shape::Cuboid { size: Vec3::new(0.2, POST, TALL + POST) };
            door.spawn(solid("Left Post", post, STRUCTURE, Vec3::new(0.0, -side, (TALL + POST) / 2.0)));
            door.spawn(solid("Right Post", post, STRUCTURE, Vec3::new(0.0, side, (TALL + POST) / 2.0)));
            door.spawn(solid("Lintel", Shape::Cuboid { size: Vec3::new(0.2, WIDTH, POST) }, STRUCTURE, UP * (TALL + POST / 2.0)));
            // The origin of a leaf is its hinge.
            door.spawn((
                Name::new("Leaf"),
                DoorLeaf::default(),
                RigidBody::Kinematic,
                Transform::from_xyz(0.0, -WIDTH / 2.0, 0.0),
                Visibility::default(),
            ))
            .with_children(|leaf| {
                let panel = Shape::Cuboid { size: Vec3::new(0.06, WIDTH - 0.02, TALL - 0.02) };
                leaf.spawn(solid("Panel", panel, ACCENT, Vec3::new(0.0, WIDTH / 2.0, TALL / 2.0)));
                leaf.spawn(seen("Handle", Shape::Cuboid { size: Vec3::new(0.16, 0.12, 0.03) }, DARK, Vec3::new(0.0, WIDTH - 0.14, 1.0)));
            });
            door.spawn(sensor("Zone", Collider::Cuboid { size: Vec3::new(3.0, WIDTH + 0.6, 2.0) }, UP));
        });
    })
    .add_actor(engine(MOVING_PLATFORM, "platform", "Mechanisms", "Goes back and forth, and carries who stands on it"), |root| {
        root.insert((Mover { offset: Vec3::new(6.0, 0.0, 0.0), ..default() }, RigidBody::Kinematic));
        root.with_children(|platform| {
            platform.spawn(solid("Slab", Shape::Cuboid { size: Vec3::new(3.0, 3.0, 0.2) }, STRUCTURE, UP * 0.2));
            platform.spawn(solid("Base", Shape::Cuboid { size: Vec3::new(2.7, 2.7, 0.1) }, ACCENT, UP * 0.05));
        });
    })
    .add_actor(engine(JUMP_PAD, "jump-pad", "Mechanisms", "Throws up the characters and the bodies that step on it"), |root| {
        root.insert((JumpPad::default(), RigidBody::Static));
        root.with_children(|pad| {
            pad.spawn(solid("Base", Shape::Cylinder { radius: 0.9, height: 0.1 }, DARK, UP * 0.05));
            pad.spawn(seen("Spring", Shape::Cylinder { radius: 0.7, height: 0.06 }, ACCENT, UP * 0.12));
            pad.spawn(sensor("Zone", Collider::Cylinder { radius: 0.7, height: 0.4 }, UP * 0.3));
        });
    })
    .add_actor(engine(PICKUP, "pickup", "Mechanisms", "Goes into the inventory of the player who touches it"), |root| {
        root.insert(Pickup::default());
        root.with_children(|pickup| {
            let coin = seen("Coin", Shape::Cylinder { radius: 0.28, height: 0.06 }, Color::srgb(1.0, 0.72, 0.1), UP);
            pickup.spawn(coin).entry::<Transform>().and_modify(|mut coin| coin.rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
            pickup.spawn(sensor("Zone", Collider::Sphere { radius: 0.6 }, UP));
        });
    })
    .add_actor(
        engine(TRIGGER_VOLUME, "trigger", "Mechanisms", "A box that tells the game who enters and who leaves; nothing is seen of it while playing"),
        |root| {
            root.insert((Sensor, Collider::Cuboid { size: Vec3::splat(2.0) }));
        },
    );
}

fn lights(app: &mut App) {
    app.add_actor(engine(LAMP, "light", "Lights", "A lamp post that lights the ground around it"), |root| {
        root.insert(RigidBody::Static);
        root.with_children(|lamp| {
            let up = oxide_axes::UP;
            lamp.spawn(solid("Base", Shape::Cylinder { radius: 0.16, height: 0.2 }, DARK, up * 0.1));
            lamp.spawn(solid("Post", Shape::Cylinder { radius: 0.05, height: 3.2 }, DARK, up * 1.6));
            lamp.spawn(seen("Shade", Shape::Cylinder { radius: 0.26, height: 0.08 }, DARK, up * 3.5));
            lamp.spawn(seen("Glass", Shape::Sphere { radius: 0.14 }, Color::srgb(1.0, 0.9, 0.7), up * 3.32));
            lamp.spawn((
                Name::new("Light"),
                // Inside the shade: the lamp does not stand in its own light.
                SpotLight {
                    color: Color::srgb(1.0, 0.86, 0.66),
                    intensity: 1_500_000.0,
                    range: 14.0,
                    inner_angle: 0.6,
                    outer_angle: 1.2,
                    shadow_maps_enabled: true,
                    ..default()
                },
                Transform::from_translation(up * 3.14).looking_to(-up, oxide_axes::FORWARD),
                Visibility::default(),
            ));
        });
    });
}

#[cfg(all(test, feature = "gameplay", feature = "animation"))]
mod tests {
    use super::*;
    use crate::actors::tests::app as plain_app;
    use crate::actors::{Actor, WorldActorExt};
    use oxide_physics::{CharacterState, Collider};

    fn app() -> App {
        let mut app = plain_app();
        app.add_plugins((bevy::state::app::StatesPlugin, oxide_physics::OxidePhysicsPlugin, oxide_gameplay::OxideGameplayPlugin));
        app.register_type::<oxide_animation::Animator>().register_type::<oxide_animation::CharacterAnimation>();
        app
    }

    /// Every one of them can be placed, says what it is, and its values survive the way
    /// through the format of the levels.
    #[test]
    fn the_actors_of_the_engine_are_complete() {
        let mut app = app();
        let listed = crate::actors::methods::list(app.world_mut());
        let engine: Vec<_> = listed.iter().filter(|entry| entry.engine).collect();
        assert_eq!(engine.len(), 10);
        for entry in engine {
            assert_eq!(entry.error, None, "{}", entry.actor);
            assert!(!entry.icon.is_empty() && !entry.category.is_empty() && entry.description.len() > 20, "{entry:?}");
            let placed = app.world_mut().spawn_actor(&entry.actor, Transform::from_xyz(1.0, 2.0, 3.0)).unwrap();
            assert_eq!(crate::actors::changes(app.world(), placed), [], "{}", entry.actor);
            let (text, _) = crate::scene::serialize(app.world_mut()).unwrap();
            assert!(text.contains("changes: []"), "{}: {text}", entry.actor);
            app.world_mut().entity_mut(placed).despawn();
        }
    }

    #[test]
    fn the_characters_are_what_the_game_expects() {
        let mut app = app();
        let world = app.world_mut();
        for (actor, third, first) in [(CHARACTER, false, false), (THIRD_PERSON_PLAYER, true, false), (FIRST_PERSON_PLAYER, false, true)] {
            let placed = world.spawn_actor(actor, Transform::default()).unwrap();
            assert_eq!(world.get::<Actor>(placed).unwrap().actor, actor);
            assert!(world.get::<CharacterController>(placed).is_some() && world.get::<CharacterState>(placed).is_some(), "{actor}");
            assert_eq!(world.get::<RigidBody>(placed), Some(&RigidBody::Kinematic), "{actor}");
            assert!(matches!(world.get::<Collider>(placed), Some(Collider::Capsule { height, .. }) if (height - HEIGHT).abs() < 1e-4), "{actor}");
            assert_eq!(world.get::<ThirdPersonController>(placed).is_some(), third);
            assert_eq!(world.get::<FirstPersonController>(placed).is_some(), first);
            assert_eq!(world.get::<oxide_animation::Animator>(placed).is_some(), !first);
        }
    }

    /// The actors of the project templates can be read, and their levels name only actors that exist.
    #[cfg(feature = "render")]
    #[test]
    fn the_actors_of_the_templates_are_complete() {
        /// The files below `folder` whose name ends with `end`.
        fn files(folder: &std::path::Path, end: &str, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    files(&path, end, out);
                } else if path.to_string_lossy().ends_with(end) {
                    out.push(path);
                }
            }
        }
        // The components of the template's own code are not here.
        fn without_own_components(text: &str) -> String {
            let mut inside = false;
            let keep = |line: &&str| {
                let begins = line.starts_with("        \"{{name}}::");
                let skip = begins || inside;
                inside = (begins && !line.ends_with("),")) || (inside && *line != "        ),");
                !skip
            };
            text.lines().filter(keep).collect::<Vec<_>>().join("\n")
        }
        let templates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates");
        let mut seen = 0;
        for template in std::fs::read_dir(templates).unwrap().flatten() {
            let content = template.path().join("Content");
            let mut app = app();
            app.register_type::<oxide_render::vfx::ParticleEffect>();
            let world = app.world_mut();
            let (mut actors, mut levels) = (Vec::new(), Vec::new());
            files(&content, ".oxactor", &mut actors);
            files(&content, ".scn.ron", &mut levels);
            for file in &actors {
                let path = file.strip_prefix(&content).unwrap().to_string_lossy().replace('\\', "/");
                let text = without_own_components(&std::fs::read_to_string(file).unwrap());
                world.resource_mut::<crate::actors::ActorLibrary>().texts.insert(path, text);
            }
            let named = levels.iter().chain(&actors).flat_map(|file| {
                let text = std::fs::read_to_string(file).unwrap();
                text.lines().filter_map(|line| line.trim().strip_prefix("actor: \"")?.strip_suffix("\",").map(str::to_owned)).collect::<Vec<_>>()
            });
            let own = world.resource::<crate::actors::ActorLibrary>().texts.keys().cloned().collect::<Vec<_>>();
            for actor in named.chain(own).collect::<std::collections::BTreeSet<_>>() {
                let made = crate::actors::definition::get(world, &actor);
                assert!(made.is_ok(), "{}: {:?}", template.path().display(), made.err());
                seen += 1;
            }
        }
        assert!(seen > 10, "{seen}");
    }

    /// What an effect copies from its `.oxfx` is not a change of the instance; the
    /// values of an effect of its own are.
    #[cfg(feature = "render")]
    #[test]
    fn the_file_of_an_effect_is_not_a_change() {
        use crate::actors::{ActorAppExt, ActorInfo};
        use oxide_render::vfx::ParticleEffect;
        let mut app = app();
        app.register_type::<ParticleEffect>();
        app.add_actor(ActorInfo::new("Fire"), |actor| {
            actor.insert(ParticleEffect { effect: "effects/fire.oxfx".into(), ..default() });
        });
        let world = app.world_mut();
        let fire = world.spawn_actor("Fire", Transform::default()).unwrap();
        world.get_mut::<ParticleEffect>(fire).unwrap().definition.modules.pop();
        assert_eq!(crate::actors::changes(world, fire), []);
        world.get_mut::<ParticleEffect>(fire).unwrap().playing = false;
        assert_eq!(crate::actors::changes(world, fire).len(), 1);
        world.get_mut::<ParticleEffect>(fire).unwrap().effect.clear();
        assert_eq!(crate::actors::changes(world, fire).len(), 3);
    }

    /// The state machine in the executable is good, and names only what is there too.
    #[test]
    fn the_mannequin_is_complete() {
        let text = include_str!("../../assets/mannequin/mannequin.oxanim");
        let graph = oxide_animation::AnimGraphDef::from_ron(text).unwrap();
        assert_eq!(graph.validate(), Vec::<String>::new());
        assert_eq!(graph.dependencies(), [MANNEQUIN]);
        let parameters: Vec<&str> = graph.parameters.iter().map(|parameter| parameter.name.as_str()).collect();
        for driven in ["speed", "rate", "grounded", "jump"] {
            assert!(parameters.contains(&driven), "{driven}");
        }
    }
}
