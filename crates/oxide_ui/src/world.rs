//! UI scale (DPI and resolution) and UI attached to world entities.

use bevy::prelude::*;
use bevy::transform::TransformSystems;
use bevy::window::PrimaryWindow;

use oxide_gameplay::split_screen::PlayerView;

use crate::root::{UiPlayer, UiRoot, UiRootState};
use crate::settings::GameSettings;

/// How the UI follows the resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Reflect)]
pub enum ScaleMode {
    /// Logical pixels: the UI only follows the system's DPI.
    None,
    /// Follows the window height relative to `reference`.
    MatchHeight,
    /// Follows the width.
    MatchWidth,
    /// The smaller of the two ratios: everything designed for `reference` fits.
    #[default]
    Fit,
}

/// UI scale: documents are written for a reference resolution
/// (1920 × 1080) and grow or shrink with the
/// window, independently of DPI. The player multiplies it with
/// `GameSettings.video.ui_scale`.
#[derive(Resource, Clone, Debug, Reflect)]
#[reflect(Resource)]
pub struct UiScaling {
    pub mode: ScaleMode,
    pub reference: Vec2,
    pub min: f32,
    pub max: f32,
    /// Simulated window (editor preview): `(simulated size,
    /// real frame in physical pixels)`. The scale applies as if the window
    /// had the simulated size.
    #[reflect(ignore)]
    pub simulate: Option<(Vec2, Vec2)>,
}

impl Default for UiScaling {
    fn default() -> Self {
        Self { mode: ScaleMode::Fit, reference: Vec2::new(1920.0, 1080.0), min: 0.25, max: 4.0, simulate: None }
    }
}

impl UiScaling {
    /// Physical pixels per layout unit with a window of `size` physical pixels.
    pub fn physical_scale(&self, size: Vec2, dpi: f32) -> f32 {
        let ratio = size / self.reference.max(Vec2::ONE);
        let scale = match self.mode {
            ScaleMode::None => dpi,
            ScaleMode::MatchHeight => ratio.y,
            ScaleMode::MatchWidth => ratio.x,
            ScaleMode::Fit => ratio.x.min(ratio.y),
        };
        scale.clamp(self.min, self.max)
    }
}

/// Puts a root's UI above a point in the world (health bars, names).
/// It goes on the same entity as [`UiRoot`]; the position is that of the entity
/// (or of its ancestor with `GlobalTransform`) plus `offset`.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default, Clone)]
pub struct UiWorldAnchor {
    pub offset: Vec3,
    /// Beyond this distance from the camera the UI disappears (0: always visible).
    pub max_distance: f32,
    /// Shrinks with distance: scale 1 at `reference_distance`.
    pub scale_with_distance: bool,
    pub reference_distance: f32,
}

impl Default for UiWorldAnchor {
    fn default() -> Self {
        Self { offset: Vec3::Z * 2.0, max_distance: 40.0, scale_with_distance: true, reference_distance: 8.0 }
    }
}

/// Roots hidden because their point is out of view.
#[derive(Component, Default)]
pub struct UiOffscreen(pub bool);

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<UiWorldAnchor>()
        .register_type::<UiScaling>()
        .init_resource::<UiScaling>()
        .add_systems(PostUpdate, update_scale.in_set(crate::UiSystems::Sync))
        .add_systems(Update, one_for_each_view)
        .add_systems(
            PostUpdate,
            place_anchored
                .after(TransformSystems::Propagate)
                .after(crate::UiSystems::Sync)
                .before(bevy::ui::UiSystems::Prepare),
        );
}

