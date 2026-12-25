//! From the game's reflection schema (`registry.schema`) and the values of the
//! components (`world.get_components`) to a tree of editable fields for
//! the inspector.
//!
//! The values arrive in the form the game serializes them: types with
//! `Serialize` (for example `Vec3`, `Quat`) as arrays, the others as objects
//! driven by reflection. The schema says what type each field is; the
//! value says the form it arrived in. Every field carries its own reflection
//! path (`.translation`, `.0`, `.size`) to write it back with
//! `world.mutate_components`.

use serde_json::{Map, Value, json};
use std::collections::HashMap;

pub const COLOR: &str = "bevy_color::color::Color";
/// An easing curve, edited in the curve editor (`curve_editor`).
pub const EASE_CURVE: &str = "oxide_spline::ease::EaseCurve";
const QUAT: &str = "glam::Quat";

/// The schema of all the registered types, by full type name.
#[derive(Default)]
pub struct Schema {
    types: HashMap<String, Value>,
}

impl Schema {
    pub fn from_registry(value: Value) -> Self {
        let types = match value {
            Value::Object(map) => map.into_iter().collect(),
            _ => HashMap::new(),
        };
        Self { types }
    }

    fn get(&self, type_path: &str) -> Option<&Value> {
        self.types.get(type_path)
    }

    /// The paths of all the registered components.
    pub fn component_paths(&self) -> impl Iterator<Item = String> + '_ {
        self.types
            .iter()
            .filter(|(_, schema)| {
                schema
                    .get("reflectTypes")
                    .and_then(Value::as_array)
                    .is_some_and(|types| types.iter().any(|t| t.as_str() == Some("Component")))
            })
            .map(|(path, _)| path.clone())
    }

    /// The short name of a type and its fields, each with the path of its type.
    pub fn fields_of(&self, type_path: &str) -> (String, Vec<(String, Option<String>)>) {
        let schema = self.get(type_path);
        let short = schema.and_then(|schema| schema.get("shortPath")).and_then(Value::as_str);
        let short = short.unwrap_or_else(|| type_path.rsplit("::").next().unwrap_or(type_path));
        (short.to_owned(), schema.map(ordered_properties).unwrap_or_default())
    }

    /// The components that can be added from "Add Component": registered
    /// with `ReflectComponent` and `ReflectDefault`, in short name order.
    pub fn addable_components(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .types
            .iter()
            .filter(|(_, schema)| {
                let reflect = schema.get("reflectTypes").and_then(Value::as_array);
                let has = |name: &str| reflect.is_some_and(|types| types.iter().any(|t| t.as_str() == Some(name)));
                has("Component") && has("Default")
            })
            .map(|(type_path, _)| type_path.clone())
            .collect();
        let short = |path: &str| path.rsplit("::").next().unwrap_or(path).to_lowercase();
        out.sort_by(|a, b| short(a).cmp(&short(b)).then(a.cmp(b)));
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub label: String,
    /// Reflection path inside the component; empty for the whole component.
    pub path: String,
    pub kind: FieldKind,
    /// The value as it arrived, to be written back with the same keys.
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    Float(f64),
    Int(i64),
    Bool(bool),
    Text(String),
    /// Vector of numbers in array form (`Vec2`, `Vec3`, `Vec4`...).
    Vector { values: Vec<f64>, labels: Vec<String> },
    /// Quaternione `[x, y, z, w]`, mostrato in gradi euleriani.
    Rotation([f64; 4]),
    /// `Color`: a variant (`Srgba`, `LinearRgba`...) with four channels.
    Color { variant: String, channels: Vec<(String, f64)> },
    /// An easing curve (`EaseCurve`).
    Curve(oxide_curve::Ease),
    /// Enum without data: a choice among names.
    Choice { selected: String, options: Vec<String> },
    Group(Vec<Field>),
    /// A list: the elements and, if one can be made, a new element.
    List { items: Vec<Field>, new: Option<Value> },
    ReadOnly(String),
}

fn type_ref(field_schema: &Value) -> Option<&str> {
    field_schema
        .get("type")
        .and_then(|ty| ty.get("$ref"))
        .and_then(Value::as_str)
        .map(|reference| reference.trim_start_matches("#/$defs/"))
}

