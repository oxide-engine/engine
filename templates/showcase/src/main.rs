//! {{title}}: made from the Showcase template of OxideEngine.
//!
//! Two levels that show what the renderer does, kept up to date with the
//! engine:
//!
//! - `Content/levels/patina.scn.ron` (the start level): global illumination
//!   with Patina. A Cornell box, a corridor lit only by bounce light, an
//!   emissive panel, coloured cubes whose colour bleeds around them, a glossy
//!   floor and a chrome sphere for reflections.
//! - `Content/levels/facet.scn.ron`: virtual geometry with Facet. A field of
//!   boulders and cliffs, all copies of one model of 330,000 triangles
//!   (`Content/models/rock.glb`, with Virtual Geometry on in its import
//!   settings), more than 20 million triangles in all.
//!
//! Open a level in the editor and look at it with the Visualize menu of the
//! viewport (Patina Overview, Facet Clusters, …). During Play the camera
//! flies: right mouse button to look, WASD, E/Q, Shift ([`fly_camera`]).
//!
//! Run it with hot-restart: `oxide-dev run .`.

use bevy::prelude::*;
use oxide_runtime::OxidePlugins;
use oxide_runtime::gameplay::prelude::*;

mod fly_camera;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("{{title}}"))
        .add_plugins(fly_camera::plugin)
        // No main menu: the game starts playing right away.
        .insert_resource(GameMode { start_in_menu: false, ..default() })
        .run();
}
