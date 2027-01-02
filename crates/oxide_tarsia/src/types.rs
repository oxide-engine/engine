//! Tarsia type system and `WorldSchema` for Rust components/functions, actors and live entities.

use std::collections::HashMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::actors::{ActorSchema, ActorsKnown};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Type {
    Bool,
    Int,
    Float,
    String,
    Vec2,
    Vec3,
    Vec4,
    Quat,
    Color,
    Duration,
    Angle,
    /// ECS entity; `with` lists the statically guaranteed components (type narrowing).
    Entity(Vec<String>),
    Optional(Box<Type>),
    List(Box<Type>),
    Map(Box<Type>, Box<Type>),
    Range(Box<Type>),
    Asset(String),
    /// The path of an actor, or the name of one declared in code: what `spawn (…)` takes.
    Actor,
    Named(String),
    Void,
    Never,
    /// Recovery type to avoid cascading errors while typing.
    Unknown,
}

impl Type {
    pub fn is_numeric(&self) -> bool {
        matches!(self, Self::Int | Self::Float)
    }

    pub fn is_optional(&self) -> bool {
        matches!(self, Self::Optional(_))
    }

    pub fn unwrap_optional(&self) -> Option<&Type> {
        match self {
            Self::Optional(inner) => Some(inner),
            _ => None,
        }
    }

