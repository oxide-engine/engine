//! An actor open in its window (`docs/actors.md`).
//!
//! Its objects are entities of the world like those of a level, so Details, Add and the
//! other commands of the editor work on them by id; but they are [`Disabled`]: no
//! system of the game sees them, nothing falls and no script runs, and they are not in the
//! level that is saved.
//!
//! What the window shows is a copy of what can be seen of them (shapes, models, lights,
//! effects), in a studio like that of the model viewer: far from the level, on a render
//! layer of its own, with its lights and camera. The copy follows the objects by
//! their change ticks.

use super::definition::{self, find, put};
use super::{Actor, ActorDocument, ActorObject, ActorPart, instance, methods};
use crate::studio::{self, ModelInfo, ModelParts, StudioModel};
use crate::{editing, scene};
use bevy::camera::RenderTarget;
use bevy::ecs::change_detection::Tick;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::ecs::archetype::ArchetypeId;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::ecs::entity_disabling::Disabled;
use bevy::ecs::system::SystemState;
use bevy::light::GeneratedEnvironmentMapLight;
use bevy::pbr::wireframe::NoWireframe;
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::render::view::Msaa;
use oxide_protocol::actors::{
    ActorSession, ActorTree, ActorTreeObject, ActorViewParams, ActorViewReply, ChangedValue, MoveObjects, ObjectPlace, OpenActor, OpenedActor, SavedActor,
};
use oxide_protocol::shared_image::SharedImageWriter;
use oxide_remote::editor::EditorState;
use oxide_remote::{EditorOnly, internal_error, invalid_params, parse_params};
use oxide_render::material_graph::preview::{PreviewCamera, environment_cubemap};
use oxide_render::outline::{OutlineClass, SelectionOutline};
use oxide_render::settings::RenderInternal;
use serde_json::Value;
use std::any::TypeId;
use oxide_platform::time::{Duration, Instant};

/// The layer of the first window; the others follow it.
/// After those of the thumbnails (`thumbnails`, 60–65).
const FIRST_LAYER: usize = 66;
/// Windows whose picture is drawn at the same time, at most.
const MAX_VIEWS: usize = 4;
const ORIGIN: Vec3 = Vec3::new(0.0, 0.0, -12000.0);
/// With no requests for this long the studio goes; the objects stay until the window closes.
const IDLE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_FPS: f32 = 60.0;
/// Frames redrawn after a change.
const SETTLE_FRAMES: u32 = 30;
/// After something appeared: shaders and geometry arriving.
const LOADED_FRAMES: u32 = 180;
/// At rest, an image every so often.
const REFRESH: Duration = Duration::from_millis(1000);
const BACKGROUND: Color = Color::srgb(0.13, 0.135, 0.145);
const FOV_DEGREES: f32 = 40.0;

/// On what a window shows: the object it is the copy of.
#[derive(Component, Clone, Copy)]
pub(crate) struct ShownObject(pub Entity);

/// What is seen of an object: copied as it is, by full name or by crate.
const SHOWN: &[&str] = &[
    "bevy_transform::components::transform::Transform",
    "bevy_camera::visibility::Visibility",
    "bevy_light::point_light::PointLight",
    "bevy_light::spot_light::SpotLight",
    "bevy_light::directional_light::DirectionalLight",
    "oxide_runtime::primitives::",
    "oxide_runtime::instances::AssetInstance",
    "oxide_runtime::material::ModelMaterials",
    "oxide_render::material_graph::",
    "oxide_render::materials::",
    "oxide_render::decals::",
    "oxide_render::light_patterns::",
    "oxide_render::splat::",
    "oxide_render::vfx::",
    "oxide_animation::",
];

fn is_shown(path: &str) -> bool {
    SHOWN.iter().any(|name| if name.ends_with("::") { path.starts_with(name) } else { path == *name })
}

struct Copy {
    entity: Entity,
    components: Vec<TypeId>,
}

/// What is seen of an actor: a copy of each object, below `content`.
struct Copies {
    content: Entity,
    by_object: EntityHashMap<Copy>,
    /// Up to when the objects were copied.
    seen: Option<Tick>,
}

struct Studio {
    root: Entity,
    copies: Copies,
    camera: Entity,
    floor: Entity,
    reader: Entity,
    image: Handle<Image>,
    size: UVec2,
    bounds: Option<ModelInfo>,
}

struct View {
    params: ActorViewParams,
    touched: Instant,
    index: usize,
    settle: u32,
    last_read: f32,
    last_refresh: Instant,
    frame: u64,
    shared: Option<SharedImageWriter>,
    studio: Option<Studio>,
    camera: Transform,
    fit: (Vec3, f32),
}

/// Where the objects were when a drag began: in their parent, and the parent in the actor.
type DragStart = Vec<(Entity, Transform, GlobalTransform)>;

