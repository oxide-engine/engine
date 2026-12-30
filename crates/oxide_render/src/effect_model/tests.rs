use super::codegen::{self, StackKey};
use super::*;

/// Every `.oxfx` of the repository.
const FILES: &[(&str, &str)] = &[
    ("template fire", include_str!("../../../../templates/third_person/Content/effects/fire.oxfx")),
    ("template smoke", include_str!("../../../../templates/third_person/Content/effects/smoke.oxfx")),
    ("template sparks", include_str!("../../../../templates/third_person/Content/effects/sparks.oxfx")),
    ("new effect", include_str!("../../../oxide_editor/assets/new/effect.oxfx")),
    ("live_demo sparks", include_str!("../../../../games/live_demo/Content/effects/sparks.oxfx")),
    ("live_demo burst", include_str!("../../../../games/live_demo/Content/effects/burst.oxfx")),
    ("live_demo riser", include_str!("../../../../games/live_demo/Content/effects/riser.oxfx")),
    ("live_demo swirl", include_str!("../../../../games/live_demo/Content/effects/swirl.oxfx")),
    ("live_demo surface", include_str!("../../../../games/live_demo/Content/effects/surface.oxfx")),
];

#[test]
fn files_of_the_repository_read_and_hold_their_particles() {
    for (name, text) in FILES {
        let def = EffectDef::from_ron(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(def.steady_count() <= def.capacity as f32, "{name}: capacity too small for the steady state");
        assert!(def.renderers().count() > 0, "{name}: draws nothing");
        assert_eq!(EffectDef::from_ron(&def.to_ron()).unwrap(), def, "{name}");
    }
}

#[test]
fn ron_is_short_and_round_trips() {
    let mut def = EffectDef::default();
    def.add_module("light", None);
    def.add_module("gravity", None);
    def.modules[1].set_enabled(false);
    let text = def.to_ron();
    assert!(!text.contains("#!"), "{text}");
    assert!(text.contains("Gravity(") && !text.contains("Gravity(("), "{text}");
    // `enabled` only when off.
    assert_eq!(text.matches("enabled").count(), 1, "{text}");
    assert_eq!(EffectDef::from_ron(&text).unwrap(), def);
    // Missing fields take their defaults.
    let partial = EffectDef::from_ron("(modules: [Drag()])").unwrap();
    assert_eq!(partial.capacity, EffectDef::default().capacity);
    assert_eq!(partial.modules, vec![Module::Drag(Drag::default())]);
    // sRGB colours are read as such and written linear.
    let srgb = EffectDef::from_ron("(modules: [Light(color: Srgba(red: 1.0, green: 0.5, blue: 0.0, alpha: 1.0))])").unwrap();
    let Some(Value::Color(color)) = srgb.get("light.color") else { panic!() };
    assert!((color[1] - 0.214).abs() < 0.01, "{color:?}");
    assert!(srgb.to_ron().contains("LinearRgba"));
}

#[test]
fn every_parameter_of_every_module_reads_and_writes_by_name() {
    let mut def = EffectDef { capacity: 64, modules: Vec::new() };
    for info in MODULE_KINDS {
        def.add_module(info.key, Some(def.modules.len())).unwrap();
        assert!(!info.params.is_empty(), "{}", info.key);
    }
    let before = def.clone();
    for (id, module) in def.module_ids().into_iter().zip(before.modules.iter()) {
        for param in module.info().params {
            let path = format!("{id}.{}", param.name);
            let value = def.get(&path).unwrap_or_else(|| panic!("{path}"));
            assert!(def.set(&path, &value), "{path}");
            assert!(def.param(&path).is_some(), "{path}");
        }
    }
    assert_eq!(def, before);
    assert!(def.set("capacity", &Value::Float(10.0)) && def.capacity == 10);
    assert!(!def.set("gravity.nothing", &Value::Float(1.0)) && !def.set("nothing.rate", &Value::Float(1.0)));
    assert!(!def.set("spawn_rate.rate", &Value::Float(f32::NAN)));
    assert!(def.set("shape.shape", &Value::Text("sphere".into())));
    assert!(!def.set("shape.shape", &Value::Text("torus".into())));
    assert_eq!(def.get("shape.shape"), Some(Value::Text("Sphere".into())));
}

#[test]
fn ids_count_modules_of_the_same_kind() {
    let mut def = EffectDef { capacity: 64, modules: Vec::new() };
    for key in ["gravity", "drag", "gravity", "gravity"] {
        def.add_module(key, Some(def.modules.len()));
    }
    assert_eq!(def.module_ids(), ["gravity", "drag", "gravity_2", "gravity_3"]);
    assert_eq!(def.find("Gravity_3"), Some(3));
    assert!(def.set("gravity_2.acceleration", &Value::Vec3([0.0, 0.0, 1.0])));
    assert_eq!(def.get("gravity_2.acceleration"), Some(Value::Vec3([0.0, 0.0, 1.0])));
    assert_eq!(def.get("gravity.acceleration"), Some(Value::Vec3([0.0, 0.0, -9.81])));
    // A module alone is its first parameter.
    assert_eq!(def.resolve("drag"), Some("drag.amount".into()));
    assert_eq!(def.resolve("capacity"), Some("capacity".into()));
    assert_eq!(def.resolve("vortex"), None);
}

#[test]
fn limits_and_live_numbers() {
    let mut def = EffectDef::from_ron(FILES[0].1).unwrap();
    assert!(def.set("velocity.spread", &Value::Float(500.0)));
    assert_eq!(def.get("velocity.spread"), Some(Value::Float(180.0)));
    assert!(def.set("lifetime", &Value::Vec2([-1.0, 2.0])));
    assert_eq!(def.get("lifetime.seconds"), Some(Value::Vec2([0.01, 2.0])));
    // A number fills a range, a vector and a colour.
    def.set_numbers("spawn_rate", [300.0, 0.0, 0.0, 0.0], 1).unwrap();
    assert_eq!(def.spawn_rate(), 300.0);
    def.set_numbers("velocity.speed", [3.0, 0.0, 0.0, 0.0], 1).unwrap();
    assert_eq!(def.get("velocity.speed"), Some(Value::Vec2([3.0, 3.0])));
    def.set_numbers("gravity.acceleration", [0.0, 0.0, -2.0, 0.0], 3).unwrap();
    assert_eq!(def.get("gravity.acceleration"), Some(Value::Vec3([0.0, 0.0, -2.0])));
    def.set_numbers("color.start", [1.0, 0.5, 0.25, 1.0], 3).unwrap();
    assert_eq!(def.get("color.start"), Some(Value::Color([1.0, 0.5, 0.25, 1.0])));
    def.set_numbers("shape.shape", [1.2, 0.0, 0.0, 0.0], 1).unwrap();
    assert_eq!(def.get("shape.shape"), Some(Value::Text("Sphere".into())));
    def.set_numbers("light.shadows", [1.0, 0.0, 0.0, 0.0], 1).unwrap();
    assert_eq!(def.light().map(|l| l.shadows), Some(true));
    assert!(def.set_numbers("sprite.texture", [1.0; 4], 1).is_err());
    assert!(def.set_numbers("vortex.strength", [1.0; 4], 1).is_err());
}

#[test]
fn the_stack_changes_and_new_modules_go_to_their_stage() {
    let mut def = EffectDef::default();
    let count = def.modules.len();
    let at = def.add_module("gravity", None).unwrap();
    // After the Spawn modules, before the Render ones.
    assert!(def.modules[..at].iter().all(|m| m.info().stage <= Stage::Update));
    assert!(def.modules[at + 1..].iter().all(|m| m.info().stage == Stage::Render));
    let light = def.add_module("light", None).unwrap();
    assert_eq!(light, def.modules.len() - 1);
    assert!(def.add_module("teleport", None).is_none());
    assert!(def.move_module(at, 0) && def.modules[0].info().key == "gravity");
    assert!(def.remove_module(0).is_some() && def.remove_module(100).is_none());
    assert_eq!(def.modules.len(), count + 1);
}

#[test]
fn values_do_not_change_the_shader_the_stack_does() {
    let base = EffectDef::from_ron(FILES[0].1).unwrap();
    let mut values = base.clone();
    values.set("spawn_rate", &Value::Float(1.0));
    values.set("sprite.texture", &Value::Texture("fx/smoke.png".into()));
    values.set("sprite.blend", &Value::Text("Alpha".into()));
    assert_eq!(StackKey::of(&base), StackKey::of(&values));
    assert_eq!(codegen::wesl(&base), codegen::wesl(&values));
    let mut off = base.clone();
    off.modules[7].set_enabled(false);
    assert_ne!(StackKey::of(&base).hash(), StackKey::of(&off).hash());
    let mut moved = base.clone();
    moved.move_module(6, 5);
    assert_ne!(StackKey::of(&base), StackKey::of(&moved));
    // One slot per parameter of each module that is on.
    let slots: usize = off.active().map(|m| m.info().params.len()).sum();
    assert_eq!(codegen::pack(&off).len(), slots);
    assert_eq!(codegen::slot_count(&off), slots);
}

#[test]
fn packing_follows_the_parameter_table() {
    let def = EffectDef::from_ron("(modules: [Drag(amount: 2.0, enabled: false), Velocity(speed: (1.0, 3.0), mode: Outward, direction: (1.0, 0.0, 0.0), spread: 30.0), Sprite(blend: Alpha)])").unwrap();
    let slots = codegen::pack(&def);
    assert_eq!(slots[0], [1.0, 3.0, 0.0, 0.0]);
    assert_eq!(slots[1], [1.0, 0.0, 0.0, 0.0]);
    assert_eq!(slots[2], [1.0, 0.0, 0.0, 0.0]);
    assert_eq!(slots[3], [30.0, 0.0, 0.0, 0.0]);
    // Sprite: no texture, 1 column, …, blend Alpha is choice 1.
    assert_eq!(slots[4][0], 0.0);
    assert_eq!(slots[4 + 5][0], 1.0);
    let renderers = codegen::renderers(&def);
    assert_eq!(renderers.len(), 1);
    assert_eq!((renderers[0].module, renderers[0].ribbon, renderers[0].blend), (2, false, ParticleBlend::Alpha));
}

/// `View` of `bevy_render::view` (the shader imports it).
const VIEW: &str = "
struct ColorGrading {
    balance: mat3x3<f32>,
    saturation: vec3<f32>,
    contrast: vec3<f32>,
    gamma: vec3<f32>,
    gain: vec3<f32>,
    lift: vec3<f32>,
    midtone_range: vec2<f32>,
    exposure: f32,
    hue: f32,
    post_saturation: f32,
}
struct View {
    clip_from_world: mat4x4<f32>,
    unjittered_clip_from_world: mat4x4<f32>,
    world_from_clip: mat4x4<f32>,
    world_from_view: mat4x4<f32>,
    view_from_world: mat4x4<f32>,
    clip_from_view: mat4x4<f32>,
    view_from_clip: mat4x4<f32>,
    world_position: vec3<f32>,
    exposure: f32,
    viewport: vec4<f32>,
    main_pass_viewport: vec4<f32>,
    frustum: array<vec4<f32>, 6>,
    lod_view_world_position: vec3<f32>,
    color_grading: ColorGrading,
    mip_bias: f32,
    frame_count: u32,
};
@group(0) @binding(0) var<uniform> view: View;
";

/// Stands in for `LIT_LIBRARY`, which needs Bevy's light bindings.
const LIGHT: &str = "
fn particle_light(world: vec3<f32>, normal: vec3<f32>, wrap: f32) -> vec3<f32> {
    return vec3(view.exposure) * (normal * 0.5 + 0.5) * wrap;
}
";

/// The WGSL must pass the parser and the validator of naga (the one of wgpu).
fn naga_check(name: &str, def: &EffectDef) {
    let light = if codegen::lit(def) { LIGHT } else { "" };
    let source = format!("{VIEW}{}{light}", codegen::body(def));
    let numbered = || source.lines().enumerate().map(|(i, line)| format!("{:4} {line}\n", i + 1)).collect::<String>();
    let module = match naga::front::wgsl::parse_str(&source) {
        Ok(module) => module,
        Err(error) => panic!("{name}: naga cannot read the shader:\n{}\n{}", error.emit_to_string(&source), numbered()),
    };
    let mut validator = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all());
    if let Err(error) = validator.validate(&module) {
        panic!("{name}: naga refuses the shader: {error:?}\n{}", numbered());
    }
    for r in 0..codegen::renderers(def).len() {
        for entry in [format!("vertex_{r}"), format!("fragment_{r}")] {
            assert!(module.entry_points.iter().any(|e| e.name == entry), "{name}: no {entry}");
        }
    }
    assert!(module.entry_points.iter().any(|e| e.name == "simulate"), "{name}");
}

