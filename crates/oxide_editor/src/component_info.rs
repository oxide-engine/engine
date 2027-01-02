//! What the editor knows about some components beyond their reflection
//! schema (which has no doc comments): the icon of their row in Add
//! Component, a tooltip for that row and for their fields, and the groups of
//! fields that only matter for some values of another field.
//!
//! The texts are English keys of `i18n::tr`.

use serde_json::Value;

/// The camera rig of the gameplay framework (`docs/cameraman.md`).
pub const CAMERAMAN: &str = "oxide_gameplay::cameraman::Cameraman";
/// A camera on a rail (`docs/camera-rail.md`).
pub const CAMERA_RAIL: &str = "oxide_gameplay::camera_rail::CameraRail";
pub const CAMERA_TOUR: &str = "oxide_gameplay::camera_tour::CameraTour";

/// A path or a road drawn in the ground, and a mesh drawn in it (`docs/terrain.md`).
pub const LANDSCAPE_SPLINE: &str = "oxide_terrain::LandscapeSpline";
pub const DRAW_IN_VIRTUAL_TEXTURE: &str = "oxide_terrain::DrawInVirtualTexture";

/// What a graph places in an area of the level (`docs/procedural.md`).
pub const PROCEDURAL_CONTENT: &str = "oxide_runtime::procedural::ProceduralContent";

/// The picture a spot light projects (`docs/rendering.md`).
pub const LIGHT_PATTERN: &str = oxide_protocol::render::LIGHT_PATTERN;

/// What the AI is made of (`docs/ai.md`).
pub const AI_SENSES: &str = "oxide_gameplay::ai::senses::AiSenses";
pub const AI_VISIBLE: &str = "oxide_gameplay::ai::senses::AiVisible";
pub const AI_TEAM: &str = "oxide_gameplay::ai::senses::AiTeam";
pub const AI_SIGHT_BLOCKER: &str = "oxide_gameplay::ai::senses::AiSightBlocker";
pub const AI_NOISE_MAKER: &str = "oxide_gameplay::ai::senses::AiNoiseMaker";
pub const AI_QUERY_TESTER: &str = "oxide_gameplay::ai::debug::AiQueryTester";

/// The icon of a component in Add Component (a name of `icons::ICONS`).
pub fn icon(component: &str) -> Option<&'static str> {
    match component {
        CAMERAMAN => Some("cameraman"),
        CAMERA_RAIL | CAMERA_TOUR => Some("camera-rail"),
        LANDSCAPE_SPLINE => Some("landscape-path"),
        DRAW_IN_VIRTUAL_TEXTURE => Some("decal"),
        PROCEDURAL_CONTENT => Some("procedural-graph"),
        LIGHT_PATTERN => Some("light-pattern"),
        AI_SENSES | AI_VISIBLE => Some("ai-senses"),
        AI_TEAM => Some("ai-all"),
        AI_SIGHT_BLOCKER => Some("ai-smoke"),
        AI_NOISE_MAKER => Some("ai-noise"),
        AI_QUERY_TESTER => Some("ai-query"),
        _ => None,
    }
}

/// What a component does: the tooltip of its row in Add Component.
pub fn description(component: &str) -> Option<&'static str> {
    match component {
        CAMERAMAN => Some(
            "Camera rig: follows the player behind its back without going through walls, looks from above like a strategy game, or walks the player where you click. Changing view during play blends smoothly.",
        ),
        CAMERA_RAIL => Some(
            "A camera that travels along a spline: how long it takes, where it looks, and how the view gets to it from the player's camera and back.",
        ),
        CAMERA_TOUR => Some(
            "On the camera of a Camera Rail: the player goes into the shot with C, holds it with Space, goes to any moment with the bar and comes back with C, with the keys on the screen. Meanwhile the player stands still and the mouse is free.",
        ),
        LANDSCAPE_SPLINE => Some(
            "A path or a road on the landscape along the spline of this entity: it takes the shape of the ground, and the rocks and the grass near it blend with it. The landscape needs its Runtime Virtual Texture.",
        ),
        DRAW_IN_VIRTUAL_TEXTURE => Some(
            "The mesh is also drawn on the landscape under it, seen from above, in its Runtime Virtual Texture: what blends with the ground blends with it too.",
        ),
        PROCEDURAL_CONTENT => Some(
            "Fills an area with what a Procedural Graph says: a wood, rocks on the slopes, lamps along a road. None of it is saved in the level: it is made around who looks.",
        ),
        LIGHT_PATTERN => Some("A picture in front of the lamp of a Spot Light: the shape of a headlight on the road, a window, leaves. It fills the cone of the light."),
        AI_SENSES => Some("The eyes, the ears and the memory of a character: it notices who has AI Visible, hears noises, remembers where they were and tells its team."),
        AI_VISIBLE => Some("Characters with AI Senses can see this. Put it on the player too."),
        AI_TEAM => Some("The side it is on: the same name is a friend, another one an enemy, no name is nobody's business."),
        AI_SIGHT_BLOCKER => Some("Hides what is behind it without being solid: smoke, tall grass. A sphere, as large as its scale makes it."),
        AI_NOISE_MAKER => Some("Makes a noise that characters hear while it moves fast enough: steps, wheels."),
        AI_QUERY_TESTER => Some("Asks an AI query from where it stands while you edit the level, and shows the answer. It does nothing in the game."),
        _ => None,
    }
}

