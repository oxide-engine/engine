//! The collision of a model: the settings kept in the asset registry and the
//! `<model>.collision` file that the import writes next to the processed model.
//!
//! The file is small and has no dependency on the physics engine: the import
//! writes it, the game turns it into colliders, the editor lists its shapes.
//! Everything is in the model's own space (X forward, Y right, Z up, metres).

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

/// The extension added to the path of a model: `props/crate.glb.collision`.
pub const COLLISION_EXTENSION: &str = "collision";

/// The collision file of a model.
pub fn collision_path(model: &str) -> String {
    format!("{model}.{COLLISION_EXTENSION}")
}

/// Convex pieces a decomposition may use when the settings do not say.
pub const DEFAULT_MAX_HULLS: u32 = 16;
/// The highest number of convex pieces that can be asked for.
pub const MAX_HULLS_LIMIT: u32 = 128;

/// Where the collision of a model comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionMode {
    /// Only the shapes in the file (`UCX_`, `UBX_`, `USP_`, `UCP_`): a model
    /// without them has no collision. It is what a model whose settings say
    /// nothing gets.
    #[default]
    File,
    /// The shapes in the file, else shapes that suit the model: a box, a
    /// sphere or convex pieces for props, the exact triangles for buildings,
    /// nothing for characters and leaves. New models get it.
    Auto,
    /// No collision, whatever the file has.
    None,
    /// One box around the model.
    Box,
    /// One sphere around the model.
    Sphere,
    /// One capsule along the longest side of the model.
    Capsule,
    /// One convex hull.
    Hull,
    /// Several convex hulls that follow the shape.
    Hulls,
    /// The triangles of the model. Only for things that do not move: a moving
    /// body gets the hull of the model instead.
    Mesh,
}

impl CollisionMode {
    pub const ALL: [Self; 9] =
        [Self::Auto, Self::File, Self::Box, Self::Sphere, Self::Capsule, Self::Hull, Self::Hulls, Self::Mesh, Self::None];

    /// The name in the registry and the control API.
    pub fn key(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Auto => "auto",
            Self::None => "none",
            Self::Box => "box",
            Self::Sphere => "sphere",
            Self::Capsule => "capsule",
            Self::Hull => "hull",
            Self::Hulls => "hulls",
            Self::Mesh => "mesh",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }
}

/// A shape that can be added by hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimpleShape {
    Box,
    Sphere,
    Capsule,
}

impl SimpleShape {
    pub const ALL: [Self; 3] = [Self::Box, Self::Sphere, Self::Capsule];

    pub fn key(self) -> &'static str {
        match self {
            Self::Box => "box",
            Self::Sphere => "sphere",
            Self::Capsule => "capsule",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|shape| shape.key() == key)
    }

    /// The name shown for it, and the start of the name of a new shape.
    pub fn label(self) -> &'static str {
        match self {
            Self::Box => "Box",
            Self::Sphere => "Sphere",
            Self::Capsule => "Capsule",
        }
    }
}

/// A shape added by hand to a model. What is left out fits the model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AddedShape {
    pub name: String,
    pub shape: SimpleShape,
    /// The centre, in metres in the model's axes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 3]>,
    /// Roll, pitch and yaw in degrees (turns around X, Y and Z).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<[f32; 3]>,
    /// The full size along X, Y and Z. A sphere uses the largest, a capsule
    /// is as tall as Z and as wide as the larger of X and Y.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<[f32; 3]>,
}

/// The collision settings of a model, among its import settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CollisionSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<CollisionMode>,
    /// The most convex pieces of `hulls` and `auto` (default 16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hulls: Option<u32>,
    /// Shapes added by hand, on top of the ones of the mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<AddedShape>,
    /// Names of the shapes of the mode that were removed by hand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

impl CollisionSettings {
    /// The settings of a model that is new to a project.
    pub fn for_new_model() -> Self {
        Self { mode: Some(CollisionMode::Auto), ..Self::default() }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn max_hulls(&self) -> u32 {
        self.max_hulls.unwrap_or(DEFAULT_MAX_HULLS).clamp(1, MAX_HULLS_LIMIT)
    }
}

/// The form of one collision shape.
#[derive(Clone, Debug, PartialEq)]
pub enum CollisionGeometry {
    Box { half: [f32; 3] },
    Sphere { radius: f32 },
    /// Upright along the shape's own Z; `half_height` is that of the straight part.
    Capsule { half_height: f32, radius: f32 },
    /// The corners of a convex solid.
    Hull { points: Vec<[f32; 3]> },
    Mesh { vertices: Vec<[f32; 3]>, indices: Vec<[u32; 3]> },
}

impl CollisionGeometry {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Box { .. } => "box",
            Self::Sphere { .. } => "sphere",
            Self::Capsule { .. } => "capsule",
            Self::Hull { .. } => "hull",
            Self::Mesh { .. } => "mesh",
        }
    }
}

/// One shape, placed in the space of the model.
#[derive(Clone, Debug, PartialEq)]
pub struct CollisionShape {
    pub name: String,
    pub position: [f32; 3],
    /// Quaternion (x, y, z, w).
    pub rotation: [f32; 4],
    pub geometry: CollisionGeometry,
    /// Added by hand, not made from the model.
    pub added: bool,
}

/// The whole collision of a model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CollisionAsset {
    pub shapes: Vec<CollisionShape>,
}

const MAGIC: &[u8; 4] = b"OXCO";

/// The header of a shape in the file: the numbers are in the data after it.
#[derive(Serialize, Deserialize)]
struct Header {
    name: String,
    kind: String,
    position: [f32; 3],
    rotation: [f32; 4],
    #[serde(default)]
    size: [f32; 3],
    #[serde(default)]
    points: usize,
    #[serde(default)]
    triangles: usize,
    #[serde(default)]
    added: bool,
}

