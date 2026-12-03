//! I pennelli: una [`Stroke`] va dal tasto premuto al tasto rilasciato.
//!
//! I campioni su disco sono interi; durante la pennellata i riquadri toccati
//! tengono una copia con i decimali, così anche un pennello debolissimo, che a
//! ogni frame sposta meno di un passo, alla fine si vede.

use super::Rect;
use super::data::{Scale, TerrainData, Weights};
use super::journal::{Dirty, Edit, TILE, Tile, read_tile, tile_rect};
use bevy::math::{IVec2, UVec2, Vec2};
use oxide_protocol::terrain::MAX_LAYERS;
use std::collections::HashMap;

/// Dove e quanto forte agisce il pennello.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Brush {
    /// In metri.
    pub radius: f32,
    /// 0–1.
    pub strength: f32,
    /// Parte del raggio in cui l'effetto sfuma (0 = bordo netto, 1 = tutta).
    pub falloff: f32,
}

impl Brush {
    /// L'effetto a una certa distanza dal centro, 0–1.
    pub fn weight(&self, distance: f32) -> f32 {
        let d = distance / self.radius.max(1e-3);
        if d >= 1.0 {
            return 0.0;
        }
        let falloff = self.falloff.clamp(0.0, 1.0);
        let t = if falloff <= 0.0 { 1.0 } else { ((1.0 - d) / falloff).min(1.0) };
        t * t * (3.0 - 2.0 * t)
    }
}

/// Cosa fa il pennello a ogni passaggio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dab {
    /// Alza (`sign` 1) o abbassa (-1).
    Sculpt { sign: f32 },
    Smooth,
    /// Porta alla quota `height`, in metri.
    Flatten { height: f32 },
    /// Rilievi casuali larghi circa `size` metri.
    Noise { size: f32 },
    /// Aggiunge (o toglie) peso a un layer.
    Paint { layer: usize, erase: bool },
}

struct Work<T, F> {
    before: Vec<T>,
    values: Vec<F>,
}

#[derive(Default)]
pub struct Stroke {
    heights: HashMap<UVec2, Work<u16, f32>>,
    weights: HashMap<UVec2, Work<Weights, [f32; MAX_LAYERS]>>,
}

fn locate(p: UVec2, size: UVec2) -> (UVec2, usize) {
    let tile = p / TILE;
    let rect = tile_rect(tile, size);
    let local = p - rect.min;
    (tile, (local.y * rect.size().x + local.x) as usize)
}

fn tiles(rect: Rect) -> impl Iterator<Item = UVec2> {
    let (a, b) = (rect.min / TILE, rect.max / TILE);
    (a.y..=b.y).flat_map(move |y| (a.x..=b.x).map(move |x| UVec2::new(x, y)))
}

impl Stroke {
    /// Un passaggio del pennello in `center` (metri, spazio del terreno),
    /// lungo `dt` secondi.
    pub fn dab(&mut self, data: &mut TerrainData, scale: &Scale, center: Vec2, brush: &Brush, dab: Dab, dt: f32) -> Dirty {
        let radius = brush.radius.max(scale.spacing * 0.5);
        let brush = Brush { radius, ..*brush };
        let grid = scale.to_grid(center);
        let reach = radius / scale.spacing;
        let Some(rect) =
            Rect::clipped((grid - reach).ceil().as_ivec2(), (grid + reach).floor().as_ivec2(), data.size)
        else {
            return Dirty::default();
        };
        let weight = |p: UVec2| brush.weight(scale.to_local(p.as_vec2()).distance(center));
        match dab {
            Dab::Paint { layer, erase } => {
                let rate = brush.strength * 10.0 * dt;
                self.paint(data, rect, layer, erase, |p| 1.0 - (-rate * weight(p)).exp());
                Dirty { weights: Some(rect), ..Default::default() }
            }
            _ => {
                let pull = brush.strength * 8.0 * dt;
                let speed = brush.strength * radius.max(1.0) * 0.5 * dt / scale.step;
                let old = self.patch(data, rect, (reach / 12.0).ceil().max(1.0) as u32);
                self.sculpt(data, rect, |p| {
                    let w = weight(p);
                    let value = old.get(p);
                    if w <= 0.0 {
                        return value;
                    }
                    match dab {
                        Dab::Sculpt { sign } => value + sign * speed * w,
                        Dab::Smooth => value + (old.average(p) - value) * (1.0 - (-pull * 2.0 * w).exp()),
                        Dab::Flatten { height } => {
                            value + (scale.value(height) - value) * (1.0 - (-pull * w).exp())
                        }
                        Dab::Noise { size } => {
                            let at = scale.to_local(p.as_vec2()) / size.max(scale.spacing * 2.0);
                            value + fbm(at) * speed * w
                        }
                        Dab::Paint { .. } => value,
                    }
                });
                Dirty { heights: Some(rect), ..Default::default() }
            }
        }
    }

