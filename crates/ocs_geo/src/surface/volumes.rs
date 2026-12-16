//! Volumes between surfaces (phase S5), as Civil 3D's TIN volume surface.
//!
//! [`Tin::difference`] overlays a base surface and a comparison (another
//! surface, or a level datum) and returns the **difference surface**: a TIN
//! over the area both cover whose elevation is `Δz = comparison − base`.
//! Every triangle of the overlay lies inside one triangle of each surface,
//! where both are planes, so `Δz` is exactly linear on it and the volumes
//! are exact (no grid sampling):
//!
//! * **cut** — where the comparison lies below the base (`Δz < 0`): material
//!   removed;
//! * **fill** — where it lies above (`Δz > 0`): material added.
//!
//! [`Tin::cut_fill`] integrates both, splitting the triangles the `Δz = 0`
//! line crosses; [`Tin::cut_fill_bands`] gives their regions as loops ready
//! for a hatch. The difference surface is an ordinary [`Tin`]: elevation
//! queries return `Δz`, and its contours are lines of equal cut or fill.

use super::analysis::{clip, shoelace, Pt};
use super::{Band, Tin};
use std::collections::HashMap;

/// What the base surface is compared with.
#[derive(Debug, Clone, Copy)]
pub enum Reference<'a> {
    /// Another surface (the design, a later survey…).
    Surface(&'a Tin),
    /// A horizontal plane at this elevation (a platform, a datum).
    Elevation(f64),
}

/// Cut and fill of a difference surface.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Volumes {
    /// Volume where `Δz < 0` (positive number).
    pub cut: f64,
    /// Volume where `Δz > 0`.
    pub fill: f64,
    /// Plan areas in cut and in fill.
    pub cut_area: f64,
    pub fill_area: f64,
    /// Plan area compared (where both surfaces exist).
    pub area_2d: f64,
    /// Extreme `Δz`.
    pub min_dz: f64,
    pub max_dz: f64,
}

impl Volumes {
    /// Fill − cut (positive: material to bring in).
    pub fn net(&self) -> f64 {
        self.fill - self.cut
    }
}

/// Points welded by position, so the overlay pieces share vertices.
struct Weld {
    tol: f64,
    cells: HashMap<(i64, i64), Vec<u32>>,
    vertices: Vec<[f64; 3]>,
}

impl Weld {
    fn new(tol: f64) -> Self {
        Weld { tol, cells: HashMap::new(), vertices: Vec::new() }
    }

    fn at(&mut self, x: f64, y: f64, z: f64) -> u32 {
        let (cx, cy) = ((x / self.tol).floor() as i64, (y / self.tol).floor() as i64);
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(list) = self.cells.get(&(cx + dx, cy + dy)) {
                    for &k in list {
                        let v = self.vertices[k as usize];
                        if (v[0] - x).abs() <= self.tol && (v[1] - y).abs() <= self.tol {
                            return k;
                        }
                    }
                }
            }
        }
        let k = self.vertices.len() as u32;
        self.vertices.push([x, y, z]);
        self.cells.entry((cx, cy)).or_default().push(k);
        k
    }
}

/// A triangle's plane, relative to an origin: `z = z0 + gx·x + gy·y`.
struct Plane {
    z0: f64,
    gx: f64,
    gy: f64,
}

impl Plane {
    /// `None` for a degenerate (zero-area) triangle.
    fn new(t: &[[f64; 3]; 3], o: [f64; 2]) -> Option<Plane> {
        let p = t.map(|v| [v[0] - o[0], v[1] - o[1], v[2]]);
        let (ux, uy, uz) = (p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]);
        let (vx, vy, vz) = (p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]);
        let det = ux * vy - uy * vx;
        if det.abs() < 1e-12 {
            return None;
        }
        let gx = (uz * vy - uy * vz) / det;
        let gy = (ux * vz - uz * vx) / det;
        Some(Plane { z0: p[0][2] - gx * p[0][0] - gy * p[0][1], gx, gy })
    }

    fn z(&self, p: [f64; 2]) -> f64 {
        self.z0 + self.gx * p[0] + self.gy * p[1]
    }
}

fn area2(poly: &[[f64; 2]]) -> f64 {
    let n = poly.len();
    (0..n).map(|k| poly[k][0] * poly[(k + 1) % n][1] - poly[(k + 1) % n][0] * poly[k][1]).sum::<f64>() / 2.0
}

