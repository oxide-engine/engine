//! Laser frames drawn by the engine: shapes and text, as a path of points
//! with the blanking a real projector needs.
//!
//! A shape is a set of strokes (polylines). [`strokes_to_points`] turns them
//! into one frame: a blanked move to the start of each stroke, points spaced
//! along the stroke by length, a short dwell on corners so they stay sharp
//! on the galvos, and the frame closes with a blanked move back.

use bevy::math::Vec2;
use bevy::prelude::ReflectDefault;

use super::LaserPoint;

/// The shapes a laser draws by itself (`LaserProjector::shape`, and
/// `Laser("…").shape` as a number in a patch).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, bevy::reflect::Reflect, serde::Serialize, serde::Deserialize)]
#[reflect(Default, Clone, PartialEq)]
pub enum LaserShape {
    #[default]
    Circle,
    Square,
    Triangle,
    Star,
    Line,
    Spiral,
    Wave,
    /// Discrete beams in a row: the classic beam show in haze.
    Beams,
    /// The `text` of the laser, single-stroke letters.
    Text,
}

impl LaserShape {
    pub const ALL: [LaserShape; 9] = [Self::Circle, Self::Square, Self::Triangle, Self::Star, Self::Line, Self::Spiral, Self::Wave, Self::Beams, Self::Text];

    /// The shape for a number from a patch (wraps around).
    pub fn from_index(index: f32) -> Self {
        let n = Self::ALL.len() as i64;
        Self::ALL[(index.floor() as i64).rem_euclid(n) as usize]
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Circle => "circle",
            Self::Square => "square",
            Self::Triangle => "triangle",
            Self::Star => "star",
            Self::Line => "line",
            Self::Spiral => "spiral",
            Self::Wave => "wave",
            Self::Beams => "beams",
            Self::Text => "text",
        }
    }
}

/// A polyline; `dwell` points are repeated on each vertex (beams use many).
#[derive(Clone, Debug, Default)]
pub struct Stroke {
    pub points: Vec<Vec2>,
    pub closed: bool,
    pub dwell: u32,
}

fn polygon(sides: usize, radius: f32, start_angle: f32) -> Stroke {
    let points = (0..sides).map(|i| Vec2::from_angle(start_angle + i as f32 / sides as f32 * std::f32::consts::TAU) * radius).collect();
    Stroke { points, closed: true, dwell: 2 }
}

/// The strokes of a shape in the unit field (-1..1), before size and
/// rotation. `phase` animates spirals and waves; `count` is the number of
/// beams.
pub fn shape_strokes(shape: LaserShape, text: &str, phase: f32, count: u32) -> Vec<Stroke> {
    use std::f32::consts::{FRAC_PI_2, TAU};
    match shape {
        LaserShape::Circle => {
            let mut stroke = polygon(64, 1.0, 0.0);
            stroke.dwell = 0;
            vec![stroke]
        }
        LaserShape::Square => vec![polygon(4, 1.0, std::f32::consts::FRAC_PI_4)],
        LaserShape::Triangle => vec![polygon(3, 1.0, FRAC_PI_2)],
        LaserShape::Star => {
            let points = (0..10)
                .map(|i| {
                    let radius = if i % 2 == 0 { 1.0 } else { 0.4 };
                    Vec2::from_angle(FRAC_PI_2 + i as f32 / 10.0 * TAU) * radius
                })
                .collect();
            vec![Stroke { points, closed: true, dwell: 2 }]
        }
        LaserShape::Line => vec![Stroke { points: vec![Vec2::new(-1.0, 0.0), Vec2::new(1.0, 0.0)], closed: false, dwell: 2 }],
        LaserShape::Spiral => {
            let turns = 4.0;
            let points = (0..=160)
                .map(|i| {
                    let t = i as f32 / 160.0;
                    Vec2::from_angle(t * turns * TAU + phase * TAU) * t
                })
                .collect();
            vec![Stroke { points, closed: false, dwell: 0 }]
        }
        LaserShape::Wave => {
            let points = (0..=96)
                .map(|i| {
                    let t = i as f32 / 96.0;
                    Vec2::new(t * 2.0 - 1.0, 0.5 * ((t * 2.0 + phase) * TAU).sin())
                })
                .collect();
            vec![Stroke { points, closed: false, dwell: 0 }]
        }
        LaserShape::Beams => {
            let count = count.clamp(1, 32);
            (0..count)
                .map(|i| {
                    let x = if count == 1 { 0.0 } else { i as f32 / (count - 1) as f32 * 2.0 - 1.0 };
                    Stroke { points: vec![Vec2::new(x, 0.0)], closed: false, dwell: 8 }
                })
                .collect()
        }
        LaserShape::Text => text_strokes(text),
    }
}

