use super::codegen::{CompileOptions, Compiled, NoFunctions, Severity, compile, validate};
use super::graph::*;
use super::instance::{self, InstanceError, MaterialInstance};
use super::nodes::{self, PinDefault, PinKind};
use super::types::*;
use std::collections::BTreeMap;

/// The WGSL must pass naga's parser and validator (wgpu's one).
fn naga_check(source: &str) {
    let module = match naga::front::wgsl::parse_str(source) {
        Ok(module) => module,
        Err(error) => panic!("naga cannot parse the generated WGSL:\n{}\n{}", error.emit_to_string(source), numbered(source)),
    };
    let mut validator = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all());
    if let Err(error) = validator.validate(&module) {
        panic!("naga rejects the generated WGSL: {error:?}\n{}", numbered(source));
    }
}

fn numbered(source: &str) -> String {
    source.lines().enumerate().map(|(i, line)| format!("{:4} {line}\n", i + 1)).collect()
}

fn compile_ok(graph: &MaterialGraph) -> Compiled {
    match compile(graph, &NoFunctions, &CompileOptions::default()) {
        Ok(compiled) => compiled,
        Err(diagnostics) => panic!("the graph does not compile: {diagnostics:#?}"),
    }
}

fn errors(graph: &MaterialGraph) -> Vec<(Option<NodeId>, String)> {
    validate(graph, &NoFunctions)
        .diagnostics
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.node, d.message))
        .collect()
}

fn output_id(graph: &MaterialGraph) -> NodeId {
    graph.output_node().expect("there is a Material Output").id
}

// ----- types ------------------------------------------------------------------

#[test]
fn implicit_conversions() {
    use PinType::*;
    assert_eq!(conversion(Float, Vec3), Some(Conversion::Splat));
    assert_eq!(conversion(Float, Color), Some(Conversion::Splat));
    assert_eq!(conversion(Vec4, Vec2), Some(Conversion::Truncate));
    assert_eq!(conversion(Color, Vec3), Some(Conversion::Truncate));
    assert_eq!(conversion(Vec3, Float), Some(Conversion::Truncate));
    assert_eq!(conversion(Vec3, Color), Some(Conversion::ExtendOne));
    assert_eq!(conversion(Vec4, Color), Some(Conversion::Identity));
    assert_eq!(conversion(Bool, Float), Some(Conversion::BoolToNumber));
    assert_eq!(conversion(Float, Bool), Some(Conversion::NumberToBool));
    // A vec2 does not widen by itself, textures and samplers do not become numbers.
    assert_eq!(conversion(Vec2, Vec3), None);
    assert_eq!(conversion(Vec2, Vec4), None);
    assert_eq!(conversion(Texture2d, Vec4), None);
    assert_eq!(conversion(Float, Texture2d), None);
    assert_eq!(conversion(Sampler, Texture2d), None);
    assert_eq!(conversion(Texture2d, Texture2d), Some(Conversion::Identity));
}

#[test]
fn conversion_expressions() {
    use PinType::*;
    assert_eq!(convert_expr("a", Float, Vec3).unwrap(), "vec3<f32>(a)");
    assert_eq!(convert_expr("a", Vec4, Vec2).unwrap(), "(a).xy");
    assert_eq!(convert_expr("a", Vec3, Float).unwrap(), "(a).x");
    assert_eq!(convert_expr("a", Vec3, Color).unwrap(), "vec4<f32>(a, 1.0)");
    assert_eq!(convert_expr("a", Bool, Vec2).unwrap(), "vec2<f32>(select(0.0, 1.0, a))");
    assert_eq!(convert_expr("a", Vec3, Bool).unwrap(), "(((a).x) > 0.5)");
    assert_eq!(convert_expr("a", Vec2, Vec3), None);
}

#[test]
fn every_implicit_conversion_is_valid_wgsl() {
    let numeric = [PinType::Float, PinType::Vec2, PinType::Vec3, PinType::Vec4, PinType::Color, PinType::Bool];
    let mut source = String::from("fn check() {\n");
    let mut count = 0;
    for from in numeric {
        for to in numeric {
            let literal = Value::default_for(from).wgsl().unwrap();
            source.push_str(&format!("    let a{count}: {} = {literal};\n", from.wgsl()));
            if let Some(expr) = convert_expr(&format!("a{count}"), from, to) {
                source.push_str(&format!("    let b{count}: {} = {expr};\n", to.wgsl()));
            }
            count += 1;
        }
    }
    source.push_str("}\n");
    naga_check(&source);
}

#[test]
fn value_coercion_follows_the_link_rules() {
    assert_eq!(Value::Float(2.0).coerce(PinType::Vec3), Some(Value::Vec3([2.0; 3])));
    assert_eq!(Value::Vec3([1.0, 2.0, 3.0]).coerce(PinType::Color), Some(Value::Color([1.0, 2.0, 3.0, 1.0])));
    assert_eq!(Value::Color([1.0, 2.0, 3.0, 4.0]).coerce(PinType::Vec2), Some(Value::Vec2([1.0, 2.0])));
    assert_eq!(Value::Vec2([1.0, 2.0]).coerce(PinType::Vec3), None);
    assert_eq!(Value::Texture("a.png".into()).coerce(PinType::Float), None);
    assert_eq!(Value::Bool(true).coerce(PinType::Float), Some(Value::Float(1.0)));
    assert_eq!(Value::Int(3).coerce(PinType::Float), Some(Value::Float(3.0)));
}

#[test]
fn float_literals_always_parse() {
    assert_eq!(float_literal(1.0), "1.0");
    assert_eq!(float_literal(-0.5), "-0.5");
    assert_eq!(float_literal(f32::NAN), "0.0");
    assert_eq!(float_literal(f32::INFINITY), "0.0");
    naga_check(&format!("fn f() -> f32 {{ return {} + {} + {}; }}", float_literal(1e-9), float_literal(3.0e20), float_literal(16777216.0)));
}

// ----- format ----------------------------------------------------------------

#[test]
fn ron_round_trip() {
    let mut graph = MaterialGraph::new_material();
    let color = graph.add_node("color_parameter", [-300.0, 20.0]);
    graph.set_prop(color, "name", Value::Text("Tint".into()));
    graph.set_prop(color, "default", Value::Color([0.2, 0.4, 0.6, 1.0]));
    let out = output_id(&graph);
    graph.link(color, "rgb", out, "base_color");
    graph.set_input(out, "roughness", Value::Float(0.8));
    graph.comments.push(Comment { id: NodeId(99), title: "Base".into(), pos: [-340.0, -20.0], size: [300.0, 200.0], color: [0.2, 0.3, 0.4] });
    graph.settings.blend = BlendMode::Masked;
    graph.settings.two_sided = true;

    let text = graph.to_ron();
    let back = MaterialGraph::from_ron(&text).expect("reads back");
    assert_eq!(back, graph);
    assert_eq!(back.version, FORMAT_VERSION);
    assert!(text.contains("version: 1"), "the version is in the file:\n{text}");
}

#[test]
fn newer_format_is_refused() {
    let mut graph = MaterialGraph::new_material();
    graph.version = FORMAT_VERSION + 1;
    let error = MaterialGraph::from_ron(&graph.to_ron()).expect_err("too new");
    assert!(matches!(error, FormatError::TooNew { found, supported } if found == FORMAT_VERSION + 1 && supported == FORMAT_VERSION));
    assert!(matches!(MaterialGraph::from_ron("this is not RON"), Err(FormatError::Parse(_))));
}

