//! Common pieces of the off-scene studios (thumbnails and the model
//! viewer): a glTF on a render layer of its own, its bounds, the lights.
//!
//! The studios sit far from the scene (below the level) and on render layers
//! that only their cameras see: the level's lights, shadows and GI do not
//! touch them, and they do not touch the level.

use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::RenderLayers;
use bevy::ecs::system::SystemParam;
use bevy::gltf::GltfAssetLabel;
use bevy::prelude::*;
use bevy::world_serialization::{WorldAsset, WorldAssetRoot, WorldInstanceReady};
use oxide_remote::EditorOnly;
use oxide_render::facet::{FacetAsset, FacetMesh3d};
use oxide_render::settings::RenderInternal;

/// The root of a glTF in a studio: its nodes go on the given layer.
#[derive(Component)]
pub struct StudioModel {
    pub layer: usize,
    /// Whether the model keeps the lights it carries. Thumbnails drop them:
    /// their cameras have no light clusters, and every point light counts in
    /// the clustering of the level camera, whatever its render layer.
    pub lights: bool,
}

/// The glTF scene has appeared.
#[derive(Component)]
pub struct StudioModelReady;

pub(crate) fn plugin(app: &mut App) {
    app.add_observer(mark_model_parts);
}

/// The glTF at `path` (a Content path) as a child of `parent`, on `layer`.
/// `lights: false` drops the lights the model carries.
pub fn spawn_model(
    commands: &mut Commands,
    server: &AssetServer,
    assets: Option<&crate::assets::ProjectAssets>,
    parent: Entity,
    path: &str,
    layer: usize,
    lights: bool,
) -> (Entity, Handle<WorldAsset>) {
    let logical = assets.map_or_else(|| path.to_owned(), |assets| assets.versioned(path));
    let scene = server.load(GltfAssetLabel::Scene(0).from_asset(logical));
    let entity = commands
        .spawn((
            Name::new("Studio Model"),
            Transform::default(),
            Visibility::default(),
            WorldAssetRoot(scene.clone()),
            StudioModel { layer, lights },
            layers(layer),
            RenderInternal,
            EditorOnly,
            ChildOf(parent),
        ))
        .id();
    (entity, scene)
}

/// The scene nodes go on the studio layer and stay out of the
/// Outliner, saved scenes and GI.
fn mark_model_parts(ready: On<WorldInstanceReady>, models: Query<&StudioModel>, children: Query<&Children>, mut commands: Commands) {
    let model = ready.entity;
    let Ok(studio) = models.get(model) else { return };
    for part in children.iter_descendants(model) {
        let mut part = commands.entity(part);
        part.insert((layers(studio.layer), RenderInternal, EditorOnly));
        if !studio.lights {
            part.remove::<(PointLight, SpotLight, RectLight)>();
        }
    }
    commands.entity(model).insert(StudioModelReady);
}

/// What is in a model and how big it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ModelInfo {
    pub min: Vec3,
    pub max: Vec3,
    pub meshes: u32,
    pub triangles: u64,
    pub materials: u32,
    /// Meshes of the levels of detail after the first: the numbers above are
    /// those of the first.
    pub lower_levels: u32,
}

impl ModelInfo {
    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    /// Radius of the sphere that contains the box (never zero).
    pub fn radius(&self) -> f32 {
        ((self.max - self.min).length() * 0.5).max(0.01)
    }
}

/// The parts of a model: normal meshes (with their box) or Facet ones.
#[derive(SystemParam)]
pub struct ModelParts<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    parts: Query<
        'w,
        's,
        (
            &'static GlobalTransform,
            Option<&'static Aabb>,
            Option<&'static Mesh3d>,
            Option<&'static FacetMesh3d>,
            Option<&'static MeshMaterial3d<StandardMaterial>>,
            Option<&'static oxide_render::material_graph::GraphMaterial>,
            Has<crate::lods::LowerLod>,
        ),
    >,
    meshes: Res<'w, Assets<Mesh>>,
    facets: Res<'w, Assets<FacetAsset>>,
}

