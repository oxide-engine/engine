//! The geometry of an output's warp: a smooth grid inside the unit square,
//! then a perspective mapping of the unit square onto the four corners.
//!
//! The window shows a dense mesh: each vertex carries the picture
//! coordinate (u, v) and sits where the warp puts that coordinate. Small
//! cells make the piecewise-linear texture mapping indistinguishable from
//! the exact perspective one.

use bevy::math::{Mat3, Vec2, Vec3};
use oxide_protocol::outputs::{Blend, Warp};

/// Vertices per side of the dense mesh (cells = `MESH_STEPS - 1`).
pub const MESH_STEPS: u32 = 65;

/// The homography that maps the unit square (0,0), (1,0), (1,1), (0,1) to
/// the four corners (Heckbert's square-to-quad).
pub fn homography(corners: &[[f32; 2]; 4]) -> Mat3 {
    let [p0, p1, p2, p3] = corners.map(Vec2::from_array);
    let s = p0 - p1 + p2 - p3;
    if s.length_squared() < 1e-12 {
        // A parallelogram: affine.
        let a = p1 - p0;
        let b = p3 - p0;
        return Mat3::from_cols(Vec3::new(a.x, a.y, 0.0), Vec3::new(b.x, b.y, 0.0), Vec3::new(p0.x, p0.y, 1.0));
    }
    let d1 = p1 - p2;
    let d2 = p3 - p2;
    let den = d1.x * d2.y - d2.x * d1.y;
    if den.abs() < 1e-12 {
        // Degenerate (three corners on a line): keep the picture where it was.
        return Mat3::IDENTITY;
    }
    let g = (s.x * d2.y - d2.x * s.y) / den;
    let h = (d1.x * s.y - s.x * d1.y) / den;
    let a = p1 - p0 + g * p1;
    let b = p3 - p0 + h * p3;
    Mat3::from_cols(Vec3::new(a.x, a.y, g), Vec3::new(b.x, b.y, h), Vec3::new(p0.x, p0.y, 1.0))
}

pub fn project(h: &Mat3, p: Vec2) -> Vec2 {
    let q = *h * p.extend(1.0);
    if q.z.abs() < 1e-9 { Vec2::new(q.x, q.y) * 1e9 } else { Vec2::new(q.x, q.y) / q.z }
}

/// The regular lattice of a grid, row by row from the top left.
pub fn lattice(grid: [u32; 2]) -> Vec<[f32; 2]> {
    let [columns, rows] = clamp_grid(grid);
    let mut points = Vec::with_capacity((columns * rows) as usize);
    for row in 0..rows {
        for column in 0..columns {
            points.push([column as f32 / (columns - 1) as f32, row as f32 / (rows - 1) as f32]);
        }
    }
    points
}

pub fn clamp_grid(grid: [u32; 2]) -> [u32; 2] {
    [grid[0].clamp(2, 33), grid[1].clamp(2, 33)]
}

/// The grid points of a warp: its own when they match the grid, else the
/// lattice.
pub fn points(warp: &Warp) -> Vec<[f32; 2]> {
    let [columns, rows] = clamp_grid(warp.grid);
    if warp.points.len() == (columns * rows) as usize { warp.points.clone() } else { lattice(warp.grid) }
}

/// Catmull-Rom between `p1` and `p2` (`t` in 0..1).
fn catmull_rom(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, t: f32) -> Vec2 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1) + (-p0 + p2) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2 + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

/// Where the grid puts the picture coordinate `uv` (in the unit square).
pub fn bend(points: &[[f32; 2]], grid: [u32; 2], uv: Vec2) -> Vec2 {
    let [columns, rows] = clamp_grid(grid);
    let (columns, rows) = (columns as i32, rows as i32);
    // Points outside the grid continue it in a straight line, so the edges
    // are not pulled towards the inside.
    let at = |c: i32, r: i32| -> Vec2 {
        let cc = c.clamp(0, columns - 1);
        let rc = r.clamp(0, rows - 1);
        let base = Vec2::from_array(points[(rc * columns + cc) as usize]);
        let mut p = base;
        if c != cc {
            let inner = Vec2::from_array(points[(rc * columns + (cc - (c - cc).signum()).clamp(0, columns - 1)) as usize]);
            p += (base - inner) * (c - cc).abs() as f32;
        }
        if r != rc {
            let inner = Vec2::from_array(points[(((rc - (r - rc).signum()).clamp(0, rows - 1)) * columns + cc) as usize]);
            p += (base - inner) * (r - rc).abs() as f32;
        }
        p
    };
    let x = uv.x.clamp(0.0, 1.0) * (columns - 1) as f32;
    let y = uv.y.clamp(0.0, 1.0) * (rows - 1) as f32;
    let c = (x.floor() as i32).min(columns - 2);
    let r = (y.floor() as i32).min(rows - 2);
    let (tx, ty) = (x - c as f32, y - r as f32);
    let row = |rr: i32| catmull_rom(at(c - 1, rr), at(c, rr), at(c + 1, rr), at(c + 2, rr), tx);
    catmull_rom(row(r - 1), row(r), row(r + 1), row(r + 2), ty)
}

