//! TIN surfaces (triangulated irregular networks), as Civil 3D builds them
//! from survey points.
//!
//! [`Tin::build`] triangulates points (Delaunay, through `spade`) after
//! merging duplicates, then removes the triangles a surface should not have:
//! those with an edge longer than the maximum, and those outside the outer
//! boundary or inside a hole. The result answers elevation, slope and
//! statistics queries ([`Tin::elevation_at`], [`Tin::slope_at`],
//! [`Tin::stats`]) and yields contour lines ([`Tin::contours`]), analysis
//! bands ([`Tin::elevation_bands`], [`Tin::slope_bands`]) and, against
//! another surface or a level, cut and fill volumes ([`Tin::difference`],
//! [`Tin::cut_fill`]).
//!
//! Coordinates are the drawing's own (x = easting, y = northing, z =
//! elevation), never altered: the triangulation runs on coordinates relative
//! to the points' centre for conditioning, and every output is in the input
//! coordinates.
//!
//! Network-free, GPU-free and `std`-only, like the rest of the crate.

mod analysis;
mod contours;
pub mod points;
mod volumes;

pub use analysis::{equal_breaks, Band};
pub use contours::{Contour, ContourOptions};
pub use points::{read_points, PointFile, PointFileOptions, PointFormat, SurveyPoint};
pub use volumes::{Reference, Volumes};

use spade::{DelaunayTriangulation, HasPosition, Point2, Triangulation};
use std::collections::HashMap;
use std::fmt;

/// What to do with points that share a position (within
/// [`BuildOptions::duplicate_tolerance`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DuplicatePolicy {
    /// Keep the first point read.
    First,
    /// Keep the last point read (Civil 3D's "use latest elevation").
    #[default]
    Last,
    /// One point at the mean elevation.
    Average,
}

/// How to build a surface.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildOptions {
    /// Horizontal distance below which two points are the same position.
    pub duplicate_tolerance: f64,
    pub duplicates: DuplicatePolicy,
    /// Triangles with a longer horizontal edge are removed (the "maximum
    /// triangle length" of Civil 3D), so that the hull does not bridge gaps.
    pub max_edge_length: Option<f64>,
    /// Outer boundary: triangles whose centroid lies outside are removed.
    pub boundary: Option<Vec<[f64; 2]>>,
    /// Hide boundaries: triangles whose centroid lies inside are removed.
    pub holes: Vec<Vec<[f64; 2]>>,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            duplicate_tolerance: 0.001,
            duplicates: DuplicatePolicy::default(),
            max_edge_length: None,
            boundary: None,
            holes: Vec::new(),
        }
    }
}

/// What happened while building, for the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildReport {
    /// Points given.
    pub input: usize,
    /// Points dropped for non-finite coordinates.
    pub invalid: usize,
    /// Points merged into another at the same position.
    pub duplicates: usize,
    /// Triangles of the plain triangulation.
    pub triangulated: usize,
    pub removed_by_edge_length: usize,
    pub removed_by_boundary: usize,
}

/// Why a surface could not be built or queried.
#[derive(Debug, Clone, PartialEq)]
pub enum SurfaceError {
    /// Fewer than three distinct points.
    TooFewPoints(usize),
    /// Every point on one line: no triangle exists.
    Collinear,
    /// Every triangle was removed by the length or boundary rules.
    Empty,
    /// The triangulation library refused the input.
    Triangulation(String),
    /// A contour interval that is not a positive number.
    InvalidInterval(f64),
}

impl fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SurfaceError::TooFewPoints(n) => write!(f, "a surface needs at least 3 distinct points ({n} given)"),
            SurfaceError::Collinear => write!(f, "all the points lie on one line; no surface can be built"),
            SurfaceError::Empty => write!(f, "the boundary and maximum triangle length removed every triangle"),
            SurfaceError::Triangulation(why) => write!(f, "triangulation failed: {why}"),
            SurfaceError::InvalidInterval(v) => write!(f, "contour interval must be a positive number ({v})"),
        }
    }
}

impl std::error::Error for SurfaceError {}

