//! I moduli dell'editor degli effetti: quali campi, con quali nomi, unità e
//! limiti degli slider. È una tabella: un campo nuovo è una riga.

use oxide_render::effect_model::{EffectModel, Shape};

/// Uno slider: oltre `max` si va scrivendo il numero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub min: f32,
    pub max: f32,
    /// Oltre 1: più risoluzione sui valori piccoli.
    pub power: f32,
}

pub const fn scale(min: f32, max: f32, power: f32) -> Scale {
    Scale { min, max, power }
}

impl Scale {
    /// Il valore nella posizione `t` (0..1), senza code di cifre.
    pub fn value(self, t: f32) -> f32 {
        let value = self.min + (self.max - self.min) * t.clamp(0., 1.).powf(self.power);
        let digits = match value.abs() {
            x if x < 1. => 1000.,
            x if x < 10. => 100.,
            x if x < 100. => 10.,
            _ => 1.,
        };
        (value * digits).round() / digits
    }

    pub fn position(self, value: f32) -> f32 {
        ((value - self.min) / (self.max - self.min)).clamp(0., 1.).powf(1. / self.power)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Widget {
    Slider(Scale),
    /// Minimo e massimo: ogni particella ne prende uno in mezzo.
    Range { min: Option<f32> },
    Vector { min: Option<f32> },
    /// Valore nel file ed etichetta.
    Choice(&'static [(&'static str, &'static str)]),
    Toggle,
    Color,
    Texture,
    /// La barra dei colori lungo la vita.
    Gradient,
    /// La curva della dimensione lungo la vita.
    SizeCurve,
}

pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub tip: &'static str,
    pub widget: Widget,
    /// Se il campo conta con gli altri valori di adesso.
    pub shown: fn(&EffectModel) -> bool,
}

pub struct Module {
    pub key: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    /// Un campo sì/no che accende il modulo, nella testata.
    pub switch: Option<&'static str>,
    pub fields: &'static [Field],
}

fn always(_: &EffectModel) -> bool {
    true
}

const fn field(name: &'static str, label: &'static str, unit: &'static str, tip: &'static str, widget: Widget) -> Field {
    Field { name, label, unit, tip, widget, shown: always }
}

const fn shown(mut field: Field, shown: fn(&EffectModel) -> bool) -> Field {
    field.shown = shown;
    field
}

fn round_shape(model: &EffectModel) -> bool {
    matches!(model.shape, Shape::Sphere | Shape::Hemisphere)
}

fn flipbook(model: &EffectModel) -> bool {
    model.flipbook_columns * model.flipbook_rows > 1
}

pub const MODULES: &[Module] = &[
    Module {
        key: "emission",
        title: "Emission",
        icon: "fx-emission",
        switch: None,
        fields: &[
            field("spawn_rate", "Spawn Rate", "/s", "New particles every second", Widget::Slider(scale(0., 2000., 3.))),
            field("burst_count", "Burst", "", "Particles released all at once", Widget::Slider(scale(0., 2000., 3.))),
            shown(
                field("burst_interval", "Repeat Burst Every", "s", "Seconds between two bursts. 0 releases a single burst when the effect starts", Widget::Slider(scale(0., 10., 2.))),
                |m| m.burst_count > 0,
            ),
            field("lifetime", "Lifetime", "s", "How long a particle lives: each one takes a time between the two", Widget::Range { min: Some(0.01) }),
            field("capacity", "Max Particles", "", "Particles alive at the same time, at most. Beyond it the oldest disappear", Widget::Slider(scale(1., 100_000., 4.))),
        ],
    },
    Module {
        key: "shape",
        title: "Emitter Shape",
        icon: "fx-shape",
        switch: None,
        fields: &[
            field(
                "shape",
                "Shape",
                "",
                "Where particles are born",
                Widget::Choice(&[("Point", "Point"), ("Cone", "Cone"), ("Sphere", "Sphere"), ("Hemisphere", "Dome"), ("Box", "Box")]),
            ),
            shown(field("shape_radius", "Radius", "m", "Size of the area particles are born in", Widget::Slider(scale(0., 20., 3.))), |m| round_shape(m) || m.shape == Shape::Cone),
            shown(field("box_size", "Box Size", "m", "Width, height and depth of the box", Widget::Vector { min: Some(0.) }), |m| m.shape == Shape::Box),
            shown(field("cone_angle", "Spread", "°", "How much particles open up around the direction. 0 is a straight line, 180 is everywhere", Widget::Slider(scale(0., 180., 1.))), |m| !round_shape(m)),
            shown(field("direction", "Direction", "", "Where particles go. Up is Y", Widget::Vector { min: None }), |m| m.shape != Shape::Sphere),
        ],
    },
    Module {
        key: "motion",
        title: "Motion",
        icon: "fx-motion",
        switch: None,
        fields: &[
            field("speed", "Start Speed", "m/s", "Speed at birth: each particle takes one between the two", Widget::Range { min: None }),
            field("gravity", "Gravity", "m/s²", "A constant push. Earth's gravity is -9.8 on Y; smoke rises with a positive Y", Widget::Vector { min: None }),
            field("drag", "Air Drag", "", "How fast the air slows particles down", Widget::Slider(scale(0., 10., 2.))),
            field("turbulence", "Turbulence", "", "Makes particles swirl", Widget::Slider(scale(0., 20., 2.))),
            field("spin", "Spin", "°/s", "Rotation speed: each particle takes one between the two", Widget::Range { min: None }),
        ],
    },
    Module {
        key: "color",
        title: "Color over Life",
        icon: "fx-color",
        switch: None,
        fields: &[
            field("color_start", "Color", "", "", Widget::Gradient),
            field("intensity", "Brightness", "×", "Multiplies the color. Above 1 particles glow: use it for fire and sparks", Widget::Slider(scale(0., 100., 3.))),
        ],
    },
    Module {
        key: "size",
        title: "Size over Life",
        icon: "fx-size",
        switch: None,
        fields: &[
            field("size_start", "Size", "", "", Widget::SizeCurve),
            field("size_start", "At Birth", "m", "Size of a new particle", Widget::Slider(scale(0., 10., 3.))),
            field("size_end", "At Death", "m", "Size of a particle at the end of its life", Widget::Slider(scale(0., 10., 3.))),
            field("size_random", "Variation", "", "How much particles differ in size. 0: all the same", Widget::Slider(scale(0., 1., 1.))),
            field("stretch", "Stretch", "", "Lengthens particles along their motion, like sparks. 0: never", Widget::Slider(scale(0., 2., 2.))),
        ],
    },
    Module {
        key: "texture",
        title: "Texture & Flipbook",
        icon: "texture",
        switch: None,
        fields: &[
            field("texture", "Texture", "", "The picture on each particle. Empty: a soft disc", Widget::Texture),
            shown(field("flipbook_columns", "Columns", "", "Frames side by side in the texture, for an animated one", Widget::Slider(scale(1., 16., 1.))), |m| !m.texture.is_empty() || flipbook(m)),
            shown(field("flipbook_rows", "Rows", "", "Rows of frames in the texture", Widget::Slider(scale(1., 16., 1.))), |m| !m.texture.is_empty() || flipbook(m)),
            shown(field("flipbook_fps", "Frame Rate", "fps", "Frames per second. 0 plays them all once along the particle's life", Widget::Slider(scale(0., 60., 1.))), flipbook),
        ],
    },
    Module {
        key: "blending",
        title: "Blending",
        icon: "fx-blending",
        switch: None,
        fields: &[
            field("blend", "Mode", "", "Glow adds light to what is behind: fire, sparks, magic. Solid covers it: smoke, dust", Widget::Choice(&[("Additive", "Glow"), ("Alpha", "Solid")])),
            field("soft_distance", "Soft Edges", "m", "Fades particles near surfaces, so they don't show a hard cut. 0: off", Widget::Slider(scale(0., 5., 2.))),
        ],
    },
    Module {
        key: "light",
        title: "Light",
        icon: "light-point",
        switch: Some("light.enabled"),
        fields: &[
            field("light.color", "Color", "", "Color of the light the effect casts around it", Widget::Color),
            field("light.intensity", "Intensity", "lm", "How bright the light is, in lumens", Widget::Slider(scale(0., 1_000_000., 4.))),
            field("light.range", "Range", "m", "How far the light reaches", Widget::Slider(scale(0., 100., 2.))),
            field("light.flicker", "Flicker", "", "0: steady. 1: trembles like a fire", Widget::Slider(scale(0., 1., 1.))),
            field("light.shadows", "Cast Shadows", "", "Things near the effect cast a shadow. It costs more", Widget::Toggle),
        ],
    },
];

/// Il valore più basso e più alto che un campo accetta (numeri e trascinamenti).
pub fn limits(name: &str) -> (Option<f32>, Option<f32>) {
    match name {
        "capacity" => (Some(1.), Some(1_000_000.)),
        "flipbook_columns" | "flipbook_rows" => (Some(1.), Some(64.)),
        "cone_angle" => (Some(0.), Some(180.)),
        "size_random" | "light.flicker" | "color_mid_time" => (Some(0.), Some(1.)),
        _ => (Some(0.), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::effect_model::FIELDS;

    #[test]
    fn every_field_of_the_effect_is_in_a_module() {
        let mut listed: Vec<&str> = vec!["color_mid", "color_end", "color_mid_time"];
        for module in MODULES {
            listed.extend(module.switch);
            for field in module.fields {
                assert!(FIELDS.contains(&field.name), "{}", field.name);
                listed.push(field.name);
            }
        }
        for name in FIELDS {
            assert!(listed.contains(name), "{name}");
        }
    }

    #[test]
    fn sliders_go_both_ways() {
        let wide = scale(0., 1000., 3.);
        assert_eq!((wide.value(0.), wide.value(1.), wide.value(0.5)), (0., 1000., 125.));
        for t in [0.1, 0.4, 0.9] {
            assert!((wide.position(wide.value(t)) - t).abs() < 0.01);
        }
        assert_eq!(wide.position(5000.), 1.);
    }
}
