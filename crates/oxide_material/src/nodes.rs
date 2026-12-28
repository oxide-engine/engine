//! The node library.
//!
//! Each node type has a [`NodeDef`]: pins, properties, and how it becomes WGSL.
//! Simple nodes have one expression per output (`"({a} + {b})"`: the names
//! in braces are the input pins already converted, `{T}` is the dynamic type
//! of the node); the others a function ([`CustomEmit`]).

use crate::codegen::{NodeCtx, Out, R, Stage};
use crate::types::{self, PinType, Value};
use std::sync::LazyLock;

pub const MATERIAL_OUTPUT: &str = "material_output";
/// What a material writes in the virtual texture of the ground.
pub const VIRTUAL_TEXTURE_OUTPUT: &str = "runtime_virtual_texture_output";
pub const FUNCTION_INPUT: &str = "function_input";
pub const FUNCTION_OUTPUT: &str = "function_output";
pub const FUNCTION_CALL: &str = "function_call";
pub const REROUTE: &str = "reroute";

/// The declared type of a pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinKind {
    Fixed(PinType),
    /// Numeric, as wide as the widest of the node's dynamic inputs
    /// (a scalar connected together with a `vec3` becomes `vec3`).
    Dynamic,
    /// Any type, decided by what is connected (reroute, functions).
    Any,
}

/// What an unconnected input is worth.
#[derive(Clone, Debug, PartialEq)]
pub enum PinDefault {
    Value(Value),
    /// The UVs of the first channel.
    Uv0,
    WorldPosition,
    WorldNormal,
    /// The seconds since start.
    Time,
    /// Must be connected: without a link it is an error.
    Required,
    /// Optional: the node can do without it (texture chosen in the properties).
    Optional,
}

#[derive(Clone, Debug)]
pub struct PinDef {
    pub name: String,
    pub label: String,
    pub kind: PinKind,
    pub default: PinDefault,
}

#[derive(Clone, Debug)]
pub struct OutDef {
    pub name: String,
    pub label: String,
    pub kind: PinKind,
    /// The WGSL expression (template nodes).
    pub expr: &'static str,
}

/// How the editor shows a property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropKind {
    /// A value of the type of the default.
    Value,
    /// A choice among `choices`.
    Choice,
    Text,
    /// Path of a Content texture.
    Texture,
    /// Path of a material function (`.oxmatfn`).
    Function,
    /// The colour stops of a ramp ([`Value::Ramp`]).
    Ramp,
}

#[derive(Clone, Debug)]
pub struct PropDef {
    pub name: &'static str,
    pub label: &'static str,
    pub default: Value,
    pub kind: PropKind,
    pub choices: &'static [&'static str],
}

pub type CustomEmit = fn(&mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>>;

pub struct NodeDef {
    pub kind: &'static str,
    pub title: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    /// Other words with which the editor search finds the node.
    pub keywords: &'static str,
    pub inputs: Vec<PinDef>,
    pub outputs: Vec<OutDef>,
    pub props: Vec<PropDef>,
    /// The node declares an exposed parameter of this type (property `name`).
    pub parameter: Option<PinType>,
    /// Static parameter: changing it recompiles the shader.
    pub static_parameter: bool,
    /// Uses derivatives or screen data: not valid for World Position Offset.
    pub fragment_only: bool,
    /// Functions of [`crate::wgsl_lib`] to include (template nodes).
    pub helpers: &'static [&'static str],
    pub custom: Option<CustomEmit>,
    /// Does not appear in the "add node" menu of the materials.
    pub hidden: bool,
}

/// The categories, in the order of the editor menu.
pub const CATEGORIES: &[&str] =
    &["Constants", "Parameters", "Math", "Vector", "Coordinates", "Texture", "Procedural", "Time", "Noise", "Surface", "Weather", "Logic", "Functions", "Utility"];

/// The output of the procedural textures that plugs into the Texture pin of a
/// Texture Sample or a Normal Map: the pattern is computed at their UVs.
pub const PROCEDURAL_TEXTURE_PIN: &str = "texture";

pub fn all() -> &'static [NodeDef] {
    &LIBRARY
}

pub fn find(kind: &str) -> Option<&'static NodeDef> {
    LIBRARY.iter().find(|def| def.kind == kind)
}

