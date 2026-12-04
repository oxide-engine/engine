use super::codegen::{CompileOptions, Compiled, NoFunctions, Severity, compile, validate};
use super::graph::*;
use super::instance::{self, InstanceError, MaterialInstance};
use super::nodes::{self, PinDefault, PinKind};
use super::types::*;
use std::collections::BTreeMap;

/// Il WGSL deve passare il parser e il validatore di naga (quello di wgpu).
fn naga_check(source: &str) {
    let module = match naga::front::wgsl::parse_str(source) {
        Ok(module) => module,
        Err(error) => panic!("naga non legge il WGSL generato:\n{}\n{}", error.emit_to_string(source), numbered(source)),
    };
    let mut validator = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all());
    if let Err(error) = validator.validate(&module) {
        panic!("naga rifiuta il WGSL generato: {error:?}\n{}", numbered(source));
    }
}

fn numbered(source: &str) -> String {
    source.lines().enumerate().map(|(i, line)| format!("{:4} {line}\n", i + 1)).collect()
}

fn compile_ok(graph: &MaterialGraph) -> Compiled {
    match compile(graph, &NoFunctions, &CompileOptions::default()) {
        Ok(compiled) => compiled,
        Err(diagnostics) => panic!("il grafo non compila: {diagnostics:#?}"),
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
    graph.output_node().expect("c'è Material Output").id
}

// ----- tipi ------------------------------------------------------------------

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
    // Un vec2 non si allarga da solo, texture e sampler non diventano numeri.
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

// ----- formato ---------------------------------------------------------------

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
    let back = MaterialGraph::from_ron(&text).expect("si rilegge");
    assert_eq!(back, graph);
    assert_eq!(back.version, FORMAT_VERSION);
    assert!(text.contains("version: 1"), "la versione è nel file:\n{text}");
}

#[test]
fn newer_format_is_refused() {
    let mut graph = MaterialGraph::new_material();
    graph.version = FORMAT_VERSION + 1;
    let error = MaterialGraph::from_ron(&graph.to_ron()).expect_err("troppo nuovo");
    assert!(matches!(error, FormatError::TooNew { found, supported } if found == FORMAT_VERSION + 1 && supported == FORMAT_VERSION));
    assert!(matches!(MaterialGraph::from_ron("non è RON"), Err(FormatError::Parse(_))));
}

#[test]
fn minimal_file_gets_defaults() {
    // Un file scritto a mano: solo versione e nodi.
    let graph = MaterialGraph::from_ron(r#"(version: 1, nodes: [(id: 1, kind: "material_output")])"#).expect("valido");
    assert_eq!(graph.kind, GraphKind::Material);
    assert_eq!(graph.settings, MaterialSettings::default());
    assert!(errors(&graph).is_empty());
}

#[test]
fn migration_renames_nodes_and_pins() {
    // Il meccanismo, con tabelle di prova: dalla versione 1 alla 2 un nodo e
    // un pin cambiano nome, nei collegamenti e nei valori dei pin.
    let mut graph = MaterialGraph::new_material();
    graph.next_id = 0;
    let out = output_id(&graph);
    let old = graph.add_node("old_kind", [0.0, 0.0]);
    graph.link(old, "out", out, "old_pin");
    graph.set_input(out, "old_pin", Value::Float(0.25));
    graph.version = 1;

    migrate_with(&mut graph, 2, &[(1, "old_kind", "constant")], &[(1, "material_output", "old_pin", "roughness")]);
    assert_eq!(graph.version, 2);
    assert_eq!(graph.node(old).unwrap().kind, "constant");
    assert_eq!(graph.links[0].to.pin, "roughness");
    assert_eq!(graph.node(out).unwrap().inputs.get("roughness"), Some(&Value::Float(0.25)));
    assert!(graph.next_id > old.0, "next_id ricalcolato");

    // Un file già alla versione nuova non si tocca.
    let mut current = MaterialGraph::new_material();
    current.version = 2;
    let kept = current.add_node("old_kind", [0.0, 0.0]);
    migrate_with(&mut current, 2, &[(1, "old_kind", "constant")], &[]);
    assert_eq!(current.node(kept).unwrap().kind, "old_kind");
}

#[test]
fn semantic_hash_ignores_layout() {
    let mut a = MaterialGraph::new_material();
    let constant = a.add_node("constant", [0.0, 0.0]);
    a.link(constant, "out", output_id(&a), "roughness");
    let mut b = a.clone();
    b.node_mut(constant).unwrap().pos = [500.0, -200.0];
    b.node_mut(constant).unwrap().note = "nota".into();
    b.comments.push(Comment { id: NodeId(50), title: "x".into(), pos: [0.0; 2], size: [10.0; 2], color: [0.0; 3] });
    assert_eq!(a.semantic_hash(), b.semantic_hash());
    b.set_prop(constant, "value", Value::Float(0.7));
    assert_ne!(a.semantic_hash(), b.semantic_hash());
}

// ----- validazione -----------------------------------------------------------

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
        assert!(errors.iter().any(|(n, m)| *n == Some(node) && m.contains("cycle")), "manca il ciclo su {node}: {errors:?}");
    }
    assert!(!errors.iter().any(|(n, _)| *n == Some(free)), "il nodo fuori dal ciclo non ha errori: {errors:?}");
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

    // vec2 → vec3: errore con il suggerimento di usare Append.
    let mut graph = MaterialGraph::new_material();
    let uv = graph.add_node("tex_coord", [0.0, 0.0]);
    let out = output_id(&graph);
    graph.link(uv, "uv", out, "base_color");
    let errors_b = errors(&graph);
    assert!(errors_b.iter().any(|(n, m)| *n == Some(out) && m.contains("Vector 2") && m.contains("Append")), "{errors_b:?}");
    let diagnostics = compile(&graph, &NoFunctions, &CompileOptions::default()).expect_err("non compila");
    assert_eq!(diagnostics[0].node, Some(out));
    assert_eq!(diagnostics[0].pin.as_deref(), Some("base_color"));
}

