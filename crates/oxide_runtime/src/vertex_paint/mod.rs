//! Vertex colours painted on an object of the level (#130, `docs/vertex-paint.md`).
//!
//! [`VertexPaint`] sits on the object: a shape, or the root of a model, whose meshes are
//! made again at every load. It is saved with the level, or with the actor the object
//! belongs to; the model keeps its own colours, and so do its other copies. What each
//! mesh is drawn with is [`PaintedVertices`], which this module makes out of it.
//!
//! [`brush`] is the brush of the editor, [`methods`] what a program can ask.

mod brush;
mod methods;

use std::sync::Arc;

use bevy::prelude::*;
use oxide_remote::AssetPart;
use oxide_render::facet::{FacetAsset, FacetMesh3d};
use oxide_render::vertex_paint::{MESH_GRID, PaintColors, PaintedVertices};

pub use methods::register;

use crate::actors::ActorPart;

/// The colours painted on an object, by mesh.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct VertexPaint {
    pub meshes: Vec<MeshPaint>,
}

/// The colours painted on one mesh of an object.
#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct MeshPaint {
    /// The names of the nodes from the object to the mesh; empty for the object itself.
    pub mesh: String,
    /// The places are on a grid of 2^-`grid` metres.
    pub grid: i32,
    /// The colour of the vertices that are not in `colors`, when the mesh was filled.
    pub fill: Option<[u8; 4]>,
    /// The places and their colours ([`PaintColors::to_text`]).
    pub colors: String,
}

impl MeshPaint {
    fn of(mesh: &str, colors: &PaintColors) -> Self {
        Self { mesh: mesh.to_owned(), grid: colors.grid(), fill: colors.fill(), colors: colors.to_text() }
    }

    fn read(&self) -> Option<PaintColors> {
        PaintColors::from_text(self.grid, self.fill, &self.colors)
    }
}

impl VertexPaint {
    fn get(&self, mesh: &str) -> Option<&MeshPaint> {
        self.meshes.iter().find(|paint| paint.mesh == mesh)
    }

    /// Replaces the colours of a mesh; without any the mesh leaves the list.
    fn set(&mut self, mesh: &str, colors: &PaintColors) {
        let new = (!colors.is_empty()).then(|| MeshPaint::of(mesh, colors));
        match (self.meshes.iter_mut().find(|paint| paint.mesh == mesh), new) {
            (Some(old), Some(new)) => *old = new,
            (None, Some(new)) => self.meshes.push(new),
            (Some(_), None) => self.meshes.retain(|paint| paint.mesh != mesh),
            (None, None) => {}
        }
    }
}

/// The object that a mesh belongs to: itself, or the instance of the model it is a piece
/// of. An object of an actor is an object.
fn owner_of(entity: Entity, part: Option<&AssetPart>, own_object: bool) -> Entity {
    part.filter(|_| !own_object).map_or(entity, |part| part.instance)
}

/// A mesh of an object.
struct MeshOf {
    entity: Entity,
    /// [`MeshPaint::mesh`].
    name: String,
    grid: i32,
}

