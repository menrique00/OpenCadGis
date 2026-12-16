//! Geospatial project: the geospatial configuration a drawing carries in its
//! own file.
//!
//! Stored as one XRECORD under the named-objects dictionary, key
//! [`KEY`] — the standard DWG/DXF place for application data, kept by
//! AutoCAD and every DWG/DXF reader that does not know it. The document is
//! the only source of truth: undo / redo, saving and opening need nothing
//! else.
//!
//! | Code | Value |
//! |---|---|
//! | 1 | `OCS_GEOSPATIAL` |
//! | 90 | format version (1) |
//! | 300 / 301 / 302 | native CRS: id, name, PROJ definition (so a custom CRS travels with the drawing) |
//! | 303 | display CRS id |
//! | 304 | background map provider id |
//! | 70 | flags: 1 = map shown, 2 = CRS explicitly removed (ignore GEODATA) |
//! | 40 | map opacity (0–1) |
//! | 10 | reference point: longitude, latitude of the drawing's centre |
//! | 11 / 12 | geographic extent: lower-left / upper-right longitude, latitude |
//!
//! A drawing's GEODATA object (AutoCAD / Civil 3D geographic location) is
//! **read** as the native CRS when this record does not say otherwise; it is
//! not written (see docs/geospatial/project.md).

use document::objects::{DictionaryCloningFlags, ObjectType, XRecord, XRecordEntry, XRecordValue};
use document::types::Handle;
use document::Document;

pub(crate) const KEY: &str = "OCS_GEOSPATIAL";
const VERSION: i32 = 1;
const FLAG_MAP_ON: i16 = 1;
const FLAG_CRS_REMOVED: i16 = 2;

/// The geospatial configuration of one drawing.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct GeoProject {
    pub native_crs: Option<String>,
    pub native_name: Option<String>,
    pub native_proj: Option<String>,
    /// The CRS was removed on purpose: a GEODATA object must not bring it back.
    pub crs_removed: bool,
    pub display_crs: Option<String>,
    pub map_provider: Option<String>,
    pub map_on: bool,
    pub map_opacity: f64,
    /// Longitude, latitude of the drawing's centre when last saved.
    pub reference: Option<(f64, f64)>,
    /// Longitude / latitude extent of the drawing when last saved.
    pub extent: Option<[f64; 4]>,
}

impl Default for GeoProject {
    fn default() -> Self {
        Self {
            native_crs: None,
            native_name: None,
            native_proj: None,
            crs_removed: false,
            display_crs: None,
            map_provider: None,
            map_on: false,
            map_opacity: 1.0,
            reference: None,
            extent: None,
        }
    }
}

impl GeoProject {
    pub(crate) fn is_empty(&self) -> bool {
        self.native_crs.is_none()
            && !self.crs_removed
            && self.display_crs.is_none()
            && self.map_provider.is_none()
            && !self.map_on
    }

    /// The native CRS from the definition stored in the drawing (for a
    /// custom CRS the user's catalogue may not have).
    pub(crate) fn stored_native_def(&self) -> Option<ocs_geo::crs::CrsDef> {
        let id = self.native_crs.clone()?;
        let proj = self.native_proj.clone()?;
        let mut catalog = ocs_geo::crs::CrsCatalog::builtin();
        let name = self
            .native_name
            .clone()
            .unwrap_or_else(|| id.trim_start_matches(ocs_geo::crs::USER_PREFIX).to_string());
        let mut def = catalog.register_custom(&name, &proj).ok()?;
        def.id = id;
        Some(def)
    }
}

fn record_handle(doc: &Document) -> Option<Handle> {
    let root = doc.header.named_objects_dict_handle;
    match doc.objects.get(&root) {
        Some(ObjectType::Dictionary(d)) => d.get(KEY),
        _ => None,
    }
}