/// The fields of a struct in declared order (that of `required`), then
/// any others in alphabetical order.
fn ordered_properties(schema: &Value) -> Vec<(String, Option<String>)> {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut names: Vec<String> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|required| required.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let mut rest: Vec<String> = properties.keys().filter(|key| !names.contains(key)).cloned().collect();
    rest.sort();
    names.extend(rest);
    names
        .into_iter()
        .map(|name| {
            let ty = properties.get(&name).and_then(type_ref).map(str::to_owned);
            (name, ty)
        })
        .collect()
}

fn as_numbers(values: &[Value]) -> Option<Vec<f64>> {
    values.iter().map(Value::as_f64).collect()
}

fn summary(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() > 80 {
        let cut: String = text.chars().take(77).collect();
        format!("{cut}…")
    } else {
        text
    }
}

/// Builds the field of a value of type `type_path`.
pub fn build_field(schema: &Schema, type_path: Option<&str>, label: &str, path: &str, value: &Value) -> Field {
    let kind = build_kind(schema, type_path, path, value);
    Field {
        label: label.to_owned(),
        path: path.to_owned(),
        kind,
        raw: value.clone(),
    }
}

fn build_kind(schema: &Schema, type_path: Option<&str>, path: &str, value: &Value) -> FieldKind {
    let type_schema = type_path.and_then(|ty| schema.get(ty));
    let kind = type_schema.and_then(|s| s.get("kind")).and_then(Value::as_str).unwrap_or("");

    if type_path == Some(COLOR)
        && let Some(color) = color_kind(value)
    {
        return color;
    }
    if type_path == Some(EASE_CURVE)
        && let Some(ease) = ease_from(value)
    {
        return FieldKind::Curve(ease);
    }

    // A newtype (`BaseColor(Color)`) is shown as its only field. It may
    // arrive wrapped in a one-element array (reflection) or not (serde).
    if matches!(kind, "TupleStruct" | "Tuple")
        && matches!(value, Value::Object(_) | Value::Array(_))
        && let Some(items) = type_schema.and_then(|s| s.get("prefixItems")).and_then(Value::as_array)
        && items.len() == 1
    {
        let inner = match value {
            Value::Array(values) if values.len() == 1 => &values[0],
            other => other,
        };
        let inner_type = type_ref(&items[0]).map(str::to_owned);
        let child = build_field(schema, inner_type.as_deref(), "", &format!("{path}.0"), inner);
        return FieldKind::Group(vec![child]);
    }

    match value {
        Value::Bool(value) => FieldKind::Bool(*value),
        Value::Number(number) => {
            let is_float = type_schema
                .and_then(|s| s.get("type"))
                .and_then(Value::as_str)
                .map(|ty| ty == "float")
                .unwrap_or(number.is_f64());
            match (is_float, number.as_i64()) {
                (false, Some(int)) => FieldKind::Int(int),
                _ => FieldKind::Float(number.as_f64().unwrap_or_default()),
            }
        }
        Value::String(text) => match unit_variants(type_schema) {
            Some(options) => FieldKind::Choice {
                selected: text.clone(),
                options,
            },
            None => FieldKind::Text(text.clone()),
        },
        Value::Array(items) if kind == "List" => {
            let item_type = type_schema.and_then(|s| s.get("items")).and_then(type_ref);
            let new = items.last().cloned().or_else(|| default_value(schema, item_type?, 0));
            let items = items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    // Whoever has a name presents itself with it.
                    let name = item.get("name").and_then(Value::as_str).filter(|name| !name.is_empty());
                    let label = name.map_or_else(|| index.to_string(), str::to_owned);
                    build_field(schema, item_type, &label, &format!("{path}[{index}]"), item)
                })
                .collect();
            FieldKind::List { items, new }
        }
        Value::Array(items) => {
            if let Some(numbers) = as_numbers(items)
                && (2..=4).contains(&numbers.len())
                && matches!(kind, "Struct" | "Array" | "")
            {
                if type_path == Some(QUAT) && numbers.len() == 4 {
                    return FieldKind::Rotation([numbers[0], numbers[1], numbers[2], numbers[3]]);
                }
                let labels = type_schema
                    .map(ordered_properties)
                    .filter(|props| props.len() == numbers.len())
                    .map(|props| props.into_iter().map(|(name, _)| name).collect())
                    .unwrap_or_else(|| ["x", "y", "z", "w"][..numbers.len()].iter().map(|s| s.to_string()).collect());
                return FieldKind::Vector { values: numbers, labels };
            }
            match kind {
                "TupleStruct" | "Tuple" => {
                    let item_types: Vec<Option<String>> = type_schema
                        .and_then(|s| s.get("prefixItems"))
                        .and_then(Value::as_array)
                        .map(|items| items.iter().map(|item| type_ref(item).map(str::to_owned)).collect())
                        .unwrap_or_default();
                    let children = items
                        .iter()
                        .enumerate()
                        .map(|(index, item)| {
                            let ty = item_types.get(index).cloned().flatten();
                            build_field(schema, ty.as_deref(), &index.to_string(), &format!("{path}.{index}"), item)
                        })
                        .collect();
                    FieldKind::Group(children)
                }
                _ => FieldKind::ReadOnly(summary(value)),
            }
        }
        Value::Object(map) => match kind {
            "Struct" => FieldKind::Group(struct_fields(schema, type_schema, path, map)),
            "Enum" => enum_kind(schema, type_schema, path, map).unwrap_or_else(|| FieldKind::ReadOnly(summary(value))),
            _ => FieldKind::ReadOnly(summary(value)),
        },
        Value::Null => FieldKind::ReadOnly("—".to_owned()),
    }
}