/// Keeps the part of convex `poly` left of the directed line `p → q`.
fn clip_half(poly: &[[f64; 2]], p: [f64; 2], q: [f64; 2]) -> Vec<[f64; 2]> {
    let side = |a: [f64; 2]| (q[0] - p[0]) * (a[1] - p[1]) - (q[1] - p[1]) * (a[0] - p[0]);
    let mut out = Vec::with_capacity(poly.len() + 1);
    for k in 0..poly.len() {
        let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
        let (sa, sb) = (side(a), side(b));
        if sa >= 0.0 {
            out.push(a);
        }
        if (sa > 0.0 && sb < 0.0) || (sa < 0.0 && sb > 0.0) {
            let t = sa / (sa - sb);
            out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
        }
    }
    out
}

/// The triangle's corners counter-clockwise, relative to `o`.
fn ccw(t: &[[f64; 3]; 3], o: [f64; 2]) -> Vec<[f64; 2]> {
    let mut v: Vec<[f64; 2]> = t.iter().map(|p| [p[0] - o[0], p[1] - o[1]]).collect();
    if area2(&v) < 0.0 {
        v.reverse();
    }
    v
}

/// ∫ z dA over a convex polygon on which z is linear.
fn integral(poly: &[Pt]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let (ox, oy) = (poly[0].x, poly[0].y);
    (1..poly.len() - 1)
        .map(|k| {
            let (b, c) = (poly[k], poly[k + 1]);
            let a = ((b.x - ox) * (c.y - oy) - (c.x - ox) * (b.y - oy)) / 2.0;
            a * (poly[0].z + b.z + c.z) / 3.0
        })
        .sum()
}

impl Tin {
    /// The difference surface `comparison − self` over the area both
    /// cover; `None` when they do not overlap.
    pub fn difference(&self, comparison: Reference<'_>) -> Option<Tin> {
        let other = match comparison {
            Reference::Elevation(z0) => {
                let v = self.vertices.iter().map(|p| [p[0], p[1], z0 - p[2]]).collect();
                return Some(Tin::from_parts(v, self.triangles.clone()));
            }
            Reference::Surface(other) => other,
        };
        let mut weld = Weld::new(1e-6);
        let mut tris: Vec<[u32; 3]> = Vec::new();
        let mut seen = vec![u32::MAX; other.triangles.len()];
        let mut cand = Vec::new();
        for (ta, t) in self.triangles.iter().enumerate() {
            let a = t.map(|k| self.vertices[k as usize]);
            // Everything relative to the triangle's first corner: well
            // conditioned at UTM magnitudes.
            let o = [a[0][0], a[0][1]];
            let Some(pa) = Plane::new(&a, o) else { continue };
            let poly_a = ccw(&a, o);
            let min = [a.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min), a.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min)];
            let max = [a.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max), a.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max)];
            cand.clear();
            other.index.candidates_in(min, max, &mut cand);
            for &tb in &cand {
                if seen[tb as usize] == ta as u32 {
                    continue;
                }
                seen[tb as usize] = ta as u32;
                let b = other.triangles[tb as usize].map(|k| other.vertices[k as usize]);
                if b.iter().all(|p| p[0] < min[0]) || b.iter().all(|p| p[0] > max[0]) || b.iter().all(|p| p[1] < min[1]) || b.iter().all(|p| p[1] > max[1]) {
                    continue;
                }
                let Some(pb) = Plane::new(&b, o) else { continue };
                let poly_b = ccw(&b, o);
                let mut poly = poly_a.clone();
                for k in 0..3 {
                    poly = clip_half(&poly, poly_b[k], poly_b[(k + 1) % 3]);
                    if poly.len() < 3 {
                        break;
                    }
                }
                if poly.len() < 3 || area2(&poly) <= 1e-10 {
                    continue;
                }
                let idx: Vec<u32> = poly.iter().map(|p| weld.at(p[0] + o[0], p[1] + o[1], pb.z(*p) - pa.z(*p))).collect();
                for k in 1..idx.len() - 1 {
                    let tri = [idx[0], idx[k], idx[k + 1]];
                    if tri[0] == tri[1] || tri[1] == tri[2] || tri[0] == tri[2] {
                        continue;
                    }
                    let v = tri.map(|i| weld.vertices[i as usize]);
                    let rel: Vec<[f64; 2]> = v.iter().map(|p| [p[0] - o[0], p[1] - o[1]]).collect();
                    if area2(&rel) > 1e-10 {
                        tris.push(tri);
                    }
                }
            }
        }
        (!tris.is_empty()).then(|| Tin::from_parts(weld.vertices, tris))
    }

    /// Cut and fill of a difference surface (its elevations are `Δz`).
    pub fn cut_fill(&self) -> Volumes {
        let mut v = Volumes { min_dz: f64::INFINITY, max_dz: f64::NEG_INFINITY, ..Default::default() };
        for t in &self.triangles {
            let tri = self.triangle_pts(t);
            v.area_2d += shoelace(&tri).abs();
            for p in &tri {
                v.min_dz = v.min_dz.min(p.z);
                v.max_dz = v.max_dz.max(p.z);
            }
            let fill = clip(&tri, 0.0, 0, 1.0);
            let cut = clip(&tri, 0.0, 0, -1.0);
            if fill.len() >= 3 {
                v.fill += integral(&fill);
                v.fill_area += shoelace(&fill).abs();
            }
            if cut.len() >= 3 {
                v.cut -= integral(&cut);
                v.cut_area += shoelace(&cut).abs();
            }
        }
        if self.triangles.is_empty() {
            v.min_dz = 0.0;
            v.max_dz = 0.0;
        }
        // A zero-thickness strip at Δz = 0 counts in both; keep the
        // areas consistent with the total.
        v.cut = v.cut.max(0.0);
        v.fill = v.fill.max(0.0);
        v
    }

    /// The cut (`Δz < 0`) and fill (`Δz > 0`) regions of a difference
    /// surface, as bands with loops: `[cut, fill]`.
    pub fn cut_fill_bands(&self) -> [Band; 2] {
        let st = self.stats();
        let (lo, hi) = (st.min_z.min(0.0) - 1.0, st.max_z.max(0.0) + 1.0);
        let mut b = self.elevation_bands(&[lo, 0.0, hi]);
        let fill = b.pop().unwrap_or(Band { low: 0.0, high: hi, area_2d: 0.0, loops: Vec::new() });
        let cut = b.pop().unwrap_or(Band { low: lo, high: 0.0, area_2d: 0.0, loops: Vec::new() });
        [cut, fill]
    }
}

