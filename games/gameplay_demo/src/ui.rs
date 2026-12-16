//! Interface: all in `.oxui` files of the Content (`oxide_runtime::ui`).
//!
//! - main menu, pause (Esc), settings (video, audio, controls with
//!   remapping, language), saves and game over: the standard screens
//!   of Oxide (`ui/screens/*.oxui`), with the demo's title and texts in the
//!   tables `Content/ui/locale/{en,it}.oxloc`;
//! - HUD: `Content/ui/hud.oxui` (coins, lives, time, capture, shrine
//!   prompt, notices);
//! - health bars above the guards: `Content/ui/enemy_bar.oxui`, UI in the
//!   world attached to each guard.
//!
//! The files are also embedded in the executable: the game works launched
//! without a project; with the editor open the Content wins, editable
//! live with the UI Editor.

use bevy::prelude::*;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::ui::prelude::*;
use oxide_runtime::ui::root::layers;

use crate::combat::{Health, Hud};
use crate::game::GameSet;

pub const HUD: &str = "ui/hud.oxui";
pub const ENEMY_BAR: &str = "ui/enemy_bar.oxui";

pub fn plugin(app: &mut App) {
    app.embed_ui_file(HUD, include_str!("../Content/ui/hud.oxui"))
        .embed_ui_file(ENEMY_BAR, include_str!("../Content/ui/enemy_bar.oxui"))
        .embed_ui_file("ui/locale/en.oxloc", include_str!("../Content/ui/locale/en.oxloc"))
        .embed_ui_file("ui/locale/it.oxloc", include_str!("../Content/ui/locale/it.oxloc"))
        .insert_resource(StandardScreens { hud: Some(HUD.into()), ..default() })
        .add_systems(Update, (add_health_bars, show_save_results).in_set(GameSet::Present));
}

/// Each guard has its own health bar: a child UI root, attached
/// above the head. Without `Name`: it is not game state (hot-restart and
/// saves recreate it from here).
fn add_health_bars(mut commands: Commands, guards: Query<Entity, Added<Health>>) {
    for guard in &guards {
        commands.entity(guard).with_child((
            UiRoot::new(ENEMY_BAR).with_layer(layers::WORLD),
            UiWorldAnchor { offset: Vec3::Z * 0.9, max_distance: 30.0, reference_distance: 14.0, ..default() },
        ));
    }
}

/// The outcome of saves and loads as a notice in the HUD.
fn show_save_results(mut hud: ResMut<Hud>, mut saved: MessageReader<SaveFinished>, mut loaded: MessageReader<LoadFinished>) {
    for message in saved.read() {
        hud.toast(if message.result.is_ok() { "@toast.saved" } else { "@toast.save_failed" });
    }
    for message in loaded.read() {
        hud.toast(if message.result.is_ok() { "@toast.loaded" } else { "@toast.no_save" });
    }
}
