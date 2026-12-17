//! GIS vector data in a drawing: import, attributes, geographic export.
//!
//! | Command | Effect |
//! |---|---|
//! | `GEOIMPORT <file> [LAYER name] [CRS id] [X col Y col [Z col]]` | GeoJSON, Shapefile, GeoPackage or CSV → CAD entities, reprojected into the drawing CRS |
//! | `GEOATTR` | the GIS attributes of the selected entities |
//! | `GEOEXPORT <file.geojson> [SELECTED]` | model space (or the selection) → GeoJSON, WGS 84 |
//!
//! **CAD and GIS data stay separate.** Geometry becomes ordinary CAD
//! entities (points, polylines) on one layer per dataset, so every CAD tool
//! works on it; the feature's attribute table travels as extended data of
//! the application [`GIS_APP`], which AutoCAD and other DWG / DXF readers
//! preserve. The attributes are never mixed into CAD properties.
//!
//! XDATA layout: `1000 dataset`, `1071 feature number`, then one
//! `1000 field name` + value per attribute (`1000` text, `1071` integer,
//! `1040` real, `1070` boolean 0/1, empty `1000` for null).

use super::{Message, OpenCADStudio};
use document::xdata::{ExtendedData, ExtendedDataRecord, XDataValue};
use document::EntityType;
use iced::Task;
use ocs_geo::crs::{utm_zone, CrsDef, Transformer};
use ocs_geo::gis::{csv::CsvOptions, Dataset, Field, FieldKind, Geometry, Value};

inventory::submit!(crate::command::CommandRegistration {
    names: &["GEOIMPORT", "GEOATTR", "GEOEXPORT"]
});

/// Registered application name of the GIS attribute XDATA.
pub(crate) const GIS_APP: &str = "OCS_GIS";

/// Words of a command line; `"quoted paths"` stay one word.
pub(crate) fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            // A quote opens only at the start of a word (so `30"` stays a
            // value in seconds) and closes the quoted word.
            '"' if quoted || cur.is_empty() => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Whether `points` (in `crs`) fall inside the CRS's area of use. A CRS
/// outside the EPSG catalogue (custom) is trusted.
fn fits_area_of_use(crs: &CrsDef, points: &[(f64, f64)]) -> bool {
    let Some(entry) = crs.epsg().and_then(ocs_geo::crs::regional::get) else {
        return !crs.is_geographic() || ocs_geo::crs::regional::looks_geographic(points);
    };
    let Some(wgs84) = ocs_geo::crs::regional::get(4326).and_then(|e| e.to_def()) else {
        return true;
    };
    let Ok(t) = Transformer::new(crs, &wgs84) else {
        return true;
    };
    let inside = points
        .iter()
        .filter(|&&(x, y)| t.transform(x, y).is_ok_and(|(lon, lat)| entry.contains(lon, lat, 0.25)))
        .count();
    inside as f64 >= 0.9 * points.len() as f64
}

/// A valid layer name from a dataset name.
fn layer_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if "<>/\\\":;?*|=,`".contains(c) { '_' } else { c })
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        "GIS".into()
    } else {
        format!("GIS-{clean}")
    }
}