/// "world_position" → "World Position".
pub fn label_of(name: &str) -> String {
    name.split('_')
        .map(|word| match word {
            "uv" => "UV".to_owned(),
            "rgb" => "RGB".to_owned(),
            "rgba" => "RGBA".to_owned(),
            "xyz" => "XYZ".to_owned(),
            "xy" => "XY".to_owned(),
            "xyzw" => "XYZW".to_owned(),
            _ => {
                let mut chars = word.chars();
                chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// Constructors

use PinKind::{Any, Dynamic as D};
const F: PinKind = PinKind::Fixed(PinType::Float);
const V2: PinKind = PinKind::Fixed(PinType::Vec2);
const V3: PinKind = PinKind::Fixed(PinType::Vec3);
const V4: PinKind = PinKind::Fixed(PinType::Vec4);
const COL: PinKind = PinKind::Fixed(PinType::Color);
const B: PinKind = PinKind::Fixed(PinType::Bool);
const TEX: PinKind = PinKind::Fixed(PinType::Texture2d);
const SAMP: PinKind = PinKind::Fixed(PinType::Sampler);

fn f(x: f32) -> PinDefault {
    PinDefault::Value(Value::Float(x))
}
fn v2(x: f32, y: f32) -> PinDefault {
    PinDefault::Value(Value::Vec2([x, y]))
}
fn v3(x: f32, y: f32, z: f32) -> PinDefault {
    PinDefault::Value(Value::Vec3([x, y, z]))
}

fn node(kind: &'static str, title: &'static str, category: &'static str, description: &'static str) -> NodeDef {
    NodeDef {
        kind,
        title,
        category,
        description,
        keywords: "",
        inputs: Vec::new(),
        outputs: Vec::new(),
        props: Vec::new(),
        parameter: None,
        static_parameter: false,
        fragment_only: false,
        helpers: &[],
        custom: None,
        hidden: false,
    }
}

impl NodeDef {
    fn i(mut self, name: &str, kind: PinKind, default: PinDefault) -> Self {
        self.inputs.push(PinDef { name: name.to_owned(), label: label_of(name), kind, default });
        self
    }
    fn o(mut self, name: &str, kind: PinKind, expr: &'static str) -> Self {
        self.outputs.push(OutDef { name: name.to_owned(), label: label_of(name), kind, expr });
        self
    }
    fn p(mut self, name: &'static str, label: &'static str, default: Value) -> Self {
        let kind = match &default {
            Value::Text(_) => PropKind::Text,
            Value::Texture(_) => PropKind::Texture,
            Value::Ramp(_) => PropKind::Ramp,
            _ => PropKind::Value,
        };
        self.props.push(PropDef { name, label, default, kind, choices: &[] });
        self
    }
    fn choice(mut self, name: &'static str, label: &'static str, choices: &'static [&'static str]) -> Self {
        self.props.push(PropDef { name, label, default: Value::Text(choices[0].to_owned()), kind: PropKind::Choice, choices });
        self
    }
    fn function_prop(mut self) -> Self {
        self.props.push(PropDef {
            name: "function",
            label: "Function",
            default: Value::Text(String::new()),
            kind: PropKind::Function,
            choices: &[],
        });
        self
    }
    fn kw(mut self, keywords: &'static str) -> Self {
        self.keywords = keywords;
        self
    }
    fn helpers(mut self, helpers: &'static [&'static str]) -> Self {
        self.helpers = helpers;
        self
    }
    fn frag(mut self) -> Self {
        self.fragment_only = true;
        self
    }
    fn custom(mut self, emit: CustomEmit) -> Self {
        self.custom = Some(emit);
        self
    }
    fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }
    /// The common properties of the exposed parameters.
    fn param(mut self, ty: PinType, default: Value) -> Self {
        self.parameter = Some(ty);
        self.p("name", "Name", Value::Text("Param".to_owned())).p("group", "Group", Value::Text(String::new())).p("default", "Default", default)
    }
}

/// Node with one input and one output of the same dynamic type.
fn unary(kind: &'static str, title: &'static str, description: &'static str, expr: &'static str) -> NodeDef {
    node(kind, title, "Math", description).i("value", D, f(0.0)).o("out", D, expr)
}

/// Node with two inputs and one output of the same dynamic type.
fn binary(kind: &'static str, title: &'static str, description: &'static str, b_default: f32, expr: &'static str) -> NodeDef {
    node(kind, title, "Math", description).i("a", D, f(0.0)).i("b", D, f(b_default)).o("out", D, expr)
}

/// A procedural texture: the position (UVs, or a 3D point such as World
/// Position) and the scale first; the outputs Color, Value and the Texture to
/// plug into a Texture Sample. Each one adds its own inputs after these.
fn procedural(kind: &'static str, title: &'static str, description: &'static str) -> NodeDef {
    node(kind, title, "Procedural", description)
        .i("uv", D, PinDefault::Uv0)
        .i("scale", F, f(5.0))
        .o("color", COL, "")
        .o("value", F, "")
        .custom(emit_procedural)
}

/// `true` for the procedural textures.
pub fn is_procedural(kind: &str) -> bool {
    find(kind).is_some_and(|def| def.category == "Procedural")
}

const WRAP_CHOICES: &[&str] = &["Repeat", "Clamp"];
const SPACES: &[&str] = &["Tangent", "World", "Local", "View"];
const COMPARE_OPS: &[&str] = &[">", ">=", "<", "<=", "==", "!="];
const INPUT_TYPES: &[&str] = &["Float", "Vector 2", "Vector 3", "Vector 4", "Color", "Bool", "Texture 2D"];

/// The type chosen in a Function Input.
pub fn input_type_of(choice: &str) -> PinType {
    PinType::ALL.into_iter().find(|ty| ty.label() == choice).unwrap_or(PinType::Float)
}

static LIBRARY: LazyLock<Vec<NodeDef>> = LazyLock::new(|| {
    vec![
        // ----- Output and functions ---------------------------------------
        node(MATERIAL_OUTPUT, "Material Output", "Utility", "The result of the material: every pin is a PBR property of the surface.")
            .i("base_color", V3, v3(0.8, 0.8, 0.8))
            .i("metallic", F, f(0.0))
            .i("roughness", F, f(0.5))
            .i("specular", F, f(0.5))
            .i("emissive", V3, v3(0.0, 0.0, 0.0))
            .i("normal", V3, v3(0.0, 0.0, 1.0))
            .i("ambient_occlusion", F, f(1.0))
            .i("opacity", F, f(1.0))
            .i("opacity_mask", F, f(1.0))
            .i("transmission", F, f(0.0))
            // 1 air, 1.33 water, 1.5 glass, 2.42 diamond.
            .i("ior", F, f(1.5))
            // Metres of material the light goes through; 0: the size of the mesh.
            .i("thickness", F, f(0.0))
            // Two-sided light transmission through thin foliage (0 = off, up to 1).
            .i("subsurface", F, f(0.0))
            .i("world_position_offset", V3, v3(0.0, 0.0, 0.0))
            .i("displacement", F, f(0.5))
            .custom(emit_material_output)
            .hidden(),
        node(FUNCTION_INPUT, "Function Input", "Functions", "An input of the material function. Unconnected callers get the default.")
            .p("name", "Name", Value::Text("In".to_owned()))
            .choice("type", "Type", INPUT_TYPES)
            .p("default", "Default", Value::Vec4([0.0; 4]))
            .p("texture", "Default Texture", Value::Texture(String::new()))
            .o("out", Any, "")
            .hidden(),
        node(FUNCTION_OUTPUT, "Function Output", "Functions", "An output of the material function.")
            .p("name", "Name", Value::Text("Out".to_owned()))
            .i("value", Any, PinDefault::Required)
            .hidden(),
        node(FUNCTION_CALL, "Material Function", "Functions", "Calls a material function (.oxmatfn): its inputs and outputs become the pins of this node.")
            .function_prop()
            .kw("call subgraph"),
        node(REROUTE, "Reroute", "Utility", "A pass-through point to tidy up wires.")
            .i("in", Any, PinDefault::Required)
            .o("out", Any, "")
            .custom(emit_reroute),
        // ----- Constants --------------------------------------------------
        node("constant", "Constant", "Constants", "A scalar value.").p("value", "Value", Value::Float(0.0)).o("out", F, "").custom(emit_constant).kw("float scalar number 1"),
        node("constant2", "Constant 2", "Constants", "A two-component vector.").p("value", "Value", Value::Vec2([0.0; 2])).o("out", V2, "").custom(emit_constant).kw("vector2 vec2 2"),
        node("constant3", "Constant 3", "Constants", "A three-component vector.").p("value", "Value", Value::Vec3([0.0; 3])).o("out", V3, "").custom(emit_constant).kw("vector3 vec3 3"),
        node("constant4", "Constant 4", "Constants", "A four-component vector.").p("value", "Value", Value::Vec4([0.0; 4])).o("out", V4, "").custom(emit_constant).kw("vector4 vec4 4"),
        node("color", "Color", "Constants", "A constant color (linear RGBA).")
            .p("value", "Color", Value::Color([1.0, 1.0, 1.0, 1.0]))
            .o("rgba", COL, "")
            .o("rgb", V3, "")
            .o("a", F, "")
            .custom(emit_color_constant)
            .kw("rgb tint"),
        node("bool_constant", "Bool", "Constants", "A constant true/false.").p("value", "Value", Value::Bool(false)).o("out", B, "").custom(emit_constant).kw("boolean true false"),
        node("texture_object", "Texture Object", "Constants", "A texture of the Content, to feed samplers and material functions.")
            .p("texture", "Texture", Value::Texture(String::new()))
            .o("texture", TEX, "")
            .custom(emit_texture_object),
        node("sampler", "Sampler", "Constants", "How a texture is read outside 0..1: repeated or clamped to the edge.")
            .choice("wrap", "Wrap", WRAP_CHOICES)
            .o("sampler", SAMP, "")
            .custom(emit_sampler),
        // ----- Parameters -------------------------------------------------
        node("scalar_parameter", "Scalar Parameter", "Parameters", "An exposed scalar: material instances can override it and the game can change it at runtime.")
            .param(PinType::Float, Value::Float(0.0))
            .p("min", "Slider Min", Value::Float(0.0))
            .p("max", "Slider Max", Value::Float(1.0))
            .o("out", F, "")
            .custom(emit_parameter)
            .kw("float exposed"),
        node("vector2_parameter", "Vector 2 Parameter", "Parameters", "An exposed two-component vector.")
            .param(PinType::Vec2, Value::Vec2([0.0; 2]))
            .o("out", V2, "")
            .custom(emit_parameter),
        node("vector3_parameter", "Vector 3 Parameter", "Parameters", "An exposed three-component vector.")
            .param(PinType::Vec3, Value::Vec3([0.0; 3]))
            .o("out", V3, "")
            .custom(emit_parameter),
        node("vector_parameter", "Vector Parameter", "Parameters", "An exposed four-component vector.")
            .param(PinType::Vec4, Value::Vec4([0.0; 4]))
            .o("out", V4, "")
            .custom(emit_parameter)
            .kw("vector4"),
        node("color_parameter", "Color Parameter", "Parameters", "An exposed color (linear RGBA).")
            .param(PinType::Color, Value::Color([1.0, 1.0, 1.0, 1.0]))
            .o("rgba", COL, "")
            .o("rgb", V3, "")
            .o("a", F, "")
            .custom(emit_color_parameter)
            .kw("tint"),
        node("bool_parameter", "Bool Parameter", "Parameters", "An exposed true/false that can change at runtime (both branches stay in the shader).")
            .param(PinType::Bool, Value::Bool(false))
            .o("out", B, "")
            .custom(emit_parameter),
        node("texture_parameter", "Texture Parameter", "Parameters", "An exposed texture: connect it to a Texture Sample.")
            .param(PinType::Texture2d, Value::Texture(String::new()))
            .o("texture", TEX, "")
            .custom(emit_texture_parameter),
        {
            let mut def = node("static_switch_parameter", "Static Switch Parameter", "Parameters", "Chooses one of two branches when the shader is compiled: the other one costs nothing. Instances that flip it get their own shader.")
                .param(PinType::Bool, Value::Bool(false))
                .i("true", D, f(1.0))
                .i("false", D, f(0.0))
                .o("out", D, "")
                .custom(emit_static_switch)
                .kw("branch compile time");
            def.static_parameter = true;
            def
        },
        // ----- Math -------------------------------------------------------
        binary("add", "Add", "A + B.", 0.0, "({a} + {b})").kw("+ sum plus"),
        binary("subtract", "Subtract", "A − B.", 0.0, "({a} - {b})").kw("- minus"),
        node("multiply", "Multiply", "Math", "A × B.").i("a", D, f(1.0)).i("b", D, f(1.0)).o("out", D, "({a} * {b})").kw("* times"),
        node("divide", "Divide", "Math", "A ÷ B.").i("a", D, f(1.0)).i("b", D, f(1.0)).o("out", D, "({a} / {b})").kw("/"),
        node("lerp", "Lerp", "Math", "Linear interpolation: A at Alpha 0, B at Alpha 1.")
            .i("a", D, f(0.0))
            .i("b", D, f(1.0))
            .i("alpha", D, f(0.5))
            .o("out", D, "mix({a}, {b}, {alpha})")
            .kw("mix blend interpolate"),
        node("clamp", "Clamp", "Math", "Limits Value between Min and Max.")
            .i("value", D, f(0.0))
            .i("min", D, f(0.0))
            .i("max", D, f(1.0))
            .o("out", D, "clamp({value}, {min}, {max})"),
        unary("saturate", "Saturate", "Clamps between 0 and 1.", "saturate({value})").kw("clamp01"),
        node("power", "Power", "Math", "Base raised to Exponent (the base is clamped to zero).")
            .i("base", D, f(0.0))
            .i("exponent", D, f(2.0))
            .o("out", D, "pow(max({base}, {T}(0.0)), {exponent})")
            .kw("pow exp"),
        unary("abs", "Abs", "Absolute value.", "abs({value})"),
        unary("sign", "Sign", "−1, 0 or 1.", "sign({value})"),
        unary("floor", "Floor", "Rounds down.", "floor({value})"),
        unary("ceil", "Ceil", "Rounds up.", "ceil({value})"),
        unary("round", "Round", "Rounds to the nearest integer.", "round({value})"),
        unary("frac", "Frac", "The fractional part.", "fract({value})").kw("fract fraction"),
        unary("sqrt", "Square Root", "Square root (negative values give 0).", "sqrt(max({value}, {T}(0.0)))"),
        unary("exp", "Exp", "e raised to Value.", "exp({value})"),
        unary("log", "Log", "Natural logarithm.", "log(max({value}, {T}(0.000001)))").kw("ln"),
        unary("sine", "Sine", "Sine (radians).", "sin({value})").kw("sin wave"),
        unary("cosine", "Cosine", "Cosine (radians).", "cos({value})").kw("cos wave"),
        unary("tangent_fn", "Tan", "Tangent (radians).", "tan({value})"),
        unary("negate", "Negate", "−Value.", "(-{value})"),
        unary("one_minus", "One Minus", "1 − Value.", "({T}(1.0) - {value})").kw("1-x invert oneminus"),
        binary("min", "Min", "The smaller of A and B.", 0.0, "min({a}, {b})"),
        binary("max", "Max", "The larger of A and B.", 0.0, "max({a}, {b})"),
        binary("modulo", "Modulo", "The remainder of A ÷ B (always positive for a positive B).", 1.0, "({a} - {b} * floor({a} / {b}))").kw("fmod mod %"),
        node("step", "Step", "Math", "0 below Edge, 1 from Edge up.").i("edge", D, f(0.5)).i("value", D, f(0.0)).o("out", D, "step({edge}, {value})"),
        node("smooth_ramp", "Smooth Ramp", "Math", "A colour ramp, as in Blender: Value (0..1) picks a colour along the gradient. Add, move, colour and delete the stops in Details; Ease between two stops is Smooth Step.")
            .p("stops", "Ramp", Value::Ramp(types::default_ramp()))
            .choice("interpolation", "Interpolation", types::RAMP_MODES)
            .i("value", F, f(0.5))
            .o("color", COL, "")
            .o("alpha", F, "")
            .o("gray", F, "")
            .custom(emit_smooth_ramp)
            .kw("smoothstep smooth step color colour ramp gradient map curve remap"),
        node("remap", "Remap", "Math", "Maps Value from one range to another.")
            .i("value", D, f(0.0))
            .i("in_min", D, f(0.0))
            .i("in_max", D, f(1.0))
            .i("out_min", D, f(0.0))
            .i("out_max", D, f(1.0))
            .o("out", D, "({out_min} + ({value} - {in_min}) * ({out_max} - {out_min}) / ({in_max} - {in_min}))")
            .kw("range map"),
        node("dot", "Dot", "Math", "Dot product.").i("a", D, v3(0.0, 0.0, 1.0)).i("b", D, v3(0.0, 0.0, 1.0)).o("out", F, "").custom(emit_dot).kw("dot product"),
        node("cross", "Cross", "Math", "Cross product.").i("a", V3, v3(1.0, 0.0, 0.0)).i("b", V3, v3(0.0, 1.0, 0.0)).o("out", V3, "cross({a}, {b})").kw("cross product"),
        node("normalize", "Normalize", "Math", "The vector with length 1.").i("value", D, v3(0.0, 0.0, 1.0)).o("out", D, "").custom(emit_normalize),
        node("length", "Length", "Math", "The length of the vector.").i("value", D, v3(0.0, 0.0, 0.0)).o("out", F, "").custom(emit_length).kw("magnitude"),
        node("distance", "Distance", "Math", "The distance between two points.").i("a", D, v3(0.0, 0.0, 0.0)).i("b", D, v3(0.0, 0.0, 0.0)).o("out", F, "").custom(emit_distance),
        node("reflect", "Reflect", "Math", "Reflects Direction around Normal.")
            .i("direction", V3, v3(0.0, 0.0, -1.0))
            .i("normal", V3, PinDefault::WorldNormal)
            .o("out", V3, "reflect({direction}, normalize({normal}))"),
        node("desaturate", "Desaturate", "Math", "Fades a color towards its luminance.")
            .i("color", V3, v3(1.0, 1.0, 1.0))
            .i("amount", F, f(1.0))
            .o("out", V3, "mix({color}, vec3<f32>(dot({color}, vec3<f32>(0.2126, 0.7152, 0.0722))), {amount})")
            .kw("grayscale luminance"),
        // ----- Logic ------------------------------------------------------
        node("compare", "Compare", "Logic", "Compares two scalars.")
            .choice("op", "Operator", COMPARE_OPS)
            .i("a", F, f(0.0))
            .i("b", F, f(0.0))
            .o("out", B, "")
            .custom(emit_compare)
            .kw("greater less equal if"),
        node("select", "Select", "Logic", "True when Condition holds, otherwise False (both sides are evaluated).")
            .i("condition", B, PinDefault::Value(Value::Bool(true)))
            .i("true", D, f(1.0))
            .i("false", D, f(0.0))
            .o("out", D, "select({false}, {true}, {condition})")
            .kw("if branch switch"),
        node("and", "And", "Logic", "True when both are true.").i("a", B, PinDefault::Value(Value::Bool(true))).i("b", B, PinDefault::Value(Value::Bool(true))).o("out", B, "({a} && {b})"),
        node("or", "Or", "Logic", "True when at least one is true.").i("a", B, PinDefault::Value(Value::Bool(false))).i("b", B, PinDefault::Value(Value::Bool(false))).o("out", B, "({a} || {b})"),
        node("not", "Not", "Logic", "Inverts a bool.").i("value", B, PinDefault::Value(Value::Bool(false))).o("out", B, "(!{value})"),
        // ----- Vectors ----------------------------------------------------
        node("split", "Split", "Vector", "The components of a vector (missing ones are 0).")
            .i("value", D, PinDefault::Value(Value::Vec4([0.0; 4])))
            .o("x", F, "")
            .o("y", F, "")
            .o("z", F, "")
            .o("w", F, "")
            .custom(emit_split)
            .kw("break components"),
        node("combine", "Combine", "Vector", "Builds a vector from scalars.")
            .i("x", F, f(0.0))
            .i("y", F, f(0.0))
            .i("z", F, f(0.0))
            .i("w", F, f(1.0))
            .o("xyzw", V4, "vec4<f32>({x}, {y}, {z}, {w})")
            .o("xyz", V3, "vec3<f32>({x}, {y}, {z})")
            .o("xy", V2, "vec2<f32>({x}, {y})")
            .kw("make vector compose"),
        node("swizzle", "Swizzle", "Vector", "Reorders or repeats components: the mask is up to four of x y z w (or r g b a).")
            .p("mask", "Mask", Value::Text("xyz".to_owned()))
            .i("value", D, PinDefault::Value(Value::Vec4([0.0; 4])))
            .o("out", Any, "")
            .custom(emit_swizzle),
        node("append", "Append", "Vector", "Joins two values into a wider vector (A's components, then B's).")
            .i("a", D, f(0.0))
            .i("b", D, f(0.0))
            .o("out", Any, "")
            .custom(emit_append),
        node("component_mask", "Component Mask", "Vector", "Keeps only the chosen channels.")
            .p("r", "R", Value::Bool(true))
            .p("g", "G", Value::Bool(true))
            .p("b", "B", Value::Bool(false))
            .p("a", "A", Value::Bool(false))
            .i("value", D, PinDefault::Value(Value::Vec4([0.0; 4])))
            .o("out", Any, "")
            .custom(emit_component_mask)
            .kw("mask channels"),
        // ----- Coordinates ------------------------------------------------
        node("tex_coord", "Texture Coordinate", "Coordinates", "The UVs of the mesh, with tiling and offset.")
            .choice("channel", "Channel", &["UV 0", "UV 1"])
            .i("tiling", V2, v2(1.0, 1.0))
            .i("offset", V2, v2(0.0, 0.0))
            .o("uv", V2, "")
            .custom(emit_tex_coord)
            .kw("uv texcoord"),
        node("world_position", "World Position", "Coordinates", "The position of the surface in the world, in meters: X forward, Y right, Z up.").o("out", V3, "in.world_position").kw("absolute"),
        node("object_position", "Object Position", "Coordinates", "The origin of the mesh in the world.").o("out", V3, "in.object_position").kw("pivot actor"),
        node("local_position", "Local Position", "Coordinates", "The position of the surface in the space of the mesh: X forward, Y right, Z up.").o("out", V3, "in.local_position").kw("object space"),
        node("view_position", "View Position", "Coordinates", "The position of the surface in the space of the camera: X right, Y up, -Z in front.")
            .o("out", V3, "(in.view_from_world * vec4<f32>(in.world_position, 1.0)).xyz")
            .kw("camera space"),
        node("camera_position", "Camera Position", "Coordinates", "The position of the camera in the world.").o("out", V3, "in.camera_position").kw("eye"),
        node("camera_vector", "Camera Vector", "Coordinates", "The direction from the surface to the camera.").o("out", V3, "in.view_dir").kw("view direction eye"),
        node("vertex_normal", "Vertex Normal", "Coordinates", "The normal of the mesh in the world (before normal mapping).").o("out", V3, "in.world_normal").kw("world normal"),
        node("vertex_tangent", "Vertex Tangent", "Coordinates", "The tangent of the mesh in the world (zero when the mesh has none).").o("out", V3, "in.world_tangent.xyz"),
        node("vertex_color", "Vertex Color", "Coordinates", "The color painted on the vertices (white when the mesh has none).")
            .o("rgba", COL, "in.vertex_color")
            .o("rgb", V3, "in.vertex_color.rgb")
            .o("r", F, "in.vertex_color.r")
            .o("g", F, "in.vertex_color.g")
            .o("b", F, "in.vertex_color.b")
            .o("a", F, "in.vertex_color.a"),
        node("screen_position", "Screen Position", "Coordinates", "Where the pixel is on screen: 0..1 UVs and pixel coordinates.")
            .o("uv", V2, "in.screen_uv")
            .o("pixel", V2, "in.frag_coord.xy")
            .frag()
            .kw("screen uv viewport"),
        node("pixel_depth", "Pixel Depth", "Coordinates", "The distance of the surface from the camera plane, in meters.").o("out", F, "in.pixel_depth").frag(),
        node("scene_depth", "Scene Depth", "Coordinates", "The depth of the opaque scene behind the pixel, in meters (translucent materials; needs the depth prepass).")
            .o("out", F, "in.scene_depth")
            .frag(),
        node("depth_fade", "Depth Fade", "Coordinates", "0 where the surface touches the opaque scene, 1 at Distance from it: soft edges for water and glass.")
            .i("distance", F, f(1.0))
            .o("out", F, "saturate((in.scene_depth - in.pixel_depth) / max({distance}, 0.0001))")
            .frag()
            .kw("soft intersection"),
        node("transform_vector", "Transform Vector", "Coordinates", "Moves a direction from one space to another.")
            .choice("from", "From", SPACES)
            .choice("to", "To", &["World", "Tangent", "Local", "View"])
            .i("value", V3, v3(0.0, 0.0, 1.0))
            .o("out", V3, "")
            .custom(emit_transform_vector)
            .kw("space tangent world"),
        // ----- Texture ----------------------------------------------------
        node("texture_sample", "Texture Sample", "Texture", "Reads a texture at the given UVs.")
            .p("texture", "Texture", Value::Texture(String::new()))
            .choice("wrap", "Wrap", WRAP_CHOICES)
            .i("texture", TEX, PinDefault::Optional)
            .i("uv", V2, PinDefault::Uv0)
            .i("sampler", SAMP, PinDefault::Optional)
            .o("rgba", COL, "")
            .o("rgb", V3, "")
            .o("r", F, "")
            .o("g", F, "")
            .o("b", F, "")
            .o("a", F, "")
            .custom(emit_texture_sample)
            .kw("image sample 2d"),
        node("normal_map", "Normal Map", "Texture", "Reads a normal map and gives the tangent-space normal for Material Output.")
            .p("texture", "Texture", Value::Texture(String::new()))
            .choice("wrap", "Wrap", WRAP_CHOICES)
            .i("texture", TEX, PinDefault::Optional)
            .i("uv", V2, PinDefault::Uv0)
            .i("strength", F, f(1.0))
            .o("normal", V3, "")
            .custom(emit_normal_map)
            .kw("bump"),
        node("triplanar", "Triplanar", "Texture", "Projects a texture along the three world axes: no UVs needed. On walls the picture stands upright.")
            .p("texture", "Texture", Value::Texture(String::new()))
            .i("texture", TEX, PinDefault::Optional)
            .i("position", V3, PinDefault::WorldPosition)
            .i("normal", V3, PinDefault::WorldNormal)
            .i("scale", F, f(1.0))
            .i("sharpness", F, f(4.0))
            .o("rgba", COL, "")
            .o("rgb", V3, "")
            .o("r", F, "")
            .o("a", F, "")
            .custom(emit_triplanar)
            .frag()
            .kw("world aligned projection"),
        node("triplanar_normal", "Triplanar Normal", "Texture", "A normal map projected along the three world axes, as a tangent-space normal.")
            .p("texture", "Texture", Value::Texture(String::new()))
            .i("texture", TEX, PinDefault::Optional)
            .i("position", V3, PinDefault::WorldPosition)
            .i("normal", V3, PinDefault::WorldNormal)
            .i("scale", F, f(1.0))
            .i("sharpness", F, f(4.0))
            .i("strength", F, f(1.0))
            .o("normal", V3, "")
            .custom(emit_triplanar_normal)
            .frag()
            .kw("world aligned bump"),
        node("panner", "Panner", "Texture", "Scrolls UVs over time.")
            .i("uv", V2, PinDefault::Uv0)
            .i("speed", V2, v2(0.1, 0.0))
            .i("time", F, PinDefault::Time)
            .o("uv", V2, "({uv} + {speed} * {time})")
            .kw("scroll move"),
        node("rotator", "Rotator", "Texture", "Rotates UVs around a center over time (Speed in radians per second).")
            .i("uv", V2, PinDefault::Uv0)
            .i("center", V2, v2(0.5, 0.5))
            .i("speed", F, f(1.0))
            .i("time", F, PinDefault::Time)
            .o("uv", V2, "oxmat_rotate_uv({uv}, {center}, {speed} * {time})")
            .helpers(&["rotate_uv"])
            .kw("spin rotate"),
        node("flipbook", "Flipbook", "Texture", "The UVs of one frame of a sprite sheet, advancing over time.")
            .i("uv", V2, PinDefault::Uv0)
            .i("columns", F, f(4.0))
            .i("rows", F, f(4.0))
            .i("fps", F, f(8.0))
            .i("time", F, PinDefault::Time)
            .o("uv", V2, "oxmat_flipbook({uv}, {columns}, {rows}, floor({time} * {fps}))")
            .helpers(&["flipbook"])
            .kw("sprite sheet subuv animation"),
        node("parallax", "Parallax", "Texture", "Shifts UVs along the view by a height (0..1) to fake depth: one step, cheap.")
            .i("uv", V2, PinDefault::Uv0)
            .i("height", F, f(0.5))
            .i("scale", F, f(0.05))
            .o("uv", V2, "oxmat_parallax(in, {uv}, {height}, {scale})")
            .helpers(&["parallax"])
            .frag()
            .kw("bump offset height"),
        node(
            "parallax_occlusion",
            "Parallax Occlusion",
            "Texture",
            "Marches the view ray through a height texture and gives the UVs it really hits: deep bricks and stones on a flat surface, \
             hiding each other as you move (the silhouette stays flat). Height Scale is the depth of the relief in UVs; Reference Plane \
             is the height that sits on the mesh (1: everything goes in). Occlusion blends the last two steps, Relief refines them.",
        )
        .p("texture", "Height Texture", Value::Texture(String::new()))
        .choice("channel", "Channel", &["R", "G", "B", "A"])
        .choice("method", "Method", &["Occlusion", "Relief"])
        .choice("wrap", "Wrap", WRAP_CHOICES)
        .i("texture", TEX, PinDefault::Optional)
        .i("uv", V2, PinDefault::Uv0)
        .i("height_scale", F, f(0.05))
        .i("reference_plane", F, f(1.0))
        .i("min_steps", F, f(8.0))
        .i("max_steps", F, f(32.0))
        .i("relief_steps", F, f(5.0))
        .o("uv", V2, "")
        .o("height", F, "")
        .o("depth_offset", F, "")
        .custom(emit_parallax_occlusion)
        .frag()
        .kw("pom relief steep parallax mapping bump offset height depth displacement"),
        // ----- Procedural textures ---------------------------------------
        procedural("noise_texture", "Noise Texture", "Fractal noise computed in the shader, no texture asset needed: Perlin, Simplex or Value, with Detail octaves. Plug Texture into a Texture Sample or use Color and Value directly.")
            .choice("noise", "Noise", &["Perlin", "Simplex", "Value"])
            .i("detail", F, f(4.0))
            .i("roughness", F, f(0.5))
            .i("lacunarity", F, f(2.0))
            .i("distortion", F, f(0.0))
            .i("seed", F, f(0.0))
            .i("color_a", COL, PinDefault::Value(Value::Color([0.0, 0.0, 0.0, 1.0])))
            .i("color_b", COL, PinDefault::Value(Value::Color([1.0, 1.0, 1.0, 1.0])))
            .kw("perlin simplex value fbm fractal clouds random generator procedural").o(PROCEDURAL_TEXTURE_PIN, TEX, ""),
        procedural("voronoi_texture", "Voronoi Texture", "Cells computed in the shader: distance to the nearest point, distance to the cell edges, or a random value per cell.")
            .choice("feature", "Feature", &["Distance", "Edges", "Cells"])
            .i("randomness", F, f(1.0))
            .i("distortion", F, f(0.0))
            .i("seed", F, f(0.0))
            .i("color_a", COL, PinDefault::Value(Value::Color([0.0, 0.0, 0.0, 1.0])))
            .i("color_b", COL, PinDefault::Value(Value::Color([1.0, 1.0, 1.0, 1.0])))
            .o("cell", F, "")
            .kw("worley cellular cells crackle stone tiles generator procedural").o(PROCEDURAL_TEXTURE_PIN, TEX, ""),
        procedural("brick_texture", "Brick Texture", "Rows of bricks with mortar, each brick a slightly different colour. Value is 1 on the bricks and 0 in the mortar.")
            .i("mortar", F, f(0.03))
            .i("smoothness", F, f(0.01))
            .i("offset", F, f(0.5))
            .i("height", F, f(0.5))
            .i("seed", F, f(0.0))
            .i("color_a", COL, PinDefault::Value(Value::Color([0.42, 0.12, 0.06, 1.0])))
            .i("color_b", COL, PinDefault::Value(Value::Color([0.25, 0.07, 0.04, 1.0])))
            .i("mortar_color", COL, PinDefault::Value(Value::Color([0.55, 0.53, 0.5, 1.0])))
            .o("cell", F, "")
            .kw("bricks wall tiles pattern generator procedural").o(PROCEDURAL_TEXTURE_PIN, TEX, ""),
        procedural("checker_texture", "Checker Texture", "A checkerboard of Color A and Color B.")
            .i("color_a", COL, PinDefault::Value(Value::Color([0.0, 0.0, 0.0, 1.0])))
            .i("color_b", COL, PinDefault::Value(Value::Color([1.0, 1.0, 1.0, 1.0])))
            .kw("checkerboard chess squares grid pattern generator procedural").o(PROCEDURAL_TEXTURE_PIN, TEX, ""),
        procedural("stripes_texture", "Stripes Texture", "Parallel stripes: Width is how much of each period is Color B, Softness blurs their edges, Distortion makes them wavy.")
            .i("angle", F, f(0.0))
            .i("width", F, f(0.5))
            .i("softness", F, f(0.05))
            .i("distortion", F, f(0.0))
            .i("color_a", COL, PinDefault::Value(Value::Color([0.0, 0.0, 0.0, 1.0])))
            .i("color_b", COL, PinDefault::Value(Value::Color([1.0, 1.0, 1.0, 1.0])))
            .kw("lines wave bands pattern generator procedural").o(PROCEDURAL_TEXTURE_PIN, TEX, ""),
        procedural("grunge_texture", "Grunge Texture", "Dirt for weathering: stains, specks and scratches. Value is how dirty each point is; Coverage is how much is dirty.")
            .i("coverage", F, f(0.4))
            .i("sharpness", F, f(0.5))
            .i("detail", F, f(5.0))
            .i("scratches", F, f(0.3))
            .i("seed", F, f(0.0))
            .i("color_a", COL, PinDefault::Value(Value::Color([1.0, 1.0, 1.0, 1.0])))
            .i("color_b", COL, PinDefault::Value(Value::Color([0.18, 0.15, 0.12, 1.0])))
            .kw("dirt grime stains scratches weathering wear mask generator procedural").o(PROCEDURAL_TEXTURE_PIN, TEX, ""),
        // ----- Time -------------------------------------------------------
        node("time", "Time", "Time", "Seconds since the game started, times Scale.").i("scale", F, f(1.0)).o("out", F, "(in.time * {scale})").kw("seconds clock"),
        node("sine_time", "Sine Time", "Time", "A 0..1 wave over time: Speed in cycles per second.")
            .i("speed", F, f(1.0))
            .o("out", F, "(sin(in.time * {speed} * 6.2831853) * 0.5 + 0.5)")
            .kw("pulse oscillate"),
        // ----- Noise ------------------------------------------------------
        node("noise_value", "Value Noise", "Noise", "Blocky smooth noise, 0..1.")
            .i("position", D, PinDefault::WorldPosition)
            .i("scale", F, f(1.0))
            .o("out", F, "")
            .custom(emit_noise),
        node("noise_gradient", "Gradient Noise", "Noise", "Perlin-style noise, 0..1.")
            .i("position", D, PinDefault::WorldPosition)
            .i("scale", F, f(1.0))
            .o("out", F, "")
            .custom(emit_noise)
            .kw("perlin"),
        node("noise_voronoi", "Voronoi", "Noise", "Cellular noise: distance to the nearest point and a random value per cell.")
            .i("position", D, PinDefault::WorldPosition)
            .i("scale", F, f(1.0))
            .o("distance", F, "")
            .o("cell", F, "")
            .custom(emit_noise)
            .kw("cellular worley cells"),
        node("noise_fbm", "FBM Noise", "Noise", "Several octaves of gradient noise summed, 0..1: clouds, lava, rock.")
            .p("octaves", "Octaves", Value::Int(4))
            .i("position", D, PinDefault::WorldPosition)
            .i("scale", F, f(1.0))
            .i("lacunarity", F, f(2.0))
            .i("gain", F, f(0.5))
            .o("out", F, "")
            .custom(emit_noise)
            .kw("fractal clouds turbulence"),
        // ----- Surface ----------------------------------------------------
        node("fresnel", "Fresnel", "Surface", "Grows towards grazing angles: rims, glass, water.")
            .i("exponent", F, f(5.0))
            .i("base", F, f(0.04))
            .i("normal", V3, PinDefault::WorldNormal)
            .o("out", F, "oxmat_fresnel({normal}, in.view_dir, {exponent}, {base})")
            .helpers(&["fresnel"])
            .kw("rim edge"),
        node("blend_normals", "Blend Normals", "Surface", "Combines two tangent-space normals (detail over base).")
            .i("a", V3, v3(0.0, 0.0, 1.0))
            .i("b", V3, v3(0.0, 0.0, 1.0))
            .o("normal", V3, "oxmat_blend_normals({a}, {b})")
            .helpers(&["blend_normals"])
            .kw("detail normal whiteout"),
        node("normal_strength", "Normal Strength", "Surface", "Makes a tangent-space normal flatter or stronger.")
            .i("normal", V3, v3(0.0, 0.0, 1.0))
            .i("strength", F, f(1.0))
            .o("normal", V3, "normalize(vec3<f32>({normal}.xy * {strength}, {normal}.z))")
            .kw("flatten intensity"),
        node("normal_from_height", "Normal From Height", "Surface", "A tangent-space normal from a height value (from noise or a texture). Strength is the height of the bumps in meters: start small (0.05).")
            .i("height", F, PinDefault::Required)
            .i("strength", F, f(0.05))
            .o("normal", V3, "oxmat_height_normal(in, {height}, {strength})")
            .helpers(&["height_normal"])
            .frag()
            .kw("bump"),
        node("simple_wind", "Simple Wind", "Surface", "A swaying offset for World Position Offset: grass and leaves.")
            .i("position", V3, PinDefault::WorldPosition)
            .i("direction", V3, v3(1.0, 0.0, 0.0))
            .i("strength", F, f(0.1))
            .i("speed", F, f(1.5))
            .i("frequency", F, f(1.0))
            .i("mask", F, f(1.0))
            .i("time", F, PinDefault::Time)
            .o("offset", V3, "")
            .choice("wind", "Wind", &["Own", "Weather"])
            .custom(emit_simple_wind)
            .kw("foliage sway wpo weather"),
        // ----- Runtime virtual texture --------------------------------------
        node(
            "runtime_virtual_texture_sample",
            "Runtime Virtual Texture Sample",
            "Texture",
            "The ground under this point, from the virtual texture of the terrain: its layers with the decals and the roads on them. Height Above is how far the point is from the ground, in metres; Mask is 0 where there is no ground to read.",
        )
            .o("base_color", V3, "")
            .o("roughness", F, "")
            .o("metallic", F, "")
            .o("normal", V3, "")
            .o("ambient_occlusion", F, "")
            .o("height_above", F, "")
            .o("mask", F, "")
            .custom(emit_ground_sample)
            .frag()
            .kw("rvt terrain landscape ground virtual texture read"),
        node(
            "blend_with_ground",
            "Blend with Ground",
            "Surface",
            "A surface that takes the look of the terrain where it stands on it: all of it at the ground, none of it Height metres above. Softness 0 is a clean edge; add noise to Offset (metres) for a ragged one.",
        )
            .i("base_color", V3, v3(0.8, 0.8, 0.8))
            .i("roughness", F, f(0.5))
            .i("metallic", F, f(0.0))
            .i("normal", V3, v3(0.0, 0.0, 1.0))
            .i("ambient_occlusion", F, f(1.0))
            .i("height", F, f(0.5))
            .i("softness", F, f(0.7))
            .i("offset", F, f(0.0))
            .o("base_color", V3, "")
            .o("roughness", F, "")
            .o("metallic", F, "")
            .o("normal", V3, "")
            .o("ambient_occlusion", F, "")
            .o("amount", F, "")
            .custom(emit_blend_with_ground)
            .frag()
            .kw("rvt terrain landscape runtime virtual texture rock moss soil"),
        node(
            VIRTUAL_TEXTURE_OUTPUT,
            "Runtime Virtual Texture Output",
            "Texture",
            "What the material writes in the virtual texture of the terrain, when it is on a terrain layer, a road or a mesh drawn in it. Without this node it writes what Material Output says.",
        )
            .i("base_color", V3, v3(0.8, 0.8, 0.8))
            .i("metallic", F, f(0.0))
            .i("roughness", F, f(0.5))
            .i("normal", V3, v3(0.0, 0.0, 1.0))
            .i("ambient_occlusion", F, f(1.0))
            .i("opacity", F, f(1.0))
            .custom(emit_material_output)
            .frag()
            .kw("rvt terrain landscape ground virtual texture write decal road"),
        // ----- Weather ----------------------------------------------------
        node("weather", "Weather", "Weather", "The weather of this moment, 0..1. Open Sky is 1 outdoors and 0 under a roof.")
            .o("rain", F, "oxw_data.precipitation.x")
            .o("snow", F, "oxw_data.precipitation.y")
            .o("dust", F, "oxw_data.precipitation.z")
            .o("wetness", F, "oxw_data.surface.x")
            .o("puddles", F, "oxw_data.surface.y")
            .o("snow_cover", F, "oxw_data.surface.z")
            .o("dust_cover", F, "oxw_data.surface.w")
            .o("open_sky", F, "oxw_open_sky(in.world_position, in.world_normal)")
            .helpers(&["weather"])
            .kw("rain snow dust wet cover roof storm"),
        node("wind", "Wind", "Weather", "The wind of the weather: direction, speed in metres per second, and the gust (1 is the steady wind).")
            .o("direction", V3, "oxw_wind_direction()")
            .o("velocity", V3, "vec3<f32>(oxw_data.wind.xy, 0.0)")
            .o("speed", F, "length(oxw_data.wind.xy)")
            .o("gust", F, "oxw_data.wind.z")
            .helpers(&["weather"])
            .kw("weather gust storm breeze"),
        node("wet_surface", "Wet Surface", "Weather", "What the rain does to a surface: darker, smoother, puddles, drops. Connect Height (0 in the joints, 1 on the stones) to say where the water gathers. For materials with Weather set to Custom.")
            .i("base_color", V3, v3(0.8, 0.8, 0.8))
            .i("roughness", F, f(0.5))
            .i("metallic", F, f(0.0))
            .i("normal", V3, v3(0.0, 0.0, 1.0))
            .i("height", F, PinDefault::Optional)
            .i("porosity", F, PinDefault::Optional)
            .i("amount", F, f(1.0))
            .o("base_color", V3, "")
            .o("roughness", F, "")
            .o("normal", V3, "")
            .custom(emit_weather_surface)
            .kw("weather rain puddle water ripples"),
        node("snow_surface", "Snow Surface", "Weather", "Snow on what faces up, as it builds up. Coverage (0..1) can also drive Displacement or World Position Offset. For materials with Weather set to Custom.")
            .i("base_color", V3, v3(0.8, 0.8, 0.8))
            .i("roughness", F, f(0.5))
            .i("metallic", F, f(0.0))
            .i("normal", V3, v3(0.0, 0.0, 1.0))
            .i("amount", F, f(1.0))
            .o("base_color", V3, "")
            .o("roughness", F, "")
            .o("metallic", F, "")
            .o("normal", V3, "")
            .o("coverage", F, "")
            .custom(emit_weather_surface)
            .kw("weather winter ice frost white"),
        node("dust_surface", "Dust Surface", "Weather", "The film of sand and dust a dust storm leaves. For materials with Weather set to Custom.")
            .i("base_color", V3, v3(0.8, 0.8, 0.8))
            .i("roughness", F, f(0.5))
            .i("normal", V3, v3(0.0, 0.0, 1.0))
            .i("amount", F, f(1.0))
            .o("base_color", V3, "")
            .o("roughness", F, "")
            .custom(emit_weather_surface)
            .kw("weather sand desert dirt"),
    ]
});

// ---------------------------------------------------------------------------
// Emitters

fn out(pin: &str, expr: impl Into<String>, ty: PinType) -> Out {
    Out { pin: pin.to_owned(), expr: expr.into(), ty }
}

/// The Material Output pins evaluated in the vertex shader: they move the vertices.
pub const VERTEX_PINS: &[&str] = &["world_position_offset", "displacement"];

/// Material Output has no outputs: here the inputs are evaluated to find
/// their errors (the vertex evaluates World Position Offset and Displacement).
fn emit_material_output(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let pins: Vec<(String, PinType)> = ctx
        .def()
        .inputs
        .iter()
        .filter_map(|pin| match pin.kind {
            PinKind::Fixed(ty) if !VERTEX_PINS.contains(&pin.name.as_str()) => Some((pin.name.clone(), ty)),
            _ => None,
        })
        .collect();
    let mut failed = false;
    for (pin, ty) in pins {
        failed |= ctx.input_as(&pin, ty).is_err();
    }
    if failed { Err(crate::codegen::Reported) } else { Ok(Vec::new()) }
}

/// The node puts the weather on the surface: with the material's Weather on
/// Automatic the surface pass would do it a second time.
pub fn changes_with_weather(kind: &str) -> bool {
    matches!(kind, "wet_surface" | "snow_surface" | "dust_surface")
}

/// Reads the ground under the point, once however many nodes ask for it.
fn ground_under(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> String {
    ctx.helper("ground");
    let s = ctx.unique("ground");
    ctx.line(format!("    let {s} = oxmat_ground_read(in.world_position, in.mip_bias);"));
    s
}

fn emit_ground_sample(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let s = ground_under(ctx);
    let tbn = ctx.tbn();
    Ok(vec![
        out("base_color", format!("{s}.base_color"), PinType::Vec3),
        out("roughness", format!("{s}.roughness"), PinType::Float),
        out("metallic", format!("{s}.metallic"), PinType::Float),
        out("normal", format!("({s}.normal * {tbn})"), PinType::Vec3),
        out("ambient_occlusion", format!("{s}.occlusion"), PinType::Float),
        out("height_above", format!("{s}.above"), PinType::Float),
        out("mask", format!("{s}.mask"), PinType::Float),
    ])
}

fn emit_blend_with_ground(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let base_color = ctx.input_as("base_color", PinType::Vec3)?;
    let roughness = ctx.input_as("roughness", PinType::Float)?;
    let metallic = ctx.input_as("metallic", PinType::Float)?;
    let normal = ctx.input_as("normal", PinType::Vec3)?;
    let occlusion = ctx.input_as("ambient_occlusion", PinType::Float)?;
    let height = ctx.input_as("height", PinType::Float)?;
    let softness = ctx.input_as("softness", PinType::Float)?;
    let offset = ctx.input_as("offset", PinType::Float)?;
    let s = ground_under(ctx);
    let tbn = ctx.tbn();
    let reach = ctx.bind(PinType::Float, &format!("max({height}, 0.001)"));
    let edge = ctx.bind(PinType::Float, &format!("{reach} * (1.0 - clamp({softness}, 0.02, 1.0))"));
    let amount = ctx.bind(PinType::Float, &format!("{s}.mask * (1.0 - smoothstep({edge}, {reach}, {s}.above + {offset}))"));
    // The shape of the surface shows longer than its colour.
    let bent = format!("normalize(mix({normal}, {s}.normal * {tbn}, {amount} * {amount}))");
    Ok(vec![
        out("base_color", format!("mix({base_color}, {s}.base_color, {amount})"), PinType::Vec3),
        out("roughness", format!("mix({roughness}, {s}.roughness, {amount})"), PinType::Float),
        out("metallic", format!("mix({metallic}, {s}.metallic, {amount})"), PinType::Float),
        out("normal", bent, PinType::Vec3),
        out("ambient_occlusion", format!("mix({occlusion}, {s}.occlusion, {amount})"), PinType::Float),
        out("amount", amount, PinType::Float),
    ])
}

/// An optional numeric input: `-1` (worked out by the shader) when nothing is given.
fn optional(ctx: &mut NodeCtx<'_, '_, '_, '_>, pin: &str) -> R<String> {
    if ctx.is_connected(pin) || ctx.node().inputs.contains_key(pin) { ctx.input_as(pin, PinType::Float) } else { Ok("-1.0".to_owned()) }
}

/// Wet, Snow and Dust Surface: the same functions as the surface pass, which work on
/// the normal of the world.
fn emit_weather_surface(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let kind = ctx.def().kind;
    let base_color = ctx.input_as("base_color", PinType::Vec3)?;
    let roughness = ctx.input_as("roughness", PinType::Float)?;
    let metallic = if ctx.has_input("metallic") { ctx.input_as("metallic", PinType::Float)? } else { "0.0".to_owned() };
    let normal = ctx.input_as("normal", PinType::Vec3)?;
    let amount = ctx.input_as("amount", PinType::Float)?;
    ctx.helper("weather");
    let tbn = ctx.tbn();
    let s = ctx.unique("surface");
    ctx.line(format!("    var {s} = OxwSurface({base_color}, {roughness}, {metallic}, normalize({tbn} * {normal}));"));
    let open = ctx.bind(PinType::Float, &format!("oxw_open_sky(in.world_position, {s}.normal)"));
    let mut coverage = None;
    match kind {
        "wet_surface" => {
            let height = optional(ctx, "height")?;
            let porosity = optional(ctx, "porosity")?;
            ctx.line(format!("    {s} = oxw_rained({s}, in.world_position, {open}, {height}, {porosity}, saturate({amount}));"));
        }
        "snow_surface" => {
            let cover = ctx.bind(
                PinType::Float,
                &format!("oxw_snow_amount(in.world_position, {s}.normal, saturate(oxw_data.surface.z * {open} * {amount}))"),
            );
            ctx.line(format!("    {s} = oxw_snowed({s}, in.world_position, {cover});"));
            coverage = Some(cover);
        }
        _ => ctx.line(format!("    {s} = oxw_dusted({s}, in.world_position, saturate(oxw_data.surface.w * {open} * {amount}));")),
    }
    let mut outputs = vec![
        out("base_color", format!("{s}.albedo"), PinType::Vec3),
        out("roughness", format!("{s}.roughness"), PinType::Float),
        out("metallic", format!("{s}.metallic"), PinType::Float),
        // Back to the tangent space of the Normal pin.
        out("normal", format!("({s}.normal * {tbn})"), PinType::Vec3),
    ];
    outputs.extend(coverage.map(|cover| out("coverage", cover, PinType::Float)));
    outputs.retain(|o| ctx.def().outputs.iter().any(|def| def.name == o.pin));
    Ok(outputs)
}

/// Simple Wind: a sway along its own direction, or along the wind of the weather,
/// which also leans the plant and shakes it harder the stronger it blows.
fn emit_simple_wind(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let position = ctx.input_as("position", PinType::Vec3)?;
    let strength = ctx.input_as("strength", PinType::Float)?;
    let speed = ctx.input_as("speed", PinType::Float)?;
    let frequency = ctx.input_as("frequency", PinType::Float)?;
    let mask = ctx.input_as("mask", PinType::Float)?;
    let time = ctx.input_as("time", PinType::Float)?;
    let sway = format!("sin(dot({position}, vec3<f32>(1.0, 0.7, 0.3)) * {frequency} + {time} * {speed})");
    let offset = if ctx.prop_text("wind") == "Weather" {
        ctx.helper("weather");
        format!("(oxw_wind_direction() * (({sway} + 0.6) * oxw_wind_strength() * {strength} * {mask}))")
    } else {
        let direction = ctx.input_as("direction", PinType::Vec3)?;
        format!("({direction} * ({sway} * {strength} * {mask}))")
    };
    Ok(vec![out("offset", offset, PinType::Vec3)])
}

fn emit_reroute(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let (expr, ty) = ctx.input("in")?;
    Ok(vec![out("out", expr, ty)])
}

fn emit_constant(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let ty = match ctx.def().outputs[0].kind {
        PinKind::Fixed(ty) => ty,
        _ => PinType::Float,
    };
    let value = ctx.prop("value").coerce(ty).unwrap_or_else(|| Value::default_for(ty));
    let expr = ctx.value("value", &value);
    Ok(vec![out("out", expr, ty)])
}

fn color_outputs(expr: &str) -> Vec<Out> {
    vec![out("rgba", expr, PinType::Color), out("rgb", format!("{expr}.rgb"), PinType::Vec3), out("a", format!("{expr}.a"), PinType::Float)]
}

fn emit_color_constant(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let value = ctx.prop("value").coerce(PinType::Color).unwrap_or(Value::Color([1.0; 4]));
    let expr = ctx.value("value", &value);
    let name = ctx.bind(PinType::Color, &expr);
    Ok(color_outputs(&name))
}

fn emit_texture_object(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let path = ctx.prop_text("texture");
    let texture = ctx.texture(None, &path)?;
    Ok(vec![out("texture", texture, PinType::Texture2d)])
}

fn sampler_expr(wrap: &str) -> &'static str {
    if wrap == "Clamp" { "oxmat_sampler_clamp" } else { "oxmat_sampler_repeat" }
}

fn emit_sampler(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    Ok(vec![out("sampler", sampler_expr(&ctx.prop_text("wrap")), PinType::Sampler)])
}

fn emit_parameter(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let ty = ctx.def().parameter.unwrap_or(PinType::Float);
    let name = ctx.prop_text("name");
    let default = ctx.prop("default");
    let expr = ctx.param(&name, ty, default)?;
    Ok(vec![out("out", expr, ty)])
}

fn emit_color_parameter(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let name = ctx.prop_text("name");
    let default = ctx.prop("default");
    let expr = ctx.param(&name, PinType::Color, default)?;
    Ok(color_outputs(&expr))
}

fn emit_texture_parameter(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let name = ctx.prop_text("name");
    let path = ctx.prop_text("default");
    let texture = ctx.texture(Some(&name), &path)?;
    Ok(vec![out("texture", texture, PinType::Texture2d)])
}

fn emit_static_switch(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let name = ctx.prop_text("name");
    let default = ctx.prop("default").as_bool().unwrap_or(false);
    let on = ctx.static_switch(&name, default)?;
    // Only the chosen branch is evaluated: the other does not enter the shader.
    let (expr, ty) = ctx.input(if on { "true" } else { "false" })?;
    Ok(vec![out("out", expr, ty)])
}

fn emit_dot(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let (ty, v) = ctx.dynamic(&["a", "b"])?;
    let expr = if ty == PinType::Float { format!("({} * {})", v[0], v[1]) } else { format!("dot({}, {})", v[0], v[1]) };
    Ok(vec![out("out", expr, PinType::Float)])
}

fn emit_normalize(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let (ty, v) = ctx.dynamic(&["value"])?;
    let expr = if ty == PinType::Float { format!("sign({})", v[0]) } else { format!("normalize({})", v[0]) };
    Ok(vec![out("out", expr, ty)])
}

fn emit_length(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let (ty, v) = ctx.dynamic(&["value"])?;
    let expr = if ty == PinType::Float { format!("abs({})", v[0]) } else { format!("length({})", v[0]) };
    Ok(vec![out("out", expr, PinType::Float)])
}

fn emit_distance(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let (ty, v) = ctx.dynamic(&["a", "b"])?;
    let expr = if ty == PinType::Float { format!("abs({} - {})", v[0], v[1]) } else { format!("distance({}, {})", v[0], v[1]) };
    Ok(vec![out("out", expr, PinType::Float)])
}

fn emit_compare(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let a = ctx.input_as("a", PinType::Float)?;
    let b = ctx.input_as("b", PinType::Float)?;
    let op = ctx.prop_text("op");
    let op = COMPARE_OPS.iter().find(|known| **known == op).copied().unwrap_or(">");
    Ok(vec![out("out", format!("({a} {op} {b})"), PinType::Bool)])
}

fn emit_split(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let (ty, v) = ctx.dynamic(&["value"])?;
    let count = ty.components().unwrap_or(1);
    let value = ctx.bind(ty, &v[0]);
    Ok(["x", "y", "z", "w"]
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let expr = match (index < count, count) {
                (true, 1) => value.clone(),
                (true, _) => format!("{value}.{name}"),
                (false, _) => "0.0".to_owned(),
            };
            out(name, expr, PinType::Float)
        })
        .collect())
}

