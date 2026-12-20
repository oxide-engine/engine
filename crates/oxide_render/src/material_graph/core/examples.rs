//! The template's example materials (`Content/materials/`), built from
//! code: the files are regenerated with `oxide material examples <folder>` and a
//! test checks that those in the repository are up to date and compile.

use super::graph::{BlendMode, Comment, MaterialGraph, NodeId, WeatherResponse};
use super::instance::MaterialInstance;
use super::nodes;
use super::types::{RampStop, Value};

/// Where the examples are in the Content.
pub const FOLDER: &str = "materials";

/// An example file: path in the Content and RON text.
pub struct ExampleFile {
    pub path: String,
    pub text: String,
}

struct Builder {
    graph: MaterialGraph,
}

impl Builder {
    fn material() -> Self {
        let mut graph = MaterialGraph::new_material();
        let out = graph.output_node().expect("just created").id;
        graph.node_mut(out).expect("present").pos = [0.0, 0.0];
        Self { graph }
    }

    fn function() -> Self {
        let mut graph = MaterialGraph::new_function();
        graph.nodes.clear();
        graph.links.clear();
        Self { graph }
    }

    fn out(&self) -> NodeId {
        self.graph.output_node().expect("there is a Material Output").id
    }

    fn node(&mut self, kind: &str, x: f32, y: f32) -> NodeId {
        self.graph.add_node(kind, [x, y])
    }

    fn prop(&mut self, node: NodeId, name: &str, value: Value) -> &mut Self {
        self.graph.set_prop(node, name, value);
        self
    }

    fn input(&mut self, node: NodeId, pin: &str, value: Value) -> &mut Self {
        self.graph.set_input(node, pin, value);
        self
    }

    fn link(&mut self, from: NodeId, from_pin: &str, to: NodeId, to_pin: &str) -> &mut Self {
        self.graph.link(from, from_pin, to, to_pin);
        self
    }

    fn scalar(&mut self, name: &str, group: &str, default: f32, max: f32, x: f32, y: f32) -> NodeId {
        let node = self.node("scalar_parameter", x, y);
        self.prop(node, "name", text(name)).prop(node, "group", text(group)).prop(node, "default", Value::Float(default)).prop(node, "max", Value::Float(max));
        node
    }

    fn color(&mut self, name: &str, group: &str, rgb: [f32; 3], x: f32, y: f32) -> NodeId {
        let node = self.node("color_parameter", x, y);
        self.prop(node, "name", text(name)).prop(node, "group", text(group)).prop(node, "default", Value::Color([rgb[0], rgb[1], rgb[2], 1.0]));
        node
    }

    fn texture(&mut self, name: &str, group: &str, path: &str, x: f32, y: f32) -> NodeId {
        let node = self.node("texture_parameter", x, y);
        self.prop(node, "name", text(name)).prop(node, "group", text(group)).prop(node, "default", Value::Texture(path.to_owned()));
        node
    }

    fn comment(&mut self, title: &str, pos: [f32; 2], size: [f32; 2], color: [f32; 3]) {
        let id = self.graph.alloc_id();
        self.graph.comments.push(Comment { id, title: title.to_owned(), pos, size, color });
    }

