//! Volumi di contenimento usati dal builder e dalla selezione del LOD.

use glam::Vec3;

/// Sfera di contenimento.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sphere {
    pub center: Vec3,
    pub radius: f32,
}

impl Sphere {
    pub fn new(center: Vec3, radius: f32) -> Self {
        Self { center, radius }
    }

    /// Sfera che contiene tutti i punti: centro nel centro del box, raggio
    /// fino al punto più lontano. Non è minima ma è sempre conservativa.
    pub fn from_points(points: impl IntoIterator<Item = Vec3> + Clone) -> Self {
        let aabb = Aabb::from_points(points.clone());
        let center = aabb.center();
        let radius = points.into_iter().map(|p| p.distance(center)).fold(0.0f32, f32::max);
        Self { center, radius }
    }

    /// Sfera che contiene tutte le sfere date (invariante I1 della spec:
    /// la sfera del genitore contiene quelle dei figli).
    pub fn enclosing(spheres: &[Sphere]) -> Self {
        assert!(!spheres.is_empty());
        if spheres.len() == 1 {
            return spheres[0];
        }
        let mut aabb = Aabb::EMPTY;
        for s in spheres {
            aabb.include(s.center - Vec3::splat(s.radius));
            aabb.include(s.center + Vec3::splat(s.radius));
        }
        let center = aabb.center();
        let radius = spheres.iter().map(|s| s.center.distance(center) + s.radius).fold(0.0f32, f32::max);
        // Il margine relativo assorbe l'arrotondamento: il contenimento deve
        // valere anche quando lo si verifica in f32.
        Self { center, radius: radius * (1.0 + 1e-6) + f32::EPSILON }
    }

    pub fn contains(&self, other: &Sphere) -> bool {
        self.center.distance(other.center) + other.radius <= self.radius * (1.0 + 1e-5) + 1e-6
    }
}

/// Box allineato agli assi.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Default for Aabb {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Aabb {
    pub const EMPTY: Self = Self { min: Vec3::splat(f32::INFINITY), max: Vec3::splat(f32::NEG_INFINITY) };

    pub fn from_points(points: impl IntoIterator<Item = Vec3>) -> Self {
        let mut aabb = Self::EMPTY;
        for p in points {
            aabb.include(p);
        }
        aabb
    }

    pub fn include(&mut self, p: Vec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }

    pub fn union(&self, other: &Aabb) -> Aabb {
        Aabb { min: self.min.min(other.min), max: self.max.max(other.max) }
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    pub fn extent(&self) -> Vec3 {
        (self.max - self.min).max(Vec3::ZERO)
    }

    pub fn is_empty(&self) -> bool {
        self.min.x > self.max.x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enclosing_contains_children() {
        let spheres = [
            Sphere::new(Vec3::new(0.0, 0.0, 0.0), 1.0),
            Sphere::new(Vec3::new(10.0, 2.0, -3.0), 0.5),
            Sphere::new(Vec3::new(-4.0, 7.0, 1.0), 3.0),
        ];
        let all = Sphere::enclosing(&spheres);
        for s in &spheres {
            assert!(all.contains(s));
        }
    }
}
