//! La libreria dei nodi.
//!
//! Ogni tipo di nodo ha un [`NodeDef`]: pin, proprietà, e come diventa WGSL.
//! I nodi semplici hanno un'espressione per uscita (`"({a} + {b})"`: i nomi
//! fra graffe sono i pin d'ingresso già convertiti, `{T}` è il tipo dinamico
//! del nodo); gli altri una funzione ([`CustomEmit`]).

use super::codegen::{NodeCtx, Out, R, Stage};
use super::types::{PinType, Value};
use std::sync::LazyLock;

pub const MATERIAL_OUTPUT: &str = "material_output";
pub const FUNCTION_INPUT: &str = "function_input";
pub const FUNCTION_OUTPUT: &str = "function_output";
pub const FUNCTION_CALL: &str = "function_call";
pub const REROUTE: &str = "reroute";

/// Il tipo dichiarato di un pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinKind {
    Fixed(PinType),
    /// Numerico, largo quanto il più largo degli ingressi dinamici del nodo
    /// (uno scalare collegato insieme a un `vec3` diventa `vec3`).
    Dynamic,
    /// Qualunque tipo, deciso da ciò che è collegato (reroute, funzioni).
    Any,
}

/// Che cosa vale un ingresso non collegato.
#[derive(Clone, Debug, PartialEq)]
pub enum PinDefault {
    Value(Value),
    /// Le UV del primo canale.
    Uv0,
    WorldPosition,
    WorldNormal,
    /// I secondi dall'avvio.
    Time,
    /// Va collegato: senza collegamento è un errore.
    Required,
    /// Facoltativo: il nodo sa farne a meno (texture scelta nelle proprietà).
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
    /// L'espressione WGSL (nodi a modello).
    pub expr: &'static str,
}

/// Come l'editor mostra una proprietà.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropKind {
    /// Un valore del tipo del default.
    Value,
    /// Una scelta fra `choices`.
    Choice,
    Text,
    /// Percorso di una texture del Content.
    Texture,
    /// Percorso di una funzione di materiale (`.oxmatfn`).
    Function,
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
    /// Altre parole con cui la ricerca dell'editor trova il nodo.
    pub keywords: &'static str,
    pub inputs: Vec<PinDef>,
    pub outputs: Vec<OutDef>,
    pub props: Vec<PropDef>,
    /// Il nodo dichiara un parametro esposto di questo tipo (proprietà `name`).
    pub parameter: Option<PinType>,
    /// Parametro statico: cambiarlo ricompila lo shader.
    pub static_parameter: bool,
    /// Usa derivate o dati dello schermo: non vale per World Position Offset.
    pub fragment_only: bool,
    /// Funzioni di [`super::wgsl_lib`] da includere (nodi a modello).
    pub helpers: &'static [&'static str],
    pub custom: Option<CustomEmit>,
    /// Non compare nel menu "aggiungi nodo" dei materiali.
    pub hidden: bool,
}

/// Le categorie, nell'ordine del menu dell'editor.
pub const CATEGORIES: &[&str] =
    &["Constants", "Parameters", "Math", "Vector", "Coordinates", "Texture", "Time", "Noise", "Surface", "Logic", "Functions", "Utility"];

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
// Costruttori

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
    /// Le proprietà comuni dei parametri esposti.
    fn param(mut self, ty: PinType, default: Value) -> Self {
        self.parameter = Some(ty);
        self.p("name", "Name", Value::Text("Param".to_owned())).p("group", "Group", Value::Text(String::new())).p("default", "Default", default)
    }
}

/// Nodo con un ingresso e un'uscita dello stesso tipo dinamico.
fn unary(kind: &'static str, title: &'static str, description: &'static str, expr: &'static str) -> NodeDef {
    node(kind, title, "Math", description).i("value", D, f(0.0)).o("out", D, expr)
}

/// Nodo con due ingressi e un'uscita dello stesso tipo dinamico.
fn binary(kind: &'static str, title: &'static str, description: &'static str, b_default: f32, expr: &'static str) -> NodeDef {
    node(kind, title, "Math", description).i("a", D, f(0.0)).i("b", D, f(b_default)).o("out", D, expr)
}

const WRAP_CHOICES: &[&str] = &["Repeat", "Clamp"];
const SPACES: &[&str] = &["Tangent", "World", "Local", "View"];
const COMPARE_OPS: &[&str] = &[">", ">=", "<", "<=", "==", "!="];
const INPUT_TYPES: &[&str] = &["Float", "Vector 2", "Vector 3", "Vector 4", "Color", "Bool", "Texture 2D"];

/// Il tipo scelto in un Function Input.
pub fn input_type_of(choice: &str) -> PinType {
    PinType::ALL.into_iter().find(|ty| ty.label() == choice).unwrap_or(PinType::Float)
}

