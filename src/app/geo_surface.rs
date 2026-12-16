//! TIN surfaces in a drawing (phase S2): created from CSV point files,
//! stored in the drawing, drawn with ordinary entities.
//!
//! | Command | Effect |
//! |---|---|
//! | `GEOSURFACE CREATE name "file.csv" [FORMAT f] [MAXEDGE m] [INTERVAL m] [MAJOR n] [BASE z] [DUPLICATES FIRST\|LAST\|AVERAGE] [CRS id]` | reads the points, builds the surface, draws it |
//! | `GEOSURFACE REBUILD name [options]` | builds it again from its stored points (options may change) |
//! | `… SHOW TIN,BORDER,MAJOR,MINOR,EDGES \| ALL \| NONE` · `… SMOOTH 0–3` | display style: drawn components, contour smoothing |
//! | `… ANALYSIS NONE\|ELEVATION\|SLOPE` · `… BANDS n` · `… SLOPES "0,2,5,10"` | analysis bands as coloured hatches, with their areas (S4) |
//! | `GEOSURFACE` / `GEOSURFACE NEW` | the Surfaces dialog / its new-surface form |
//! | `GEOSURFACE VOLUME name base comparison\|z [INTERVAL m] [SHOW …]` | cut and fill against another surface or a level (S5, [`volume`]) |
//! | `GEOSURFACE ERASE name` | removes the surface and its drawing |
//! | `GEOSURFACE ?` / `GEOSURFACE ? name` | lists the surfaces / one surface |
//!
//! **Definition** (the source of truth): one XRECORD per surface in the
//! dictionary [`DICT`] of the named-objects dictionary, with the points (in
//! drawing coordinates) and the build and contour options. The triangulation
//! is not stored: it is rebuilt from the points, deterministically.
//!
//! **Drawing**: ordinary entities that every DWG/DXF reader shows, tagged
//! with XDATA [`APP`] = surface name and placed on the surface's layers:
//!
//! | Layer | Entities |
//! |---|---|
//! | `SURF-<name>-TIN` | triangles: `PolyfaceMesh`es of at most 32 767 vertices (the format's limit) |
//! | `SURF-<name>-BORDER` | border: 3D polylines |
//! | `SURF-<name>-MAJOR` / `-MINOR` | contours: polylines at their elevation |
//!
//! Rebuilding replaces these entities; nothing else in the drawing moves.

use super::{Message, OpenCADStudio};
use document::entities::{EntityType, LwPolyline, PolyfaceMesh, Polyline3D};
use document::objects::{DictionaryCloningFlags, ObjectType, XRecord, XRecordEntry, XRecordValue};
use document::types::{Handle, Vector2, Vector3};
use document::Document;
use iced::Task;
use ocs_geo::crs::{utm_zone, Transformer};
use ocs_geo::surface::{
    read_points, BuildOptions, ContourOptions, DuplicatePolicy, PointFileOptions, PointFormat, Tin,
};

inventory::submit!(crate::command::CommandRegistration {
    names: &["GEOSURFACE"]
});

/// Dictionary of surface definitions, under the named-objects dictionary.
pub(crate) const DICT: &str = "OCS_SURFACES";
/// XDATA application of the entities that draw a surface.
pub(crate) const APP: &str = "OCS_SURFACE";
const VERSION: i32 = 1;
/// Contour levels a surface may draw at most.
const MAX_LEVELS: usize = 2000;
/// Points above which a new surface is created without its triangle mesh
/// unless SHOW asks for it (S6).
pub(crate) const LARGE_SURFACE: usize = 100_000;
/// Vertices of one polyface mesh (16-bit indices in DWG/DXF).
const MAX_MESH_VERTICES: usize = 32_767;

/// A surface as stored in the drawing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SurfaceDef {
    pub name: String,
    /// Point file it was created from (information only).
    pub source: String,
    /// Layout the file was read with (`PNEZD`, … or `HEADER`).
    pub format: String,
    pub duplicates: DuplicatePolicy,
    pub duplicate_tolerance: f64,
    pub max_edge_length: Option<f64>,
    pub interval: f64,
    pub base: f64,
    pub major_every: u32,
    /// Drawn components ([`SHOW_TIN`] | [`SHOW_BORDER`] | [`SHOW_MAJOR`] | [`SHOW_MINOR`]).
    pub show: u8,
    /// Contour smoothing rounds (0 = exact TIN contours).
    pub smooth: u8,
    /// Analysis bands drawn (S4).
    pub analysis: Analysis,
    /// Number of equal elevation bands.
    pub bands: u32,
    /// Slope range limits, in percent (`0,2,5,10`).
    pub slopes: String,
    /// Points in drawing coordinates.
    pub points: Vec<[f64; 3]>,
}

pub(crate) const SHOW_TIN: u8 = 1;
pub(crate) const SHOW_BORDER: u8 = 2;
pub(crate) const SHOW_MAJOR: u8 = 4;
pub(crate) const SHOW_MINOR: u8 = 8;
/// Triangle edges as lines (S4): visible in plan, heavier; off by default.
pub(crate) const SHOW_EDGES: u8 = 16;
pub(crate) const SHOW_ALL: u8 = 31;
/// What a new surface shows: everything but the triangle edges.
pub(crate) const SHOW_DEFAULT: u8 = SHOW_TIN | SHOW_BORDER | SHOW_MAJOR | SHOW_MINOR;
/// Component bits and their names in `SHOW` (and layer suffixes).
pub(crate) const COMPONENTS: [(u8, &str); 5] =
    [(SHOW_TIN, "TIN"), (SHOW_BORDER, "BORDER"), (SHOW_MAJOR, "MAJOR"), (SHOW_MINOR, "MINOR"), (SHOW_EDGES, "EDGES")];

/// Surface analysis drawn as coloured bands (S4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Analysis {
    #[default]
    None,
    Elevation,
    Slope,
}

impl Analysis {
    pub(crate) fn parse(s: &str) -> Option<Analysis> {
        match s.trim().to_ascii_uppercase().as_str() {
            "NONE" | "OFF" => Some(Analysis::None),
            "ELEVATION" | "ELEVATIONS" | "Z" => Some(Analysis::Elevation),
            "SLOPE" | "SLOPES" => Some(Analysis::Slope),
            _ => None,
        }
    }
}

/// Default slope ranges, in percent (Civil 3D-like).
pub(crate) const DEFAULT_SLOPES: &str = "0,2,5,10,15,25";

/// `0,2,5,10` (percent, ascending) → ratios.
pub(crate) fn parse_slopes(s: &str) -> Option<Vec<f64>> {
    let v: Option<Vec<f64>> = s.split([',', ';', ' ']).filter(|p| !p.trim().is_empty()).map(|p| number(p).filter(|x| *x >= 0.0)).collect();
    let v = v?;
    (v.len() >= 2 && v.len() <= 20 && v.windows(2).all(|w| w[0] < w[1])).then(|| v.iter().map(|p| p / 100.0).collect())
}

/// Colour of band `k` of `n`: blue → green → yellow → red for elevations,
/// green → yellow → red for slopes.
pub(crate) fn band_color(analysis: Analysis, k: usize, n: usize) -> (u8, u8, u8) {
    let stops: &[(u8, u8, u8)] = match analysis {
        Analysis::Slope => &[(46, 160, 67), (240, 200, 40), (230, 120, 30), (200, 30, 30)],
        _ => &[(40, 90, 200), (40, 180, 200), (60, 170, 80), (230, 210, 60), (230, 120, 40), (190, 40, 40)],
    };
    let t = if n <= 1 { 0.0 } else { k as f64 / (n - 1) as f64 };
    let f = t * (stops.len() - 1) as f64;
    let (i, frac) = ((f.floor() as usize).min(stops.len() - 2), f - f.floor().min((stops.len() - 2) as f64));
    let (a, b) = (stops[i], stops[i + 1]);
    let mix = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * frac).round().clamp(0.0, 255.0) as u8;
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