/// Surface statistics, as Civil 3D's surface properties list them.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceStats {
    pub points: usize,
    pub triangles: usize,
    pub min_z: f64,
    pub max_z: f64,
    /// Mean of the vertex elevations.
    pub mean_z: f64,
    /// Horizontal (plan) area of the triangles.
    pub area_2d: f64,
    /// Sloped (surface) area of the triangles.
    pub area_3d: f64,
    /// `[min_x, min_y, max_x, max_y]` of the vertices used.
    pub extents: [f64; 4],
    /// Longest and shortest horizontal triangle edge.
    pub max_edge: f64,
    pub min_edge: f64,
}

/// Slope and aspect of the surface at a point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slope {
    /// Rise over run, as a ratio (0.1 = 10 %).
    pub grade: f64,
    /// Downhill direction, degrees clockwise from grid north (0–360).
    pub aspect_deg: f64,
}

/// A triangulated surface.
#[derive(Debug, Clone, PartialEq)]
pub struct Tin {
    /// Points used by the surface, in drawing coordinates.
    pub vertices: Vec<[f64; 3]>,
    /// Triangles as vertex indices, counter-clockwise in plan.
    pub triangles: Vec<[u32; 3]>,
    index: GridIndex,
}

/// A vertex with its index, for `spade`.
#[derive(Debug, Clone, Copy)]
struct Vertex {
    pos: Point2<f64>,
    index: u32,
}

impl HasPosition for Vertex {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.pos
    }
}

impl Tin {
    /// Builds the surface of `points` (x, y, z).
    pub fn build(points: &[[f64; 3]], opts: &BuildOptions) -> Result<(Tin, BuildReport), SurfaceError> {
        let mut report = BuildReport { input: points.len(), ..Default::default() };
        let vertices = merge_duplicates(points, opts, &mut report);
        if vertices.len() < 3 {
            return Err(SurfaceError::TooFewPoints(vertices.len()));
        }
        // Relative coordinates: well conditioned whatever the magnitude
        // (UTM northings are ~10⁶ m).
        let origin = centre(&vertices);
        let spade_vertices: Vec<Vertex> = vertices
            .iter()
            .enumerate()
            .map(|(i, v)| Vertex { pos: Point2::new(v[0] - origin[0], v[1] - origin[1]), index: i as u32 })
            .collect();
        let dt: DelaunayTriangulation<Vertex> =
            DelaunayTriangulation::bulk_load(spade_vertices).map_err(|e| SurfaceError::Triangulation(format!("{e:?}")))?;
        let mut triangles: Vec<[u32; 3]> = dt
            .inner_faces()
            .map(|f| f.vertices().map(|v| v.data().index))
            .collect();
        if triangles.is_empty() {
            return Err(SurfaceError::Collinear);
        }
        report.triangulated = triangles.len();

        if let Some(max) = opts.max_edge_length.filter(|m| *m > 0.0) {
            let before = triangles.len();
            triangles.retain(|t| longest_edge(&vertices, t) <= max);
            report.removed_by_edge_length = before - triangles.len();
        }
        if opts.boundary.is_some() || !opts.holes.is_empty() {
            let before = triangles.len();
            triangles.retain(|t| {
                let c = centroid(&vertices, t);
                opts.boundary.as_ref().is_none_or(|b| point_in_polygon(c, b))
                    && !opts.holes.iter().any(|h| point_in_polygon(c, h))
            });
            report.removed_by_boundary = before - triangles.len();
        }
        if triangles.is_empty() {
            return Err(SurfaceError::Empty);
        }
        Ok((Tin::from_parts(vertices, triangles), report))
    }

    /// A surface from an existing triangulation (vertices and
    /// counter-clockwise triangles), e.g. one read back from a drawing.
    /// Vertices no triangle uses are dropped.
    pub fn from_parts(vertices: Vec<[f64; 3]>, triangles: Vec<[u32; 3]>) -> Tin {
        let mut used = vec![u32::MAX; vertices.len()];
        let mut kept = Vec::new();
        for t in &triangles {
            for &v in t {
                if used[v as usize] == u32::MAX {
                    used[v as usize] = kept.len() as u32;
                    kept.push(vertices[v as usize]);
                }
            }
        }
        let triangles: Vec<[u32; 3]> = triangles.iter().map(|t| t.map(|v| used[v as usize])).collect();
        let index = GridIndex::new(&kept, &triangles);
        Tin { vertices: kept, triangles, index }
    }