fn struct_fields(schema: &Schema, type_schema: Option<&Value>, path: &str, map: &Map<String, Value>) -> Vec<Field> {
    let properties = type_schema.map(ordered_properties).unwrap_or_default();
    let mut fields: Vec<Field> = properties
        .iter()
        .filter_map(|(name, ty)| {
            let value = map.get(name)?;
            Some(build_field(schema, ty.as_deref(), name, &format!("{path}.{name}"), value))
        })
        .collect();
    // Fields that arrived but are not described by the schema: they are shown anyway.
    for (name, value) in map {
        if !properties.iter().any(|(known, _)| known == name) {
            fields.push(build_field(schema, None, name, &format!("{path}.{name}"), value));
        }
    }
    fields
}

/// A starting value for a type, in the form the game reads it.
fn default_value(schema: &Schema, type_path: &str, depth: usize) -> Option<Value> {
    match type_path {
        "glam::Vec2" => return Some(json!([0.0, 0.0])),
        "glam::Vec3" => return Some(json!([0.0, 0.0, 0.0])),
        "glam::Vec4" => return Some(json!([0.0, 0.0, 0.0, 0.0])),
        QUAT => return Some(json!([0.0, 0.0, 0.0, 1.0])),
        _ if depth > 6 => return None,
        _ => {}
    }
    let ty = schema.get(type_path)?;
    let fields = |of: &Value| -> Option<Value> {
        let mut map = Map::new();
        for (name, ty) in ordered_properties(of) {
            map.insert(name, default_value(schema, &ty?, depth + 1)?);
        }
        Some(Value::Object(map))
    };
    let of_kind = |name: &str| ty.get("kind").and_then(Value::as_str) == Some(name);
    if of_kind("List") {
        return Some(json!([]));
    }
    if of_kind("Struct") {
        return fields(ty);
    }
    if of_kind("Enum") {
        let first = ty.get("oneOf")?.as_array()?.first()?;
        if first.is_string() {
            return Some(first.clone());
        }
        let name = first.get("shortPath")?.as_str()?;
        let content = match (first.get("kind")?.as_str()?, first.get("prefixItems").and_then(Value::as_array)) {
            ("Struct", _) => fields(first)?,
            ("Tuple", Some(items)) if items.len() == 1 => default_value(schema, type_ref(&items[0])?, depth + 1)?,
            _ => return None,
        };
        return Some(json!({ name: content }));
    }
    match ty.get("type")?.as_str()? {
        "float" => Some(json!(0.0)),
        "int" | "uint" => Some(json!(0)),
        "boolean" => Some(json!(false)),
        "string" => Some(json!("")),
        _ => None,
    }
}

fn unit_variants(type_schema: Option<&Value>) -> Option<Vec<String>> {
    let variants = type_schema?.get("oneOf")?.as_array()?;
    let names: Option<Vec<String>> = variants.iter().map(|v| v.as_str().map(str::to_owned)).collect();
    names.filter(|names| !names.is_empty())
}