struct Window {
    path: String,
    root: Entity,
    view: Option<View>,
    revision: u64,
    checked: Option<Tick>,
    shape: Vec<(Entity, ArchetypeId, Option<Entity>)>,
    drag: DragStart,
}

#[derive(Resource, Default)]
pub struct ActorWindows {
    open: HashMap<String, Window>,
    blocks: u32,
    graveyard: Vec<Entity>,
    environment: Option<Handle<Image>>,
    floor: Option<(Handle<Mesh>, Handle<StandardMaterial>)>,
}

impl ActorWindows {
    /// The copy that shows an object, if its window draws it.
    pub(crate) fn copy_of(&self, object: Entity) -> Option<Entity> {
        self.studios().find_map(|(_, studio)| studio.copies.by_object.get(&object)).map(|copy| copy.entity)
    }

    fn studios(&self) -> impl Iterator<Item = (&View, &Studio)> {
        self.open.values().filter_map(|window| window.view.as_ref()).filter_map(|view| Some((view, view.studio.as_ref()?)))
    }

    /// The copies with an outline.
    pub(crate) fn outlined(&self) -> impl Iterator<Item = (Entity, OutlineClass)> {
        self.studios().flat_map(|(view, studio)| {
            let last = view.params.selection.last().copied();
            view.params.selection.iter().filter_map(move |bits| {
                let copy = studio.copies.by_object.get(&Entity::try_from_bits(*bits)?)?;
                Some((copy.entity, if Some(*bits) == last { OutlineClass::Primary } else { OutlineClass::Selected }))
            })
        })
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<ActorWindows>()
        .add_observer(receive)
        .add_systems(First, bury)
        .add_systems(Update, drive.run_if(|windows: Res<ActorWindows>| !windows.open.is_empty()));
}

fn json(value: impl serde::Serialize) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

// ----- the objects

/// The root of the open actor `entity` is an object of.
pub(crate) fn document_of(world: &World, entity: Entity) -> Option<Entity> {
    world.get::<Disabled>(entity)?;
    let mut entity = entity;
    loop {
        if world.get::<ActorDocument>(entity).is_some() {
            return Some(entity);
        }
        entity = world.get::<ChildOf>(entity)?.parent();
    }
}

/// The file of the open actor `entity` is an object of.
pub(crate) fn path_of(world: &World, entity: Entity) -> Option<String> {
    let root = document_of(world, entity)?;
    world.resource::<ActorWindows>().open.values().find(|window| window.root == root).map(|window| window.path.clone())
}

fn spawn_document(world: &mut World, path: &str, text: &str) -> Result<Entity, String> {
    let mut objects = scene::deserialize(world, text)?;
    let order = definition::number_objects(&mut objects)?;
    // The actors inside are looked for before anything appears.
    for entity in &objects.entities {
        if let Some(actor) = find::<Actor>(&entity.components) {
            let inner = definition::get(world, &actor.actor)?;
            if actor.actor == path || inner.uses.contains(path) {
                return Err(format!("{path} contains itself, in {}", actor.actor));
            }
        }
    }
    let map = scene::spawn_scene(world, &objects, true)?;
    let root = map[&order[0].0];
    world.entity_mut(root).insert(ActorDocument);
    Ok(root)
}

/// The objects added or duplicated in the window get their number now: they keep it, or the
/// text would be another one every time.
fn number_new(world: &mut World, root: Entity) {
    let own: Vec<Entity> = objects_of(world, root).into_iter().map(|(entity, _)| entity).filter(|entity| *entity != root && world.get::<ActorPart>(*entity).is_none()).collect();
    // Of an object and its copy, the older one keeps the number.
    let mut by_age = own;
    by_age.sort_by_key(|entity| world.entity(*entity).get_change_ticks::<Transform>().map(|ticks| ticks.added.get()));
    let mut taken = std::collections::BTreeSet::from([0]);
    let new: Vec<Entity> = by_age.into_iter().filter(|entity| !world.get::<ActorObject>(*entity).is_some_and(|object| taken.insert(object.id))).collect();
    for entity in new {
        let id = std::iter::repeat_with(methods::random).find(|id| taken.insert(*id)).expect("there are many numbers");
        world.entity_mut(entity).insert(ActorObject { id });
    }
}

/// The same for this object at every opening of the actor.
fn key_of(world: &World, entity: Entity) -> String {
    match (world.get::<ActorPart>(entity), world.get::<ActorObject>(entity)) {
        (Some(part), _) => definition::join(&key_of(world, part.instance), &part.object),
        (None, Some(object)) => object.id.to_string(),
        _ => String::new(),
    }
}

/// The text of the file with the objects as they are now.
fn text_of(world: &mut World, root: Entity) -> Result<(String, Vec<String>), String> {
    number_new(world, root);
    let mut entities = Vec::new();
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if world.get::<Transform>(entity).is_none() || world.get::<ActorPart>(entity).is_some() {
            // An object below a piece of an instance hangs from the piece: it is still this actor's.
            stack.extend(world.get::<Children>(entity).into_iter().flat_map(|children| children.iter().rev()));
            continue;
        }
        entities.push(entity);
        stack.extend(world.get::<Children>(entity).into_iter().flat_map(|children| children.iter().rev()));
    }
    let detach = EntityHashSet::from_iter([root]);
    let (text, saved) = scene::serialize_entities(world, entities, &detach)?;
    let mut objects = scene::deserialize(world, &text)?;
    if let Some(root) = objects.entities.iter_mut().find(|entity| entity.entity == root) {
        // An actor has no place of its own, only a size.
        let scale = find::<Transform>(&root.components).map_or(Vec3::ONE, |transform| transform.scale);
        put(&mut root.components, Transform::from_scale(scale));
    }
    Ok((methods::file_text(world, objects)?, saved.skipped_components))
}