/// The drawing's geospatial configuration (default when it has none).
pub(crate) fn read(doc: &Document) -> GeoProject {
    let mut p = GeoProject::default();
    let Some(Some(ObjectType::XRecord(x))) = record_handle(doc).map(|h| doc.objects.get(&h)) else {
        return p;
    };
    let text = |v: &XRecordValue| match v {
        XRecordValue::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    for e in &x.entries {
        match (e.code, &e.value) {
            (300, v) => p.native_crs = text(v),
            (301, v) => p.native_name = text(v),
            (302, v) => p.native_proj = text(v),
            (303, v) => p.display_crs = text(v),
            (304, v) => p.map_provider = text(v),
            (70, XRecordValue::Int16(f)) => {
                p.map_on = f & FLAG_MAP_ON != 0;
                p.crs_removed = f & FLAG_CRS_REMOVED != 0;
            }
            (40, XRecordValue::Double(o)) if o.is_finite() => p.map_opacity = o.clamp(0.0, 1.0),
            (10, XRecordValue::Point3D(x, y, _)) => p.reference = Some((*x, *y)),
            (11, XRecordValue::Point3D(x, y, _)) => {
                let e = p.extent.get_or_insert([0.0; 4]);
                e[0] = *x;
                e[1] = *y;
            }
            (12, XRecordValue::Point3D(x, y, _)) => {
                let e = p.extent.get_or_insert([0.0; 4]);
                e[2] = *x;
                e[3] = *y;
            }
            _ => {}
        }
    }
    p
}

/// Writes `p` into the drawing (replacing the record), or removes the
/// record when `p` holds nothing.
pub(crate) fn write(doc: &mut Document, p: &GeoProject) {
    let root = doc.header.named_objects_dict_handle;
    let existing = record_handle(doc);
    if p.is_empty() {
        if let Some(h) = existing {
            doc.objects.remove(&h);
            if let Some(ObjectType::Dictionary(d)) = doc.objects.get_mut(&root) {
                d.entries.retain(|(k, _)| k != KEY);
            }
        }
        return;
    }
    let mut entries = vec![
        XRecordEntry::string(1, KEY),
        XRecordEntry::new(90, XRecordValue::Int32(VERSION)),
    ];
    let mut text = |code: i32, v: &Option<String>| {
        if let Some(v) = v {
            entries.push(XRecordEntry::string(code, v));
        }
    };
    text(300, &p.native_crs);
    text(301, &p.native_name);
    text(302, &p.native_proj);
    text(303, &p.display_crs);
    text(304, &p.map_provider);
    let flags = if p.map_on { FLAG_MAP_ON } else { 0 } | if p.crs_removed { FLAG_CRS_REMOVED } else { 0 };
    entries.push(XRecordEntry::new(70, XRecordValue::Int16(flags)));
    entries.push(XRecordEntry::new(40, XRecordValue::Double(p.map_opacity)));
    if let Some((lon, lat)) = p.reference {
        entries.push(XRecordEntry::new(10, XRecordValue::Point3D(lon, lat, 0.0)));
    }
    if let Some([a, b, c, d]) = p.extent {
        entries.push(XRecordEntry::new(11, XRecordValue::Point3D(a, b, 0.0)));
        entries.push(XRecordEntry::new(12, XRecordValue::Point3D(c, d, 0.0)));
    }
    match existing.and_then(|h| doc.objects.get_mut(&h)) {
        Some(ObjectType::XRecord(x)) => x.entries = entries,
        _ => {
            if !matches!(doc.objects.get(&root), Some(ObjectType::Dictionary(_))) {
                return;
            }
            let handle = doc.allocate_handle();
            let mut x = XRecord::new();
            x.handle = handle;
            x.owner = root;
            x.reactors = vec![root];
            x.cloning_flags = DictionaryCloningFlags::KeepExisting;
            x.entries = entries;
            doc.objects.insert(handle, ObjectType::XRecord(x));
            if let Some(ObjectType::Dictionary(d)) = doc.objects.get_mut(&root) {
                d.add_entry(KEY, handle);
            }
        }
    }
}

// ── Auxiliary file for formats that cannot carry the record ─────────────

/// DWG / DXF carry the XRECORD; other drawing formats (IFCCAD) get an
/// auxiliary `<file>.ocsgeo.json` beside the drawing.
pub(crate) fn carries_record(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "dwg" | "dxf" | "dwt" | "dxb"))
}