/// `.stops[2].title` is a field like `.stops[0].title`.
fn without_indices(path: &str) -> String {
    let mut parts = path.split('[');
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |path, part| path + part.split_once(']').map_or("", |(_, rest)| rest))
}

/// The tooltip of a field; `path` is the reflection path of the field
/// (`.third_person.arm_length`).
pub fn field_tooltip(component: &str, path: &str) -> Option<&'static str> {
    let path = &without_indices(path);
    match component {
        CAMERAMAN => cameraman_field(path),
        CAMERA_RAIL => camera_rail_field(path),
        CAMERA_TOUR => match path.as_str() {
            ".title" => Some("What the screen says next to the key to press. A text that starts with @ is a string of the game."),
            ".document" => Some("The UI with the invitation and the controls. Empty: nothing on the screen, the keys work all the same."),
            ".stops" => Some("The places the player can go straight to: their names are on the screen, with a mark on the bar, and the arrow keys go from one to the other."),
            ".stops.title" => Some("What the screen calls it. A text that starts with @ is a string of the game."),
            ".stops.seconds" => Some("When the run gets there, in seconds from its start."),
            _ => None,
        },
        LANDSCAPE_SPLINE => landscape_spline_field(path),
        DRAW_IN_VIRTUAL_TEXTURE => match path.as_str() {
            ".opacity" => Some("How much of the ground it hides: 1 all of it."),
            ".order" => Some("Where two are in the same place, the one with the higher order is on top."),
            _ => None,
        },
        PROCEDURAL_CONTENT => match path.as_str() {
            ".graph" => Some("The Procedural Graph with the rules. Double-click it to open its nodes."),
            ".seed" => Some("Another number gives another result of the same kind."),
            ".size" => Some("The sides of the area, in m, with this object in the middle of it; it turns with the object. An object with a closed spline fills the inside of the spline instead."),
            ".parameters" => Some("The numbers that the graph leaves to choose here. Those that are not in the list are as in the graph."),
            _ => None,
        },
        LIGHT_PATTERN => (path == ".image").then_some("A black and white picture: white lets the light through, black stops it. Empty: the whole cone."),
        AI_SENSES => ai_senses_field(path),
        AI_VISIBLE => match path.as_str() {
            ".height" => Some("How tall it is, in m: characters look at its head, its chest and its feet."),
            ".stands_out" => Some("How much it stands out: 1 as usual, 0.5 is noticed in twice the time (crouched, in the dark), 0 is never seen."),
            _ => None,
        },
        AI_TEAM => (path == ".name").then_some("The name of the team. Who has the same one is a friend, who has another one an enemy."),
        AI_SIGHT_BLOCKER => match path.as_str() {
            ".radius" => Some("The radius of the sphere, in m, times the scale of the object."),
            ".density" => Some("How much each metre of it hides: at 1, two metres let 13% of the light through."),
            _ => None,
        },
        AI_NOISE_MAKER => match path.as_str() {
            ".radius" => Some("How far it can be heard, in m."),
            ".min_speed" => Some("Slower than this it makes no noise, in m/s: who sneaks is not heard."),
            ".every_secs" => Some("Seconds between a noise and the next."),
            _ => None,
        },
        AI_QUERY_TESTER => match path.as_str() {
            ".query" => Some("The AI Query to ask."),
            ".target" => Some("The name of the object the question is about. Empty: nobody."),
            _ => None,
        },
        _ => None,
    }
}