/// An enum with data arrives as `{ "Variant": content }`.
fn enum_kind(schema: &Schema, type_schema: Option<&Value>, path: &str, map: &Map<String, Value>) -> Option<FieldKind> {
    if map.len() != 1 {
        return None;
    }
    let (variant, content) = map.iter().next()?;
    let variant_schema = type_schema?
        .get("oneOf")?
        .as_array()?
        .iter()
        .find(|candidate| candidate.get("shortPath").and_then(Value::as_str) == Some(variant.as_str()))?;
    let header = Field {
        label: crate::i18n::tr("Variant").to_string(),
        path: String::new(),
        kind: FieldKind::ReadOnly(variant.clone()),
        raw: Value::Null,
    };
    let mut fields = vec![header];
    match (variant_schema.get("kind").and_then(Value::as_str), content) {
        (Some("Struct"), Value::Object(inner)) => fields.extend(struct_fields(schema, Some(variant_schema), path, inner)),
        (Some("Tuple"), Value::Array(items)) => {
            let types: Vec<Option<String>> = variant_schema
                .get("prefixItems")
                .and_then(Value::as_array)
                .map(|items| items.iter().map(|item| type_ref(item).map(str::to_owned)).collect())
                .unwrap_or_default();
            fields.extend(items.iter().enumerate().map(|(index, item)| {
                let ty = types.get(index).cloned().flatten();
                build_field(schema, ty.as_deref(), &index.to_string(), &format!("{path}.{index}"), item)
            }));
        }
        // A newtype variant serialized by serde arrives without an array.
        (Some("Tuple"), single) => {
            let ty = variant_schema
                .get("prefixItems")
                .and_then(Value::as_array)
                .and_then(|items| items.first())
                .and_then(type_ref)
                .map(str::to_owned);
            fields.push(build_field(schema, ty.as_deref(), "0", &format!("{path}.0"), single));
        }
        _ => {}
    }
    Some(FieldKind::Group(fields))
}

/// The curve of an `EaseCurve` value (`{ "start": [x1, y1], "end": [x2, y2] }`).
pub fn ease_from(value: &Value) -> Option<oxide_curve::Ease> {
    let handle = |name: &str| match value.get(name)?.as_array()?.as_slice() {
        [x, y] => Some((x.as_f64()? as f32, y.as_f64()? as f32)),
        _ => None,
    };
    let ((x1, y1), (x2, y2)) = (handle("start")?, handle("end")?);
    Some(oxide_curve::Ease::new(x1, y1, x2, y2))
}

/// The `EaseCurve` value of a curve.
pub fn ease_value(ease: &oxide_curve::Ease) -> Value {
    let round = |x: f32| (f64::from(x) * 1e6).round() / 1e6;
    json!({ "start": [round(ease.x1), round(ease.y1)], "end": [round(ease.x2), round(ease.y2)] })
}

/// A curve written as text (`"Ease Out"`, `"0.4, 0, 0.2, 1"`) for a field that
/// is a curve becomes its value; everything else stays as it is.
pub fn curve_from_text(root: &Field, path: &str, value: Value) -> Result<Value, String> {
    fn find<'a>(field: &'a Field, path: &str) -> Option<&'a Field> {
        match &field.kind {
            _ if field.path == path => Some(field),
            FieldKind::Group(children) => children.iter().find_map(|child| find(child, path)),
            FieldKind::List { items, .. } => items.iter().find_map(|item| find(item, path)),
            _ => None,
        }
    }
    let Value::String(text) = &value else { return Ok(value) };
    if !matches!(find(root, path).map(|field| &field.kind), Some(FieldKind::Curve(_))) {
        return Ok(value);
    }
    let ease = oxide_curve::Ease::parse(text).ok_or_else(|| format!("\"{text}\" is not a curve: a preset (curve.presets) or \"x1, y1, x2, y2\""))?;
    Ok(ease_value(&ease))
}

/// `{"Srgba": {"red": .., "green": .., "blue": .., "alpha": ..}}` e simili.
fn color_kind(value: &Value) -> Option<FieldKind> {
    let map = value.as_object()?;
    if map.len() != 1 {
        return None;
    }
    let (variant, content) = map.iter().next()?;
    // Serde and reflection can wrap the content in a one-element array.
    let content = match content {
        Value::Array(items) if items.len() == 1 => &items[0],
        other => other,
    };
    let channels: Option<Vec<(String, f64)>> = content
        .as_object()?
        .iter()
        .map(|(name, value)| value.as_f64().map(|v| (name.clone(), v)))
        .collect();
    let mut channels = channels?;
    if channels.len() != 4 {
        return None;
    }
    // Stable order: the color channels as the editor knows them, alpha last.
    let rank = |name: &str| match name {
        "red" | "hue" | "lightness" | "x" => 0,
        "green" | "saturation" | "chroma" | "a" | "y" => 1,
        "blue" | "value" | "b" | "z" | "whiteness" | "blackness" => 2,
        "alpha" => 3,
        _ => 2,
    };
    channels.sort_by_key(|(name, _)| rank(name));
    Some(FieldKind::Color {
        variant: variant.clone(),
        channels,
    })
}