    /// Una rampa dritta tra due punti (metri locali: x, quota, z), larga
    /// quanto il pennello.
    pub fn ramp(&mut self, data: &mut TerrainData, scale: &Scale, from: bevy::math::Vec3, to: bevy::math::Vec3, brush: &Brush) -> Dirty {
        let (a, b) = (Vec2::new(from.x, from.z), Vec2::new(to.x, to.z));
        let reach = Vec2::splat(brush.radius);
        let low = scale.to_grid(a.min(b) - reach).floor().as_ivec2();
        let high = scale.to_grid(a.max(b) + reach).ceil().as_ivec2();
        let length = a.distance_squared(b);
        let Some(rect) = Rect::clipped(low, high, data.size).filter(|_| length > 1e-4) else {
            return Dirty::default();
        };
        let old = self.patch(data, rect, 0);
        self.sculpt(data, rect, |p| {
            let at = scale.to_local(p.as_vec2());
            let t = ((at - a).dot(b - a) / length).clamp(0.0, 1.0);
            let w = brush.weight(at.distance(a.lerp(b, t)));
            let value = old.get(p);
            value + (scale.value(from.y + (to.y - from.y) * t) - value) * w
        });
        Dirty { heights: Some(rect), ..Default::default() }
    }

    /// Le altezze correnti (coi decimali) di un rettangolo più un margine.
    fn patch(&self, data: &TerrainData, rect: Rect, spread: u32) -> Patch {
        let outer = rect.grown(spread * 2, data.size);
        let mut values = Vec::with_capacity((outer.size().x * outer.size().y) as usize);
        for y in outer.min.y..=outer.max.y {
            for x in outer.min.x..=outer.max.x {
                let p = UVec2::new(x, y);
                let (tile, i) = locate(p, data.size);
                values.push(match self.heights.get(&tile) {
                    Some(work) => work.values[i],
                    None => data.heights[data.index(x, y)] as f32,
                });
            }
        }
        Patch { rect: outer, values, spread: spread as i32 }
    }

    fn sculpt(&mut self, data: &mut TerrainData, rect: Rect, value: impl Fn(UVec2) -> f32) {
        let size = data.size;
        for tile in tiles(rect) {
            let work = self.heights.entry(tile).or_insert_with(|| {
                let before = read_tile(&data.heights, size, tile);
                Work { values: before.iter().map(|&v| v as f32).collect(), before }
            });
            let inside = tile_rect(tile, size);
            let (min, max) = (inside.min.max(rect.min), inside.max.min(rect.max));
            for y in min.y..=max.y {
                for x in min.x..=max.x {
                    let p = UVec2::new(x, y);
                    let v = value(p).clamp(0.0, 65535.0);
                    let (_, i) = locate(p, size);
                    work.values[i] = v;
                    data.heights[(y * size.x + x) as usize] = v.round() as u16;
                }
            }
        }
    }

    fn paint(&mut self, data: &mut TerrainData, rect: Rect, layer: usize, erase: bool, amount: impl Fn(UVec2) -> f32) {
        let size = data.size;
        for tile in tiles(rect) {
            let work = self.weights.entry(tile).or_insert_with(|| {
                let before = read_tile(&data.weights, size, tile);
                Work { values: before.iter().map(|w| w.map(|v| v as f32 / 255.0)).collect(), before }
            });
            let inside = tile_rect(tile, size);
            let (min, max) = (inside.min.max(rect.min), inside.max.min(rect.max));
            for y in min.y..=max.y {
                for x in min.x..=max.x {
                    let p = UVec2::new(x, y);
                    let amount = amount(p);
                    if amount <= 0.0 {
                        continue;
                    }
                    let (_, i) = locate(p, size);
                    let w = &mut work.values[i];
                    blend(w, layer, erase, amount);
                    data.weights[(y * size.x + x) as usize] = quantize(w);
                }
            }
        }
    }

