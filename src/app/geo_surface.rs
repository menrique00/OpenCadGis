//! TIN surfaces in a drawing (phase S2): created from CSV point files,
//! stored in the drawing, drawn with ordinary entities.
//!
//! | Command | Effect |
//! |---|---|
//! | `GEOSURFACE CREATE name "file.csv" [FORMAT f] [MAXEDGE m] [INTERVAL m] [MAJOR n] [BASE z] [DUPLICATES FIRST\|LAST\|AVERAGE] [CRS id]` | reads the points, builds the surface, draws it |
//! | `GEOSURFACE REBUILD name [options]` | builds it again from its stored points (options may change) |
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
    /// Points in drawing coordinates.
    pub points: Vec<[f64; 3]>,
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
fn drawing(tin: &Tin, contours: &[ocs_geo::surface::Contour]) -> Vec<(&'static str, EntityType)> {
    let mut out = Vec::new();
    // Triangles, in meshes of at most MAX_MESH_VERTICES vertices.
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
    // Border: chain the border edges into polylines.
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
    for c in contours {
        let mut pl = LwPolyline::from_points(c.points.iter().map(|p| Vector2::new(p[0], p[1])).collect());
        pl.elevation = c.elevation;
        pl.is_closed = c.closed;
        out.push((if c.major { "MAJOR" } else { "MINOR" }, EntityType::LwPolyline(pl)));
    }
    out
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
            "CREATE" | "REBUILD" if args.len() >= 2 => self.surface_create_or_rebuild(i, sub == "CREATE", &args[1..]),
            "ERASE" if args.len() >= 2 => self.surface_erase(i, &args[1]),
            "?" | "LIST" => self.surface_list(i, args.get(1).map(String::as_str)),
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
        let existing = read(&self.tabs[i].scene.document, &name);
        let (mut def, opts_from) = if create {
            if existing.is_some() {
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
        let parts = drawing(&tin, &contours);

        self.push_undo_snapshot(i, undo_label);
        let scene = &mut self.tabs[i].scene;
        let old = drawn_by(&scene.document, &def.name);
        if !old.is_empty() {
            scene.erase_entities_exact(&old);
        }
        let doc = &mut scene.document;
        write(doc, &def);
        for (part, color) in [("TIN", 8), ("BORDER", 3), ("MAJOR", 30), ("MINOR", 32)] {
            let l = layer(&def.name, part);
            if doc.layers.get(&l).is_none() {
                let _ = doc.layers.add(document::tables::Layer::with_color(&l, document::types::Color::from_index(color)));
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
    }

    fn surface_erase(&mut self, i: usize, name: &str) {
        if read(&self.tabs[i].scene.document, name).is_none() {
            self.command_line.push_error(&crate::tr!("geo-surface", "not-found", name = name.to_string()));
            return;
        }
        self.push_undo_snapshot(i, "GEOSURFACE ERASE");
        let scene = &mut self.tabs[i].scene;
        let old = drawn_by(&scene.document, name);
        if !old.is_empty() {
            scene.erase_entities_exact(&old);
        }
        remove(&mut scene.document, name);
        self.tabs[i].dirty = true;
        self.command_line.push_info(&crate::tr!("geo-surface", "erased", name = name.to_string()));
    }

    fn surface_list(&mut self, i: usize, only: Option<&str>) {
        let all = read_all(&self.tabs[i].scene.document);
        let defs: Vec<&SurfaceDef> = all.iter().filter(|d| only.is_none_or(|n| d.name.eq_ignore_ascii_case(n))).collect();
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

#[cfg(test)]
mod tests;