    pub fn is_compatible_with(&self, expected: &Type) -> bool {
        if matches!(self, Self::Unknown | Self::Never) || matches!(expected, Self::Unknown) {
            return true;
        }
        match (self, expected) {
            (Self::Entity(a), Self::Entity(b)) => {
                // `Entity(a)` satisfies `Entity(b)` if `a` contains all the components of `b`,
                // or if `b` is `Entity([])` (generic entity).
                b.iter().all(|req| a.contains(req))
            }
            (Self::Optional(a), Self::Optional(b)) => a.is_compatible_with(b),
            // Implicit promotion T -> T?
            (a, Self::Optional(b)) => a.is_compatible_with(b),
            (Self::List(a), Self::List(b)) => a.is_compatible_with(b),
            (Self::Map(k1, v1), Self::Map(k2, v2)) => {
                k1.is_compatible_with(k2) && v1.is_compatible_with(v2)
            }
            (Self::Range(a), Self::Range(b)) => a.is_compatible_with(b),
            // An actor is written as text: `kind: actor = "enemies/orc.oxactor"`.
            (Self::String, Self::Actor) => true,
            _ => self == expected,
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool => write!(f, "bool"),
            Self::Int => write!(f, "int"),
            Self::Float => write!(f, "float"),
            Self::String => write!(f, "string"),
            Self::Vec2 => write!(f, "vec2"),
            Self::Vec3 => write!(f, "vec3"),
            Self::Vec4 => write!(f, "vec4"),
            Self::Quat => write!(f, "quat"),
            Self::Color => write!(f, "color"),
            Self::Duration => write!(f, "Duration"),
            Self::Angle => write!(f, "Angle"),
            Self::Entity(comps) if comps.is_empty() => write!(f, "entity"),
            Self::Entity(comps) => write!(f, "entity<{}>", comps.join(", ")),
            Self::Optional(inner) => write!(f, "{inner}?"),
            Self::List(inner) => write!(f, "[{inner}]"),
            Self::Map(k, v) => write!(f, "{{{k}: {v}}}"),
            Self::Range(inner) => write!(f, "Range<{inner}>"),
            Self::Asset(t) => write!(f, "asset<{t}>"),
            Self::Actor => write!(f, "actor"),
            Self::Named(n) => write!(f, "{n}"),
            Self::Void => write!(f, "()"),
            Self::Never => write!(f, "!"),
            Self::Unknown => write!(f, "?"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldSchema {
    pub name: String,
    pub ty: Type,
    pub doc: Option<String>,
    pub unit: Option<String>,
    pub range: Option<(f32, f32)>,
    #[serde(default)]
    pub cvar: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FnParamSchema {
    pub name: String,
    pub ty: Type,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FnSchema {
    pub name: String,
    pub params: Vec<FnParamSchema>,
    pub ret: Type,
    pub is_task: bool,
    pub doc: Option<String>,
    pub rust_source: Option<RustLocation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RustLocation {
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentSchema {
    pub name: String,
    pub doc: Option<String>,
    pub fields: Vec<FieldSchema>,
    pub methods: Vec<FnSchema>,
    pub rust_source: Option<RustLocation>,
}

impl FnSchema {
    /// Of the functions found in the sources of a game only the name is known
    /// ([`WorldSchema::add_rust_fns`]).
    pub fn has_known_params(&self) -> bool {
        !(self.params.is_empty() && self.ret == Type::Unknown)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorldSchema {
    pub components: HashMap<String, ComponentSchema>,
    pub functions: HashMap<String, FnSchema>,
    pub namespaces: HashMap<String, Vec<FnSchema>>,
    pub constants: HashMap<String, Type>,
    pub actors: Vec<ActorSchema>,
    pub actors_known: ActorsKnown,
    /// The Rust components that `spawn` can write, by short name, when they were
    /// asked to the game: the sources do not tell which ones there are.
    pub rust_components: HashMap<String, ComponentSchema>,
    /// Entity names present in the active scene (for completion/Ctrl+Click).
    pub scene_entities: Vec<String>,
}

impl WorldSchema {
    /// Populates the standard types, components and functions of OxideEngine.
    pub fn with_oxide_builtins() -> Self {
        let mut s = Self::default();
        // An argument that can be left out.
        let optional = |ty: Type| Type::Optional(Box::new(ty));

        s.register_component(ComponentSchema {
            name: "Transform".into(),
            doc: Some("Position, rotation and scale of the entity in the 3D world.".into()),
            fields: vec![
                FieldSchema {
                    name: "position".into(),
                    ty: Type::Vec3,
                    doc: Some("Position in world space (meters).".into()),
                    unit: Some("m".into()),
                    range: None,
                    cvar: None,
                },
                FieldSchema {
                    name: "rotation".into(),
                    ty: Type::Quat,
                    doc: Some("Orientation as a quaternion.".into()),
                    unit: None,
                    range: None,
                    cvar: None,
                },
                FieldSchema {
                    name: "scale".into(),
                    ty: Type::Vec3,
                    doc: Some("Local scale on the three axes.".into()),
                    unit: None,
                    range: None,
                    cvar: None,
                },
            ],
            methods: vec![FnSchema {
                name: "rotate_z".into(),
                params: vec![FnParamSchema {
                    name: "angle".into(),
                    ty: Type::Float,
                }],
                ret: Type::Void,
                is_task: false,
                doc: Some("Turns around the vertical axis (Z) by `angle` radians: positive to the right.".into()),
                rust_source: None,
            }],
            rust_source: None,
        });

        s.register_component(ComponentSchema {
            name: "NavAgent".into(),
            doc: Some("Navigation agent on the navmesh (crate `oxide_gameplay`).".into()),
            fields: vec![
                FieldSchema {
                    name: "speed".into(),
                    ty: Type::Float,
                    doc: Some("Desired speed in m/s.".into()),
                    unit: Some("m/s".into()),
                    range: Some((0.0, 50.0)),
                    cvar: None,
                },
                FieldSchema {
                    name: "destination".into(),
                    ty: Type::Optional(Box::new(Type::Vec3)),
                    doc: Some("Current destination on the navmesh.".into()),
                    unit: None,
                    range: None,
                    cvar: None,
                },
            ],
            methods: vec![
                FnSchema {
                    name: "move_to".into(),
                    params: vec![
                        FnParamSchema {
                            name: "point".into(),
                            ty: Type::Vec3,
                        },
                        FnParamSchema {
                            name: "speed".into(),
                            ty: optional(Type::Float),
                        },
                    ],
                    ret: Type::Bool,
                    is_task: true,
                    doc: Some("Moves the agent to `point` on the navmesh and suspends until it arrives.".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "follow".into(),
                    params: vec![
                        FnParamSchema {
                            name: "target".into(),
                            ty: Type::Entity(vec![]),
                        },
                        FnParamSchema {
                            name: "speed".into(),
                            ty: optional(Type::Float),
                        },
                    ],
                    ret: Type::Void,
                    is_task: false,
                    doc: Some("Updates the destination towards `target` for the current tick.".into()),
                    rust_source: None,
                },
            ],
            rust_source: None,
        });

        s.register_component(ComponentSchema {
            name: "Lifetime".into(),
            doc: Some("Despawns the entity automatically when the duration runs out.".into()),
            fields: vec![FieldSchema {
                name: "remaining".into(),
                ty: Type::Duration,
                doc: Some("Time left before the despawn.".into()),
                unit: Some("s".into()),
                range: None,
                cvar: None,
            }],
            methods: vec![],
            rust_source: None,
        });

        s.register_component(ComponentSchema {
            name: "Player".into(),
            doc: Some("The character that a player moves. In a match there are several: `find_nearest(Player)`, `for p in entities with Player`.".into()),
            fields: vec![],
            methods: vec![],
            rust_source: None,
        });

        s.namespaces.insert(
            "Physics".into(),
            vec![
                FnSchema {
                    name: "place".into(),
                    params: vec![
                        FnParamSchema { name: "body".into(), ty: Type::Entity(vec![]) },
                        FnParamSchema { name: "position".into(), ty: Type::Vec3 },
                        FnParamSchema { name: "rotation".into(), ty: optional(Type::Quat) },
                    ],
                    ret: Type::Void,
                    is_task: false,
                    doc: Some(
                        "Puts a body or a character somewhere else in the world, at rest: it loses its speed and is not drawn on its way there. Without a rotation it stays turned as it is."
                            .into(),
                    ),
                    rust_source: None,
                },
                FnSchema {
                    name: "raycast_any".into(),
                    params: vec![
                        FnParamSchema {
                            name: "from".into(),
                            ty: Type::Vec3,
                        },
                        FnParamSchema {
                            name: "to".into(),
                            ty: Type::Vec3,
                        },
                        FnParamSchema {
                            name: "ignore".into(),
                            ty: optional(Type::List(Box::new(Type::Entity(vec![])))),
                        },
                    ],
                    ret: Type::Bool,
                    is_task: false,
                    doc: Some(
                        "`true` if something solid stands between `from` and `to`: bodies, imported models, terrain. Sensors and the entities in `ignore` are left out."
                            .into(),
                    ),
                    rust_source: None,
                },
            ],
        );

        for f in [
            FnSchema {
                name: "lfo".into(),
                params: vec![
                    FnParamSchema { name: "shape".into(), ty: Type::Unknown },
                    FnParamSchema { name: "period".into(), ty: Type::Unknown },
                ],
                ret: Type::Float,
                is_task: false,
                doc: Some("Periodic oscillator 0..1 (`sine`, `triangle`, `saw`, `square`, `random`); `period` in beats of the clock, or a duration (`2s`).".into()),
                rust_source: None,
            },
            FnSchema {
                name: "mix".into(),
                params: vec![
                    FnParamSchema { name: "a".into(), ty: Type::Float },
                    FnParamSchema { name: "b".into(), ty: Type::Float },
                    FnParamSchema { name: "t".into(), ty: Type::Float },
                ],
                ret: Type::Float,
                is_task: false,
                doc: Some("Blend between `a` and `b` with factor `t`: numbers, vectors or colours.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "Light".into(),
                params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                ret: Type::Entity(vec!["PointLight".into()]),
                is_task: false,
                doc: Some("Selects a light of the scene by name (Live patch).".into()),
                rust_source: None,
            },
            FnSchema {
                name: "ParticleEffect".into(),
                params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                ret: Type::Entity(vec!["ParticleEffect".into()]),
                is_task: false,
                doc: Some("Selects a particle emitter of the scene by name.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "Fixture".into(),
                params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                ret: Type::Entity(vec!["Fixture".into()]),
                is_task: false,
                doc: Some("Selects a DMX fixture of the stage by name (Live patch): `dimmer`, `color`, `pan`, `tilt`, `zoom`, `gobo`, `strobe`.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "Projector".into(),
                params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                ret: Type::Entity(vec!["Projector".into()]),
                is_task: false,
                doc: Some("Selects a projector of the stage by name (Live patch): `brightness`, `fov`, `color`.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "Screen".into(),
                params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                ret: Type::Entity(vec!["Screen".into()]),
                is_task: false,
                doc: Some("Selects a screen of the stage by name (Live patch): `brightness`, `color`.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "Laser".into(),
                params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                ret: Type::Entity(vec!["LaserProjector".into()]),
                is_task: false,
                doc: Some("Selects a laser of the stage by name (Live patch): `shape`, `size`, `rotation`, `color`, `power`, `x`, `y`, `speed`.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "Material".into(),
                params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                ret: Type::Named("MaterialHandle".into()),
                is_task: false,
                doc: Some("Selects a material of the scene by name.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "vec3".into(),
                params: vec![
                    FnParamSchema { name: "x".into(), ty: Type::Float },
                    FnParamSchema { name: "y".into(), ty: Type::Float },
                    FnParamSchema { name: "z".into(), ty: Type::Float },
                ],
                ret: Type::Vec3,
                is_task: false,
                doc: Some("Builds a 3D vector (`Vec3`).".into()),
                rust_source: None,
            },
            FnSchema {
                name: "vec2".into(),
                params: vec![
                    FnParamSchema { name: "x".into(), ty: Type::Float },
                    FnParamSchema { name: "y".into(), ty: Type::Float },
                ],
                ret: Type::Vec2,
                is_task: false,
                doc: Some("Builds a 2D vector (`Vec2`).".into()),
                rust_source: None,
            },
            FnSchema {
                name: "distance".into(),
                params: vec![
                    FnParamSchema { name: "a".into(), ty: Type::Vec3 },
                    FnParamSchema { name: "b".into(), ty: Type::Vec3 },
                ],
                ret: Type::Float,
                is_task: false,
                doc: Some("Euclidean distance in meters between `a` and `b`.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "lerp".into(),
                params: vec![
                    FnParamSchema { name: "a".into(), ty: Type::Float },
                    FnParamSchema { name: "b".into(), ty: Type::Float },
                    FnParamSchema { name: "t".into(), ty: Type::Float },
                ],
                ret: Type::Float,
                is_task: false,
                doc: Some("Goes from `a` to `b` as `t` goes from 0 to 1: numbers, vectors or colours.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "clamp".into(),
                params: vec![
                    FnParamSchema { name: "x".into(), ty: Type::Float },
                    FnParamSchema { name: "min".into(), ty: Type::Float },
                    FnParamSchema { name: "max".into(), ty: Type::Float },
                ],
                ret: Type::Float,
                is_task: false,
                doc: Some("Clamps `x` to the range `[min, max]`.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "find_single".into(),
                params: vec![FnParamSchema {
                    name: "component".into(),
                    ty: Type::Unknown,
                }],
                ret: Type::Optional(Box::new(Type::Entity(vec![]))),
                is_task: false,
                doc: Some("Finds the only entity with that component in the scene.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "find_nearest".into(),
                params: vec![FnParamSchema {
                    name: "component".into(),
                    ty: Type::Unknown,
                }],
                ret: Type::Optional(Box::new(Type::Entity(vec![]))),
                is_task: false,
                doc: Some("Finds the entity with that component that is nearest to this one: `find_nearest(Player)`, when several people play.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "count".into(),
                params: vec![FnParamSchema {
                    name: "component".into(),
                    ty: Type::Unknown,
                }],
                ret: Type::Int,
                is_task: false,
                doc: Some("Counts the active entities that have the component.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "log".into(),
                params: vec![FnParamSchema {
                    name: "msg".into(),
                    ty: Type::Unknown,
                }],
                ret: Type::Void,
                is_task: false,
                doc: Some("Prints a message to the editor's Output Log.".into()),
                rust_source: None,
            },
        ] {
            s.functions.insert(f.name.clone(), f);
        }

        // Live namespaces (docs/live.md): inputs for signals and states,
        // music and level change (not allowed in signals: side effects).
        let live = |name: &str, params: &[(&str, Type)], ret: Type, doc: &str| FnSchema {
            name: name.into(),
            params: params.iter().map(|(n, t)| FnParamSchema { name: (*n).into(), ty: t.clone() }).collect(),
            ret,
            is_task: false,
            doc: Some(doc.into()),
            rust_source: None,
        };
        let band = Type::Named("AudioBand".into());
        let quantize = Type::Named("Quantize".into());
        s.namespaces.insert(
            "audio".into(),
            vec![
                live("bus", &[("name", Type::String)], Type::Float, "A mixer bus for the analysis: `audio.bus(\"Music\").band(Low)`; alone it is the RMS level 0..1. `\"Line In\"` is the microphone or line input (`a.line_in.enabled`)."),
                live("level", &[("bus", optional(Type::String))], Type::Float, "RMS level of a bus, 0..1."),
                live("peak", &[("bus", optional(Type::String))], Type::Float, "Peak level of a bus, 0..1."),
                live("band", &[("bus", Type::String), ("band", optional(band.clone()))], Type::Float, "Level of a band (Low 20-250 Hz, Mid 250 Hz-4 kHz, High 4-16 kHz), 0..1."),
                live("spectrum", &[("bus", Type::String), ("index", optional(Type::Int))], Type::Float, "One of the 16 logarithmic bands (30 Hz-16 kHz), 0..1."),
                live("onset", &[("bus", Type::String), ("band", optional(band.clone()))], Type::Float, "1 on the frame of a hit (onset) of the bus or of a band."),
                live("kick", &[("bus", optional(Type::String))], Type::Float, "1 on the frame of a low-band hit."),
                live("bpm", &[], Type::Float, "Tempo estimated from the hits (0 if unknown)."),
            ],
        );
        s.namespaces.insert(
            "clock".into(),
            vec![
                live("beats", &[], Type::Float, "Position of the musical clock in beats."),
                live("bar", &[], Type::Float, "Current bar, from 0."),
                live("beat", &[], Type::Float, "Beat inside the bar, from 0."),
                live("bpm", &[], Type::Float, "Tempo of the clock."),
                live("phase", &[("division", optional(Type::Float))], Type::Float, "0..1 inside a span of `division` beats (1 = a beat, 4 = a bar in 4/4)."),
                live("on_beat", &[("division", optional(Type::Float))], Type::Float, "1 on the frame a multiple of `division` beats is crossed."),
            ],
        );
        let section = Type::Named("SectionKind".into());
        s.namespaces.insert(
            "track".into(),
            vec![
                live("section", &[], Type::Float, "Kind of the current section of the analysed track: Intro 0, Build 1, Drop 2, Break 3, Outro 4 (-1 without one)."),
                live("section_index", &[], Type::Float, "Index of the current section in the track, from 0."),
                live("progress", &[], Type::Float, "0..1 through the current section."),
                live("beats_to_next", &[], Type::Float, "Beats to the next section."),
                live("seconds_to_next", &[], Type::Float, "Seconds to the next section."),
                live("beats_to_drop", &[], Type::Float, "Beats to the start of the next drop (9999 when none comes)."),
                live("seconds_to_drop", &[], Type::Float, "Seconds to the start of the next drop (9999 when none comes)."),
                live("on_drop", &[], Type::Float, "1 on the frame a drop starts."),
                live("on_section", &[], Type::Float, "1 on the frame a section starts."),
                live("energy", &[], Type::Float, "Loudness of the track around now, 0..1, from the analysis."),
                live("is", &[("kind", section)], Type::Float, "1 while the current section is `Intro`, `Build`, `Drop`, `Break` or `Outro`."),
                live("drop_ramp", &[("beats", optional(Type::Float))], Type::Float, "0 -> 1 over the last `beats` (16 by default) before the next drop: the tension of a build-up."),
                live("beats", &[], Type::Float, "Beats from the first downbeat of the track."),
                live("bar", &[], Type::Float, "Bar from the first downbeat, from 0."),
                live("playing", &[], Type::Float, "1 while an analysed track plays."),
            ],
        );
        s.namespaces.insert(
            "midi".into(),
            vec![
                live("cc", &[("channel", Type::Int), ("number", Type::Int)], Type::Float, "MIDI Control Change, 0..1 (channels from 1)."),
                live("note", &[("channel", Type::Int), ("note", Type::Int)], Type::Float, "Velocity 0..1 while the note is held."),
                live("bend", &[("channel", Type::Int)], Type::Float, "Pitch bend, -1..1."),
                live("control", &[("name", Type::String)], Type::Float, "A control named with MIDI learn (`oxide editor live.learn name=...`)."),
            ],
        );
        s.namespaces.insert(
            "osc".into(),
            vec![
                live("get", &[("address", Type::String), ("index", optional(Type::Int))], Type::Float, "Argument `index` (0 by default) of the last OSC message at `address`."),
                live("control", &[("name", Type::String)], Type::Float, "A control named with MIDI learn (MIDI or OSC)."),
            ],
        );
        s.namespaces.insert(
            "music".into(),
            vec![
                live("play", &[("path", Type::String), ("fade", optional(Type::Float)), ("bpm", optional(Type::Float))], Type::Void, "Plays a track of the Content on the Music bus (fade in seconds; with a tempo the clock follows it)."),
                live("crossfade", &[("path", Type::String), ("seconds", optional(Type::Float)), ("bpm", optional(Type::Float))], Type::Void, "Crossfades to a track."),
                live("queue", &[("path", Type::String), ("at", optional(quantize.clone())), ("bpm", optional(Type::Float))], Type::Void, "Plays a track at `next_beat`, `next_bar` or the `end` of the current one."),
                live("stop", &[("fade", optional(Type::Float))], Type::Void, "Stops the music."),
            ],
        );
        let camera_mode = Type::Named("CameraMode".into());
        s.namespaces.insert(
            "camera".into(),
            vec![
                live(
                    "mode",
                    &[("mode", camera_mode.clone()), ("seconds", optional(Type::Float))],
                    Type::Void,
                    "Moves the Cameraman to `ThirdPerson`, `TopDown` or `PointAndClick`, blending over `seconds` (without it, the camera's own transition time).",
                ),
                live("follow", &[("target", Type::Entity(vec![]))], Type::Void, "The Cameraman follows this entity (`self`, an entity found by name...)."),
                live("follow_named", &[("name", Type::String)], Type::Void, "The Cameraman follows the entity with this name; `\"\"`: back to the player."),
                live("follow_player", &[], Type::Void, "The Cameraman follows the player again."),
                live("move_to", &[("point", Type::Vec3)], Type::Void, "Point and Click: walks the followed character to this point, as a click on the ground."),
                live(
                    "view",
                    &[("camera", Type::String), ("seconds", optional(Type::Float)), ("curve", optional(Type::String))],
                    Type::Void,
                    "Looks through the camera with this name, gliding there over `seconds` (0: a cut) along a curve (`\"Ease Out\"`, `\"Back Out\"`, `\"0.4, 0, 0.2, 1\"`).",
                ),
                live(
                    "view_player",
                    &[("seconds", optional(Type::Float)), ("curve", optional(Type::String))],
                    Type::Void,
                    "Goes back to the player's camera, over `seconds` along a curve.",
                ),
                live(
                    "fade_to",
                    &[("camera", Type::String), ("seconds", optional(Type::Float)), ("curve", optional(Type::String))],
                    Type::Void,
                    "Goes to the camera with this name through black, in `seconds` there and back; `\"\"`: the player's.",
                ),
                live("play_rail", &[("name", optional(Type::String))], Type::Void, "Runs the Camera Rail with this name (its camera's); `\"\"`: all of them."),
                live("pause_rail", &[("name", optional(Type::String))], Type::Void, "Stops the Camera Rail with this name where it is."),
                live("stop_rail", &[("name", optional(Type::String))], Type::Void, "Stops the Camera Rail with this name and gives the view back to the player."),
                live("seek_rail", &[("name", Type::String), ("seconds", Type::Float)], Type::Void, "Takes the Camera Rail with this name to a moment of its run."),
            ],
        );
        s.namespaces.insert(
            "controls".into(),
            vec![
                live("player", &[("on", optional(Type::Bool))], Type::Void, "The player's keys and mouse on or off: during a dialog, an inventory, a shot."),
                live("show_mouse", &[("on", optional(Type::Bool))], Type::Void, "The mouse free and visible, instead of turning the camera."),
            ],
        );
        let agent = || ("agent", Type::Entity(vec![]));
        s.namespaces.insert(
            "ai".into(),
            vec![
                live("sees", &[agent(), ("other", Type::Entity(vec![]))], Type::Bool, "The agent sees the other now, and has noticed it (AI Senses)."),
                live("knows", &[agent(), ("other", Type::Entity(vec![]))], Type::Bool, "The agent knows of the other: it sees it, or remembers it, or was told."),
                live("enemy", &[agent()], optional(Type::Entity(vec![])), "The enemy the agent cares about most: the nearest in sight, or the one it is surest of."),
                live("enemy_place", &[agent()], optional(Type::Vec3), "Where the agent thinks that enemy is: the last place it knows."),
                live("heard", &[agent()], optional(Type::Vec3), "Where the last noise the agent heard came from."),
                live("noise", &[("at", Type::Vec3), ("radius", Type::Float), ("by", optional(Type::Entity(vec![])))], Type::Void, "Makes a noise that agents hear up to `radius` metres away; who hears it knows where `by` is."),
                live("ask", &[agent(), ("query", Type::String), ("key", Type::String), ("target", optional(Type::Entity(vec![])))], Type::Void, "Asks an AI Query (`.oxquery`) for the agent; the answer comes some frames later, under `key`."),
                live("waiting", &[agent(), ("key", Type::String)], Type::Bool, "The answer to the question `key` has not come yet."),
                live("answer", &[agent(), ("key", Type::String)], optional(Type::Vec3), "The best place the question `key` found; `none` while it waits and when nothing was good."),
            ],
        );
        s.namespaces.insert(
            "shaders".into(),
            vec![
                live("ready", &[], Type::Bool, "Every shader known so far is compiled, and what is in view has what it needs: a loading screen can close."),
                live("progress", &[], Type::Float, "0..1: how far the compilation of the shaders is. It never goes back."),
                live("done", &[], Type::Int, "Shaders compiled so far."),
                live("total", &[], Type::Int, "Shaders to compile; more can turn up while a level loads."),
            ],
        );
        s.namespaces.insert(
            "level".into(),
            vec![live("open", &[("path", Type::String), ("at", optional(quantize.clone()))], Type::Void, "Opens a level (`.scn.ron`); `@persistent` patches, clock and music go on.")],
        );
        for f in [
            live("noise", &[("speed", Type::Float), ("seed", Type::Float)], Type::Float, "Smooth random value 0..1, `speed` changes per second."),
            live("ramp", &[("period", Type::Float)], Type::Float, "0..1 ramp over `period` beats (or a duration)."),
            live("time", &[], Type::Float, "Seconds since the game started."),
            live("fixed_dt", &[], Type::Float, "Seconds of one step of the scripts."),
            live("sin", &[("x", Type::Float)], Type::Float, "Sine of an angle in radians."),
            live("cos", &[("x", Type::Float)], Type::Float, "Cosine of an angle in radians."),
            live("sqrt", &[("x", Type::Float)], Type::Float, "Square root."),
            live("abs", &[("x", Type::Float)], Type::Float, "The value without its sign."),
            live("on_beat", &[("division", optional(Type::Float))], Type::Float, "1 on the frame a multiple of `division` beats is crossed."),
            live("select", &[("index", Type::Float)], Type::Float, "The value at `index` among the following ones."),
            live("rgb", &[("r", Type::Float), ("g", Type::Float), ("b", Type::Float)], Type::Color, "A linear RGB colour."),
            live("hsv", &[("h", Type::Float), ("s", Type::Float), ("v", Type::Float)], Type::Color, "A colour from hue (0..1), saturation and value."),
            live("max", &[("a", Type::Float), ("b", Type::Float)], Type::Float, "The largest value."),
            live("min", &[("a", Type::Float), ("b", Type::Float)], Type::Float, "The smallest value."),
            live("Entity", &[("name", Type::String)], Type::Entity(vec![]), "An entity of the level by name (Live destination)."),
            live("Cvar", &[("name", Type::String)], Type::Named("CvarHandle".into()), "A console variable (Live destination)."),
            live(
                "Bus",
                &[("name", Type::String)],
                Type::Named("BusHandle".into()),
                "A bus of the audio mixer (Live destination): `volume_db`, `muted`, `low_pass.cutoff_hz`, `reverb.mix`…",
            ),
        ] {
            s.functions.insert(f.name.clone(), f);
        }
        s.namespaces.insert(
            "cvar".into(),
            vec![
                FnSchema {
                    name: "get".into(),
                    params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                    ret: Type::Float,
                    is_task: false,
                    doc: Some("Reads the numeric value of a console variable (`oxide_cvar`).".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "get_float".into(),
                    params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                    ret: Type::Float,
                    is_task: false,
                    doc: Some("Reads the `float` value of a console variable (`oxide_cvar`).".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "get_int".into(),
                    params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                    ret: Type::Int,
                    is_task: false,
                    doc: Some("Reads the `int` value of a console variable (`oxide_cvar`).".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "get_bool".into(),
                    params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                    ret: Type::Bool,
                    is_task: false,
                    doc: Some("Reads the `bool` value of a console variable (`oxide_cvar`).".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "get_string".into(),
                    params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                    ret: Type::String,
                    is_task: false,
                    doc: Some("Reads the text value of a console variable (`oxide_cvar`).".into()),
                    rust_source: None,
                },
            ],
        );
        s.namespaces.insert(
            "RenderSettings".into(),
            vec![],
        );
        for (k, t) in [
            ("sine", Type::Named("LfoShape".into())),
            ("triangle", Type::Named("LfoShape".into())),
            ("saw", Type::Named("LfoShape".into())),
            ("square", Type::Named("LfoShape".into())),
            ("random", Type::Named("LfoShape".into())),
            ("Low", Type::Named("AudioBand".into())),
            ("Mid", Type::Named("AudioBand".into())),
            ("High", Type::Named("AudioBand".into())),
            ("Intro", Type::Named("SectionKind".into())),
            ("Build", Type::Named("SectionKind".into())),
            ("Drop", Type::Named("SectionKind".into())),
            ("Break", Type::Named("SectionKind".into())),
            ("Outro", Type::Named("SectionKind".into())),
            ("now", Type::Named("Quantize".into())),
            ("next_beat", Type::Named("Quantize".into())),
            ("next_bar", Type::Named("Quantize".into())),
            ("end", Type::Named("Quantize".into())),
            ("ThirdPerson", Type::Named("CameraMode".into())),
            ("TopDown", Type::Named("CameraMode".into())),
            ("PointAndClick", Type::Named("CameraMode".into())),
            ("cubic_in_out", Type::Named("Ease".into())),
            ("linear", Type::Named("Ease".into())),
        ] {
            s.constants.insert(k.to_string(), t);
        }

        s
    }

    /// Built-in functions that only a `signal` or a `bind` computes: a state or a
    /// handler that calls them gets nothing.
    pub fn is_signal_only(&self, name: &str) -> bool {
        const SIGNAL_ONLY: &[&str] = &[
            "lfo", "ramp", "noise", "on_beat", "select", "rgb", "hsv", "Light", "ParticleEffect", "Fixture", "Projector",
            "Screen", "Laser", "Material", "Cvar", "Bus",
        ];
        // A game may register a function of its own with one of these names.
        SIGNAL_ONLY.contains(&name) && self.functions.get(name).is_some_and(|f| f.rust_source.is_none())
    }

    /// Adds the functions that the game exposes with `#[tarsia_fn]`, read from the Rust
    /// sources under `root` (the folder of the project). The import, the editor and
    /// the command line check the scripts without running the game, so they
    /// cannot ask it which functions it registers.
    pub fn add_rust_fns(&mut self, root: &std::path::Path) {
        for (name, source) in crate::rust_fns::scan(root) {
            let schema = FnSchema {
                name: name.clone(),
                params: Vec::new(),
                ret: Type::Unknown,
                is_task: false,
                doc: None,
                rust_source: Some(source),
            };
            match name.split_once('.') {
                Some((namespace, function)) => {
                    let list = self.namespaces.entry(namespace.to_owned()).or_default();
                    if !list.iter().any(|f| f.name == function) {
                        list.push(FnSchema { name: function.to_owned(), ..schema });
                    }
                }
                None if self.functions.get(&name).is_none_or(|f| f.rust_source.is_none()) => {
                    self.functions.insert(name, schema);
                }
                None => {}
            }
        }
    }

    pub fn register_component(&mut self, comp: ComponentSchema) {
        self.components.insert(comp.name.clone(), comp);
    }

    pub fn register_function(&mut self, func: FnSchema) {
        self.functions.insert(func.name.clone(), func);
    }

    pub fn register_tarsia_fn(&mut self, binding: crate::vm::TarsiaFnBinding) {
        let mut schema = (binding.schema)();
        if let Some((ns, fn_name)) = binding.name.split_once('.') {
            schema.name = fn_name.to_string();
            let list = self.namespaces.entry(ns.to_string()).or_default();
            list.retain(|f| f.name != fn_name);
            list.push(schema);
        } else {
            self.functions.insert(schema.name.clone(), schema);
        }
    }

    /// Adds the actors of the project: the files under `content`, and those that the Rust
    /// sources beside it declare with `add_actor`.
    pub fn add_actors(&mut self, content: &std::path::Path) {
        self.actors = crate::actors::scan(content);
        self.actors_known = ActorsKnown::Files;
    }

    /// The actors that a script can mean with `name` (see [`crate::actors::named`]).
    pub fn actors_named(&self, name: &str) -> Vec<&ActorSchema> {
        let found = crate::actors::named(name, self.actors.iter().map(|actor| actor.actor.as_str()));
        self.actors.iter().filter(|actor| found.contains(&actor.actor.as_str())).collect()
    }
}
