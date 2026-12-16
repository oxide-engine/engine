//! The wires of the Wireframe view, drawn by Bevy's `WireframePlugin`.
//!
//! The view modes (Lit, Unlit, Wireframe) apply to the viewport camera
//! alone: the runtime applies them with `oxide_render::view_style::ViewStyle`.

use bevy::pbr::wireframe::{WireframeConfig, WireframePlugin};
use bevy::prelude::*;

pub fn plugin(app: &mut App) {
    app.add_plugins(WireframePlugin::default());
    // Orange wires: Bevy's white ones vanish on light materials.
    app.world_mut().resource_mut::<WireframeConfig>().default_color = Color::srgb(1.0, 0.55, 0.1);
}