pub(crate) fn open_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: OpenActor = parse_params(params)?;
    json(open(world, &request).map_err(invalid_params)?)
}

/// Opens an actor. In a session that is open already, its objects are replaced.
pub(crate) fn open(world: &mut World, request: &OpenActor) -> Result<OpenedActor, String> {
    let text = match &request.text {
        Some(text) => text.clone(),
        None => definition::text(world, &request.path)?,
    };
    let root = spawn_document(world, &request.path, &text)?;
    let mut windows = world.resource_mut::<ActorWindows>();
    let old = match windows.open.get_mut(&request.session) {
        Some(window) => {
            window.path.clone_from(&request.path);
            window.drag.clear();
            Some(std::mem::replace(&mut window.root, root))
        }
        None => {
            let window = Window { path: request.path.clone(), root, view: None, revision: 0, checked: None, shape: Vec::new(), drag: Vec::new() };
            windows.open.insert(request.session.clone(), window);
            None
        }
    };
    if let Some(Ok(old)) = old.map(|old| world.get_entity_mut(old)) {
        old.despawn();
    }
    let (text, _) = text_of(world, root)?;
    Ok(OpenedActor { root: root.to_bits(), text })
}

pub(crate) fn save_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ActorSession = parse_params(params)?;
    let (path, root) = window_of(world, &request.session)?;
    let (text, skipped) = text_of(world, root).map_err(internal_error)?;
    json(SavedActor { path, root: root.to_bits(), text, skipped })
}

fn window_of(world: &World, session: &str) -> Result<(String, Entity), bevy::remote::BrpError> {
    let window = world.resource::<ActorWindows>().open.get(session).ok_or_else(|| invalid_params("this actor is not open"))?;
    Ok((window.path.clone(), window.root))
}

pub(crate) fn close_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ActorSession = parse_params(params)?;
    close(world, &request.session);
    json(())
}

pub(crate) fn close(world: &mut World, session: &str) {
    let mut windows = world.resource_mut::<ActorWindows>();
    let Some(window) = windows.open.remove(session) else { return };
    windows.graveyard.extend(window.view.and_then(|view| view.studio).map(|studio| studio.root));
    if let Ok(root) = world.get_entity_mut(window.root) {
        root.despawn();
    }
}

/// The objects of an open actor, with what the instances inside it change.
pub(crate) fn tree(world: &World, root: Entity) -> ActorTree {
    let mut changes: EntityHashMap<Vec<super::ActorChange>> = EntityHashMap::default();
    let mut objects = Vec::new();
    let mut stack = vec![(root, 0, None)];
    while let Some((entity, depth, parent)) = stack.pop() {
        if world.get::<Transform>(entity).is_none() {
            continue;
        }
        let owner = instance::owner(world, entity);
        let changes = changes.entry(owner).or_insert_with(|| instance::changes(world, owner));
        let key = world.get::<ActorPart>(entity).map_or("", |part| part.object.as_str());
        let changed = changes.iter().filter(|change| change.object == key).map(|change| ChangedValue { component: change.component.clone(), field: change.field.clone() });
        objects.push(ActorTreeObject {
            entity: entity.to_bits(),
            key: key_of(world, entity),
            name: methods::name_of(world, entity),
            depth,
            parent: parent.map(Entity::to_bits),
            components: methods::component_names(world, entity),
            changed: changed.collect(),
            inside: world.get::<ActorPart>(entity).is_some(),
            actor: world.get::<Actor>(entity).map(|actor| actor.actor.clone()),
        });
        stack.extend(world.get::<Children>(entity).into_iter().flat_map(|children| children.iter().rev()).map(|child| (child, depth + 1, Some(entity))));
    }
    let actor = world.resource::<ActorWindows>().open.values().find(|window| window.root == root).map(|window| window.path.clone()).unwrap_or_default();
    ActorTree { actor, root: root.to_bits(), objects, ..default() }
}