    /// The triangle containing `(x, y)` and its barycentric weights.
    fn locate(&self, x: f64, y: f64) -> Option<(usize, [f64; 3])> {
        self.index.candidates(x, y).iter().find_map(|&t| {
            let w = barycentric(&self.vertices, &self.triangles[t as usize], x, y)?;
            const EPS: f64 = -1e-9;
            (w[0] >= EPS && w[1] >= EPS && w[2] >= EPS).then_some((t as usize, w))
        })
    }

    /// Elevation of the surface at `(x, y)`, linear on the triangle; `None`
    /// outside the surface.
    pub fn elevation_at(&self, x: f64, y: f64) -> Option<f64> {
        let (t, w) = self.locate(x, y)?;
        let tri = self.triangles[t];
        Some((0..3).map(|i| w[i] * self.vertices[tri[i] as usize][2]).sum())
    }

    /// Slope and aspect of the triangle under `(x, y)`.
    pub fn slope_at(&self, x: f64, y: f64) -> Option<Slope> {
        let (t, _) = self.locate(x, y)?;
        Some(triangle_slope(&self.vertices, &self.triangles[t]))
    }

    /// Slope of every triangle (same order as [`Self::triangles`]).
    pub fn triangle_slopes(&self) -> Vec<Slope> {
        self.triangles.iter().map(|t| triangle_slope(&self.vertices, t)).collect()
    }

    /// Statistics of the surface.
    pub fn stats(&self) -> SurfaceStats {
        let (mut min_z, mut max_z, mut sum_z) = (f64::INFINITY, f64::NEG_INFINITY, 0.0);
        let mut ext = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for v in &self.vertices {
            min_z = min_z.min(v[2]);
            max_z = max_z.max(v[2]);
            sum_z += v[2];
            ext = [ext[0].min(v[0]), ext[1].min(v[1]), ext[2].max(v[0]), ext[3].max(v[1])];
        }
        let (mut a2, mut a3, mut max_edge, mut min_edge) = (0.0, 0.0, 0.0f64, f64::INFINITY);
        for t in &self.triangles {
            let [a, b, c] = t.map(|i| self.vertices[i as usize]);
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let w = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
            a2 += n[2].abs() / 2.0;
            a3 += (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() / 2.0;
            for (p, q) in [(a, b), (b, c), (c, a)] {
                let d = (q[0] - p[0]).hypot(q[1] - p[1]);
                max_edge = max_edge.max(d);
                min_edge = min_edge.min(d);
            }
        }
        SurfaceStats {
            points: self.vertices.len(),
            triangles: self.triangles.len(),
            min_z,
            max_z,
            mean_z: sum_z / self.vertices.len() as f64,
            area_2d: a2,
            area_3d: a3,
            extents: ext,
            max_edge,
            min_edge,
        }
    }

    /// Every triangle edge once, as vertex index pairs (for drawing the
    /// triangles as lines).
    pub fn edges(&self) -> Vec<[u32; 2]> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for t in &self.triangles {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                if seen.insert((a.min(b), a.max(b))) {
                    out.push([a, b]);
                }
            }
        }
        out
    }

    /// Edges used by a single triangle: the surface border (outer border and
    /// the border of holes).
    pub fn border_edges(&self) -> Vec<[u32; 2]> {
        let mut count: HashMap<(u32, u32), ([u32; 2], u32)> = HashMap::new();
        for t in &self.triangles {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                count.entry((a.min(b), a.max(b))).or_insert(([a, b], 0)).1 += 1;
            }
        }
        let mut out: Vec<[u32; 2]> = count.into_values().filter(|(_, n)| *n == 1).map(|(e, _)| e).collect();
        out.sort_unstable();
        out
    }
}