#[test]
fn scalar_and_swizzle_conversions_compile() {
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    // Scalare → vec3 (base color), colore → vec3 (emissive), vec3 → scalare (roughness).
    let scalar = graph.add_node("constant", [0.0, 0.0]);
    graph.set_prop(scalar, "value", Value::Float(0.3));
    graph.link(scalar, "out", out, "base_color");
    let color = graph.add_node("color", [0.0, 0.0]);
    graph.link(color, "rgba", out, "emissive");
    let vector = graph.add_node("constant3", [0.0, 0.0]);
    graph.link(vector, "out", out, "roughness");
    // Un nodo dinamico con scalare e vec3 lavora in vec3.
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
    // Non collegato all'uscita: il materiale compila lo stesso (codice morto).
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
    // Lo stesso nodo verso un pin del fragment va bene.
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

// ----- generazione del codice ------------------------------------------------

/// Un grafo con il nodo `kind` e i suoi pin obbligatori collegati a costanti.
fn graph_with(kind: &str) -> (MaterialGraph, NodeId) {
    let mut graph = MaterialGraph::new_material();
    let node = graph.add_node(kind, [-200.0, 0.0]);
    let def = nodes::find(kind).expect("nella libreria");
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
        // Ogni uscita, come anteprima del nodo: copre tutti i tipi di uscita.
        for output in &def.outputs {
            let options = CompileOptions { previews: vec![PinRef::new(node, &output.name)], ..Default::default() };
            let compiled = compile(&graph, &NoFunctions, &options).unwrap_or_else(|d| panic!("{}.{}: {d:#?}", def.kind, output.name));
            naga_check(&compiled.validation_wgsl());
            checked += 1;
        }
    }
    assert!(checked > 100, "uscite provate: {checked}");
}