#[test]
fn minimal_file_gets_defaults() {
    // A hand-written file: only version and nodes.
    let graph = MaterialGraph::from_ron(r#"(version: 1, nodes: [(id: 1, kind: "material_output")])"#).expect("valid");
    assert_eq!(graph.kind, GraphKind::Material);
    assert_eq!(graph.settings, MaterialSettings::default());
    assert!(errors(&graph).is_empty());
}

#[test]
fn semantic_hash_ignores_layout() {
    let mut a = MaterialGraph::new_material();
    let constant = a.add_node("constant", [0.0, 0.0]);
    a.link(constant, "out", output_id(&a), "roughness");
    let mut b = a.clone();
    b.node_mut(constant).unwrap().pos = [500.0, -200.0];
    b.node_mut(constant).unwrap().note = "note".into();
    b.comments.push(Comment { id: NodeId(50), title: "x".into(), pos: [0.0; 2], size: [10.0; 2], color: [0.0; 3] });
    assert_eq!(a.semantic_hash(), b.semantic_hash());
    b.set_prop(constant, "value", Value::Float(0.7));
    assert_ne!(a.semantic_hash(), b.semantic_hash());
}

// ----- validation ------------------------------------------------------------

#[test]
fn empty_material_is_valid_and_compiles() {
    let graph = MaterialGraph::new_material();
    assert!(errors(&graph).is_empty());
    let compiled = compile_ok(&graph);
    assert!(!compiled.uses_wpo);
    assert!(compiled.params.is_empty());
    naga_check(&compiled.validation_wgsl());
}

#[test]
fn cycles_are_reported_on_every_node_of_the_loop() {
    let mut graph = MaterialGraph::new_material();
    let a = graph.add_node("add", [0.0, 0.0]);
    let b = graph.add_node("multiply", [0.0, 0.0]);
    let free = graph.add_node("constant", [0.0, 0.0]);
    graph.link(a, "out", b, "a");
    graph.link(b, "out", a, "a");
    graph.link(free, "out", a, "b");
    graph.link(a, "out", output_id(&graph), "roughness");
    let errors = errors(&graph);
    for node in [a, b] {
        assert!(errors.iter().any(|(n, m)| *n == Some(node) && m.contains("cycle")), "no cycle reported on {node}: {errors:?}");
    }
    assert!(!errors.iter().any(|(n, _)| *n == Some(free)), "the node outside the cycle has no errors: {errors:?}");
    assert!(compile(&graph, &NoFunctions, &CompileOptions::default()).is_err());
}

#[test]
fn incompatible_types_are_reported_on_the_consumer() {
    let mut graph = MaterialGraph::new_material();
    let texture = graph.add_node("texture_object", [0.0, 0.0]);
    let add = graph.add_node("add", [0.0, 0.0]);
    graph.link(texture, "texture", add, "a");
    let errors_a = errors(&graph);
    assert!(errors_a.iter().any(|(n, m)| *n == Some(add) && m.contains("Texture 2D")), "{errors_a:?}");

    // vec2 → vec3: error with the suggestion to use Append.
    let mut graph = MaterialGraph::new_material();
    let uv = graph.add_node("tex_coord", [0.0, 0.0]);
    let out = output_id(&graph);
    graph.link(uv, "uv", out, "base_color");
    let errors_b = errors(&graph);
    assert!(errors_b.iter().any(|(n, m)| *n == Some(out) && m.contains("Vector 2") && m.contains("Append")), "{errors_b:?}");
    let diagnostics = compile(&graph, &NoFunctions, &CompileOptions::default()).expect_err("does not compile");
    assert_eq!(diagnostics[0].node, Some(out));
    assert_eq!(diagnostics[0].pin.as_deref(), Some("base_color"));
}

#[test]
fn scalar_and_swizzle_conversions_compile() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    // Scalar → vec3 (base color), color → vec3 (emissive), vec3 → scalar (roughness).
    let scalar = graph.add_node("constant", [0.0, 0.0]);
    graph.set_prop(scalar, "value", Value::Float(0.3));
    graph.link(scalar, "out", out, "base_color");
    let color = graph.add_node("color", [0.0, 0.0]);
    graph.link(color, "rgba", out, "emissive");
    let vector = graph.add_node("constant3", [0.0, 0.0]);
    graph.link(vector, "out", out, "roughness");
    // A dynamic node with a scalar and a vec3 works in vec3.
    let add = graph.add_node("add", [0.0, 0.0]);
    graph.link(scalar, "out", add, "a");
    graph.link(vector, "out", add, "b");
    graph.link(add, "out", out, "world_position_offset");
    assert!(errors(&graph).is_empty(), "{:?}", errors(&graph));
    let compiled = compile_ok(&graph);
    assert_eq!(compiled.pin_types.get(&(add, "out".to_owned())), Some(&PinType::Vec3));
    assert!(compiled.uses_wpo);
    naga_check(&compiled.validation_wgsl());
}

#[test]
fn required_pins_must_be_connected() {
    let mut graph = MaterialGraph::new_material();
    let node = graph.add_node("normal_from_height", [0.0, 0.0]);
    let errors = errors(&graph);
    assert!(errors.iter().any(|(n, m)| *n == Some(node) && m.contains("must be connected")), "{errors:?}");
    // Not connected to the output: the material compiles anyway (dead code).
    compile_ok(&graph);
}

#[test]
fn conflicting_parameters_and_unknown_nodes() {
    let mut graph = MaterialGraph::new_material();
    let a = graph.add_node("scalar_parameter", [0.0, 0.0]);
    let b = graph.add_node("color_parameter", [0.0, 0.0]);
    graph.set_prop(a, "name", Value::Text("Glow".into()));
    graph.set_prop(b, "name", Value::Text("Glow".into()));
    let ghost = graph.add_node("does_not_exist", [0.0, 0.0]);
    let errors = errors(&graph);
    assert!(errors.iter().any(|(n, m)| *n == Some(b) && m.contains("already a Float")), "{errors:?}");
    assert!(errors.iter().any(|(n, m)| *n == Some(ghost) && m.contains("Unknown node type")), "{errors:?}");
}

#[test]
fn orphan_links_and_missing_output() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    graph.links.push(Link { from: PinRef::new(NodeId(777), "out"), to: PinRef::new(out, "metallic") });
    let constant = graph.add_node("constant", [0.0, 0.0]);
    graph.links.push(Link { from: PinRef::new(constant, "gone"), to: PinRef::new(out, "roughness") });
    graph.links.push(Link { from: PinRef::new(constant, "out"), to: PinRef::new(out, "not_a_pin") });
    let found = errors(&graph);
    assert!(found.iter().any(|(n, m)| *n == Some(out) && m.contains("no longer exists")), "{found:?}");
    assert!(found.iter().any(|(_, m)| m.contains("output 'gone'")), "{found:?}");
    assert!(found.iter().any(|(_, m)| m.contains("no input 'not_a_pin'")), "{found:?}");

    let mut empty = MaterialGraph::new_material();
    empty.nodes.clear();
    assert!(errors(&empty).iter().any(|(n, m)| n.is_none() && m.contains("no Material Output")));
}

#[test]
fn per_pixel_nodes_cannot_feed_world_position_offset() {
    let mut graph = MaterialGraph::new_material();
    let screen = graph.add_node("screen_position", [0.0, 0.0]);
    let append = graph.add_node("append", [0.0, 0.0]);
    graph.link(screen, "uv", append, "a");
    let out = output_id(&graph);
    graph.link(append, "out", out, "world_position_offset");
    let found = errors(&graph);
    assert!(found.iter().any(|(n, m)| *n == Some(screen) && m.contains("World Position Offset")), "{found:?}");
    // The same node towards a fragment pin is fine.
    graph.links.clear();
    graph.link(screen, "uv", append, "a");
    graph.link(append, "out", out, "emissive");
    assert!(errors(&graph).is_empty());
}

#[test]
fn swizzle_append_and_mask_check_their_components() {
    let mut graph = MaterialGraph::new_material();
    let uv = graph.add_node("tex_coord", [0.0, 0.0]);
    let swizzle = graph.add_node("swizzle", [0.0, 0.0]);
    graph.link(uv, "uv", swizzle, "value");
    graph.set_prop(swizzle, "mask", Value::Text("xyz".into()));
    assert!(errors(&graph).iter().any(|(n, m)| *n == Some(swizzle) && m.contains("only 2 component")));
    graph.set_prop(swizzle, "mask", Value::Text("yxx".into()));
    assert!(errors(&graph).is_empty());
    let out = output_id(&graph);
    graph.link(swizzle, "out", out, "base_color");

    let append = graph.add_node("append", [0.0, 0.0]);
    let big = graph.add_node("constant4", [0.0, 0.0]);
    graph.link(big, "out", append, "a");
    graph.link(uv, "uv", append, "b");
    assert!(errors(&graph).iter().any(|(n, m)| *n == Some(append) && m.contains("maximum is 4")));
    graph.remove_node(append);

    let mask = graph.add_node("component_mask", [0.0, 0.0]);
    graph.link(big, "out", mask, "value");
    graph.set_prop(mask, "b", Value::Bool(true));
    graph.link(mask, "out", out, "emissive");
    let compiled = compile_ok(&graph);
    assert_eq!(compiled.pin_types.get(&(mask, "out".to_owned())), Some(&PinType::Vec3));
    assert_eq!(compiled.pin_types.get(&(swizzle, "out".to_owned())), Some(&PinType::Vec3));
    naga_check(&compiled.validation_wgsl());
}

// ----- code generation -------------------------------------------------------

/// A graph with the node `kind` and its required pins connected to constants.
fn graph_with(kind: &str) -> (MaterialGraph, NodeId) {
    let mut graph = MaterialGraph::new_material();
    let node = graph.add_node(kind, [-200.0, 0.0]);
    let def = nodes::find(kind).expect("in the library");
    for pin in &def.inputs {
        if pin.default != PinDefault::Required {
            continue;
        }
        let source = graph.add_node("constant", [-400.0, 0.0]);
        graph.set_prop(source, "value", Value::Float(0.5));
        graph.link(source, "out", node, &pin.name);
    }
    (graph, node)
}

#[test]
fn every_node_generates_valid_wgsl() {
    let mut checked = 0;
    for def in nodes::all() {
        if matches!(def.kind, nodes::MATERIAL_OUTPUT | nodes::FUNCTION_INPUT | nodes::FUNCTION_OUTPUT | nodes::FUNCTION_CALL) {
            continue;
        }
        let (graph, node) = graph_with(def.kind);
        let found = errors(&graph);
        assert!(found.is_empty(), "{}: {found:?}", def.kind);
        // Every output, as a node preview: covers all the output types.
        for output in &def.outputs {
            let options = CompileOptions { previews: vec![PinRef::new(node, &output.name)], ..Default::default() };
            let compiled = compile(&graph, &NoFunctions, &options).unwrap_or_else(|d| panic!("{}.{}: {d:#?}", def.kind, output.name));
            naga_check(&compiled.validation_wgsl());
            checked += 1;
        }
    }
    assert!(checked > 100, "outputs tried: {checked}");
}

