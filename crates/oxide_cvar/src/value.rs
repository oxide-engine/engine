//! Types of console variable values and conversion from and to text.
//!
//! All values pass as text (command line, file, console, JSON
//! of the control API): here it is decided which text is valid for each type and how
//! it is written into a reflected field.

use bevy::reflect::enums::{DynamicEnum, DynamicVariant, EnumInfo, VariantInfo};
use bevy::reflect::{PartialReflect, ReflectRef, TypeInfo};
use serde::Serialize;
use std::fmt;

/// The type of a console variable, derived from the field's type.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CvarKind {
    Bool,
    Int { primitive: IntType },
    Float { double: bool },
    /// Enum with only variants without data: the value is the variant's name.
    Enum { variants: Vec<&'static str> },
    String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IntType {
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
}

impl IntType {
    fn bounds(self) -> (i128, i128) {
        match self {
            Self::I8 => (i8::MIN as i128, i8::MAX as i128),
            Self::I16 => (i16::MIN as i128, i16::MAX as i128),
            Self::I32 => (i32::MIN as i128, i32::MAX as i128),
            Self::I64 => (i64::MIN as i128, i64::MAX as i128),
            Self::Isize => (isize::MIN as i128, isize::MAX as i128),
            Self::U8 => (0, u8::MAX as i128),
            Self::U16 => (0, u16::MAX as i128),
            Self::U32 => (0, u32::MAX as i128),
            Self::U64 => (0, u64::MAX as i128),
            Self::Usize => (0, usize::MAX as i128),
        }
    }
}

/// Value already converted from text and checked.
#[derive(Clone, Debug, PartialEq)]
pub enum CvarValue {
    Bool(bool),
    Int(i128),
    Float(f64),
    Enum(&'static str),
    String(String),
}

impl fmt::Display for CvarValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(value) => write!(f, "{}", if *value { "1" } else { "0" }),
            Self::Int(value) => write!(f, "{value}"),
            Self::Float(value) => write!(f, "{value}"),
            Self::Enum(name) => f.write_str(name),
            Self::String(text) => f.write_str(text),
        }
    }
}

impl CvarKind {
    /// The type of a field, if it is one that a console variable can
    /// handle. Nested structs are handled by whoever registers, descending into the fields.
    pub fn of(info: &TypeInfo) -> Option<Self> {
        macro_rules! int {
            ($($ty:ty => $variant:ident),*) => {
                $(if info.is::<$ty>() { return Some(Self::Int { primitive: IntType::$variant }); })*
            };
        }
        if info.is::<bool>() {
            return Some(Self::Bool);
        }
        int!(i8 => I8, i16 => I16, i32 => I32, i64 => I64, isize => Isize,
             u8 => U8, u16 => U16, u32 => U32, u64 => U64, usize => Usize);
        if info.is::<f32>() {
            return Some(Self::Float { double: false });
        }
        if info.is::<f64>() {
            return Some(Self::Float { double: true });
        }
        if info.is::<String>() {
            return Some(Self::String);
        }
        if let TypeInfo::Enum(info) = info {
            return unit_variants(info).map(|variants| Self::Enum { variants });
        }
        None
    }