fn emit_swizzle(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let (ty, v) = ctx.dynamic(&["value"])?;
    let count = ty.components().unwrap_or(1);
    let mask = ctx.prop_text("mask").trim().to_ascii_lowercase();
    if mask.is_empty() || mask.len() > 4 {
        return ctx.error("The mask must have one to four components (x y z w or r g b a)");
    }
    let mut indices = Vec::new();
    for letter in mask.chars() {
        let Some(index) = "xyzw".find(letter).or_else(|| "rgba".find(letter)) else {
            return ctx.error(format!("'{letter}' is not a component: use x y z w or r g b a"));
        };
        if index >= count {
            return ctx.error(format!("The mask uses '{letter}' but the input has only {count} component(s)"));
        }
        indices.push(index);
    }
    let swizzle: String = indices.iter().map(|index| ["x", "y", "z", "w"][*index]).collect();
    let expr = if count == 1 {
        // A scalar has no swizzle: it is repeated.
        let out_ty = PinType::with_components(indices.len());
        if out_ty == PinType::Float { v[0].clone() } else { format!("{}({})", out_ty.wgsl(), v[0]) }
    } else {
        format!("({}).{swizzle}", v[0])
    };
    Ok(vec![out("out", expr, PinType::with_components(indices.len()))])
}