/// Two materials in the same module, as terrain layers.
#[test]
fn materials_can_be_layers_of_one_shader() {
    let mut module = super::codegen::layer_types().to_owned();
    module.push_str("@group(3) @binding(0) var<uniform> all: array<OxParams, 8>;
");
    module.push_str("@group(3) @binding(1) var shared_texture: texture_2d<f32>;
@group(3) @binding(2) var oxmat_sampler_repeat: sampler;
");
    module.push_str("@group(3) @binding(3) var oxmat_sampler_clamp: sampler;
");
    let options = CompileOptions { live_values: true, ..Default::default() };
    let mut calls = String::new();
    let mut layers = 0;
    for def in nodes::all() {
        if matches!(def.kind, nodes::MATERIAL_OUTPUT | nodes::FUNCTION_INPUT | nodes::FUNCTION_OUTPUT | nodes::FUNCTION_CALL) || layers == 8 {
            continue;
        }
        let (mut graph, node) = graph_with(def.kind);
        let Some(output) = def.outputs.iter().find(|o| matches!(o.kind, PinKind::Fixed(PinType::Vec3 | PinType::Float | PinType::Color))) else { continue };
        let out = output_id(&graph);
        graph.link(node, &output.name, out, "base_color");
        let Ok(compiled) = compile(&graph, &NoFunctions, &options) else { continue };
        let textures = vec!["shared_texture".to_owned(); compiled.textures.len()];
        module.push_str(&compiled.layer_wgsl(&format!("l{layers}_"), &format!("all[{layers}]"), &textures));
        calls.push_str(&format!("    c += l{layers}_oxmat_surface(in).base_color;
"));
        layers += 1;
    }
    assert_eq!(layers, 8);
    module.push_str(&format!("@fragment fn main() -> @location(0) vec4<f32> {{
    var in: OxIn;
    var c = vec3<f32>(0.0);
{calls}    return vec4<f32>(c, 1.0);
}}
"));
    naga_check(&module);
}

#[test]
fn every_vertex_capable_node_works_in_world_position_offset() {
    for def in nodes::all() {
        if def.hidden || def.fragment_only || def.kind == nodes::FUNCTION_CALL {
            continue;
        }
        for output in &def.outputs {
            let (mut graph, node) = graph_with(def.kind);
            let out = output_id(&graph);
            // Textures and samplers are not values: they go through a Texture Sample.
            match output.kind {
                PinKind::Fixed(PinType::Texture2d) => {
                    let sample = graph.add_node("texture_sample", [0.0, 0.0]);
                    graph.link(node, &output.name, sample, "texture");
                    graph.link(sample, "rgb", out, "world_position_offset");
                }
                PinKind::Fixed(PinType::Sampler) => {
                    let sample = graph.add_node("texture_sample", [0.0, 0.0]);
                    graph.link(node, &output.name, sample, "sampler");
                    graph.link(sample, "rgb", out, "world_position_offset");
                }
                PinKind::Fixed(PinType::Vec2) => {
                    // vec2 → vec3 is not implicit.
                    let append = graph.add_node("append", [0.0, 0.0]);
                    graph.link(node, &output.name, append, "a");
                    graph.link(append, "out", out, "world_position_offset");
                }
                _ => graph.link(node, &output.name, out, "world_position_offset"),
            }
            let compiled = match compile(&graph, &NoFunctions, &CompileOptions::default()) {
                Ok(compiled) => compiled,
                // Outputs whose type is decided by the input can be vec2.
                Err(diagnostics) if diagnostics.iter().all(|d| d.message.contains("Vector 2")) => continue,
                Err(diagnostics) => panic!("{}.{}: {diagnostics:#?}", def.kind, output.name),
            };
            assert!(compiled.uses_wpo);
            assert!(!compiled.body.contains("dpdx"), "{}: derivatives in the vertex shader", def.kind);
            naga_check(&compiled.validation_wgsl());
        }
    }
}

#[test]
fn dead_code_is_not_emitted() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let used = graph.add_node("scalar_parameter", [0.0, 0.0]);
    graph.set_prop(used, "name", Value::Text("Used".into()));
    graph.link(used, "out", out, "metallic");
    // Not connected to the output: no code, no parameters, no textures, no helpers.
    let unused = graph.add_node("scalar_parameter", [0.0, 0.0]);
    graph.set_prop(unused, "name", Value::Text("Unused".into()));
    let noise = graph.add_node("noise_fbm", [0.0, 0.0]);
    let texture = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.set_prop(texture, "texture", Value::Texture("textures/unused.png".into()));
    let mix = graph.add_node("lerp", [0.0, 0.0]);
    graph.link(noise, "out", mix, "alpha");
    graph.link(texture, "rgb", mix, "a");
    graph.link(unused, "out", mix, "b");

    let compiled = compile_ok(&graph);
    assert_eq!(compiled.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Used"]);
    assert!(compiled.textures.is_empty());
    assert!(!compiled.body.contains("oxmat_noise_fbm"));
    assert!(!compiled.body.contains("textureSample"));
    naga_check(&compiled.validation_wgsl());
}

#[test]
fn static_switch_keeps_one_branch() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let switch = graph.add_node("static_switch_parameter", [0.0, 0.0]);
    graph.set_prop(switch, "name", Value::Text("UseNoise".into()));
    let noise = graph.add_node("noise_gradient", [0.0, 0.0]);
    let flat = graph.add_node("scalar_parameter", [0.0, 0.0]);
    graph.set_prop(flat, "name", Value::Text("Flat".into()));
    graph.link(noise, "out", switch, "true");
    graph.link(flat, "out", switch, "false");
    graph.link(switch, "out", out, "roughness");

    let off = compile_ok(&graph);
    assert!(!off.body.contains("oxmat_noise_gradient"));
    assert_eq!(off.params.len(), 1);
    assert_eq!(off.static_switches.get("UseNoise"), Some(&false));

    let options = CompileOptions { static_overrides: BTreeMap::from([("UseNoise".to_owned(), true)]), ..Default::default() };
    let on = compile(&graph, &NoFunctions, &options).expect("compiles");
    assert!(on.body.contains("oxmat_noise_gradient"));
    assert!(on.params.is_empty(), "the disabled branch leaves no parameters");
    assert_ne!(on.hash, off.hash, "different variants, different shaders");
    naga_check(&on.validation_wgsl());
    naga_check(&off.validation_wgsl());

    // The parameter appears among those of the graph as static.
    let parameter = graph.parameters().into_iter().find(|p| p.name == "UseNoise").expect("exposed");
    assert!(parameter.is_static);
}

#[test]
fn same_shader_for_different_parameter_defaults() {
    let build = |value: f32| {
        let mut graph = MaterialGraph::new_material();
        let parameter = graph.add_node("scalar_parameter", [0.0, 0.0]);
        graph.set_prop(parameter, "name", Value::Text("Roughness".into()));
        graph.set_prop(parameter, "default", Value::Float(value));
        graph.link(parameter, "out", output_id(&graph), "roughness");
        graph
    };
    let a = compile_ok(&build(0.2));
    let b = compile_ok(&build(0.9));
    // The default is in the uniform, not in the code: same pipeline.
    assert_eq!(a.hash, b.hash);
    assert_eq!(a.wesl, b.wesl);
    assert_eq!(a.params[0].default, Value::Float(0.2));
    assert_eq!(b.params[0].default, Value::Float(0.9));
}

#[test]
fn shared_parameters_use_one_slot() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let a = graph.add_node("scalar_parameter", [0.0, 0.0]);
    let b = graph.add_node("scalar_parameter", [0.0, 0.0]);
    for node in [a, b] {
        graph.set_prop(node, "name", Value::Text("Amount".into()));
    }
    graph.link(a, "out", out, "metallic");
    graph.link(b, "out", out, "roughness");
    let texture_a = graph.add_node("texture_sample", [0.0, 0.0]);
    let texture_b = graph.add_node("texture_sample", [0.0, 0.0]);
    for node in [texture_a, texture_b] {
        graph.set_prop(node, "texture", Value::Texture("textures/rock.png".into()));
    }
    graph.link(texture_a, "rgb", out, "base_color");
    graph.link(texture_b, "rgb", out, "emissive");
    let compiled = compile_ok(&graph);
    assert_eq!(compiled.params.len(), 1);
    assert_eq!(compiled.textures.len(), 1, "the same texture takes a single slot");
    assert_eq!(graph.parameters().len(), 1);
    naga_check(&compiled.validation_wgsl());
}

#[test]
fn too_many_textures_is_an_error_on_the_node() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let mut previous: Option<NodeId> = None;
    let mut last = NodeId(0);
    for index in 0..=super::codegen::MAX_TEXTURES {
        let sample = graph.add_node("texture_sample", [0.0, 0.0]);
        graph.set_prop(sample, "texture", Value::Texture(format!("textures/{index}.png")));
        let add = graph.add_node("add", [0.0, 0.0]);
        graph.link(sample, "rgb", add, "a");
        if let Some(previous) = previous {
            graph.link(previous, "out", add, "b");
        }
        previous = Some(add);
        last = sample;
    }
    graph.link(previous.unwrap(), "out", out, "base_color");
    let diagnostics = compile(&graph, &NoFunctions, &CompileOptions::default()).expect_err("too many textures");
    assert!(diagnostics.iter().any(|d| d.message.contains("Too many textures") && d.node.is_some()), "{diagnostics:?}");
    let _ = last;
}

#[test]
fn normal_and_masked_settings_reach_the_module() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let normal = graph.add_node("normal_map", [0.0, 0.0]);
    graph.set_prop(normal, "texture", Value::Texture("textures/n.png".into()));
    graph.link(normal, "normal", out, "normal");
    let mask = graph.add_node("noise_voronoi", [0.0, 0.0]);
    graph.link(mask, "cell", out, "opacity_mask");
    graph.settings.blend = BlendMode::Masked;
    let compiled = compile_ok(&graph);
    assert!(compiled.uses_normal);
    assert!(compiled.body.contains("oxmat_tbn(in)"));
    assert!(compiled.wesl.contains("surface.opacity_mask"), "Masked uses the mask as alpha");
    assert!(compiled.wesl.contains("@group(constants::MATERIAL_BIND_GROUP)"));
    assert!(!compiled.wesl.contains("@vertex"), "without WPO the vertex shader stays Bevy's");
    // The opacity-only function evaluates the mask, not the normal map.
    let opacity = compiled.body.split("fn oxmat_opacity").nth(1).unwrap().split("fn oxmat_wpo").next().unwrap();
    assert!(opacity.contains("oxmat_noise_voronoi"));
    assert!(!opacity.contains("oxmat_unpack_normal"));
    naga_check(&compiled.validation_wgsl());

    // Lit or Unlit is decided at runtime: same shader, different flag in the material.
    graph.settings.shading = ShadingModel::Unlit;
    let unlit = compile_ok(&graph);
    assert!(unlit.wesl.contains("STANDARD_MATERIAL_FLAGS_UNLIT_BIT"));
    assert_eq!(unlit.settings.shading, ShadingModel::Unlit);
}

#[test]
fn world_position_offset_adds_the_vertex_stage() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let wind = graph.add_node("simple_wind", [0.0, 0.0]);
    graph.link(wind, "offset", out, "world_position_offset");
    // The same tangent basis node in the two stages: two distinct helpers.
    let transform = graph.add_node("transform_vector", [0.0, 0.0]);
    graph.link(transform, "out", wind, "direction");
    let normal = graph.add_node("normal_map", [0.0, 0.0]);
    graph.link(normal, "normal", out, "normal");
    let compiled = compile_ok(&graph);
    assert!(compiled.uses_wpo);
    assert!(compiled.wesl.contains("@vertex"));
    assert!(compiled.body.contains("fn oxmat_tbn(") && compiled.body.contains("fn oxmat_tbn_vs("));
    let wpo = compiled.body.split("fn oxmat_wpo").nth(1).unwrap();
    assert!(wpo.contains("oxmat_tbn_vs(in)") && !wpo.contains("dpdx"));
    naga_check(&compiled.validation_wgsl());
}

