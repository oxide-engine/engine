//! {{title}}: made from the Showcase template of OxideEngine.
//!
//! Levels that show what the renderer, the water and the weather do, kept up to date
//! with the engine:
//!
//! - `Content/levels/patina.scn.ron` (the start level): global illumination
//!   with Patina. A Cornell box, a corridor lit only by bounce light, an
//!   emissive panel, coloured cubes whose colour bleeds around them, a glossy
//!   floor and a chrome sphere for reflections.
//! - `Content/levels/facet.scn.ron`: virtual geometry with Facet. A field of
//!   boulders and cliffs, all copies of one model of 330,000 triangles
//!   (`Content/models/rock.glb`, with Virtual Geometry on in its import
//!   settings), more than 20 million triangles in all.
//! - `Content/levels/ocean.scn.ron`: the Surface water. An open sea, a
//!   beach and a headland that break the waves, a Calm Bay zone, and a boat
//!   that floats and that the arrow keys steer during Play ([`boat`]).
//! - `Content/levels/river.scn.ron`: Surface and Flow together. A river that
//!   ends in a simulated Flow Domain with a weir and a boulder, baked and set
//!   to Baked + local (Window > Water shows the costs).
//! - `Content/levels/weather.scn.ron`: the weather on a courtyard. Rain that a
//!   porch and a house keep out, cobblestones where the water gathers in the
//!   joints, and two zones, a storm and a snowfield. During Play the number
//!   keys change the weather ([`weather_keys`]).
//! - `Content/levels/patrol.scn.ron`: a component of the game with its own
//!   tools in the editor. Two guards go round their stops during Play; select
//!   one to see its ghosts and drag the stops ([`patrol`]).
//!
//! Open a level in the editor and look at it with the Visualize menu of the
//! viewport (Patina Overview, Facet Clusters, …). During Play the camera
//! flies: right mouse button to look, WASD, E/Q, Shift ([`fly_camera`]).
//!
//! Run it with hot-restart: `oxide-dev run .`.

use bevy::prelude::*;
use oxide_runtime::OxidePlugins;
use oxide_runtime::gameplay::prelude::*;

mod boat;
mod fly_camera;
mod patrol;
mod weather_keys;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("{{title}}"))
        .add_plugins(fly_camera::plugin)
        .add_plugins(boat::plugin)
        .add_plugins(patrol::plugin)
        .add_plugins(weather_keys::plugin)
        // No main menu: the game starts playing right away.
        .insert_resource(GameMode { start_in_menu: false, ..default() })
        .run();
}