pub(crate) fn sidecar_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".ocsgeo.json");
    std::path::PathBuf::from(name)
}

/// Writes (or, for an empty configuration, removes) the auxiliary file.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_sidecar(path: &std::path::Path, p: &GeoProject) -> std::io::Result<()> {
    let aux = sidecar_path(path);
    if p.is_empty() {
        match std::fs::remove_file(&aux) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => return Ok(()),
        }
    }
    let json = serde_json::to_string_pretty(p).map_err(std::io::Error::other)?;
    std::fs::write(aux, json)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_sidecar(path: &std::path::Path) -> Option<GeoProject> {
    let json = std::fs::read_to_string(sidecar_path(path)).ok()?;
    serde_json::from_str(&json).ok()
}

impl super::OpenCADStudio {
    /// After a successful save: formats without the record get the
    /// auxiliary file (DWG / DXF need nothing more).
    pub(in crate::app) fn save_geo_sidecar(&mut self, i: usize, path: &std::path::Path) {
        #[cfg(not(target_arch = "wasm32"))]
        if !carries_record(path) {
            let p = self.geo_project(i);
            if let Err(e) = write_sidecar(path, &p) {
                log::warn!("geospatial auxiliary file {}: {e}", sidecar_path(path).display());
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (i, path);
    }

    /// After opening a drawing: a format without the record recovers its
    /// configuration from the auxiliary file (not an edit: no undo step).
    pub(in crate::app) fn load_geo_sidecar(&mut self, i: usize) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(path) = self.tabs.get(i).and_then(|t| t.current_path.clone()) else {
                return;
            };
            if carries_record(&path) || !self.geo_project(i).is_empty() {
                return;
            }
            if let Some(p) = read_sidecar(&path) {
                write(&mut self.tabs[i].scene.session.document, &p);
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = i;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ocs_geo_{tag}_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn auxiliary_file_round_trip_and_removal() {
        let dir = temp_dir("sidecar");
        let drawing = dir.join("site.ifccad");
        assert!(!carries_record(&drawing));
        assert!(carries_record(&dir.join("site.DWG")));
        assert_eq!(sidecar_path(&drawing), dir.join("site.ifccad.ocsgeo.json"));
        write_sidecar(&drawing, &sample()).unwrap();
        assert_eq!(read_sidecar(&drawing), Some(sample()));
        write_sidecar(&drawing, &GeoProject::default()).unwrap();
        assert!(!sidecar_path(&drawing).exists(), "an empty configuration removes it");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_app_writes_and_recovers_the_auxiliary_file() {
        let dir = temp_dir("sidecar_app");
        let drawing = dir.join("site.ifccad");
        let mut app = super::super::OpenCADStudio::new_for_test();
        app.automation_op(r#"{"op":"new"}"#);
        let i = app.active_tab;
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEOMAP AERIAL");
        app.save_geo_sidecar(i, &drawing);
        assert!(sidecar_path(&drawing).exists());
        // DWG / DXF carry the record: no auxiliary file.
        app.save_geo_sidecar(i, &dir.join("site.dxf"));
        assert!(!sidecar_path(&dir.join("site.dxf")).exists());

        // "Open" the IFCCAD file into a fresh drawing.
        app.automation_op(r#"{"op":"new"}"#);
        assert_eq!(app.drawing_crs(i).0, None);
        app.tabs[i].current_path = Some(drawing.clone());
        app.load_geo_sidecar(i);
        assert_eq!(app.drawing_crs(i).0.map(|d| d.id).as_deref(), Some("EPSG:32614"));
        assert_eq!(app.map_setting(i), (Some("esri.world_imagery".into()), true));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn opening_a_saved_dxf_recovers_the_configuration() {
        let dir = temp_dir("reopen");
        let path = dir.join("geo.dxf");
        let mut scene = crate::scene::Scene::new();
        scene.populate_new_drawing_defaults();
        let mut doc = scene.session.document.clone();
        write(&mut doc, &sample());
        crate::io::save_as_version(&doc, &path, document::DxfVersion::AC1032).expect("save");

        let mut app = super::super::OpenCADStudio::new_for_test();
        let r = app.automation_op(&serde_json::json!({"op": "open", "path": path}).to_string());
        assert_eq!(r["ok"], true, "{r}");
        let i = app.active_tab;
        let (crs, source) = app.drawing_crs(i);
        assert_eq!(crs.map(|d| d.id).as_deref(), Some("USER:Obra"), "custom CRS from the drawing itself");
        assert_eq!(source, super::super::geo_crs::CrsSource::Drawing);
        assert_eq!(app.display_crs(i).map(|d| d.id).as_deref(), Some("EPSG:3857"));
        assert_eq!(app.map_setting(i), (Some("esri.world_imagery".into()), true));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn sample() -> GeoProject {
        GeoProject {
            native_crs: Some("USER:Obra".into()),
            native_name: Some("Obra".into()),
            native_proj: Some("+proj=tmerc +lat_0=19 +lon_0=-96.1 +k=1 +x_0=1000 +y_0=1000 +ellps=WGS84 +units=m +no_defs".into()),
            crs_removed: false,
            display_crs: Some("EPSG:3857".into()),
            map_provider: Some("esri.world_imagery".into()),
            map_on: true,
            map_opacity: 0.6,
            reference: Some((-96.14, 19.13)),
            extent: Some([-96.15, 19.12, -96.13, 19.14]),
        }
    }

    #[test]
    fn write_read_replace_remove_in_memory() {
        let mut doc = Document::new();
        assert_eq!(read(&doc), GeoProject::default());
        write(&mut doc, &sample());
        assert_eq!(read(&doc), sample());
        let objects = doc.objects.len();
        let mut other = sample();
        other.map_on = false;
        other.native_crs = Some("EPSG:32614".into());
        write(&mut doc, &other);
        assert_eq!(read(&doc), other, "replaced in place");
        assert_eq!(doc.objects.len(), objects, "no second record");
        write(&mut doc, &GeoProject::default());
        assert_eq!(read(&doc), GeoProject::default());
        assert_eq!(doc.objects.len(), objects - 1, "record removed");
    }

    #[test]
    fn a_custom_crs_travels_with_the_drawing() {
        let def = sample().stored_native_def().unwrap();
        assert_eq!(def.id, "USER:Obra");
        assert!(def.proj.contains("+proj=tmerc"));
        assert!(GeoProject::default().stored_native_def().is_none());
    }

    /// Saved and reopened through the real DWG and DXF writers / readers.
    #[test]
    fn survives_saving_and_reopening_dwg_and_dxf() {
        for ext in ["dwg", "dxf"] {
            // A drawing as NEW makes it (IFCCAD needs the default scale list).
            let mut scene = crate::scene::Scene::new();
            scene.populate_new_drawing_defaults();
            let mut doc = scene.session.document.clone();
            write(&mut doc, &sample());
            let dir = std::env::temp_dir().join(format!("ocs_geo_project_{}_{ext}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(format!("geo.{ext}"));
            crate::io::save_as_version(&doc, &path, document::DxfVersion::AC1032).expect("save");
            let loaded = crate::io::load_file(&path).expect("load");
            assert_eq!(read(&loaded), sample(), "{ext}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
