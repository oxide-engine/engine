//! The estimated cost of the pixel shader of a material, for the Shader
//! Complexity view (`optimization.shader_complexity`), the material editor and
//! `oxide material check`.
//!
//! wgpu gives no instruction counts of the compiled shaders, so the cost is an
//! **estimate**: stable, comparable between materials, but not a measure of
//! the GPU. It counts the operations of the fragment shader with weights:
//!
//! - the WGSL is read by naga (the parser of wgpu) and every expression the
//!   shader evaluates is weighed ([`expression_weight`]): one unit for an
//!   arithmetic operation, more for the transcendental functions,
//!   [`TEXTURE_SAMPLE_WEIGHT`] for a texture sample, which is counted apart;
//! - calls count the body of the function called; loops count their body as
//!   many times as the bound of their condition says (`i < 16`, a clamp, the
//!   constant argument of the call), [`UNKNOWN_LOOP_ITERATIONS`] when the bound
//!   is not known when compiling; a branch counts its costlier side;
//! - every material pays the shading on top of what it computes itself:
//!   Bevy's lighting for the lit ones ([`LIT_SHADING`]), almost nothing for the
//!   unlit ones ([`UNLIT_SHADING`]).
//!
//! Graph materials are measured on their generated WGSL ([`graph_cost`]);
//! `StandardMaterial` has a base cost that grows with the features it uses
//! ([`standard_cost`]), with the same weights. No Bevy here: the editor and the
//! CLI use this module too.

use crate::material_graph::core::codegen::Compiled;
use crate::material_graph::core::graph::{BlendMode, ShadingModel};

/// What a texture sample weighs against one arithmetic operation.
pub const TEXTURE_SAMPLE_WEIGHT: f32 = 8.0;

/// Iterations counted for a loop whose bound is not known when compiling
/// (a parameter of the material, for example).
pub const UNKNOWN_LOOP_ITERATIONS: f32 = 16.0;

/// The most iterations a loop is counted for.
const MAX_LOOP_ITERATIONS: f32 = 256.0;

/// The cost at which the view turns white: everything above it is "very
/// expensive". The colours of the scale are fractions of it.
pub const COST_SCALE: f32 = 800.0;

/// The weighted operations of a shader.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShaderCost {
    /// Arithmetic and other operations, weighted (texture samples excluded).
    pub instructions: f32,
    /// Texture samples (loads included).
    pub texture_samples: f32,
}

impl ShaderCost {
    pub const fn new(instructions: f32, texture_samples: f32) -> Self {
        Self { instructions, texture_samples }
    }

    /// The single number of the view: instructions plus the weighted samples.
    pub fn total(&self) -> f32 {
        self.instructions + self.texture_samples * TEXTURE_SAMPLE_WEIGHT
    }

    /// [`Self::total`] as a fraction of [`COST_SCALE`] (0 = free, 1 = white).
    pub fn normalized(&self) -> f32 {
        (self.total() / COST_SCALE).max(0.0)
    }

    fn scaled(self, factor: f32) -> Self {
        Self { instructions: self.instructions * factor, texture_samples: self.texture_samples * factor }
    }
}

impl std::ops::Add for ShaderCost {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self { instructions: self.instructions + other.instructions, texture_samples: self.texture_samples + other.texture_samples }
    }
}

impl std::ops::Mul<f32> for ShaderCost {
    type Output = Self;
    fn mul(self, factor: f32) -> Self {
        self.scaled(factor)
    }
}