/// Where the warp puts the picture coordinate `uv`, in 0..1 of the window
/// (y down).
pub fn warp_point(warp: &Warp, h: &Mat3, points: &[[f32; 2]], uv: Vec2) -> Vec2 {
    project(h, bend(points, warp.grid, uv))
}

/// The dense mesh: (position in 0..1 of the window, picture uv) per vertex,
/// `MESH_STEPS` × `MESH_STEPS`, row by row, and its triangles.
pub fn mesh(warp: &Warp) -> (Vec<(Vec2, Vec2)>, Vec<u32>) {
    let h = homography(&warp.corners);
    let points = points(warp);
    let n = MESH_STEPS;
    let mut vertices = Vec::with_capacity((n * n) as usize);
    for row in 0..n {
        for column in 0..n {
            let uv = Vec2::new(column as f32 / (n - 1) as f32, row as f32 / (n - 1) as f32);
            vertices.push((warp_point(warp, &h, &points, uv), uv));
        }
    }
    let mut indices = Vec::with_capacity(((n - 1) * (n - 1) * 6) as usize);
    for row in 0..n - 1 {
        for column in 0..n - 1 {
            let i = row * n + column;
            indices.extend_from_slice(&[i, i + n, i + 1, i + 1, i + n, i + n + 1]);
        }
    }
    (vertices, indices)
}

/// What a handle on an output moves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Handle {
    Corner(u32),
    Point(u32, u32),
}

/// Every handle with its position in 0..1 of the window. Grid points are
/// handles only when there is a grid (more than 2 × 2); the corners always.
pub fn handles(warp: &Warp) -> Vec<(Handle, Vec2)> {
    let mut out: Vec<(Handle, Vec2)> = warp.corners.iter().enumerate().map(|(i, c)| (Handle::Corner(i as u32), Vec2::from_array(*c))).collect();
    let [columns, rows] = clamp_grid(warp.grid);
    if columns > 2 || rows > 2 {
        let h = homography(&warp.corners);
        let points = points(warp);
        for row in 0..rows {
            for column in 0..columns {
                let corner = (column == 0 || column == columns - 1) && (row == 0 || row == rows - 1);
                if corner && points[(row * columns + column) as usize] == lattice(warp.grid)[(row * columns + column) as usize] {
                    // Under a corner handle: the corner wins.
                    continue;
                }
                let p = project(&h, Vec2::from_array(points[(row * columns + column) as usize]));
                out.push((Handle::Point(column, row), p));
            }
        }
    }
    out
}

/// Moves a handle to `to` (0..1 of the window). Grid points move in the
/// unit square, through the inverse of the corner mapping.
pub fn move_handle(warp: &mut Warp, handle: Handle, to: Vec2) {
    match handle {
        Handle::Corner(i) => {
            if let Some(corner) = warp.corners.get_mut(i as usize) {
                *corner = to.to_array();
            }
        }
        Handle::Point(column, row) => {
            let h = homography(&warp.corners);
            let inverse = h.inverse();
            if !inverse.is_finite() {
                return;
            }
            let p = project(&inverse, to);
            set_point(warp, column, row, p);
        }
    }
}

/// Sets a grid point (unit square coordinates).
pub fn set_point(warp: &mut Warp, column: u32, row: u32, p: Vec2) {
    let [columns, rows] = clamp_grid(warp.grid);
    if column >= columns || row >= rows {
        return;
    }
    warp.grid = [columns, rows];
    warp.points = points(warp);
    warp.points[(row * columns + column) as usize] = p.to_array();
}

/// A new grid size that keeps the bend: the new points are sampled from
/// the current grid.
pub fn resize_grid(warp: &mut Warp, grid: [u32; 2]) {
    let grid = clamp_grid(grid);
    let old = points(warp);
    let old_grid = warp.grid;
    let flat = old == lattice(old_grid);
    warp.points = if flat {
        Vec::new()
    } else {
        lattice(grid).into_iter().map(|p| bend(&old, old_grid, Vec2::from_array(p)).to_array()).collect()
    };
    warp.grid = grid;
}