/// Due materiali nello stesso modulo, come layer del terreno.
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
            // Texture e sampler non sono valori: passano da un Texture Sample.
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
                    // vec2 → vec3 non è implicito.
                    let append = graph.add_node("append", [0.0, 0.0]);
                    graph.link(node, &output.name, append, "a");
                    graph.link(append, "out", out, "world_position_offset");
                }
                _ => graph.link(node, &output.name, out, "world_position_offset"),
            }
            let compiled = match compile(&graph, &NoFunctions, &CompileOptions::default()) {
                Ok(compiled) => compiled,
                // Le uscite dal tipo deciso dall'ingresso possono essere vec2.
                Err(diagnostics) if diagnostics.iter().all(|d| d.message.contains("Vector 2")) => continue,
                Err(diagnostics) => panic!("{}.{}: {diagnostics:#?}", def.kind, output.name),
            };
            assert!(compiled.uses_wpo);
            assert!(!compiled.body.contains("dpdx"), "{}: derivate nel vertex", def.kind);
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
    // Non collegati all'uscita: né codice, né parametri, né texture, né helper.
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
    assert!(!compiled.body.contains("textureSample("));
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
    let on = compile(&graph, &NoFunctions, &options).expect("compila");
    assert!(on.body.contains("oxmat_noise_gradient"));
    assert!(on.params.is_empty(), "il ramo spento non lascia parametri");
    assert_ne!(on.hash, off.hash, "varianti diverse, shader diversi");
    naga_check(&on.validation_wgsl());
    naga_check(&off.validation_wgsl());

    // Il parametro compare fra quelli del grafo come statico.
    let parameter = graph.parameters().into_iter().find(|p| p.name == "UseNoise").expect("esposto");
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
    // Il default è nell'uniform, non nel codice: stessa pipeline.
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
    assert_eq!(compiled.textures.len(), 1, "la stessa texture occupa uno slot solo");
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
    let diagnostics = compile(&graph, &NoFunctions, &CompileOptions::default()).expect_err("troppe texture");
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
    assert!(compiled.wesl.contains("surface.opacity_mask"), "Masked usa la maschera come alpha");
    assert!(compiled.wesl.contains("@group(constants::MATERIAL_BIND_GROUP)"));
    assert!(!compiled.wesl.contains("@vertex"), "senza WPO il vertex resta quello di Bevy");
    // La funzione della sola opacità valuta la maschera, non la normal map.
    let opacity = compiled.body.split("fn oxmat_opacity").nth(1).unwrap().split("fn oxmat_wpo").next().unwrap();
    assert!(opacity.contains("oxmat_noise_voronoi"));
    assert!(!opacity.contains("oxmat_unpack_normal"));
    naga_check(&compiled.validation_wgsl());

    // Lit o Unlit si decide a runtime: stesso shader, flag diverso nel materiale.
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
    // Lo stesso nodo di base tangente nei due stadi: due helper distinti.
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

// ----- funzioni di materiale -------------------------------------------------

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
    // Due chiamate: la prima con Amount da un parametro, la seconda con i default.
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
    let compiled = compile(&graph, &library, &CompileOptions::default()).expect("compila");
    // Ogni chiamata ha i suoi `let`, con il prefisso del nodo che chiama.
    assert!(compiled.body.contains(&format!("nc{first}_")) && compiled.body.contains(&format!("nc{second}_")));
    assert!(compiled.body.contains("oxmat.v[0].x"), "l'argomento collegato arriva alla funzione");
    assert!(compiled.body.contains("vec3<f32>(1.0, 0.5, 0.25)"), "senza argomento vale il default della funzione");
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
        let diagnostics = compile(&graph, &library, &CompileOptions::default()).expect_err("non compila");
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

// ----- anteprima dei nodi ----------------------------------------------------

#[test]
fn node_preview_shows_one_output_unlit() {
    let mut graph = MaterialGraph::new_material();
    let noise = graph.add_node("noise_voronoi", [0.0, 0.0]);
    let unrelated = graph.add_node("noise_fbm", [0.0, 0.0]);
    graph.link(unrelated, "out", output_id(&graph), "roughness");
    graph.settings.blend = BlendMode::Translucent;
    let options = CompileOptions { previews: vec![PinRef::new(noise, "cell")], ..Default::default() };
    let compiled = compile(&graph, &NoFunctions, &options).expect("compila");
    assert_eq!(compiled.settings.shading, ShadingModel::Unlit);
    assert_eq!(compiled.settings.blend, BlendMode::Opaque);
    assert!(compiled.body.contains("oxmat_noise_voronoi") && !compiled.body.contains("oxmat_noise_fbm"));
    naga_check(&compiled.validation_wgsl());
}

// ----- istanze ---------------------------------------------------------------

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
    let resolved = instance::resolve("materials\\shiny.oxmatinst", &load).expect("si risolve");
    assert_eq!(resolved.graph, "materials/stone.oxmat");
    assert_eq!(resolved.chain.len(), 3);
    // Il figlio vince sul genitore; ciò che non cambia arriva dal genitore.
    assert_eq!(resolved.overrides.get("Roughness"), Some(&Value::Float(0.1)));
    assert_eq!(resolved.overrides.get("Tint"), Some(&Value::Color([1.0, 0.0, 0.0, 1.0])));

    // Un grafo è già risolto.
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
        // Tipo sbagliato e nome che non esiste: ignorati.
        ("Roughness".to_owned(), Value::Texture("x.png".into())),
        ("Ghost".to_owned(), Value::Float(3.0)),
    ]);
    let values = instance::uniform_values(&compiled, &overrides);
    let slot = |name: &str| compiled.params.iter().find(|p| p.name == name).unwrap().slot;
    assert_eq!(values[slot("Tint")], [1.0, 0.0, 0.0, 1.0], "vec3 → colore con alpha 1");
    assert_eq!(values[slot("Roughness")][0], 0.4, "override del tipo sbagliato: resta il default");
    assert_eq!(instance::texture_paths(&compiled, &overrides)[0], "textures/b.png");
    assert_eq!(instance::texture_paths(&compiled, &BTreeMap::new())[0], "textures/a.png");
    assert_eq!(instance::static_overrides(&graph, &overrides), BTreeMap::from([("Metal".to_owned(), true)]));
    assert_eq!(instance::parameter_value(&Value::Float(0.4), &overrides, "Roughness"), Value::Float(0.4));
}