impl std::ops::AddAssign for ShaderCost {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

/// Bevy's PBR lighting per pixel (one directional light with shadows, the
/// environment light, the clustered lights), paid by every lit material on
/// top of its surface.
pub const LIT_SHADING: ShaderCost = ShaderCost::new(150.0, 4.0);

/// An unlit material: its colour goes to the target as it is.
pub const UNLIT_SHADING: ShaderCost = ShaderCost::new(8.0, 0.0);

/// Blending with what is behind (translucent and additive materials).
const BLEND: ShaderCost = ShaderCost::new(4.0, 0.0);

/// The alpha test of masked materials.
const MASK: ShaderCost = ShaderCost::new(2.0, 0.0);

/// The cost of the fragment entry point `entry` of a WGSL module.
pub fn wgsl_cost(source: &str, entry: &str) -> Result<ShaderCost, String> {
    let module = naga::front::wgsl::parse_str(source).map_err(|error| error.emit_to_string(source))?;
    module_cost(&module, entry)
}

/// The cost of the entry point `entry` of a module already parsed.
pub fn module_cost(module: &naga::Module, entry: &str) -> Result<ShaderCost, String> {
    let entry = module
        .entry_points
        .iter()
        .find(|point| point.name == entry)
        .ok_or_else(|| format!("no entry point named {entry:?}"))?;
    let mut counter = Counter { module, memo: Vec::new() };
    Ok(counter.function(&entry.function, &[]))
}

/// The surface of a graph material (its generated WGSL) plus its shading and blending.
pub fn graph_cost(compiled: &Compiled) -> Result<ShaderCost, String> {
    let surface = wgsl_cost(&compiled.validation_wgsl(), "oxmat_check_fragment")?;
    Ok(surface + shading(compiled.settings.shading, compiled.settings.blend))
}

fn shading(model: ShadingModel, blend: BlendMode) -> ShaderCost {
    let base = match model {
        ShadingModel::Lit => LIT_SHADING,
        ShadingModel::Unlit => UNLIT_SHADING,
    };
    base + match blend {
        BlendMode::Opaque => ShaderCost::default(),
        BlendMode::Masked => MASK,
        BlendMode::Translucent | BlendMode::Additive => BLEND,
    }
}

/// How a material covers what is behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Coverage {
    #[default]
    Opaque,
    Masked,
    /// Translucent, additive, multiplied: the pixels behind are drawn too, and
    /// the costs add up (overdraw).
    Translucent,
}

/// The parallax of a `StandardMaterial` with a depth map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Parallax {
    /// Parallax Occlusion Mapping with this many layers at most.
    Occlusion { layers: f32 },
    /// Relief mapping: the layers, then a binary search of `steps` steps.
    Relief { layers: f32, steps: f32 },
}

/// The features of a `StandardMaterial` that change its cost (`StandardMaterial`
/// itself is Bevy's: the game fills this in).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StandardFeatures {
    pub unlit: bool,
    pub coverage: Coverage,
    pub base_color_texture: bool,
    pub metallic_roughness_texture: bool,
    pub normal_map: bool,
    pub emissive_texture: bool,
    pub occlusion_texture: bool,
    /// Clearcoat on, and how many of its three textures it has.
    pub clearcoat: Option<u32>,
    /// Anisotropy on, and whether it has its texture.
    pub anisotropy: Option<bool>,
    /// Screen-space specular transmission (glass that refracts).
    pub specular_transmission: bool,
    pub diffuse_transmission: bool,
    /// Thickness, specular, specular tint and transmission textures.
    pub extra_textures: u32,
    pub parallax: Option<Parallax>,
}

