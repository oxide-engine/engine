//! Sistema di tipi di Tarsia e `WorldSchema` per componenti/funzioni Rust, prefab ed entità live.

use std::collections::HashMap;
use std::fmt;

use serde::{Deserialize, Serialize};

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
    /// Entità ECS; `with` elenca i componenti garantiti staticamente (type-narrowing).
    Entity(Vec<String>),
    Optional(Box<Type>),
    List(Box<Type>),
    Map(Box<Type>, Box<Type>),
    Range(Box<Type>),
    Asset(String),
    Prefab(String),
    Named(String),
    Void,
    Never,
    /// Tipo di recovery per evitare errori a cascata durante la digitazione.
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
                // `Entity(a)` soddisfa `Entity(b)` se `a` contiene tutti i componenti di `b`,
                // oppure se `b` è `Entity([])` (entità generica).
                b.iter().all(|req| a.contains(req))
            }
            (Self::Optional(a), Self::Optional(b)) => a.is_compatible_with(b),
            // Promozione implicita T -> T?
            (a, Self::Optional(b)) => a.is_compatible_with(b),
            (Self::List(a), Self::List(b)) => a.is_compatible_with(b),
            (Self::Map(k1, v1), Self::Map(k2, v2)) => {
                k1.is_compatible_with(k2) && v1.is_compatible_with(v2)
            }
            (Self::Range(a), Self::Range(b)) => a.is_compatible_with(b),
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
            Self::Prefab(t) => write!(f, "prefab<{t}>"),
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrefabSchema {
    pub name: String,
    pub asset_path: String,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorldSchema {
    pub components: HashMap<String, ComponentSchema>,
    pub functions: HashMap<String, FnSchema>,
    pub namespaces: HashMap<String, Vec<FnSchema>>,
    pub constants: HashMap<String, Type>,
    pub prefabs: HashMap<String, PrefabSchema>,
    /// Nomi di entità presenti nella scena attiva (per completamento/Ctrl+Click).
    pub scene_entities: Vec<String>,
}

impl WorldSchema {
    /// Popola i tipi, componenti e funzioni standard di OxideEngine.
    pub fn with_oxide_builtins() -> Self {
        let mut s = Self::default();

        s.register_component(ComponentSchema {
            name: "Transform".into(),
            doc: Some("Posizione, rotazione e scala dell'entità nel mondo 3D.".into()),
            fields: vec![
                FieldSchema {
                    name: "position".into(),
                    ty: Type::Vec3,
                    doc: Some("Posizione nello spazio mondo (metri).".into()),
                    unit: Some("m".into()),
                    range: None,
                    cvar: None,
                },
                FieldSchema {
                    name: "rotation".into(),
                    ty: Type::Quat,
                    doc: Some("Orientamento come quaternione.".into()),
                    unit: None,
                    range: None,
                    cvar: None,
                },
                FieldSchema {
                    name: "scale".into(),
                    ty: Type::Vec3,
                    doc: Some("Scala locale sui tre assi.".into()),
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
            doc: Some("Agente di navigazione su navmesh (crate `oxide_gameplay`).".into()),
            fields: vec![
                FieldSchema {
                    name: "speed".into(),
                    ty: Type::Float,
                    doc: Some("Velocità desiderata in m/s.".into()),
                    unit: Some("m/s".into()),
                    range: Some((0.0, 50.0)),
                    cvar: None,
                },
                FieldSchema {
                    name: "destination".into(),
                    ty: Type::Optional(Box::new(Type::Vec3)),
                    doc: Some("Destinazione corrente sulla navmesh.".into()),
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
                            ty: Type::Float,
                        },
                    ],
                    ret: Type::Bool,
                    is_task: true,
                    doc: Some("Sposta l'agente fino a `point` sulla navmesh e sospende fino all'arrivo.".into()),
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
                            ty: Type::Float,
                        },
                    ],
                    ret: Type::Void,
                    is_task: false,
                    doc: Some("Aggiorna la destinazione verso `target` per il tick corrente.".into()),
                    rust_source: None,
                },
            ],
            rust_source: None,
        });

        s.register_component(ComponentSchema {
            name: "Lifetime".into(),
            doc: Some("Distrugge automaticamente l'entità allo scadere della durata.".into()),
            fields: vec![FieldSchema {
                name: "remaining".into(),
                ty: Type::Duration,
                doc: Some("Tempo rimanente prima del despawn.".into()),
                unit: Some("s".into()),
                range: None,
                cvar: None,
            }],
            methods: vec![],
            rust_source: None,
        });

        s.register_component(ComponentSchema {
            name: "Player".into(),
            doc: Some("Marcatore del personaggio controllato dal giocatore.".into()),
            fields: vec![],
            methods: vec![],
            rust_source: None,
        });

        s.namespaces.insert(
            "Physics".into(),
            vec![FnSchema {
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
                        ty: Type::List(Box::new(Type::Entity(vec![]))),
                    },
                ],
                ret: Type::Bool,
                is_task: false,
                doc: Some("Restituisce `true` se il segmento `from -> to` colpisce un collider.".into()),
                rust_source: None,
            }],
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
                doc: Some("Miscela lineare tra `a` e `b` con fattore `t`.".into()),
                rust_source: None,
            },
            FnSchema {
                name: "Light".into(),
                params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                ret: Type::Entity(vec!["PointLight".into()]),
                is_task: false,
                doc: Some("Seleziona una luce della scena per nome (Live patch).".into()),
                rust_source: None,
            },
            FnSchema {
                name: "ParticleEffect".into(),
                params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                ret: Type::Entity(vec!["ParticleEffect".into()]),
                is_task: false,
                doc: Some("Seleziona un emettitore di particelle della scena per nome.".into()),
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
                doc: Some("Seleziona un materiale della scena per nome.".into()),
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
                doc: Some("Costruisce un vettore 3D (`Vec3`).".into()),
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
                doc: Some("Costruisce un vettore 2D (`Vec2`).".into()),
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
                doc: Some("Distanza euclidea in metri tra `a` e `b`.".into()),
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
                doc: Some("Interpolazione lineare tra `a` e `b`.".into()),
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
                doc: Some("Limita `x` nell'intervallo `[min, max]`.".into()),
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
                doc: Some("Cerca l'unica entità con quel componente nella scena.".into()),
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
                doc: Some("Conta le entità attive che possiedono il componente.".into()),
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
                doc: Some("Stampa un messaggio nell'Output Log dell'editor.".into()),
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
                live("level", &[("bus", Type::String)], Type::Float, "RMS level of a bus, 0..1."),
                live("peak", &[("bus", Type::String)], Type::Float, "Peak level of a bus, 0..1."),
                live("band", &[("bus", Type::String), ("band", band.clone())], Type::Float, "Level of a band (Low 20-250 Hz, Mid 250 Hz-4 kHz, High 4-16 kHz), 0..1."),
                live("spectrum", &[("bus", Type::String), ("index", Type::Int)], Type::Float, "One of the 16 logarithmic bands (30 Hz-16 kHz), 0..1."),
                live("onset", &[("bus", Type::String), ("band", band.clone())], Type::Float, "1 on the frame of a hit (onset) of the bus or of a band."),
                live("kick", &[("bus", Type::String)], Type::Float, "1 on the frame of a low-band hit."),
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
                live("phase", &[("division", Type::Float)], Type::Float, "0..1 inside a span of `division` beats (1 = a beat, 4 = a bar in 4/4)."),
                live("on_beat", &[("division", Type::Float)], Type::Float, "1 on the frame a multiple of `division` beats is crossed."),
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
                live("drop_ramp", &[("beats", Type::Float)], Type::Float, "0 -> 1 over the last `beats` (16 by default) before the next drop: the tension of a build-up."),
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
                live("get", &[("address", Type::String), ("index", Type::Int)], Type::Float, "Argument `index` (0 by default) of the last OSC message at `address`."),
                live("control", &[("name", Type::String)], Type::Float, "A control named with MIDI learn (MIDI or OSC)."),
            ],
        );
        s.namespaces.insert(
            "music".into(),
            vec![
                live("play", &[("path", Type::String), ("fade", Type::Float), ("bpm", Type::Float)], Type::Void, "Plays a track of the Content on the Music bus (fade in seconds; with a tempo the clock follows it)."),
                live("crossfade", &[("path", Type::String), ("seconds", Type::Float), ("bpm", Type::Float)], Type::Void, "Crossfades to a track."),
                live("queue", &[("path", Type::String), ("at", quantize.clone()), ("bpm", Type::Float)], Type::Void, "Plays a track at `next_beat`, `next_bar` or the `end` of the current one."),
                live("stop", &[("fade", Type::Float)], Type::Void, "Stops the music."),
            ],
        );
        s.namespaces.insert(
            "level".into(),
            vec![live("open", &[("path", Type::String), ("at", quantize.clone())], Type::Void, "Opens a level (`.scn.ron`); `@persistent` patches, clock and music go on.")],
        );
        for f in [
            live("noise", &[("speed", Type::Float), ("seed", Type::Float)], Type::Float, "Smooth random value 0..1, `speed` changes per second."),
            live("ramp", &[("period", Type::Float)], Type::Float, "0..1 ramp over `period` beats (or a duration)."),
            live("time", &[], Type::Float, "Seconds since the game started."),
            live("on_beat", &[("division", Type::Float)], Type::Float, "1 on the frame a multiple of `division` beats is crossed."),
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
                    doc: Some("Legge il valore numerico di una console variable (`oxide_cvar`).".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "get_float".into(),
                    params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                    ret: Type::Float,
                    is_task: false,
                    doc: Some("Legge il valore `float` di una console variable (`oxide_cvar`).".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "get_int".into(),
                    params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                    ret: Type::Int,
                    is_task: false,
                    doc: Some("Legge il valore `int` di una console variable (`oxide_cvar`).".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "get_bool".into(),
                    params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                    ret: Type::Bool,
                    is_task: false,
                    doc: Some("Legge il valore `bool` di una console variable (`oxide_cvar`).".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "get_string".into(),
                    params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                    ret: Type::String,
                    is_task: false,
                    doc: Some("Legge il valore testuale di una console variable (`oxide_cvar`).".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "set".into(),
                    params: vec![
                        FnParamSchema { name: "name".into(), ty: Type::String },
                        FnParamSchema { name: "value".into(), ty: Type::Unknown },
                    ],
                    ret: Type::Void,
                    is_task: false,
                    doc: Some("Imposta una console variable (soggetto alle capability della VM).".into()),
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
            ("cubic_in_out", Type::Named("Ease".into())),
            ("linear", Type::Named("Ease".into())),
        ] {
            s.constants.insert(k.to_string(), t);
        }

        s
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

    pub fn register_prefab(&mut self, prefab: PrefabSchema) {
        self.prefabs.insert(prefab.name.clone(), prefab);
    }
}