    /// Short name of the type, for help and errors.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int { .. } => "int",
            Self::Float { .. } => "float",
            Self::Enum { .. } => "enum",
            Self::String => "string",
        }
    }

    /// Converts text into a value of this type. Spaces at the sides and
    /// letter case do not matter (except for strings, which stay as they were).
    pub fn parse(&self, text: &str) -> Result<CvarValue, String> {
        let trimmed = text.trim();
        match self {
            Self::Bool => match trimmed.to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => Ok(CvarValue::Bool(true)),
                "0" | "false" | "off" | "no" => Ok(CvarValue::Bool(false)),
                _ => Err(format!("'{trimmed}' is not a bool (allowed: 0, 1, true, false, on, off)")),
            },
            Self::Int { primitive } => {
                let value: i128 = trimmed.parse().map_err(|_| format!("'{trimmed}' is not an integer"))?;
                let (min, max) = primitive.bounds();
                if value < min || value > max {
                    return Err(format!("{value} is outside the type's limits ({min}..={max})"));
                }
                Ok(CvarValue::Int(value))
            }
            Self::Float { .. } => {
                let value: f64 = trimmed.parse().map_err(|_| format!("'{trimmed}' is not a number"))?;
                if !value.is_finite() {
                    return Err(format!("'{trimmed}' is not a finite number"));
                }
                Ok(CvarValue::Float(value))
            }
            // The variant's name or its position (`sg.shadows 0` = Low).
            Self::Enum { variants } => variants
                .iter()
                .find(|name| name.eq_ignore_ascii_case(trimmed))
                .or_else(|| trimmed.parse::<usize>().ok().and_then(|index| variants.get(index)))
                .map(|name| CvarValue::Enum(name))
                .ok_or_else(|| format!("'{trimmed}' is not a valid value (allowed: {})", variants.join(", "))),
            Self::String => Ok(CvarValue::String(text.to_owned())),
        }
    }

    /// Reads the current value of a field of this type.
    pub fn read(&self, field: &dyn PartialReflect) -> Option<CvarValue> {
        macro_rules! int {
            ($($ty:ty),*) => {
                $(if let Some(value) = field.try_downcast_ref::<$ty>() { return Some(CvarValue::Int(*value as i128)); })*
            };
        }
        match self {
            Self::Bool => field.try_downcast_ref::<bool>().map(|value| CvarValue::Bool(*value)),
            Self::Int { .. } => {
                int!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);
                None
            }
            Self::Float { .. } => field
                .try_downcast_ref::<f32>()
                .map(|value| CvarValue::Float(*value as f64))
                .or_else(|| field.try_downcast_ref::<f64>().map(|value| CvarValue::Float(*value))),
            Self::Enum { variants } => match field.reflect_ref() {
                ReflectRef::Enum(value) => {
                    let name = value.variant_name();
                    variants.iter().find(|candidate| **candidate == name).map(|name| CvarValue::Enum(name))
                }
                _ => None,
            },
            Self::String => field.try_downcast_ref::<String>().map(|value| CvarValue::String(value.clone())),
        }
    }

    /// Writes a value (already passed through [`Self::parse`]) into a field of this type.
    pub fn write(&self, field: &mut dyn PartialReflect, value: &CvarValue) -> Result<(), String> {
        macro_rules! int {
            ($number:expr, $($ty:ty),*) => {
                $(if let Some(slot) = field.try_downcast_mut::<$ty>() {
                    *slot = <$ty>::try_from($number).map_err(|_| format!("{} is out of range", $number))?;
                    return Ok(());
                })*
            };
        }
        match (self, value) {
            (Self::Bool, CvarValue::Bool(value)) => {
                if let Some(slot) = field.try_downcast_mut::<bool>() {
                    *slot = *value;
                    return Ok(());
                }
            }
            (Self::Int { .. }, CvarValue::Int(number)) => {
                let number = *number;
                int!(number, i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);
            }
            (Self::Float { .. }, CvarValue::Float(number)) => {
                if let Some(slot) = field.try_downcast_mut::<f32>() {
                    *slot = *number as f32;
                    return Ok(());
                }
                if let Some(slot) = field.try_downcast_mut::<f64>() {
                    *slot = *number;
                    return Ok(());
                }
            }
            (Self::Enum { .. }, CvarValue::Enum(name)) => {
                let dynamic = DynamicEnum::new(*name, DynamicVariant::Unit);
                return field.try_apply(&dynamic).map_err(|err| err.to_string());
            }
            (Self::String, CvarValue::String(text)) => {
                if let Some(slot) = field.try_downcast_mut::<String>() {
                    slot.clone_from(text);
                    return Ok(());
                }
            }
            _ => {}
        }
        Err(format!("the field is not of type {}", self.label()))
    }
}

/// The names of the variants, if the enum has them all without data.
fn unit_variants(info: &EnumInfo) -> Option<Vec<&'static str>> {
    info.iter()
        .map(|variant| match variant {
            VariantInfo::Unit(unit) => Some(unit.name()),
            _ => None,
        })
        .collect()
}

/// Limits of a numeric value: `#[reflect(@CvarRange::new(0.0, 4.0))]`.
/// A value out of bounds is brought to the limit, with a warning.
#[derive(bevy::reflect::Reflect, Clone, Copy, Debug, PartialEq, Serialize)]
pub struct CvarRange {
    pub min: f64,
    pub max: f64,
}

impl CvarRange {
    pub const fn new(min: f64, max: f64) -> Self {
        Self { min, max }
    }

    /// The value within the limits, and whether it was changed.
    pub fn clamp(&self, value: CvarValue) -> (CvarValue, bool) {
        match value {
            CvarValue::Int(number) => {
                let min = self.min.ceil() as i128;
                let max = self.max.floor() as i128;
                let clamped = number.clamp(min, max);
                (CvarValue::Int(clamped), clamped != number)
            }
            CvarValue::Float(number) => {
                let clamped = number.clamp(self.min, self.max);
                (CvarValue::Float(clamped), clamped != number)
            }
            other => (other, false),
        }
    }
}