/// The estimated cost of a `StandardMaterial` with these features, with the
/// same weights as the graphs: each texture is a sample plus the UV
/// transform; a normal map also builds the tangent basis.
pub fn standard_cost(features: &StandardFeatures) -> ShaderCost {
    let texture = ShaderCost::new(2.0, 1.0);
    let mut cost = if features.unlit { UNLIT_SHADING } else { LIT_SHADING };
    let mut textures = features.base_color_texture as u32 + features.emissive_texture as u32;
    // Vertex colour, base colour, emissive: always there.
    cost += ShaderCost::new(6.0, 0.0);
    if !features.unlit {
        textures += features.metallic_roughness_texture as u32 + features.occlusion_texture as u32 + features.extra_textures;
        if features.normal_map {
            cost += ShaderCost::new(14.0, 1.0);
        }
        if let Some(clearcoat_textures) = features.clearcoat {
            // A second specular lobe with its own normal.
            cost += ShaderCost::new(40.0, 0.0);
            textures += clearcoat_textures;
        }
        if let Some(texture) = features.anisotropy {
            cost += ShaderCost::new(24.0, 0.0);
            textures += texture as u32;
        }
        if features.specular_transmission {
            // The refracted scene read from the screen, a few taps.
            cost += ShaderCost::new(60.0, 8.0);
        }
        if features.diffuse_transmission {
            cost += ShaderCost::new(30.0, 0.0);
        }
    }
    if textures > 0 || features.normal_map {
        cost += ShaderCost::new(4.0, 0.0);
    }
    cost += texture.scaled(textures as f32);
    if let Some(parallax) = features.parallax {
        // One sample of the depth map per layer, then the intersection.
        let layer = ShaderCost::new(5.0, 1.0);
        cost += ShaderCost::new(20.0, 0.0);
        cost += match parallax {
            Parallax::Occlusion { layers } => layer.scaled(layers.max(1.0)),
            Parallax::Relief { layers, steps } => layer.scaled(layers.max(1.0)) + ShaderCost::new(6.0, 1.0).scaled(steps.max(0.0)),
        };
    }
    cost + match features.coverage {
        Coverage::Opaque => ShaderCost::default(),
        Coverage::Masked => MASK,
        Coverage::Translucent => BLEND,
    }
}

/// The colour of a normalized cost (0 = free, 1 = [`COST_SCALE`]), as the view
/// draws it, in linear RGB: green, yellow, red, then pink to white beyond the
/// scale. The view's shader has the same ramp (`shader_complexity.wesl`).
pub fn cost_color(normalized: f32) -> [f32; 3] {
    const STOPS: [(f32, [f32; 3]); 6] = [
        (0.0, [0.0, 0.18, 0.0]),
        (0.25, [0.0, 0.85, 0.0]),
        (0.5, [0.95, 0.9, 0.0]),
        (0.75, [1.0, 0.1, 0.0]),
        (1.0, [1.0, 0.25, 0.6]),
        (1.5, [1.0, 1.0, 1.0]),
    ];
    let t = normalized.max(0.0);
    for pair in STOPS.windows(2) {
        let ((a, ca), (b, cb)) = (pair[0], pair[1]);
        if t <= b {
            let f = (t - a) / (b - a);
            return [ca[0] + (cb[0] - ca[0]) * f, ca[1] + (cb[1] - ca[1]) * f, ca[2] + (cb[2] - ca[2]) * f];
        }
    }
    STOPS[STOPS.len() - 1].1
}

/// What an expression weighs, texture samples apart.
fn expression_weight(expression: &naga::Expression) -> ShaderCost {
    use naga::{Expression as E, MathFunction as M};
    let ops = |n: f32| ShaderCost::new(n, 0.0);
    match expression {
        E::ImageSample { .. } => ShaderCost::new(0.0, 1.0),
        E::ImageLoad { .. } => ShaderCost::new(0.0, 1.0),
        E::ImageQuery { .. } | E::ArrayLength(_) => ops(1.0),
        E::Unary { .. } | E::Binary { .. } | E::Select { .. } | E::Relational { .. } | E::Derivative { .. } => ops(1.0),
        E::As { convert: Some(_), .. } => ops(1.0),
        E::Math { fun, .. } => ops(match fun {
            M::Sin | M::Cos | M::Tan | M::Sinh | M::Cosh | M::Tanh | M::Asin | M::Acos | M::Atan | M::Atan2 | M::Asinh | M::Acosh | M::Atanh => 4.0,
            M::Exp | M::Exp2 | M::Log | M::Log2 => 4.0,
            M::Pow => 8.0,
            M::Sqrt | M::InverseSqrt => 2.0,
            M::Normalize | M::Distance | M::Refract => 3.0,
            M::Length | M::Cross | M::Reflect | M::FaceForward | M::SmoothStep | M::Modf | M::Frexp => 2.0,
            M::Inverse => 16.0,
            M::Determinant | M::Outer => 4.0,
            M::Transpose => 0.0,
            _ => 1.0,
        }),
        // Moves, constants, accesses, loads: no cost of their own.
        _ => ShaderCost::default(),
    }
}