#[test]
fn parallax_occlusion_marches_a_texture_or_a_procedural() {
    for method in ["Occlusion", "Relief"] {
        let mut graph = MaterialGraph::new_material();
        let out = output_id(&graph);
        let pom = graph.add_node("parallax_occlusion", [0.0, 0.0]);
        graph.set_prop(pom, "texture", Value::Texture("textures/bricks_height.png".into()));
        graph.set_prop(pom, "method", Value::Text(method.into()));
        graph.set_prop(pom, "channel", Value::Text("G".into()));
        let albedo = graph.add_node("texture_sample", [0.0, 0.0]);
        graph.set_prop(albedo, "texture", Value::Texture("textures/bricks.png".into()));
        graph.link(pom, "uv", albedo, "uv");
        graph.link(albedo, "rgb", out, "base_color");
        graph.link(pom, "height", out, "ambient_occlusion");
        graph.link(pom, "depth_offset", out, "roughness");
        assert!(errors(&graph).is_empty(), "{:?}", errors(&graph));
        let compiled = compile_ok(&graph);
        let surface = compiled.body.split("fn oxmat_surface").nth(1).unwrap();
        // The texture is read at a mip of its own in the loop (no derivatives there).
        assert!(surface.contains("for (var") && surface.contains("textureSampleLevel(oxmat_tex"), "{surface}");
        assert!(surface.contains(".g)"), "the chosen channel");
        assert_eq!(surface.contains("_dd *= 0.5"), method == "Relief", "{method}");
        assert!(compiled.body.contains("fn oxmat_texture_lod") && compiled.body.contains("fn oxmat_metres_per_uv"));
        naga_check(&compiled.validation_wgsl());
        // Live values: Height Scale and the steps are in the uniform.
        let live = compile(&graph, &NoFunctions, &CompileOptions { live_values: true, ..Default::default() }).expect("compiles");
        let mut deeper = graph.clone();
        deeper.set_input(pom, "height_scale", Value::Float(0.2));
        deeper.set_input(pom, "max_steps", Value::Float(64.0));
        let live_deeper = compile(&deeper, &NoFunctions, &CompileOptions { live_values: true, ..Default::default() }).expect("compiles");
        assert_eq!(live.hash, live_deeper.hash, "dragging the depth does not recompile");
    }

    // A procedural height: the pattern is computed at every step of the loop.
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let bricks = graph.add_node("brick_texture", [0.0, 0.0]);
    let pom = graph.add_node("parallax_occlusion", [0.0, 0.0]);
    graph.set_prop(pom, "method", Value::Text("Relief".into()));
    graph.link(bricks, "texture", pom, "texture");
    let sample = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.link(bricks, "texture", sample, "texture");
    graph.link(pom, "uv", sample, "uv");
    graph.link(sample, "rgb", out, "base_color");
    assert!(errors(&graph).is_empty(), "{:?}", errors(&graph));
    let compiled = compile_ok(&graph);
    let surface = compiled.body.split("fn oxmat_surface").nth(1).unwrap();
    let in_loops = surface.split("for (var").skip(1).filter(|body| body.contains("oxmat_proc_bricks")).count();
    assert_eq!(in_loops, 2, "steep parallax and relief both compute the bricks:\n{surface}");
    naga_check(&compiled.validation_wgsl());

    // Per pixel: it cannot move vertices.
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let pom = graph.add_node("parallax_occlusion", [0.0, 0.0]);
    graph.link(pom, "height", out, "displacement");
    assert!(errors(&graph).iter().any(|(n, m)| *n == Some(pom) && m.contains("Displacement")), "{:?}", errors(&graph));
}

#[test]
fn heights_are_imported_as_data() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    // A height into Displacement, the same one read by Parallax Occlusion and
    // turned into a normal by Normal From Height: linear data, not a color or a normal map.
    let height = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.set_prop(height, "texture", Value::Texture("tex/height.png".into()));
    graph.link(height, "r", out, "displacement");
    let pom = graph.add_node("parallax_occlusion", [0.0, 0.0]);
    graph.set_prop(pom, "texture", Value::Texture("tex/pom.png".into()));
    let bump = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.set_prop(bump, "texture", Value::Texture("tex/bump.png".into()));
    let normal = graph.add_node("normal_from_height", [0.0, 0.0]);
    graph.link(pom, "uv", bump, "uv");
    graph.link(bump, "r", normal, "height");
    graph.link(normal, "normal", out, "normal");
    let albedo = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.set_prop(albedo, "texture", Value::Texture("tex/albedo.png".into()));
    graph.link(pom, "uv", albedo, "uv");
    graph.link(albedo, "rgb", out, "base_color");
    let usage = super::usage::texture_usage(&graph);
    use super::usage::TextureUse;
    assert_eq!(usage.paths.get("tex/height.png"), Some(&TextureUse::Data));
    assert_eq!(usage.paths.get("tex/pom.png"), Some(&TextureUse::Data));
    assert_eq!(usage.paths.get("tex/bump.png"), Some(&TextureUse::Data));
    assert_eq!(usage.paths.get("tex/albedo.png"), Some(&TextureUse::Color));
}

#[test]
fn displacement_moves_the_vertices_and_bends_the_normal() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let height = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.set_prop(height, "texture", Value::Texture("textures/rock_height.png".into()));
    graph.link(height, "r", out, "displacement");
    let normal = graph.add_node("normal_map", [0.0, 0.0]);
    graph.set_prop(normal, "texture", Value::Texture("textures/rock_normal.png".into()));
    graph.link(normal, "normal", out, "normal");
    graph.settings.displacement_magnitude = 0.2;
    graph.settings.displacement_center = 0.25;
    let compiled = compile_ok(&graph);
    assert!(compiled.uses_wpo && compiled.uses_displacement && !compiled.uses_offset);
    assert!(compiled.wesl.contains("@vertex"), "the vertex moves");
    // Vertex: along the normal, the texture at mip 0; fragment: the normal of the displaced surface.
    let wpo = compiled.body.split("fn oxmat_wpo").nth(1).unwrap();
    assert!(wpo.contains("in.world_normal * ((saturate(") && wpo.contains("textureSampleLevel(") && !wpo.contains("dpdx"), "{wpo}");
    assert!(wpo.contains("- f32(0.25))") && wpo.contains("* f32(0.2) * in.relief)"), "it ends with the distance: {wpo}");
    let height_fn = compiled.body.split("fn oxmat_height").nth(1).unwrap().split("fn oxmat_displaced").next().unwrap();
    assert!(height_fn.contains("textureSampleBias(") && !height_fn.contains("oxmat_unpack_normal"), "{height_fn}");
    assert!(compiled.body.contains("return oxmat_surface_at(oxmat_displaced(in));"));
    // UV-only heights are read where the pixel is.
    assert!(!compiled.body.contains("let back = "));
    naga_check(&compiled.validation_wgsl());
    assert_eq!(compiled.settings.displacement_reach(), 0.2 * 0.75);

    // A height from the world position: read back where the vertex read it.
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let noise = graph.add_node("noise_gradient", [0.0, 0.0]);
    graph.link(noise, "out", out, "displacement");
    let wind = graph.add_node("simple_wind", [0.0, 0.0]);
    graph.link(wind, "offset", out, "world_position_offset");
    let compiled = compile_ok(&graph);
    assert!(compiled.uses_offset && compiled.uses_displacement);
    assert!(compiled.body.contains("let back = ") && compiled.body.contains("fn oxmat_relief_distance() -> f32") && compiled.body.contains("fn oxmat_local_direction"));
    let wpo = compiled.body.split("fn oxmat_wpo").nth(1).unwrap();
    assert!(wpo.contains(" + (in.world_normal * "), "offset and displacement add up: {wpo}");
    naga_check(&compiled.validation_wgsl());

    // In the editor Magnitude and Center are live values: no recompile.
    let live = |graph: &MaterialGraph| compile(graph, &NoFunctions, &CompileOptions { live_values: true, ..Default::default() }).expect("compiles");
    let first = live(&graph);
    graph.settings.displacement_magnitude = 0.5;
    graph.settings.displacement_center = 0.0;
    assert_eq!(first.hash, live(&graph).hash);
    // Writing a value on the unconnected pin is a constant height.
    let mut flat = MaterialGraph::new_material();
    let out = output_id(&flat);
    assert!(!compile_ok(&flat).uses_displacement);
    flat.set_input(out, "displacement", Value::Float(1.0));
    assert!(compile_ok(&flat).uses_displacement);

    // Per-pixel nodes cannot feed it.
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let depth = graph.add_node("pixel_depth", [0.0, 0.0]);
    graph.link(depth, "out", out, "displacement");
    assert!(errors(&graph).iter().any(|(n, m)| *n == Some(depth) && m.contains("Displacement")), "{:?}", errors(&graph));
}

