//! Where shared entities are: taken on the server, sent when they change, drawn by the
//! clients between two positions that have arrived.

use bevy::prelude::*;
use bevy_replicon::bytes::Bytes;
use bevy_replicon::prelude::*;
use bevy_replicon::shared::replication::deferred_entity::DeferredEntity;
use bevy_replicon::shared::replication::registry::ctx::{RemoveCtx, WriteCtx};
use std::collections::VecDeque;

use super::clock::{ClockSystems, NetClock, SEND_EVERY};
use crate::Role;
use crate::place::Place;

/// On a client: this entity is moved here at once, with the same code as on the server, and
/// not shown where the server says. The places that arrive are still in [`Places`].
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Predicted;

/// This shared entity is not told where it is: every machine finds it out by itself (a
/// platform that is a function of time), or it does not matter.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct StillPlace;

/// On a client: the last places of an entity that arrived, with their step.
#[derive(Component, Clone, Debug, Default)]
pub struct Places {
    known: VecDeque<(u32, Place)>,
}

const MOST_PLACES: usize = 32;

/// After this many silent sends an entity was still, and not lost on the way.
const SILENT_SENDS: u32 = 4;

impl Places {
    pub fn newest(&self) -> Option<(u32, Place)> {
        self.known.back().copied()
    }

    fn add(&mut self, step: u32, place: Place) {
        if let Some((last, before)) = self.known.back().copied() {
            let gap = step.wrapping_sub(last) as i32;
            if gap <= 0 {
                return;
            }
            // Nothing is sent of what does not move: it stayed where it was until just before.
            if gap as u32 > SEND_EVERY * SILENT_SENDS {
                self.known.push_back((step.wrapping_sub(SEND_EVERY), before));
            }
        }
        self.known.push_back((step, place));
        while self.known.len() > MOST_PLACES {
            self.known.pop_front();
        }
    }

    /// Where the entity was at `time` (in steps), and whether it is still on its way.
    fn at(&mut self, time: f64) -> Option<(Vec3, Quat, bool)> {
        while self.known.len() >= 2 && self.known[1].0 as f64 <= time {
            self.known.pop_front();
        }
        let (from_step, from) = *self.known.front()?;
        let Some((to_step, to)) = self.known.get(1).copied() else {
            return Some((from.translation(), from.rotation(), false));
        };
        if from.jump() != to.jump() || time <= from_step as f64 {
            return Some((from.translation(), from.rotation(), true));
        }
        let part = ((time - from_step as f64) / to_step.wrapping_sub(from_step) as f64).clamp(0.0, 1.0) as f32;
        Some((from.translation().lerp(to.translation(), part), from.rotation().slerp(to.rotation(), part), true))
    }
}

/// The systems of the places.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum PlaceSystems {
    /// On the server, in `FixedPostUpdate`: where everything is after the step.
    Take,
    /// On a client, in `PreUpdate`: everything is put where it was at the time that is shown.
    Show,
}

pub(crate) fn plugin(app: &mut App) {
    app.add_plugins(PlaceRule)
        .configure_sets(FixedPostUpdate, PlaceSystems::Take.before(ClockSystems::Send))
        .configure_sets(PreUpdate, PlaceSystems::Show.after(ClockSystems::Listen))
        .add_systems(FixedPostUpdate, take.in_set(PlaceSystems::Take).run_if(in_state(ServerState::Running)))
        .add_systems(PreUpdate, (give_a_place, show).chain().in_set(PlaceSystems::Show).run_if(|role: Res<Role>| *role == Role::Client));
}

struct PlaceRule;

impl Plugin for PlaceRule {
    fn build(&self, app: &mut App) {
        app.replicate::<Place>().set_receive_fns::<Place>(write_place, remove_place);
    }
}

fn write_place(ctx: &mut WriteCtx, rule: &RuleFns<Place>, entity: &mut DeferredEntity, message: &mut Bytes) -> Result<()> {
    let place = rule.deserialize(ctx, message)?;
    let step = ctx.message_tick.get();
    match entity.get_mut::<Places>() {
        Some(mut places) => places.add(step, place),
        None => {
            let mut places = Places::default();
            places.add(step, place);
            entity.insert(places);
        }
    }
    Ok(())
}

