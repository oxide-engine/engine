//! Easing curves: how something goes from start to end over a stretch of time
//! (`docs/curves.md`).
//!
//! An [`Ease`] is a cubic Bezier from `(0, 0)` to `(1, 1)`, given by its two
//! handles: across is time, up is how much of the way is done. It is the
//! `cubic-bezier(x1, y1, x2, y2)` of CSS and of most design tools, so a curve
//! can be copied from there. The handles stay between 0 and 1 across (time does
//! not go back); up they may leave that range, and the movement then pulls back
//! before it starts or goes past the end and returns.
//!
//! The [`PRESETS`] are the usual named curves. A curve does not remember the
//! preset it came from: [`Ease::preset`] finds it by its handles.
//!
//! This crate knows neither Bevy nor GPUI. Components hold an
//! `oxide_spline::EaseCurve`, which is this curve with reflection.

/// A cubic Bezier from `(0, 0)` to `(1, 1)`: its two handles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ease {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl Default for Ease {
    fn default() -> Self {
        Self::SMOOTH
    }
}

/// How far up and down the handles may go.
pub const REACH: (f32, f32) = (-2.0, 3.0);

impl Ease {
    /// The same speed all the way.
    pub const LINEAR: Self = Self::new(0.0, 0.0, 1.0, 1.0);
    /// Starts and stops gently: exactly `t²(3 - 2t)`, the smoothstep.
    pub const SMOOTH: Self = Self::new(1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0);

    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    /// The same curve with handles that make sense: finite, time that does not go back.
    pub fn sanitized(self) -> Self {
        let clean = |value: f32, low: f32, high: f32, fallback: f32| if value.is_finite() { value.clamp(low, high) } else { fallback };
        Self {
            x1: clean(self.x1, 0.0, 1.0, 0.0),
            y1: clean(self.y1, REACH.0, REACH.1, 0.0),
            x2: clean(self.x2, 0.0, 1.0, 1.0),
            y2: clean(self.y2, REACH.0, REACH.1, 1.0),
        }
    }

    /// A preset by its name; capitals, spaces, `-` and `_` do not matter.
    pub fn named(name: &str) -> Option<Self> {
        let key = simple(name);
        PRESETS.iter().find(|preset| simple(preset.name) == key).map(|preset| preset.ease)
    }

    /// A preset by name, or four numbers as in CSS: `0.4, 0, 0.2, 1` or
    /// `cubic-bezier(0.4, 0, 0.2, 1)`.
    pub fn parse(text: &str) -> Option<Self> {
        if let Some(ease) = Self::named(text) {
            return Some(ease);
        }
        let text = text.trim();
        let inner = match text.to_ascii_lowercase().starts_with("cubic-bezier") {
            true => text["cubic-bezier".len()..].trim().strip_prefix('(')?.trim_end_matches(';').trim().strip_suffix(')')?,
            false => text,
        };
        let numbers: Vec<f32> = inner.split(',').map(|part| part.trim().parse().ok().filter(|n: &f32| n.is_finite())).collect::<Option<_>>()?;
        match numbers[..] {
            [x1, y1, x2, y2] => Some(Self::new(x1, y1, x2, y2).sanitized()),
            _ => None,
        }
    }

    /// As CSS writes it.
    pub fn css(&self) -> String {
        let short = |value: f32| {
            let text = format!("{value:.3}");
            let text = text.trim_end_matches('0').trim_end_matches('.');
            if text == "-0" { "0".to_owned() } else { text.to_owned() }
        };
        format!("cubic-bezier({}, {}, {}, {})", short(self.x1), short(self.y1), short(self.x2), short(self.y2))
    }