pub(crate) fn move_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: MoveObjects = parse_params(params)?;
    let (_, root) = window_of(world, &request.session)?;
    if request.start {
        let entities: Vec<Entity> = request.entities.iter().filter_map(|bits| Entity::try_from_bits(*bits)).filter(|entity| world.get_entity(*entity).is_ok()).collect();
        let main = entities.last().copied();
        let mut roots = editing::roots_of(world, &entities);
        // The last one is the pivot.
        roots.sort_by_key(|entity| Some(*entity) == main);
        let start = roots.into_iter().filter(|entity| *entity != root || request.scale.is_some()).filter_map(|entity| {
            let parent = world.get::<ChildOf>(entity).map_or(GlobalTransform::IDENTITY, |parent| instance::place_of(world, parent.parent()));
            Some((entity, *world.get::<Transform>(entity)?, parent))
        });
        let start = start.collect();
        if let Some(window) = world.resource_mut::<ActorWindows>().open.get_mut(&request.session) {
            window.drag = start;
        }
    }
    let start = world.resource::<ActorWindows>().open[&request.session].drag.clone();
    for (entity, transform) in moved(&start, &request) {
        if let Some(mut current) = world.get_mut::<Transform>(entity) {
            current.set_if_neq(transform);
        }
    }
    json(())
}

fn moved(start: &DragStart, request: &MoveObjects) -> Vec<(Entity, Transform)> {
    let by = Vec3::from_array(request.by);
    let turn = request.turn.map(|(axis, angle)| Quat::from_axis_angle(Vec3::from_array(axis).normalize_or(Vec3::Z), angle));
    let pivot = start.last().map(|(_, local, parent)| (*parent * GlobalTransform::from(*local)).translation()).unwrap_or_default();
    start
        .iter()
        .map(|(entity, local, parent)| {
            let mut place = (*parent * GlobalTransform::from(*local)).compute_transform();
            if let Some(turn) = turn {
                place.rotation = turn * place.rotation;
                place.translation = pivot + turn * (place.translation - pivot);
            }
            place.translation += by;
            let mut out = GlobalTransform::from(place).reparented_to(parent);
            out.scale = local.scale * request.scale.map_or(Vec3::ONE, Vec3::from_array);
            if turn.is_none() {
                out.rotation = local.rotation;
            }
            (*entity, out)
        })
        .collect()
}

// ----- the picture

pub(super) fn bury(mut commands: Commands, mut windows: ResMut<ActorWindows>) {
    if windows.graveyard.is_empty() {
        return;
    }
    for entity in std::mem::take(&mut windows.graveyard) {
        if let Ok(mut entity) = commands.get_entity(entity) {
            entity.try_despawn();
        }
    }
}

pub(crate) fn view_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut request: ActorViewParams = parse_params(params)?;
    request.size = [request.size[0].clamp(64, 4096), request.size[1].clamp(64, 4096)];
    let pick = request.pick.take();
    let picked = pick.map(|at| pick_object(world, &request.session, at));
    let (_, root) = window_of(world, &request.session)?;
    let mut windows = world.resource_mut::<ActorWindows>();
    let used: Vec<usize> = windows.open.values().filter_map(|window| window.view.as_ref()).map(|view| view.index).collect();
    let window = windows.open.get_mut(&request.session).expect("just found");
    let Some(index) = window.view.as_ref().map(|view| view.index).or_else(|| (0..MAX_VIEWS).find(|index| !used.contains(index))) else {
        return Err(invalid_params("too many actors are open"));
    };
    let view = window.view.get_or_insert_with(|| View {
        params: request.clone(),
        touched: Instant::now(),
        index,
        settle: SETTLE_FRAMES,
        last_read: 0.0,
        last_refresh: Instant::now(),
        frame: 0,
        shared: None,
        studio: None,
        camera: Transform::default(),
        fit: (Vec3::ZERO, 5.0),
    });
    view.touched = Instant::now();
    if view.params != request {
        view.params = request.clone();
        view.settle = view.settle.max(SETTLE_FRAMES);
    }
    let mut reply = ActorViewReply {
        shared: view.shared.as_ref().filter(|_| view.frame > 0).map(|shared| shared.name().to_owned()).unwrap_or_default(),
        frame: view.frame,
        loading: view.frame == 0,
        error: None,
        eye: view.camera.translation.to_array(),
        rotation: view.camera.rotation.to_array(),
        fov: FOV_DEGREES.to_radians(),
        fit_target: view.fit.0.to_array(),
        fit_distance: view.fit.1,
        picked: picked.map(|picked| picked.map(Entity::to_bits)),
        revision: window.revision,
        places: Vec::new(),
    };
    reply.places = places(world, &request.session, root, &request.selection);
    json(reply)
}