fn update_scale(
    scaling: Res<UiScaling>,
    settings: Res<GameSettings>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut ui_scale: ResMut<UiScale>,
) {
    let Ok(window) = windows.single() else { return };
    let dpi = window.scale_factor();
    let physical = Vec2::new(window.physical_width() as f32, window.physical_height() as f32);
    let user = settings.video.ui_scale.clamp(0.5, 2.0);
    let physical_scale = match scaling.simulate {
        // The real frame shows the simulated window shrunk.
        Some((simulated, frame)) => scaling.physical_scale(simulated, dpi) * (frame.y / simulated.y.max(1.0)),
        None => scaling.physical_scale(physical, dpi),
    };
    let scale = physical_scale * user / dpi.max(0.01);
    if (ui_scale.0 - scale).abs() > 1e-4 {
        ui_scale.0 = scale;
    }
}

/// The player who does not see this root, attached with [`UiWorldAnchor`]: their own name
/// is over their head for the others.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiNotFor(pub Entity);

/// What is attached to an entity for the players after the first: the same document, in
/// their part of the window. It hangs from the first one, so `self:` finds the same data.
#[derive(Component)]
struct Twin {
    of: Entity,
}

/// A name over a head is seen by each player at this machine, from where they are.
#[allow(clippy::type_complexity)]
fn one_for_each_view(
    views: Query<&PlayerView>,
    roots: Query<(Entity, Ref<UiRoot>, Ref<UiWorldAnchor>, Option<&UiNotFor>), (Without<Twin>, Without<UiPlayer>)>,
    mut twins: Query<(Entity, &Twin, &UiPlayer, &mut UiRoot, &mut UiWorldAnchor), With<Twin>>,
    players: Query<&oxide_gameplay::player::PlayerState>,
    mut commands: Commands,
) {
    if views.is_empty() && twins.is_empty() {
        return;
    }
    let mut seats: Vec<(u32, Entity)> = views.iter().filter_map(|view| Some((players.get(view.player).ok()?.number, view.player))).collect();
    seats.sort_unstable();
    let others: Vec<Entity> = seats.into_iter().skip(1).map(|(_, player)| player).collect();
    let mut there = bevy::ecs::entity::EntityHashSet::default();
    for (entity, twin, player, mut root, mut anchor) in &mut twins {
        let Ok((_, of, at, _)) = roots.get(twin.of) else {
            // It went away with what it hung from, or is about to.
            commands.entity(entity).try_despawn();
            continue;
        };
        if !others.contains(&player.0) {
            commands.entity(entity).try_despawn();
            continue;
        }
        there.insert(twin.of);
        if of.is_changed() {
            root.set_if_neq((*of).clone());
        }
        if at.is_changed() {
            anchor.set_if_neq((*at).clone());
        }
    }
    for (entity, root, anchor, not_for) in roots.iter().filter(|(entity, ..)| !there.contains(entity)) {
        for player in &others {
            let mut twin = commands.spawn((Twin { of: entity }, UiPlayer(*player), (*root).clone(), (*anchor).clone(), oxide_remote::EditorOnly, ChildOf(entity)));
            if let Some(not_for) = not_for {
                twin.insert(*not_for);
            }
        }
    }
}