/// The new value of a color with a channel changed, in the same form
/// it had arrived in.
pub fn color_with_channel(raw: &Value, channel: &str, value: f64) -> Option<Value> {
    let mut raw = raw.clone();
    let map = raw.as_object_mut()?;
    let content = map.values_mut().next()?;
    let content = match content {
        Value::Array(items) if items.len() == 1 => &mut items[0],
        other => other,
    };
    *content.as_object_mut()?.get_mut(channel)? = json!(value);
    Some(raw)
}

/// The colour as linear RGBA (what the colour picker edits), if the variant
/// is `Srgba` or `LinearRgba`.
pub fn color_linear(raw: &Value) -> Option<[f32; 4]> {
    let FieldKind::Color { variant, channels } = color_kind(raw)? else { return None };
    let get = |name: &str| channels.iter().find(|(n, _)| n == name).map(|(_, v)| *v as f32);
    let (r, g, b, a) = (get("red")?, get("green")?, get("blue")?, get("alpha").unwrap_or(1.0));
    match variant.as_str() {
        "LinearRgba" => Some([r, g, b, a]),
        "Srgba" => Some([srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b), a]),
        _ => None,
    }
}

/// The colour `like` with the linear RGBA `rgba`, in the variant it has
/// (`LinearRgba` stays linear, everything else becomes `Srgba`).
pub fn color_with_linear(like: &Value, rgba: [f32; 4]) -> Value {
    let variant = like.as_object().and_then(|map| map.keys().next()).map(String::as_str).unwrap_or("Srgba");
    let round = |x: f32| f64::from((x * 1e6).round() / 1e6);
    let (variant, [r, g, b]) = match variant {
        "LinearRgba" => ("LinearRgba", [rgba[0], rgba[1], rgba[2]]),
        _ => ("Srgba", [linear_to_srgb(rgba[0]), linear_to_srgb(rgba[1]), linear_to_srgb(rgba[2])]),
    };
    let channels = json!({ "red": round(r), "green": round(g), "blue": round(b), "alpha": round(rgba[3]) });
    // The same wrapping as the value read (reflection may use a one-element array).
    let wrapped = match like.as_object().and_then(|map| map.values().next()) {
        Some(Value::Array(items)) if items.len() == 1 => json!([channels]),
        _ => channels,
    };
    json!({ variant: wrapped })
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Linear to sRGB without clamping: colours brighter than white stay brighter.
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// The fields of a tree by path, with their raw value: the default values of a
/// component, to compare with the fields shown.
pub fn values_by_path(field: &Field, out: &mut HashMap<String, Value>) {
    out.insert(field.path.clone(), field.raw.clone());
    match &field.kind {
        FieldKind::Group(children) => children.iter().for_each(|child| values_by_path(child, out)),
        FieldKind::List { items, .. } => items.iter().for_each(|item| values_by_path(item, out)),
        _ => {}
    }
}

/// Two values read from the game are the same, numbers within a small
/// tolerance (they travel as text and back).
pub fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap_or_default(), b.as_f64().unwrap_or_default());
            (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0)
        }
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b)),
        (Value::Object(a), Value::Object(b)) => a.len() == b.len() && a.iter().all(|(key, a)| b.get(key).is_some_and(|b| same_value(a, b))),
        _ => a == b,
    }
}

/// sRGB color (0..1) to show in the swatch, if the variant is RGB.
pub fn color_preview(variant: &str, channels: &[(String, f64)]) -> Option<[f32; 4]> {
    let get = |name: &str| channels.iter().find(|(n, _)| n == name).map(|(_, v)| *v as f32);
    let (r, g, b, a) = (get("red")?, get("green")?, get("blue")?, get("alpha").unwrap_or(1.0));
    let to_srgb = |c: f32| {
        if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
    };
    match variant {
        "Srgba" => Some([r, g, b, a]),
        "LinearRgba" => Some([to_srgb(r), to_srgb(g), to_srgb(b), a]),
        _ => None,
    }
}

/// The rotation of a camera or light that looks along X, the front of every
/// other entity, with Z up (`oxide_axes::LOOK_FORWARD`).
const LOOK_FORWARD: [f64; 4] = [0.5, -0.5, -0.5, 0.5];