/// The meshes of an object, each with its name.
fn meshes_of(world: &World, object: Entity) -> Vec<MeshOf> {
    let mut found = Vec::new();
    let mut stack = vec![(object, String::new())];
    while let Some((entity, name)) = stack.pop() {
        let Ok(at) = world.get_entity(entity) else { continue };
        let grid = match (at.get::<FacetMesh3d>(), at.contains::<Mesh3d>()) {
            (Some(facet), _) => world
                .get_resource::<Assets<FacetAsset>>()
                .and_then(|assets| assets.get(&facet.asset)?.meshes.get(facet.mesh as usize))
                .map(|mesh| mesh.position_precision),
            (None, mesh) => mesh.then_some(MESH_GRID),
        };
        if let Some(grid) = grid {
            found.push(MeshOf { entity, name: name.clone(), grid });
        }
        let Some(children) = at.get::<Children>() else { continue };
        let mut names: Vec<&str> = Vec::new();
        for child in children.iter() {
            let piece = world.get::<AssetPart>(child).is_some_and(|part| part.instance == object) && world.get::<ActorPart>(child).is_none();
            if !piece {
                continue;
            }
            let own = world.get::<Name>(child).map_or("", |name| name.as_str());
            // Two with the same name: the second is `Leg#1`.
            let before = names.iter().filter(|name| **name == own).count();
            names.push(own);
            let slash = if name.is_empty() { "" } else { "/" };
            let number = if before > 0 { format!("#{before}") } else { String::new() };
            stack.push((child, format!("{name}{slash}{own}{number}")));
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// Gives the meshes of an object the colours of its [`VertexPaint`].
fn show(world: &mut World, object: Entity) {
    let Ok(at) = world.get_entity(object) else { return };
    let paint = at.get::<VertexPaint>().cloned().unwrap_or_default();
    for mesh in meshes_of(world, object) {
        let saved = paint.get(&mesh.name);
        let colors = saved.and_then(MeshPaint::read).map(|colors| colors.on_grid(mesh.grid));
        if saved.is_some() && colors.is_none() {
            warn!("the vertex colours painted on {object} cannot be read: {:?}", mesh.name);
        }
        let mut entity = world.entity_mut(mesh.entity);
        match colors {
            Some(colors) if entity.get::<PaintedVertices>().is_none_or(|shown| *shown.0 != colors) => {
                entity.insert(PaintedVertices(Arc::new(colors)));
            }
            None if entity.contains::<PaintedVertices>() => {
                entity.remove::<PaintedVertices>();
            }
            _ => {}
        }
    }
}

/// The meshes that have just appeared: those of a model come after its object, and
/// Facet takes the place of theirs later still.
type NewMesh = Or<(Added<Mesh3d>, Added<FacetMesh3d>, Added<AssetPart>)>;

fn show_changes(
    changed: Query<Entity, Changed<VertexPaint>>,
    mut removed: RemovedComponents<VertexPaint>,
    new: Query<(Entity, Option<&AssetPart>, Has<ActorPart>), NewMesh>,
    painted: Query<(), With<VertexPaint>>,
    mut commands: Commands,
) {
    let mut objects: Vec<Entity> = changed.iter().chain(removed.read()).collect();
    if !painted.is_empty() {
        objects.extend(new.iter().map(|(entity, part, own)| owner_of(entity, part, own)).filter(|object| painted.contains(*object)));
    }
    objects.sort_unstable();
    objects.dedup();
    for object in objects {
        commands.queue(move |world: &mut World| show(world, object));
    }
}

/// The object of a mesh, in a world.
fn object_of(world: &World, mesh: Entity) -> Entity {
    owner_of(mesh, world.get(mesh), world.get::<ActorPart>(mesh).is_some())
}

pub fn plugin(app: &mut App) {
    app.register_type::<VertexPaint>();
    // Before the renderer looks at the meshes (`paint_meshes`, in PostUpdate).
    app.add_systems(Update, show_changes);
    brush::plugin(app);
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::vertex_paint::place_on;

    fn colors(at: Vec3) -> PaintColors {
        let mut colors = PaintColors::new(MESH_GRID);
        colors.set(place_on(MESH_GRID, at), [255, 0, 0, 255]);
        colors
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_systems(Update, show_changes);
        app
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(show_changes).initialize(&mut World::new());
    }

    /// The colours are of the object: each mesh of a model finds its own again when the
    /// model is loaded, whatever the order things appear in.
    #[test]
    fn the_pieces_of_a_model_find_their_colours() {
        let mut app = app();
        let mut paint = VertexPaint::default();
        paint.set("Body/Wheel#1", &colors(Vec3::X));
        paint.set("Body", &colors(Vec3::Z));
        let car = app.world_mut().spawn((paint, Transform::default())).id();
        app.update();
        let piece = |app: &mut App, name: &str, parent: Entity| {
            app.world_mut().spawn((Name::new(name.to_owned()), Mesh3d::default(), Transform::default(), ChildOf(parent))).id()
        };
        let body = piece(&mut app, "Body", car);
        let wheels = [piece(&mut app, "Wheel", body), piece(&mut app, "Wheel", body)];
        // An object of the level that hangs from the model is not a piece of it.
        let hat = piece(&mut app, "Hat", body);
        app.update();
        for entity in [body, wheels[0], wheels[1]] {
            app.world_mut().entity_mut(entity).insert(AssetPart { instance: car });
        }
        app.update();
        let shown = |app: &App, entity: Entity| app.world().get::<PaintedVertices>(entity).map(|shown| (*shown.0).clone());
        assert_eq!(shown(&app, body), Some(colors(Vec3::Z)));
        assert_eq!(shown(&app, wheels[0]), None);
        assert_eq!(shown(&app, wheels[1]), Some(colors(Vec3::X)));
        assert_eq!(shown(&app, hat), None);

        app.world_mut().entity_mut(car).remove::<VertexPaint>();
        app.update();
        assert_eq!(shown(&app, body), None);
    }

    #[test]
    fn a_mesh_without_colours_leaves_the_list() {
        let mut paint = VertexPaint::default();
        paint.set("", &colors(Vec3::X));
        paint.set("", &colors(Vec3::Y));
        assert_eq!((paint.meshes.len(), paint.get("").and_then(MeshPaint::read)), (1, Some(colors(Vec3::Y))));
        paint.set("", &PaintColors::filled(MESH_GRID, Some([1; 4])));
        assert_eq!(paint.get("").unwrap().fill, Some([1; 4]));
        paint.set("", &PaintColors::new(MESH_GRID));
        assert_eq!(paint, VertexPaint::default());
    }
}