fn emit_append(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let (a, a_ty) = ctx.input_numeric("a")?;
    let (b, b_ty) = ctx.input_numeric("b")?;
    let total = a_ty.components().unwrap_or(1) + b_ty.components().unwrap_or(1);
    if total > 4 {
        return ctx.error(format!("Append would make a vector with {total} components: the maximum is 4"));
    }
    let ty = PinType::with_components(total);
    Ok(vec![out("out", format!("{}({a}, {b})", ty.wgsl()), ty)])
}

fn emit_component_mask(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let (ty, v) = ctx.dynamic(&["value"])?;
    let count = ty.components().unwrap_or(1);
    let mut swizzle = String::new();
    for (index, (prop, letter)) in [("r", "x"), ("g", "y"), ("b", "z"), ("a", "w")].into_iter().enumerate() {
        if ctx.prop(prop).as_bool().unwrap_or(false) {
            if index >= count {
                return ctx.error(format!("Channel {} is enabled but the input has only {count} component(s)", prop.to_uppercase()));
            }
            swizzle.push_str(letter);
        }
    }
    if swizzle.is_empty() {
        return ctx.error("Enable at least one channel");
    }
    let out_ty = PinType::with_components(swizzle.len());
    let expr = if count == 1 { v[0].clone() } else { format!("({}).{swizzle}", v[0]) };
    Ok(vec![out("out", expr, out_ty)])
}