    /// The preset with these handles, if there is one.
    pub fn preset(&self) -> Option<&'static Preset> {
        let close = |a: f32, b: f32| (a - b).abs() < 5e-4;
        // Handles on the diagonal draw the same straight line wherever they are.
        if close(self.x1, self.y1) && close(self.x2, self.y2) {
            return PRESETS.first();
        }
        PRESETS.iter().find(|preset| {
            let ease = &preset.ease;
            close(ease.x1, self.x1) && close(ease.y1, self.y1) && close(ease.x2, self.x2) && close(ease.y2, self.y2)
        })
    }

    /// The point of the curve at `s`, its own parameter (not time): to draw it.
    pub fn point(&self, s: f32) -> (f32, f32) {
        (bezier(self.x1, self.x2, s), bezier(self.y1, self.y2, s))
    }

    /// How much of the way is done at `time`, both 0..1 (the result leaves that
    /// range where the curve does). Before the start it is 0, after the end 1.
    pub fn at(&self, time: f32) -> f32 {
        if time.is_nan() || time <= 0.0 {
            return 0.0;
        }
        if time >= 1.0 {
            return 1.0;
        }
        let ease = self.sanitized();
        bezier(ease.y1, ease.y2, ease.parameter(time))
    }

    /// The parameter where the curve is at `time`. Across it never goes back,
    /// so halving always gets there; Newton gets there first almost always.
    fn parameter(&self, time: f32) -> f32 {
        let mut s = time;
        for _ in 0..6 {
            let error = bezier(self.x1, self.x2, s) - time;
            if error.abs() < 1e-6 {
                return s;
            }
            let slope = bezier_slope(self.x1, self.x2, s);
            if slope.abs() < 1e-4 {
                break;
            }
            s = (s - error / slope).clamp(0.0, 1.0);
        }
        let (mut low, mut high) = (0.0f32, 1.0f32);
        for _ in 0..24 {
            s = (low + high) * 0.5;
            if bezier(self.x1, self.x2, s) < time { low = s } else { high = s }
        }
        s
    }
}

/// One coordinate of a Bezier from 0 to 1 with the handles `a` and `b`.
fn bezier(a: f32, b: f32, s: f32) -> f32 {
    let r = 1.0 - s;
    3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
}

fn bezier_slope(a: f32, b: f32, s: f32) -> f32 {
    let r = 1.0 - s;
    3.0 * r * r * a + 6.0 * r * s * (b - a) + 3.0 * s * s * (1.0 - b)
}