fn ai_senses_field(path: &str) -> Option<&'static str> {
    Some(match path {
        ".sight_range" => "How far it sees, in m. Drag the circle in the viewport. 0: it is blind.",
        ".sight_angle" => "How wide it sees, from one side to the other, in degrees. Drag the point at the edge in the viewport.",
        ".near_range" => "Closer than this, in m, it feels who is there, behind it too.",
        ".eye_height" => "How high its eyes are above the ground, in m.",
        ".notice_secs" => "How long it takes to notice somebody close, in front of it and in full view, in seconds. Farther away and at the edge of the eye it takes longer.",
        ".hearing_range" => "The farthest it hears a noise, in m. 0: it is deaf.",
        ".through_walls" => "What is left of the reach of a noise behind a wall, from 0 to 1.",
        ".memory_secs" => "After how long it forgets who it does not see any more, in seconds.",
        ".report_range" => "How far away its team hears of the enemies it sees, in m. 0: it says nothing.",
        ".report_delay" => "How long it takes to tell the team, in seconds.",
        _ => return None,
    })
}

/// The top-level fields of a component to leave out of Details, by field
/// name, given the component's value.
pub fn hidden_groups(component: &str, value: &Value) -> Vec<&'static str> {
    if component == CAMERA_RAIL {
        return camera_rail_hidden(value);
    }
    let hidden: &[&str] = match component {
        LANDSCAPE_SPLINE if value.get("material").and_then(Value::as_str).is_some_and(|material| !material.trim().is_empty()) => {
            &["albedo", "normal", "surface", "color", "roughness", "metallic"]
        }
        CAMERAMAN => match value.get("mode").and_then(Value::as_str) {
            Some("ThirdPerson") => &["top_down", "point_and_click"],
            Some("TopDown") => &["third_person", "point_and_click"],
            Some("PointAndClick") => &["third_person"],
            _ => &[],
        },
        _ => &[],
    };
    hidden.to_vec()
}

/// The settings of a rail that do nothing with the others as they are.
fn camera_rail_hidden(value: &Value) -> Vec<&'static str> {
    let is = |field: &str, wanted: &str| value.get(field).and_then(Value::as_str) == Some(wanted);
    let off = |field: &str| value.get(field).and_then(Value::as_bool) == Some(false);
    let mut hidden = Vec::new();
    if !is("look", "AlongPath") {
        hidden.push("look_ahead");
    }
    if !is("look", "Target") {
        hidden.extend(["look_target", "look_offset"]);
    }
    if !is("look", "AimSpline") {
        hidden.push("aim_spline");
    }
    hidden.push(if is("timing", "Speed") { "seconds" } else { "speed" });
    if is("at_end", "Loop") {
        hidden.extend(["ease_in_seconds", "ease_out_seconds"]);
    }
    if off("take_view") {
        hidden.extend(["return_view", "lock_player", "show_mouse", "blend_in", "blend_out"]);
    }
    hidden
}

fn landscape_spline_field(path: &str) -> Option<&'static str> {
    Some(match path {
        ".material" => "The material of the path. Empty: the textures, the colour, the roughness and the metallic below.",
        ".albedo" => "The picture of the path: its top goes forward.",
        ".normal" => "The normal map of the path.",
        ".surface" => "Ambient occlusion in red, roughness in green, metallic in blue.",
        ".color" => "Multiplies the picture. Its alpha is how much of the ground the path hides.",
        ".width" => "How wide the path is where a point of the spline has width 1, in m.",
        ".falloff" => "How far from its borders the path begins to fade into the ground, in m.",
        ".raggedness" => "0 a clean border, as a paved road. 1 a ragged one, as a trodden path.",
        ".tiling" => "How much ground one repetition of the pictures covers, in m.",
        ".clear_plants" => "The plants that grow by themselves stay off the path. The ones painted by hand stay where they are.",
        ".order" => "Where two paths cross, the one with the higher order is on top.",
        _ => return None,
    })
}