fn emit_tex_coord(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let tiling = ctx.input_as("tiling", PinType::Vec2)?;
    let offset = ctx.input_as("offset", PinType::Vec2)?;
    let uv = if ctx.prop_text("channel") == "UV 1" { "in.uv1" } else { "in.uv0" };
    Ok(vec![out("uv", format!("({uv} * {tiling} + {offset})"), PinType::Vec2)])
}

fn emit_transform_vector(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let value = ctx.input_as("value", PinType::Vec3)?;
    let from = ctx.prop_text("from");
    let to = ctx.prop_text("to");
    if from == to {
        return Ok(vec![out("out", value, PinType::Vec3)]);
    }
    let world = match from.as_str() {
        "Tangent" => format!("({} * {value})", ctx.tbn()),
        "Local" => {
            ctx.helper("mat3");
            format!("(oxmat_mat3(in.world_from_local) * {value})")
        }
        "View" => {
            ctx.helper("mat3");
            format!("({value} * oxmat_mat3(in.view_from_world))")
        }
        _ => value,
    };
    let expr = match to.as_str() {
        "Tangent" => format!("({world} * {})", ctx.tbn()),
        "Local" => {
            ctx.helper("mat3");
            format!("({world} * oxmat_mat3(in.world_from_local))")
        }
        "View" => {
            ctx.helper("mat3");
            format!("(oxmat_mat3(in.view_from_world) * {world})")
        }
        _ => world,
    };
    Ok(vec![out("out", expr, PinType::Vec3)])
}

