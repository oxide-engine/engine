//! A component of this game with tools of its own in the editor: an object that walks a
//! round of stops while the game plays (`Content/levels/patrol.scn.ron`).
//!
//! The first half is the game: [`Patrol`] and the system that moves the object. The
//! second is what the editor shows while the object is selected: a ghost of it at every
//! stop, turned as it will be, the way between them, and a handle on each stop to drag
//! it over the ground (with Shift, up and down). Both are ordinary systems: the
//! resources of the editor ([`Ghosts`], [`Handles`]) exist only when the game runs in
//! it, and in a packaged game these systems do nothing.
//!
//! The engine's own `Mover` (a platform that goes to one place and back) is made in the
//! same way. The details are in "Tools for your components" of the documentation.

use bevy::prelude::*;
use oxide_runtime::axes::facing;
use oxide_runtime::editor_tools::component_handles::component_edit;
use oxide_runtime::editor_tools::{EditorGizmos, EditorState, Ghosts, Handle, HandleId, HandleSystems, Handles, Motion};
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::multiplayer::ShareAppExt;

/// Goes round its stops and back to where it started, over and over.
#[derive(Component, Reflect, Debug, Clone, PartialEq)]
#[reflect(Component, Default)]
pub struct Patrol {
    /// The stops, in meters from where the object is placed. Drag them in the viewport.
    pub stops: Vec<Vec3>,
    /// Meters per second.
    pub speed: f32,
    /// Seconds at each stop.
    pub wait: f32,
}

impl Default for Patrol {
    fn default() -> Self {
        Self { stops: vec![Vec3::X * 3.0], speed: 2.0, wait: 1.0 }
    }
}

impl Patrol {
    /// The places of the round, from `home`.
    fn places(&self, home: Vec3) -> Vec<Vec3> {
        std::iter::once(home).chain(self.stops.iter().map(|stop| home + *stop)).collect()
    }
}

/// How far a patrol has come. Without `Reflect` it stays out of Details and of the level.
#[derive(Component)]
struct Round {
    home: Vec3,
    /// The place it is going to, in [`Patrol::places`].
    next: usize,
    waited: f32,
}

pub fn plugin(app: &mut App) {
    app.add_systems(FixedUpdate, walk.in_set(GameplaySystems).run_if(game_running));
    // Whoever plays with others sees it go round: it walks on the machine that hosts.
    app.share::<Patrol>();
    // The editor reads the mouse between the two.
    app.init_resource::<BeforeDrag>()
        .add_systems(Update, (offer.in_set(HandleSystems::Offer), apply.in_set(HandleSystems::Apply)));
}

// ---- The game ---------------------------------------------------------------

fn walk(time: Res<Time>, mut commands: Commands, mut patrols: Query<(Entity, &Patrol, &mut Transform, Option<&mut Round>)>) {
    for (entity, patrol, mut transform, round) in &mut patrols {
        let Some(mut round) = round else {
            commands.entity(entity).insert(Round { home: transform.translation, next: 1, waited: 0.0 });
            continue;
        };
        let places = patrol.places(round.home);
        let to = places[round.next % places.len()] - transform.translation;
        let step = patrol.speed * time.delta_secs();
        if to.length() > step {
            transform.translation += to.normalize() * step;
            turn(&mut transform, to);
            continue;
        }
        transform.translation += to;
        round.waited += time.delta_secs();
        if round.waited >= patrol.wait {
            round.waited = 0.0;
            round.next = (round.next + 1) % places.len();
        }
    }
}

/// The front of the object where it goes, without tilting it on a slope.
fn turn(transform: &mut Transform, to: Vec3) {
    if let Ok(ahead) = Dir3::new(to.with_z(0.0)) {
        transform.rotation = facing(ahead.as_vec3());
    }
}

// ---- The editor -------------------------------------------------------------

/// The component as it was when a stop was grabbed: undo goes back to it.
#[derive(Resource, Default)]
struct BeforeDrag(Option<Patrol>);