fn simple(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A named curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preset {
    /// In English, as shown (a key of the editor's translations).
    pub name: &'static str,
    pub ease: Ease,
}

const fn preset(name: &'static str, x1: f32, y1: f32, x2: f32, y2: f32) -> Preset {
    Preset { name, ease: Ease::new(x1, y1, x2, y2) }
}

/// The named curves: first the plain ones, then in, out and in and out from
/// the gentlest to the strongest, last the ones that go past the ends.
pub const PRESETS: &[Preset] = &[
    Preset { name: "Linear", ease: Ease::LINEAR },
    Preset { name: "Smooth", ease: Ease::SMOOTH },
    preset("Ease", 0.25, 0.1, 0.25, 1.0),
    preset("Ease In", 0.42, 0.0, 1.0, 1.0),
    preset("Ease Out", 0.0, 0.0, 0.58, 1.0),
    preset("Ease In Out", 0.42, 0.0, 0.58, 1.0),
    preset("Sine In", 0.12, 0.0, 0.39, 0.0),
    preset("Sine Out", 0.61, 1.0, 0.88, 1.0),
    preset("Sine In Out", 0.37, 0.0, 0.63, 1.0),
    preset("Cubic In", 0.32, 0.0, 0.67, 0.0),
    preset("Cubic Out", 0.33, 1.0, 0.68, 1.0),
    preset("Cubic In Out", 0.65, 0.0, 0.35, 1.0),
    preset("Quint In", 0.64, 0.0, 0.78, 0.0),
    preset("Quint Out", 0.22, 1.0, 0.36, 1.0),
    preset("Quint In Out", 0.83, 0.0, 0.17, 1.0),
    preset("Expo In", 0.7, 0.0, 0.84, 0.0),
    preset("Expo Out", 0.16, 1.0, 0.3, 1.0),
    preset("Expo In Out", 0.87, 0.0, 0.13, 1.0),
    preset("Back In", 0.36, 0.0, 0.66, -0.56),
    preset("Back Out", 0.34, 1.56, 0.64, 1.0),
    preset("Back In Out", 0.68, -0.6, 0.32, 1.6),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_goes_from_start_to_end_without_jumps() {
        for preset in PRESETS {
            assert_eq!((preset.ease.at(0.0), preset.ease.at(1.0)), (0.0, 1.0), "{}", preset.name);
            assert_eq!(preset.ease.at(-3.0), 0.0);
            assert_eq!(preset.ease.at(f32::NAN), 0.0);
            let mut previous = 0.0;
            for step in 1..=1000 {
                let value = preset.ease.at(step as f32 / 1000.0);
                assert!((value - previous).abs() < 0.03, "{} jumps at {step}: {previous} -> {value}", preset.name);
                previous = value;
            }
        }
    }

    #[test]
    fn time_is_across_the_curve() {
        for step in 0..=50 {
            let t = step as f32 / 50.0;
            assert!((Ease::LINEAR.at(t) - t).abs() < 1e-4);
            assert!((Ease::SMOOTH.at(t) - t * t * (3.0 - 2.0 * t)).abs() < 1e-4, "Smooth is the smoothstep");
        }
        // The values of a browser for `ease` and `ease-in-out`.
        assert!((Ease::named("ease").unwrap().at(0.5) - 0.8024).abs() < 1e-3);
        assert!((Ease::named("ease-in-out").unwrap().at(0.25) - 0.1292).abs() < 1e-3);
        // The steepest a curve gets: both handles at the opposite end.
        let steep = Ease::new(1.0, 0.0, 0.0, 1.0);
        assert!((steep.at(0.5) - 0.5).abs() < 1e-3 && steep.at(0.4) < 0.2 && steep.at(0.6) > 0.8);
    }

    #[test]
    fn back_goes_past_the_end() {
        let out = Ease::named("Back Out").unwrap();
        assert!((1..100).any(|step| out.at(step as f32 / 100.0) > 1.05));
        assert!((1..100).any(|step| Ease::named("back_in").unwrap().at(step as f32 / 100.0) < -0.05));
    }

    #[test]
    fn names_and_css_round_trip() {
        for (index, preset) in PRESETS.iter().enumerate() {
            assert_eq!(Ease::named(preset.name), Some(preset.ease));
            assert_eq!(preset.ease.preset().map(|found| found.name), Some(preset.name), "two presets with the same handles");
            assert_eq!(Ease::parse(&preset.ease.css()).and_then(|ease| ease.preset()).map(|p| p.name), Some(preset.name));
            assert!(!PRESETS[..index].iter().any(|other| other.name == preset.name));
        }
        assert_eq!(Ease::parse("cubic-bezier(.4, 0, .2, 1);"), Some(Ease::new(0.4, 0.0, 0.2, 1.0)));
        assert_eq!(Ease::parse("0.4, 0, 0.2, 1"), Some(Ease::new(0.4, 0.0, 0.2, 1.0)));
        assert_eq!(Ease::parse("2, 0, -1, 1"), Some(Ease::new(1.0, 0.0, 0.0, 1.0)), "time does not go back");
        for wrong in ["", "wavy", "1, 2, 3", "cubic-bezier(1, 2", "0, 0, nan, 1"] {
            assert_eq!(Ease::parse(wrong), None, "{wrong}");
        }
        assert_eq!(Ease::new(0.2, 0.2, 0.7, 0.7).preset().map(|p| p.name), Some("Linear"));
        assert_eq!(Ease::new(0.2, 0.3, 0.7, 0.7).preset(), None);
    }
}