// ----- material functions ---------------------------------------------------

fn tint_function() -> MaterialGraph {
    // Tint(Color, Amount = 0.5) → Result = Color * Amount, Half = Amount / 2.
    let mut function = MaterialGraph::new_function();
    function.nodes.clear();
    function.links.clear();
    let color = function.add_node(nodes::FUNCTION_INPUT, [0.0, 0.0]);
    function.set_prop(color, "name", Value::Text("Color".into()));
    function.set_prop(color, "type", Value::Text("Vector 3".into()));
    function.set_prop(color, "default", Value::Vec3([1.0, 0.5, 0.25]));
    let amount = function.add_node(nodes::FUNCTION_INPUT, [0.0, 0.0]);
    function.set_prop(amount, "name", Value::Text("Amount".into()));
    function.set_prop(amount, "default", Value::Float(0.5));
    let multiply = function.add_node("multiply", [0.0, 0.0]);
    function.link(color, "out", multiply, "a");
    function.link(amount, "out", multiply, "b");
    let result = function.add_node(nodes::FUNCTION_OUTPUT, [0.0, 0.0]);
    function.set_prop(result, "name", Value::Text("Result".into()));
    function.link(multiply, "out", result, "value");
    let divide = function.add_node("divide", [0.0, 0.0]);
    function.link(amount, "out", divide, "a");
    function.set_input(divide, "b", Value::Float(2.0));
    let half = function.add_node(nodes::FUNCTION_OUTPUT, [0.0, 0.0]);
    function.set_prop(half, "name", Value::Text("Half".into()));
    function.link(divide, "out", half, "value");
    function
}

#[test]
fn material_functions_are_inlined() {
    let function = tint_function();
    assert!(validate(&function, &NoFunctions).diagnostics.is_empty(), "{:?}", validate(&function, &NoFunctions).diagnostics);
    let library = BTreeMap::from([("functions/tint.oxmatfn".to_owned(), function.clone())]);

    let pins = super::codegen::function_pins(&function);
    assert_eq!(pins.inputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Color", "Amount"]);
    assert_eq!(pins.outputs.iter().map(|(n, _, _)| n.as_str()).collect::<Vec<_>>(), ["Result", "Half"]);

    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    // Two calls: the first with Amount from a parameter, the second with the defaults.
    let first = graph.add_node(nodes::FUNCTION_CALL, [0.0, 0.0]);
    graph.set_prop(first, "function", Value::Text("functions/tint.oxmatfn".into()));
    let amount = graph.add_node("scalar_parameter", [0.0, 0.0]);
    graph.set_prop(amount, "name", Value::Text("Amount".into()));
    graph.link(amount, "out", first, "Amount");
    let second = graph.add_node(nodes::FUNCTION_CALL, [0.0, 0.0]);
    graph.set_prop(second, "function", Value::Text("functions/tint.oxmatfn".into()));
    graph.link(first, "Result", out, "base_color");
    graph.link(first, "Half", out, "roughness");
    graph.link(second, "Result", out, "emissive");

    let validation = validate(&graph, &library);
    assert!(!validation.has_errors(), "{:?}", validation.diagnostics);
    assert_eq!(validation.pin_types.get(&(first, "Result".to_owned())), Some(&PinType::Vec3));
    let compiled = compile(&graph, &library, &CompileOptions::default()).expect("compiles");
    // Every call has its own `let`s, with the prefix of the calling node.
    assert!(compiled.body.contains(&format!("nc{first}_")) && compiled.body.contains(&format!("nc{second}_")));
    assert!(compiled.body.contains("oxmat.v[0].x"), "the connected argument reaches the function");
    assert!(compiled.body.contains("vec3<f32>(1.0, 0.5, 0.25)"), "without an argument the function's default applies");
    naga_check(&compiled.validation_wgsl());
}

#[test]
fn function_errors_are_blamed_on_the_call() {
    let mut broken = tint_function();
    let ghost = broken.add_node("does_not_exist", [0.0, 0.0]);
    let output = broken.nodes.iter().find(|n| n.kind == nodes::FUNCTION_OUTPUT).unwrap().id;
    broken.link(ghost, "out", output, "value");
    let mut recursive = tint_function();
    let call = recursive.add_node(nodes::FUNCTION_CALL, [0.0, 0.0]);
    recursive.set_prop(call, "function", Value::Text("functions/loop.oxmatfn".into()));
    let output = recursive.nodes.iter().find(|n| n.kind == nodes::FUNCTION_OUTPUT).unwrap().id;
    recursive.link(call, "Result", output, "value");
    let library = BTreeMap::from([("functions/broken.oxmatfn".to_owned(), broken), ("functions/loop.oxmatfn".to_owned(), recursive)]);

    for (path, expected) in [
        ("functions/broken.oxmatfn", "Unknown node type"),
        ("functions/loop.oxmatfn", "calls itself"),
        ("functions/missing.oxmatfn", "not found"),
        ("", "Pick a material function"),
    ] {
        let mut graph = MaterialGraph::new_material();
        let call = graph.add_node(nodes::FUNCTION_CALL, [0.0, 0.0]);
        graph.set_prop(call, "function", Value::Text(path.into()));
        graph.link(call, "Result", output_id(&graph), "base_color");
        let diagnostics = compile(&graph, &library, &CompileOptions::default()).expect_err("does not compile");
        assert!(diagnostics.iter().any(|d| d.node == Some(call) && d.message.contains(expected)), "{path}: {diagnostics:?}");
    }
}

#[test]
fn function_graphs_reject_material_nodes() {
    let mut function = tint_function();
    let stray = function.add_node(nodes::MATERIAL_OUTPUT, [0.0, 0.0]);
    let validation = validate(&function, &NoFunctions);
    assert!(validation.diagnostics.iter().any(|d| d.node == Some(stray) && d.message.contains("not in a function")));
    let mut material = MaterialGraph::new_material();
    let stray = material.add_node(nodes::FUNCTION_INPUT, [0.0, 0.0]);
    assert!(errors(&material).iter().any(|(n, m)| *n == Some(stray) && m.contains("material function")));
}

// ----- node preview ----------------------------------------------------------

#[test]
fn node_preview_shows_one_output_unlit() {
    let mut graph = MaterialGraph::new_material();
    let noise = graph.add_node("noise_voronoi", [0.0, 0.0]);
    let unrelated = graph.add_node("noise_fbm", [0.0, 0.0]);
    graph.link(unrelated, "out", output_id(&graph), "roughness");
    graph.settings.blend = BlendMode::Translucent;
    let options = CompileOptions { previews: vec![PinRef::new(noise, "cell")], ..Default::default() };
    let compiled = compile(&graph, &NoFunctions, &options).expect("compiles");
    assert_eq!(compiled.settings.shading, ShadingModel::Unlit);
    assert_eq!(compiled.settings.blend, BlendMode::Opaque);
    assert!(compiled.body.contains("oxmat_noise_voronoi") && !compiled.body.contains("oxmat_noise_fbm"));
    naga_check(&compiled.validation_wgsl());
}

// ----- instances -------------------------------------------------------------

#[test]
fn instances_resolve_through_their_parents() {
    let mut base = MaterialInstance::new("materials/stone.oxmat");
    base.overrides.insert("Tint".into(), Value::Color([1.0, 0.0, 0.0, 1.0]));
    base.overrides.insert("Roughness".into(), Value::Float(0.9));
    let mut child = MaterialInstance::new("materials/red.oxmatinst");
    child.overrides.insert("Roughness".into(), Value::Float(0.1));
    assert_eq!(MaterialInstance::from_ron(&child.to_ron()), Ok(child.clone()));

    let files = BTreeMap::from([("materials/red.oxmatinst".to_owned(), base), ("materials/shiny.oxmatinst".to_owned(), child)]);
    let load = |path: &str| files.get(path).cloned();
    let resolved = instance::resolve("materials\\shiny.oxmatinst", &load).expect("resolves");
    assert_eq!(resolved.graph, "materials/stone.oxmat");
    assert_eq!(resolved.chain.len(), 3);
    // The child wins over the parent; what does not change comes from the parent.
    assert_eq!(resolved.overrides.get("Roughness"), Some(&Value::Float(0.1)));
    assert_eq!(resolved.overrides.get("Tint"), Some(&Value::Color([1.0, 0.0, 0.0, 1.0])));

    // A graph is already resolved.
    let direct = instance::resolve("materials/stone.oxmat", &load).unwrap();
    assert!(direct.overrides.is_empty());
    assert_eq!(instance::resolve("materials/nope.oxmatinst", &load), Err(InstanceError::MissingParent("materials/nope.oxmatinst".into())));

    let mut a = MaterialInstance::new("b.oxmatinst");
    a.overrides.clear();
    let b = MaterialInstance::new("a.oxmatinst");
    let looped = BTreeMap::from([("a.oxmatinst".to_owned(), a), ("b.oxmatinst".to_owned(), b)]);
    let load = |path: &str| looped.get(path).cloned();
    assert!(matches!(instance::resolve("a.oxmatinst", &load), Err(InstanceError::Loop(_))));
}

#[test]
fn instance_overrides_fill_the_uniform_and_the_textures() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let tint = graph.add_node("color_parameter", [0.0, 0.0]);
    graph.set_prop(tint, "name", Value::Text("Tint".into()));
    graph.set_prop(tint, "default", Value::Color([0.5, 0.5, 0.5, 1.0]));
    let rough = graph.add_node("scalar_parameter", [0.0, 0.0]);
    graph.set_prop(rough, "name", Value::Text("Roughness".into()));
    graph.set_prop(rough, "default", Value::Float(0.4));
    let texture = graph.add_node("texture_parameter", [0.0, 0.0]);
    graph.set_prop(texture, "name", Value::Text("Albedo".into()));
    graph.set_prop(texture, "default", Value::Texture("textures/a.png".into()));
    let sample = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.link(texture, "texture", sample, "texture");
    let multiply = graph.add_node("multiply", [0.0, 0.0]);
    graph.link(sample, "rgb", multiply, "a");
    graph.link(tint, "rgb", multiply, "b");
    graph.link(multiply, "out", out, "base_color");
    graph.link(rough, "out", out, "roughness");
    let switch = graph.add_node("static_switch_parameter", [0.0, 0.0]);
    graph.set_prop(switch, "name", Value::Text("Metal".into()));
    graph.link(switch, "out", out, "metallic");
    let compiled = compile_ok(&graph);

    let overrides = BTreeMap::from([
        ("Tint".to_owned(), Value::Vec3([1.0, 0.0, 0.0])),
        ("Albedo".to_owned(), Value::Texture("textures/b.png".into())),
        ("Metal".to_owned(), Value::Bool(true)),
        // Wrong type and a name that does not exist: ignored.
        ("Roughness".to_owned(), Value::Texture("x.png".into())),
        ("Ghost".to_owned(), Value::Float(3.0)),
    ]);
    let values = instance::uniform_values(&compiled, &overrides);
    let slot = |name: &str| compiled.params.iter().find(|p| p.name == name).unwrap().slot;
    assert_eq!(values[slot("Tint")], [1.0, 0.0, 0.0, 1.0], "vec3 → color with alpha 1");
    assert_eq!(values[slot("Roughness")][0], 0.4, "override of the wrong type: the default stays");
    assert_eq!(instance::texture_paths(&compiled, &overrides)[0], "textures/b.png");
    assert_eq!(instance::texture_paths(&compiled, &BTreeMap::new())[0], "textures/a.png");
    assert_eq!(instance::static_overrides(&graph, &overrides), BTreeMap::from([("Metal".to_owned(), true)]));
    assert_eq!(instance::parameter_value(&Value::Float(0.4), &overrides, "Roughness"), Value::Float(0.4));
}