fn camera_rail_field(path: &str) -> Option<&'static str> {
    Some(match path {
        ".spline" => "The name of the entity with the spline to follow. Empty: the one this camera is under in the Outliner.",
        ".distance" => "Where the camera is on the rail, in m from its start. Anything that writes it during play (a script, a sequencer) drives the camera.",
        ".look" => "Where the camera looks: ahead on the rail, at an entity, or at a second spline that it follows at the same pace.",
        ".look_ahead" => "How far ahead on the rail the camera looks, in m: more is calmer in the bends.",
        ".look_target" => "The name of the entity to look at.",
        ".look_offset" => "The point to look at, from the origin of that entity, in m.",
        ".aim_spline" => "The name of the entity with the spline to look at.",
        ".turns" => "From some point of the rail on, the camera looks somewhere else: at what it passes by, or down at the whole level while it climbs.",
        ".turns.from" => "Where the turn begins, in m from the start of the rail.",
        ".turns.over" => "How many metres of rail the turn takes.",
        ".turns.target" => "The name of the entity to look at from there. Empty: back to where the rail looks.",
        ".roll_degrees" => "Leans the picture, in degrees, positive to the right. Adds to the roll of the points of the spline.",
        ".timing" => "Duration: the whole rail in a number of seconds. Speed: so many metres per second.",
        ".seconds" => "How long the camera takes from one end to the other, in seconds.",
        ".speed" => "How fast the camera travels, in m/s.",
        ".paces" => "From some point of the rail on, the camera goes faster or slower. With a duration, the whole rail still takes that long.",
        ".paces.from" => "Where the change begins, in m from the start of the rail.",
        ".paces.over" => "How many metres of rail the change takes.",
        ".paces.speed" => "How fast the camera goes from there: 2 is twice the pace of the rail, 0.5 half of it, 1 back to it.",
        ".ease_in_seconds" => "How long the camera takes to get up to speed at the start, in seconds.",
        ".ease_out_seconds" => "How long the camera takes to stop at the end, in seconds.",
        ".at_end" => "At the end of the rail: stop, start again (without a seam on a closed spline), or go back the way it came.",
        ".play_on_start" => "Runs by itself when the match starts (with a main menu, after it). Off: a script starts it, also behind the menu.",
        ".take_view" => "The game is seen through this camera while the rail runs.",
        ".return_view" => "At the end the view goes back to the player's camera.",
        ".lock_player" => "The player stands still while the game is seen through this camera.",
        ".show_mouse" => "The mouse is free and visible while the game is seen through this camera, for the buttons of a UI.",
        ".blend_in" => "How the view gets from the player's camera to this one. At the start of a level there is nothing to come from: it is a cut.",
        ".blend_out" => "How the view gets from this camera back to the player's.",
        ".blend_in.transition" | ".blend_out.transition" => "Glide: the picture travels from one camera to the other. Fade To Black: it goes dark, changes camera and comes back.",
        ".blend_in.seconds" | ".blend_out.seconds" => "How long the transition takes, in seconds (0: a cut).",
        ".transition_curve" => "How the camera moves during that time: gently, late, past the end and back.",
        ".blend_in.curve" | ".blend_out.curve" => "How the transition moves: gently, late, past the end and back.",
        _ => return None,
    })
}

