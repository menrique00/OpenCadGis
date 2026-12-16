//! Contour lines of a TIN: every triangle cut by each level plane, the
//! pieces joined into polylines.
//!
//! A vertex counts as *above* a level when `z >= level`. A triangle is cut
//! when it has vertices on both sides, always along exactly two edges, so
//! the polylines never branch. A crossing is identified by the mesh edge it
//! lies on (or by the vertex, when it falls exactly on one), so the pieces
//! of neighbouring triangles join exactly, without any distance tolerance.

use super::{SurfaceError, Tin};
use std::collections::HashMap;

/// Contour intervals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContourOptions {
    /// Elevation step between contours (minor interval).
    pub interval: f64,
    /// Elevation of one contour; the others are `base + k · interval`.
    pub base: f64,
    /// Every n-th contour is a major one (Civil 3D's major interval =
    /// `interval · major_every`). 0 = no major contours.
    pub major_every: u32,
}

impl Default for ContourOptions {
    fn default() -> Self {
        Self { interval: 1.0, base: 0.0, major_every: 5 }
    }
}

/// One contour polyline.
#[derive(Debug, Clone, PartialEq)]
pub struct Contour {
    pub elevation: f64,
    /// Major (index) contour.
    pub major: bool,
    /// Vertices at `elevation`; a closed contour does not repeat its first
    /// vertex.
    pub points: Vec<[f64; 3]>,
    pub closed: bool,
}

impl Contour {
    /// The contour smoothed by `iterations` rounds of corner cutting
    /// (Chaikin: each segment is replaced by its 1/4 and 3/4 points). The
    /// elevation is kept; an open contour keeps its end points on the
    /// surface border. Smoothing is for display: the smoothed line may
    /// leave the exact TIN contour by a fraction of a triangle.
    pub fn smoothed(&self, iterations: u32) -> Contour {
        let mut pts: Vec<[f64; 3]> = self.points.clone();
        for _ in 0..iterations.min(6) {
            let n = pts.len();
            if n < 3 {
                break;
            }
            let cut = |a: [f64; 3], b: [f64; 3], t: f64| [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), a[2]];
            let mut out = Vec::with_capacity(2 * n);
            if self.closed {
                for k in 0..n {
                    let (a, b) = (pts[k], pts[(k + 1) % n]);
                    out.push(cut(a, b, 0.25));
                    out.push(cut(a, b, 0.75));
                }
            } else {
                out.push(pts[0]);
                for k in 0..n - 1 {
                    let (a, b) = (pts[k], pts[k + 1]);
                    if k > 0 {
                        out.push(cut(a, b, 0.25));
                    }
                    if k < n - 2 {
                        out.push(cut(a, b, 0.75));
                    }
                }
                out.push(pts[n - 1]);
            }
            pts = out;
        }
        Contour { points: pts, ..self.clone() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Edge(u32, u32),
    Vertex(u32),
}

/// A contour piece across one triangle: both ends with their key.
type Segment = [(Key, [f64; 2]); 2];

impl Tin {
    /// Contour lines at `base + k · interval`, sorted by elevation.
    pub fn contours(&self, opts: &ContourOptions) -> Result<Vec<Contour>, SurfaceError> {
        let i = opts.interval;
        if !(i.is_finite() && i > 0.0) {
            return Err(SurfaceError::InvalidInterval(i));
        }
        let v = &self.vertices;
        // Segments per level index k: (key, point) at both ends.
        let mut levels: HashMap<i64, Vec<Segment>> = HashMap::new();
        for t in &self.triangles {
            let z = t.map(|k| v[k as usize][2]);
            let (lo, hi) = (z[0].min(z[1]).min(z[2]), z[0].max(z[1]).max(z[2]));
            let k0 = ((lo - opts.base) / i).floor() as i64 + 1;
            let k1 = ((hi - opts.base) / i).floor() as i64;
            for k in k0..=k1 {
                let level = opts.base + k as f64 * i;
                if !(lo < level && level <= hi) {
                    continue;
                }
                let mut ends = Vec::with_capacity(2);
                for e in 0..3 {
                    let (a, b) = (t[e], t[(e + 1) % 3]);
                    let (za, zb) = (v[a as usize][2], v[b as usize][2]);
                    if (za >= level) == (zb >= level) {
                        continue;
                    }
                    // Order the edge from below to above.
                    let (lo_v, hi_v, zl, zh) = if za < zb { (a, b, za, zb) } else { (b, a, zb, za) };
                    let s = (level - zl) / (zh - zl);
                    let (p, q) = (v[lo_v as usize], v[hi_v as usize]);
                    let key = if s >= 1.0 { Key::Vertex(hi_v) } else { Key::Edge(lo_v.min(hi_v), lo_v.max(hi_v)) };
                    let point = if s >= 1.0 { [q[0], q[1]] } else { [p[0] + s * (q[0] - p[0]), p[1] + s * (q[1] - p[1])] };
                    ends.push((key, point));
                }
                if let [a, b] = ends[..] {
                    if a.0 != b.0 {
                        levels.entry(k).or_default().push([a, b]);
                    }
                }
            }
        }
        let mut keys: Vec<i64> = levels.keys().copied().collect();
        keys.sort_unstable();
        let mut out = Vec::new();
        for k in keys {
            let elevation = opts.base + k as f64 * i;
            let major = opts.major_every > 0 && k.rem_euclid(opts.major_every as i64) == 0;
            for (points, closed) in chain(&levels[&k]) {
                out.push(Contour {
                    elevation,
                    major,
                    points: points.into_iter().map(|p| [p[0], p[1], elevation]).collect(),
                    closed,
                });
            }
        }
        Ok(out)
    }
}

/// Joins segments that share an end key into polylines.
fn chain(segments: &[Segment]) -> Vec<(Vec<[f64; 2]>, bool)> {
    let mut at: HashMap<Key, Vec<usize>> = HashMap::new();
    for (s, seg) in segments.iter().enumerate() {
        for end in seg {
            at.entry(end.0).or_default().push(s);
        }
    }
    let mut used = vec![false; segments.len()];
    let mut out = Vec::new();
    // Open lines first (an end used by one segment), then closed loops.
    let mut starts: Vec<(usize, usize)> = Vec::new();
    for (s, seg) in segments.iter().enumerate() {
        for (e, end) in seg.iter().enumerate() {
            if at[&end.0].len() == 1 {
                starts.push((s, e));
            }
        }
    }
    starts.extend((0..segments.len()).map(|s| (s, 0)));
    for (first, from_end) in starts {
        if used[first] {
            continue;
        }
        used[first] = true;
        let start_key = segments[first][from_end].0;
        let mut points = vec![segments[first][from_end].1, segments[first][1 - from_end].1];
        let mut key = segments[first][1 - from_end].0;
        let mut closed = false;
        loop {
            if key == start_key {
                closed = true;
                points.pop();
                break;
            }
            let Some(&next) = at[&key].iter().find(|&&s| !used[s]) else {
                break;
            };
            used[next] = true;
            let e = if segments[next][0].0 == key { 0 } else { 1 };
            points.push(segments[next][1 - e].1);
            key = segments[next][1 - e].0;
        }
        out.push((points, closed));
    }
    out
}