#[test]
fn every_module_compiles_alone_and_all_together() {
    let empty = EffectDef { capacity: 16, modules: Vec::new() };
    naga_check("empty", &empty);
    let mut all = EffectDef { capacity: 16, modules: Vec::new() };
    for info in MODULE_KINDS {
        let mut alone = empty.clone();
        alone.add_module(info.key, None);
        naga_check(info.key, &alone);
        all.add_module(info.key, Some(all.modules.len()));
        all.add_module(info.key, Some(all.modules.len()));
    }
    naga_check("all twice", &all);
    // Lit renderers: a sprite and a ribbon.
    let mut lit = all.clone();
    for path in ["sprite.lighting", "ribbon_2.lighting"] {
        assert!(lit.set(path, &Value::Text("Lit".into())), "{path}");
    }
    assert!(codegen::lit(&lit) && !codegen::lit(&all));
    assert_ne!(StackKey::of(&lit), StackKey::of(&all));
    naga_check("all twice, lit", &lit);
    for (name, text) in FILES {
        naga_check(name, &EffectDef::from_ron(text).unwrap());
    }
}

#[test]
fn bounds_follow_the_motion() {
    let mut def = EffectDef::from_ron("(modules: [Lifetime(seconds: (1.0, 1.0)), Velocity(speed: (2.0, 2.0), spread: 0.0)])").unwrap();
    let (center, _) = def.bounds();
    assert!((center[2] - 1.0).abs() < 0.05, "{center:?}");
    let up = def.bounds().1;
    def.set("velocity.speed", &Value::Vec2([8.0, 8.0]));
    assert!(def.bounds().1 > up * 2.0);
    def.set("velocity.direction", &Value::Vec3([0.0; 3]));
    assert!(def.bounds().1.is_finite());
    assert!(EffectDef { capacity: 1, modules: Vec::new() }.bounds().1.is_finite());
}