// ----- libreria --------------------------------------------------------------

#[test]
fn library_is_consistent() {
    let mut kinds = std::collections::BTreeSet::new();
    for def in nodes::all() {
        assert!(kinds.insert(def.kind), "tipo doppio: {}", def.kind);
        assert!(nodes::CATEGORIES.contains(&def.category), "{}: categoria sconosciuta '{}'", def.kind, def.category);
        assert!(!def.title.is_empty() && !def.description.is_empty(), "{}: titolo e descrizione", def.kind);
        let mut pins = std::collections::BTreeSet::new();
        for pin in &def.inputs {
            assert!(pins.insert(&pin.name), "{}: ingresso doppio '{}'", def.kind, pin.name);
        }
        let mut outs = std::collections::BTreeSet::new();
        for pin in &def.outputs {
            assert!(outs.insert(&pin.name), "{}: uscita doppia '{}'", def.kind, pin.name);
            // I nodi a modello hanno un'espressione per ogni uscita.
            if def.custom.is_none() && !matches!(def.kind, nodes::FUNCTION_INPUT | nodes::FUNCTION_CALL | nodes::FUNCTION_OUTPUT) {
                assert!(!pin.expr.is_empty(), "{}.{}: manca l'espressione", def.kind, pin.name);
            }
        }
        for helper in def.helpers {
            assert!(super::wgsl_lib::find(helper).is_some(), "{}: helper '{helper}' sconosciuto", def.kind);
        }
        if def.parameter.is_some() {
            assert!(def.props.iter().any(|p| p.name == "name"), "{}: i parametri hanno un nome", def.kind);
        }
    }
    for helper in super::wgsl_lib::HELPERS {
        for dep in helper.deps {
            assert!(super::wgsl_lib::find(dep).is_some(), "{}: dipendenza '{dep}' sconosciuta", helper.name);
        }
    }
    assert!(nodes::all().len() >= 90, "nodi nella libreria: {}", nodes::all().len());
    assert_eq!(nodes::label_of("world_position_offset"), "World Position Offset");
    assert_eq!(nodes::label_of("uv"), "UV");
}

// ----- uso delle texture -----------------------------------------------------

#[test]
fn texture_usage_tells_colors_from_normal_maps() {
    use super::usage::{TextureUse, texture_usage};
    let mut graph = MaterialGraph::new_material();
    let out = output_id(&graph);
    let albedo = graph.add_node("texture_sample", [0.0, 0.0]);
    graph.set_prop(albedo, "texture", Value::Texture("tex\\albedo.png".into()));
    graph.link(albedo, "rgb", out, "base_color");
    // Una normal map da un parametro, attraverso un reroute.
    let parameter = graph.add_node("texture_parameter", [0.0, 0.0]);
    graph.set_prop(parameter, "name", Value::Text("Normal".into()));
    graph.set_prop(parameter, "default", Value::Texture("tex/normal.png".into()));
    let reroute = graph.add_node(nodes::REROUTE, [0.0, 0.0]);
    graph.link(parameter, "texture", reroute, "in");
    let normal = graph.add_node("triplanar_normal", [0.0, 0.0]);
    graph.link(reroute, "out", normal, "texture");
    graph.link(normal, "normal", out, "normal");
    // Una texture che nessuno campiona qui.
    let loose = graph.add_node("texture_object", [0.0, 0.0]);
    graph.set_prop(loose, "texture", Value::Texture("tex/mask.png".into()));

    let usage = texture_usage(&graph);
    assert_eq!(usage.paths.get("tex/albedo.png"), Some(&TextureUse::Color));
    assert_eq!(usage.paths.get("tex/normal.png"), Some(&TextureUse::Normal));
    assert_eq!(usage.paths.get("tex/mask.png"), Some(&TextureUse::Color));
    assert_eq!(usage.parameters.get("Normal"), Some(&TextureUse::Normal));
    assert!(errors(&graph).is_empty(), "{:?}", errors(&graph));
}