/// Counts the cost of the functions, each function once per set of known
/// arguments.
struct Counter<'m> {
    module: &'m naga::Module,
    memo: Vec<(naga::Handle<naga::Function>, Vec<Option<f32>>, ShaderCost)>,
}

impl<'m> Counter<'m> {
    fn function(&mut self, function: &naga::Function, arguments: &[Option<f32>]) -> ShaderCost {
        let scope = Scope { function, arguments };
        self.block(&scope, &function.body)
    }

    fn call(&mut self, handle: naga::Handle<naga::Function>, arguments: Vec<Option<f32>>) -> ShaderCost {
        if let Some((_, _, cost)) = self.memo.iter().find(|(h, a, _)| *h == handle && *a == arguments) {
            return *cost;
        }
        let module = self.module;
        let cost = self.function(&module.functions[handle], &arguments);
        self.memo.push((handle, arguments, cost));
        cost
    }

    fn block(&mut self, scope: &Scope<'_>, block: &naga::Block) -> ShaderCost {
        use naga::Statement as S;
        let mut cost = ShaderCost::default();
        // The values stored so far in this block in local variables: the
        // start of a loop counter declared with a value naga does not fold.
        let mut stores = Vec::new();
        for statement in block.iter() {
            if let S::Store { pointer, value } = statement
                && let naga::Expression::LocalVariable(variable) = scope.function.expressions[*pointer]
            {
                stores.push((variable, *value));
            }
            cost += match statement {
                S::Emit(range) => range.clone().map(|handle| expression_weight(&scope.function.expressions[handle])).fold(ShaderCost::default(), |a, b| a + b),
                S::Block(inner) => self.block(scope, inner),
                S::If { accept, reject, .. } => {
                    let (accept, reject) = (self.block(scope, accept), self.block(scope, reject));
                    // The costlier side: divergent pixels run both, uniform ones one.
                    if accept.total() >= reject.total() { accept } else { reject }
                }
                S::Switch { cases, .. } => cases.iter().map(|case| self.block(scope, &case.body)).fold(ShaderCost::default(), |a, b| if b.total() > a.total() { b } else { a }),
                S::Loop { body, continuing, .. } => {
                    let iterations = loop_iterations(self.module, scope, &stores, body).unwrap_or(UNKNOWN_LOOP_ITERATIONS);
                    (self.block(scope, body) + self.block(scope, continuing)).scaled(iterations)
                }
                S::Call { function, arguments, .. } => {
                    let known = arguments.iter().map(|&argument| evaluate(self.module, scope, argument)).collect();
                    // The call itself: arguments in, result out.
                    self.call(*function, known) + ShaderCost::new(1.0, 0.0)
                }
                S::ImageStore { .. } | S::Atomic { .. } | S::ImageAtomic { .. } => ShaderCost::new(2.0, 0.0),
                _ => ShaderCost::default(),
            };
        }
        cost
    }
}

/// A function being counted and the values of its arguments known at the call.
struct Scope<'f> {
    function: &'f naga::Function,
    arguments: &'f [Option<f32>],
}

/// How many times a loop runs, from the condition naga puts at the top of the
/// body of a `for` or a `while` (`if cond {} else { break; }`).
fn loop_iterations(module: &naga::Module, scope: &Scope<'_>, stores: &Stores, body: &naga::Block) -> Option<f32> {
    let condition = body.iter().find_map(|statement| match statement {
        naga::Statement::Emit(_) => None,
        naga::Statement::If { condition, accept, reject } if accept.is_empty() && matches!(reject.first(), Some(naga::Statement::Break)) => Some(Some(*condition)),
        _ => Some(None),
    })??;
    iterations_of(module, scope, stores, condition).map(|n| n.clamp(1.0, MAX_LOOP_ITERATIONS))
}