/// Quaternion `[x, y, z, w]` → angles in degrees: roll around X, pitch around Y
/// and yaw around Z, applied in this order (glam's `EulerRot::ZYX`). With
/// `looker` (cameras, lights, stage devices, which look along their own -Z) the
/// angles start from the view along X, so zero is "forward" for them too.
pub fn quat_to_euler_deg(q: [f64; 4], looker: bool) -> [f64; 3] {
    let mut q = normalize(q);
    if looker {
        let [x, y, z, w] = LOOK_FORWARD;
        q = normalize(mul(q, [-x, -y, -z, w]));
    }
    let [x, y, z, w] = q;
    let sin_pitch = 2.0 * (w * y - x * z);
    let pitch = sin_pitch.clamp(-1.0, 1.0).asin();
    let (roll, yaw) = if sin_pitch.abs() < 0.999_999 {
        ((2.0 * (y * z + w * x)).atan2(1.0 - 2.0 * (x * x + y * y)), (2.0 * (x * y + w * z)).atan2(1.0 - 2.0 * (y * y + z * z)))
    } else {
        // Gimbal lock: roll and yaw turn around the same axis.
        (0.0, (2.0 * (w * z - x * y)).atan2(1.0 - 2.0 * (x * x + z * z)))
    };
    // No "-0" in the fields.
    [roll, pitch, yaw].map(|angle| angle.to_degrees() + 0.0)
}

/// Inverse of [`quat_to_euler_deg`].
pub fn euler_deg_to_quat(euler: [f64; 3], looker: bool) -> [f64; 4] {
    let half = |deg: f64| (deg.to_radians() * 0.5).sin_cos();
    let ((sx, cx), (sy, cy), (sz, cz)) = (half(euler[0]), half(euler[1]), half(euler[2]));
    let q = mul(mul([0.0, 0.0, sz, cz], [0.0, sy, 0.0, cy]), [sx, 0.0, 0.0, cx]);
    normalize(if looker { mul(q, LOOK_FORWARD) } else { q })
}

fn mul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