impl CollisionAsset {
    /// `OXCO`, the length of the JSON header, the header, then the points
    /// (`f32`) and the triangles (`u32`) of every shape in order.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut data = Vec::new();
        let mut headers = Vec::new();
        for shape in &self.shapes {
            let mut header = Header {
                name: shape.name.clone(),
                kind: shape.geometry.key().to_owned(),
                position: shape.position,
                rotation: shape.rotation,
                size: [0.0; 3],
                points: 0,
                triangles: 0,
                added: shape.added,
            };
            let mut push = |points: &[[f32; 3]]| data.extend(points.iter().flatten().flat_map(|v| v.to_le_bytes()));
            match &shape.geometry {
                CollisionGeometry::Box { half } => header.size = *half,
                CollisionGeometry::Sphere { radius } => header.size = [*radius, 0.0, 0.0],
                CollisionGeometry::Capsule { half_height, radius } => header.size = [*radius, 0.0, *half_height],
                CollisionGeometry::Hull { points } => {
                    header.points = points.len();
                    push(points);
                }
                CollisionGeometry::Mesh { vertices, indices } => {
                    header.points = vertices.len();
                    header.triangles = indices.len();
                    push(vertices);
                    data.extend(indices.iter().flatten().flat_map(|i| i.to_le_bytes()));
                }
            }
            headers.push(header);
        }
        let json = serde_json::to_vec(&headers).expect("collision headers serialize");
        let mut out = Vec::with_capacity(8 + json.len() + data.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&json);
        out.extend_from_slice(&data);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        if bytes.get(..4) != Some(MAGIC) {
            bail!("not a collision file");
        }
        let length = u32::from_le_bytes(bytes.get(4..8).context("truncated collision file")?.try_into()?) as usize;
        let headers: Vec<Header> = serde_json::from_slice(bytes.get(8..8 + length).context("truncated collision file")?)?;
        let mut data = &bytes[8 + length..];
        let mut words = |count: usize| -> anyhow::Result<Vec<[[u8; 4]; 3]>> {
            let size = count.checked_mul(12).context("invalid collision file")?;
            let (now, rest) = data.split_at_checked(size).context("truncated collision file")?;
            data = rest;
            Ok(now.chunks_exact(12).map(|v| [0, 4, 8].map(|at| [v[at], v[at + 1], v[at + 2], v[at + 3]])).collect())
        };
        let mut shapes = Vec::with_capacity(headers.len());
        for header in headers {
            let points: Vec<[f32; 3]> = words(header.points)?.into_iter().map(|v| v.map(f32::from_le_bytes)).collect();
            let indices: Vec<[u32; 3]> = words(header.triangles)?.into_iter().map(|v| v.map(u32::from_le_bytes)).collect();
            if indices.iter().flatten().any(|index| *index as usize >= points.len()) {
                bail!("collision file with a triangle out of range");
            }
            let geometry = match header.kind.as_str() {
                "box" => CollisionGeometry::Box { half: header.size },
                "sphere" => CollisionGeometry::Sphere { radius: header.size[0] },
                "capsule" => CollisionGeometry::Capsule { half_height: header.size[2], radius: header.size[0] },
                "hull" => CollisionGeometry::Hull { points },
                "mesh" => CollisionGeometry::Mesh { vertices: points, indices },
                other => bail!("unknown collision shape {other:?}"),
            };
            shapes.push(CollisionShape { name: header.name, position: header.position, rotation: header.rotation, geometry, added: header.added });
        }
        Ok(Self { shapes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(name: &str, geometry: CollisionGeometry) -> CollisionShape {
        CollisionShape { name: name.into(), position: [1.0, 2.0, 3.0], rotation: [0.0, 0.0, 0.0, 1.0], geometry, added: name == "Box" }
    }

    #[test]
    fn a_collision_file_round_trips() {
        let points = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.5]];
        let asset = CollisionAsset {
            shapes: vec![
                shape("Box", CollisionGeometry::Box { half: [1.0, 2.0, 3.0] }),
                shape("UCX_a", CollisionGeometry::Hull { points: points.clone() }),
                shape("Ball", CollisionGeometry::Sphere { radius: 0.5 }),
                shape("Mesh", CollisionGeometry::Mesh { vertices: points, indices: vec![[0, 1, 2], [0, 2, 3]] }),
                shape("Pill", CollisionGeometry::Capsule { half_height: 0.6, radius: 0.3 }),
            ],
        };
        let bytes = asset.to_bytes();
        assert_eq!(CollisionAsset::from_bytes(&bytes).unwrap(), asset);
        assert!(CollisionAsset::from_bytes(&bytes[..bytes.len() - 4]).is_err());
        assert!(CollisionAsset::from_bytes(b"glTF").is_err());
        assert_eq!(CollisionAsset::from_bytes(&CollisionAsset::default().to_bytes()).unwrap().shapes.len(), 0);
    }

    #[test]
    fn keys_match_the_registry() {
        for mode in CollisionMode::ALL {
            assert_eq!(CollisionMode::from_key(mode.key()), Some(mode));
            assert_eq!(serde_json::to_value(mode).unwrap(), mode.key());
        }
        for shape in SimpleShape::ALL {
            assert_eq!(SimpleShape::from_key(shape.key()), Some(shape));
            assert_eq!(serde_json::to_value(shape).unwrap(), shape.key());
        }
        assert!(CollisionSettings::default().is_empty());
        assert!(!CollisionSettings::for_new_model().is_empty());
    }
}
