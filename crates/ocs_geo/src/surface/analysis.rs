//! Surface analysis (phase S4): elevation and slope bands as regions, and
//! the triangle edges as long runs for drawing.
//!
//! A band is the part of the surface whose elevation (or slope) lies in a
//! range, returned as closed loops ready for a solid hatch, plus its plan
//! area. Elevation bands clip every triangle between the two levels; slope
//! bands take whole triangles (a triangle has one slope).
//!
//! Loops are built from the pieces' edges: an edge shared by two pieces of
//! the same band appears once in each direction and cancels. Points are
//! identified by mesh vertex, or by (mesh edge, level) for points where a
//! level crosses an edge, so the cancellation is exact. Outer loops run
//! counter-clockwise and holes clockwise (fill with the even-odd rule).

use super::Tin;
use std::collections::HashMap;

/// One analysis range and its region.
#[derive(Debug, Clone, PartialEq)]
pub struct Band {
    /// Lower and upper limit (elevation, or slope as a ratio). The last
    /// slope band is open: `high` = infinity.
    pub low: f64,
    pub high: f64,
    /// Plan area of the band.
    pub area_2d: f64,
    /// Closed loops (first vertex not repeated).
    pub loops: Vec<Vec<[f64; 2]>>,
}

/// `n` equal ranges between `low` and `high` (`n + 1` limits).
pub fn equal_breaks(low: f64, high: f64, n: usize) -> Vec<f64> {
    let n = n.max(1);
    (0..=n).map(|k| if k == n { high } else { low + (high - low) * k as f64 / n as f64 }).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Key {
    Vertex(u32),
    /// Where level `k` crosses mesh edge (a, b), a < b.
    Cross(u32, u32, u32),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Pt {
    pub(super) key: Key,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) z: f64,
}

/// The mesh edge a polygon side lies on.
fn mesh_edge(p: Key, q: Key) -> Option<(u32, u32)> {
    let (a, b) = match (p, q) {
        (Key::Vertex(i), Key::Vertex(j)) => (i, j),
        (Key::Cross(a, b, _), _) | (_, Key::Cross(a, b, _)) => return Some((a, b)),
    };
    Some((a.min(b), a.max(b)))
}

/// Keeps the part of `poly` where `sign · (z − level) ≥ 0`.
pub(super) fn clip(poly: &[Pt], level: f64, level_index: u32, sign: f64) -> Vec<Pt> {
    let inside = |p: &Pt| sign * (p.z - level) >= 0.0;
    let mut out = Vec::with_capacity(poly.len() + 2);
    for k in 0..poly.len() {
        let (p, q) = (poly[k], poly[(k + 1) % poly.len()]);
        let (pi, qi) = (inside(&p), inside(&q));
        let strictly = (p.z - level) * (q.z - level) < 0.0;
        if pi && qi {
            out.push(q);
        } else if pi != qi {
            if strictly {
                let t = (level - p.z) / (q.z - p.z);
                let key = match mesh_edge(p.key, q.key) {
                    Some((a, b)) => Key::Cross(a, b, level_index),
                    None => unreachable!("a level cut cannot cross another level"),
                };
                out.push(Pt { key, x: p.x + t * (q.x - p.x), y: p.y + t * (q.y - p.y), z: level });
            }
            if qi {
                out.push(q);
            }
        }
    }
    out
}

pub(super) fn shoelace(poly: &[Pt]) -> f64 {
    let n = poly.len();
    (0..n).map(|k| poly[k].x * poly[(k + 1) % n].y - poly[(k + 1) % n].x * poly[k].y).sum::<f64>() / 2.0
}

/// Loops of the union of counter-clockwise polygons.
fn loops(polys: &[Vec<Pt>]) -> Vec<Vec<[f64; 2]>> {
    let mut edges: HashMap<(Key, Key), u32> = HashMap::new();
    let mut at: HashMap<Key, [f64; 2]> = HashMap::new();
    for poly in polys {
        for k in 0..poly.len() {
            let (p, q) = (poly[k], poly[(k + 1) % poly.len()]);
            if p.key == q.key {
                continue;
            }
            at.insert(p.key, [p.x, p.y]);
            match edges.get_mut(&(q.key, p.key)) {
                Some(n) if *n > 0 => *n -= 1,
                _ => *edges.entry((p.key, q.key)).or_insert(0) += 1,
            }
        }
    }
    let mut next: HashMap<Key, Vec<Key>> = HashMap::new();
    for ((p, q), n) in edges {
        for _ in 0..n {
            next.entry(p).or_default().push(q);
        }
    }
    let mut out = Vec::new();
    let mut starts: Vec<Key> = next.keys().copied().collect();
    starts.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
    for start in starts {
        while let Some(first) = next.get_mut(&start).and_then(Vec::pop) {
            let mut ring = vec![at[&start]];
            let mut cur = first;
            let mut guard = 0usize;
            while cur != start {
                ring.push(at[&cur]);
                match next.get_mut(&cur).and_then(Vec::pop) {
                    Some(n) => cur = n,
                    None => break,
                }
                guard += 1;
                if guard > 10_000_000 {
                    break;
                }
            }
            let ring = drop_collinear(ring);
            if ring.len() >= 3 {
                out.push(ring);
            }
        }
    }
    out
}

/// Removes vertices on a straight line between their neighbours (the mesh
/// vertices along a band's straight sides), relative to a 1e-9 tolerance.
fn drop_collinear(ring: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    let mut ring = ring;
    loop {
        let n = ring.len();
        if n <= 3 {
            return ring;
        }
        let keep: Vec<bool> = (0..n)
            .map(|k| {
                let (a, b, c) = (ring[(k + n - 1) % n], ring[k], ring[(k + 1) % n]);
                // Relative to a's position, for conditioning at UTM magnitudes.
                let (ux, uy, vx, vy) = (b[0] - a[0], b[1] - a[1], c[0] - a[0], c[1] - a[1]);
                let cross = ux * vy - uy * vx;
                let scale = (ux.hypot(uy) * vx.hypot(vy)).max(f64::MIN_POSITIVE);
                (cross / scale).abs() > 1e-9 || (ux * vx + uy * vy) < 0.0
            })
            .collect();
        if keep.iter().all(|k| *k) {
            return ring;
        }
        // Drop every other collinear vertex per pass so neighbours stay valid.
        let mut dropped_prev = false;
        let mut next = Vec::with_capacity(n);
        for (k, p) in ring.iter().enumerate() {
            if !keep[k] && !dropped_prev {
                dropped_prev = true;
                continue;
            }
            dropped_prev = false;
            next.push(*p);
        }
        ring = next;
    }
}

impl Tin {
    pub(super) fn triangle_pts(&self, t: &[u32; 3]) -> Vec<Pt> {
        t.iter()
            .map(|&i| {
                let v = self.vertices[i as usize];
                Pt { key: Key::Vertex(i), x: v[0], y: v[1], z: v[2] }
            })
            .collect()
    }

    /// Elevation bands between ascending `limits` (`limits.len() − 1`
    /// bands). The surface below the first or above the last limit is left
    /// out.
    pub fn elevation_bands(&self, limits: &[f64]) -> Vec<Band> {
        let mut pieces: Vec<Vec<Vec<Pt>>> = vec![Vec::new(); limits.len().saturating_sub(1)];
        let mut areas = vec![0.0; pieces.len()];
        for t in &self.triangles {
            let tri = self.triangle_pts(t);
            let (lo, hi) = tri.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.z), b.max(p.z)));
            for b in 0..pieces.len() {
                let (l0, l1) = (limits[b], limits[b + 1]);
                if hi < l0 || lo > l1 || (hi == l0 && b + 1 < pieces.len()) {
                    continue;
                }
                let part = clip(&clip(&tri, l0, b as u32, 1.0), l1, b as u32 + 1, -1.0);
                if part.len() >= 3 {
                    let a = shoelace(&part);
                    if a > 0.0 {
                        areas[b] += a;
                        pieces[b].push(part);
                    }
                }
            }
        }
        pieces
            .iter()
            .enumerate()
            .map(|(b, polys)| Band { low: limits[b], high: limits[b + 1], area_2d: areas[b], loops: loops(polys) })
            .collect()
    }

    /// Slope bands between ascending `limits` (as ratios, 0.05 = 5 %); the
    /// last band takes every steeper triangle. A first limit above 0 leaves
    /// the flatter triangles out.
    pub fn slope_bands(&self, limits: &[f64]) -> Vec<Band> {
        let n = limits.len();
        let mut pieces: Vec<Vec<Vec<Pt>>> = vec![Vec::new(); n];
        let mut areas = vec![0.0; n];
        for (t, s) in self.triangles.iter().zip(self.triangle_slopes()) {
            let Some(b) = (0..n).rev().find(|&b| s.grade >= limits[b]) else { continue };
            let tri = self.triangle_pts(t);
            let a = shoelace(&tri);
            if a > 0.0 {
                areas[b] += a;
                pieces[b].push(tri);
            }
        }
        (0..n)
            .map(|b| Band {
                low: limits[b],
                high: if b + 1 < n { limits[b + 1] } else { f64::INFINITY },
                area_2d: areas[b],
                loops: loops(&pieces[b]),
            })
            .collect()
    }

    /// The triangle edges as few, long runs of vertex indices (each edge
    /// once), for drawing them as polylines.
    pub fn edge_runs(&self) -> Vec<Vec<u32>> {
        let edges = self.edges();
        let mut adj: HashMap<u32, Vec<usize>> = HashMap::new();
        for (k, e) in edges.iter().enumerate() {
            adj.entry(e[0]).or_default().push(k);
            adj.entry(e[1]).or_default().push(k);
        }
        let mut used = vec![false; edges.len()];
        // Start at odd-degree vertices first: fewer, longer runs.
        let mut order: Vec<u32> = adj.keys().copied().collect();
        order.sort_by_key(|v| (adj[v].len().is_multiple_of(2), *v));
        let mut runs = Vec::new();
        for start in order {
            loop {
                let mut cur = start;
                let mut run = vec![cur];
                while let Some(&k) = adj[&cur].iter().find(|&&k| !used[k]) {
                    used[k] = true;
                    cur = if edges[k][0] == cur { edges[k][1] } else { edges[k][0] };
                    run.push(cur);
                }
                if run.len() < 2 {
                    break;
                }
                runs.push(run);
            }
        }
        runs
    }
}