/// The iterations a loop condition allows: `i < n` (or `<=`, or mirrored) with
/// `i` a local variable that starts at a known value; with `&&` the smaller of
/// the sides that are known.
fn iterations_of(module: &naga::Module, scope: &Scope<'_>, stores: &Stores, condition: naga::Handle<naga::Expression>) -> Option<f32> {
    use naga::BinaryOperator as B;
    let naga::Expression::Binary { op, left, right } = scope.function.expressions[condition] else { return None };
    match op {
        B::LogicalAnd => match (iterations_of(module, scope, stores, left), iterations_of(module, scope, stores, right)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        },
        B::Less | B::LessEqual | B::Greater | B::GreaterEqual => {
            // The counter on the left (`i < n`) or on the right (`n > i`).
            let (counter, bound, inclusive) = match (counter_start(module, scope, stores, left), counter_start(module, scope, stores, right)) {
                (Some(start), _) if matches!(op, B::Less | B::LessEqual) => (start, right, op == B::LessEqual),
                (_, Some(start)) if matches!(op, B::Greater | B::GreaterEqual) => (start, left, op == B::GreaterEqual),
                _ => return None,
            };
            let bound = evaluate(module, scope, bound)?;
            Some((bound - counter + if inclusive { 1.0 } else { 0.0 }).floor().max(0.0))
        }
        _ => None,
    }
}

/// Values stored in local variables before a statement, in its block.
type Stores = Vec<(naga::Handle<naga::LocalVariable>, naga::Handle<naga::Expression>)>;

/// The start value of a loop counter: `expression` loads a local variable whose
/// initial value is known, as its declaration or the last store before the
/// loop (0 when it has none).
fn counter_start(module: &naga::Module, scope: &Scope<'_>, stores: &Stores, expression: naga::Handle<naga::Expression>) -> Option<f32> {
    let naga::Expression::Load { pointer } = scope.function.expressions[expression] else { return None };
    let naga::Expression::LocalVariable(variable) = scope.function.expressions[pointer] else { return None };
    if let Some(&(_, value)) = stores.iter().rev().find(|(stored, _)| *stored == variable) {
        return evaluate(module, scope, value);
    }
    match scope.function.local_variables[variable].init {
        Some(init) => evaluate(module, scope, init),
        None => Some(0.0),
    }
}

/// The value of an expression when it is known when compiling, for loop
/// bounds: literals, constants, constant arguments, the arithmetic between
/// them. A `clamp` of an unknown value counts as its upper end, no more than
/// [`UNKNOWN_LOOP_ITERATIONS`].
fn evaluate(module: &naga::Module, scope: &Scope<'_>, expression: naga::Handle<naga::Expression>) -> Option<f32> {
    evaluate_in(module, &scope.function.expressions, Some(scope), expression, 0)
}