/// The selected objects, and those with nothing to see.
fn places(world: &World, session: &str, root: Entity, selection: &[u64]) -> Vec<ObjectPlace> {
    let Some(studio) = world.resource::<ActorWindows>().open.get(session).and_then(|window| window.view.as_ref()?.studio.as_ref()) else { return Vec::new() };
    let mut out = Vec::new();
    for (&object, copy) in &studio.copies.by_object {
        // An actor inside is seen through its objects.
        let inner = world.get::<Actor>(object).is_some() && world.get::<Children>(copy.entity).is_some_and(|children| children.iter().any(|child| shows(world, child)));
        let hidden = object != root && !inner && !has_picture(world, copy.entity);
        if !hidden && !selection.contains(&object.to_bits()) {
            continue;
        }
        let (_, rotation, at) = instance::place_of(world, object).to_scale_rotation_translation();
        out.push(ObjectPlace { entity: object.to_bits(), at: at.to_array(), rotation: rotation.to_array(), hidden });
    }
    out.sort_by_key(|place| place.entity);
    out
}

/// It, or something below it, has a picture.
fn shows(world: &World, copy: Entity) -> bool {
    has_picture(world, copy) || world.get::<Children>(copy).is_some_and(|children| children.iter().any(|child| shows(world, child)))
}

fn has_picture(world: &World, copy: Entity) -> bool {
    let entity = world.entity(copy);
    entity.contains::<Mesh3d>()
        || entity.contains::<oxide_render::facet::FacetMesh3d>()
        || entity.contains::<crate::instances::AssetInstance>()
        || entity.contains::<oxide_render::splat::GaussianSplat>()
        || entity.contains::<oxide_render::decals::Decal>()
}

fn parent_of(world: &World, entity: Entity) -> Option<Entity> {
    world.get::<ChildOf>(entity).map(ChildOf::parent)
}

/// The object under a point of the picture (0..1). Of an actor inside, all of it.
fn pick_object(world: &mut World, session: &str, at: [f32; 2]) -> Option<Entity> {
    let view = world.resource::<ActorWindows>().open.get(session)?.view.as_ref()?;
    let (root, camera, size) = view.studio.as_ref().map(|studio| (studio.root, studio.camera, studio.size.as_vec2()))?;
    let ray = world.get::<Camera>(camera)?.viewport_to_world(world.get::<GlobalTransform>(camera)?, Vec2::from_array(at) * size).ok()?;
    let mut state: SystemState<(MeshRayCast, Query<&ChildOf>, Query<&ShownObject>)> = SystemState::new(world);
    let (mut cast, parents, shown) = state.get_mut(world).ok()?;
    let filter = |entity: Entity| {
        std::iter::once(entity).chain(parents.iter_ancestors(entity)).any(|entity| shown.contains(entity)) && parents.root_ancestor(entity) == root
    };
    let settings = MeshRayCastSettings::default().with_visibility(RayCastVisibility::Any).with_filter(&filter);
    let mesh = cast.cast_ray(ray, &settings).first().map(|(entity, hit)| (*entity, hit.distance));
    let drawn = crate::model_pieces::hit_mesh(world, ray, |entity| std::iter::successors(Some(entity), |entity| parent_of(world, *entity)).last() == Some(root));
    let hit = mesh.into_iter().chain(drawn).min_by(|a, b| a.1.total_cmp(&b.1))?.0;
    let object = std::iter::successors(Some(hit), |entity| parent_of(world, *entity)).find_map(|entity| world.get::<ShownObject>(entity))?.0;
    // The root of a variant is an instance too: its objects are chosen one by one.
    let mut chosen = object;
    let mut current = object;
    while let Some(part) = world.get::<ActorPart>(current) {
        current = part.instance;
        if world.get::<ActorDocument>(current).is_none() {
            chosen = current;
        }
    }
    Some(chosen)
}

/// The objects of a window, the parents first.
fn objects_of(world: &World, root: Entity) -> Vec<(Entity, Option<Entity>)> {
    let mut out = Vec::new();
    let mut stack = vec![(root, None)];
    while let Some((entity, parent)) = stack.pop() {
        if world.get::<Transform>(entity).is_none() {
            continue;
        }
        out.push((entity, parent));
        stack.extend(world.get::<Children>(entity).into_iter().flat_map(|children| children.iter()).map(|child| (child, Some(entity))));
    }
    out
}

fn target_image(size: UVec2) -> Image {
    // BGRA as the editor interface wants it: no conversion.
    let mut image = Image::new_target_texture(size.x, size.y, TextureFormat::Bgra8UnormSrgb, None);
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    image
}