/// The soft-edge ramp of one edge, 0 at the edge to 1 at `width` inside.
fn ramp(distance: f32, width: f32, curve: f32) -> f32 {
    if width <= 0.0 {
        return 1.0;
    }
    let f = (distance / width).clamp(0.0, 1.0);
    let p = curve.max(0.1);
    if f < 0.5 { 0.5 * (2.0 * f).powf(p) } else { 1.0 - 0.5 * (2.0 * (1.0 - f)).powf(p) }
}

/// The factor a linear colour is multiplied by at `uv` of the picture (the
/// same maths as `output.wesl`): two overlapping projectors with
/// complementary ramps add up to one on the wall.
pub fn blend_factor(blend: &Blend, uv: Vec2) -> f32 {
    let f = ramp(uv.x, blend.left, blend.curve) * ramp(1.0 - uv.x, blend.right, blend.curve) * ramp(uv.y, blend.top, blend.curve) * ramp(1.0 - uv.y, blend.bottom, blend.curve);
    // The picture is linear and the window sRGB (about gamma 2.2): the
    // projector turns the value v into v^gamma of light.
    f.powf(2.2 / blend.gamma.max(0.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec2, b: Vec2) -> bool {
        (a - b).length() < 1e-4
    }

    #[test]
    fn homography_maps_the_corners() {
        let corners = [[0.1, 0.05], [0.95, 0.12], [0.9, 0.9], [0.02, 0.8]];
        let h = homography(&corners);
        for (uv, corner) in [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y].into_iter().zip(corners) {
            assert!(close(project(&h, uv), Vec2::from_array(corner)), "{uv} → {}", project(&h, uv));
        }
        // Inverse round trip.
        let p = project(&h, Vec2::new(0.3, 0.7));
        assert!(close(project(&h.inverse(), p), Vec2::new(0.3, 0.7)));
        // The identity warp is the identity.
        let id = homography(&Warp::default().corners);
        assert!(close(project(&id, Vec2::new(0.25, 0.5)), Vec2::new(0.25, 0.5)));
    }

    #[test]
    fn flat_grid_is_the_identity() {
        let warp = Warp { grid: [4, 3], ..Default::default() };
        let points = points(&warp);
        for uv in [Vec2::ZERO, Vec2::new(0.33, 0.71), Vec2::ONE, Vec2::new(0.5, 0.5)] {
            assert!(close(bend(&points, warp.grid, uv), uv), "{uv}");
        }
        let (vertices, indices) = mesh(&warp);
        assert_eq!(vertices.len(), (MESH_STEPS * MESH_STEPS) as usize);
        assert_eq!(indices.len(), ((MESH_STEPS - 1) * (MESH_STEPS - 1) * 6) as usize);
        assert!(vertices.iter().all(|(p, uv)| close(*p, *uv)));
    }

    #[test]
    fn a_moved_point_bends_through_it() {
        let mut warp = Warp { grid: [3, 3], ..Default::default() };
        move_handle(&mut warp, Handle::Point(1, 1), Vec2::new(0.6, 0.45));
        let points = points(&warp);
        assert!(close(bend(&points, warp.grid, Vec2::splat(0.5)), Vec2::new(0.6, 0.45)));
        // Corners of the grid stay.
        assert!(close(bend(&points, warp.grid, Vec2::ZERO), Vec2::ZERO));
        // A finer grid keeps the bend.
        resize_grid(&mut warp, [5, 5]);
        let finer = super::points(&warp);
        assert!(close(bend(&finer, warp.grid, Vec2::splat(0.5)), Vec2::new(0.6, 0.45)));
        assert_eq!(finer.len(), 25);
        // Moving a corner handle moves the corner.
        move_handle(&mut warp, Handle::Corner(2), Vec2::new(0.8, 0.9));
        assert_eq!(warp.corners[2], [0.8, 0.9]);
        assert!(handles(&warp).iter().any(|(h, _)| *h == Handle::Point(2, 2)));
    }

    #[test]
    fn complementary_blends_add_up() {
        let blend = Blend { right: 0.2, gamma: 2.2, curve: 2.0, ..Default::default() };
        let other = Blend { left: 0.2, gamma: 2.2, curve: 2.0, ..Default::default() };
        // A point in the overlap: 0.9 of the left output is 0.1 of the right one.
        for x in [0.8, 0.85, 0.9, 0.95, 1.0] {
            let a = blend_factor(&blend, Vec2::new(x, 0.5));
            let b = blend_factor(&other, Vec2::new(x - 0.8, 0.5));
            assert!((a + b - 1.0).abs() < 1e-4, "{x}: {a} + {b}");
        }
        assert_eq!(blend_factor(&Blend::default(), Vec2::splat(0.01)), 1.0);
    }
}
