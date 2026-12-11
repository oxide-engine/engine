//! What the module stack of the effect editor shows: which parameters count
//! with the other values of a module, and which are drawn by a widget of
//! their own (the colour bar, the size curve). The parameters themselves,
//! with names, units and limits, are the tables of
//! `oxide_render::effect_model::modules`.

use oxide_render::effect_model::{Module, ParticleLighting, ShapeKind, VelocityMode};

/// Whether a parameter matters with the other values of its module.
pub fn shown(module: &Module, param: &str) -> bool {
    match module {
        Module::Shape(s) => match param {
            "radius" => !matches!(s.shape, ShapeKind::Point | ShapeKind::Box),
            "size" => s.shape == ShapeKind::Box,
            "axis" => matches!(s.shape, ShapeKind::Hemisphere | ShapeKind::Disc | ShapeKind::Ring),
            "surface" => !matches!(s.shape, ShapeKind::Point | ShapeKind::Ring),
            _ => true,
        },
        Module::Velocity(v) => param != "direction" || v.mode == VelocityMode::Direction,
        Module::Sprite(s) => match param {
            "columns" | "rows" => !s.texture.trim().is_empty() || s.columns * s.rows > 1,
            "fps" => s.columns * s.rows > 1,
            "wrap" => s.lighting == ParticleLighting::Lit,
            _ => true,
        },
        Module::Ribbon(r) => param != "wrap" || r.lighting == ParticleLighting::Lit,
        Module::VectorField(v) => param == "field" || !v.field.trim().is_empty(),
        _ => true,
    }
}

/// Parameters drawn by the colour bar or the size curve instead of a row.
pub fn drawn_by_widget(module: &Module, param: &str) -> bool {
    match module {
        Module::ColorOverLife(_) => matches!(param, "start" | "middle" | "end" | "middle_time"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::effect_model::{MODULE_KINDS, Shape};

    #[test]
    fn every_parameter_name_exists() {
        // The names checked above are parameters of their modules.
        for (key, names) in [
            ("shape", &["radius", "size", "axis", "surface"][..]),
            ("velocity", &["direction"]),
            ("sprite", &["columns", "rows", "fps", "texture", "wrap", "lighting"]),
            ("ribbon", &["wrap", "lighting"]),
            ("vector_field", &["field"]),
            ("color", &["start", "middle", "end", "middle_time"]),
        ] {
            let info = MODULE_KINDS.iter().find(|m| m.key == key).unwrap();
            for name in names {
                assert!(info.param(name).is_some(), "{key}.{name}");
            }
        }
    }

    #[test]
    fn a_box_shows_its_size_and_a_point_nothing() {
        let mut shape = Shape::default();
        let module = Module::Shape(shape.clone());
        assert!(!shown(&module, "radius") && !shown(&module, "size"));
        shape.shape = ShapeKind::Box;
        let module = Module::Shape(shape);
        assert!(shown(&module, "size") && !shown(&module, "radius") && shown(&module, "surface"));
    }

    #[test]
    fn light_wrap_only_when_lit() {
        use oxide_render::effect_model::Sprite;
        let mut sprite = Sprite::default();
        assert!(!shown(&Module::Sprite(sprite.clone()), "wrap") && shown(&Module::Sprite(sprite.clone()), "lighting"));
        sprite.lighting = ParticleLighting::Lit;
        assert!(shown(&Module::Sprite(sprite), "wrap"));
    }
}