    fn finish(mut self, description: &str) -> MaterialGraph {
        self.graph.description = description.to_owned();
        self.graph
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

/// Stone: albedo and normal map projected along the three axes of the world
/// (triplanar), without needing UVs.
pub fn stone() -> MaterialGraph {
    let mut b = Builder::material();
    let out = b.out();
    let tiling = b.scalar("Tiling", "Surface", 0.6, 4.0, -1020.0, 60.0);
    let albedo = b.texture("Albedo", "Textures", "materials/textures/rock_albedo.png", -1020.0, -140.0);
    let normal = b.texture("Normal", "Textures", "materials/textures/rock_normal.png", -1020.0, 300.0);
    let tint = b.color("Tint", "Surface", [0.95, 0.92, 0.88], -700.0, -340.0);
    let roughness = b.scalar("Roughness", "Surface", 0.85, 1.0, -360.0, 80.0);
    let strength = b.scalar("Normal Strength", "Surface", 1.0, 3.0, -1020.0, 460.0);

    let color = b.node("triplanar", -700.0, -140.0);
    b.link(albedo, "texture", color, "texture").link(tiling, "out", color, "scale");
    let tinted = b.node("multiply", -360.0, -200.0);
    b.link(color, "rgb", tinted, "a").link(tint, "rgb", tinted, "b").link(tinted, "out", out, "base_color");

    let bump = b.node("triplanar_normal", -700.0, 300.0);
    b.link(normal, "texture", bump, "texture").link(tiling, "out", bump, "scale").link(strength, "out", bump, "strength");
    b.link(bump, "normal", out, "normal").link(roughness, "out", out, "roughness");

    b.comment("Triplanar albedo", [-1060.0, -400.0], [920.0, 400.0], [0.45, 0.33, 0.2]);
    b.comment("Triplanar normal", [-1060.0, 240.0], [620.0, 330.0], [0.25, 0.35, 0.55]);
    b.finish("Rock with triplanar albedo and normal map: no UVs needed.")
}

/// Lava: fractal noise that flows over time, emissive where it is hot.
pub fn lava() -> MaterialGraph {
    let mut b = Builder::material();
    let out = b.out();
    // Molten rock does not get wet, and snow does not lie on it.
    b.graph.settings.weather = WeatherResponse::Ignored;
    let speed = b.scalar("Flow Speed", "Flow", 0.12, 1.0, -1560.0, 120.0);
    let scale = b.scalar("Scale", "Flow", 1.3, 6.0, -1020.0, 200.0);
    let position = b.node("world_position", -1300.0, -80.0);
    let time = b.node("time", -1300.0, 120.0);
    b.link(speed, "out", time, "scale");
    let drift = b.node("combine", -1300.0, 260.0);
    b.link(time, "out", drift, "x").link(time, "out", drift, "y");
    let moving = b.node("add", -1020.0, -20.0);
    b.link(position, "out", moving, "a").link(drift, "xyz", moving, "b");
    let noise = b.node("noise_fbm", -760.0, 0.0);
    b.prop(noise, "octaves", Value::Int(5)).link(moving, "out", noise, "position").link(scale, "out", noise, "scale");

    // Where the noise exceeds the threshold the crust opens: a ramp from black
    // at 0.42 to white at 0.72, eased (Smooth Step).
    let heat = b.node("smooth_ramp", -480.0, 0.0);
    b.prop(heat, "stops", Value::Ramp(vec![RampStop::new(0.42, [0.0, 0.0, 0.0, 1.0]), RampStop::new(0.72, [1.0, 1.0, 1.0, 1.0])]))
        .link(noise, "out", heat, "value");

    let hot = b.color("Glow Hot", "Glow", [1.0, 0.55, 0.12], -480.0, -400.0);
    let dark = b.color("Glow Dark", "Glow", [0.7, 0.06, 0.0], -480.0, -240.0);
    let glow = b.node("lerp", -200.0, -320.0);
    b.link(dark, "rgb", glow, "a").link(hot, "rgb", glow, "b").link(heat, "gray", glow, "alpha");
    let intensity = b.scalar("Intensity", "Glow", 6.0, 20.0, -480.0, 480.0);
    let pulse = b.node("sine_time", -480.0, 340.0);
    b.input(pulse, "speed", Value::Float(0.2));
    let breathing = b.node("lerp", -200.0, 380.0);
    b.input(breathing, "a", Value::Float(0.75)).input(breathing, "b", Value::Float(1.0)).link(pulse, "out", breathing, "alpha");
    let power = b.node("multiply", -200.0, 180.0);
    b.link(heat, "gray", power, "a").link(intensity, "out", power, "b");
    let pulsed = b.node("multiply", 20.0, 240.0);
    b.link(power, "out", pulsed, "a").link(breathing, "out", pulsed, "b");
    let emissive = b.node("multiply", 240.0, -200.0);
    b.link(glow, "out", emissive, "a").link(pulsed, "out", emissive, "b");

    let rock = b.node("lerp", 240.0, -420.0);
    b.input(rock, "a", Value::Vec3([0.025, 0.02, 0.02])).input(rock, "b", Value::Vec3([0.18, 0.03, 0.01])).link(heat, "gray", rock, "alpha");
    let roughness = b.node("lerp", 240.0, 20.0);
    b.input(roughness, "a", Value::Float(0.95)).input(roughness, "b", Value::Float(0.35)).link(heat, "gray", roughness, "alpha");
    let bump = b.node("normal_from_height", 240.0, 420.0);
    b.link(noise, "out", bump, "height").input(bump, "strength", Value::Float(0.12));

    let out_x = 560.0;
    b.graph.node_mut(out).expect("present").pos = [out_x, -40.0];
    b.link(rock, "out", out, "base_color").link(emissive, "out", out, "emissive").link(roughness, "out", out, "roughness").link(bump, "normal", out, "normal");

    b.comment("Flowing noise", [-1600.0, -140.0], [1040.0, 560.0], [0.25, 0.35, 0.55]);
    b.comment("Glow", [-520.0, -460.0], [980.0, 1080.0], [0.6, 0.25, 0.1]);
    b.finish("Animated lava: flowing fractal noise, emissive where it is hot.")
}

/// Water: translucent, with waves from two flowing noises, soft edges
/// where it touches the scene (Depth Fade) and more opaque at grazing angles (Fresnel).
pub fn water() -> MaterialGraph {
    let mut b = Builder::material();
    let out = b.out();
    b.graph.settings.blend = BlendMode::Translucent;
    let position = b.node("world_position", -1320.0, 80.0);
    let wave_speed = b.scalar("Wave Speed", "Waves", 0.35, 2.0, -1580.0, 300.0);
    let time = b.node("time", -1320.0, 300.0);
    b.link(wave_speed, "out", time, "scale");

    let drift_a = b.node("combine", -1060.0, 220.0);
    b.link(time, "out", drift_a, "x").link(time, "out", drift_a, "y");
    let moving_a = b.node("add", -800.0, 80.0);
    b.link(position, "out", moving_a, "a").link(drift_a, "xyz", moving_a, "b");
    let noise_a = b.node("noise_gradient", -540.0, 80.0);
    b.input(noise_a, "scale", Value::Float(1.1)).link(moving_a, "out", noise_a, "position");

    let reverse = b.node("negate", -1060.0, 460.0);
    b.link(time, "out", reverse, "value");
    let drift_b = b.node("combine", -800.0, 420.0);
    b.link(reverse, "out", drift_b, "x").link(time, "out", drift_b, "y");
    let moving_b = b.node("add", -540.0, 320.0);
    b.link(position, "out", moving_b, "a").link(drift_b, "xyz", moving_b, "b");
    let noise_b = b.node("noise_gradient", -280.0, 320.0);
    b.input(noise_b, "scale", Value::Float(2.9)).link(moving_b, "out", noise_b, "position");

    let small = b.node("multiply", -20.0, 320.0);
    b.link(noise_b, "out", small, "a").input(small, "b", Value::Float(0.5));
    let height = b.node("add", 220.0, 160.0);
    b.link(noise_a, "out", height, "a").link(small, "out", height, "b");
    let strength = b.scalar("Wave Strength", "Waves", 0.25, 1.0, 220.0, 360.0);
    let bump = b.node("normal_from_height", 480.0, 200.0);
    b.link(height, "out", bump, "height").link(strength, "out", bump, "strength");

    let fresnel = b.node("fresnel", 220.0, -360.0);
    b.input(fresnel, "exponent", Value::Float(4.0));
    let shallow = b.color("Shallow Color", "Color", [0.1, 0.5, 0.55], 220.0, -700.0);
    let deep = b.color("Deep Color", "Color", [0.02, 0.1, 0.2], 220.0, -540.0);
    let color = b.node("lerp", 480.0, -560.0);
    b.link(deep, "rgb", color, "a").link(shallow, "rgb", color, "b").link(fresnel, "out", color, "alpha");

    let opacity = b.scalar("Opacity", "Color", 0.55, 1.0, 220.0, -140.0);
    let see_through = b.node("lerp", 480.0, -260.0);
    b.link(opacity, "out", see_through, "a").input(see_through, "b", Value::Float(0.96)).link(fresnel, "out", see_through, "alpha");
    let edge = b.scalar("Edge Fade", "Color", 0.35, 3.0, 220.0, -20.0);
    let fade = b.node("depth_fade", 480.0, -40.0);
    b.link(edge, "out", fade, "distance");
    let alpha = b.node("multiply", 740.0, -180.0);
    b.link(see_through, "out", alpha, "a").link(fade, "out", alpha, "b");

    b.graph.node_mut(out).expect("present").pos = [1020.0, -200.0];
    b.link(color, "out", out, "base_color").link(alpha, "out", out, "opacity").link(bump, "normal", out, "normal");
    b.input(out, "roughness", Value::Float(0.06)).input(out, "specular", Value::Float(0.6));

    b.comment("Waves", [-1620.0, 20.0], [2360.0, 560.0], [0.2, 0.4, 0.6]);
    b.comment("Color and opacity", [180.0, -760.0], [800.0, 780.0], [0.15, 0.45, 0.45]);
    b.finish("Simple translucent water: scrolling noise waves, fresnel, soft edges.")
}

/// Foliage: cut out by a mask (procedural or from the alpha of a
/// texture, chosen with a static switch), two-sided, moved by the wind
/// with World Position Offset.
pub fn foliage() -> MaterialGraph {
    let mut b = Builder::material();
    let out = b.out();
    b.graph.settings.blend = BlendMode::Masked;
    b.graph.settings.two_sided = true;
    b.graph.settings.opacity_mask_threshold = 0.4;

    // The shape of the leaf from the UVs: an ellipse with a jagged edge.
    let uv = b.node("tex_coord", -1500.0, -120.0);
    let centered = b.node("subtract", -1240.0, -120.0);
    b.link(uv, "uv", centered, "a").input(centered, "b", Value::Vec2([0.5, 0.5]));
    let squashed = b.node("multiply", -980.0, -120.0);
    b.link(centered, "out", squashed, "a").input(squashed, "b", Value::Vec2([2.9, 1.9]));
    let radius = b.node("length", -720.0, -120.0);
    b.link(squashed, "out", radius, "value");
    let inside = b.node("one_minus", -460.0, -120.0);
    b.link(radius, "out", inside, "value");
    let ragged = b.node("noise_gradient", -980.0, 80.0);
    b.input(ragged, "scale", Value::Float(14.0)).link(uv, "uv", ragged, "position");
    let ragged_centered = b.node("subtract", -720.0, 60.0);
    b.link(ragged, "out", ragged_centered, "a").input(ragged_centered, "b", Value::Float(0.5));
    let ragged_scaled = b.node("multiply", -460.0, 60.0);
    b.link(ragged_centered, "out", ragged_scaled, "a").input(ragged_scaled, "b", Value::Float(0.45));
    let procedural = b.node("add", -200.0, -60.0);
    b.link(inside, "out", procedural, "a").link(ragged_scaled, "out", procedural, "b");

    // Alternatively the alpha of a texture: the switch is static, the
    // switched-off branch does not enter the shader.
    let leaf = b.texture("Leaf Texture", "Leaf", "", -720.0, 280.0);
    let sample = b.node("texture_sample", -460.0, 280.0);
    b.link(leaf, "texture", sample, "texture");
    let switch = b.node("static_switch_parameter", 60.0, 120.0);
    b.prop(switch, "name", text("Use Texture")).prop(switch, "group", text("Leaf"));
    b.link(sample, "a", switch, "true").link(procedural, "out", switch, "false").link(switch, "out", out, "opacity_mask");

    // Color: a tint, varied from leaf to leaf with noise in the world.
    let tint = b.color("Leaf Color", "Leaf", [0.16, 0.42, 0.09], -460.0, -520.0);
    let variation = b.node("noise_value", -460.0, -340.0);
    b.input(variation, "scale", Value::Float(1.7));
    let shade = b.node("lerp", -200.0, -360.0);
    b.input(shade, "a", Value::Float(0.65)).input(shade, "b", Value::Float(1.2)).link(variation, "out", shade, "alpha");
    let color = b.node("multiply", 60.0, -440.0);
    b.link(tint, "rgb", color, "a").link(shade, "out", color, "b").link(color, "out", out, "base_color");

    // Wind: the base of the leaf (V = 1 in the UVs) stays still, the tip sways.
    let wind_uv = b.node("tex_coord", -1240.0, 560.0);
    let split = b.node("split", -980.0, 560.0);
    b.link(wind_uv, "uv", split, "value");
    let anchor = b.node("one_minus", -720.0, 600.0);
    b.link(split, "y", anchor, "value");
    let direction = b.node("vector3_parameter", -720.0, 760.0);
    b.prop(direction, "name", text("Wind Direction")).prop(direction, "group", text("Wind")).prop(direction, "default", Value::Vec3([-0.3, 1.0, 0.0]));
    let wind_strength = b.scalar("Wind Strength", "Wind", 0.09, 1.0, -720.0, 920.0);
    let wind_speed = b.scalar("Wind Speed", "Wind", 1.8, 8.0, -720.0, 1080.0);
    let wind = b.node("simple_wind", -360.0, 700.0);
    b.link(direction, "out", wind, "direction")
        .link(wind_strength, "out", wind, "strength")
        .link(wind_speed, "out", wind, "speed")
        .link(anchor, "out", wind, "mask")
        .link(wind, "offset", out, "world_position_offset");

    b.graph.node_mut(out).expect("present").pos = [380.0, -40.0];
    b.input(out, "roughness", Value::Float(0.6)).input(out, "specular", Value::Float(0.35));

    b.comment("Leaf shape (opacity mask)", [-1540.0, -180.0], [1820.0, 660.0], [0.25, 0.5, 0.2]);
    b.comment("Color", [-500.0, -580.0], [800.0, 380.0], [0.4, 0.5, 0.15]);
    b.comment("Wind (world position offset)", [-1280.0, 500.0], [1180.0, 740.0], [0.2, 0.4, 0.6]);
    b.finish("Masked two-sided foliage that sways in the wind.")
}

/// Material function: a glow on the edges (colored fresnel).
pub fn rim_glow_function() -> MaterialGraph {
    let mut b = Builder::function();
    let color = b.node(nodes::FUNCTION_INPUT, -700.0, -120.0);
    b.prop(color, "name", text("Color")).prop(color, "type", text("Vector 3")).prop(color, "default", Value::Vec3([0.3, 0.7, 1.0]));
    let power = b.node(nodes::FUNCTION_INPUT, -700.0, 60.0);
    b.prop(power, "name", text("Power")).prop(power, "default", Value::Float(3.0));
    let intensity = b.node(nodes::FUNCTION_INPUT, -700.0, 240.0);
    b.prop(intensity, "name", text("Intensity")).prop(intensity, "default", Value::Float(2.0));
    let fresnel = b.node("fresnel", -420.0, 60.0);
    b.link(power, "out", fresnel, "exponent").input(fresnel, "base", Value::Float(0.0));
    let rim = b.node("multiply", -160.0, 140.0);
    b.link(fresnel, "out", rim, "a").link(intensity, "out", rim, "b");
    let glow = b.node("multiply", 80.0, -40.0);
    b.link(color, "out", glow, "a").link(rim, "out", glow, "b");
    let result = b.node(nodes::FUNCTION_OUTPUT, 340.0, -40.0);
    b.prop(result, "name", text("Glow")).link(glow, "out", result, "value");
    let mask = b.node(nodes::FUNCTION_OUTPUT, 340.0, 160.0);
    b.prop(mask, "name", text("Rim")).link(fresnel, "out", mask, "value");
    b.finish("Colored fresnel glow on the silhouette. Outputs the glow color and the raw rim mask.")
}

/// Crystal: uses the function [`rim_glow_function`].
pub fn crystal() -> MaterialGraph {
    let mut b = Builder::material();
    let out = b.out();
    let rim_color = b.color("Rim Color", "Glow", [0.25, 0.65, 1.0], -700.0, -60.0);
    let rim_power = b.scalar("Rim Power", "Glow", 2.5, 8.0, -700.0, 120.0);
    let call = b.node(nodes::FUNCTION_CALL, -400.0, 0.0);
    b.prop(call, "function", text("materials/functions/rim_glow.oxmatfn"));
    b.link(rim_color, "rgb", call, "Color").link(rim_power, "out", call, "Power").input(call, "Intensity", Value::Float(3.0));
    let body = b.color("Body Color", "Surface", [0.03, 0.06, 0.14], -400.0, -240.0);
    b.link(body, "rgb", out, "base_color").link(call, "Glow", out, "emissive");
    b.input(out, "roughness", Value::Float(0.12)).input(out, "metallic", Value::Float(0.2));
    b.finish("Dark glossy crystal with a glowing rim, built on the Rim Glow material function.")
}

/// All the example files, with the path in the Content.
pub fn files() -> Vec<ExampleFile> {
    let mut mossy = MaterialInstance::new("materials/stone.oxmat");
    mossy.overrides.insert("Tint".to_owned(), Value::Color([0.5, 0.72, 0.38, 1.0]));
    mossy.overrides.insert("Roughness".to_owned(), Value::Float(0.95));
    mossy.overrides.insert("Tiling".to_owned(), Value::Float(1.2));
    let mut blue_lava = MaterialInstance::new("materials/lava.oxmat");
    blue_lava.overrides.insert("Glow Hot".to_owned(), Value::Color([0.3, 0.75, 1.0, 1.0]));
    blue_lava.overrides.insert("Glow Dark".to_owned(), Value::Color([0.02, 0.1, 0.7, 1.0]));
    blue_lava.overrides.insert("Flow Speed".to_owned(), Value::Float(0.3));
    let file = |name: &str, text: String| ExampleFile { path: format!("{FOLDER}/{name}"), text };
    vec![
        file("stone.oxmat", stone().to_ron()),
        file("lava.oxmat", lava().to_ron()),
        file("water.oxmat", water().to_ron()),
        file("foliage.oxmat", foliage().to_ron()),
        file("crystal.oxmat", crystal().to_ron()),
        file("functions/rim_glow.oxmatfn", rim_glow_function().to_ron()),
        file("stone_mossy.oxmatinst", mossy.to_ron()),
        file("lava_blue.oxmatinst", blue_lava.to_ron()),
    ]
}