pub(super) fn drive(world: &mut World) {
    world.resource_scope(|world, mut windows: Mut<ActorWindows>| {
        let windows = windows.bypass_change_detection();
        if windows.floor.is_none() {
            let environment = environment_cubemap();
            windows.environment = Some(world.resource_mut::<Assets<Image>>().add(environment));
            let material = StandardMaterial { base_color: Color::srgb(0.2, 0.205, 0.215), perceptual_roughness: 0.95, reflectance: 0.1, ..default() };
            let mesh = world.resource_mut::<Assets<Mesh>>().add(Circle::new(1.0).mesh().resolution(96));
            windows.floor = Some((mesh, world.resource_mut::<Assets<StandardMaterial>>().add(material)));
        }
        let style = world.get_resource::<EditorState>().map(|state| state.show.selection.sanitized());
        let outline = style.map_or_else(SelectionOutline::default, |style| SelectionOutline { color: Color::srgb(style.color[0], style.color[1], style.color[2]), width: style.width });
        let ActorWindows { open, blocks, graveyard, environment, floor } = windows;
        let (Some(environment), Some(floor)) = (environment.as_ref(), floor.as_ref()) else { return };
        for window in open.values_mut() {
            check(world, window);
            let Some(view) = &mut window.view else { continue };
            if view.touched.elapsed() > IDLE_TIMEOUT {
                graveyard.extend(view.studio.take().map(|studio| studio.root));
                window.view = None;
                continue;
            }
            let size = UVec2::from_array(view.params.size);
            if view.studio.is_none() {
                view.studio = Some(make_studio(world, view.index, size, environment, floor));
                view.settle = LOADED_FRAMES;
                share(view, blocks);
            }
            let studio = view.studio.as_mut().expect("just made");
            if studio.size != size {
                studio.size = size;
                studio.image = world.resource_mut::<Assets<Image>>().add(target_image(size));
                world.entity_mut(studio.camera).insert(RenderTarget::Image(studio.image.clone().into()));
                // The reads in flight have the size of before.
                graveyard.push(studio.reader);
                studio.reader = spawn_reader(world, studio.root);
                share(view, blocks);
            }
            let studio = view.studio.as_mut().expect("just made");
            if copy_objects(world, window.root, &mut studio.copies, FIRST_LAYER + view.index) {
                view.settle = view.settle.max(LOADED_FRAMES);
            }
            draw(world, view, &outline);
        }
    });
}

/// Did the objects change since the last time?
fn check(world: &mut World, window: &mut Window) {
    let now = world.change_tick();
    let objects = objects_of(world, window.root);
    let shape: Vec<_> = objects.iter().map(|(entity, parent)| (*entity, world.entity(*entity).archetype().id(), *parent)).collect();
    let changed = window.checked.is_none_or(|last| {
        shape != window.shape
            || objects.iter().any(|(entity, _)| {
                let entity = world.entity(*entity);
                entity.archetype().iter_components().any(|id| entity.get_change_ticks_by_id(id).is_some_and(|ticks| ticks.is_changed(last, now)))
            })
    });
    if changed {
        window.revision += 1;
        window.shape = shape;
    }
    window.checked = Some(now);
    world.increment_change_tick();
}

fn spawn_reader(world: &mut World, root: Entity) -> Entity {
    world.spawn((Name::new("Actor Window Readback"), RenderInternal, EditorOnly, ChildOf(root))).id()
}

fn make_studio(world: &mut World, index: usize, size: UVec2, environment: &Handle<Image>, floor: &(Handle<Mesh>, Handle<StandardMaterial>)) -> Studio {
    let layer = FIRST_LAYER + index;
    let origin = ORIGIN + Vec3::X * 1000.0 * index as f32;
    let root = world.spawn((Name::new("Actor Window"), Transform::from_translation(origin), Visibility::default(), RenderInternal, EditorOnly)).id();
    let floor = world
        .spawn((
            Name::new("Actor Window Floor"),
            Mesh3d(floor.0.clone()),
            MeshMaterial3d(floor.1.clone()),
            Transform::default(),
            Visibility::Hidden,
            NoWireframe,
            studio::layers(layer),
            RenderInternal,
            EditorOnly,
            ChildOf(root),
        ))
        .id();
    studio::spawn_lights(&mut world.commands(), root, studio::layers(layer), true);
    world.flush();
    let image = world.resource_mut::<Assets<Image>>().add(target_image(size));
    let camera = world
        .spawn((
            (Name::new("Actor Window Camera"), PreviewCamera, RenderInternal, EditorOnly, Camera3d::default()),
            // Soft particles read the depth.
            (bevy::camera::Hdr, bevy::core_pipeline::prepass::DepthPrepass),
            Camera { order: -84, clear_color: ClearColorConfig::Custom(BACKGROUND), ..default() },
            RenderTarget::Image(image.clone().into()),
            Msaa::Off,
            bevy::anti_alias::smaa::Smaa::default(),
            Tonemapping::TonyMcMapface,
            Projection::Perspective(PerspectiveProjection { fov: FOV_DEGREES.to_radians(), ..default() }),
            GeneratedEnvironmentMapLight { environment_map: environment.clone(), intensity: 600.0, ..default() },
            Transform::default(),
            studio::layers(layer),
            ChildOf(root),
        ))
        .id();
    let reader = spawn_reader(world, root);
    let content = world.spawn((Name::new("Actor Window Content"), Transform::default(), Visibility::default(), RenderInternal, EditorOnly, ChildOf(root))).id();
    let copies = Copies { content, by_object: EntityHashMap::default(), seen: None };
    Studio { root, copies, camera, floor, reader, image, size, bounds: None }
}

