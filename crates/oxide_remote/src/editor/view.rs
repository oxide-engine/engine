//! Modi di vista del viewport: Lit, Unlit e Wireframe.
//!
//! Wireframe usa il `WireframePlugin` di Bevy (fili su tutte le mesh). Unlit
//! accende `unlit` su tutti i materiali standard e ricorda il valore di prima,
//! per rimetterlo tornando a Lit.

use super::EditorState;
use bevy::pbr::wireframe::{WireframeConfig, WireframePlugin};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use oxide_protocol::editing::ViewMode;

/// Il valore di `unlit` dei materiali prima del modo Unlit.
#[derive(Resource, Default)]
struct UnlitBackup(HashMap<AssetId<StandardMaterial>, bool>);

pub fn plugin(app: &mut App) {
    app.add_plugins(WireframePlugin::default())
        .init_resource::<UnlitBackup>()
        .add_systems(PostUpdate, apply_view_mode);
}

fn apply_view_mode(
    state: Res<EditorState>,
    mut wireframe: ResMut<WireframeConfig>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut backup: ResMut<UnlitBackup>,
) {
    // Durante il Play si vede il gioco com'è.
    let mode = if state.viewing_game() { ViewMode::Lit } else { state.view_mode };
    let wire = mode == ViewMode::Wireframe;
    if wireframe.global != wire {
        wireframe.global = wire;
        // Fili arancioni: i bianchi di Bevy spariscono sui materiali chiari.
        wireframe.default_color = Color::srgb(1.0, 0.55, 0.1);
    }
    if mode == ViewMode::Unlit {
        // Anche i materiali creati dopo il passaggio a Unlit.
        let ids: Vec<AssetId<StandardMaterial>> = materials.ids().filter(|id| !backup.0.contains_key(id)).collect();
        for id in ids {
            if let Some(mut material) = materials.get_mut(id) {
                backup.0.insert(id, material.unlit);
                material.unlit = true;
            }
        }
    } else if !backup.0.is_empty() {
        for (id, unlit) in backup.0.drain() {
            if let Some(mut material) = materials.get_mut(id) {
                material.unlit = unlit;
            }
        }
    }
}