/// `TIN,BORDER` · `ALL` · `NONE` → component bits.
pub(crate) fn parse_show(s: &str) -> Option<u8> {
    let up = s.trim().to_ascii_uppercase();
    match up.as_str() {
        "ALL" => return Some(SHOW_ALL),
        "NONE" => return Some(0),
        _ => {}
    }
    up.split([',', '+', ';']).try_fold(0u8, |acc, part| {
        COMPONENTS.iter().find(|(_, n)| *n == part.trim()).map(|(bit, _)| acc | bit)
    })
}

/// Component bits → `TIN,BORDER,…` (`NONE` when empty).
pub(crate) fn show_text(bits: u8) -> String {
    let names: Vec<&str> = COMPONENTS.iter().filter(|(b, _)| bits & b != 0).map(|(_, n)| *n).collect();
    if names.is_empty() {
        "NONE".into()
    } else {
        names.join(",")
    }
}

impl SurfaceDef {
    fn build_options(&self) -> BuildOptions {
        BuildOptions {
            duplicate_tolerance: self.duplicate_tolerance,
            duplicates: self.duplicates,
            max_edge_length: self.max_edge_length,
            ..Default::default()
        }
    }

    fn contour_options(&self) -> ContourOptions {
        ContourOptions { interval: self.interval, base: self.base, major_every: self.major_every }
    }
}

/// Options typed after `CREATE` / `REBUILD`.
#[derive(Debug, Default)]
struct Args {
    format: Option<PointFormat>,
    max_edge: Option<Option<f64>>,
    interval: Option<f64>,
    major: Option<u32>,
    base: Option<f64>,
    duplicates: Option<DuplicatePolicy>,
    crs: Option<String>,
    show: Option<u8>,
    smooth: Option<u8>,
    analysis: Option<Analysis>,
    bands: Option<u32>,
    slopes: Option<String>,
}

fn number(s: &str) -> Option<f64> {
    s.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Letters, digits, spaces, `-` and `_` (valid in layer names everywhere).
fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
}

pub(crate) fn layer(name: &str, part: &str) -> String {
    format!("SURF-{name}-{part}")
}

// ── Storage ─────────────────────────────────────────────────────────────

fn dict_handle(doc: &Document) -> Option<Handle> {
    match doc.objects.get(&doc.header.named_objects_dict_handle) {
        Some(ObjectType::Dictionary(d)) => d.get(DICT),
        _ => None,
    }
}

fn entry_handle(doc: &Document, name: &str) -> Option<Handle> {
    match doc.objects.get(&dict_handle(doc)?) {
        Some(ObjectType::Dictionary(d)) => d.get(name),
        _ => None,
    }
}

fn policy_code(p: DuplicatePolicy) -> i16 {
    match p {
        DuplicatePolicy::First => 0,
        DuplicatePolicy::Last => 1,
        DuplicatePolicy::Average => 2,
    }
}

fn decode(x: &XRecord) -> Option<SurfaceDef> {
    let mut d = SurfaceDef {
        name: String::new(),
        source: String::new(),
        format: String::new(),
        duplicates: DuplicatePolicy::Last,
        duplicate_tolerance: 0.001,
        max_edge_length: None,
        interval: 1.0,
        base: 0.0,
        major_every: 5,
        show: SHOW_DEFAULT,
        smooth: 0,
        analysis: Analysis::None,
        bands: 6,
        slopes: DEFAULT_SLOPES.into(),
        points: Vec::new(),
    };
    let mut tagged = false;
    for e in &x.entries {
        match (e.code, &e.value) {
            (1, XRecordValue::String(s)) => tagged = s == APP,
            (300, XRecordValue::String(s)) => d.name = s.clone(),
            (302, XRecordValue::String(s)) => d.source = s.clone(),
            (303, XRecordValue::String(s)) => d.format = s.clone(),
            (70, XRecordValue::Int16(v)) => {
                d.duplicates = match v {
                    0 => DuplicatePolicy::First,
                    2 => DuplicatePolicy::Average,
                    _ => DuplicatePolicy::Last,
                }
            }
            (71, XRecordValue::Int16(v)) => d.major_every = (*v).max(0) as u32,
            (72, XRecordValue::Int16(v)) => d.show = (*v).clamp(0, SHOW_ALL as i16) as u8,
            (73, XRecordValue::Int16(v)) => d.smooth = (*v).clamp(0, 3) as u8,
            (74, XRecordValue::Int16(v)) => {
                d.analysis = match v {
                    1 => Analysis::Elevation,
                    2 => Analysis::Slope,
                    _ => Analysis::None,
                }
            }
            (75, XRecordValue::Int16(v)) => d.bands = (*v).clamp(2, 20) as u32,
            (304, XRecordValue::String(s)) if parse_slopes(s).is_some() => d.slopes = s.clone(),
            (40, XRecordValue::Double(v)) if v.is_finite() => d.duplicate_tolerance = v.max(0.0),
            (41, XRecordValue::Double(v)) => d.max_edge_length = (v.is_finite() && *v > 0.0).then_some(*v),
            (42, XRecordValue::Double(v)) if v.is_finite() && *v > 0.0 => d.interval = *v,
            (43, XRecordValue::Double(v)) if v.is_finite() => d.base = *v,
            (10, XRecordValue::Point3D(px, py, pz)) => d.points.push([*px, *py, *pz]),
            _ => {}
        }
    }
    (tagged && !d.name.is_empty()).then_some(d)
}

/// Every surface of the drawing, in dictionary order.
pub(crate) fn read_all(doc: &Document) -> Vec<SurfaceDef> {
    let Some(Some(ObjectType::Dictionary(dict))) = dict_handle(doc).map(|h| doc.objects.get(&h)) else {
        return Vec::new();
    };
    dict.values()
        .filter_map(|h| match doc.objects.get(&h) {
            Some(ObjectType::XRecord(x)) => decode(x),
            _ => None,
        })
        .collect()
}

pub(crate) fn read(doc: &Document, name: &str) -> Option<SurfaceDef> {
    match doc.objects.get(&entry_handle(doc, name)?) {
        Some(ObjectType::XRecord(x)) => decode(x),
        _ => None,
    }
}