#[test]
fn files_lists_the_content_the_effect_reads() {
    let def = EffectDef::from_ron(r#"(modules: [Sprite(texture: "fx\\smoke.png"), VectorField(field: "fields/swirl.fga"), MeshSurface()])"#).unwrap();
    assert_eq!(def.files(), vec![(AssetHint::Texture, "fx/smoke.png".to_owned()), (AssetHint::VectorField, "fields/swirl.fga".to_owned())]);
    assert_eq!(def.vector_field(), Some("fields/swirl.fga"));
    assert_eq!(def.mesh_surface(), Some(""));
}

#[test]
fn stages_have_keys_and_every_kind_a_unique_key() {
    for stage in Stage::ALL {
        assert_eq!(Stage::from_key(stage.key()), Some(stage));
    }
    let mut keys: Vec<&str> = MODULE_KINDS.iter().map(|info| info.key).collect();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), MODULE_KINDS.len());
    for info in MODULE_KINDS {
        assert_eq!(Module::new(info.key).unwrap().info().key, info.key);
    }
}

/// The light library with stand-ins for what it imports from Bevy (the same
/// names and types as `bevy_pbr` 0.20), through naga.
#[test]
fn the_light_library_compiles() {
    const BEVY: &str = "
struct DirectionalLight {
    color: vec4<f32>,
    direction_to_light: vec3<f32>,
    flags: u32,
    shadow_depth_bias: f32,
    num_cascades: u32,
    depth_texture_base_index: u32,
}
struct Lights {
    directional_lights: array<DirectionalLight, 10>,
    ambient_color: vec4<f32>,
    n_directional_lights: u32,
}
struct ClusteredLight {
    light_custom_data: vec4<f32>,
    color_inverse_square_range: vec4<f32>,
    position_radius: vec4<f32>,
    flags: u32,
}
struct ClusteredLights {
    data: array<ClusteredLight>,
}
struct ClusterableObjectIndexRanges {
    first_point_light_index_offset: u32,
    first_spot_light_index_offset: u32,
    first_rect_light_index_offset: u32,
}
@group(0) @binding(1) var<uniform> lights: Lights;
@group(0) @binding(8) var<storage> clustered_lights: ClusteredLights;
const DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT: u32 = 1u;
const POINT_LIGHT_FLAGS_SPOT_LIGHT_Y_NEGATIVE: u32 = 2u;
fn get_cascade_index(light_id: u32, view_z: f32) -> u32 { return light_id + u32(view_z); }
fn world_to_directional_light_local(light_id: u32, cascade: u32, p: vec4<f32>) -> vec4<f32> { return p; }
fn vsm_is_virtual(depth_bias: f32) -> bool { return depth_bias < 0.0; }
fn vsm_point_shadow(world: vec3<f32>) -> f32 { return world.x; }
fn sample_shadow_map_hardware(light_local: vec2<f32>, depth: f32, array_index: i32) -> f32 { return depth; }
fn clustering_view_fragment_cluster_index(frag: vec2<f32>, view_z: f32, ortho: bool) -> u32 { return u32(frag.x + view_z); }
fn clustering_unpack_clusterable_object_index_ranges(cluster: u32) -> ClusterableObjectIndexRanges {
    return ClusterableObjectIndexRanges(cluster, cluster, cluster);
}
fn clustering_get_clusterable_object_id(index: u32) -> u32 { return index; }
fn getDistanceAttenuation(distance_square: f32, inverse_range_squared: f32) -> f32 { return 1.0 / distance_square; }
";
    let mut def = EffectDef::default();
    assert!(def.set("sprite.lighting", &Value::Text("lit".into())));
    let source = format!("{VIEW}{BEVY}{}{}", codegen::body(&def), codegen::LIT_LIBRARY.replace("clustering::", "clustering_"));
    let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}"));
    // The real shader imports Bevy's bindings instead of declaring `view`.
    let wesl = codegen::wesl(&def);
    assert!(wesl.contains("mesh_view_bindings::{view, lights, clustered_lights}") && !wesl.contains("var<uniform> view"));
    assert!(codegen::wesl(&EffectDef::default()).contains("var<uniform> view: View"));
}