// ----- library ---------------------------------------------------------------

#[test]
fn library_is_consistent() {
    let mut kinds = std::collections::BTreeSet::new();
    for def in nodes::all() {
        assert!(kinds.insert(def.kind), "duplicate kind: {}", def.kind);
        assert!(nodes::CATEGORIES.contains(&def.category), "{}: unknown category '{}'", def.kind, def.category);
        assert!(!def.title.is_empty() && !def.description.is_empty(), "{}: title and description", def.kind);
        let mut pins = std::collections::BTreeSet::new();
        for pin in &def.inputs {
            assert!(pins.insert(&pin.name), "{}: duplicate input '{}'", def.kind, pin.name);
        }
        let mut outs = std::collections::BTreeSet::new();
        for pin in &def.outputs {
            assert!(outs.insert(&pin.name), "{}: duplicate output '{}'", def.kind, pin.name);
            // Template nodes have an expression for each output.
            if def.custom.is_none() && !matches!(def.kind, nodes::FUNCTION_INPUT | nodes::FUNCTION_CALL | nodes::FUNCTION_OUTPUT) {
                assert!(!pin.expr.is_empty(), "{}.{}: missing expression", def.kind, pin.name);
            }
        }
        for helper in def.helpers {
            assert!(super::wgsl_lib::find(helper).is_some(), "{}: unknown helper '{helper}'", def.kind);
        }
        if def.parameter.is_some() {
            assert!(def.props.iter().any(|p| p.name == "name"), "{}: parameters have a name", def.kind);
        }
    }
    for helper in super::wgsl_lib::HELPERS {
        for dep in helper.deps {
            assert!(super::wgsl_lib::find(dep).is_some(), "{}: unknown dependency '{dep}'", helper.name);
        }
    }
    assert!(nodes::all().len() >= 90, "nodes in the library: {}", nodes::all().len());
    assert_eq!(nodes::label_of("world_position_offset"), "World Position Offset");
    assert_eq!(nodes::label_of("uv"), "UV");
}

// ----- texture usage ---------------------------------------------------------

#[test]
fn texture_usage_tells_colors_from_normal_maps() {
    use super::usage::{TextureUse, texture_usage};
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let albedo = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.set_prop(albedo, "texture", Value::Texture("tex\\albedo.png".into()));
    graph.link(albedo, "rgb", out, "base_color");
    // A normal map from a parameter, through a reroute.
    let parameter = graph.add_node("texture_parameter", [0.0, 0.0]);
    graph.set_prop(parameter, "name", Value::Text("Normal".into()));
    graph.set_prop(parameter, "default", Value::Texture("tex/normal.png".into()));
    let reroute = graph.add_node(nodes::REROUTE, [0.0, 0.0]);
    graph.link(parameter, "texture", reroute, "in");
    let normal = graph.add_node("triplanar_normal", [0.0, 0.0]);
    graph.link(reroute, "out", normal, "texture");
    graph.link(normal, "normal", out, "normal");
    // A texture that nobody samples here.
    let loose = graph.add_node("texture_object", [0.0, 0.0]);
    graph.set_prop(loose, "texture", Value::Texture("tex/mask.png".into()));

    // A packed occlusion/roughness/metallic map: numbers, also through a node.
    let orm = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.set_prop(orm, "texture", Value::Texture("tex/orm.png".into()));
    graph.link(orm, "r", out, "ambient_occlusion");
    let scale = graph.add_node("multiply", [0.0, 0.0]);
    graph.link(orm, "g", scale, "a");
    graph.link(scale, "out", out, "roughness");
    graph.link(orm, "b", out, "metallic");

    let usage = texture_usage(&graph);
    assert_eq!(usage.paths.get("tex/orm.png"), Some(&TextureUse::Data));
    assert_eq!(usage.paths.get("tex/albedo.png"), Some(&TextureUse::Color));
    assert_eq!(usage.paths.get("tex/normal.png"), Some(&TextureUse::Normal));
    assert_eq!(usage.paths.get("tex/mask.png"), Some(&TextureUse::Color));
    assert_eq!(usage.parameters.get("Normal"), Some(&TextureUse::Normal));
    assert!(errors(&graph).is_empty(), "{:?}", errors(&graph));
}

// ----- examples --------------------------------------------------------------

#[test]
fn example_materials_compile_and_match_the_template() {
    use super::examples;
    let template = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/third_person/Content");
    let files = examples::files();
    let function = |path: &str| files.iter().find(|f| f.path == path).and_then(|f| MaterialGraph::from_ron(&f.text).ok());
    let mut materials = 0;
    for file in &files {
        // The file in the template is the generated one (regenerate it with
        // `oxide material examples templates/third_person/Content --force`).
        let on_disk = std::fs::read_to_string(template.join(&file.path)).unwrap_or_default().replace("\r\n", "\n");
        // git may convert the line endings: the content is compared.
        assert_eq!(on_disk, file.text.replace("\r\n", "\n"), "{} is out of date: regenerate the examples", file.path);
        if file.path.ends_with(".oxmatinst") {
            let instance = MaterialInstance::from_ron(&file.text).expect("valid instance");
            let parent = function(&instance.parent).unwrap_or_else(|| panic!("{}: missing parent", file.path));
            let names: Vec<String> = parent.parameters().into_iter().map(|p| p.name).collect();
            for name in instance.overrides.keys() {
                assert!(names.contains(name), "{}: the parent has no parameter '{name}'", file.path);
            }
            continue;
        }
        let graph = MaterialGraph::from_ron(&file.text).expect("valid graph");
        let validation = validate(&graph, &function);
        assert!(!validation.has_errors(), "{}: {:#?}", file.path, validation.diagnostics);
        if graph.kind == GraphKind::Material {
            let compiled = compile(&graph, &function, &CompileOptions::default()).unwrap_or_else(|d| panic!("{}: {d:#?}", file.path));
            naga_check(&compiled.validation_wgsl());
            materials += 1;
        }
    }
    assert_eq!(materials, 5);
    // The four requests: triplanar + normal map, animated emissive, translucent, masked with wind.
    let stone = compile_ok(&examples::stone());
    assert!(stone.body.contains("oxmat_triplanar_normal") && stone.textures.len() == 2);
    let lava = compile_ok(&examples::lava());
    assert!(lava.body.contains("oxmat_noise_fbm") && lava.body.contains("in.time"));
    assert_eq!(compile_ok(&examples::water()).settings.blend, BlendMode::Translucent);
    let foliage = compile_ok(&examples::foliage());
    assert!(foliage.uses_wpo && foliage.settings.two_sided && foliage.settings.blend == BlendMode::Masked);
    // With the switch on, the foliage reads the texture alpha.
    let options = CompileOptions { static_overrides: BTreeMap::from([("Use Texture".to_owned(), true)]), ..Default::default() };
    let textured = compile(&examples::foliage(), &NoFunctions, &options).expect("compiles");
    assert_eq!(textured.textures.len(), 1);
    assert!(foliage.textures.is_empty());
}

