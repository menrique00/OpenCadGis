//! Volume surfaces (phase S5): cut and fill between two surfaces, or
//! between a surface and a level, as Civil 3D's TIN volume surface.
//!
//! | Command | Effect |
//! |---|---|
//! | `GEOSURFACE VOLUME name base comparison [INTERVAL m] [SHOW CUT,FILL,BORDER,CONTOURS]` | compares surface `base` with surface `comparison` |
//! | `GEOSURFACE VOLUME name base z [options]` | compares `base` with the level `z` (a platform) |
//! | `GEOSURFACE REBUILD name [options]` | computes it again from the current surfaces |
//! | `GEOSURFACE ERASE name` · `GEOSURFACE ? name` | as for surfaces |
//!
//! `Δz = comparison − base`: **cut** where the comparison is below the base,
//! **fill** where it is above. Volumes are exact on the triangles (see
//! `ocs_geo::surface::Tin::difference`).
//!
//! **Definition**: an XRECORD in the same dictionary as the surfaces (names
//! are shared, so layers never clash), tagged [`VOL_APP`], with the two
//! inputs, the style and the last results (so any reader of the file sees
//! the volumes). **Drawing**, tagged like a surface's (XDATA
//! [`super::APP`] = name), flat at the base's lowest elevation:
//!
//! | Layer | Entities |
//! |---|---|
//! | `SURF-<name>-CUT` / `-FILL` | solid hatches of the cut and fill regions (red / blue, 45 % transparent) |
//! | `SURF-<name>-BORDER` | border of the compared area |
//! | `SURF-<name>-DZ` | lines of equal Δz every `INTERVAL` (0 = none) |

use super::{dict_handle, drawn_by, entry_handle, layer, number, read, valid_name, APP};
use crate::app::OpenCADStudio;
use document::entities::{EntityType, LwPolyline};
use document::objects::{DictionaryCloningFlags, ObjectType, XRecord, XRecordEntry, XRecordValue};
use document::types::Vector2;
use document::Document;
use ocs_geo::surface::{Band, ContourOptions, Reference, Tin, Volumes};
use std::sync::Arc;

/// XRECORD tag (group 1) of a volume surface.
pub(crate) const VOL_APP: &str = "OCS_VOLUME";
const VERSION: i32 = 1;

pub(crate) const SHOW_CUT: u8 = 1;
pub(crate) const SHOW_FILL: u8 = 2;
pub(crate) const SHOW_VBORDER: u8 = 4;
pub(crate) const SHOW_CONTOURS: u8 = 8;
pub(crate) const VSHOW_ALL: u8 = 15;
pub(crate) const VCOMPONENTS: [(u8, &str); 4] =
    [(SHOW_CUT, "CUT"), (SHOW_FILL, "FILL"), (SHOW_VBORDER, "BORDER"), (SHOW_CONTOURS, "CONTOURS")];

/// Cut (red) and fill (blue), shared with the dialog's swatches.
pub(crate) use crate::ui::window::geo_surface::{CUT_COLOR, FILL_COLOR};

/// What the base is compared with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Comparison {
    Surface(String),
    Level(f64),
}

impl Comparison {
    pub(crate) fn text(&self) -> String {
        match self {
            Comparison::Surface(s) => s.clone(),
            Comparison::Level(z) => format!("Z = {z}"),
        }
    }
}

/// A volume surface as stored in the drawing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VolumeDef {
    pub name: String,
    pub base: String,
    pub comparison: Comparison,
    /// Δz contour interval (0 = none).
    pub interval: f64,
    pub show: u8,
    /// Results of the last computation.
    pub result: Volumes,
}

pub(crate) fn parse_vshow(s: &str) -> Option<u8> {
    let up = s.trim().to_ascii_uppercase();
    match up.as_str() {
        "ALL" => return Some(VSHOW_ALL),
        "NONE" => return Some(0),
        _ => {}
    }
    up.split([',', '+', ';']).try_fold(0u8, |acc, part| match part.trim() {
        "CUTFILL" => Some(acc | SHOW_CUT | SHOW_FILL),
        p => VCOMPONENTS.iter().find(|(_, n)| *n == p).map(|(bit, _)| acc | bit),
    })
}