/// The texture of a node: the pin if connected, otherwise the one in the properties.
fn node_texture(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<String> {
    if ctx.is_connected("texture") {
        return ctx.input_as("texture", PinType::Texture2d);
    }
    let path = ctx.prop_text("texture");
    if path.trim().is_empty() {
        ctx.warn("No texture: the node reads white. Pick one in Details or connect a Texture Parameter");
    }
    ctx.texture(None, &path)
}

fn node_sampler(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<String> {
    if ctx.has_input("sampler") && ctx.is_connected("sampler") {
        return ctx.input_as("sampler", PinType::Sampler);
    }
    Ok(sampler_expr(&ctx.prop_text("wrap")).to_owned())
}

fn sample(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<String> {
    let texture = node_texture(ctx)?;
    // A procedural texture: computed here, at these UVs if they are connected.
    if crate::codegen::procedural_node(&texture).is_some() {
        let uv = if ctx.is_connected("uv") { Some(ctx.input_as("uv", PinType::Vec2)?) } else { None };
        return ctx.procedural_at(&texture, uv);
    }
    let sampler = node_sampler(ctx)?;
    let uv = ctx.input_as("uv", PinType::Vec2)?;
    // There are no derivatives in the vertex: mip 0 is read.
    let expr = match ctx.stage() {
        Stage::Fragment => format!("textureSampleBias({texture}, {sampler}, {uv}, in.mip_bias)"),
        Stage::Vertex => format!("textureSampleLevel({texture}, {sampler}, {uv}, 0.0)"),
    };
    Ok(ctx.bind(PinType::Color, &expr))
}

fn emit_texture_sample(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let texel = sample(ctx)?;
    Ok(vec![
        out("rgba", texel.clone(), PinType::Color),
        out("rgb", format!("{texel}.rgb"), PinType::Vec3),
        out("r", format!("{texel}.r"), PinType::Float),
        out("g", format!("{texel}.g"), PinType::Float),
        out("b", format!("{texel}.b"), PinType::Float),
        out("a", format!("{texel}.a"), PinType::Float),
    ])
}

fn emit_normal_map(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let texel = sample(ctx)?;
    let strength = ctx.input_as("strength", PinType::Float)?;
    ctx.helper("unpack_normal");
    Ok(vec![out("normal", format!("oxmat_unpack_normal({texel}, {strength})"), PinType::Vec3)])
}

fn emit_triplanar(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let texture = node_texture(ctx)?;
    if crate::codegen::procedural_node(&texture).is_some() {
        return ctx.error("Triplanar projects a texture asset: connect World Position to the procedural texture's UV input instead");
    }
    let position = ctx.input_as("position", PinType::Vec3)?;
    let normal = ctx.input_as("normal", PinType::Vec3)?;
    let scale = ctx.input_as("scale", PinType::Float)?;
    let sharpness = ctx.input_as("sharpness", PinType::Float)?;
    ctx.helper("triplanar");
    let texel = ctx.bind(
        PinType::Color,
        &format!("oxmat_triplanar({texture}, oxmat_sampler_repeat, {position} * {scale}, normalize({normal}), {sharpness}, in.mip_bias)"),
    );
    Ok(vec![
        out("rgba", texel.clone(), PinType::Color),
        out("rgb", format!("{texel}.rgb"), PinType::Vec3),
        out("r", format!("{texel}.r"), PinType::Float),
        out("a", format!("{texel}.a"), PinType::Float),
    ])
}

fn emit_triplanar_normal(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let texture = node_texture(ctx)?;
    if crate::codegen::procedural_node(&texture).is_some() {
        return ctx.error("Triplanar projects a texture asset: connect World Position to the procedural texture's UV input instead");
    }
    let position = ctx.input_as("position", PinType::Vec3)?;
    let normal = ctx.input_as("normal", PinType::Vec3)?;
    let scale = ctx.input_as("scale", PinType::Float)?;
    let sharpness = ctx.input_as("sharpness", PinType::Float)?;
    let strength = ctx.input_as("strength", PinType::Float)?;
    ctx.helper("triplanar_normal");
    let tbn = ctx.tbn();
    let expr = format!(
        "(oxmat_triplanar_normal({texture}, oxmat_sampler_repeat, {position} * {scale}, normalize({normal}), {sharpness}, {strength}, in.mip_bias) * {tbn})"
    );
    Ok(vec![out("normal", expr, PinType::Vec3)])
}

fn emit_noise(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    // The position can be 3D (world) or 2D (UV).
    let (position, ty) = ctx.input_numeric("position")?;
    let p3 = match ty.components().unwrap_or(1) {
        1 => format!("vec3<f32>({position})"),
        2 => format!("vec3<f32>({position}, 0.0)"),
        3 => position,
        _ => format!("({position}).xyz"),
    };
    let scale = ctx.input_as("scale", PinType::Float)?;
    let p = format!("({p3} * {scale})");
    let kind = ctx.def().kind;
    ctx.helper(kind);
    Ok(match kind {
        "noise_voronoi" => {
            let both = ctx.bind(PinType::Vec2, &format!("oxmat_noise_voronoi({p})"));
            vec![out("distance", format!("{both}.x"), PinType::Float), out("cell", format!("{both}.y"), PinType::Float)]
        }
        "noise_fbm" => {
            let octaves = (ctx.prop("octaves").as_f32().unwrap_or(4.0) as i32).clamp(1, 8);
            let lacunarity = ctx.input_as("lacunarity", PinType::Float)?;
            let gain = ctx.input_as("gain", PinType::Float)?;
            vec![out("out", format!("oxmat_noise_fbm({p}, {octaves}, {lacunarity}, {gain})"), PinType::Float)]
        }
        _ => vec![out("out", format!("oxmat_{kind}({p})"), PinType::Float)],
    })
}

/// The ramp in code: the colour of the first stop, then each next stop mixed in
/// by how far Value has gone towards it. Positions and colours are values (live
/// in the editor): moving or recolouring a stop does not change the shader.
fn emit_smooth_ramp(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let value = ctx.input_as("value", PinType::Float)?;
    let stops = match ctx.prop("stops") {
        Value::Ramp(stops) => types::sorted_stops(&stops),
        _ => types::default_ramp(),
    };
    let mode = ctx.prop_text("interpolation");
    let t = ctx.bind(PinType::Float, &format!("saturate({value})"));
    let first = ctx.value("stop0.color", &Value::Color(stops[0].color));
    let mut color = ctx.bind(PinType::Color, &first);
    for index in 1..stops.len() {
        let from = ctx.value(&format!("stop{}.position", index - 1), &Value::Float(stops[index - 1].position));
        let to = ctx.value(&format!("stop{index}.position"), &Value::Float(stops[index].position));
        let next = ctx.value(&format!("stop{index}.color"), &Value::Color(stops[index].color));
        let along = format!("saturate(({t} - {from}) / max({to} - {from}, 0.00001))");
        let weight = match mode.as_str() {
            "Constant" => format!("step({to}, {t})"),
            "Linear" => along,
            _ => format!("smoothstep(f32(0.0), f32(1.0), {along})"),
        };
        color = ctx.bind(PinType::Color, &format!("mix({color}, {next}, {weight})"));
    }
    Ok(vec![
        out("color", color.clone(), PinType::Color),
        out("alpha", format!("{color}.a"), PinType::Float),
        out("gray", format!("dot({color}.rgb, vec3<f32>(0.2126, 0.7152, 0.0722))"), PinType::Float),
    ])
}

/// A procedural texture. Its point is the `uv` input (2D or 3D), or the UVs of
/// the Texture Sample its Texture output is plugged into; every number is a
/// pin, so changing it does not change the shader.
fn emit_procedural(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let kind = ctx.def().kind;
    let (position, ty) = ctx.input_numeric("uv")?;
    let p3 = match ty.components().unwrap_or(1) {
        1 => format!("vec3<f32>({position})"),
        2 => format!("vec3<f32>({position}, 0.0)"),
        3 => position,
        _ => format!("({position}).xyz"),
    };
    let scale = ctx.input_as("scale", PinType::Float)?;
    let seed = if ctx.has_input("seed") { ctx.input_as("seed", PinType::Float)? } else { "f32(0.0)".to_owned() };
    ctx.helper("procedural");
    // The patterns keep their layout with the seed (it varies only their colours).
    let random_domain = matches!(kind, "noise_texture" | "voronoi_texture" | "grunge_texture");
    let p = ctx.bind(PinType::Vec3, &format!("oxmat_proc_domain({p3}, {scale}, {})", if random_domain { seed.as_str() } else { "f32(0.0)" }));
    let mut cell = None;
    let mut brick = None;
    let value = match kind {
        "noise_texture" => {
            let noise = match ctx.prop_text("noise").as_str() {
                "Simplex" => 1,
                "Value" => 2,
                _ => 0,
            };
            let detail = ctx.input_as("detail", PinType::Float)?;
            let roughness = ctx.input_as("roughness", PinType::Float)?;
            let lacunarity = ctx.input_as("lacunarity", PinType::Float)?;
            let distortion = ctx.input_as("distortion", PinType::Float)?;
            ctx.helper("proc_noise");
            format!("oxmat_proc_noise({p}, {noise}, {detail}, {roughness}, {lacunarity}, {distortion})")
        }
        "voronoi_texture" => {
            let randomness = ctx.input_as("randomness", PinType::Float)?;
            let distortion = ctx.input_as("distortion", PinType::Float)?;
            ctx.helper("proc_voronoi");
            let result = ctx.bind(PinType::Vec3, &format!("oxmat_proc_voronoi({p}, {randomness}, {distortion})"));
            cell = Some(format!("{result}.z"));
            match ctx.prop_text("feature").as_str() {
                "Edges" => format!("saturate({result}.y - {result}.x)"),
                "Cells" => format!("{result}.z"),
                _ => format!("saturate({result}.x)"),
            }
        }
        "brick_texture" => {
            let mortar = ctx.input_as("mortar", PinType::Float)?;
            let smoothness = ctx.input_as("smoothness", PinType::Float)?;
            let offset = ctx.input_as("offset", PinType::Float)?;
            let height = ctx.input_as("height", PinType::Float)?;
            let mortar_color = ctx.input_as("mortar_color", PinType::Color)?;
            ctx.helper("proc_bricks");
            let result = ctx.bind(PinType::Vec2, &format!("oxmat_proc_bricks({p}.xy, {mortar}, {smoothness}, {offset}, {height}, {seed})"));
            cell = Some(format!("{result}.y"));
            brick = Some((result.clone(), mortar_color));
            format!("{result}.x")
        }
        "checker_texture" => {
            ctx.helper("proc_checker");
            format!("oxmat_proc_checker({p})")
        }
        "stripes_texture" => {
            let angle = ctx.input_as("angle", PinType::Float)?;
            let width = ctx.input_as("width", PinType::Float)?;
            let softness = ctx.input_as("softness", PinType::Float)?;
            let distortion = ctx.input_as("distortion", PinType::Float)?;
            ctx.helper("proc_stripes");
            format!("oxmat_proc_stripes({p}, {angle}, {width}, {softness}, {distortion})")
        }
        "grunge_texture" => {
            let coverage = ctx.input_as("coverage", PinType::Float)?;
            let sharpness = ctx.input_as("sharpness", PinType::Float)?;
            let detail = ctx.input_as("detail", PinType::Float)?;
            let scratches = ctx.input_as("scratches", PinType::Float)?;
            ctx.helper("proc_grunge");
            format!("oxmat_proc_grunge({p}, {coverage}, {sharpness}, {detail}, {scratches})")
        }
        other => return ctx.error(format!("Unknown procedural texture '{other}'")),
    };
    let value = ctx.bind(PinType::Float, &value);
    let a = ctx.input_as("color_a", PinType::Color)?;
    let b = ctx.input_as("color_b", PinType::Color)?;
    let color = match brick {
        // Each brick between Color A and B by its random value, the mortar around it.
        Some((result, mortar_color)) => format!("mix({mortar_color}, mix({a}, {b}, {result}.y), {result}.x)"),
        None => format!("mix({a}, {b}, {value})"),
    };
    let color = ctx.bind(PinType::Color, &color);
    let mut outs = vec![out("color", color, PinType::Color), out("value", value, PinType::Float)];
    if let Some(cell) = cell {
        outs.push(out("cell", cell, PinType::Float));
    }
    outs.push(out(PROCEDURAL_TEXTURE_PIN, crate::codegen::procedural_marker(ctx.node().id), PinType::Texture2d));
    Ok(outs)
}

/// Parallax Occlusion Mapping, ported from Bevy's `parallax_mapping.wesl`
/// (steep parallax, then the Occlusion blend or the Relief binary search). The
/// height comes from a texture (an asset, read at a chosen mip with
/// `textureSampleLevel`, which is allowed in a loop) or from a procedural
/// texture computed at each step. The ray enters at the top of the heights and
/// goes down by `1 / layers` per step; the layers grow from Min to Max Steps
/// as the view gets flatter.
fn emit_parallax_occlusion(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let texture = node_texture(ctx)?;
    let uv = ctx.input_as("uv", PinType::Vec2)?;
    let scale = ctx.input_as("height_scale", PinType::Float)?;
    let reference = ctx.input_as("reference_plane", PinType::Float)?;
    let min_steps = ctx.input_as("min_steps", PinType::Float)?;
    let max_steps = ctx.input_as("max_steps", PinType::Float)?;
    let relief = ctx.prop_text("method") == "Relief";
    let relief_steps = if relief { ctx.input_as("relief_steps", PinType::Float)? } else { String::new() };
    let channel = match ctx.prop_text("channel").as_str() {
        "G" => "g",
        "B" => "b",
        "A" => "a",
        _ => "r",
    };
    let procedural = crate::codegen::procedural_node(&texture).is_some();
    let p = ctx.unique("pom");
    let tbn = ctx.tbn();
    let uv0 = ctx.bind(PinType::Vec2, &uv);
    // Everything that does not move with the ray is computed outside the loops.
    let lod = if procedural {
        // Its inputs are emitted here once: inside the loops only the pattern is computed.
        ctx.procedural_at(&texture, Some(uv0.clone()))?;
        String::new()
    } else {
        ctx.helper("texture_lod");
        ctx.bind(PinType::Float, &format!("oxmat_texture_lod({texture}, {uv0})"))
    };
    let sampler = if procedural { String::new() } else { node_sampler(ctx)? };
    // Derivatives only outside the loops (uniform control flow).
    ctx.helper("metres_per_uv");
    let metres = ctx.bind(PinType::Float, &format!("oxmat_metres_per_uv(in, {uv0})"));
    // The depth (1 − height) at `at`: the statements to run first and the expression.
    let depth_at = |ctx: &mut NodeCtx<'_, '_, '_, '_>, at: &str| -> R<(Vec<String>, String)> {
        if procedural {
            let mark = ctx.mark();
            let color = ctx.procedural_at(&texture, Some(at.to_owned()))?;
            let lines = ctx.take_lines(mark);
            Ok((lines, format!("(1.0 - ({color}).{channel})")))
        } else {
            Ok((Vec::new(), format!("(1.0 - textureSampleLevel({texture}, {sampler}, {at}, {lod}).{channel})")))
        }
    };
    let indent = |lines: Vec<String>| lines.into_iter().map(|line| format!("    {line}")).collect::<Vec<_>>();

    ctx.line("    // Parallax Occlusion: the view in tangent space (towards the camera), the layers, the step along the UVs.".to_owned());
    ctx.line(format!("    let {p}_v = in.view_dir * {tbn};"));
    ctx.line(format!("    let {p}_steep = max(abs({p}_v.z), 0.05);"));
    ctx.line(format!("    let {p}_count = clamp(mix(max({max_steps}, 1.0), max({min_steps}, 1.0), {p}_steep), 1.0, 256.0);"));
    ctx.line(format!("    let {p}_layer = 1.0 / {p}_count;"));
    // B goes against V (as Bevy's tangents): the ray moves away from the camera.
    ctx.line(format!("    let {p}_span = -{p}_v.xy * vec2<f32>(1.0, -1.0) * ({scale} / {p}_steep);"));
    ctx.line(format!("    var {p}_delta = {p}_span * {p}_layer;"));
    ctx.line(format!("    var {p}_uv = {uv0} - {p}_span * (1.0 - {reference});"));
    ctx.line(format!("    var {p}_depth = 0.0;"));
    let (first, expr) = depth_at(ctx, &format!("{p}_uv"))?;
    for line in first {
        ctx.line(line);
    }
    ctx.line(format!("    var {p}_h = {expr};"));
    // Steep parallax: down one layer at a time until the ray is below the heights.
    ctx.line(format!("    for (var {p}_i = 0; {p}_i < i32({p}_count) && {p}_h > {p}_depth; {p}_i++) {{"));
    ctx.line(format!("        {p}_depth += {p}_layer;"));
    ctx.line(format!("        {p}_uv += {p}_delta;"));
    let (step, expr) = depth_at(ctx, &format!("{p}_uv"))?;
    for line in indent(step) {
        ctx.line(line);
    }
    ctx.line(format!("        {p}_h = {expr};"));
    ctx.line("    }".to_owned());
    if relief {
        // Relief: a binary search between the last two layers.
        ctx.line(format!("    {p}_delta *= 0.5;"));
        ctx.line(format!("    var {p}_dd = 0.5 * {p}_layer;"));
        ctx.line(format!("    {p}_uv -= {p}_delta;"));
        ctx.line(format!("    {p}_depth -= {p}_dd;"));
        ctx.line(format!("    for (var {p}_j = 0; {p}_j < i32(clamp({relief_steps}, 0.0, 16.0)); {p}_j++) {{"));
        let (step, expr) = depth_at(ctx, &format!("{p}_uv"))?;
        for line in indent(step) {
            ctx.line(line);
        }
        ctx.line(format!("        {p}_h = {expr};"));
        ctx.line(format!("        {p}_delta *= 0.5;"));
        ctx.line(format!("        {p}_dd *= 0.5;"));
        ctx.line(format!("        if {p}_h > {p}_depth {{"));
        ctx.line(format!("            {p}_uv += {p}_delta;"));
        ctx.line(format!("            {p}_depth += {p}_dd;"));
        ctx.line("        } else {".to_owned());
        ctx.line(format!("            {p}_uv -= {p}_delta;"));
        ctx.line(format!("            {p}_depth -= {p}_dd;"));
        ctx.line("        }".to_owned());
        ctx.line("    }".to_owned());
    } else {
        // Occlusion: where the ray crosses the heights between the last two layers.
        ctx.line(format!("    let {p}_prev_uv = {p}_uv - {p}_delta;"));
        let (step, expr) = depth_at(ctx, &format!("{p}_prev_uv"))?;
        for line in step {
            ctx.line(line);
        }
        ctx.line(format!("    let {p}_after = {p}_h - {p}_depth;"));
        ctx.line(format!("    let {p}_before = {expr} - {p}_depth + {p}_layer;"));
        ctx.line(format!("    let {p}_w = select(0.0, {p}_after / ({p}_after - {p}_before), abs({p}_after - {p}_before) > 1e-6);"));
        ctx.line(format!("    {p}_uv = mix({p}_uv, {p}_prev_uv, {p}_w);"));
        ctx.line(format!("    {p}_depth = {p}_depth - {p}_layer * {p}_w;"));
    }
    // The hit point below the mesh, in metres along the view: the depth under
    // the reference plane, from UVs to metres with the size of a UV on screen.
    let depth_offset = format!("(({p}_depth - (1.0 - {reference})) * {scale} / {p}_steep * {metres})");
    Ok(vec![
        out("uv", format!("{p}_uv"), PinType::Vec2),
        out("height", format!("(1.0 - {p}_depth)"), PinType::Float),
        out("depth_offset", depth_offset, PinType::Float),
    ])
}
