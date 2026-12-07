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
                name: "rotate_y".into(),
                params: vec![FnParamSchema {
                    name: "angle".into(),
                    ty: Type::Float,
                }],
                ret: Type::Void,
                is_task: false,
                doc: Some("Ruota attorno all'asse Y di `angle` radianti.".into()),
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
                    FnParamSchema { name: "period".into(), ty: Type::Duration },
                ],
                ret: Type::Float,
                is_task: false,
                doc: Some("Oscillatore periodico (`sine`, `triangle`, `saw`, `square`, `random`).".into()),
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

        // Namespace Live (docs/live.md) e cvar
        s.namespaces.insert(
            "audio".into(),
            vec![FnSchema {
                name: "bus".into(),
                params: vec![FnParamSchema { name: "name".into(), ty: Type::String }],
                ret: Type::Float,
                is_task: false,
                doc: Some("Legge l'analizzatore audio di un bus del mixer.".into()),
                rust_source: None,
            }],
        );
        s.namespaces.insert(
            "clock".into(),
            vec![
                FnSchema {
                    name: "beats".into(),
                    params: vec![],
                    ret: Type::Float,
                    is_task: false,
                    doc: Some("Posizione corrente del transport musicale in battiti.".into()),
                    rust_source: None,
                },
                FnSchema {
                    name: "bar".into(),
                    params: vec![],
                    ret: Type::Int,
                    is_task: false,
                    doc: Some("Numero della battuta corrente.".into()),
                    rust_source: None,
                },
            ],
        );
        s.namespaces.insert(
            "midi".into(),
            vec![FnSchema {
                name: "cc".into(),
                params: vec![
                    FnParamSchema { name: "channel".into(), ty: Type::Int },
                    FnParamSchema { name: "number".into(), ty: Type::Int },
                ],
                ret: Type::Float,
                is_task: false,
                doc: Some("Legge un Control Change MIDI normalizzato 0..1.".into()),
                rust_source: None,
            }],
        );
        s.namespaces.insert(
            "osc".into(),
            vec![FnSchema {
                name: "get".into(),
                params: vec![FnParamSchema { name: "address".into(), ty: Type::String }],
                ret: Type::Float,
                is_task: false,
                doc: Some("Legge un valore scalare ricevuto via OSC.".into()),
                rust_source: None,
            }],
        );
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