/// Writes (adds or replaces) a surface definition.
pub(crate) fn write(doc: &mut Document, def: &SurfaceDef) {
    let mut entries = vec![
        XRecordEntry::string(1, APP),
        XRecordEntry::new(90, XRecordValue::Int32(VERSION)),
        XRecordEntry::string(300, &def.name),
        XRecordEntry::string(302, &def.source),
        XRecordEntry::string(303, &def.format),
        XRecordEntry::new(70, XRecordValue::Int16(policy_code(def.duplicates))),
        XRecordEntry::new(71, XRecordValue::Int16(def.major_every.min(i16::MAX as u32) as i16)),
        XRecordEntry::new(72, XRecordValue::Int16(def.show as i16)),
        XRecordEntry::new(73, XRecordValue::Int16(def.smooth as i16)),
        XRecordEntry::new(74, XRecordValue::Int16(def.analysis as i16)),
        XRecordEntry::new(75, XRecordValue::Int16(def.bands as i16)),
        XRecordEntry::string(304, &def.slopes),
        XRecordEntry::new(40, XRecordValue::Double(def.duplicate_tolerance)),
        XRecordEntry::new(41, XRecordValue::Double(def.max_edge_length.unwrap_or(0.0))),
        XRecordEntry::new(42, XRecordValue::Double(def.interval)),
        XRecordEntry::new(43, XRecordValue::Double(def.base)),
    ];
    entries.extend(def.points.iter().map(|p| XRecordEntry::new(10, XRecordValue::Point3D(p[0], p[1], p[2]))));

    let root = doc.header.named_objects_dict_handle;
    if !matches!(doc.objects.get(&root), Some(ObjectType::Dictionary(_))) {
        return;
    }
    let dict = match dict_handle(doc) {
        Some(h) if matches!(doc.objects.get(&h), Some(ObjectType::Dictionary(_))) => h,
        _ => {
            let h = doc.allocate_handle();
            let mut d = document::objects::Dictionary::new();
            d.handle = h;
            d.owner = root;
            d.reactors = vec![root];
            d.hard_owner = true;
            doc.objects.insert(h, ObjectType::Dictionary(d));
            if let Some(ObjectType::Dictionary(r)) = doc.objects.get_mut(&root) {
                r.add_entry(DICT, h);
            }
            h
        }
    };
    if let Some(h) = entry_handle(doc, &def.name) {
        if let Some(ObjectType::XRecord(x)) = doc.objects.get_mut(&h) {
            x.entries = entries;
            return;
        }
    }
    let h = doc.allocate_handle();
    let mut x = XRecord::new();
    x.handle = h;
    x.owner = dict;
    x.reactors = vec![dict];
    x.cloning_flags = DictionaryCloningFlags::KeepExisting;
    x.entries = entries;
    doc.objects.insert(h, ObjectType::XRecord(x));
    if let Some(ObjectType::Dictionary(d)) = doc.objects.get_mut(&dict) {
        d.add_entry(def.name.clone(), h);
    }
}

/// Removes a surface definition; `true` when there was one.
pub(crate) fn remove(doc: &mut Document, name: &str) -> bool {
    let (Some(dict), Some(h)) = (dict_handle(doc), entry_handle(doc, name)) else {
        return false;
    };
    if let Some(ObjectType::Dictionary(d)) = doc.objects.get_mut(&dict) {
        d.remove(name);
    }
    doc.objects.remove(&h);
    true
}

// ── Drawing ─────────────────────────────────────────────────────────────

/// The entities that draw a surface (untagged, without layer).
fn drawing(tin: &Tin, contours: &[ocs_geo::surface::Contour], def: &SurfaceDef, bands: &[ocs_geo::surface::Band]) -> Vec<(&'static str, EntityType)> {
    let (show, smooth) = (def.show, def.smooth);
    let mut out = Vec::new();
    // Bands first: drawn under the lines.
    let z = tin.stats().min_z;
    for (k, b) in bands.iter().enumerate() {
        if b.loops.is_empty() {
            continue;
        }
        let mut h = document::entities::Hatch::solid();
        h.elevation = z;
        for l in &b.loops {
            let mut path = document::entities::BoundaryPath::new();
            path.add_edge(document::entities::BoundaryEdge::Polyline(document::entities::PolylineEdge::new(
                l.iter().map(|p| Vector2::new(p[0], p[1])).collect(),
                true,
            )));
            h.add_path(path);
        }
        let (r, g, bl) = band_color(def.analysis, k, bands.len());
        h.common.color = document::types::Color::Rgb { r, g, b: bl };
        out.push(("ANALYSIS", EntityType::Hatch(Box::new(h))));
    }
    if show & SHOW_TIN != 0 {
        triangles(tin, &mut out);
    }
    if show & SHOW_EDGES != 0 {
        for run in tin.edge_runs() {
            let pl = Polyline3D::from_points(
                run.iter()
                    .map(|&v| {
                        let p = tin.vertices[v as usize];
                        Vector3::new(p[0], p[1], p[2])
                    })
                    .collect(),
            );
            out.push(("EDGES", EntityType::Polyline3D(pl)));
        }
    }
    if show & SHOW_BORDER != 0 {
        border(tin, &mut out);
    }
    for c in contours {
        let part = if c.major { SHOW_MAJOR } else { SHOW_MINOR };
        if show & part == 0 {
            continue;
        }
        let c = if smooth > 0 { c.smoothed(smooth as u32) } else { c.clone() };
        let mut pl = LwPolyline::from_points(c.points.iter().map(|p| Vector2::new(p[0], p[1])).collect());
        pl.elevation = c.elevation;
        pl.is_closed = c.closed;
        out.push((if c.major { "MAJOR" } else { "MINOR" }, EntityType::LwPolyline(pl)));
    }
    out
}