/// The attached roots follow their point on the screen.
#[allow(clippy::type_complexity)]
fn place_anchored(
    roots: Query<(Entity, &UiWorldAnchor, &UiRootState, Option<&UiPlayer>, Option<&UiNotFor>), With<UiRoot>>,
    players: Query<(Entity, &oxide_gameplay::player::PlayerState), With<oxide_gameplay::player::LocalPlayer>>,
    transforms: Query<&GlobalTransform>,
    parents: Query<&ChildOf>,
    cameras: Query<(&Camera, &GlobalTransform, Option<&PlayerView>, Has<oxide_remote::EditorOnly>), With<Camera3d>>,
    mut trees: Query<(&mut UiTransform, &ComputedNode)>,
    mut offscreen: Query<&mut UiOffscreen>,
    scale: Res<UiScale>,
    mut commands: Commands,
) {
    // In a divided window the camera of the game is that of the first player.
    let main = cameras.iter().filter(|(c, ..)| c.is_active).max_by_key(|(c, _, view, copy)| (c.order, !(view.is_some() && *copy)));
    let first = players.iter().min_by_key(|(_, player)| player.number).map(|(player, _)| player);
    for (entity, anchor, state, player, not_for) in &roots {
        let own = player.and_then(|player| cameras.iter().find(|(_, _, view, _)| view.is_some_and(|view| view.player == player.0)));
        let camera = own.or(main).map(|(camera, place, ..)| (camera, place));
        let Some(tree) = state.tree else { continue };
        let position = std::iter::once(entity)
            .chain(parents.iter_ancestors(entity))
            .find_map(|e| transforms.get(e).ok())
            .map(|t| t.translation() + anchor.offset);
        let whose = player.map(|player| player.0).or(first);
        let position = position.filter(|_| not_for.is_none_or(|not_for| Some(not_for.0) != whose));
        let screen = camera.zip(position).and_then(|((camera, camera_transform), position)| {
            let distance = camera_transform.translation().distance(position);
            if anchor.max_distance > 0.0 && distance > anchor.max_distance {
                return None;
            }
            camera.world_to_viewport(camera_transform, position).ok().map(|p| (p, distance))
        });
        let hidden = screen.is_none();
        match offscreen.get_mut(entity) {
            Ok(mut flag) => {
                if flag.0 != hidden {
                    flag.0 = hidden;
                }
            }
            Err(_) => {
                commands.entity(entity).insert(UiOffscreen(hidden));
            }
        }
        let Some((point, distance)) = screen else { continue };
        let Ok((mut transform, computed)) = trees.get_mut(tree) else { continue };
        let size = computed.size * computed.inverse_scale_factor;
        let s = scale.0.max(0.01);
        let factor = if anchor.scale_with_distance { (anchor.reference_distance / distance.max(0.01)).clamp(0.25, 2.0) } else { 1.0 };
        // At the bottom centre on the point.
        let x = point.x / s - size.x * 0.5;
        let y = point.y / s - size.y;
        let translation = Val2::px(x, y);
        if transform.translation != translation {
            transform.translation = translation;
        }
        let scale_vec = Vec2::splat(factor);
        if transform.scale != scale_vec {
            transform.scale = scale_vec;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_gameplay::player::{LocalPlayer, PlayerState};

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(one_for_each_view).initialize(&mut world);
        IntoSystem::into_system(place_anchored).initialize(&mut world);
        IntoSystem::into_system(update_scale).initialize(&mut world);
    }

    #[test]
    fn a_name_over_a_head_is_seen_in_every_part_of_the_window() {
        let mut world = World::new();
        let player = |world: &mut World, number: u32| world.spawn((PlayerState { number, ..default() }, LocalPlayer::default())).id();
        let (first, second) = (player(&mut world, 1), player(&mut world, 2));
        let head = world.spawn_empty().id();
        let name = world.spawn((UiRoot::new("name.oxui"), UiWorldAnchor::default(), UiNotFor(second), ChildOf(head))).id();
        let twins = |world: &mut World| {
            world.run_system_cached(one_for_each_view).unwrap();
            let mut twins = world.query::<(&Twin, &UiPlayer, &UiRoot, Option<&UiNotFor>)>();
            twins.iter(world).map(|(twin, player, root, not_for)| (twin.of, player.0, root.document.clone(), not_for.map(|not_for| not_for.0))).collect::<Vec<_>>()
        };
        assert!(twins(&mut world).is_empty(), "one picture, one name");
        let views: Vec<Entity> = [first, second].map(|player| world.spawn(PlayerView { player, area: Rect::default() }).id()).to_vec();
        assert_eq!(twins(&mut world), [(name, second, "name.oxui".to_owned(), Some(second))]);
        world.get_mut::<UiRoot>(name).unwrap().document = "other.oxui".into();
        let changed = twins(&mut world);
        assert!(changed.len() == 1 && changed[0].2 == "other.oxui", "{changed:?}");
        for view in views {
            world.despawn(view);
        }
        assert!(twins(&mut world).is_empty(), "the window is whole again");
        assert!(world.get_entity(name).is_ok());
    }
}
