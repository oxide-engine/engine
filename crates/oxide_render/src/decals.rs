//! Decals: images projected onto the surfaces, as a component of plain data
//! saved in the scene ([`Decal`]).
//!
//! A decal projects along its local **−Z**. Seen from its +Z side the top of the
//! picture is the local **+X** and its right the local **+Y**: with no rotation
//! it lies on the ground and reads looking forward; on a wall +Z comes out of
//! the wall and +X points up. The scale of the `Transform` is the size: X the
//! height of the picture, Y its width, Z the depth of the box (`Clustered`).
//!
//! Three kinds, the first two Bevy's own:
//! - `Forward` (default): a quad in the XY plane of the entity (1×1 m, scaled
//!   by the `Transform`) that blends with the depth of the scene. It is drawn
//!   after the lighting, so it works on the pixels of Facet and with Patina. It
//!   needs the depth prepass on the camera (the deferred ones have it).
//! - `Clustered`: a 1×1×1 cube, applied in the material of Bevy's meshes
//!   (forward and deferred). It does not reach the pixels of Facet, which
//!   writes the G-buffer by itself. It needs Bevy's `pbr_clustered_decals`
//!   feature, which the engine does not enable: without it nothing is drawn.
//! - `Ground`: drawn in the runtime virtual texture of the terrain under it, from above,
//!   whatever the height of the entity. It follows the ground and the relief of its layers,
//!   costs nothing however many there are, and what blends with the ground blends with it
//!   too. It is only seen on a terrain that has the virtual texture on.
//!
//! The image is a path of the Content: `decals/crack.png` loads the imported
//! texture (`decals/crack.ktx2`).

use bevy::asset::RenderAssetUsages;
use bevy::light::ClusteredDecal;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::decal::{ForwardDecal, ForwardDecalMaterial, ForwardDecalMaterialExt};
use bevy::pbr::ExtendedMaterial;
use bevy::prelude::*;

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum DecalKind {
    #[default]
    Forward,
    Clustered,
    Ground,
}

#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, Visibility)]
pub struct Decal {
    pub kind: DecalKind,
    /// Color texture (with alpha), path in the Content; empty = color only.
    pub image: String,
    /// Multiplies the image (forward). The alpha sets the opacity.
    pub color: Color,
    /// Forward: distance from the decal plane (metres) at which the surface no
    /// longer takes it; fades linearly up to there. Bevy uses 8 m by default,
    /// too much for a decal on a wall: here 0.5.
    pub depth_fade: f32,
    /// Normal map, path in the Content; empty = the shape of the surface.
    pub normal: String,
    /// Ground: occlusion in red and roughness in green, path in the Content.
    pub surface: String,
    /// Ground: multiplies the roughness of the texture.
    pub roughness: f32,
    /// Ground: where two are in the same place, the one with the higher order is on top.
    pub order: i32,
}

impl Default for Decal {
    fn default() -> Self {
        Self { kind: DecalKind::Forward, image: String::new(), color: Color::WHITE, depth_fade: 0.5, normal: String::new(), surface: String::new(), roughness: 0.9, order: 0 }
    }
}

/// The logical path of a Content texture: imported LDR images
/// become KTX2 with the same name.
pub fn content_texture_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let path = path.trim_start_matches('/').to_owned();
    match path.rsplit_once('.') {
        Some((stem, ext)) if matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg") => format!("{stem}.ktx2"),
        _ => path,
    }
}

pub struct DecalPlugin;

impl Plugin for DecalPlugin {
    fn build(&self, app: &mut App) {
        use crate::shader_complexity::ShaderComplexityAppExt;
        app.register_type::<Decal>()
            .add_systems(PostUpdate, build_decals)
            // A forward decal is a quad on a surface: the view leaves it as it is.
            .skip_shader_complexity::<ForwardDecalMaterial<StandardMaterial>>();
    }
}

type BevyDecal = (ForwardDecal, MeshMaterial3d<ForwardDecalMaterial<StandardMaterial>>, Mesh3d, ClusteredDecal);