/// Those of materia.oxideengine.com and of the documentation, which nobody opens in an
/// editor before the readers do. `web-materia` is an optional submodule.
#[test]
fn the_materials_of_the_site_compile() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web-materia/public/materials");
    let Ok(files) = std::fs::read_dir(&folder) else { return };
    let function = |path: &str| std::fs::read_to_string(folder.join(path)).ok().and_then(|text| MaterialGraph::from_ron(&text).ok());
    for file in files.map(|file| file.expect("readable").path()).filter(|file| file.extension().is_some_and(|ext| ext == "oxmat")) {
        let name = file.display();
        let graph = MaterialGraph::from_ron(&std::fs::read_to_string(&file).expect("readable")).unwrap_or_else(|e| panic!("{name}: {e}"));
        let validation = validate(&graph, &function);
        assert!(!validation.has_errors(), "{name}: {:#?}", validation.diagnostics);
        let compiled = compile(&graph, &function, &CompileOptions::default()).unwrap_or_else(|d| panic!("{name}: {d:#?}"));
        naga_check(&compiled.validation_wgsl());
    }
}

#[test]
fn imports_come_before_every_declaration() {
    // WESL wants all the `import`s at the top of the module: the vertex ones too.
    for graph in [super::examples::foliage(), super::examples::stone()] {
        let compiled = compile_ok(&graph);
        let mut seen_declaration = false;
        for line in compiled.wesl.lines() {
            let line = line.trim_start();
            if line.starts_with("import ") {
                assert!(!seen_declaration, "import after a declaration: {line}");
            } else if ["fn ", "struct ", "var<", "@group", "const "].iter().any(|start| line.starts_with(start)) {
                seen_declaration = true;
            }
        }
    }
}

// ----- live values -----------------------------------------------------------

#[test]
fn live_values_change_the_uniform_and_not_the_shader() {
    let live = CompileOptions { live_values: true, ..Default::default() };
    let build = |color: [f32; 3], roughness: f32| {
        let mut graph = MaterialGraph::new_material();
        let out = output_id(&graph);
        let constant = graph.add_node("constant3", [0.0, 0.0]);
        graph.set_prop(constant, "value", Value::Vec3(color));
        graph.link(constant, "out", out, "base_color");
        graph.set_input(out, "roughness", Value::Float(roughness));
        compile(&graph, &NoFunctions, &live).expect("compiles")
    };
    let (a, b) = (build([1.0, 0.0, 0.0], 0.2), build([0.1, 0.6, 0.3], 0.9));
    assert_eq!(a.hash, b.hash, "dragging a value does not change the shader");
    assert_ne!(instance::uniform_values(&a, &BTreeMap::new()), instance::uniform_values(&b, &BTreeMap::new()));
    assert!(a.params.iter().all(|slot| slot.name.starts_with(super::codegen::INTERNAL_PREFIX)));
    naga_check(&a.validation_wgsl());

    // With many values the slots run out: the others stay in the code, and the
    // exposed parameters always find room.
    let mut graph = MaterialGraph::new_material();
    let mut previous = graph.add_node("scalar_parameter", [0.0, 0.0]);
    for index in 0..80 {
        let constant = graph.add_node("constant", [0.0, 0.0]);
        graph.set_prop(constant, "value", Value::Float(index as f32));
        let add = graph.add_node("add", [0.0, 0.0]);
        graph.link(previous, "out", add, "a");
        graph.link(constant, "out", add, "b");
        previous = add;
    }
    graph.link(previous, "out", output_id(&graph), "roughness");
    let compiled = compile(&graph, &NoFunctions, &live).expect("compiles");
    assert!(compiled.params.len() <= super::codegen::MAX_PARAMS);
    naga_check(&compiled.validation_wgsl());
}

#[test]
fn one_shader_shows_every_node() {
    let mut graph = MaterialGraph::new_material();
    let noise = graph.add_node("noise_gradient", [0., 0.]);
    let broken = graph.add_node("normal_map", [0., 0.]);
    let color = graph.add_node("constant3", [0., 0.]);
    let pin = |node: NodeId| {
        let def = nodes::find(&graph.node(node).unwrap().kind).unwrap();
        PinRef::new(node, &def.outputs[0].name)
    };
    let previews = vec![pin(noise), pin(broken), pin(color)];
    let options = CompileOptions { previews, live_values: true, ..Default::default() };
    let compiled = compile(&graph, &NoFunctions, &options).unwrap();
    assert_eq!(compiled.params[0].name, super::codegen::CELL_PARAM);
    assert_eq!(compiled.params[0].slot, 0);
    for cell in [0, 2] {
        assert!(compiled.body.contains(&format!("== {cell}u")), "{}", compiled.body);
    }
}

#[test]
fn a_texture_straight_into_normal_is_a_warning() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let sample = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.set_prop(sample, "texture", Value::Texture("tex/normal.png".into()));
    graph.link(sample, "rgb", out, "normal");
    let diagnostics = validate(&graph, &NoFunctions).diagnostics;
    assert!(diagnostics.iter().any(|d| d.pin.as_deref() == Some("normal") && d.message.contains("Normal Map")), "{diagnostics:?}");
    use super::usage::{TextureUse, texture_usage};
    assert_eq!(texture_usage(&graph).paths.get("tex/normal.png"), Some(&TextureUse::Normal));
}

// ----- Smooth Ramp and procedural textures ----------------------------------

#[test]
fn a_ramp_is_found_as_smooth_step_and_its_stops_are_live_values() {
    let def = nodes::find("smooth_ramp").expect("in the library");
    assert_eq!(def.title, "Smooth Ramp");
    assert!(def.keywords.contains("smoothstep") && def.keywords.contains("smooth step"));
    assert!(nodes::find("smoothstep").is_none(), "Smooth Ramp replaces Smooth Step");

    let live = CompileOptions { live_values: true, ..Default::default() };
    let build = |stops: Vec<RampStop>, mode: &str| {
        let mut graph = MaterialGraph::new_material();
        let out = output_id(&graph);
        let ramp = graph.add_node("smooth_ramp", [0.0, 0.0]);
        graph.set_prop(ramp, "stops", Value::Ramp(stops));
        graph.set_prop(ramp, "interpolation", Value::Text(mode.into()));
        graph.link(ramp, "color", out, "base_color");
        graph.link(ramp, "gray", out, "roughness");
        compile(&graph, &NoFunctions, &live).expect("compiles")
    };
    let a = build(vec![RampStop::new(0.0, [0.0; 4]), RampStop::new(1.0, [1.0; 4])], "Ease");
    // Moved and recoloured stops (even past each other): the same shader.
    let b = build(vec![RampStop::new(0.8, [1.0, 0.0, 0.0, 1.0]), RampStop::new(0.3, [0.0, 0.0, 1.0, 1.0])], "Ease");
    assert_eq!(a.hash, b.hash);
    assert_ne!(instance::uniform_values(&a, &BTreeMap::new()), instance::uniform_values(&b, &BTreeMap::new()));
    // Another mode or another stop count is another shader.
    assert_ne!(a.hash, build(vec![RampStop::new(0.0, [0.0; 4]), RampStop::new(1.0, [1.0; 4])], "Constant").hash);
    let three = build(vec![RampStop::new(0.0, [0.0; 4]), RampStop::new(0.5, [1.0, 0.0, 0.0, 1.0]), RampStop::new(1.0, [1.0; 4])], "Linear");
    assert_ne!(a.hash, three.hash);
    for compiled in [&a, &b, &three] {
        naga_check(&compiled.validation_wgsl());
    }

    // The CPU ramp of the editor: Ease between two stops is Smooth Step.
    let stops = [RampStop::new(0.42, [0.0, 0.0, 0.0, 1.0]), RampStop::new(0.72, [1.0; 4])];
    for t in [0.0, 0.5, 0.6, 1.0] {
        let x = ((t - 0.42) / 0.3f32).clamp(0.0, 1.0);
        assert!((ramp_color(&stops, "Ease", t)[0] - x * x * (3.0 - 2.0 * x)).abs() < 1e-5);
    }
    assert_eq!(ramp_color(&stops, "Constant", 0.6)[0], 0.0);
    assert_eq!(ramp_color(&stops, "Constant", 0.75)[0], 1.0);
    assert!((ramp_color(&stops, "Linear", 0.57)[0] - 0.5).abs() < 1e-5);
}

#[test]
fn a_procedural_texture_plugs_into_a_texture_sample() {
    for kind in ["noise_texture", "voronoi_texture", "brick_texture", "checker_texture", "stripes_texture", "grunge_texture"] {
        let mut graph = MaterialGraph::new_material();
        let out = output_id(&graph);
        let generator = graph.add_node(kind, [0.0, 0.0]);
        let sample = graph.add_node("texture_sample", [0.0, 0.0]);
        let panner = graph.add_node("panner", [0.0, 0.0]);
        graph.link(generator, nodes::PROCEDURAL_TEXTURE_PIN, sample, "texture");
        graph.link(panner, "uv", sample, "uv");
        graph.link(sample, "rgb", out, "base_color");
        assert!(errors(&graph).is_empty(), "{kind}: {:?}", errors(&graph));
        let compiled = compile_ok(&graph);
        // No texture binding: the pattern is computed at the sample's UVs.
        assert!(compiled.textures.is_empty(), "{kind}");
        assert!(!compiled.body.contains("textureSample"), "{kind}");
        assert!(compiled.body.contains("oxmat_proc_domain"), "{kind}");
        naga_check(&compiled.validation_wgsl());
        // Editing its numbers does not change the shader in the editor.
        let live = CompileOptions { live_values: true, ..Default::default() };
        let before = compile(&graph, &NoFunctions, &live).unwrap().hash;
        graph.set_input(generator, "scale", Value::Float(13.0));
        assert_eq!(before, compile(&graph, &NoFunctions, &live).unwrap().hash, "{kind}");
    }
    // Triplanar needs an asset.
    let mut graph = MaterialGraph::new_material();
    let noise = graph.add_node("noise_texture", [0.0, 0.0]);
    let triplanar = graph.add_node("triplanar", [0.0, 0.0]);
    graph.link(noise, nodes::PROCEDURAL_TEXTURE_PIN, triplanar, "texture");
    assert!(errors(&graph).iter().any(|(node, message)| *node == Some(triplanar) && message.contains("World Position")));
}