fn cameraman_field(path: &str) -> Option<&'static str> {
    Some(match path {
        ".mode" => {
            "The view. Third Person orbits the target, Top Down looks from above like a strategy game, Point and Click walks the target where you click. Changing it during play blends to the new view."
        }
        ".target" => "The name of the entity to follow. Empty: the player.",
        ".transition_seconds" => "How long the camera takes to move to a new view or target, in seconds (0: a cut).",
        ".third_person" => "The spring arm behind the target.",
        ".third_person.arm_length" => "Distance from the target, in m. The mouse wheel changes it while playing.",
        ".third_person.min_arm_length" => "The closest the mouse wheel brings the camera, in m.",
        ".third_person.max_arm_length" => "The farthest the mouse wheel takes the camera, in m.",
        ".third_person.zoom_step" => "How much one step of the wheel zooms, as a fraction of the distance.",
        ".third_person.target_offset" => {
            "Where the arm starts, from the target's origin (X forward, Y right, Z up), in m: the height of the shoulders."
        }
        ".third_person.socket_offset" => {
            "Moves the camera at the end of the arm, along the picture (X forward, Y right, Z up), in m. Y 0.5 looks over the right shoulder."
        }
        ".third_person.yaw_degrees" => {
            "Where the camera looks around the target, in degrees: 0 towards +X, positive to the right. The mouse turns it while playing."
        }
        ".third_person.pitch_degrees" => "How much the camera looks down (negative) or up, in degrees. The mouse changes it while playing.",
        ".third_person.min_pitch_degrees" => "The lowest the camera can aim, in degrees.",
        ".third_person.max_pitch_degrees" => "The highest the camera can aim, in degrees.",
        ".third_person.sensitivity" => "How fast the mouse turns the camera, in radians per pixel.",
        ".third_person.collide" => "Keeps the camera out of walls: the arm gets shorter when something is in the way.",
        ".third_person.probe_radius" => "How much room the camera keeps from walls, in m.",
        ".third_person.collision_recovery_speed" => "How fast the arm goes back out once the way is clear (0: at once).",
        ".third_person.position_lag_speed" => "How fast the camera catches up with the target: lower trails more (0: no lag).",
        ".third_person.max_lag_distance" => "The farthest the camera can trail behind the target, in m (0: no limit).",
        ".third_person.rotation_lag_speed" => "How fast the camera turns to where it is aimed: lower is smoother (0: no lag).",
        ".third_person.fov_degrees" | ".top_down.fov_degrees" => "Vertical field of view, in degrees.",
        ".top_down" => "The view from above, also used by Point and Click.",
        ".top_down.follow_target" => {
            "Keeps the target in the middle of the view. Off: a free camera that pans with WASD, the arrows and the edges of the screen."
        }
        ".top_down.focus" => "The point the free camera looks at, in m. Panning moves it while playing.",
        ".top_down.zoom" => "0 close, 1 far. The mouse wheel changes it while playing.",
        ".top_down.min_distance" => "Distance from the ground when zoomed in, in m.",
        ".top_down.max_distance" => "Distance from the ground when zoomed out, in m.",
        ".top_down.near_pitch_degrees" => "How steeply the camera looks down when zoomed in, in degrees (-90: straight down).",
        ".top_down.far_pitch_degrees" => "How steeply the camera looks down when zoomed out, in degrees (-90: straight down).",
        ".top_down.yaw_degrees" => "Where the camera faces, in degrees: 0 towards +X. Q, E and the middle mouse turn it while playing.",
        ".top_down.pan_speed" => "Pan speed in m/s at 20 m of distance; it grows with the distance.",
        ".top_down.edge_scroll" => "Pans when the mouse touches the edges of the window.",
        ".top_down.edge_size" => "How wide those edges are, as a fraction of the window.",
        ".top_down.rotate_speed_degrees" => "How fast Q and E turn the camera, in degrees per second.",
        ".top_down.drag_sensitivity" => "How fast dragging with the middle mouse turns the camera, in degrees per pixel.",
        ".top_down.zoom_step" => "How much one step of the wheel zooms, as a fraction of the range.",
        ".top_down.smoothing" => "How quickly the camera glides to where it is sent (0: at once).",
        ".top_down.use_bounds" => "Keeps the camera over the area between the bounds.",
        ".top_down.bounds_min" => "The lowest X and Y the camera can look at, in m.",
        ".top_down.bounds_max" => "The highest X and Y the camera can look at, in m.",
        ".point_and_click" => "A click on the ground walks the target there. The view is the one of Top Down.",
        ".point_and_click.move_speed" => "Walking speed towards a click, in m/s.",
        ".point_and_click.use_navmesh" => {
            "Walks around obstacles along the navigation mesh. Off, or where there is none: straight to the click, stopping at obstacles."
        }
        ".point_and_click.arrive_distance" => "Close enough to the click to stop, in m.",
        ".point_and_click.stuck_seconds" => "Gives up after being blocked this long, in seconds.",
        ".point_and_click.marker" => "Shows a ring where you clicked.",
        ".point_and_click.marker_color" => "The colour of the ring.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cameraman_shows_only_the_groups_of_its_mode() {
        assert_eq!(hidden_groups(CAMERAMAN, &json!({ "mode": "ThirdPerson" })), ["top_down", "point_and_click"]);
        // Point and Click uses the view of Top Down.
        assert_eq!(hidden_groups(CAMERAMAN, &json!({ "mode": "PointAndClick" })), ["third_person"]);
        assert!(hidden_groups("bevy_transform::components::transform::Transform", &json!({})).is_empty());
    }

    #[test]
    fn a_rail_shows_only_what_counts() {
        let hidden = hidden_groups(CAMERA_RAIL, &json!({ "look": "Target", "timing": "Speed", "at_end": "Loop", "take_view": true }));
        assert_eq!(hidden, ["look_ahead", "aim_spline", "seconds", "ease_in_seconds", "ease_out_seconds"]);
        let hidden = hidden_groups(CAMERA_RAIL, &json!({ "look": "AlongPath", "timing": "Duration", "at_end": "Stop", "take_view": false }));
        assert_eq!(hidden, ["look_target", "look_offset", "aim_spline", "speed", "return_view", "lock_player", "show_mouse", "blend_in", "blend_out"]);
        for path in [".distance", ".blend_in.curve", ".at_end", ".turns", ".turns[12].over"] {
            assert!(field_tooltip(CAMERA_RAIL, path).is_some(), "{path}");
        }
    }

    #[test]
    fn cameraman_fields_have_tooltips() {
        for path in [".mode", ".third_person.arm_length", ".top_down.follow_target", ".point_and_click.use_navmesh"] {
            assert!(field_tooltip(CAMERAMAN, path).is_some(), "{path}");
        }
        assert_eq!(icon(CAMERAMAN), Some("cameraman"));
    }
}