/// The 1×1 m quad of a forward decal: normal +Z, the top of the picture towards
/// +X and its right towards +Y (Bevy's own lies in the XZ plane and would read
/// mirrored).
fn decal_quad() -> Mesh {
    let corners = [(0.5, -0.5), (0.5, 0.5), (-0.5, 0.5), (-0.5, -0.5)];
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, corners.map(|(x, y)| [x, y, 0.0]).to_vec())
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 4])
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, corners.map(|(x, y)| [y + 0.5, 0.5 - x]).to_vec())
        // Tangent: the right of the picture; `w` makes the bitangent its top.
        .with_inserted_attribute(Mesh::ATTRIBUTE_TANGENT, vec![[0.0, 1.0, 0.0, -1.0]; 4])
        .with_inserted_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]))
}

/// Builds Bevy's components for new or changed decals, and removes them from
/// the entities that lost their `Decal`. `built` remembers what was built (a
/// map and not a component: the editor does not show it).
fn build_decals(
    mut commands: Commands,
    decals: Query<(Entity, &Decal)>,
    assets: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ForwardDecalMaterial<StandardMaterial>>>,
    mut quad: Local<Option<Handle<Mesh>>>,
    mut built: Local<bevy::platform::collections::HashMap<Entity, Decal>>,
) {
    let mut seen = Vec::new();
    for (entity, decal) in &decals {
        seen.push(entity);
        if built.get(&entity) == Some(decal) {
            continue;
        }
        let load = |path: &str| -> Option<Handle<Image>> { (!path.trim().is_empty()).then(|| assets.load(content_texture_path(path))) };
        let image = load(&decal.image);
        let mut e = commands.entity(entity);
        e.remove::<BevyDecal>();
        match decal.kind {
            DecalKind::Forward => {
                let material = materials.add(ExtendedMaterial {
                    base: StandardMaterial {
                        base_color: decal.color,
                        base_color_texture: image,
                        normal_map_texture: load(&decal.normal),
                        alpha_mode: AlphaMode::Blend,
                        ..default()
                    },
                    extension: ForwardDecalMaterialExt { depth_fade_factor: decal.depth_fade.max(1e-3) },
                });
                let quad = quad.get_or_insert_with(|| meshes.add(decal_quad())).clone();
                e.insert((ForwardDecal, Mesh3d(quad), MeshMaterial3d(material)));
            }
            DecalKind::Clustered => {
                e.insert(ClusteredDecal { base_color_texture: image, ..default() });
            }
            // The terrain draws it (`oxide_terrain::writers`).
            DecalKind::Ground => {}
        }
        built.insert(entity, decal.clone());
    }
    let gone: Vec<Entity> = built.keys().copied().filter(|e| !seen.contains(e)).collect();
    for entity in gone {
        built.remove(&entity);
        if let Ok(mut e) = commands.get_entity(entity) {
            e.remove::<BevyDecal>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_have_no_conflicts() {
        IntoSystem::into_system(build_decals).initialize(&mut World::new());
    }

    /// The quad faces +Z and its tangents follow its picture.
    #[test]
    fn the_quad_reads_from_above() {
        let mesh = decal_quad();
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(p)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else { panic!() };
        let i: Vec<usize> = mesh.indices().unwrap().iter().collect();
        for t in i.chunks_exact(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from_array(p[i]));
            assert!((b - a).cross(c - a).z > 0.0);
        }
        let generated = decal_quad().with_generated_tangents().unwrap();
        let tangents = |mesh: &Mesh| match mesh.attribute(Mesh::ATTRIBUTE_TANGENT) {
            Some(bevy::mesh::VertexAttributeValues::Float32x4(t)) => t.clone(),
            _ => panic!(),
        };
        for (ours, theirs) in tangents(&mesh).iter().zip(tangents(&generated)) {
            assert!(Vec4::from_array(*ours).abs_diff_eq(Vec4::from_array(theirs), 1e-4), "{ours:?} {theirs:?}");
        }
    }

    #[test]
    fn texture_paths() {
        assert_eq!(content_texture_path("decals/crack.png"), "decals/crack.ktx2");
        assert_eq!(content_texture_path("\\decals\\a.JPG"), "decals/a.ktx2");
        assert_eq!(content_texture_path("probes/x.ktx2"), "probes/x.ktx2");
    }
}