fn merge_duplicates(points: &[[f64; 3]], opts: &BuildOptions, report: &mut BuildReport) -> Vec<[f64; 3]> {
    let tol = opts.duplicate_tolerance.max(0.0);
    // Cells of the tolerance size; a duplicate is searched in the 3×3 block.
    let cell = |v: f64| if tol > 0.0 { (v / tol).floor() as i64 } else { v.to_bits() as i64 };
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    let mut out: Vec<[f64; 3]> = Vec::with_capacity(points.len());
    let mut merged: Vec<u32> = Vec::with_capacity(points.len());
    for p in points {
        if !(p[0].is_finite() && p[1].is_finite() && p[2].is_finite()) {
            report.invalid += 1;
            continue;
        }
        let (cx, cy) = (cell(p[0]), cell(p[1]));
        let found = if tol > 0.0 {
            (-1..=1)
                .flat_map(|dx| (-1..=1).map(move |dy| (cx + dx, cy + dy)))
                .filter_map(|k| grid.get(&k))
                .flatten()
                .copied()
                .find(|&i| (out[i][0] - p[0]).hypot(out[i][1] - p[1]) <= tol)
        } else {
            grid.get(&(cx, cy)).and_then(|v| v.iter().copied().find(|&i| out[i][0] == p[0] && out[i][1] == p[1]))
        };
        match found {
            Some(i) => {
                report.duplicates += 1;
                match opts.duplicates {
                    DuplicatePolicy::First => {}
                    DuplicatePolicy::Last => out[i][2] = p[2],
                    DuplicatePolicy::Average => {
                        let n = merged[i] as f64;
                        out[i][2] = (out[i][2] * n + p[2]) / (n + 1.0);
                    }
                }
                merged[i] += 1;
            }
            None => {
                grid.entry((cx, cy)).or_default().push(out.len());
                out.push(*p);
                merged.push(1);
            }
        }
    }
    out
}

fn centre(v: &[[f64; 3]]) -> [f64; 2] {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for p in v {
        x0 = x0.min(p[0]);
        y0 = y0.min(p[1]);
        x1 = x1.max(p[0]);
        y1 = y1.max(p[1]);
    }
    [(x0 + x1) / 2.0, (y0 + y1) / 2.0]
}

fn longest_edge(v: &[[f64; 3]], t: &[u32; 3]) -> f64 {
    let [a, b, c] = t.map(|i| v[i as usize]);
    (a[0] - b[0]).hypot(a[1] - b[1]).max((b[0] - c[0]).hypot(b[1] - c[1])).max((c[0] - a[0]).hypot(c[1] - a[1]))
}

fn centroid(v: &[[f64; 3]], t: &[u32; 3]) -> [f64; 2] {
    let [a, b, c] = t.map(|i| v[i as usize]);
    [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0]
}

