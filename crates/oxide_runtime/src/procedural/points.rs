//! The points that come out of a node, drawn in the viewport for who makes the graph.

use oxide_protocol::procedural::ShowPoints;
use oxide_remote::editor::{EditorCamera, HelperGizmos, HiddenHelperGizmos};

use super::*;

/// Half the side of the square of ground they are drawn in (m).
const AROUND: f32 = 128.0;
/// How far from the camera the middle of it is, at most (m).
const AHEAD: f32 = 160.0;
/// The square moves by as much (m): not at every step of the camera.
const STEP: f32 = 16.0;
/// More of them would hide the level they are for.
const MOST: usize = 4000;

/// What the points were made from.
struct Key {
    middle: IVec2,
    /// The objects with the graph, and how each uses it.
    uses: Vec<(Entity, Arc<Setup>)>,
    ground: Vec<(Entity, (u64, u64), Affine3A)>,
}

impl Key {
    fn is_same(&self, other: &Self) -> bool {
        // An object that changed has another setup, even if it says the same.
        let same_use = |(a, b): (&(Entity, Arc<Setup>), &(Entity, Arc<Setup>))| a.0 == b.0 && Arc::ptr_eq(&a.1, &b.1);
        (self.middle, &self.ground) == (other.middle, &other.ground) && self.uses.len() == other.uses.len() && self.uses.iter().zip(&other.uses).all(same_use)
    }
}

/// The points of a node of a graph.
pub(super) struct Looked {
    node: NodeId,
    key: Option<Key>,
    task: Option<Task<Vec<oxide_procedural::Point>>>,
    pub(super) points: Vec<oxide_procedural::Point>,
}

/// Where the middle of the view meets the ground, or what is ahead at that distance. Without a
/// landscape the ground is flat, as high as `flat`.
fn middle_of(view: &GlobalTransform, ground: &GroundCopy, flat: f32) -> Vec2 {
    let (from, forward) = (view.translation(), *view.forward());
    let below = |at: Vec3| ground.point(at.truncate()).map_or(ground.is_empty() && flat > at.z, |point| point.position.z > at.z);
    let hit = (1..=(AHEAD / 4.0) as u32).map(|step| from + forward * step as f32 * 4.0).find(|at| below(*at));
    hit.unwrap_or(from + forward * AHEAD).truncate()
}

impl Procedural {
    pub(super) fn show(&mut self, asked: ShowPoints) {
        let Some(node) = asked.node.map(NodeId) else {
            self.looked.remove(&asked.graph);
            return;
        };
        if self.looked.get(&asked.graph).is_none_or(|looked| looked.node != node) {
            self.looked.insert(asked.graph, Looked { node, key: None, task: None, points: Vec::new() });
        }
    }

    /// The points are those of what the graph, the level and the camera are now.
    pub(super) fn look_at_points(&mut self, world: &mut World) {
        for looked in self.looked.values_mut() {
            if let Some(points) = looked.task.as_mut().and_then(|task| block_on(future::poll_once(task))) {
                looked.task = None;
                looked.points = points;
            }
        }
        // Not while a brush is on the ground.
        if self.looked.values().all(|looked| looked.task.is_some()) || self.ground.since.is_some() {
            return;
        }
        let mut views = world.query_filtered::<&GlobalTransform, With<EditorCamera>>();
        let Some(view) = views.iter(world).next().copied() else { return };
        let ground = Arc::new(world.run_system_cached(|terrain: TerrainQuery| terrain.copy()).unwrap_or_default());
        for (graph, looked) in self.looked.iter_mut().filter(|(_, looked)| looked.task.is_none()) {
            let what = |content: &Content| Some((content.setup.clone()?, content.graph.clone()?, content.height));
            let with_graph = self.contents.iter().filter(|(_, content)| content.source.content.graph == *graph);
            let mut contents: Vec<_> = with_graph.filter_map(|(entity, content)| Some((*entity, what(content)?))).collect();
            contents.sort_by_key(|(entity, _)| *entity);
            let flat = contents.iter().map(|(_, (.., height))| *height).fold(f32::MIN, f32::max);
            let middle = (middle_of(&view, &ground, flat) / STEP).round().as_ivec2();
            let uses = contents.iter().map(|(entity, (setup, ..))| (*entity, setup.clone())).collect();
            let key = Key { middle, uses, ground: self.ground.version.clone() };
            if looked.key.as_ref().is_some_and(|before| before.is_same(&key)) {
                continue;
            }
            looked.key = Some(key);
            looked.task = Some(AsyncComputeTaskPool::get().spawn(points_of(looked.node, contents, ground.clone(), middle.as_vec2() * STEP)));
        }
    }
}

/// What comes out of a node around a place, for each use of the graph: how it is used, the graph,
/// the height of the ground without a landscape.
async fn points_of(node: NodeId, contents: Vec<(Entity, (Arc<Setup>, Arc<Graph>, f32))>, ground: Arc<GroundCopy>, middle: Vec2) -> Vec<oxide_procedural::Point> {
    let area = Area::new(middle - AROUND, middle + AROUND);
    let mut points = Vec::new();
    for (_, (setup, graph, height)) in contents {
        let level = Level { ground: ground.clone(), height };
        // What is wrong with it is said by the graph itself.
        let plan = Plan::of_node(&graph, &setup, node).ok().filter(|plan| plan.touches(area));
        let made = plan.and_then(|plan| plan.run(&level, area).ok()).unwrap_or_default();
        points.extend(made.placed.into_iter().map(|placed| placed.point));
    }
    if points.len() > MOST {
        let far = |point: &oxide_procedural::Point| point.position.truncate().distance_squared(middle);
        points.select_nth_unstable_by(MOST, |a, b| far(a).total_cmp(&far(b)));
        points.truncate(MOST);
    }
    points
}

/// A pin on each point, with a line towards where it faces.
pub(super) fn draw_points(
    procedural: Res<Procedural>,
    editor: Res<EditorState>,
    views: Query<&GlobalTransform, With<EditorCamera>>,
    mut near: Gizmos<HelperGizmos>,
    mut behind: Gizmos<HiddenHelperGizmos>,
) {
    /// Of the distance: they are as large on the screen wherever they are.
    const SIZE: f32 = 0.018;
    // Nothing follows them any more after the last object with a graph went away.
    let are_shown = !editor.viewing_game() && !procedural.contents.is_empty();
    let Some(view) = views.iter().next().filter(|_| are_shown) else { return };
    let [_, r, g, b] = icon_colors::PROCEDURAL.to_be_bytes();
    let color = Color::srgb_u8(r, g, b);
    for point in procedural.looked.values().flat_map(|looked| &looked.points) {
        let size = (view.translation().distance(point.position) * SIZE).clamp(0.1, 3.0);
        let (up, ahead) = (point.position + point.rotation * Vec3::Z * size, point.position + point.rotation * Vec3::X * size * 0.7);
        for (from, to) in [(point.position, up), (point.position, ahead), (ahead, up)] {
            near.line(from, to, color);
            behind.line(from, to, color.with_alpha(0.25));
        }
    }
}
