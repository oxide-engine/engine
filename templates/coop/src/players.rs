//! How the players look, on every machine: a colour for each, the logs on their back, their
//! name over the head, and who fell lies down.

use bevy::prelude::*;
use oxide_runtime::EditorOnly;
use oxide_runtime::animation::Animator;
use oxide_runtime::axes::UP;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::primitives::BaseColor;
use oxide_runtime::ui::prelude::*;
use oxide_runtime::ui::root::layers;

use crate::hands::Carrying;
use crate::health::{Downed, FULL, Health};

/// The colour of a player, by their number: 1, 2, 3…
pub fn color_of(number: u32) -> Color {
    const COLORS: [Color; 8] = [
        Color::srgb(0.95, 0.55, 0.15),
        Color::srgb(0.2, 0.6, 0.95),
        Color::srgb(0.35, 0.8, 0.35),
        Color::srgb(0.85, 0.35, 0.75),
        Color::srgb(0.95, 0.85, 0.25),
        Color::srgb(0.25, 0.8, 0.8),
        Color::srgb(0.9, 0.3, 0.3),
        Color::srgb(0.75, 0.75, 0.8),
    ];
    COLORS[number.saturating_sub(1) as usize % COLORS.len()]
}

/// The same as a document of the UI writes it: `#f28c26`.
pub fn written_color_of(number: u32) -> String {
    color_of(number).to_srgba().to_hex()
}

/// What is read over the head of a player: `Content/ui/name.oxui`.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Nameplate {
    pub name: String,
    pub color: String,
    /// 0..1.
    pub health: f32,
    pub down: bool,
    /// How much they were helped, 0..1.
    pub help: f32,
}

pub fn plugin(app: &mut App) {
    app.register_type::<Nameplate>()
        .add_systems(Update, (dress, lie_down, find_the_back, stay_on_the_back, give_a_name, write_the_names).run_if(game_running));
}

/// The bone of the Mannequin that the pack hangs from.
const BACK: &str = "spine_03";

/// On a pack: the bone it stays on, and where it is for that bone.
#[derive(Component)]
struct OnTheBack {
    bone: Entity,
    place: GlobalTransform,
}

/// Once, when the model of the player is there: the pack stays where the Actor puts it, on the
/// back of somebody who stands.
fn find_the_back(
    packs: Query<(Entity, &Name, &ChildOf, &GlobalTransform), (With<BaseColor>, Without<OnTheBack>)>,
    characters: Query<(), With<Carrying>>,
    children: Query<&Children>,
    bones: Query<(&Name, &GlobalTransform)>,
    mut commands: Commands,
) {
    for (pack, name, character, place) in &packs {
        if name.as_str() != "Pack" || !characters.contains(character.parent()) {
            continue;
        }
        let bone = children.iter_descendants(character.parent()).find_map(|part| bones.get(part).ok().filter(|(name, _)| name.as_str() == BACK).map(|(_, at)| (part, at)));
        if let Some((bone, at)) = bone.filter(|(_, at)| at.translation().distance(place.translation()) < 1.0) {
            let place = GlobalTransform::from(at.affine().inverse() * place.affine());
            commands.entity(pack).insert(OnTheBack { bone, place });
        }
    }
}

/// It follows the bone, also when its player lies on the ground.
fn stay_on_the_back(mut packs: Query<(&OnTheBack, &ChildOf, &mut Transform)>, places: Query<&GlobalTransform>) {
    for (on, character, mut place) in &mut packs {
        let (Ok(bone), Ok(character)) = (places.get(on.bone), places.get(character.parent())) else { continue };
        *place = (*bone * on.place).reparented_to(character);
    }
}

/// The parts of the Actor `characters/player.oxactor` that follow the state of the player.
fn dress(
    characters: Query<(Entity, &Carrying, Option<&ControlledBy>)>,
    players: Query<&PlayerState>,
    children: Query<&Children>,
    mut parts: Query<(&Name, Option<&mut BaseColor>, &mut Visibility)>,
) {
    for (character, carrying, controlled) in &characters {
        let color = controlled.and_then(|by| players.get(by.0).ok()).map(|player| color_of(player.number));
        for part in children.iter_descendants(character) {
            let Ok((name, tint, mut visibility)) = parts.get_mut(part) else { continue };
            // "Log 1", "Log 2", "Log 3".
            if let Some(number) = name.as_str().strip_prefix("Log ").and_then(|number| number.parse::<u32>().ok()) {
                visibility.set_if_neq(if number <= carrying.logs { Visibility::Inherited } else { Visibility::Hidden });
            }
            if let (Some(mut tint), Some(color)) = (tint, color) {
                tint.set_if_neq(BaseColor(color));
            }
        }
    }
}

/// `down` is a parameter of `characters/mannequin/mannequin.oxanim`.
fn lie_down(mut characters: Query<(&mut Animator, Has<Downed>), With<Health>>) {
    for (mut animator, down) in &mut characters {
        animator.set_bool("down", down);
    }
}

/// `OnlyHere`: each machine makes the names it shows. The player does not see their own.
fn give_a_name(characters: Query<(Entity, &ControlledBy), (With<Health>, Added<ControlledBy>)>, mut commands: Commands) {
    for (character, controlled) in &characters {
        commands.spawn((
            Name::new("Name"),
            Nameplate::default(),
            UiRoot::new("ui/name.oxui").with_layer(layers::WORLD),
            UiWorldAnchor { offset: UP * 1.25, max_distance: 60.0, reference_distance: 12.0, ..default() },
            UiNotFor(controlled.0),
            ChildOf(character),
            OnlyHere,
            EditorOnly,
        ));
    }
}

fn write_the_names(
    mut names: Query<(&mut Nameplate, &ChildOf)>,
    characters: Query<(&Health, &ControlledBy, Option<&Downed>)>,
    players: Query<&PlayerState>,
) {
    for (mut plate, character) in &mut names {
        let Ok((health, controlled, downed)) = characters.get(character.parent()) else { continue };
        let Ok(player) = players.get(controlled.0) else { continue };
        plate.set_if_neq(Nameplate {
            name: player.name.clone(),
            color: written_color_of(player.number),
            health: health.left / FULL,
            down: downed.is_some(),
            help: downed.map_or(0.0, |downed| downed.help),
        });
    }
}