/// Single-stroke letters on a 4×6 grid: strokes separated by `|`, points by
/// spaces.
fn glyph(c: char) -> Option<&'static str> {
    Some(match c.to_ascii_uppercase() {
        'A' => "0,0 0,4 2,6 4,4 4,0|0,3 4,3",
        'B' => "0,0 0,6 3,6 4,5 4,4 3,3 0,3|3,3 4,2 4,1 3,0 0,0",
        'C' => "4,5 3,6 1,6 0,5 0,1 1,0 3,0 4,1",
        'D' => "0,0 0,6 2,6 4,4 4,2 2,0 0,0",
        'E' => "4,6 0,6 0,0 4,0|0,3 3,3",
        'F' => "4,6 0,6 0,0|0,3 3,3",
        'G' => "4,5 3,6 1,6 0,5 0,1 1,0 3,0 4,1 4,3 2,3",
        'H' => "0,0 0,6|4,0 4,6|0,3 4,3",
        'I' => "1,6 3,6|2,6 2,0|1,0 3,0",
        'J' => "4,6 4,1 3,0 1,0 0,1",
        'K' => "0,0 0,6|4,6 0,3 4,0",
        'L' => "0,6 0,0 4,0",
        'M' => "0,0 0,6 2,3 4,6 4,0",
        'N' => "0,0 0,6 4,0 4,6",
        'O' => "1,0 0,1 0,5 1,6 3,6 4,5 4,1 3,0 1,0",
        'P' => "0,0 0,6 3,6 4,5 4,4 3,3 0,3",
        'Q' => "1,0 0,1 0,5 1,6 3,6 4,5 4,1 3,0 1,0|2,2 4,0",
        'R' => "0,0 0,6 3,6 4,5 4,4 3,3 0,3|2,3 4,0",
        'S' => "4,5 3,6 1,6 0,5 0,4 1,3 3,3 4,2 4,1 3,0 1,0 0,1",
        'T' => "0,6 4,6|2,6 2,0",
        'U' => "0,6 0,1 1,0 3,0 4,1 4,6",
        'V' => "0,6 2,0 4,6",
        'W' => "0,6 1,0 2,3 3,0 4,6",
        'X' => "0,0 4,6|0,6 4,0",
        'Y' => "0,6 2,3 4,6|2,3 2,0",
        'Z' => "0,6 4,6 0,0 4,0",
        '0' => "1,0 0,1 0,5 1,6 3,6 4,5 4,1 3,0 1,0|0,1 4,5",
        '1' => "1,5 2,6 2,0|1,0 3,0",
        '2' => "0,5 1,6 3,6 4,5 4,4 0,0 4,0",
        '3' => "0,5 1,6 3,6 4,5 4,4 3,3 4,2 4,1 3,0 1,0 0,1|1,3 3,3",
        '4' => "3,0 3,6 0,2 4,2",
        '5' => "4,6 0,6 0,3 3,3 4,2 4,1 3,0 0,0",
        '6' => "4,5 3,6 1,6 0,5 0,1 1,0 3,0 4,1 4,2 3,3 0,3",
        '7' => "0,6 4,6 1,0",
        '8' => "1,3 0,4 0,5 1,6 3,6 4,5 4,4 3,3 1,3 0,2 0,1 1,0 3,0 4,1 4,2 3,3",
        '9' => "0,1 1,0 3,0 4,1 4,5 3,6 1,6 0,5 0,4 1,3 4,3",
        '-' => "1,3 3,3",
        '+' => "1,3 3,3|2,2 2,4",
        '!' => "2,6 2,2|2,0.6 2,0",
        '.' => "2,0.6 2,0",
        '?' => "0,5 1,6 3,6 4,5 4,4 2,3 2,2|2,0.6 2,0",
        ':' => "2,4.6 2,4|2,1.6 2,1",
        '/' => "0,0 4,6",
        '*' => "2,1 2,5|0.5,2 3.5,4|0.5,4 3.5,2",
        _ => return None,
    })
}