#[cfg(test)]
mod tests {
    use super::super::{BuildOptions, Tin};
    use super::*;

    fn grid(n: usize, f: impl Fn(f64, f64) -> f64) -> Tin {
        let mut pts = Vec::new();
        for i in 0..n {
            for j in 0..n {
                let (x, y) = (i as f64 * 10.0, j as f64 * 10.0);
                pts.push([800_000.0 + x, 2_117_000.0 + y, f(x, y)]);
            }
        }
        Tin::build(&pts, &BuildOptions::default()).unwrap().0
    }

    fn loop_area(l: &[[f64; 2]]) -> f64 {
        let n = l.len();
        (0..n).map(|k| l[k][0] * l[(k + 1) % n][1] - l[(k + 1) % n][0] * l[k][1]).sum::<f64>() / 2.0
    }

    #[test]
    fn elevation_bands_of_a_plane_are_strips_that_add_up() {
        // z = x / 10: from 0 to 10 across a 100 m square.
        let tin = grid(11, |x, _| x / 10.0);
        let limits = equal_breaks(0.0, 10.0, 4);
        assert_eq!(limits, vec![0.0, 2.5, 5.0, 7.5, 10.0]);
        let bands = tin.elevation_bands(&limits);
        assert_eq!(bands.len(), 4);
        for b in &bands {
            assert!((b.area_2d - 2500.0).abs() < 1e-6, "{}: {}", b.low, b.area_2d);
            assert_eq!(b.loops.len(), 1, "one strip, interior edges cancelled");
            assert!((loop_area(&b.loops[0]) - 2500.0).abs() < 1e-6);
            assert_eq!(b.loops[0].len(), 4, "a clean rectangle: {:?}", b.loops[0]);
        }
    }