/// Even-odd rule; the polygon may be open or closed.
fn point_in_polygon(p: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn barycentric(v: &[[f64; 3]], t: &[u32; 3], x: f64, y: f64) -> Option<[f64; 3]> {
    let [a, b, c] = t.map(|i| v[i as usize]);
    let det = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if det.abs() < f64::EPSILON * (a[0].abs() + a[1].abs() + 1.0) {
        return None;
    }
    let w0 = ((b[1] - c[1]) * (x - c[0]) + (c[0] - b[0]) * (y - c[1])) / det;
    let w1 = ((c[1] - a[1]) * (x - c[0]) + (a[0] - c[0]) * (y - c[1])) / det;
    Some([w0, w1, 1.0 - w0 - w1])
}

fn triangle_slope(v: &[[f64; 3]], t: &[u32; 3]) -> Slope {
    let [a, b, c] = t.map(|i| v[i as usize]);
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let w = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
    if n[2].abs() < f64::MIN_POSITIVE {
        return Slope { grade: f64::INFINITY, aspect_deg: 0.0 };
    }
    // Gradient of z = f(x, y): (-nx/nz, -ny/nz); downhill is its opposite.
    let (gx, gy) = (-n[0] / n[2], -n[1] / n[2]);
    let grade = gx.hypot(gy);
    let aspect_deg = if grade == 0.0 { 0.0 } else { (-gx).atan2(-gy).to_degrees().rem_euclid(360.0) };
    Slope { grade, aspect_deg }
}

/// Uniform grid of triangle bounding boxes, for point queries.
#[derive(Debug, Clone, PartialEq)]
struct GridIndex {
    origin: [f64; 2],
    cell: f64,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
}

impl GridIndex {
    fn new(v: &[[f64; 3]], tris: &[[u32; 3]]) -> Self {
        let mut ext = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for p in v {
            ext = [ext[0].min(p[0]), ext[1].min(p[1]), ext[2].max(p[0]), ext[3].max(p[1])];
        }
        let (w, h) = ((ext[2] - ext[0]).max(1e-9), (ext[3] - ext[1]).max(1e-9));
        // About two triangles per cell.
        let target = (tris.len() / 2).max(1) as f64;
        let cell = ((w * h) / target).sqrt().max(1e-9);
        let cols = ((w / cell).ceil() as usize).clamp(1, 4096);
        let rows = ((h / cell).ceil() as usize).clamp(1, 4096);
        let cell = (w / cols as f64).max(h / rows as f64);
        let mut cells = vec![Vec::new(); cols * rows];
        let at = |x: f64, y: f64| {
            (
                (((x - ext[0]) / cell) as usize).min(cols - 1),
                (((y - ext[1]) / cell) as usize).min(rows - 1),
            )
        };
        for (i, t) in tris.iter().enumerate() {
            let [a, b, c] = t.map(|k| v[k as usize]);
            let (c0, r0) = at(a[0].min(b[0]).min(c[0]), a[1].min(b[1]).min(c[1]));
            let (c1, r1) = at(a[0].max(b[0]).max(c[0]), a[1].max(b[1]).max(c[1]));
            for r in r0..=r1 {
                for col in c0..=c1 {
                    cells[r * cols + col].push(i as u32);
                }
            }
        }
        GridIndex { origin: [ext[0], ext[1]], cell, cols, rows, cells }
    }

    /// Triangles whose cells meet the box `min`–`max` (a triangle may be
    /// listed more than once).
    fn candidates_in(&self, min: [f64; 2], max: [f64; 2], out: &mut Vec<u32>) {
        let cell = |v: f64, o: f64, n: usize| -> Option<usize> {
            let f = (v - o) / self.cell;
            f.is_finite().then(|| (f.max(0.0) as usize).min(n - 1))
        };
        let (Some(c0), Some(r0), Some(c1), Some(r1)) = (
            cell(min[0], self.origin[0], self.cols),
            cell(min[1], self.origin[1], self.rows),
            cell(max[0], self.origin[0], self.cols),
            cell(max[1], self.origin[1], self.rows),
        ) else {
            return;
        };
        let right = self.origin[0] + self.cols as f64 * self.cell;
        let top = self.origin[1] + self.rows as f64 * self.cell;
        if max[0] < self.origin[0] || max[1] < self.origin[1] || min[0] > right || min[1] > top {
            return;
        }
        for r in r0..=r1 {
            for c in c0..=c1 {
                out.extend_from_slice(&self.cells[r * self.cols + c]);
            }
        }
    }

    fn candidates(&self, x: f64, y: f64) -> &[u32] {
        let (fx, fy) = ((x - self.origin[0]) / self.cell, (y - self.origin[1]) / self.cell);
        if !(fx.is_finite() && fy.is_finite()) || fx < -1e-9 || fy < -1e-9 {
            return &[];
        }
        let (c, r) = (fx as usize, fy as usize);
        let (c, r) = (
            if c == self.cols && fx <= self.cols as f64 + 1e-9 { c - 1 } else { c },
            if r == self.rows && fy <= self.rows as f64 + 1e-9 { r - 1 } else { r },
        );
        if c >= self.cols || r >= self.rows {
            return &[];
        }
        &self.cells[r * self.cols + c]
    }
}

#[cfg(test)]
mod tests;