impl ModelParts<'_, '_> {
    /// The bounds in world coordinates. `None` if there is not yet any
    /// part with a box.
    pub fn info(&self, model: Entity) -> Option<ModelInfo> {
        let mut info = ModelInfo { min: Vec3::INFINITY, max: Vec3::NEG_INFINITY, ..default() };
        let mut materials: Vec<String> = Vec::new();
        for part in self.children.iter_descendants(model) {
            let Ok((transform, aabb, mesh, facet, standard, graph, lower)) = self.parts.get(part) else { continue };
            if lower {
                info.lower_levels += 1;
                continue;
            }
            let local = match (aabb, facet) {
                (Some(aabb), _) => Some((Vec3::from(aabb.center - aabb.half_extents), Vec3::from(aabb.center + aabb.half_extents))),
                (None, Some(facet)) => self
                    .facets
                    .get(&facet.asset)
                    .and_then(|asset| asset.meshes.get(facet.mesh as usize))
                    .map(|data| (Vec3::from_array(data.aabb_min), Vec3::from_array(data.aabb_max))),
                (None, None) => None,
            };
            if mesh.is_none() && facet.is_none() {
                continue;
            }
            info.meshes += 1;
            info.triangles += match (mesh, facet) {
                // `try_`: of a mesh that is only on the graphics card nothing is left to count.
                (Some(mesh), _) => self.meshes.get(&mesh.0).map_or(0, |mesh| {
                    mesh.try_indices_option().map_or(0, |indices| indices.map_or_else(|| mesh.count_vertices(), |indices| indices.len())) as u64 / 3
                }),
                (None, Some(facet)) => self
                    .facets
                    .get(&facet.asset)
                    .and_then(|asset| asset.meshes.get(facet.mesh as usize))
                    .map_or(0, |data| data.source_triangles),
                _ => 0,
            };
            let material = match (graph, standard) {
                (Some(graph), _) => Some(graph.material.clone()),
                (None, Some(standard)) => Some(format!("{:?}", standard.0.id())),
                _ => None,
            };
            if let Some(material) = material
                && !materials.contains(&material)
            {
                materials.push(material);
            }
            let Some((low, high)) = local else { continue };
            for corner in 0..8 {
                let point = Vec3::new(
                    if corner & 1 == 0 { low.x } else { high.x },
                    if corner & 2 == 0 { low.y } else { high.y },
                    if corner & 4 == 0 { low.z } else { high.z },
                );
                let world = transform.transform_point(point);
                info.min = info.min.min(world);
                info.max = info.max.max(world);
            }
        }
        info.materials = materials.len() as u32;
        info.min.is_finite().then_some(info)
    }
}

/// The render layers of a studio. `RenderLayers::layer` stops at layer 63
/// (it panics beyond): this works for any layer.
pub fn layers(layer: usize) -> RenderLayers {
    RenderLayers::none().with(layer)
}

/// The light of the studios' pictures: a key light and a fill light, on
/// `layers` (one studio, or several sharing them: Bevy lights at most ten
/// directional lights).
pub fn spawn_lights(commands: &mut Commands, parent: Entity, layers: RenderLayers, shadows: bool) -> [Entity; 2] {
    [("Key", 6000.0, Vec3::new(-0.5, 0.6, -0.8), shadows), ("Fill", 1500.0, Vec3::new(0.3, -0.8, -0.2), false)].map(|(name, illuminance, direction, shadows)| {
        commands
            .spawn((
                Name::new(format!("Studio {name} Light")),
                DirectionalLight { illuminance, shadow_maps_enabled: shadows, ..default() },
                Transform::default().looking_to(direction, oxide_axes::UP),
                layers.clone(),
                RenderInternal,
                EditorOnly,
                ChildOf(parent),
            ))
            .id()
    })
}

/// The place of a camera that looks at `target` from `distance`: with no angles
/// it sees the front of a model, `yaw` degrees move it to its right around the
/// vertical axis and `pitch` degrees raise it.
pub fn orbit(target: Vec3, yaw: f32, pitch: f32, distance: f32) -> Transform {
    let (yaw, pitch) = (yaw.to_radians(), pitch.clamp(-89.0, 89.0).to_radians());
    let away = Vec3::new(yaw.cos() * pitch.cos(), -yaw.sin() * pitch.cos(), pitch.sin());
    Transform::from_translation(target + away * distance).looking_at(target, oxide_axes::UP)
}

/// The distance at which a sphere of radius `radius` (almost) fills a vertical
/// field of view of `fov` radians.
pub fn fit_distance(radius: f32, fov: f32) -> f32 {
    radius / (fov * 0.5).sin() * 1.04
}

/// Rows without the padding of the GPU read (multiples of 256 bytes).
pub fn unpad(data: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let row = width as usize * 4;
    let padded = row.next_multiple_of(256);
    let height = height as usize;
    if height == 0 || data.len() < padded * (height - 1) + row {
        return None;
    }
    let mut out = Vec::with_capacity(row * height);
    for y in 0..height {
        out.extend_from_slice(&data[y * padded..y * padded + row]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sphere_fills_the_view() {
        let distance = fit_distance(1.0, 30f32.to_radians());
        // The edge of the sphere sits just inside the half field of view.
        let half = (1.0 / distance).asin();
        assert!(half < 15f32.to_radians() && half > 14f32.to_radians(), "{}", half.to_degrees());
    }

    #[test]
    fn the_orbit_looks_at_the_target() {
        let eye = orbit(Vec3::new(1.0, 2.0, 3.0), 35.0, 20.0, 5.0);
        assert!((eye.translation.distance(Vec3::new(1.0, 2.0, 3.0)) - 5.0).abs() < 1e-4);
        assert!(eye.translation.z > 3.0 && eye.translation.x > 1.0 && eye.translation.y < 2.0);
        let forward = eye.forward();
        assert!((forward.dot((Vec3::new(1.0, 2.0, 3.0) - eye.translation).normalize()) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn padding_goes_away() {
        let mut data = vec![0u8; 256 + 8];
        data[0] = 7;
        data[256] = 9;
        assert_eq!(unpad(&data, 2, 2), Some(vec![7, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0]));
        assert_eq!(unpad(&data[..100], 2, 2), None);
    }
}