/// At most 255 bytes (the DXF limit of a 1000 string), on a char boundary.
fn clip(s: &str) -> String {
    if s.len() <= 255 {
        return s.to_string();
    }
    let mut end = 255;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn xdata_value(v: &Value) -> XDataValue {
    match v {
        Value::Null => XDataValue::String(String::new()),
        Value::Bool(b) => XDataValue::Integer16(*b as i16),
        Value::Int(n) => match i32::try_from(*n) {
            Ok(n) => XDataValue::Integer32(n),
            Err(_) => XDataValue::Real(*n as f64),
        },
        Value::Real(r) => XDataValue::Real(*r),
        Value::Text(t) => XDataValue::String(clip(t)),
    }
}

fn record_for(ds: &Dataset, index: usize, attributes: &[Value]) -> ExtendedDataRecord {
    let mut rec = ExtendedDataRecord::new(GIS_APP);
    rec.add_value(XDataValue::String(clip(&ds.name)));
    rec.add_value(XDataValue::Integer32(index as i32 + 1));
    for (f, v) in ds.fields.iter().zip(attributes) {
        rec.add_value(XDataValue::String(clip(&f.name)));
        rec.add_value(xdata_value(v));
    }
    rec
}

/// The GIS attributes of an entity: (dataset, feature number, fields).
pub(crate) type Attributes = (String, i64, Vec<(String, Value)>);

pub(crate) fn read_attributes(x: &ExtendedData) -> Option<Attributes> {
    let rec = x.get_record(GIS_APP)?;
    let mut it = rec.values.iter();
    let dataset = match it.next()? {
        XDataValue::String(s) => s.clone(),
        _ => return None,
    };
    let number = match it.next()? {
        XDataValue::Integer32(n) => *n as i64,
        _ => 0,
    };
    let mut fields = Vec::new();
    while let (Some(XDataValue::String(name)), Some(v)) = (it.next(), it.next()) {
        let value = match v {
            XDataValue::String(s) if s.is_empty() => Value::Null,
            XDataValue::String(s) => Value::Text(s.clone()),
            XDataValue::Integer16(b) => Value::Bool(*b != 0),
            XDataValue::Integer32(n) => Value::Int(*n as i64),
            XDataValue::Real(r) => Value::Real(*r),
            other => Value::Text(format!("{other:?}")),
        };
        fields.push((name.clone(), value));
    }
    Some((dataset, number, fields))
}

/// A polyline through `pts`: 2D (LWPOLYLINE at one elevation) when every
/// Z is the same, else 3D.
fn polyline(pts: &[[f64; 3]], closed: bool) -> Option<EntityType> {
    use document::types::{Vector2, Vector3};
    let mut pts = pts.to_vec();
    if closed && pts.len() > 2 && pts.first() == pts.last() {
        pts.pop();
    }
    if pts.len() < 2 {
        return None;
    }
    let z0 = pts[0][2];
    if pts.iter().all(|p| p[2] == z0) {
        let mut pl = document::entities::LwPolyline::from_points(pts.iter().map(|p| Vector2::new(p[0], p[1])).collect());
        pl.elevation = z0;
        pl.is_closed = closed;
        Some(EntityType::LwPolyline(pl))
    } else {
        let mut pl = document::entities::Polyline3D::from_points(pts.iter().map(|p| Vector3::new(p[0], p[1], p[2])).collect());
        if closed {
            pl.close();
        }
        Some(EntityType::Polyline3D(pl))
    }
}

fn entities_of(g: &Geometry, out: &mut Vec<EntityType>) {
    let point = |c: &[f64; 3]| EntityType::Point(document::entities::Point::from_coords(c[0], c[1], c[2]));
    match g {
        Geometry::Point(c) => out.push(point(c)),
        Geometry::MultiPoint(v) => out.extend(v.iter().map(point)),
        Geometry::LineString(v) => out.extend(polyline(v, false)),
        Geometry::MultiLineString(v) => out.extend(v.iter().filter_map(|l| polyline(l, false))),
        Geometry::Polygon(rings) => out.extend(rings.iter().filter_map(|r| polyline(r, true))),
        Geometry::MultiPolygon(p) => out.extend(p.iter().flatten().filter_map(|r| polyline(r, true))),
        Geometry::Collection(v) => v.iter().for_each(|g| entities_of(g, out)),
    }
}

/// Planar points of an entity, densifying arcs and bulges: `(points, closed)`.
fn entity_points(e: &EntityType) -> Option<(Vec<[f64; 3]>, bool, bool)> {
    use std::f64::consts::TAU;
    let arc = |cx: f64, cy: f64, z: f64, r: f64, a0: f64, sweep: f64| -> Vec<[f64; 3]> {
        let n = ((sweep.abs() / TAU * 64.0).ceil() as usize).max(4);
        (0..=n)
            .map(|k| {
                let a = a0 + sweep * k as f64 / n as f64;
                [cx + r * a.cos(), cy + r * a.sin(), z]
            })
            .collect()
    };
    // (points, closed, is_point)
    Some(match e {
        EntityType::Point(p) => (vec![[p.location.x, p.location.y, p.location.z]], false, true),
        EntityType::Line(l) => (vec![[l.start.x, l.start.y, l.start.z], [l.end.x, l.end.y, l.end.z]], false, false),
        EntityType::Circle(c) => {
            let mut v = arc(c.center.x, c.center.y, c.center.z, c.radius, 0.0, TAU);
            v.pop();
            (v, true, false)
        }
        EntityType::Arc(a) => {
            let sweep = (a.end_angle - a.start_angle).rem_euclid(TAU);
            (arc(a.center.x, a.center.y, a.center.z, a.radius, a.start_angle, sweep), false, false)
        }
        EntityType::LwPolyline(pl) => {
            let n = pl.vertices.len();
            let mut v = Vec::new();
            let segs = if pl.is_closed { n } else { n.saturating_sub(1) };
            for k in 0..n {
                let a = &pl.vertices[k];
                v.push([a.location.x, a.location.y, pl.elevation]);
                if k < segs && a.bulge.abs() > 1e-12 {
                    let b = &pl.vertices[(k + 1) % n];
                    let (dx, dy) = (b.location.x - a.location.x, b.location.y - a.location.y);
                    let chord = dx.hypot(dy);
                    let sweep = 4.0 * a.bulge.atan();
                    let r = chord / (2.0 * (sweep / 2.0).sin()).abs();
                    // Centre: from the chord midpoint along its normal.
                    let h = r * (sweep / 2.0).cos() * sweep.signum();
                    let (mx, my) = ((a.location.x + b.location.x) / 2.0, (a.location.y + b.location.y) / 2.0);
                    let (cx, cy) = (mx - h * dy / chord, my + h * dx / chord);
                    let a0 = (a.location.y - cy).atan2(a.location.x - cx);
                    let pts = arc(cx, cy, pl.elevation, r, a0, sweep);
                    v.extend(pts[1..pts.len() - 1].iter().copied());
                }
            }
            (v, pl.is_closed, false)
        }
        EntityType::Polyline3D(pl) => (
            pl.vertices.iter().map(|v| [v.position.x, v.position.y, v.position.z]).collect(),
            pl.is_closed(),
            false,
        ),
        _ => return None,
    })
}

impl OpenCADStudio {
    pub(in crate::app) fn dispatch_gis(&mut self, cmd: &str, i: usize) -> Option<Task<Message>> {
        let cmd = cmd.trim();
        let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        let args = words(rest);
        let verb_up = verb.to_ascii_uppercase();
        // Without a path (the ribbon buttons): a file picker, then the
        // command with the chosen path.
        if args.is_empty() && matches!(verb_up.as_str(), "GEOIMPORT" | "GEOEXPORT") {
            let kind = if verb_up == "GEOIMPORT" {
                crate::ui::geo_types::GeoFileKind::Import
            } else {
                crate::ui::geo_types::GeoFileKind::Export
            };
            return Some(self.geo_file_picker(kind));
        }
        match verb_up.as_str() {
            "GEOIMPORT" => self.gis_import(i, &args),
            "GEOATTR" => self.gis_attributes(i),
            "GEOEXPORT" => self.gis_export(i, &args),
            _ => return None,
        }
        Some(self.finish_dispatch(cmd))
    }

    /// Opens the file picker of `kind` (desktop); the web build, which has
    /// no paths, prints the command's usage instead.
    pub(in crate::app) fn geo_file_picker(&mut self, kind: crate::ui::geo_types::GeoFileKind) -> Task<Message> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Task::perform(crate::app::geo_files::pick(kind), move |p| Message::GeoFilePicked(kind, p))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let usage = match kind {
                crate::ui::geo_types::GeoFileKind::Import => crate::tr!("geo-gis", "import-usage"),
                crate::ui::geo_types::GeoFileKind::Export => crate::tr!("geo-gis", "export-usage"),
                crate::ui::geo_types::GeoFileKind::Image => crate::tr!("geo-tools", "image-usage"),
            };
            self.command_line.push_info(&usage);
            Task::none()
        }
    }

    /// The source CRS of a dataset, registering a WKT-only one as custom.
    fn gis_source_crs(&mut self, ds: &Dataset, explicit: Option<&str>) -> Result<Option<CrsDef>, String> {
        if let Some(id) = explicit {
            return self
                .geo
                .catalog
                .get(id)
                .map(Some)
                .ok_or_else(|| crate::tr!("geo-ref", "unknown-crs", id = id.to_string()));
        }
        let Some(def) = ds.crs.resolve(&self.geo.catalog) else {
            return Ok(None);
        };
        if def.is_custom() && self.geo.catalog.get(&def.id).is_none() {
            let name = def.id.trim_start_matches(ocs_geo::crs::USER_PREFIX).to_string();
            return self.geo.catalog.register_custom(&name, &def.proj).map(Some).map_err(|e| e.to_string());
        }
        Ok(Some(def))
    }

    /// The CRS of a dataset whose file does not declare one, guessed from
    /// its coordinates (`None` keeps the old rule: the data is taken in the
    /// drawing CRS).
    ///
    /// * Data that fits the drawing CRS's area of use is taken in it.
    /// * Otherwise the EPSG systems that place the data inside their area of
    ///   use are ranked (nearest to where the user works first, then modern
    ///   datum, UTM, most specific area) and the first is used; the next
    ///   ones are reported so the user can force another with `CRS <id>`.
    pub(in crate::app) fn gis_guess_crs(&mut self, i: usize, ds: &Dataset) -> Option<CrsDef> {
        let pts = ds.sample_xy(200);
        if pts.is_empty() {
            return None;
        }
        if let Some(drawing) = self.drawing_crs(i).0 {
            if fits_area_of_use(&drawing, &pts) {
                return None;
            }
        }
        let reference = self.geo_reference_hint(i, false);
        let suggestions = ds.guess_crs(reference, 4);
        let first = suggestions.first()?;
        let def = first.entry.to_def()?;
        let others = suggestions[1..]
            .iter()
            .map(|s| format!("{} ({})", s.entry.id(), s.entry.name))
            .collect::<Vec<_>>()
            .join(", ");
        self.command_line.push_info(&crate::tr!(
            "geo-gis",
            "crs-guessed",
            crs = format!("{} — {}", def.id, def.name),
            others = if others.is_empty() { "-".to_string() } else { others }
        ));
        Some(def)
    }

    fn gis_import(&mut self, i: usize, args: &[String]) {
        let Some(path) = args.first() else {
            self.command_line.push_info(&crate::tr!("geo-gis", "import-usage"));
            return;
        };
        let mut layer: Option<String> = None;
        let mut crs: Option<String> = None;
        let mut csv = CsvOptions::default();
        let mut it = args[1..].iter();
        while let Some(k) = it.next() {
            let v = it.next().cloned();
            match k.to_ascii_uppercase().as_str() {
                "LAYER" => layer = v,
                "CRS" => crs = v,
                "X" => csv.x = v,
                "Y" => csv.y = v,
                "Z" => csv.z = v,
                _ => {
                    self.command_line.push_info(&crate::tr!("geo-gis", "import-usage"));
                    return;
                }
            }
        }
        let datasets = match crate::app::geo_files::read(std::path::Path::new(path), &csv) {
            Ok(d) => d,
            Err(e) => {
                self.command_line.push_error(&crate::tr!("geo-gis", "read-failed", error = e));
                return;
            }
        };
        let was_empty = self.tabs[i].scene.model_space_extents().is_none();
        for mut ds in datasets {
            let source = match self.gis_source_crs(&ds, crs.as_deref()) {
                Ok(Some(s)) => Some(s),
                // The file does not say: guess from the coordinates.
                Ok(None) => self.gis_guess_crs(i, &ds),
                Err(e) => {
                    self.command_line.push_error(&e);
                    return;
                }
            };
            // The drawing CRS; a drawing without one adopts the data's
            // (a projected CRS as is; geographic data → its UTM zone).
            let target = match self.drawing_crs(i).0 {
                Some(t) => Some(t),
                None => {
                    let adopt = match &source {
                        Some(s) if !s.is_geographic() => Some(s.clone()),
                        // Geographic (lon, lat): the UTM zone of the data's centre.
                        Some(_) => ds.bounds().and_then(|b| {
                            utm_zone((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0).ok().map(|z| z.crs_def())
                        }),
                        None => None,
                    };
                    if let Some(def) = &adopt {
                        self.set_drawing_crs(i, Some(def.id.clone()));
                        self.command_line
                            .push_info(&crate::tr!("geo-gis", "crs-adopted", crs = format!("{} — {}", def.id, def.name)));
                    }
                    adopt
                }
            };
            match (&source, &target) {
                (Some(s), Some(t)) if s.id != t.id => {
                    if let Err(e) = Transformer::new(s, t).and_then(|tr| ds.reproject(&tr)) {
                        self.command_line.push_error(&crate::tr!("geo-gis", "read-failed", error = e.to_string()));
                        return;
                    }
                    self.command_line
                        .push_info(&crate::tr!("geo-gis", "reprojected", from = s.id.clone(), to = t.id.clone()));
                }
                (None, _) => self.command_line.push_info(&crate::tr!("geo-gis", "crs-assumed")),
                _ => {}
            }
            self.gis_add_dataset(i, &ds, layer.clone());
        }
        if was_empty {
            self.tabs[i].scene.fit_all();
        }
    }

    /// Adds a dataset's features (already in drawing coordinates) as one
    /// undo step; returns the entity count.
    pub(in crate::app) fn gis_add_dataset(&mut self, i: usize, ds: &Dataset, layer: Option<String>) -> usize {
        let layer = layer.unwrap_or_else(|| layer_name(&ds.name));
        self.push_undo_snapshot(i, "GEOIMPORT");
        let doc = &mut self.tabs[i].scene.session.document;
        if doc.layers.get(&layer).is_none() {
            let _ = doc.layers.add(document::tables::Layer::new(&layer));
        }
        if !doc.app_ids.contains(GIS_APP) {
            let mut a = document::tables::AppId::new(GIS_APP);
            a.handle = doc.allocate_handle();
            let _ = doc.app_ids.add(a);
        }
        let mut entities = Vec::new();
        let mut empty = 0;
        for (k, f) in ds.features.iter().enumerate() {
            let Some(g) = &f.geometry else {
                empty += 1;
                continue;
            };
            let start = entities.len();
            entities_of(g, &mut entities);
            for e in &mut entities[start..] {
                let c = e.common_mut();
                c.layer = layer.clone();
                c.extended_data.add_record(record_for(ds, k, &f.attributes));
            }
        }
        let n = entities.len();
        #[cfg(not(target_arch = "wasm32"))]
        let _ = self.tabs[i].scene.add_entities(entities);
        #[cfg(target_arch = "wasm32")]
        for e in entities {
            let _ = self.tabs[i].scene.add_entity(e);
        }
        self.tabs[i].dirty = true;
        self.command_line.push_info(&crate::tr!(
            "geo-gis",
            "imported",
            features = (ds.features.len() - empty).to_string(),
            entities = n.to_string(),
            layer = layer,
            fields = ds.fields.len().to_string()
        ));
        if empty > 0 {
            self.command_line
                .push_info(&crate::tr!("geo-gis", "no-geometry", count = empty.to_string()));
        }
        n
    }

    fn gis_attributes(&mut self, i: usize) {
        let selected = self.tabs[i].scene.selected_entities();
        if selected.is_empty() {
            self.command_line.push_error(&crate::tr!("geo-gis", "attr-select"));
            return;
        }
        let mut lines = Vec::new();
        for (h, e) in &selected {
            if let Some((dataset, n, fields)) = read_attributes(&e.common().extended_data) {
                lines.push(crate::tr!("geo-gis", "attr-head", handle = format!("{:X}", h.value()), dataset = dataset, number = n.to_string()));
                for (name, v) in fields {
                    lines.push(format!("    {name} = {}", v.to_text()));
                }
            }
        }
        if lines.is_empty() {
            self.command_line.push_info(&crate::tr!("geo-gis", "attr-none"));
        }
        for l in lines {
            self.command_line.push_info(&l);
        }
    }

    /// Model space (or the selection) as a WGS 84 dataset.
    pub(in crate::app) fn gis_export_dataset(&self, i: usize, selected_only: bool) -> Result<(Dataset, usize), String> {
        let native = self.drawing_crs(i).0.ok_or_else(|| crate::tr!("geo-ref", "need-crs"))?;
        let wgs84 = self.geo.catalog.by_epsg(4326).ok_or("EPSG:4326")?;
        let to_ll = Transformer::new(&native, &wgs84).map_err(|e| e.to_string())?;
        let scene = &self.tabs[i].scene;
        let handles: Vec<document::Handle> = if selected_only {
            scene.selected_entities().into_iter().map(|(h, _)| h).collect()
        } else {
            scene
                .session.document
                .block_records
                .get("*Model_Space")
                .map(|r| r.entity_handles.clone())
                .unwrap_or_default()
        };
        let name = self.tabs[i]
            .current_path
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("drawing")
            .to_string();
        let mut ds = Dataset::new(name);
        ds.fields.push(Field {
            name: "layer".into(),
            kind: FieldKind::Text,
        });
        let mut rows: Vec<(Geometry, Vec<(String, Value)>)> = Vec::new();
        let mut skipped = 0;
        for h in handles {
            let Some(e) = scene.session.document.get_entity(h) else {
                continue;
            };
            // The coordinate grid is map decoration, not data.
            if e.common().extended_data.get_record(super::geo_tools::GRID_APP).is_some() {
                continue;
            }
            let Some((mut pts, closed, is_point)) = entity_points(e) else {
                skipped += 1;
                continue;
            };
            for p in &mut pts {
                let (lon, lat) = to_ll.transform(p[0], p[1]).map_err(|e| e.to_string())?;
                p[0] = lon;
                p[1] = lat;
            }
            let geometry = if is_point {
                Geometry::Point(pts[0])
            } else if closed && pts.len() >= 3 {
                pts.push(pts[0]);
                Geometry::Polygon(vec![pts])
            } else {
                Geometry::LineString(pts)
            };
            let mut attrs = vec![("layer".to_string(), Value::Text(e.common().layer.clone()))];
            if let Some((_, _, fields)) = read_attributes(&e.common().extended_data) {
                attrs.extend(fields);
            }
            for (name, v) in &attrs {
                let kind = match v {
                    Value::Int(_) => FieldKind::Integer,
                    Value::Real(_) => FieldKind::Real,
                    Value::Bool(_) => FieldKind::Boolean,
                    _ => FieldKind::Text,
                };
                // Exact names: datasets keep their own schema (`NOMBRE` from
                // a shapefile is not merged into `nombre` from GeoJSON).
                if !ds.fields.iter().any(|f| f.name == *name) {
                    ds.fields.push(Field { name: name.clone(), kind });
                }
            }
            rows.push((geometry, attrs));
        }
        for (g, attrs) in rows {
            let attributes = ds
                .fields
                .iter()
                .map(|f| attrs.iter().find(|(n, _)| *n == f.name).map(|(_, v)| v.clone()).unwrap_or(Value::Null))
                .collect();
            ds.features.push(ocs_geo::gis::Feature {
                geometry: Some(g),
                attributes,
            });
        }
        Ok((ds, skipped))
    }

    fn gis_export(&mut self, i: usize, args: &[String]) {
        let Some(path) = args.first() else {
            self.command_line.push_info(&crate::tr!("geo-gis", "export-usage"));
            return;
        };
        let selected = args.iter().skip(1).any(|a| a.eq_ignore_ascii_case("SELECTED"));
        let (ds, skipped) = match self.gis_export_dataset(i, selected) {
            Ok(r) => r,
            Err(e) => {
                self.command_line.push_error(&e);
                return;
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Err(e) = std::fs::write(path, ocs_geo::gis::geojson::write(&ds)) {
            self.command_line.push_error(&crate::tr!("geo-gis", "write-failed", path = path.clone(), error = e.to_string()));
            return;
        }
        self.command_line.push_info(&crate::tr!(
            "geo-gis",
            "exported",
            count = ds.features.len().to_string(),
            path = path.clone(),
            skipped = skipped.to_string()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> OpenCADStudio {
        let mut app = OpenCADStudio::new_for_test();
        app.automation_op(r#"{"op":"new"}"#);
        app
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ocs_gis_{}_{name}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn gis_entities(app: &OpenCADStudio) -> Vec<&EntityType> {
        app.tabs[app.active_tab]
            .scene
            .session.document
            .entities()
            .filter(|e| e.common().extended_data.get_record(GIS_APP).is_some())
            .collect()
    }

    const GEOJSON: &str = r#"{"type":"FeatureCollection","features":[
      {"type":"Feature","geometry":{"type":"Point","coordinates":[-96.14,19.13]},"properties":{"nombre":"Puente","carriles":4,"ok":true}},
      {"type":"Feature","geometry":{"type":"LineString","coordinates":[[-96.141,19.129],[-96.139,19.131]]},"properties":{"nombre":"Eje","carriles":2,"ok":false}},
      {"type":"Feature","geometry":{"type":"Polygon","coordinates":[[[-96.142,19.128],[-96.138,19.128],[-96.138,19.132],[-96.142,19.128]]]},"properties":{"nombre":"Parcela","carriles":null}}
    ]}"#;

    #[test]
    fn words_keep_quoted_paths() {
        assert_eq!(words(r#""C:\My data\a b.shp" LAYER Ejes"#), ["C:\\My data\\a b.shp", "LAYER", "Ejes"]);
        assert_eq!(layer_name("ejes:2024/v1"), "GIS-ejes_2024_v1");
        assert_eq!(clip(&"ñ".repeat(200)).len(), 254);
    }

    #[test]
    fn geojson_import_adopts_utm_reprojects_and_keeps_attributes() {
        let dir = temp("import");
        let path = dir.join("obra.geojson");
        std::fs::write(&path, GEOJSON).unwrap();
        let mut app = fresh();
        let i = app.active_tab;
        let _ = app.dispatch_command(&format!("GEOIMPORT \"{}\"", path.display()));
        // No drawing CRS: the data's UTM zone is adopted.
        assert_eq!(app.drawing_crs(i).0.map(|d| d.id).as_deref(), Some("EPSG:32614"));
        let ents = gis_entities(&app);
        assert_eq!(ents.len(), 3, "point, line, polygon ring");
        match ents[0] {
            EntityType::Point(p) => {
                assert!((p.location.x - 800_878.943).abs() < 0.01 && (p.location.y - 2_117_674.135).abs() < 0.01, "{:?}", p.location);
            }
            e => panic!("{e:?}"),
        }
        assert!(matches!(ents[2], EntityType::LwPolyline(pl) if pl.is_closed && pl.vertices.len() == 3));
        assert!(ents.iter().all(|e| e.common().layer == "GIS-obra"));
        let (dataset, n, fields) = read_attributes(&ents[0].common().extended_data).unwrap();
        assert_eq!((dataset.as_str(), n), ("obra", 1));
        assert_eq!(
            fields,
            vec![
                ("nombre".into(), Value::Text("Puente".into())),
                ("carriles".into(), Value::Int(4)),
                ("ok".into(), Value::Bool(true))
            ]
        );
        let (_, _, f3) = read_attributes(&ents[2].common().extended_data).unwrap();
        assert_eq!(f3[1].1, Value::Null);

        // Undo removes the import in one step.
        let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
        assert!(gis_entities(&app).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn import_without_crs_guesses_it_from_the_coordinates() {
        // Projected coordinates, no CRS in the file, a drawing in UTM 14N
        // (Veracruz) open in another tab: the guess uses that location.
        let dir = temp("guess");
        let path = dir.join("madrid.csv");
        std::fs::write(&path, "ID;X;Y\n1;440000;4474000\n2;441500;4475200\n").unwrap();
        let mut app = fresh();
        let _ = app.dispatch_command("GEOCRS 25830");
        let i = app.active_tab;
        app.tabs[i].scene.add_entity(EntityType::Line(document::entities::Line::from_points(
            document::types::Vector3::new(440_000.0, 4_474_000.0, 0.0),
            document::types::Vector3::new(440_100.0, 4_474_100.0, 0.0),
        )));
        // Same area as the drawing CRS: taken in it, no guess.
        let _ = app.dispatch_command(&format!("GEOIMPORT \"{}\"", path.display()));
        let log = app.command_line.history_plain_text();
        assert!(!log.contains("EPSG:25830 —") || !log.contains("Other candidates"), "{log}");

        // A new drawing without CRS, the Madrid drawing as reference: the
        // guess is ETRS89 / UTM 30N, adopted by the drawing.
        app.tabs.push(crate::app::tab_document::DocumentTab::new_drawing(2));
        app.active_tab = app.tabs.len() - 1;
        let j = app.active_tab;
        let _ = app.dispatch_command(&format!("GEOIMPORT \"{}\"", path.display()));
        assert_eq!(app.drawing_crs(j).0.map(|d| d.id).as_deref(), Some("EPSG:25830"));

        // GeoJSON in UTM without a "crs" member is no longer read as WGS 84.
        let gj = dir.join("utm.geojson");
        std::fs::write(&gj, r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[440500.5,4474500.5]}}]}"#).unwrap();
        let _ = app.dispatch_command(&format!("GEOIMPORT \"{}\"", gj.display()));
        let pts: Vec<f64> = app.tabs[j]
            .scene
            .session
            .document
            .entities()
            .filter_map(|e| match e {
                EntityType::Point(p) if p.common.layer == "GIS-utm" => Some(p.location.x),
                _ => None,
            })
            .collect();
        assert_eq!(pts, vec![440_500.5], "kept in place, not reprojected from degrees");
    }

    #[test]
    fn csv_in_the_drawing_crs_and_attribute_query() {
        let dir = temp("csv");
        let path = dir.join("pozos.csv");
        std::fs::write(&path, "ID;ESTE;NORTE;COTA;TIPO\n1;800000,5;2117000;3,5;Pozo\n2;800010;2117010;3,7;Pozo\n").unwrap();
        let mut app = fresh();
        let i = app.active_tab;
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command(&format!("GEOIMPORT \"{}\" LAYER Pozos", path.display()));
        let ents = gis_entities(&app);
        assert_eq!(ents.len(), 2);
        assert!(matches!(ents[0], EntityType::Point(p) if p.location.x == 800_000.5 && p.location.z == 3.5));
        assert_eq!(ents[0].common().layer, "Pozos");
        assert!(app.command_line.history_plain_text().contains("EPSG:32614"), "assumed in the drawing CRS");

        // GEOATTR on the selection.
        let handles: Vec<_> = app.tabs[i]
            .scene
            .session.document
            .entities()
            .filter(|e| e.common().layer == "Pozos")
            .map(|e| e.common().handle)
            .collect();
        app.tabs[i].scene.select_entity(handles[1], true);
        let _ = app.dispatch_command("GEOATTR");
        let h = app.command_line.history_plain_text();
        assert!(h.contains("TIPO = Pozo") && h.contains("ID = 2"), "{h}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn export_round_trips_geometry_and_attributes() {
        let dir = temp("export");
        let src = dir.join("obra.geojson");
        std::fs::write(&src, GEOJSON).unwrap();
        let mut app = fresh();
        let _ = app.dispatch_command(&format!("GEOIMPORT \"{}\"", src.display()));
        let out = dir.join("salida.geojson");
        let _ = app.dispatch_command(&format!("GEOEXPORT \"{}\"", out.display()));
        let back = ocs_geo::gis::geojson::read(&std::fs::read_to_string(&out).unwrap(), "x").unwrap();
        assert_eq!(back.features.len(), 3);
        match &back.features[0].geometry {
            Some(Geometry::Point(c)) => assert!((c[0] + 96.14).abs() < 1e-8 && (c[1] - 19.13).abs() < 1e-8, "{c:?}"),
            g => panic!("{g:?}"),
        }
        assert!(matches!(&back.features[2].geometry, Some(Geometry::Polygon(r)) if r[0].len() == 4));
        let name = back.field_index("nombre").unwrap();
        assert_eq!(back.features[1].attributes[name], Value::Text("Eje".into()));
        let layer = back.field_index("layer").unwrap();
        assert_eq!(back.features[0].attributes[layer], Value::Text("GIS-obra".into()));

        // A coordinate grid is not exported with the data.
        let _ = app.dispatch_command("GEOGRID UTM 100");
        let _ = app.dispatch_command(&format!("GEOEXPORT \"{}\"", out.display()));
        let again = ocs_geo::gis::geojson::read(&std::fs::read_to_string(&out).unwrap(), "x").unwrap();
        assert_eq!(again.features.len(), 3);

        // Without a CRS there is nothing to export to.
        let mut plain = fresh();
        let _ = plain.dispatch_command(&format!("GEOEXPORT \"{}\"", out.display()));
        assert!(plain.command_line.history_plain_text().contains("GEOCRS"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shapefile_text_keeps_its_accents_through_import_and_export() {
        use ocs_geo::gis::shp::fixture;
        let dir = temp("latin1");
        let shp = dir.join("ejes.shp");
        std::fs::write(&shp, fixture::shp(3, &[vec![vec![[800_700.0, 2_117_600.0, 0.0], [800_760.0, 2_117_700.0, 0.0]]]])).unwrap();
        std::fs::write(dir.join("ejes.dbf"), fixture::dbf(&[("NOMBRE", FieldKind::Text, 20, 0)], &[vec![Value::Text("Calle Ñandú".into())]])).unwrap();
        let mut app = fresh();
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command(&format!("GEOIMPORT \"{}\"", shp.display()));
        let ents = gis_entities(&app);
        let (_, _, f) = read_attributes(&ents[0].common().extended_data).unwrap();
        assert_eq!(f[0].1, Value::Text("Calle Ñandú".into()));
        let out = dir.join("out.geojson");
        let _ = app.dispatch_command(&format!("GEOEXPORT \"{}\"", out.display()));
        let back = ocs_geo::gis::geojson::read(&std::fs::read_to_string(&out).unwrap(), "x").unwrap();
        let k = back.fields.iter().position(|f| f.name == "NOMBRE").unwrap();
        assert_eq!(back.features[0].attributes[k], Value::Text("Calle Ñandú".into()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bulged_polyline_exports_as_an_arc() {
        // A half circle of radius 10 as one bulge (1.0 = 180°).
        let mut pl = document::entities::LwPolyline::new();
        pl.vertices = vec![
            document::entities::LwVertex::with_bulge(document::types::Vector2::new(0.0, 0.0), 1.0),
            document::entities::LwVertex::new(document::types::Vector2::new(20.0, 0.0)),
        ];
        let (pts, closed, _) = entity_points(&EntityType::LwPolyline(pl)).unwrap();
        assert!(!closed);
        assert!(pts.len() > 10);
        for p in &pts {
            assert!(((p[0] - 10.0).hypot(p[1]) - 10.0).abs() < 1e-9, "{p:?}");
        }
        // Counter-clockwise bulge from (0,0) to (20,0): below the chord.
        assert!(pts[pts.len() / 2][1] < -9.9, "{:?}", pts[pts.len() / 2]);
    }
}