static LIBRARY: LazyLock<Vec<NodeDef>> = LazyLock::new(|| {
    vec![
        // ----- Uscita e funzioni --------------------------------------------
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
            .i("world_position_offset", V3, v3(0.0, 0.0, 0.0))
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
        // ----- Costanti ------------------------------------------------------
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
        // ----- Parametri -----------------------------------------------------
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
        // ----- Matematica ----------------------------------------------------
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
        node("smoothstep", "Smooth Step", "Math", "A smooth 0..1 ramp between Min and Max.")
            .i("min", D, f(0.0))
            .i("max", D, f(1.0))
            .i("value", D, f(0.0))
            .o("out", D, "smoothstep({min}, {max}, {value})"),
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
        // ----- Logica --------------------------------------------------------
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
        // ----- Vettori -------------------------------------------------------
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
        // ----- Coordinate ----------------------------------------------------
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
        // ----- Texture -------------------------------------------------------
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
        // ----- Tempo ---------------------------------------------------------
        node("time", "Time", "Time", "Seconds since the game started, times Scale.").i("scale", F, f(1.0)).o("out", F, "(in.time * {scale})").kw("seconds clock"),
        node("sine_time", "Sine Time", "Time", "A 0..1 wave over time: Speed in cycles per second.")
            .i("speed", F, f(1.0))
            .o("out", F, "(sin(in.time * {speed} * 6.2831853) * 0.5 + 0.5)")
            .kw("pulse oscillate"),
        // ----- Rumore --------------------------------------------------------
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
        // ----- Superficie ----------------------------------------------------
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
            .o("offset", V3, "({direction} * (sin(dot({position}, vec3<f32>(1.0, 0.7, 0.3)) * {frequency} + {time} * {speed}) * {strength} * {mask}))")
            .kw("foliage sway wpo"),
    ]
});

// ---------------------------------------------------------------------------
// Emettitori

fn out(pin: &str, expr: impl Into<String>, ty: PinType) -> Out {
    Out { pin: pin.to_owned(), expr: expr.into(), ty }
}

/// Material Output non ha uscite: qui si valutano gli ingressi per trovarne
/// gli errori (World Position Offset lo valuta il vertex).
fn emit_material_output(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    let pins: Vec<(String, PinType)> = ctx
        .def()
        .inputs
        .iter()
        .filter_map(|pin| match pin.kind {
            PinKind::Fixed(ty) if pin.name != "world_position_offset" => Some((pin.name.clone(), ty)),
            _ => None,
        })
        .collect();
    let mut failed = false;
    for (pin, ty) in pins {
        failed |= ctx.input_as(&pin, ty).is_err();
    }
    if failed { Err(super::codegen::Reported) } else { Ok(Vec::new()) }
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
    // Solo il ramo scelto si valuta: l'altro non entra nello shader.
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
        // Uno scalare non ha swizzle: si ripete.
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

/// La texture di un nodo: il pin se collegato, altrimenti quella delle proprietà.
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
    let sampler = node_sampler(ctx)?;
    let uv = ctx.input_as("uv", PinType::Vec2)?;
    // Nel vertex non ci sono derivate: si legge il mip 0.
    let expr = match ctx.stage() {
        Stage::Fragment => format!("textureSample({texture}, {sampler}, {uv})"),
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
    let position = ctx.input_as("position", PinType::Vec3)?;
    let normal = ctx.input_as("normal", PinType::Vec3)?;
    let scale = ctx.input_as("scale", PinType::Float)?;
    let sharpness = ctx.input_as("sharpness", PinType::Float)?;
    ctx.helper("triplanar");
    let texel = ctx.bind(
        PinType::Color,
        &format!("oxmat_triplanar({texture}, oxmat_sampler_repeat, {position} * {scale}, normalize({normal}), {sharpness})"),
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
    let position = ctx.input_as("position", PinType::Vec3)?;
    let normal = ctx.input_as("normal", PinType::Vec3)?;
    let scale = ctx.input_as("scale", PinType::Float)?;
    let sharpness = ctx.input_as("sharpness", PinType::Float)?;
    let strength = ctx.input_as("strength", PinType::Float)?;
    ctx.helper("triplanar_normal");
    let tbn = ctx.tbn();
    let expr = format!(
        "(oxmat_triplanar_normal({texture}, oxmat_sampler_repeat, {position} * {scale}, normalize({normal}), {sharpness}, {strength}) * {tbn})"
    );
    Ok(vec![out("normal", expr, PinType::Vec3)])
}

fn emit_noise(ctx: &mut NodeCtx<'_, '_, '_, '_>) -> R<Vec<Out>> {
    // La posizione può essere 3D (mondo) o 2D (UV).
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