    #[test]
    fn a_mound_gives_rings_with_holes() {
        // Cone centred in a 400 m square: the top band is a disc, the middle
        // one a ring around it.
        let tin = grid(41, |x, y| 50.0 - ((x - 200.0).hypot(y - 200.0)) / 4.0);
        let st = tin.stats();
        let bands = tin.elevation_bands(&equal_breaks(st.min_z, st.max_z, 3));
        let total: f64 = bands.iter().map(|b| b.area_2d).sum();
        assert!((total - st.area_2d).abs() < 1e-6 * st.area_2d, "{total} vs {}", st.area_2d);
        let top = &bands[2];
        assert_eq!(top.loops.len(), 1);
        let ring = &bands[1];
        assert_eq!(ring.loops.len(), 2);
        // Outer loop counter-clockwise, hole clockwise, net area = band area.
        let areas: Vec<f64> = ring.loops.iter().map(|l| loop_area(l)).collect();
        assert!(areas.iter().any(|a| *a > 0.0) && areas.iter().any(|a| *a < 0.0), "{areas:?}");
        assert!((areas.iter().sum::<f64>() - ring.area_2d).abs() < 1e-6 * ring.area_2d);
    }

    #[test]
    fn slope_bands_split_by_grade() {
        // Flat west half, 10 % slope east half.
        let tin = grid(21, |x, _| if x <= 100.0 { 0.0 } else { (x - 100.0) * 0.1 });
        let bands = tin.slope_bands(&[0.0, 0.02, 0.05]);
        assert_eq!(bands.len(), 3);
        assert!((bands[0].area_2d - 20_000.0).abs() < 1e-6);
        assert_eq!(bands[1].area_2d, 0.0);
        assert!(bands[1].loops.is_empty());
        assert!((bands[2].area_2d - 20_000.0).abs() < 1e-6);
        assert_eq!(bands[2].high, f64::INFINITY);
        assert_eq!((bands[0].loops.len(), bands[2].loops.len()), (1, 1));
    }

    #[test]
    fn edge_runs_cover_every_edge_once() {
        let tin = grid(30, |x, y| (x * 0.01).sin() + y * 0.02);
        let runs = tin.edge_runs();
        let mut seen = std::collections::HashSet::new();
        for r in &runs {
            for w in r.windows(2) {
                assert!(seen.insert((w[0].min(w[1]), w[0].max(w[1]))), "edge twice");
            }
        }
        assert_eq!(seen.len(), tin.edges().len());
        assert!(runs.len() * 3 < tin.edges().len(), "{} runs for {} edges", runs.len(), tin.edges().len());
    }
}