/// Component bits → `CUT,FILL,…` (`NONE` when empty).
pub(crate) fn vshow_text(bits: u8) -> String {
    let names: Vec<&str> = VCOMPONENTS.iter().filter(|(b, _)| bits & b != 0).map(|(_, n)| *n).collect();
    if names.is_empty() {
        "NONE".into()
    } else {
        names.join(",")
    }
}

fn decode(x: &XRecord) -> Option<VolumeDef> {
    let mut d = VolumeDef {
        name: String::new(),
        base: String::new(),
        comparison: Comparison::Level(0.0),
        interval: 0.0,
        show: SHOW_CUT | SHOW_FILL | SHOW_VBORDER,
        result: Volumes::default(),
    };
    let (mut tagged, mut level, mut kind, mut other) = (false, 0.0, 0i16, String::new());
    for e in &x.entries {
        match (e.code, &e.value) {
            (1, XRecordValue::String(s)) => tagged = s == VOL_APP,
            (300, XRecordValue::String(s)) => d.name = s.clone(),
            (305, XRecordValue::String(s)) => d.base = s.clone(),
            (306, XRecordValue::String(s)) => other = s.clone(),
            (70, XRecordValue::Int16(v)) => kind = *v,
            (72, XRecordValue::Int16(v)) => d.show = (*v).clamp(0, VSHOW_ALL as i16) as u8,
            (42, XRecordValue::Double(v)) if v.is_finite() && *v >= 0.0 => d.interval = *v,
            (44, XRecordValue::Double(v)) if v.is_finite() => level = *v,
            (45, XRecordValue::Double(v)) => d.result.cut = *v,
            (46, XRecordValue::Double(v)) => d.result.fill = *v,
            (47, XRecordValue::Double(v)) => d.result.cut_area = *v,
            (48, XRecordValue::Double(v)) => d.result.fill_area = *v,
            (49, XRecordValue::Double(v)) => d.result.area_2d = *v,
            (50, XRecordValue::Double(v)) => d.result.min_dz = *v,
            (51, XRecordValue::Double(v)) => d.result.max_dz = *v,
            _ => {}
        }
    }
    d.comparison = if kind == 1 { Comparison::Level(level) } else { Comparison::Surface(other) };
    (tagged && !d.name.is_empty() && !d.base.is_empty()).then_some(d)
}