    /// Chiude la pennellata: i riquadri davvero cambiati, prima e dopo.
    pub fn finish(self, data: &TerrainData) -> Edit {
        let size = data.size;
        let mut edit = Edit::default();
        for (tile, work) in self.heights {
            let after = read_tile(&data.heights, size, tile);
            if after != work.before {
                edit.heights.push(Tile { tile, before: work.before, after });
            }
        }
        for (tile, work) in self.weights {
            let after = read_tile(&data.weights, size, tile);
            if after != work.before {
                edit.weights.push(Tile { tile, before: work.before, after });
            }
        }
        edit
    }
}

struct Patch {
    rect: Rect,
    values: Vec<f32>,
    /// Passo della media dello Smooth: i pennelli grandi levigano forme grandi.
    spread: i32,
}

impl Patch {
    fn get(&self, p: UVec2) -> f32 {
        let local = p - self.rect.min;
        self.values[(local.y * self.rect.size().x + local.x) as usize]
    }

    fn average(&self, p: UVec2) -> f32 {
        let (low, high) = (self.rect.min.as_ivec2(), self.rect.max.as_ivec2());
        let mut sum = 0.0;
        for y in -2..=2 {
            for x in -2..=2 {
                let at = (p.as_ivec2() + IVec2::new(x, y) * self.spread).clamp(low, high);
                sum += self.get(at.as_uvec2());
            }
        }
        sum / 25.0
    }
}

/// Sposta `amount` del peso verso un layer, o via da lui.
fn blend(w: &mut [f32; MAX_LAYERS], layer: usize, erase: bool, amount: f32) {
    let old = w[layer];
    let new = if erase { old * (1.0 - amount) } else { old + (1.0 - old) * amount };
    let rest = 1.0 - old;
    if rest > 1e-4 {
        for (i, v) in w.iter_mut().enumerate() {
            if i != layer {
                *v *= (1.0 - new) / rest;
            }
        }
    } else if new < 1.0 {
        // C'era solo lui: ciò che toglie passa al layer di base. Dal layer di
        // base non si toglie niente, sotto non ce n'è un altro.
        if layer == 0 {
            return;
        }
        w[0] += 1.0 - new;
    }
    w[layer] = new;
}

/// Ai byte, con la somma sempre a 255.
fn quantize(w: &[f32; MAX_LAYERS]) -> Weights {
    let sum: f32 = w.iter().sum();
    let mut out = w.map(|v| (v / sum.max(1e-6) * 255.0).round().clamp(0.0, 255.0) as u8);
    let total: i32 = out.iter().map(|&v| v as i32).sum();
    let largest = (0..MAX_LAYERS).max_by_key(|&i| out[i]).unwrap_or(0);
    out[largest] = (out[largest] as i32 + 255 - total).clamp(0, 255) as u8;
    out
}

/// Rumore a ottave in [-1, 1], uguale su ogni macchina.
pub fn fbm(p: Vec2) -> f32 {
    let (mut sum, mut scale, mut weight) = (0.0, 1.0, 0.5);
    for octave in 0..4 {
        sum += noise(p * scale + Vec2::splat(octave as f32 * 17.3)) * weight;
        scale *= 2.0;
        weight *= 0.5;
    }
    sum * 1.4
}

fn noise(p: Vec2) -> f32 {
    let cell = p.floor();
    let f = p - cell;
    let u = f * f * (3.0 - 2.0 * f);
    let cell = cell.as_ivec2();
    let corner = |x: i32, y: i32| {
        let h = hash(cell.x.wrapping_add(x) as u32, cell.y.wrapping_add(y) as u32);
        let angle = h as f32 / u32::MAX as f32 * std::f32::consts::TAU;
        Vec2::from_angle(angle).dot(f - Vec2::new(x as f32, y as f32))
    };
    let top = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * u.x;
    let bottom = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * u.x;
    (top + (bottom - top) * u.y) * 1.4
}