/// The place an object hangs from: a `Transform` is in its axes, a handle in the world's.
fn parent_place(parent: Option<&ChildOf>, places: &Query<&GlobalTransform>) -> GlobalTransform {
    parent.and_then(|parent| places.get(parent.parent()).ok()).copied().unwrap_or_default()
}

/// Every frame, for the selected patrols: a ghost and a handle at each stop.
fn offer(
    editor: Option<Res<EditorState>>,
    ghosts: Option<ResMut<Ghosts>>,
    handles: Option<ResMut<Handles>>,
    lines: Option<Gizmos<EditorGizmos>>,
    patrols: Query<(Entity, &Patrol, &Transform, Option<&ChildOf>)>,
    places: Query<&GlobalTransform>,
) {
    let (Some(editor), Some(mut ghosts), Some(mut handles), Some(mut lines)) = (editor, ghosts, handles, lines) else { return };
    let color = Color::srgb(0.3, 0.8, 1.0);
    // Selected, and not during Play.
    for (entity, patrol, transform, parent) in patrols.iter().filter(|(entity, ..)| editor.is_edited(*entity)) {
        let parent = parent_place(parent, &places);
        let round = patrol.places(transform.translation);
        for (i, stop) in patrol.stops.iter().enumerate() {
            let mut there = Transform { translation: transform.translation + *stop, ..*transform };
            let ahead = there.translation - round[i];
            turn(&mut there, ahead);
            let there = parent.mul_transform(there);
            ghosts.show(entity, there);
            handles.offer(Handle {
                id: HandleId { entity, index: i as u32 },
                position: there.translation(),
                motion: Motion::Free,
                color,
                selectable: false,
                label: Some(format!("{}", i + 1)),
            });
        }
        lines.linestrip(round.iter().chain(round.first()).map(|place| parent.transform_point(*place)), color);
    }
}

/// Writes in the component what the mouse did with its handles.
fn apply(
    editor: Option<ResMut<EditorState>>,
    handles: Option<Res<Handles>>,
    registry: Res<AppTypeRegistry>,
    mut before: ResMut<BeforeDrag>,
    mut patrols: Query<(&mut Patrol, &Transform, Option<&ChildOf>)>,
    places: Query<&GlobalTransform>,
) {
    let (Some(mut editor), Some(handles)) = (editor, handles) else { return };
    if let Some(drag) = handles.drag()
        && let Ok((mut patrol, transform, parent)) = patrols.get_mut(drag.id.entity)
    {
        if drag.started {
            before.0 = Some(patrol.clone());
        }
        let local = parent_place(parent, &places).affine().inverse().transform_point3(drag.position);
        if let Some(stop) = patrol.stops.get_mut(drag.id.index as usize) {
            *stop = local - transform.translation;
        }
    }
    if let Some(finished) = handles.finished()
        && let Ok((mut patrol, ..)) = patrols.get_mut(finished.drag.id.entity)
        && let Some(before) = before.0.take()
    {
        if finished.cancelled {
            // Esc while dragging.
            *patrol = before;
        } else {
            // One step of the editor's undo.
            editor.component_edits.extend(component_edit(&registry, finished.drag.id.entity, "Move Stop", &before, &patrol));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(walk).initialize(&mut World::new());
        IntoSystem::into_system(offer).initialize(&mut World::new());
        IntoSystem::into_system(apply).initialize(&mut World::new());
    }

    #[test]
    fn it_goes_round_and_comes_back() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default()).add_systems(Update, walk);
        let start = Vec3::new(5.0, 0.0, 1.0);
        let patrol = Patrol { stops: vec![Vec3::Y * 2.0], speed: 1.0, wait: 0.0 };
        let guard = app.world_mut().spawn((patrol, Transform::from_translation(start))).id();
        let mut farthest = 0.0_f32;
        for _ in 0..50 {
            app.world_mut().resource_mut::<Time>().advance_by(std::time::Duration::from_millis(100));
            app.update();
            farthest = farthest.max(app.world().get::<Transform>(guard).unwrap().translation.distance(start));
        }
        let end = app.world().get::<Transform>(guard).unwrap().translation;
        assert!((farthest - 2.0).abs() < 1e-3 && end.distance(start) < 1.0, "{farthest} {end}");
    }
}