/// Every volume surface of the drawing, in dictionary order.
pub(crate) fn read_volumes(doc: &Document) -> Vec<VolumeDef> {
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

pub(crate) fn read_volume(doc: &Document, name: &str) -> Option<VolumeDef> {
    match doc.objects.get(&entry_handle(doc, name)?) {
        Some(ObjectType::XRecord(x)) => decode(x),
        _ => None,
    }
}

/// Writes (adds or replaces) a volume definition. The surfaces' dictionary
/// must exist (a volume needs a base surface).
pub(crate) fn write_volume(doc: &mut Document, def: &VolumeDef) {
    let (kind, level, other) = match &def.comparison {
        Comparison::Surface(s) => (0, 0.0, s.clone()),
        Comparison::Level(z) => (1, *z, String::new()),
    };
    let r = def.result;
    let mut entries = vec![
        XRecordEntry::string(1, VOL_APP),
        XRecordEntry::new(90, XRecordValue::Int32(VERSION)),
        XRecordEntry::string(300, &def.name),
        XRecordEntry::string(305, &def.base),
        XRecordEntry::string(306, &other),
        XRecordEntry::new(70, XRecordValue::Int16(kind)),
        XRecordEntry::new(72, XRecordValue::Int16(def.show as i16)),
        XRecordEntry::new(42, XRecordValue::Double(def.interval)),
        XRecordEntry::new(44, XRecordValue::Double(level)),
    ];
    for (code, v) in [(45, r.cut), (46, r.fill), (47, r.cut_area), (48, r.fill_area), (49, r.area_2d), (50, r.min_dz), (51, r.max_dz)] {
        entries.push(XRecordEntry::new(code, XRecordValue::Double(v)));
    }
    let Some(dict) = dict_handle(doc) else { return };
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

fn hatch(band: &Band, z: f64, color: (u8, u8, u8)) -> Option<EntityType> {
    if band.loops.is_empty() {
        return None;
    }
    let mut h = document::entities::Hatch::solid();
    h.elevation = z;
    for l in &band.loops {
        let mut path = document::entities::BoundaryPath::new();
        path.add_edge(document::entities::BoundaryEdge::Polyline(document::entities::PolylineEdge::new(
            l.iter().map(|p| Vector2::new(p[0], p[1])).collect(),
            true,
        )));
        h.add_path(path);
    }
    h.common.color = document::types::Color::Rgb { r: color.0, g: color.1, b: color.2 };
    Some(EntityType::Hatch(Box::new(h)))
}

/// The entities that draw a volume surface (untagged, without layer), flat
/// at elevation `z`.
fn volume_drawing(dz: &Tin, def: &VolumeDef, z: f64) -> Vec<(&'static str, EntityType)> {
    let mut out = Vec::new();
    let [cut, fill] = dz.cut_fill_bands();
    if def.show & SHOW_CUT != 0 {
        out.extend(hatch(&cut, z, CUT_COLOR).map(|e| ("CUT", e)));
    }
    if def.show & SHOW_FILL != 0 {
        out.extend(hatch(&fill, z, FILL_COLOR).map(|e| ("FILL", e)));
    }
    if def.show & SHOW_VBORDER != 0 {
        for (run, closed) in super::chain_edges(&dz.border_edges()) {
            let mut pl = LwPolyline::from_points(
                run.iter().map(|&v| Vector2::new(dz.vertices[v as usize][0], dz.vertices[v as usize][1])).collect(),
            );
            pl.elevation = z;
            pl.is_closed = closed;
            out.push(("BORDER", EntityType::LwPolyline(pl)));
        }
    }
    if def.show & SHOW_CONTOURS != 0 && def.interval > 0.0 {
        let st = dz.stats();
        if ((st.max_z - st.min_z) / def.interval).ceil() as usize <= super::MAX_LEVELS {
            if let Ok(lines) = dz.contours(&ContourOptions { interval: def.interval, base: 0.0, major_every: 0 }) {
                for c in lines {
                    let mut pl = LwPolyline::from_points(c.points.iter().map(|p| Vector2::new(p[0], p[1])).collect());
                    pl.elevation = z;
                    pl.is_closed = c.closed;
                    out.push(("DZ", EntityType::LwPolyline(pl)));
                }
            }
        }
    }
    out
}

/// Options typed after `VOLUME … ` or `REBUILD` of a volume.
#[derive(Debug, Default)]
struct VolArgs {
    interval: Option<f64>,
    show: Option<u8>,
}

/// `+12.345` / `-0.500`.
pub(crate) fn signed(v: f64) -> String {
    format!("{v:+.3}")
}

impl OpenCADStudio {
    /// The base and comparison surfaces of `def`, by name, from the cache.
    fn volume_inputs(&self, i: usize, def: &VolumeDef) -> Result<(Arc<Tin>, Option<Arc<Tin>>), String> {
        let tins = self.surface_tins(i);
        let find = |n: &str| tins.iter().find(|(m, _)| m == n).map(|(_, t)| t.clone());
        let base = find(&def.base).ok_or_else(|| def.base.clone())?;
        let other = match &def.comparison {
            Comparison::Surface(s) => Some(find(s).ok_or_else(|| s.clone())?),
            Comparison::Level(_) => None,
        };
        Ok((base, other))
    }

    /// The difference surface of `def`; `Err(missing surface)` or
    /// `Ok(None)` when the two do not overlap.
    fn volume_tin(&self, i: usize, def: &VolumeDef) -> Result<Option<(Tin, f64)>, String> {
        let (base, other) = self.volume_inputs(i, def)?;
        let reference = match (&def.comparison, &other) {
            (Comparison::Level(z), _) => Reference::Elevation(*z),
            (_, Some(t)) => Reference::Surface(t),
            _ => unreachable!(),
        };
        Ok(base.difference(reference).map(|d| (d, base.stats().min_z)))
    }

    /// Every volume surface of drawing `i` with its difference surface
    /// (cached like the surfaces; recomputed when the definition changes).
    pub(in crate::app) fn volume_tins(&self, i: usize) -> Vec<(String, Arc<Tin>)> {
        let Some(tab) = self.tabs.get(i) else { return Vec::new() };
        let doc = &tab.scene.session.document;
        let Some(Some(ObjectType::Dictionary(dict))) = dict_handle(doc).map(|h| doc.objects.get(&h)) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (name, h) in dict.iter() {
            let Some(ObjectType::XRecord(x)) = doc.objects.get(&h) else { continue };
            if !super::tagged(x, VOL_APP) {
                continue;
            }
            let fp = super::fingerprint(x);
            let key = (tab.id, h);
            if let Some((cached, tin)) = self.geo.surfaces.map.borrow().get(&key) {
                if *cached == fp {
                    out.push((name.to_string(), tin.clone()));
                    continue;
                }
            }
            let Some(def) = decode(x) else { continue };
            if let Ok(Some((dz, _))) = self.volume_tin(i, &def) {
                let dz = Arc::new(dz);
                self.geo.surfaces.map.borrow_mut().insert(key, (fp, dz.clone()));
                out.push((name.to_string(), dz));
            }
        }
        out
    }

    /// Status-bar text for a volume surface under the cursor: `ΔZ +0.512 Movimiento`.
    pub(in crate::app) fn volume_status(&self, i: usize, x: f64, y: f64) -> Option<String> {
        let (name, dz) = self.volume_tins(i).into_iter().find_map(|(n, t)| t.elevation_at(x, y).map(|z| (n, z)))?;
        Some(crate::tr!("geo-surface", "status-volume", dz = signed(dz), name = name))
    }

    fn parse_volume_args(&mut self, args: &[String]) -> Option<VolArgs> {
        let mut out = VolArgs::default();
        let mut it = args.iter();
        while let Some(k) = it.next() {
            let key = k.to_ascii_uppercase();
            let v = it.next().cloned().unwrap_or_default();
            let ok = match key.as_str() {
                "INTERVAL" => number(&v).filter(|m| *m >= 0.0).map(|m| out.interval = Some(m)).is_some(),
                "SHOW" => parse_vshow(&v).map(|b| out.show = Some(b)).is_some(),
                _ => {
                    self.command_line.push_error(&crate::tr!("geo-surface", "unknown-option", option = key));
                    return None;
                }
            };
            if !ok {
                self.command_line.push_error(&crate::tr!("geo-surface", "bad-value", option = key, value = v));
                return None;
            }
        }
        Some(out)
    }

    /// `VOLUME name base comparison|z [options]`.
    pub(super) fn volume_create(&mut self, i: usize, args: &[String]) {
        if args.len() < 3 {
            self.command_line.push_info(&crate::tr!("geo-surface", "volume-usage"));
            return;
        }
        let name = args[0].trim().to_string();
        if !valid_name(&name) {
            self.command_line.push_error(&crate::tr!("geo-surface", "bad-name", name = name));
            return;
        }
        let doc = &self.tabs[i].scene.session.document;
        if entry_handle(doc, &name).is_some() {
            self.command_line.push_error(&crate::tr!("geo-surface", "exists", name = name));
            return;
        }
        let base = args[1].trim().to_string();
        if read(doc, &base).is_none() {
            self.command_line.push_error(&crate::tr!("geo-surface", "not-found", name = base));
            return;
        }
        let token = args[2].trim();
        let comparison = if read(doc, token).is_some() {
            Comparison::Surface(token.to_string())
        } else if let Some(z) = number(token) {
            Comparison::Level(z)
        } else {
            self.command_line.push_error(&crate::tr!("geo-surface", "not-found", name = token.to_string()));
            return;
        };
        if comparison == Comparison::Surface(base.clone()) {
            self.command_line.push_error(&crate::tr!("geo-surface", "volume-same", name = base));
            return;
        }
        let Some(opts) = self.parse_volume_args(&args[3..]) else { return };
        let def = VolumeDef {
            name,
            base,
            comparison,
            interval: opts.interval.unwrap_or(0.0),
            show: opts.show.unwrap_or(SHOW_CUT | SHOW_FILL | SHOW_VBORDER | if opts.interval.unwrap_or(0.0) > 0.0 { SHOW_CONTOURS } else { 0 }),
            result: Volumes::default(),
        };
        self.volume_apply(i, def, "GEOSURFACE VOLUME");
    }

    /// `REBUILD name [options]` of a volume surface.
    pub(super) fn volume_rebuild(&mut self, i: usize, mut def: VolumeDef, args: &[String]) {
        let Some(opts) = self.parse_volume_args(args) else { return };
        if let Some(v) = opts.interval {
            def.interval = v;
            if v > 0.0 && opts.show.is_none() {
                def.show |= SHOW_CONTOURS;
            }
        }
        if let Some(v) = opts.show {
            def.show = v;
        }
        self.volume_apply(i, def, "GEOSURFACE REBUILD");
    }

    /// Computes `def`, then stores it and replaces its drawing (one undo step).
    fn volume_apply(&mut self, i: usize, mut def: VolumeDef, undo_label: &str) {
        let (dz, z) = match self.volume_tin(i, &def) {
            Ok(Some(r)) => r,
            Ok(None) => {
                self.command_line.push_error(&crate::tr!("geo-surface", "volume-no-overlap", base = def.base.clone(), other = def.comparison.text()));
                return;
            }
            Err(missing) => {
                self.command_line.push_error(&crate::tr!("geo-surface", "not-found", name = missing));
                return;
            }
        };
        def.result = dz.cut_fill();
        let parts = volume_drawing(&dz, &def, z);

        self.push_undo_snapshot(i, undo_label);
        let scene = &mut self.tabs[i].scene;
        let old = drawn_by(&scene.session.document, &def.name);
        if !old.is_empty() {
            scene.erase_entities_exact(&old);
        }
        let doc = &mut scene.session.document;
        write_volume(doc, &def);
        for (part, color) in [("CUT", 1), ("FILL", 5), ("BORDER", 3), ("DZ", 8)] {
            let l = layer(&def.name, part);
            if doc.layers.get(&l).is_none() && parts.iter().any(|(p, _)| *p == part) {
                let mut lay = document::tables::Layer::with_color(&l, document::types::Color::from_index(color));
                if matches!(part, "CUT" | "FILL") {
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
        #[cfg(not(target_arch = "wasm32"))]
        let _ = scene.add_entities(entities);
        #[cfg(target_arch = "wasm32")]
        for e in entities {
            let _ = scene.add_entity(e);
        }
        self.tabs[i].dirty = true;
        let doc = &self.tabs[i].scene.session.document;
        if let Some(h) = entry_handle(doc, &def.name) {
            if let Some(ObjectType::XRecord(x)) = doc.objects.get(&h) {
                self.geo.surfaces.map.borrow_mut().insert((self.tabs[i].id, h), (super::fingerprint(x), Arc::new(dz)));
            }
        }
        self.report_volume(&def);
    }

    pub(super) fn report_volume(&mut self, def: &VolumeDef) {
        let r = def.result;
        self.command_line.push_info(&crate::tr!(
            "geo-surface",
            "volume-created",
            name = def.name.clone(),
            base = def.base.clone(),
            other = def.comparison.text()
        ));
        self.command_line.push_info(&crate::tr!(
            "geo-surface",
            "volume-result",
            cut = format!("{:.2}", r.cut),
            cut_area = format!("{:.1}", r.cut_area),
            fill = format!("{:.2}", r.fill),
            fill_area = format!("{:.1}", r.fill_area)
        ));
        self.command_line.push_info(&crate::tr!(
            "geo-surface",
            "volume-net",
            net = format!("{:+.2}", r.net()),
            area = format!("{:.1}", r.area_2d),
            min = signed(r.min_dz),
            max = signed(r.max_dz)
        ));
    }

    pub(super) fn volume_erase(&mut self, i: usize, name: &str) {
        self.push_undo_snapshot(i, "GEOSURFACE ERASE");
        let scene = &mut self.tabs[i].scene;
        let old = drawn_by(&scene.session.document, name);
        if !old.is_empty() {
            scene.erase_entities_exact(&old);
        }
        super::remove(&mut scene.session.document, name);
        self.tabs[i].dirty = true;
        self.command_line.push_info(&crate::tr!("geo-surface", "erased", name = name.to_string()));
    }
}