#[test]
fn procedural_textures_take_a_3d_point_too() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let position = graph.add_node("world_position", [0.0, 0.0]);
    let noise = graph.add_node("noise_texture", [0.0, 0.0]);
    graph.set_prop(noise, "noise", Value::Text("Simplex".into()));
    graph.link(position, "out", noise, "uv");
    graph.link(noise, "color", out, "base_color");
    graph.link(noise, "value", out, "roughness");
    let compiled = compile_ok(&graph);
    assert!(compiled.body.contains("oxmat_simplex3"));
    naga_check(&compiled.validation_wgsl());
}

#[test]
fn writing_or_resetting_a_value_in_the_editor_does_not_change_the_shader() {
    let live = CompileOptions { live_values: true, ..Default::default() };
    let hash = |graph: &MaterialGraph| compile(graph, &NoFunctions, &live).unwrap().hash;
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let multiply = graph.add_node("multiply", [0.0, 0.0]);
    graph.link(multiply, "out", out, "roughness");
    let before = hash(&graph);
    // An unconnected input written the first time, then reset to its default.
    graph.set_input(multiply, "b", Value::Float(0.25));
    assert_eq!(before, hash(&graph));
    graph.node_mut(multiply).unwrap().inputs.remove("b");
    assert_eq!(before, hash(&graph));
    // A pin of the Material Output written the first time.
    graph.set_input(out, "metallic", Value::Float(1.0));
    graph.set_input(out, "base_color", Value::Vec3([0.2, 0.4, 0.9]));
    graph.set_input(out, "emissive", Value::Vec3([1.0, 0.0, 0.0]));
    assert_eq!(before, hash(&graph));
    // Outside the editor the values stay in the code.
    let baked = compile_ok(&graph);
    assert!(baked.params.iter().all(|slot| !slot.name.starts_with(super::codegen::INTERNAL_PREFIX)));
    assert!(baked.body.contains("vec3<f32>(0.2, 0.4, 0.9)") || baked.body.contains("0.4"));
}

#[test]
fn the_uniform_has_room_for_every_slot() {
    let header = super::codegen::layer_types();
    assert!(header.contains(&format!("array<vec4<f32>, {}>", super::codegen::MAX_PARAMS)), "{header}");
}

#[test]
fn glass_material_uses_ior_and_transmission() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    graph.set_input(out, "ior", Value::Float(1.52));
    graph.set_input(out, "thickness", Value::Float(0.25));
    graph.set_input(out, "transmission", Value::Float(0.95));
    graph.set_input(out, "roughness", Value::Float(0.05));
    let compiled = compile_ok(&graph);
    assert!(compiled.uses_transmission);
    assert!(compiled.body.contains("surface.ior = f32(1.52)") && compiled.body.contains("surface.thickness = f32(0.25)"), "{}", compiled.body);
    assert!(compiled.warnings.is_empty(), "{:?}", compiled.warnings);
    assert!(compiled.wesl.contains("pbr_input.material.ior"));
    assert!(compiled.wesl.contains("pbr_input.material.specular_transmission"));
    naga_check(&compiled.validation_wgsl());
}

#[test]
fn foliage_subsurface_pin_packs_gbuffer_and_stays_off_by_default() {
    let mut graph = MaterialGraph::new_material();
    let default_compiled = compile_ok(&graph);
    assert!(!default_compiled.uses_subsurface);

    let out = output_id(&graph);
    graph.set_input(out, "subsurface", Value::Float(0.6));
    let compiled = compile_ok(&graph);
    assert!(compiled.uses_subsurface);
    assert!(compiled.body.contains("surface.subsurface = f32(0.6)"), "{}", compiled.body);
    assert!(compiled.wesl.contains("<< 28u"));
    assert!(compiled.warnings.is_empty(), "{:?}", compiled.warnings);
    naga_check(&compiled.validation_wgsl());
}

#[test]
fn inputs_that_do_nothing_are_pointed_out() {
    let warned = |set: &dyn Fn(&mut MaterialGraph, NodeId)| -> Vec<String> {
        let mut graph = MaterialGraph::new_material();
        let out = output_id(&graph);
        set(&mut graph, out);
        validate(&graph, &NoFunctions).diagnostics.into_iter().filter_map(|warning| warning.pin).collect()
    };
    assert!(warned(&|_, _| {}).is_empty());
    assert_eq!(warned(&|graph, out| graph.set_input(out, "opacity", Value::Float(0.5))), ["opacity"]);
    assert_eq!(warned(&|graph, out| graph.set_input(out, "opacity_mask", Value::Float(0.5))), ["opacity_mask"]);
    assert!(warned(&|graph, out| {
        graph.settings.blend = BlendMode::Translucent;
        graph.set_input(out, "opacity", Value::Float(0.5));
    })
    .is_empty());
    // Glass with the default roughness looks like a grey ball.
    assert_eq!(warned(&|graph, out| graph.set_input(out, "transmission", Value::Float(1.0))), ["roughness"]);
}

// ----- weather ---------------------------------------------------------------

/// Base Color, Roughness and Normal through Wet Surface, then Snow Surface.
fn wet_and_snowy() -> MaterialGraph {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let wet = graph.add_node("wet_surface", [-400.0, 0.0]);
    let snow = graph.add_node("snow_surface", [-200.0, 0.0]);
    for pin in ["base_color", "roughness", "normal"] {
        graph.link(wet, pin, snow, pin);
        graph.link(snow, pin, out, pin);
    }
    graph
}

#[test]
fn the_weather_setting_reaches_both_g_buffers() {
    let mut graph = MaterialGraph::new_material();
    let automatic = compile_ok(&graph);
    assert!(!automatic.wesl.contains("0x08000000u") && !automatic.wesl.contains("//<weather flag>"));
    for weather in [WeatherResponse::Ignored, WeatherResponse::Custom] {
        graph.settings.weather = weather;
        let compiled = compile_ok(&graph);
        assert!(compiled.wesl.contains("out.deferred.a |= 0x08000000u;"), "{weather:?}");
        assert_ne!(compiled.hash, automatic.hash);
        assert_eq!(MaterialGraph::from_ron(&graph.to_ron()).unwrap().settings.weather, weather);
    }
    // An old style file, without the field, is Automatic.
    assert_eq!(MaterialSettings::default().weather, WeatherResponse::Automatic);
}

#[test]
fn weather_nodes_share_the_code_of_the_surface_pass() {
    let mut graph = wet_and_snowy();
    graph.settings.weather = WeatherResponse::Custom;
    let compiled = compile_ok(&graph);
    assert!(compiled.uses_weather && compiled.warnings.is_empty(), "{:?}", compiled.warnings);
    assert!(compiled.body.contains("@group(OXMAT_GROUP) @binding(123) var<uniform> oxw_data"));
    assert!(compiled.body.contains("fn oxw_rained") && compiled.body.contains("fn oxw_snowed"));
    naga_check(&compiled.validation_wgsl());
    assert!(!compile_ok(&MaterialGraph::new_material()).uses_weather, "the others do not pay for it");
    // With a height and a porosity given.
    let wet = graph.nodes.iter().find(|n| n.kind == "wet_surface").unwrap().id;
    let bricks = graph.add_node("brick_texture", [-600.0, 0.0]);
    graph.link(bricks, "value", wet, "height");
    naga_check(&compile_ok(&graph).validation_wgsl());
}

#[test]
fn weather_nodes_under_automatic_weather_are_a_warning() {
    let graph = wet_and_snowy();
    let compiled = compile_ok(&graph);
    assert_eq!(compiled.warnings.len(), 1, "{:?}", compiled.warnings);
    assert!(compiled.warnings[0].message.contains("Set Weather to Custom"));
}

#[test]
fn simple_wind_can_follow_the_weather() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let wind = graph.add_node("simple_wind", [0.0, 0.0]);
    graph.link(wind, "offset", out, "world_position_offset");
    assert!(!compile_ok(&graph).uses_weather);
    graph.set_prop(wind, "wind", Value::Text("Weather".to_owned()));
    let compiled = compile_ok(&graph);
    assert!(compiled.uses_weather && compiled.body.contains("oxw_wind_strength()"));
    naga_check(&compiled.validation_wgsl());
}

/// Two layers of the terrain with Weather nodes: the shared code is there once.
#[test]
fn layers_with_weather_nodes_share_one_dry_weather() {
    let graph = wet_and_snowy();
    let compiled = compile(&graph, &NoFunctions, &CompileOptions::default()).expect("compiles");
    let mut module = super::codegen::layer_types().to_owned();
    module.push_str("@group(3) @binding(1) var shared_texture: texture_2d<f32>;\n@group(3) @binding(0) var<uniform> all: array<OxParams, 2>;\n");
    module.push_str(&super::codegen::layer_weather("shared_texture"));
    for layer in 0..2 {
        module.push_str(&compiled.layer_wgsl(&format!("l{layer}_"), &format!("all[{layer}]"), &[]));
    }
    module.push_str("@fragment fn main() -> @location(0) vec4<f32> {\n    var in: OxIn;\n    return vec4<f32>(l0_oxmat_surface(in).base_color + l1_oxmat_surface(in).base_color, 1.0);\n}\n");
    assert_eq!(module.matches("fn oxw_rained").count(), 1);
    naga_check(&module);
}