fn normalize(q: [f64; 4]) -> [f64; 4] {
    let length = q.iter().map(|c| c * c).sum::<f64>().sqrt();
    if length < 1e-12 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    q.map(|c| c / length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_to_and_from_linear() {
        let srgb = json!({ "Srgba": { "red": 1.0, "green": 0.5, "blue": 0.0, "alpha": 1.0 } });
        let linear = color_linear(&srgb).unwrap();
        assert!((linear[1] - 0.214).abs() < 1e-3);
        let back = color_with_linear(&srgb, linear);
        assert!(same_value(&back, &srgb), "{back}");
        let wrapped = json!({ "LinearRgba": [{ "red": 0.2, "green": 0.3, "blue": 0.4, "alpha": 0.5 }] });
        assert_eq!(color_linear(&wrapped), Some([0.2, 0.3, 0.4, 0.5]));
        assert!(same_value(&color_with_linear(&wrapped, [0.2, 0.3, 0.4, 0.5]), &wrapped));
        assert!(color_linear(&json!({ "Hsla": { "hue": 1.0, "saturation": 1.0, "lightness": 0.5, "alpha": 1.0 } })).is_none());
    }

    #[test]
    fn values_compare_with_a_tolerance() {
        assert!(same_value(&json!([1.0, 0.0, 2.0]), &json!([1.00000001, 0.0, 2.0])));
        assert!(!same_value(&json!([1.0, 0.0, 2.0]), &json!([1.1, 0.0, 2.0])));
        assert!(same_value(&json!({ "a": 1, "b": "x" }), &json!({ "b": "x", "a": 1.0 })));
        assert!(!same_value(&json!("A"), &json!("B")));
    }

    fn schema() -> Schema {
        Schema::from_registry(json!({
            "f32": { "kind": "Value", "type": "float" },
            "u32": { "kind": "Value", "type": "uint" },
            "bool": { "kind": "Value", "type": "boolean" },
            "String": { "kind": "Value", "type": "string" },
            "Weights": { "kind": "List", "items": {"type": {"$ref": "#/$defs/f32"}} },
            "Parts": { "kind": "List", "items": {"type": {"$ref": "#/$defs/Part"}} },
            "Part": { "kind": "Struct",
                "properties": { "size": {"type": {"$ref": "#/$defs/glam::Vec3"}}, "name": {"type": {"$ref": "#/$defs/String"}} },
                "required": ["size", "name"] },
            "glam::Vec3": { "kind": "Struct", "shortPath": "Vec3",
                "properties": { "x": {"type": {"$ref": "#/$defs/f32"}}, "y": {"type": {"$ref": "#/$defs/f32"}}, "z": {"type": {"$ref": "#/$defs/f32"}} },
                "required": ["x", "y", "z"] },
            "glam::Quat": { "kind": "Struct",
                "properties": { "x": {"type": {"$ref": "#/$defs/f32"}}, "y": {"type": {"$ref": "#/$defs/f32"}}, "z": {"type": {"$ref": "#/$defs/f32"}}, "w": {"type": {"$ref": "#/$defs/f32"}} },
                "required": ["x", "y", "z", "w"] },
            "T": { "kind": "Struct", "shortPath": "Transform",
                "properties": {
                    "translation": {"type": {"$ref": "#/$defs/glam::Vec3"}},
                    "rotation": {"type": {"$ref": "#/$defs/glam::Quat"}},
                    "scale": {"type": {"$ref": "#/$defs/glam::Vec3"}} },
                "required": ["translation", "rotation", "scale"] },
            "Vis": { "kind": "Enum", "type": "string", "oneOf": ["Inherited", "Hidden", "Visible"] },
            "bevy_color::color::Color": { "kind": "Enum", "oneOf": [
                { "kind": "Tuple", "shortPath": "Srgba", "prefixItems": [{"type": {"$ref": "#/$defs/Srgba"}}] } ] },
            "BaseColor": { "kind": "TupleStruct", "prefixItems": [{"type": {"$ref": "#/$defs/bevy_color::color::Color"}}] },
            "Shape": { "kind": "Enum", "oneOf": [
                { "kind": "Struct", "shortPath": "Cuboid", "properties": { "size": {"type": {"$ref": "#/$defs/glam::Vec3"}} }, "required": ["size"] },
                { "kind": "Struct", "shortPath": "Sphere", "properties": { "radius": {"type": {"$ref": "#/$defs/f32"}} }, "required": ["radius"] } ] },
            "Light": { "kind": "Struct",
                "properties": { "illuminance": {"type": {"$ref": "#/$defs/f32"}}, "shadows": {"type": {"$ref": "#/$defs/bool"}}, "cascades": {"type": {"$ref": "#/$defs/u32"}} },
                "required": ["illuminance", "shadows", "cascades"] },
        }))
    }

    #[test]
    fn transform_has_vectors_and_rotation_in_order() {
        let value = json!({ "translation": [1.0, 2.0, 3.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0] });
        let field = build_field(&schema(), Some("T"), "Transform", "", &value);
        let FieldKind::Group(children) = field.kind else { panic!("expected a group") };
        let labels: Vec<_> = children.iter().map(|c| (c.label.as_str(), c.path.as_str())).collect();
        assert_eq!(labels, [("translation", ".translation"), ("rotation", ".rotation"), ("scale", ".scale")]);
        assert_eq!(
            children[0].kind,
            FieldKind::Vector { values: vec![1.0, 2.0, 3.0], labels: vec!["x".into(), "y".into(), "z".into()] }
        );
        assert_eq!(children[1].kind, FieldKind::Rotation([0.0, 0.0, 0.0, 1.0]));
    }

    #[test]
    fn scalars_follow_the_schema() {
        let value = json!({ "illuminance": 10000.0, "shadows": true, "cascades": 4 });
        let field = build_field(&schema(), Some("Light"), "Light", "", &value);
        let FieldKind::Group(children) = field.kind else { panic!() };
        assert_eq!(children[0].kind, FieldKind::Float(10000.0));
        assert_eq!(children[1].kind, FieldKind::Bool(true));
        assert_eq!(children[2].kind, FieldKind::Int(4));
    }

    #[test]
    fn unit_enum_is_a_choice() {
        let field = build_field(&schema(), Some("Vis"), "Visibility", "", &json!("Hidden"));
        assert_eq!(
            field.kind,
            FieldKind::Choice { selected: "Hidden".into(), options: vec!["Inherited".into(), "Hidden".into(), "Visible".into()] }
        );
    }

    #[test]
    fn newtype_color_is_flattened_and_editable() {
        let value = json!([{ "Srgba": { "red": 1.0, "green": 0.5, "blue": 0.25, "alpha": 1.0 } }]);
        let field = build_field(&schema(), Some("BaseColor"), "BaseColor", "", &value);
        let FieldKind::Group(children) = field.kind else { panic!() };
        assert_eq!(children[0].path, ".0");
        let FieldKind::Color { variant, channels } = &children[0].kind else { panic!("expected a color") };
        assert_eq!(variant, "Srgba");
        assert_eq!(channels.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["red", "green", "blue", "alpha"]);
        let updated = color_with_channel(&children[0].raw, "green", 0.0).unwrap();
        assert_eq!(updated, json!({ "Srgba": { "red": 1.0, "green": 0.0, "blue": 0.25, "alpha": 1.0 } }));
        assert_eq!(color_preview(variant, channels), Some([1.0, 0.5, 0.25, 1.0]));
    }

    #[test]
    fn newtype_without_array_is_flattened_too() {
        let value = json!({ "Srgba": { "red": 1.0, "green": 0.5, "blue": 0.25, "alpha": 1.0 } });
        let field = build_field(&schema(), Some("BaseColor"), "BaseColor", "", &value);
        let FieldKind::Group(children) = field.kind else { panic!() };
        assert_eq!(children[0].path, ".0");
        assert!(matches!(children[0].kind, FieldKind::Color { .. }));
    }

    #[test]
    fn lists_are_editable_items() {
        let value = json!([{ "size": [1.0, 2.0, 3.0], "name": "Box" }, { "size": [0.0, 0.0, 0.0], "name": "" }]);
        let field = build_field(&schema(), Some("Parts"), "parts", ".parts", &value);
        let FieldKind::List { items, new } = field.kind else { panic!() };
        assert_eq!(items.iter().map(|item| item.label.as_str()).collect::<Vec<_>>(), ["Box", "1"]);
        let FieldKind::Group(fields) = &items[0].kind else { panic!() };
        assert!(fields.iter().any(|field| field.path == ".parts[0].size"));
        assert_eq!(new, Some(value[1].clone()));
        // From an empty list one starts from the default values.
        let empty = build_field(&schema(), Some("Parts"), "parts", ".parts", &json!([]));
        assert_eq!(empty.kind, FieldKind::List { items: vec![], new: Some(json!({ "size": [0.0, 0.0, 0.0], "name": "" })) });
    }

    #[test]
    fn a_list_of_numbers_is_not_a_vector() {
        let field = build_field(&schema(), Some("Weights"), "", "", &json!([1.0, 2.0]));
        assert!(matches!(field.kind, FieldKind::List { .. }));
    }

    #[test]
    fn enum_with_data_shows_variant_fields() {
        let field = build_field(&schema(), Some("Shape"), "Shape", "", &json!({ "Cuboid": { "size": [1.0, 2.0, 3.0] } }));
        let FieldKind::Group(children) = field.kind else { panic!() };
        assert_eq!(children[0].kind, FieldKind::ReadOnly("Cuboid".into()));
        assert_eq!(children[1].path, ".size");
        assert!(matches!(children[1].kind, FieldKind::Vector { .. }));
    }

    #[test]
    fn euler_round_trip() {
        for euler in [[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [10.0, 20.0, 30.0], [170.0, 60.0, -45.0], [0.0, 89.0, 0.0], [0.0, 90.0, 25.0], [0.0, -90.0, -140.0]] {
            for looker in [false, true] {
                let back = quat_to_euler_deg(euler_deg_to_quat(euler, looker), looker);
                for axis in 0..3 {
                    assert!((back[axis] - euler[axis]).abs() < 1e-4, "{euler:?} → {back:?}");
                }
            }
        }
    }

    #[test]
    fn angles_are_the_ones_of_the_engine() {
        // 90° around Z: forward becomes right.
        let half = std::f64::consts::FRAC_PI_4;
        let q = euler_deg_to_quat([0.0, 0.0, 90.0], false);
        for (value, expected) in q.iter().zip([0.0, 0.0, half.sin(), half.cos()]) {
            assert!((value - expected).abs() < 1e-9);
        }
        // Same order as `oxide_axes::EULER`.
        let expected = oxide_axes::glam::DQuat::from_euler(oxide_axes::EULER, 0.5, -0.3, 0.2);
        let q = euler_deg_to_quat([0.2f64, -0.3, 0.5].map(f64::to_degrees), false);
        assert!(oxide_axes::glam::DQuat::from_array(q).abs_diff_eq(expected, 1e-9));
        // A camera that looks forward has no angles.
        let angles = quat_to_euler_deg(oxide_axes::LOOK_FORWARD.to_array().map(f64::from), true);
        assert!(angles.iter().all(|angle| angle.abs() < 1e-4), "{angles:?}");
        let turned = quat_to_euler_deg(oxide_axes::look_angles(0.5, 0.0).to_array().map(f64::from), true);
        assert!((turned[2] - 0.5f64.to_degrees()).abs() < 1e-3, "{turned:?}");
    }
}
