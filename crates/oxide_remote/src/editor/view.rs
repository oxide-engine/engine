//! I fili della vista Wireframe, disegnati dal `WireframePlugin` di Bevy.
//!
//! I modi di vista (Lit, Unlit, Wireframe) valgono per la sola camera del
//! viewport: li applica il runtime con `oxide_render::view_style::ViewStyle`.

use bevy::pbr::wireframe::{WireframeConfig, WireframePlugin};
use bevy::prelude::*;

pub fn plugin(app: &mut App) {
    app.add_plugins(WireframePlugin::default());
    // Fili arancioni: i bianchi di Bevy spariscono sui materiali chiari.
    app.world_mut().resource_mut::<WireframeConfig>().default_color = Color::srgb(1.0, 0.55, 0.1);
}