/// The triangles, in meshes of at most [`MAX_MESH_VERTICES`] vertices.
fn triangles(tin: &Tin, out: &mut Vec<(&'static str, EntityType)>) {
    let mut mesh = PolyfaceMesh::new();
    let mut map: std::collections::HashMap<u32, i16> = std::collections::HashMap::new();
    for t in &tin.triangles {
        let new = t.iter().filter(|v| !map.contains_key(v)).count();
        if mesh.vertices.len() + new > MAX_MESH_VERTICES {
            out.push(("TIN", EntityType::PolyfaceMesh(std::mem::replace(&mut mesh, PolyfaceMesh::new()))));
            map.clear();
        }
        let idx = t.map(|v| {
            *map.entry(v).or_insert_with(|| {
                let p = tin.vertices[v as usize];
                mesh.add_vertex_xyz(p[0], p[1], p[2])
            })
        });
        mesh.add_triangle(idx[0], idx[1], idx[2]);
    }
    if !mesh.faces.is_empty() {
        out.push(("TIN", EntityType::PolyfaceMesh(mesh)));
    }
}

/// The border (outer and holes), as 3D polylines.
fn border(tin: &Tin, out: &mut Vec<(&'static str, EntityType)>) {
    for (run, closed) in chain_edges(&tin.border_edges()) {
        let mut pl = Polyline3D::from_points(
            run.iter().map(|&v| {
                let p = tin.vertices[v as usize];
                Vector3::new(p[0], p[1], p[2])
            }).collect(),
        );
        if closed {
            pl.close();
        }
        out.push(("BORDER", EntityType::Polyline3D(pl)));
    }
}

/// Joins edges (vertex pairs) into runs; `true` when a run closes.
fn chain_edges(edges: &[[u32; 2]]) -> Vec<(Vec<u32>, bool)> {
    let mut at: std::collections::HashMap<u32, Vec<usize>> = std::collections::HashMap::new();
    for (k, e) in edges.iter().enumerate() {
        at.entry(e[0]).or_default().push(k);
        at.entry(e[1]).or_default().push(k);
    }
    let mut used = vec![false; edges.len()];
    let mut out = Vec::new();
    let mut order: Vec<usize> = (0..edges.len()).filter(|&k| edges[k].iter().any(|v| at[v].len() != 2)).collect();
    order.extend(0..edges.len());
    for first in order {
        if used[first] {
            continue;
        }
        used[first] = true;
        let start = if at[&edges[first][0]].len() != 2 { edges[first][0] } else { edges[first][1] };
        let mut run = vec![start, if start == edges[first][0] { edges[first][1] } else { edges[first][0] }];
        let mut closed = false;
        loop {
            let last = *run.last().unwrap();
            if last == start {
                closed = true;
                run.pop();
                break;
            }
            let Some(&next) = at[&last].iter().find(|&&k| !used[k]) else { break };
            used[next] = true;
            run.push(if edges[next][0] == last { edges[next][1] } else { edges[next][0] });
        }
        out.push((run, closed));
    }
    out
}

/// The analysis bands of a surface (empty without analysis).
pub(crate) fn surface_bands(tin: &Tin, def: &SurfaceDef) -> Vec<ocs_geo::surface::Band> {
    match def.analysis {
        Analysis::None => Vec::new(),
        Analysis::Elevation => {
            let st = tin.stats();
            tin.elevation_bands(&ocs_geo::surface::equal_breaks(st.min_z, st.max_z, def.bands.max(2) as usize))
        }
        Analysis::Slope => tin.slope_bands(&parse_slopes(&def.slopes).unwrap_or_else(|| parse_slopes(DEFAULT_SLOPES).unwrap())),
    }
}

/// `12.50 – 15.00` (elevations) or `5 – 10 %` / `≥ 25 %` (slopes).
pub(crate) fn band_label(analysis: Analysis, b: &ocs_geo::surface::Band) -> String {
    match analysis {
        Analysis::Slope if b.high.is_infinite() => format!("≥ {} %", b.low * 100.0),
        Analysis::Slope => format!("{} – {} %", b.low * 100.0, b.high * 100.0),
        _ => format!("{:.2} – {:.2}", b.low, b.high),
    }
}

// ── Triangulation cache ─────────────────────────────────────────────────

/// Identifies a definition's content without decoding it: the entry list's
/// address and length (an edit, an undo or a reopened drawing gives a new
/// list) plus a few sampled values.
type Fingerprint = (usize, usize, u64);

/// Whether a record is tagged `app` (group 1, first in the record).
fn tagged(x: &XRecord, app: &str) -> bool {
    x.entries.iter().find(|e| e.code == 1).is_some_and(|e| matches!(&e.value, XRecordValue::String(s) if s == app))
}

fn fingerprint(x: &XRecord) -> Fingerprint {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let n = x.entries.len();
    for k in [0, n / 3, n / 2, 2 * n / 3, n.saturating_sub(1)] {
        if let Some(e) = x.entries.get(k) {
            e.code.hash(&mut h);
            format!("{:?}", e.value).hash(&mut h);
        }
    }
    (x.entries.as_ptr() as usize, n, h.finish())
}

/// Triangulations of the surfaces, by drawing tab and record, rebuilt only
/// when the definition changes. Building happens on first use (a query, the
/// dialog) or right after GEOSURFACE builds it.
#[derive(Default)]
pub(crate) struct SurfaceCache {
    map: std::cell::RefCell<rustc_hash::FxHashMap<CacheKey, (Fingerprint, std::sync::Arc<Tin>)>>,
}

/// (drawing tab id, definition record).
type CacheKey = (u64, Handle);

impl OpenCADStudio {
    /// Every surface of drawing `i` with its triangulation.
    pub(in crate::app) fn surface_tins(&self, i: usize) -> Vec<(String, std::sync::Arc<Tin>)> {
        let Some(tab) = self.tabs.get(i) else { return Vec::new() };
        let doc = &tab.scene.session.document;
        let Some(Some(ObjectType::Dictionary(dict))) = dict_handle(doc).map(|h| doc.objects.get(&h)) else {
            return Vec::new();
        };
        let mut cache = self.geo.surfaces.map.borrow_mut();
        let mut out = Vec::new();
        for (name, h) in dict.iter() {
            let Some(ObjectType::XRecord(x)) = doc.objects.get(&h) else { continue };
            if !tagged(x, APP) {
                continue;
            }
            let fp = fingerprint(x);
            let key = (tab.id, h);
            if let Some((cached, tin)) = cache.get(&key) {
                if *cached == fp {
                    out.push((name.to_string(), tin.clone()));
                    continue;
                }
            }
            let Some(def) = decode(x) else { continue };
            if let Ok((tin, _)) = Tin::build(&def.points, &def.build_options()) {
                let tin = std::sync::Arc::new(tin);
                cache.insert(key, (fp, tin.clone()));
                out.push((name.to_string(), tin));
            }
        }
        out
    }

    fn surface_cache_put(&self, i: usize, name: &str, tin: Tin) {
        let doc = &self.tabs[i].scene.session.document;
        if let Some(h) = entry_handle(doc, name) {
            if let Some(ObjectType::XRecord(x)) = doc.objects.get(&h) {
                self.geo.surfaces.map.borrow_mut().insert((self.tabs[i].id, h), (fingerprint(x), std::sync::Arc::new(tin)));
            }
        }
    }

    /// Elevation of the first surface under `(x, y)`: (surface, z).
    pub(in crate::app) fn surface_elevation(&self, i: usize, x: f64, y: f64) -> Option<(String, f64)> {
        self.surface_tins(i).into_iter().find_map(|(n, t)| t.elevation_at(x, y).map(|z| (n, z)))
    }

    /// Status-bar text for the cursor: `Z 12.345 Terreno`.
    pub(in crate::app) fn surface_status(&self, i: usize, cursor: glam::DVec3) -> Option<String> {
        if !cursor.is_finite() {
            return None;
        }
        let volume = self.volume_status(i, cursor.x, cursor.y);
        let Some((name, z)) = self.surface_elevation(i, cursor.x, cursor.y) else { return volume };
        let slope = self
            .surface_tins(i)
            .into_iter()
            .find(|(n, _)| *n == name)
            .and_then(|(_, t)| t.slope_at(cursor.x, cursor.y))
            .map_or_else(String::new, |s| format!("{:.1}", s.grade * 100.0));
        let s = crate::tr!("geo-surface", "status", z = format!("{z:.3}"), slope = slope, name = name);
        Some(match volume {
            Some(v) => format!("{s} · {v}"),
            None => s,
        })
    }
}

// ── Surfaces dialog ─────────────────────────────────────────────────────

use crate::ui::window::geo_surface::{
    AnalysisChoice, CompareChoice, DupChoice, LegendRow, Row as PanelRow, State as PanelState, SurfaceMsg, VolumeRow,
};

/// Options of the form as GEOSURFACE arguments.
fn panel_options(s: &PanelState) -> String {
    let edge = if s.max_edge.trim().is_empty() { "0" } else { s.max_edge.trim() };
    let or = |v: &str, d: &'static str| if v.trim().is_empty() { d.to_string() } else { v.trim().to_string() };
    format!(
        "MAXEDGE {edge} DUPLICATES {} INTERVAL {} MAJOR {} BASE {} SMOOTH {}{} ANALYSIS {} BANDS {} SLOPES \"{}\"",
        s.duplicates.word(),
        or(&s.interval, "1"),
        or(&s.major, "5"),
        or(&s.base, "0"),
        s.smooth,
        if s.creating && !s.show_touched { String::new() } else { format!(" SHOW {}", show_text(s.show)) },
        s.analysis.word(),
        or(&s.bands, "6"),
        or(&s.slopes, DEFAULT_SLOPES)
    )
}

impl OpenCADStudio {
    /// Opens the Surfaces dialog (on the new-surface form with `creating`,
    /// or when the drawing has no surface).
    pub(in crate::app) fn open_surface_panel(&mut self, creating: bool) {
        let mut state = self.geo.surface_panel.take().unwrap_or_default();
        state.note = None;
        self.geo.surface_panel = Some(state);
        self.refresh_surface_panel();
        if let Some(state) = self.geo.surface_panel.as_mut() {
            if creating || state.rows.is_empty() {
                state.creating = true;
                state.selected = None;
            } else if state.selected.as_ref().is_none_or(|n| !state.rows.iter().any(|r| &r.name == n)) {
                let first = state.rows[0].name.clone();
                self.select_surface(&first);
            }
        }
        self.active_modal = Some(super::ModalKind::GeoSurface);
    }

    fn refresh_surface_panel(&mut self) {
        let i = self.active_tab;
        let defs = read_all(&self.tabs[i].scene.session.document);
        let tins = self.surface_tins(i);
        let rows: Vec<PanelRow> = defs
            .iter()
            .filter_map(|d| {
                let tin = tins.iter().find(|(n, _)| *n == d.name)?.1.clone();
                let st = tin.stats();
                let bands = surface_bands(&tin, d);
                let legend = bands
                    .iter()
                    .enumerate()
                    .map(|(k, b)| LegendRow {
                        color: band_color(d.analysis, k, bands.len()),
                        range: band_label(d.analysis, b),
                        area: b.area_2d,
                        percent: if st.area_2d > 0.0 { 100.0 * b.area_2d / st.area_2d } else { 0.0 },
                    })
                    .collect();
                Some(PanelRow {
                    name: d.name.clone(),
                    points: st.points,
                    triangles: st.triangles,
                    min_z: st.min_z,
                    max_z: st.max_z,
                    mean_z: st.mean_z,
                    area_2d: st.area_2d,
                    area_3d: st.area_3d,
                    source: d.source.clone(),
                    format: d.format.clone(),
                    legend,
                })
            })
            .collect();
        let volumes = read_volumes(&self.tabs[i].scene.session.document)
            .into_iter()
            .map(|v| VolumeRow {
                name: v.name.clone(),
                base: v.base.clone(),
                comparison: v.comparison.text(),
                cut: v.result.cut,
                fill: v.result.fill,
                cut_area: v.result.cut_area,
                fill_area: v.result.fill_area,
                area: v.result.area_2d,
                min_dz: v.result.min_dz,
                max_dz: v.result.max_dz,
            })
            .collect();
        if let Some(state) = self.geo.surface_panel.as_mut() {
            state.rows = rows;
            state.volumes = volumes;
        }
    }

    /// Shows surface `name` with its options in the form.
    fn select_surface(&mut self, name: &str) {
        let def = read(&self.tabs[self.active_tab].scene.session.document, name);
        let volume = read_volume(&self.tabs[self.active_tab].scene.session.document, name);
        let Some(state) = self.geo.surface_panel.as_mut() else { return };
        state.creating = false;
        state.creating_volume = false;
        state.selected = Some(name.to_string());
        if let Some(v) = volume {
            state.vol_interval = v.interval.to_string();
            state.vol_show = v.show;
        }
        if let Some(d) = def {
            state.max_edge = d.max_edge_length.map(|m| m.to_string()).unwrap_or_default();
            state.duplicates = DupChoice(d.duplicates);
            state.interval = d.interval.to_string();
            state.major = d.major_every.to_string();
            state.base = d.base.to_string();
            state.smooth = d.smooth;
            state.show = d.show;
            state.analysis = AnalysisChoice(d.analysis as u8);
            state.bands = d.bands.to_string();
            state.slopes = d.slopes.clone();
        }
    }

    /// Runs a GEOSURFACE line from the dialog; `Some(error)` when it failed.
    fn surface_panel_run(&mut self, line: &str) -> Option<String> {
        let errors = self.command_line.error_revision;
        let _ = self.dispatch_command(line);
        (self.command_line.error_revision != errors).then(|| self.command_line.last_error.clone().unwrap_or_default())
    }

    pub(in crate::app) fn on_geo_surface(&mut self, m: SurfaceMsg) -> Task<Message> {
        let Some(mut s) = self.geo.surface_panel.clone() else { return Task::none() };
        let tr = crate::ui::window::geo_surface::tr;
        let quote = |v: &str| format!("\"{}\"", v.trim());
        match m {
            SurfaceMsg::Select(name) => {
                s.note = None;
                s.creating_volume = false;
                self.geo.surface_panel = Some(s);
                self.select_surface(&name);
                return Task::none();
            }
            SurfaceMsg::New => {
                let rows = std::mem::take(&mut s.rows);
                s = PanelState { rows, creating: true, file: s.file, ..PanelState::default() };
            }
            SurfaceMsg::Name(v) => s.name = v,
            SurfaceMsg::File(v) => s.file = v,
            SurfaceMsg::Format(f) => s.format = f,
            SurfaceMsg::MaxEdge(v) => s.max_edge = v,
            SurfaceMsg::Duplicates(d) => s.duplicates = d,
            SurfaceMsg::Interval(v) => s.interval = v,
            SurfaceMsg::Major(v) => s.major = v,
            SurfaceMsg::Base(v) => s.base = v,
            SurfaceMsg::Smooth(n) => s.smooth = n.min(3),
            SurfaceMsg::Show(bit, on) => {
                s.show = if on { s.show | bit } else { s.show & !bit };
                s.show_touched = true;
            }
            SurfaceMsg::Analysis(a) => s.analysis = a,
            SurfaceMsg::Bands(v) => s.bands = v,
            SurfaceMsg::Slopes(v) => s.slopes = v,
            SurfaceMsg::Browse => {
                self.geo.surface_panel = Some(s);
                #[cfg(not(target_arch = "wasm32"))]
                return Task::perform(crate::app::geo_files::pick(crate::ui::geo_types::GeoFileKind::Surface), |p| {
                    Message::GeoSurface(SurfaceMsg::Picked(p))
                });
                #[cfg(target_arch = "wasm32")]
                return Task::none();
            }
            SurfaceMsg::Picked(Some(p)) => {
                s.file = p.display().to_string();
                if s.name.trim().is_empty() {
                    s.name = p
                        .file_stem()
                        .map(|n| n.to_string_lossy().chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect())
                        .unwrap_or_default();
                }
            }
            SurfaceMsg::Picked(None) => {}
            SurfaceMsg::Create => {
                let mut line = format!("GEOSURFACE CREATE {} {}", quote(&s.name), quote(&s.file));
                if s.format.0 != PointFormat::Auto {
                    line.push_str(&format!(" FORMAT {}", s.format.0.code()));
                }
                line.push(' ');
                line.push_str(&panel_options(&s));
                let name = s.name.trim().to_string();
                self.geo.surface_panel = Some(s);
                let result = self.surface_panel_run(&line);
                self.refresh_surface_panel();
                match result {
                    Some(e) => self.surface_panel_note(false, e),
                    None => {
                        self.select_surface(&name);
                        self.surface_panel_note(true, format!("{} {name}", tr("done-create")));
                    }
                }
                return Task::none();
            }
            SurfaceMsg::Apply => {
                let Some(name) = s.selected.clone() else { return Task::none() };
                let line = format!("GEOSURFACE REBUILD {} {}", quote(&name), panel_options(&s));
                self.geo.surface_panel = Some(s);
                let result = self.surface_panel_run(&line);
                self.refresh_surface_panel();
                self.surface_panel_note(result.is_none(), result.unwrap_or_else(|| format!("{} {name}", tr("done-apply"))));
                return Task::none();
            }
            SurfaceMsg::Erase => {
                let Some(name) = s.selected.clone() else { return Task::none() };
                self.geo.surface_panel = Some(s);
                let result = self.surface_panel_run(&format!("GEOSURFACE ERASE {}", quote(&name)));
                self.refresh_surface_panel();
                if let Some(st) = self.geo.surface_panel.as_mut() {
                    st.selected = None;
                    st.creating = true;
                }
                self.surface_panel_note(result.is_none(), result.unwrap_or_else(|| format!("{} {name}", tr("done-erase"))));
                return Task::none();
            }
            SurfaceMsg::NewVolume => {
                s.creating = false;
                s.creating_volume = true;
                s.selected = None;
                s.note = None;
                s.vol_name = String::new();
                s.vol_base = s.rows.first().map(|r| r.name.clone());
                s.vol_compare = Some(CompareChoice(s.rows.get(1).map(|r| r.name.clone())));
                s.vol_interval = "0".into();
                s.vol_show = volume::SHOW_CUT | volume::SHOW_FILL | volume::SHOW_VBORDER;
            }
            SurfaceMsg::VolName(v) => s.vol_name = v,
            SurfaceMsg::VolBase(v) => s.vol_base = Some(v),
            SurfaceMsg::VolCompare(c) => s.vol_compare = Some(c),
            SurfaceMsg::VolLevel(v) => s.vol_level = v,
            SurfaceMsg::VolInterval(v) => s.vol_interval = v,
            SurfaceMsg::VolShow(bit, on) => s.vol_show = if on { s.vol_show | bit } else { s.vol_show & !bit },
            SurfaceMsg::VolCreate => {
                let base = s.vol_base.clone().unwrap_or_default();
                let other = match &s.vol_compare {
                    Some(CompareChoice(Some(name))) => quote(name),
                    Some(CompareChoice(None)) => s.vol_level.trim().replace(',', "."),
                    None => String::new(),
                };
                let line = format!(
                    "GEOSURFACE VOLUME {} {} {} INTERVAL {} SHOW {}",
                    quote(&s.vol_name),
                    quote(&base),
                    other,
                    if s.vol_interval.trim().is_empty() { "0" } else { s.vol_interval.trim() },
                    volume::vshow_text(s.vol_show)
                );
                let name = s.vol_name.trim().to_string();
                self.geo.surface_panel = Some(s);
                let result = self.surface_panel_run(&line);
                self.refresh_surface_panel();
                match result {
                    Some(e) => self.surface_panel_note(false, e),
                    None => {
                        self.select_surface(&name);
                        self.surface_panel_note(true, format!("{} {name}", tr("done-create")));
                    }
                }
                return Task::none();
            }
            SurfaceMsg::VolApply => {
                let Some(name) = s.selected.clone() else { return Task::none() };
                let line = format!(
                    "GEOSURFACE REBUILD {} INTERVAL {} SHOW {}",
                    quote(&name),
                    if s.vol_interval.trim().is_empty() { "0" } else { s.vol_interval.trim() },
                    volume::vshow_text(s.vol_show)
                );
                self.geo.surface_panel = Some(s);
                let result = self.surface_panel_run(&line);
                self.refresh_surface_panel();
                self.surface_panel_note(result.is_none(), result.unwrap_or_else(|| format!("{} {name}", tr("done-apply"))));
                return Task::none();
            }
            SurfaceMsg::Zoom => {
                if let Some(name) = s.selected.clone() {
                    let i = self.active_tab;
                    let handles = drawn_by(&self.tabs[i].scene.session.document, &name);
                    self.tabs[i].scene.zoom_to_entities(&handles);
                }
            }
        }
        self.geo.surface_panel = Some(s);
        Task::none()
    }

    fn surface_panel_note(&mut self, ok: bool, text: String) {
        if let Some(s) = self.geo.surface_panel.as_mut() {
            s.note = Some((ok, text));
        }
    }
}

/// Handles of the entities that draw surface `name`.
fn drawn_by(doc: &Document, name: &str) -> Vec<Handle> {
    doc.entities()
        .filter(|e| {
            e.common()
                .extended_data
                .get_record(APP)
                .and_then(|r| r.values.first())
                .is_some_and(|v| matches!(v, document::xdata::XDataValue::String(s) if s == name))
        })
        .map(|e| e.common().handle)
        .collect()
}

impl OpenCADStudio {
    pub(in crate::app) fn dispatch_geo_surface(&mut self, cmd: &str, i: usize) -> Option<Task<Message>> {
        let cmd = cmd.trim();
        let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        if !verb.eq_ignore_ascii_case("GEOSURFACE") {
            return None;
        }
        let args = super::geo_gis::words(rest);
        let sub = args.first().map(|s| s.to_ascii_uppercase()).unwrap_or_default();
        match sub.as_str() {
            "VOLUME" if args.len() == 1 => {
                self.open_surface_panel(false);
                if self.geo.surface_panel.as_ref().is_some_and(|s| !s.rows.is_empty()) {
                    let _ = self.on_geo_surface(SurfaceMsg::NewVolume);
                }
            }
            "VOLUME" => self.volume_create(i, &args[1..]),
            "REBUILD" if args.len() >= 2 && read_volume(&self.tabs[i].scene.session.document, &args[1]).is_some() => {
                let def = read_volume(&self.tabs[i].scene.session.document, &args[1]).unwrap();
                self.volume_rebuild(i, def, &args[2..])
            }
            "ERASE" if args.len() >= 2 && read_volume(&self.tabs[i].scene.session.document, &args[1]).is_some() => {
                self.volume_erase(i, &args[1])
            }
            "CREATE" | "REBUILD" if args.len() >= 2 => self.surface_create_or_rebuild(i, sub == "CREATE", &args[1..]),
            "ERASE" if args.len() >= 2 => self.surface_erase(i, &args[1]),
            "?" | "LIST" => self.surface_list(i, args.get(1).map(String::as_str)),
            "" => self.open_surface_panel(false),
            "NEW" => self.open_surface_panel(true),
            _ => self.command_line.push_info(&crate::tr!("geo-surface", "usage")),
        }
        Some(self.finish_dispatch(cmd))
    }

    fn parse_surface_args(&mut self, args: &[String]) -> Option<Args> {
        let mut out = Args::default();
        let mut it = args.iter();
        while let Some(k) = it.next() {
            let key = k.to_ascii_uppercase();
            let Some(v) = it.next() else {
                self.command_line.push_error(&crate::tr!("geo-surface", "bad-value", option = key, value = String::new()));
                return None;
            };
            let bad = |app: &mut Self| {
                app.command_line.push_error(&crate::tr!("geo-surface", "bad-value", option = key.clone(), value = v.clone()));
            };
            match key.as_str() {
                "FORMAT" => match PointFormat::parse(v) {
                    Some(f) => out.format = Some(f),
                    None => {
                        bad(self);
                        return None;
                    },
                },
                "MAXEDGE" => match number(v) {
                    Some(m) if m >= 0.0 => out.max_edge = Some((m > 0.0).then_some(m)),
                    _ => {
                        bad(self);
                        return None;
                    },
                },
                "INTERVAL" => match number(v) {
                    Some(m) if m > 0.0 => out.interval = Some(m),
                    _ => {
                        bad(self);
                        return None;
                    },
                },
                "MAJOR" => match v.trim().parse::<u32>() {
                    Ok(n) if n <= 1000 => out.major = Some(n),
                    _ => {
                        bad(self);
                        return None;
                    },
                },
                "BASE" => match number(v) {
                    Some(b) => out.base = Some(b),
                    None => {
                        bad(self);
                        return None;
                    },
                },
                "DUPLICATES" => match v.to_ascii_uppercase().as_str() {
                    "FIRST" => out.duplicates = Some(DuplicatePolicy::First),
                    "LAST" => out.duplicates = Some(DuplicatePolicy::Last),
                    "AVERAGE" | "MEAN" => out.duplicates = Some(DuplicatePolicy::Average),
                    _ => {
                        bad(self);
                        return None;
                    },
                },
                "CRS" => out.crs = Some(v.clone()),
                "SHOW" => match parse_show(v) {
                    Some(bits) => out.show = Some(bits),
                    None => {
                        bad(self);
                        return None;
                    }
                },
                "ANALYSIS" => match Analysis::parse(v) {
                    Some(a) => out.analysis = Some(a),
                    None => {
                        bad(self);
                        return None;
                    }
                },
                "BANDS" => match v.trim().parse::<u32>() {
                    Ok(n) if (2..=20).contains(&n) => out.bands = Some(n),
                    _ => {
                        bad(self);
                        return None;
                    }
                },
                "SLOPES" => match parse_slopes(v) {
                    Some(_) => out.slopes = Some(v.trim().to_string()),
                    None => {
                        bad(self);
                        return None;
                    }
                },
                "SMOOTH" => match v.trim().parse::<u8>() {
                    Ok(n) if n <= 3 => out.smooth = Some(n),
                    _ => {
                        bad(self);
                        return None;
                    }
                },
                _ => {
                    self.command_line.push_error(&crate::tr!("geo-surface", "unknown-option", option = key));
                    return None;
                }
            }
        }
        Some(out)
    }

    /// `CREATE name file [options]` or `REBUILD name [options]`.
    fn surface_create_or_rebuild(&mut self, i: usize, create: bool, args: &[String]) {
        let name = args[0].trim().to_string();
        if !valid_name(&name) {
            self.command_line.push_error(&crate::tr!("geo-surface", "bad-name", name = name));
            return;
        }
        let existing = read(&self.tabs[i].scene.session.document, &name);
        let (mut def, opts_from) = if create {
            if entry_handle(&self.tabs[i].scene.session.document, &name).is_some() {
                self.command_line.push_error(&crate::tr!("geo-surface", "exists", name = name));
                return;
            }
            let Some(file) = args.get(1) else {
                self.command_line.push_info(&crate::tr!("geo-surface", "usage"));
                return;
            };
            let Some(opts) = self.parse_surface_args(&args[2..]) else { return };
            let Some((points, format)) = self.surface_read_points(i, file, &opts) else { return };
            let def = SurfaceDef {
                name: name.clone(),
                source: file.clone(),
                format,
                duplicates: DuplicatePolicy::Last,
                duplicate_tolerance: 0.001,
                max_edge_length: None,
                interval: 1.0,
                base: 0.0,
                major_every: 5,
                show: SHOW_DEFAULT,
                smooth: 0,
                analysis: Analysis::None,
                bands: 6,
                slopes: DEFAULT_SLOPES.into(),
                points,
            };
            (def, opts)
        } else {
            let Some(def) = existing else {
                self.command_line.push_error(&crate::tr!("geo-surface", "not-found", name = name));
                return;
            };
            let Some(opts) = self.parse_surface_args(&args[1..]) else { return };
            (def, opts)
        };
        if let Some(m) = opts_from.max_edge {
            def.max_edge_length = m;
        }
        if let Some(v) = opts_from.interval {
            def.interval = v;
        }
        if let Some(v) = opts_from.major {
            def.major_every = v;
        }
        if let Some(v) = opts_from.base {
            def.base = v;
        }
        if let Some(v) = opts_from.duplicates {
            def.duplicates = v;
        }
        match opts_from.show {
            Some(v) => def.show = v,
            // A new large surface without SHOW: no triangle mesh (S6). Its
            // DWG/DXF records dominate the file and the memory; contours,
            // border, analysis, volumes and the cursor elevation do not need it.
            None if create && def.points.len() > LARGE_SURFACE => {
                def.show &= !SHOW_TIN;
                self.command_line
                    .push_info(&crate::tr!("geo-surface", "large-no-tin", count = def.points.len().to_string()));
            }
            None => {}
        }
        if let Some(v) = opts_from.smooth {
            def.smooth = v;
        }
        if let Some(v) = opts_from.analysis {
            def.analysis = v;
        }
        if let Some(v) = opts_from.bands {
            def.bands = v;
        }
        if let Some(v) = opts_from.slopes {
            def.slopes = v;
        }
        self.surface_apply(i, def, if create { "GEOSURFACE CREATE" } else { "GEOSURFACE REBUILD" });
    }

    /// Reads a point file and brings its points into drawing coordinates.
    fn surface_read_points(&mut self, i: usize, file: &str, opts: &Args) -> Option<(Vec<[f64; 3]>, String)> {
        let text = match std::fs::read(file) {
            Ok(bytes) => String::from_utf8(bytes.clone()).unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect()),
            Err(e) => {
                self.command_line.push_error(&crate::tr!("geo-surface", "read-failed", file = file.to_string(), error = e.to_string()));
                return None;
            }
        };
        let pf = match read_points(&text, &PointFileOptions { format: opts.format.unwrap_or_default(), delimiter: None }) {
            Ok(pf) => pf,
            Err(e) => {
                self.command_line.push_error(&crate::tr!("geo-surface", "read-failed", file = file.to_string(), error = e));
                return None;
            }
        };
        let format = pf.format.map_or_else(|| "HEADER".to_string(), |f| f.code().to_string());
        self.command_line.push_info(&crate::tr!(
            "geo-surface",
            "points-read",
            count = pf.points.len().to_string(),
            format = pf.format.map_or_else(|| crate::tr!("geo-surface", "by-header"), |f| f.code().to_string()),
            skipped = pf.skipped.len().to_string()
        ));
        for (line, reason) in pf.skipped.iter().take(5) {
            self.command_line.push_info(&crate::tr!("geo-surface", "skipped-line", line = line.to_string(), reason = reason.clone()));
        }
        let mut pts = pf.xyz();
        // Source CRS: explicit, or WGS 84 for longitude / latitude files.
        let source = match (&opts.crs, pf.geographic) {
            (Some(id), _) => match self.geo.catalog.get(id) {
                Some(d) => Some(d),
                None => {
                    self.command_line.push_error(&crate::tr!("geo-ref", "unknown-crs", id = id.clone()));
                    return None;
                }
            },
            (None, true) => self.geo.catalog.get("EPSG:4326"),
            (None, false) => None,
        };
        let Some(source) = source else {
            self.command_line.push_info(&crate::tr!("geo-surface", "crs-assumed"));
            return Some((pts, format));
        };
        let target = match self.drawing_crs(i).0 {
            Some(t) => t,
            None => {
                let adopt = if source.is_geographic() {
                    let n = pts.len() as f64;
                    let (lon, lat) = pts.iter().fold((0.0, 0.0), |(a, b), p| (a + p[0] / n, b + p[1] / n));
                    utm_zone(lon, lat).ok().map(|z| z.crs_def())
                } else {
                    Some(source.clone())
                };
                let Some(def) = adopt else {
                    self.command_line.push_error(&crate::tr!("geo-ref", "need-crs"));
                    return None;
                };
                self.set_drawing_crs(i, Some(def.id.clone()));
                self.command_line
                    .push_info(&crate::tr!("geo-surface", "geographic-adopted", crs = format!("{} — {}", def.id, def.name)));
                def
            }
        };
        if source.id != target.id {
            let mut xy: Vec<(f64, f64)> = pts.iter().map(|p| (p[0], p[1])).collect();
            if let Err(e) = Transformer::new(&source, &target).and_then(|t| t.transform_points(&mut xy)) {
                self.command_line.push_error(&crate::tr!("geo-surface", "read-failed", file = file.to_string(), error = e.to_string()));
                return None;
            }
            for (p, (x, y)) in pts.iter_mut().zip(xy) {
                p[0] = x;
                p[1] = y;
            }
            self.command_line
                .push_info(&crate::tr!("geo-surface", "reprojected", from = source.id.clone(), to = target.id.clone()));
        }
        Some((pts, format))
    }

    /// Builds `def`, then stores it and replaces its drawing (one undo step).
    fn surface_apply(&mut self, i: usize, def: SurfaceDef, undo_label: &str) {
        let (tin, report) = match Tin::build(&def.points, &def.build_options()) {
            Ok(r) => r,
            Err(e) => {
                self.command_line.push_error(&crate::tr!("geo-surface", "build-failed", error = e.to_string()));
                return;
            }
        };
        let stats = tin.stats();
        let levels = ((stats.max_z - stats.min_z) / def.interval).ceil() as usize;
        if levels > MAX_LEVELS {
            self.command_line.push_error(&crate::tr!(
                "geo-surface",
                "too-many-contours",
                interval = def.interval.to_string(),
                count = levels.to_string()
            ));
            return;
        }
        let contours = match tin.contours(&def.contour_options()) {
            Ok(c) => c,
            Err(e) => {
                self.command_line.push_error(&crate::tr!("geo-surface", "build-failed", error = e.to_string()));
                return;
            }
        };
        let bands = surface_bands(&tin, &def);
        let parts = drawing(&tin, &contours, &def, &bands);

        self.push_undo_snapshot(i, undo_label);
        let scene = &mut self.tabs[i].scene;
        let old = drawn_by(&scene.session.document, &def.name);
        if !old.is_empty() {
            scene.erase_entities_exact(&old);
        }
        let doc = &mut scene.session.document;
        write(doc, &def);
        for (part, color) in [("TIN", 8), ("BORDER", 3), ("MAJOR", 30), ("MINOR", 32), ("EDGES", 9), ("ANALYSIS", 7)] {
            let l = layer(&def.name, part);
            if doc.layers.get(&l).is_none() && parts.iter().any(|(p, _)| *p == part) {
                let mut lay = document::tables::Layer::with_color(&l, document::types::Color::from_index(color));
                if part == "ANALYSIS" {
                    // Bands over a map: see through them.
                    lay.transparency = document::types::Transparency::from_percent(0.45);
                }
                let _ = doc.layers.add(lay);
            }
        }
        if !doc.app_ids.contains(APP) {
            let mut a = document::tables::AppId::new(APP);
            a.handle = doc.allocate_handle();
            let _ = doc.app_ids.add(a);
        }
        let entities: Vec<EntityType> = parts
            .into_iter()
            .map(|(part, mut e)| {
                let c = e.common_mut();
                c.layer = layer(&def.name, part);
                let mut rec = document::xdata::ExtendedDataRecord::new(APP);
                rec.add_value(document::xdata::XDataValue::String(def.name.clone()));
                c.extended_data.add_record(rec);
                e
            })
            .collect();
        let was_empty = scene.model_space_extents().is_none();
        #[cfg(not(target_arch = "wasm32"))]
        let _ = scene.add_entities(entities);
        #[cfg(target_arch = "wasm32")]
        for e in entities {
            let _ = scene.add_entity(e);
        }
        if was_empty {
            scene.fit_all();
        }
        self.tabs[i].dirty = true;
        self.surface_cache_put(i, &def.name, tin);

        if report.duplicates > 0 {
            self.command_line.push_info(&crate::tr!("geo-surface", "duplicates", count = report.duplicates.to_string()));
        }
        if report.removed_by_edge_length > 0 {
            self.command_line
                .push_info(&crate::tr!("geo-surface", "removed", count = report.removed_by_edge_length.to_string()));
        }
        self.command_line.push_info(&crate::tr!(
            "geo-surface",
            "created",
            name = def.name.clone(),
            points = stats.points.to_string(),
            triangles = stats.triangles.to_string(),
            contours = contours.len().to_string(),
            min = format!("{:.3}", stats.min_z),
            max = format!("{:.3}", stats.max_z)
        ));
        self.report_bands(def.analysis, &bands, stats.area_2d);
    }

    /// One line per analysis band: range, plan area, share.
    fn report_bands(&mut self, analysis: Analysis, bands: &[ocs_geo::surface::Band], total: f64) {
        for b in bands {
            self.command_line.push_info(&crate::tr!(
                "geo-surface",
                "band",
                range = band_label(analysis, b),
                area = format!("{:.1}", b.area_2d),
                percent = format!("{:.1}", if total > 0.0 { 100.0 * b.area_2d / total } else { 0.0 })
            ));
        }
    }

    fn surface_erase(&mut self, i: usize, name: &str) {
        if read(&self.tabs[i].scene.session.document, name).is_none() {
            self.command_line.push_error(&crate::tr!("geo-surface", "not-found", name = name.to_string()));
            return;
        }
        self.push_undo_snapshot(i, "GEOSURFACE ERASE");
        let scene = &mut self.tabs[i].scene;
        let old = drawn_by(&scene.session.document, name);
        if !old.is_empty() {
            scene.erase_entities_exact(&old);
        }
        remove(&mut scene.session.document, name);
        self.tabs[i].dirty = true;
        self.command_line.push_info(&crate::tr!("geo-surface", "erased", name = name.to_string()));
    }

    fn surface_list(&mut self, i: usize, only: Option<&str>) {
        let all = read_all(&self.tabs[i].scene.session.document);
        let defs: Vec<&SurfaceDef> = all.iter().filter(|d| only.is_none_or(|n| d.name.eq_ignore_ascii_case(n))).collect();
        let volumes: Vec<VolumeDef> = read_volumes(&self.tabs[i].scene.session.document)
            .into_iter()
            .filter(|d| only.is_none_or(|n| d.name.eq_ignore_ascii_case(n)))
            .collect();
        for v in &volumes {
            self.report_volume(v);
        }
        if defs.is_empty() && !volumes.is_empty() {
            return;
        }
        if defs.is_empty() {
            match only {
                Some(n) => self.command_line.push_error(&crate::tr!("geo-surface", "not-found", name = n.to_string())),
                None => self.command_line.push_info(&crate::tr!("geo-surface", "list-none")),
            }
            return;
        }
        for d in defs {
            match Tin::build(&d.points, &d.build_options()) {
                Ok((tin, _)) => {
                    let s = tin.stats();
                    self.command_line.push_info(&crate::tr!(
                        "geo-surface",
                        "list-item",
                        name = d.name.clone(),
                        points = s.points.to_string(),
                        triangles = s.triangles.to_string(),
                        min = format!("{:.3}", s.min_z),
                        max = format!("{:.3}", s.max_z),
                        area = format!("{:.1}", s.area_2d),
                        interval = d.interval.to_string()
                    ));
                }
                Err(e) => self.command_line.push_error(&crate::tr!("geo-surface", "build-failed", error = e.to_string())),
            }
        }
    }
}

mod volume;
pub(crate) use volume::{read_volume, read_volumes, VolumeDef};

#[cfg(test)]
mod tests;