fn remove_place(_: &mut RemoveCtx, entity: &mut DeferredEntity) {
    entity.remove::<Places>();
}

/// Farther than this between two sends (m), and faster than it already went, it was put there.
const JUMP: f32 = 3.0;

type Moved = (With<Replicated>, Without<StillPlace>, Or<(Changed<Transform>, Without<Place>)>);

/// How far an entity went between its last two places (m).
#[derive(Component, Default)]
struct Stride(f32);

fn take(mut moved: Query<(Entity, &Transform, Option<(&mut Place, &mut Stride)>), Moved>, mut commands: Commands) {
    for (entity, transform, place) in &mut moved {
        let Some((mut place, mut stride)) = place else {
            commands.entity(entity).try_insert((Place::new(transform), Stride::default()));
            continue;
        };
        let went = transform.translation.distance(place.translation());
        let jumped = went > JUMP && went > stride.0 * 3.0;
        let now = place.moved_to(transform, jumped);
        if place.set_if_neq(now) {
            stride.0 = went;
        }
    }
}

/// What the server made and is not an actor has only what arrived.
fn give_a_place(mut new: Query<(Entity, &mut Places), Without<Transform>>, mut commands: Commands) {
    for (entity, mut places) in &mut new {
        let place = places.at(f64::MAX).unwrap_or_default();
        commands.entity(entity).try_insert((Transform::from_translation(place.0).with_rotation(place.1), Visibility::default()));
    }
}

fn show(clock: Res<NetClock>, mut shared: Query<(&mut Transform, &mut Places), Without<Predicted>>) {
    if !clock.is_synced() {
        return;
    }
    for (mut transform, mut places) in &mut shared {
        let Some((translation, rotation, _)) = places.bypass_change_detection().at(clock.shown) else { continue };
        if transform.translation != translation || transform.rotation != rotation {
            transform.translation = translation;
            transform.rotation = rotation;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(x: f32) -> Place {
        Place::new(&Transform::from_xyz(x, 0.0, 0.0))
    }

    #[test]
    fn between_two_places() {
        let mut places = Places::default();
        for (step, x) in [(10, 0.0), (12, 1.0), (14, 3.0)] {
            places.add(step, place(x));
        }
        assert_eq!(places.at(9.0).unwrap().0.x, 0.0);
        assert_eq!(places.at(11.0).unwrap().0.x, 0.5);
        assert_eq!(places.at(13.0).unwrap().0.x, 2.0);
        assert_eq!(places.at(99.0).unwrap().0.x, 3.0);
    }

    /// Something that was still for a while does not set out before it did.
    #[test]
    fn after_a_rest_it_leaves_at_once() {
        let mut places = Places::default();
        places.add(10, place(0.0));
        places.add(500, place(1.0));
        assert_eq!(places.at(490.0).unwrap().0.x, 0.0);
        assert_eq!(places.at(499.0).unwrap().0.x, 0.5);
        // One state lost on the way is not a rest.
        places.add(504, place(3.0));
        assert_eq!(places.at(502.0).unwrap().0.x, 2.0);
    }

    #[test]
    fn a_jump_is_not_swept() {
        let mut places = Places::default();
        places.add(10, place(0.0));
        places.add(12, place(0.0).moved_to(&Transform::from_xyz(50.0, 0.0, 0.0), true));
        assert_eq!(places.at(11.9).unwrap().0.x, 0.0);
        assert_eq!(places.at(12.0).unwrap().0.x, 50.0);
    }

    #[test]
    fn old_news_is_not_news() {
        let mut places = Places::default();
        places.add(10, place(0.0));
        places.add(12, place(1.0));
        places.add(11, place(9.0));
        assert_eq!(places.newest().unwrap().0, 12);
        assert_eq!(places.at(11.0).unwrap().0.x, 0.5);
    }
}
