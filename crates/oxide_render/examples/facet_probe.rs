//! Probe: starts the renderer, prints what the GPU offers for Facet and exits.
//!
//! ```powershell
//! cargo run -p oxide_render --example facet_probe
//! ```

use bevy::prelude::*;
use oxide_render::axes::*;
use oxide_render::facet::FacetPlugin;

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, AxesPlugin, FacetPlugin))
        .add_systems(Update, exit_after_frames)
        .run();
}

fn exit_after_frames(mut frames: Local<u32>, mut exit: MessageWriter<AppExit>) {
    *frames += 1;
    if *frames > 3 {
        exit.write(AppExit::Success);
    }
}