/// Shows an actor below `content`, once: what a thumbnail needs.
pub(crate) fn show(world: &mut World, actor: &str, content: Entity, layer: usize) -> Result<(), String> {
    let text = definition::text(world, actor)?;
    let root = spawn_document(world, actor, &text)?;
    copy_objects(world, root, &mut Copies { content, by_object: EntityHashMap::default(), seen: None }, layer);
    world.entity_mut(root).despawn();
    Ok(())
}

/// Brings the copies to what the objects are. `true` if something changed.
fn copy_objects(world: &mut World, root: Entity, copies: &mut Copies, layer: usize) -> bool {
    let now = world.change_tick();
    let last = copies.seen.replace(now);
    let objects = objects_of(world, root);
    let here: EntityHashSet = objects.iter().map(|(entity, _)| *entity).collect();
    let mut changed = false;
    copies.by_object.retain(|object, copy| {
        let stays = here.contains(object);
        if !stays {
            changed = true;
            // Its parent may have taken it away already.
            if let Ok(entity) = world.get_entity_mut(copy.entity) {
                entity.despawn();
            }
        }
        stays && world.get_entity(copy.entity).is_ok()
    });
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    for (object, parent) in objects {
        let parent = parent.and_then(|parent| copies.by_object.get(&parent)).map_or(copies.content, |copy| copy.entity);
        let new = !copies.by_object.contains_key(&object);
        let copy = copies.by_object.entry(object).or_insert_with(|| {
            let marks = (Name::new("Shown Object"), ShownObject(object), StudioModel { layer, lights: true }, studio::layers(layer), RenderInternal, EditorOnly);
            Copy { entity: world.spawn((marks, ChildOf(parent))).id(), components: Vec::new() }
        });
        if world.get::<ChildOf>(copy.entity).map(ChildOf::parent) != Some(parent) {
            world.entity_mut(copy.entity).insert(ChildOf(parent));
            changed = true;
        }
        let entity = world.entity(object);
        let mut has = Vec::new();
        let mut write = Vec::new();
        for id in entity.archetype().iter_components() {
            let Some(type_id) = world.components().get_info(id).and_then(|info| info.type_id()) else { continue };
            let Some(registration) = registry.get(type_id).filter(|r| is_shown(r.type_info().type_path())) else { continue };
            let Some(reflect) = registration.data::<ReflectComponent>() else { continue };
            has.push(type_id);
            let fresh = new || !copy.components.contains(&type_id) || last.is_none_or(|last| entity.get_change_ticks_by_id(id).is_some_and(|ticks| ticks.is_changed(last, now)));
            if let Some(value) = reflect.reflect(entity).filter(|_| fresh).and_then(|value| super::value::clone_value(value.as_partial_reflect(), &registry)) {
                write.push((reflect.clone(), value));
            }
        }
        let gone: Vec<TypeId> = copy.components.iter().copied().filter(|id| !has.contains(id)).collect();
        changed |= !write.is_empty() || !gone.is_empty();
        copy.components = has;
        let target = copy.entity;
        for (reflect, mut value) in write {
            if object == root && let Some(transform) = definition::value_of::<Transform>(&*value) {
                value = Box::new(Transform::from_scale(transform.scale));
            }
            reflect.insert(&mut world.entity_mut(target), &*value, &registry);
        }
        for id in gone {
            if let Some(reflect) = registry.get_type_data::<ReflectComponent>(id) {
                reflect.remove(&mut world.entity_mut(target));
            }
        }
    }
    changed
}