/// Un numero casuale ripetibile da due coordinate.
pub fn hash(x: u32, y: u32) -> u32 {
    let mut h = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^ (h >> 15)
}

#[cfg(test)]
mod tests {
    use super::super::data::tests::hills;
    use super::super::journal::Content;
    use super::*;
    use bevy::math::Vec3;
    use std::sync::Arc;

    const BRUSH: Brush = Brush { radius: 10.0, strength: 0.5, falloff: 0.5 };

    fn height(data: &TerrainData, scale: &Scale, x: f32, z: f32) -> f32 {
        data.height_at(scale, scale.to_grid(Vec2::new(x, z))).unwrap()
    }

    #[test]
    fn weak_strokes_accumulate_and_undo_exactly() {
        let (def, mut data) = hills([2, 2]);
        let scale = Scale::new(&def);
        let start = data.clone();
        let mut stroke = Stroke::default();
        // Ogni passaggio sposta meno di un passo di altezza.
        let weak = Brush { strength: 0.01, ..BRUSH };
        for _ in 0..600 {
            stroke.dab(&mut data, &scale, Vec2::ZERO, &weak, Dab::Sculpt { sign: 1.0 }, 0.002);
        }
        let raised = height(&data, &scale, 0.0, 0.0) - height(&start, &scale, 0.0, 0.0);
        assert!((raised - 0.06).abs() < 0.01, "{raised}");
        assert_eq!(height(&data, &scale, 11.0, 0.0), height(&start, &scale, 11.0, 0.0));
        let edit = stroke.finish(&data);
        assert!(!edit.is_empty());
        let end = data.clone();
        let mut content = Content { def, data: Arc::new(data) };
        edit.undo(&mut content);
        assert_eq!(*content.data, start);
        edit.redo(&mut content);
        assert_eq!(*content.data, end);
    }

    #[test]
    fn smooth_flatten_and_ramp() {
        let (def, data) = hills([2, 2]);
        let scale = Scale::new(&def);
        let roughness = |data: &TerrainData| {
            (-5..5).map(|i| (height(data, &scale, i as f32, 0.0) - height(data, &scale, i as f32 + 1.0, 0.0)).abs()).sum::<f32>()
        };
        let run = |dab: Dab| {
            let mut out = data.clone();
            let mut stroke = Stroke::default();
            for _ in 0..120 {
                stroke.dab(&mut out, &scale, Vec2::ZERO, &BRUSH, dab, 1.0 / 60.0);
            }
            out
        };
        assert!(roughness(&run(Dab::Smooth)) < roughness(&data));
        assert!((height(&run(Dab::Flatten { height: 30.0 }), &scale, 0.0, 0.0) - 30.0).abs() < 0.1);
        assert_ne!(run(Dab::Noise { size: 5.0 }), data);

        let mut ramp = data.clone();
        let mut stroke = Stroke::default();
        stroke.ramp(&mut ramp, &scale, Vec3::new(-30.0, 0.0, 0.0), Vec3::new(30.0, 60.0, 0.0), &BRUSH);
        assert!((height(&ramp, &scale, 0.0, 0.0) - 30.0).abs() < 0.1);
        assert!((height(&ramp, &scale, 15.0, 2.0) - 45.0).abs() < 0.1);
    }

    #[test]
    fn painting_keeps_the_sum() {
        let (def, mut data) = hills([1, 1]);
        let scale = Scale::new(&def);
        let mut stroke = Stroke::default();
        for (layer, erase) in [(1, false), (2, false), (2, true), (1, true), (0, true)] {
            for _ in 0..60 {
                stroke.dab(&mut data, &scale, Vec2::ZERO, &BRUSH, Dab::Paint { layer, erase }, 1.0 / 60.0);
            }
            assert!(data.weights.iter().all(|w| w.iter().map(|&v| v as u32).sum::<u32>() == 255));
            let center = data.weights[data.index(32, 32)][layer];
            assert!(if erase && layer != 0 { center < 5 } else { center > 240 } || layer == 0, "{layer} {erase} {center}");
        }
    }

    #[test]
    fn noise_stays_in_range() {
        for i in 0..10_000 {
            let v = fbm(Vec2::new(i as f32 * 0.173, i as f32 * -0.091));
            assert!(v.abs() <= 1.5, "{v}");
        }
    }
}