#[cfg(test)]
mod tests {
    use super::super::BuildOptions;
    use super::*;

    const E: f64 = 800_000.0;
    const N: f64 = 2_117_000.0;

    /// Points every `step` over `[x0, x0+w] × [0, h]` (relative to E, N),
    /// with a small deterministic jitter inside so the triangulations of
    /// two surfaces differ.
    fn surface(x0: f64, w: f64, h: f64, step: f64, jitter: f64, f: impl Fn(f64, f64) -> f64) -> Tin {
        let mut pts = Vec::new();
        let (nx, ny) = ((w / step).round() as usize, (h / step).round() as usize);
        for i in 0..=nx {
            for j in 0..=ny {
                let (mut x, mut y) = (x0 + i as f64 * step, j as f64 * step);
                if i > 0 && i < nx && j > 0 && j < ny {
                    x += jitter * ((i * 7 + j * 13) % 11) as f64 / 11.0 - jitter / 2.0;
                    y += jitter * ((i * 5 + j * 3) % 7) as f64 / 7.0 - jitter / 2.0;
                }
                pts.push([E + x, N + y, f(x, y)]);
            }
        }
        Tin::build(&pts, &BuildOptions::default()).unwrap().0
    }

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol * b.abs().max(1.0)
    }

    #[test]
    fn plane_against_level_is_exact() {
        // z = x / 10 on 100 × 50, against level 5: cut where z > 5.
        let base = surface(0.0, 100.0, 50.0, 10.0, 3.0, |x, _| x / 10.0);
        let d = base.difference(Reference::Elevation(5.0)).unwrap();
        let v = d.cut_fill();
        // ∫(x/10 − 5) over x ∈ [50, 100] × 50 = 50 · (125) = 6250 each side.
        assert!(close(v.cut, 6250.0, 1e-9), "{v:?}");
        assert!(close(v.fill, 6250.0, 1e-9), "{v:?}");
        assert!(close(v.cut_area, 2500.0, 1e-9) && close(v.fill_area, 2500.0, 1e-9), "{v:?}");
        assert!(close(v.area_2d, 5000.0, 1e-12));
        assert!(close(v.min_dz, -5.0, 1e-12) && close(v.max_dz, 5.0, 1e-12));
    }

    #[test]
    fn overlap_only_and_exact_between_planes() {
        // Base: z = 0 on x ∈ [0, 100]; comparison: z = 2 + x/50 on
        // x ∈ [40, 160]. Overlap x ∈ [40, 100] × 60.
        let base = surface(0.0, 100.0, 60.0, 10.0, 4.0, |_, _| 0.0);
        let comp = surface(40.0, 120.0, 60.0, 15.0, 5.0, |x, _| 2.0 + x / 50.0);
        let d = base.difference(Reference::Surface(&comp)).unwrap();
        let v = d.cut_fill();
        assert!(close(v.area_2d, 60.0 * 60.0, 1e-9), "{v:?}");
        // ∫_{40}^{100} (2 + x/50) dx · 60 = (120 + (100² − 40²)/100) · 60.
        let expect = (120.0 + (10_000.0 - 1_600.0) / 100.0) * 60.0;
        assert!(close(v.fill, expect, 1e-9), "{} vs {expect}", v.fill);
        assert_eq!(v.cut, 0.0);
        // Δz is the comparison's elevation where the base is 0.
        let z = d.elevation_at(E + 70.0, N + 30.0).unwrap();
        assert!(close(z, 2.0 + 70.0 / 50.0, 1e-9));
    }

    #[test]
    fn matches_sampling_for_curved_surfaces() {
        let ground = |x: f64, y: f64| 10.0 + 3.0 * (x / 40.0).sin() + 2.0 * (y / 30.0).cos();
        let design = |x: f64, y: f64| 10.5 + 0.02 * x - 0.01 * y;
        let base = surface(0.0, 200.0, 150.0, 8.0, 3.0, ground);
        let comp = surface(0.0, 200.0, 150.0, 25.0, 6.0, design);
        let d = base.difference(Reference::Surface(&comp)).unwrap();
        let v = d.cut_fill();
        // Reference: midpoint sampling of the two TINs on a fine grid.
        let (mut cut, mut fill) = (0.0, 0.0);
        let h = 0.5;
        let mut x = h / 2.0;
        while x < 200.0 {
            let mut y = h / 2.0;
            while y < 150.0 {
                if let (Some(a), Some(b)) = (base.elevation_at(E + x, N + y), comp.elevation_at(E + x, N + y)) {
                    let dz = (b - a) * h * h;
                    if dz > 0.0 {
                        fill += dz;
                    } else {
                        cut -= dz;
                    }
                }
                y += h;
            }
            x += h;
        }
        assert!(close(v.cut, cut, 2e-3), "cut {} vs {cut}", v.cut);
        assert!(close(v.fill, fill, 2e-3), "fill {} vs {fill}", v.fill);
        assert!(close(v.area_2d, 200.0 * 150.0, 1e-9));
        // Regions agree with the areas, and swapping surfaces swaps cut and fill.
        let [cb, fb] = d.cut_fill_bands();
        assert!(close(cb.area_2d, v.cut_area, 1e-9) && close(fb.area_2d, v.fill_area, 1e-9));
        assert!(!cb.loops.is_empty() && !fb.loops.is_empty());
        let r = comp.difference(Reference::Surface(&base)).unwrap().cut_fill();
        assert!(close(r.cut, v.fill, 1e-9) && close(r.fill, v.cut, 1e-9), "{r:?} vs {v:?}");
    }

    #[test]
    fn same_surface_gives_nothing_and_disjoint_gives_none() {
        let a = surface(0.0, 50.0, 50.0, 10.0, 3.0, |x, y| x * 0.1 + y * 0.05);
        let v = a.difference(Reference::Surface(&a)).unwrap().cut_fill();
        assert!(v.cut < 1e-9 && v.fill < 1e-9, "{v:?}");
        assert!(close(v.area_2d, 2500.0, 1e-9));
        let far = surface(1000.0, 50.0, 50.0, 10.0, 3.0, |_, _| 0.0);
        assert!(a.difference(Reference::Surface(&far)).is_none());
    }
}