/// Camera, floor and the reading of the picture.
fn draw(world: &mut World, view: &mut View, outline: &SelectionOutline) {
    let studio = view.studio.as_mut().expect("the caller made it");
    let origin = world.get::<Transform>(studio.root).map(|transform| transform.translation).unwrap_or_default();
    if view.last_refresh.elapsed() > REFRESH {
        view.last_refresh = Instant::now();
        view.settle = view.settle.max(2);
    }
    let drawing = view.settle > 0;
    view.settle = view.settle.saturating_sub(1);
    if drawing || studio.bounds.is_none() {
        let mut state: SystemState<ModelParts> = SystemState::new(world);
        let bounds = state.get(world).ok().and_then(|parts| parts.info(studio.copies.content));
        if bounds != studio.bounds {
            studio.bounds = bounds;
            view.settle = view.settle.max(SETTLE_FRAMES);
        }
    }
    // Without a model (effects, lights) what there is to see is above the floor.
    let (center, radius) = studio.bounds.map_or((Vec3::Z * 0.6, 1.0), |info| (info.center() - origin, info.radius()));
    let fov = FOV_DEGREES.to_radians();
    view.fit = (center, studio::fit_distance(radius, fov));
    let target = view.params.target.map_or(center, Vec3::from_array);
    let distance = view.params.distance.filter(|distance| distance.is_finite()).unwrap_or(view.fit.1).clamp(0.02, 10_000.0);
    view.camera = studio::orbit(target, view.params.yaw, view.params.pitch, distance);

    // Under what is there: the origin of a character is at its middle.
    let ground = studio.bounds.map_or(0.0, |info| (info.min.z - origin.z).min(0.0));
    let floor = Transform::from_xyz(0.0, 0.0, ground).with_scale(Vec3::splat((radius * 4.0).max(5.0)));
    let floor = (floor, if view.params.floor { Visibility::Inherited } else { Visibility::Hidden });
    if let Ok(mut entity) = world.get_entity_mut(studio.floor) {
        if entity.get::<Transform>() != Some(&floor.0) || entity.get::<Visibility>() != Some(&floor.1) {
            entity.insert(floor);
        }
    }
    let Ok(mut camera) = world.get_entity_mut(studio.camera) else { return };
    if camera.get::<Camera>().is_some_and(|camera| camera.is_active != drawing) {
        camera.get_mut::<Camera>().expect("a camera").is_active = drawing;
    }
    if camera.get::<Transform>() != Some(&view.camera) {
        camera.insert(view.camera);
    }
    if camera.get::<SelectionOutline>() != Some(outline) {
        camera.insert(*outline);
    }
    let (near, far) = ((distance * 0.002).clamp(0.002, 0.1), distance + radius * 30.0 + target.length());
    if let Some(mut projection) = camera.get_mut::<Projection>()
        && let Projection::Perspective(perspective) = projection.bypass_change_detection()
        && (perspective.near != near || (perspective.far - far).abs() > far * 0.01)
    {
        perspective.near = near;
        perspective.far = far;
        projection.set_changed();
    }
    let now = world.resource::<Time<Real>>().elapsed_secs();
    let mut reader = world.entity_mut(studio.reader);
    if drawing && now - view.last_read >= 0.9 / MAX_FPS {
        view.last_read = now;
        reader.insert(Readback::texture(studio.image.clone()));
    } else {
        reader.remove::<Readback>();
    }
}

/// A new shared block, as big as the image.
fn share(view: &mut View, blocks: &mut u32) {
    *blocks += 1;
    let name = format!("Local\\OxideActorWindow-{}-{}", oxide_platform::process_id(), blocks);
    let [width, height] = view.params.size;
    match SharedImageWriter::new(&name, width, height) {
        Ok(shared) => view.shared = Some(shared),
        Err(err) => error!("the picture of the actor cannot be shared with the editor: {err}"),
    }
}

fn receive(event: On<ReadbackComplete>, mut windows: ResMut<ActorWindows>) {
    for view in windows.open.values_mut().filter_map(|window| window.view.as_mut()) {
        let Some(studio) = view.studio.as_ref().filter(|studio| studio.reader == event.entity) else { continue };
        let UVec2 { x: width, y: height } = studio.size;
        let stride = (width as usize * 4).next_multiple_of(256);
        // The background is opaque: with alpha 0 the camera has not drawn yet.
        if event.data.get(3).is_none_or(|alpha| *alpha == 0) {
            return;
        }
        let frame = view.frame + 1;
        if let Some(shared) = &mut view.shared
            && shared.write(frame, width, height, stride, &event.data)
        {
            view.frame = frame;
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objects_move_in_the_axes_of_the_actor() {
        let entity = Entity::from_raw_u32(1).unwrap();
        // Its parent is turned a quarter to the right and twice as big.
        let parent = GlobalTransform::from(Transform::from_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)).with_scale(Vec3::splat(2.0)));
        let start = vec![(entity, Transform::from_xyz(1.0, 0.0, 0.0), parent)];
        let [(_, moved_by)] = moved(&start, &MoveObjects { by: [0.0, 2.0, 0.0], ..default() })[..] else { panic!() };
        assert!((moved_by.translation - Vec3::new(2.0, 0.0, 0.0)).length() < 1e-4, "{moved_by:?}");
        let [(_, turned)] = moved(&start, &MoveObjects { turn: Some(([0.0, 0.0, 1.0], 1.0)), ..default() })[..] else { panic!() };
        assert!((turned.translation - Vec3::X).length() < 1e-4, "about itself");
        assert!(turned.rotation.angle_between(Quat::from_rotation_z(1.0)) < 1e-3);
        let [(_, scaled)] = moved(&start, &MoveObjects { scale: Some([1.0, 3.0, 1.0]), ..default() })[..] else { panic!() };
        assert_eq!(scaled.scale, Vec3::new(1.0, 3.0, 1.0));
    }
}