// ----- esempi ----------------------------------------------------------------

#[test]
fn example_materials_compile_and_match_the_template() {
    use super::examples;
    let template = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/game/Content");
    let files = examples::files();
    let function = |path: &str| files.iter().find(|f| f.path == path).and_then(|f| MaterialGraph::from_ron(&f.text).ok());
    let mut materials = 0;
    for file in &files {
        // Il file nel template è quello generato (si rigenera con
        // `oxide material examples templates/game/Content --force`).
        let on_disk = std::fs::read_to_string(template.join(&file.path)).unwrap_or_default().replace("\r\n", "\n");
        // git può convertire gli a capo: si confronta il contenuto.
        assert_eq!(on_disk, file.text.replace("\r\n", "\n"), "{} non è aggiornato: rigenera gli esempi", file.path);
        if file.path.ends_with(".oxmatinst") {
            let instance = MaterialInstance::from_ron(&file.text).expect("istanza valida");
            let parent = function(&instance.parent).unwrap_or_else(|| panic!("{}: genitore mancante", file.path));
            let names: Vec<String> = parent.parameters().into_iter().map(|p| p.name).collect();
            for name in instance.overrides.keys() {
                assert!(names.contains(name), "{}: il genitore non ha il parametro '{name}'", file.path);
            }
            continue;
        }
        let graph = MaterialGraph::from_ron(&file.text).expect("grafo valido");
        let validation = validate(&graph, &function);
        assert!(!validation.has_errors(), "{}: {:#?}", file.path, validation.diagnostics);
        if graph.kind == GraphKind::Material {
            let compiled = compile(&graph, &function, &CompileOptions::default()).unwrap_or_else(|d| panic!("{}: {d:#?}", file.path));
            naga_check(&compiled.validation_wgsl());
            materials += 1;
        }
    }
    assert_eq!(materials, 5);
    // Le quattro richieste: triplanar + normal map, emissivo animato, trasparente, masked con vento.
    let stone = compile_ok(&examples::stone());
    assert!(stone.body.contains("oxmat_triplanar_normal") && stone.textures.len() == 2);
    let lava = compile_ok(&examples::lava());
    assert!(lava.body.contains("oxmat_noise_fbm") && lava.body.contains("in.time"));
    assert_eq!(compile_ok(&examples::water()).settings.blend, BlendMode::Translucent);
    let foliage = compile_ok(&examples::foliage());
    assert!(foliage.uses_wpo && foliage.settings.two_sided && foliage.settings.blend == BlendMode::Masked);
    // Con lo switch acceso il fogliame legge l'alpha della texture.
    let options = CompileOptions { static_overrides: BTreeMap::from([("Use Texture".to_owned(), true)]), ..Default::default() };
    let textured = compile(&examples::foliage(), &NoFunctions, &options).expect("compila");
    assert_eq!(textured.textures.len(), 1);
    assert!(foliage.textures.is_empty());
}

#[test]
fn imports_come_before_every_declaration() {
    // WESL vuole tutti gli `import` in cima al modulo: anche quelli del vertex.
    for graph in [super::examples::foliage(), super::examples::stone()] {
        let compiled = compile_ok(&graph);
        let mut seen_declaration = false;
        for line in compiled.wesl.lines() {
            let line = line.trim_start();
            if line.starts_with("import ") {
                assert!(!seen_declaration, "import dopo una dichiarazione: {line}");
            } else if ["fn ", "struct ", "var<", "@group", "const "].iter().any(|start| line.starts_with(start)) {
                seen_declaration = true;
            }
        }
    }
}

// ----- valori dal vivo -------------------------------------------------------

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
        compile(&graph, &NoFunctions, &live).expect("compila")
    };
    let (a, b) = (build([1.0, 0.0, 0.0], 0.2), build([0.1, 0.6, 0.3], 0.9));
    assert_eq!(a.hash, b.hash, "trascinando un valore lo shader non cambia");
    assert_ne!(instance::uniform_values(&a, &BTreeMap::new()), instance::uniform_values(&b, &BTreeMap::new()));
    assert!(a.params.iter().all(|slot| slot.name.starts_with(super::codegen::INTERNAL_PREFIX)));
    naga_check(&a.validation_wgsl());

    // Con tanti valori gli slot finiscono: gli altri restano nel codice, e i
    // parametri esposti trovano sempre posto.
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
    let compiled = compile(&graph, &NoFunctions, &live).expect("compila");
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