fn evaluate_in(
    module: &naga::Module,
    arena: &naga::Arena<naga::Expression>,
    scope: Option<&Scope<'_>>,
    expression: naga::Handle<naga::Expression>,
    depth: u32,
) -> Option<f32> {
    use naga::{BinaryOperator as B, Expression as E, Literal as L, MathFunction as M};
    if depth > 32 {
        return None;
    }
    let value = |handle| evaluate_in(module, arena, scope, handle, depth + 1);
    match arena[expression] {
        E::Literal(literal) => match literal {
            L::F32(v) => Some(v),
            L::F64(v) => Some(v as f32),
            L::F16(v) => Some(f32::from(v)),
            L::I32(v) => Some(v as f32),
            L::U32(v) => Some(v as f32),
            L::I64(v) => Some(v as f32),
            L::U64(v) => Some(v as f32),
            L::AbstractInt(v) => Some(v as f32),
            L::AbstractFloat(v) => Some(v as f32),
            L::U16(v) => Some(v as f32),
            L::I16(v) => Some(v as f32),
            L::Bool(_) => None,
        },
        E::Constant(constant) => evaluate_in(module, &module.global_expressions, None, module.constants[constant].init, depth + 1),
        E::ZeroValue(_) => Some(0.0),
        E::FunctionArgument(index) => scope.and_then(|scope| scope.arguments.get(index as usize).copied().flatten()),
        E::As { expr, kind, .. } => {
            let v = value(expr)?;
            Some(if matches!(kind, naga::ScalarKind::Sint | naga::ScalarKind::Uint) { v.trunc() } else { v })
        }
        E::Unary { op: naga::UnaryOperator::Negate, expr } => value(expr).map(|v| -v),
        E::Binary { op, left, right } => {
            let (a, b) = (value(left)?, value(right)?);
            match op {
                B::Add => Some(a + b),
                B::Subtract => Some(a - b),
                B::Multiply => Some(a * b),
                B::Divide if b != 0.0 => Some(a / b),
                _ => None,
            }
        }
        E::Math { fun, arg, arg1, arg2, .. } => match fun {
            M::Clamp => {
                let high = arg2.and_then(value);
                match (value(arg), arg1.and_then(value), high) {
                    (Some(v), Some(low), Some(high)) => Some(v.clamp(low.min(high), high)),
                    (None, _, Some(high)) => Some(high.min(UNKNOWN_LOOP_ITERATIONS)),
                    _ => None,
                }
            }
            M::Min => match (value(arg), arg1.and_then(value)) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
            M::Max => Some(value(arg)?.max(arg1.and_then(value)?)),
            // Between two known ends: the larger.
            M::Mix => Some(value(arg)?.max(arg1.and_then(value)?)),
            M::Floor => value(arg).map(f32::floor),
            M::Ceil => value(arg).map(f32::ceil),
            M::Round => value(arg).map(f32::round),
            M::Abs => value(arg).map(f32::abs),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cost(source: &str) -> ShaderCost {
        wgsl_cost(source, "main").unwrap_or_else(|error| panic!("{error}"))
    }

    const TEXTURE: &str = "@group(0) @binding(0) var t: texture_2d<f32>;\n@group(0) @binding(1) var s: sampler;\n";

    #[test]
    fn a_sample_weighs_more_than_arithmetic() {
        let math = cost("@fragment fn main(@location(0) x: f32) -> @location(0) vec4<f32> { return vec4<f32>(x * 2.0 + 1.0); }");
        assert_eq!(math.texture_samples, 0.0);
        assert!(math.instructions >= 2.0);
        let sampled = cost(&format!(
            "{TEXTURE}@fragment fn main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{ return textureSample(t, s, uv) * 2.0; }}"
        ));
        assert_eq!(sampled.texture_samples, 1.0);
        assert!(sampled.total() > math.total());
    }

    #[test]
    fn loops_count_their_bound() {
        let looped = |bound: &str| {
            cost(&format!(
                "{TEXTURE}@fragment fn main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
                    var sum = vec4<f32>(0.0);
                    for (var i = 0; i < {bound}; i++) {{ sum += textureSample(t, s, uv + f32(i)); }}
                    return sum;
                }}"
            ))
        };
        assert_eq!(looped("8").texture_samples, 8.0);
        assert_eq!(looped("32").texture_samples, 32.0);
        // A bound in a clamp counts as the upper end (when below the unknown default).
        assert_eq!(looped("i32(clamp(uv.x, 0.0, 4.0))").texture_samples, 4.0);
        // Unknown: the default.
        assert_eq!(looped("i32(uv.x)").texture_samples, UNKNOWN_LOOP_ITERATIONS);
    }

    #[test]
    fn inclusive_loops_from_negative_starts() {
        let c = cost(&format!(
            "{TEXTURE}@fragment fn main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
                var sum = vec4<f32>(0.0);
                for (var x: i32 = -1; x <= 1; x++) {{
                    for (var y: i32 = -1; y <= 1; y++) {{ sum += textureSample(t, s, uv + vec2<f32>(f32(x), f32(y))); }}
                }}
                return sum;
            }}"
        ));
        assert_eq!(c.texture_samples, 9.0);
    }

    #[test]
    fn calls_pass_constant_arguments_to_loop_bounds() {
        let c = cost(&format!(
            "{TEXTURE}fn taps(uv: vec2<f32>, n: i32) -> vec4<f32> {{
                var sum = vec4<f32>(0.0);
                for (var i: i32 = 0; i < n; i++) {{ sum += textureSample(t, s, uv * f32(i)); }}
                return sum;
            }}
            @fragment fn main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{ return taps(uv, 5) + taps(uv, 3); }}"
        ));
        assert_eq!(c.texture_samples, 8.0);
    }

    #[test]
    fn branches_count_the_costlier_side() {
        let c = cost(&format!(
            "{TEXTURE}@fragment fn main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
                var color = vec4<f32>(0.0);
                if uv.x > 0.5 {{ color = textureSample(t, s, uv) + textureSample(t, s, uv * 2.0); }} else {{ color = vec4<f32>(uv, 0.0, 1.0); }}
                return color;
            }}"
        ));
        assert_eq!(c.texture_samples, 2.0);
    }

    #[test]
    fn standard_features_add_up() {
        let plain = standard_cost(&StandardFeatures::default());
        let textured = standard_cost(&StandardFeatures { base_color_texture: true, normal_map: true, metallic_roughness_texture: true, ..Default::default() });
        let glass = standard_cost(&StandardFeatures { specular_transmission: true, coverage: Coverage::Translucent, ..Default::default() });
        let parallax = standard_cost(&StandardFeatures { parallax: Some(Parallax::Occlusion { layers: 16.0 }), ..Default::default() });
        let unlit = standard_cost(&StandardFeatures { unlit: true, ..Default::default() });
        assert!(unlit.total() < plain.total());
        assert!(plain.total() < textured.total());
        assert!(textured.total() < glass.total());
        assert!(textured.total() < parallax.total());
        assert_eq!(textured.texture_samples, LIT_SHADING.texture_samples + 3.0);
        // A plain lit material sits in the green part of the scale.
        assert!(plain.normalized() < 0.3, "{}", plain.normalized());
    }

    #[test]
    fn example_graphs_are_measured() {
        use crate::material_graph::core::codegen::{CompileOptions, NoFunctions, compile};
        use crate::material_graph::core::examples;
        let measure = |graph| graph_cost(&compile(&graph, &NoFunctions, &CompileOptions::default()).expect("the example compiles")).expect("naga reads it");
        let plain = measure(crate::material_graph::core::MaterialGraph::new_material());
        let stone = measure(examples::stone());
        let lava = measure(examples::lava());
        let water = measure(examples::water());
        let foliage = measure(examples::foliage());
        for (name, cost) in [("plain", plain), ("stone", stone), ("lava", lava), ("water", water), ("foliage", foliage)] {
            println!("{name}: {:.0} ({:.0} instructions, {:.0} samples, {:.2} of the scale)", cost.total(), cost.instructions, cost.texture_samples, cost.normalized());
        }
        // A graph that only sets constants costs its shading.
        assert!(plain.total() < LIT_SHADING.total() + 30.0, "{plain:?}");
        // Triplanar: three samples for the colour, three for the normal.
        assert!(stone.texture_samples >= LIT_SHADING.texture_samples + 6.0, "{stone:?}");
        // Fractal noise in loops costs more than the triplanar rock.
        assert!(lava.total() > stone.total(), "{lava:?} {stone:?}");
    }

    #[test]
    fn the_ramp_goes_from_green_to_white() {
        let green = cost_color(0.25);
        assert!(green[1] > green[0] && green[1] > green[2]);
        let red = cost_color(0.75);
        assert!(red[0] > red[1]);
        assert_eq!(cost_color(5.0), [1.0, 1.0, 1.0]);
    }
}
