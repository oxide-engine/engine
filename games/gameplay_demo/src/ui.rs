//! Interfaccia: tutta in file `.oxui` del Content (`oxide_runtime::ui`).
//!
//! - menu principale, pausa (Esc), impostazioni (video, audio, comandi con
//!   rimappatura, lingua), salvataggi e fine partita: le schermate standard
//!   di Oxide (`ui/screens/*.oxui`), con titolo e testi della demo nelle
//!   tabelle `Content/ui/locale/{en,it}.oxloc`;
//! - HUD: `Content/ui/hud.oxui` (monete, vite, tempo, cattura, prompt del
//!   santuario, avvisi);
//! - barre della vita sopra le guardie: `Content/ui/enemy_bar.oxui`, UI nel
//!   mondo agganciata a ogni guardia.
//!
//! I file sono anche incorporati nell'eseguibile: il gioco funziona lanciato
//! senza progetto; con l'editor aperto vince il Content, modificabile dal
//! vivo col UI Editor.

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

/// Ogni guardia ha la sua barra della vita: una radice UI figlia, agganciata
/// sopra la testa. Senza `Name`: non è stato del gioco (l'hot-restart e i
/// salvataggi la ricreano da qui).
fn add_health_bars(mut commands: Commands, guards: Query<Entity, Added<Health>>) {
    for guard in &guards {
        commands.entity(guard).with_child((
            UiRoot::new(ENEMY_BAR).with_layer(layers::WORLD),
            UiWorldAnchor { offset: Vec3::Z * 0.9, max_distance: 30.0, reference_distance: 14.0, ..default() },
        ));
    }
}

/// L'esito di salvataggi e caricamenti come avviso nell'HUD.
fn show_save_results(mut hud: ResMut<Hud>, mut saved: MessageReader<SaveFinished>, mut loaded: MessageReader<LoadFinished>) {
    for message in saved.read() {
        hud.toast(if message.result.is_ok() { "@toast.saved" } else { "@toast.save_failed" });
    }
    for message in loaded.read() {
        hud.toast(if message.result.is_ok() { "@toast.loaded" } else { "@toast.no_save" });
    }
}