/// The strokes of a text, centred, fitted in the unit field.
pub fn text_strokes(text: &str) -> Vec<Stroke> {
    let text = text.trim();
    let advance = 6.0;
    let count = text.chars().count().max(1) as f32;
    let width = count * advance - 2.0;
    let scale = 2.0 / width.max(6.0);
    let offset = Vec2::new(-width / 2.0, -3.0);
    let mut strokes = Vec::new();
    for (i, c) in text.chars().enumerate() {
        let Some(glyph) = glyph(c) else { continue };
        for part in glyph.split('|') {
            let points: Vec<Vec2> = part
                .split_whitespace()
                .filter_map(|pair| {
                    let (x, y) = pair.split_once(',')?;
                    Some((Vec2::new(x.parse().ok()?, y.parse().ok()?) + Vec2::new(i as f32 * advance, 0.0) + offset) * scale)
                })
                .collect();
            if !points.is_empty() {
                let closed = points.len() > 2 && points.first() == points.last();
                strokes.push(Stroke { points, closed, dwell: 1 });
            }
        }
    }
    strokes
}

/// Turns strokes into a frame of about `budget` points, with a solid colour.
pub fn strokes_to_points(strokes: &[Stroke], budget: u32, color: [f32; 3]) -> Vec<LaserPoint> {
    const BLANK_MOVE: usize = 6;
    let lengths: Vec<f32> = strokes
        .iter()
        .map(|s| {
            let mut length: f32 = s.points.windows(2).map(|w| w[0].distance(w[1])).sum();
            if s.closed && s.points.len() > 1 {
                length += s.points[s.points.len() - 1].distance(s.points[0]);
            }
            length
        })
        .collect();
    let total: f32 = lengths.iter().sum();
    let fixed: usize = strokes.iter().map(|s| BLANK_MOVE + s.points.len() * s.dwell as usize + 1).sum();
    let spare = (budget as usize).saturating_sub(fixed).max(strokes.len() * 4);
    let mut out = Vec::with_capacity(budget as usize);
    let black = [0.0; 3];
    let mut push = |p: Vec2, c: [f32; 3]| out.push(LaserPoint { x: p.x, y: p.y, color: c });
    for (stroke, length) in strokes.iter().zip(&lengths) {
        let Some(&first) = stroke.points.first() else { continue };
        for _ in 0..BLANK_MOVE {
            push(first, black);
        }
        let mut path = stroke.points.clone();
        if stroke.closed {
            path.push(first);
        }
        let share = if total > 0.0 { ((length / total) * spare as f32).round() as usize } else { 0 };
        push(first, color);
        for _ in 0..stroke.dwell {
            push(first, color);
        }
        for w in path.windows(2) {
            let segment = w[0].distance(w[1]);
            let steps = if *length > 0.0 { ((segment / length) * share as f32).ceil().max(1.0) as usize } else { 1 };
            for s in 1..=steps {
                push(w[0].lerp(w[1], s as f32 / steps as f32), color);
            }
            for _ in 0..stroke.dwell {
                push(w[1], color);
            }
        }
        // Blank at the end of the stroke, on the spot, before moving on.
        let last = *path.last().unwrap_or(&first);
        push(last, black);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_blank_between_strokes() {
        let strokes = shape_strokes(LaserShape::Text, "HI", 0.0, 0);
        assert!(strokes.len() >= 5);
        let points = strokes_to_points(&strokes, 400, [0.0, 1.0, 0.0]);
        assert!(points.len() >= 100 && points.len() <= 520, "{}", points.len());
        assert!(points[0].color == [0.0; 3], "starts blanked");
        let lit = points.iter().filter(|p| p.color[1] > 0.0).count();
        assert!(lit > points.len() / 2);
        assert!(points.iter().all(|p| p.x.abs() <= 1.0 + 1e-4 && p.y.abs() <= 1.0 + 1e-4));
    }

    #[test]
    fn every_shape_has_points() {
        for shape in LaserShape::ALL {
            let strokes = shape_strokes(shape, "OXIDE", 0.3, 6);
            let points = strokes_to_points(&strokes, 300, [1.0; 3]);
            assert!(points.iter().any(|p| p.color[0] > 0.0), "{shape:?}");
        }
        assert_eq!(LaserShape::from_index(-1.0), LaserShape::Text);
        assert_eq!(LaserShape::from_index(9.5), LaserShape::Circle);
        assert_eq!(shape_strokes(LaserShape::Beams, "", 0.0, 5).len(), 5);
    }

    #[test]
    fn every_glyph_parses() {
        for c in "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-+!.?:/*".chars() {
            assert!(!text_strokes(&c.to_string()).is_empty(), "{c}");
        }
    }
}
