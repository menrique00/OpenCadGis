//! Coordinate System Manager: the drawing's coordinate reference system.
//!
//! * `GEOCRS` opens the manager dialog (`ui::window::geo_crs`).
//! * `GEOCRS <id>` assigns the drawing CRS from the command line
//!   (`GEOCRS EPSG:32614`, `GEOCRS UTM84-14N`, `GEOCRS USER:Site`);
//!   `GEOCRS NONE` clears it; `GEOCRS ?` reports it.
//!
//! The engine (catalogue, transformations, UTM detection) is the `ocs_geo`
//! crate. This module only keeps, per drawing tab, which CRS the user
//! assigned, and reads the CRS a drawing already carries in its GEODATA
//! object.
//!
//! Assigning a CRS here is **metadata only**: no entity coordinate changes.
//! It is stored in the drawing (`app::geo_project`, XRECORD
//! OCS_GEOSPATIAL), undoable, and saved with the file.

use super::{Message, ModalKind, OpenCADStudio};
use crate::ui::window::geo_crs::{CountryRow, GeoCrsMsg, Group, KindFilter, Note, ResultRow, State};
use iced::Task;
use ocs_geo::crs::regional::{self, RegionalEntry};
use ocs_geo::crs::{utm_zone, CrsCatalog, CrsDef, Transformer};
use super::geo_project::{self, GeoProject};

inventory::submit!(crate::command::CommandRegistration {
    names: &["GEOCRS"]
});

/// Rows the result list shows at most; the rest are counted.
const MAX_RESULTS: usize = 600;
/// Systems suggested for the drawing's content.
const MAX_SUGGESTIONS: usize = 40;
/// The user's custom CRS, under the config directory.
const CUSTOM_FILE: &str = "geo_custom_crs.json";

/// Where the drawing's CRS comes from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CrsSource {
    /// Stored in the drawing (XRECORD OCS_GEOSPATIAL).
    Drawing,
    /// Read from the drawing's GEODATA object.
    Geodata,
    /// GEODATA names a system the catalogue does not know.
    UnknownGeodata(String),
    None,
}

pub(crate) struct GeoState {
    /// Built-in catalogue plus the user's custom CRS.
    pub(super) catalog: CrsCatalog,
    pub(crate) dialog: Option<State>,
    /// Map providers and the GEOMAP dialog.
    pub(super) map: super::geo_map::MapState,
    /// Drawing CRS → WGS 84 for the status bar's cursor readout, by CRS id.
    pub(super) cursor_ll: std::cell::RefCell<Option<(String, ocs_geo::crs::Transformer)>>,
    /// The GEOSPATIAL panel (GEOLAYERS / GEOCACHE / GEOLOCATE).
    pub(crate) panel: Option<crate::ui::window::geo_panel::State>,
    /// Triangulations of the drawings' surfaces (GEOSURFACE), for queries.
    pub(super) surfaces: super::geo_surface::SurfaceCache,
    /// The Surfaces dialog.
    pub(crate) surface_panel: Option<crate::ui::window::geo_surface::State>,
}

impl Default for GeoState {
    /// Loads the user's custom CRS (a small JSON file) once, at startup.
    fn default() -> Self {
        let mut catalog = CrsCatalog::builtin();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = crate::config::config_dir().map(|d| d.join(CUSTOM_FILE)) {
            if let Ok(json) = std::fs::read_to_string(&path) {
                if let Err(e) = catalog.load_custom_json(&json) {
                    log::warn!("ignoring {}: {e}", path.display());
                }
            }
        }
        Self {
            catalog,
            dialog: None,
            map: Default::default(),
            cursor_ll: Default::default(),
            panel: None,
            surfaces: Default::default(),
            surface_panel: None,
        }
    }
}

impl GeoState {
    fn save_custom(&self) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let json = self.catalog.custom_to_json().map_err(|e| e.to_string())?;
            let path = crate::config::config_dir()
                .map(|d| d.join(CUSTOM_FILE))
                .ok_or_else(|| "no configuration directory".to_string())?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, json).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// `EPSG:32614 — WGS 84 / UTM zone 14N`.
fn crs_label(def: &CrsDef) -> String {
    format!("{} — {}", def.id, def.name)
}

fn parse_number(s: &str) -> Option<f64> {
    s.trim().replace(',', ".").parse().ok()
}

fn format_xy(def: &CrsDef, (x, y): (f64, f64)) -> String {
    if def.is_geographic() {
        format!("{x:.9}, {y:.9}")
    } else {
        format!("{x:.4}, {y:.4}")
    }
}

/// Whether every word of `filter` is in the row (accent-insensitive).
fn row_matches(r: &ResultRow, words: &[String]) -> bool {
    let hay = regional::normalize(&format!("{} {} {}", r.id, r.name, r.detail));
    words.iter().all(|w| hay.contains(w.as_str()))
}

fn filter_words(filter: &str) -> Vec<String> {
    regional::normalize(filter).split_whitespace().map(str::to_string).collect()
}

/// A catalogue row with its area of use (and datum caveat) as detail.
fn regional_row(e: &RegionalEntry) -> ResultRow {
    let mut detail = e.area().to_string();
    if e.note.is_some() {
        detail = format!("{detail}  ⚠ {}", crate::tr!("geo-crs", "datum-approx"));
    }
    ResultRow { id: e.id(), name: e.name.clone(), detail }
}

fn def_row(d: &CrsDef) -> ResultRow {
    ResultRow {
        id: d.id.clone(),
        name: d.name.clone(),
        detail: d.area.clone().unwrap_or_default(),
    }
}

/// Points to guess a drawing's CRS from: its model-space extents.
pub(crate) fn extents_sample((min, max): ((f64, f64), (f64, f64))) -> Vec<(f64, f64)> {
    let c = ((min.0 + max.0) / 2.0, (min.1 + max.1) / 2.0);
    vec![min, (max.0, min.1), max, (min.0, max.1), c]
}

impl OpenCADStudio {
    /// Where the user's data probably is, as (lon, lat): the active drawing's
    /// reference point, else that of another open drawing with a CRS.
    pub(in crate::app) fn geo_reference_hint(&self, i: usize) -> Option<(f64, f64)> {
        std::iter::once(i)
            .chain((0..self.tabs.len()).filter(|&k| k != i))
            .find_map(|k| {
                let p = self.geo_project(k);
                if let Some(r) = p.reference {
                    return Some(r);
                }
                // A drawing whose CRS comes from GEODATA has no stored
                // reference: compute it.
                let (def, _) = self.drawing_crs(k);
                let def = def?;
                let mut p = p;
                p.native_crs = Some(def.id.clone());
                self.refresh_geo_reference(k, &mut p);
                p.reference
            })
    }

    /// Systems of the EPSG catalogue that place drawing `i`'s content
    /// inside their area of use.
    fn drawing_crs_suggestions(&self, i: usize) -> Vec<ResultRow> {
        let Some((a, b)) = self.tabs.get(i).and_then(|t| t.scene.model_space_extents()) else {
            return Vec::new();
        };
        let pts = extents_sample(((a.x as f64, a.y as f64), (b.x as f64, b.y as f64)));
        let reference = (0..self.tabs.len())
            .filter(|&k| k != i)
            .find_map(|k| self.geo_project(k).reference);
        regional::suggest(&pts, reference, MAX_SUGGESTIONS)
            .into_iter()
            .map(|s| {
                let mut row = regional_row(s.entry);
                if let Some(d) = s.distance_km {
                    row.detail = format!(
                        "{} · {}",
                        crate::tr!("geo-crs", "distance", km = format!("{d:.0}")),
                        row.detail
                    );
                }
                row
            })
            .collect()
    }

    /// The system name GEODATA gives itself, if the drawing has one.
    fn geodata_crs_name(&self, i: usize) -> Option<String> {
        let geo = self.tabs.get(i)?.scene.geo_data()?;
        crate::entities::object_data::coordinate_system_name(&geo.coordinate_system_definition)
            .or_else(|| crate::entities::object_data::coordinate_system_name(&geo.coordinate_system_wkt))
    }

    /// The geospatial configuration stored in drawing `i`.
    pub(super) fn geo_project(&self, i: usize) -> GeoProject {
        self.tabs
            .get(i)
            .map(|t| geo_project::read(&t.scene.session.document))
            .unwrap_or_default()
    }

    /// Changes drawing `i`'s geospatial configuration as one undoable edit
    /// (metadata only: no entity changes). The reference point and the
    /// geographic extent are brought up to date with it.
    pub(super) fn update_geo_project(&mut self, i: usize, label: &'static str, f: impl FnOnce(&mut GeoProject)) {
        if self.tabs.get(i).is_none() {
            return;
        }
        let before = self.geo_project(i);
        let mut p = before.clone();
        f(&mut p);
        self.refresh_geo_reference(i, &mut p);
        if p == before {
            return;
        }
        self.push_undo_snapshot(i, label);
        geo_project::write(&mut self.tabs[i].scene.session.document, &p);
        self.tabs[i].dirty = true;
    }

    /// Longitude / latitude of the drawing's centre and extent, from its
    /// model-space extents (or the view centre) in the native CRS.
    pub(super) fn refresh_geo_reference(&self, i: usize, p: &mut GeoProject) {
        p.reference = None;
        p.extent = None;
        let Some(native) = p
            .native_crs
            .as_deref()
            .and_then(|id| self.geo.catalog.get(id))
            .or_else(|| p.stored_native_def())
        else {
            return;
        };
        let Some(wgs84) = self.geo.catalog.by_epsg(4326) else {
            return;
        };
        let Ok(to_ll) = Transformer::new(&native, &wgs84) else {
            return;
        };
        let scene = &self.tabs[i].scene;
        let (min, max) = match scene.model_space_extents() {
            Some((a, b)) => ((a.x as f64, a.y as f64), (b.x as f64, b.y as f64)),
            None => {
                let c = scene.view_state.camera.borrow().target;
                ((c.x, c.y), (c.x, c.y))
            }
        };
        let corners = [min, (max.0, min.1), max, (min.0, max.1)];
        let ll: Vec<(f64, f64)> = corners.iter().filter_map(|c| to_ll.transform(c.0, c.1).ok()).collect();
        if ll.len() == 4 {
            let fold = |f: fn(f64, f64) -> f64, k: usize, init: f64| {
                ll.iter().map(|p| if k == 0 { p.0 } else { p.1 }).fold(init, f)
            };
            p.extent = Some([
                fold(f64::min, 0, f64::INFINITY),
                fold(f64::min, 1, f64::INFINITY),
                fold(f64::max, 0, f64::NEG_INFINITY),
                fold(f64::max, 1, f64::NEG_INFINITY),
            ]);
        }
        let centre = ((min.0 + max.0) / 2.0, (min.1 + max.1) / 2.0);
        p.reference = to_ll.transform(centre.0, centre.1).ok();
    }

    /// The drawing CRS of tab `i` and where it comes from: the drawing's own
    /// record first, then a GEODATA object (AutoCAD / Civil 3D drawings).
    pub(in crate::app) fn drawing_crs(&self, i: usize) -> (Option<CrsDef>, CrsSource) {
        if self.tabs.get(i).is_none() {
            return (None, CrsSource::None);
        }
        let p = self.geo_project(i);
        if let Some(id) = &p.native_crs {
            let def = self.geo.catalog.get(id).or_else(|| p.stored_native_def());
            return (def, CrsSource::Drawing);
        }
        if p.crs_removed {
            return (None, CrsSource::None);
        }
        match self.geodata_crs_name(i) {
            Some(name) => match self.geo.catalog.get(&name) {
                Some(def) => (Some(def), CrsSource::Geodata),
                None => (None, CrsSource::UnknownGeodata(name)),
            },
            None => (None, CrsSource::None),
        }
    }

    /// The display CRS of tab `i` (`None` = same as the drawing).
    pub(in crate::app) fn display_crs(&self, i: usize) -> Option<CrsDef> {
        let id = self.geo_project(i).display_crs?;
        self.geo.catalog.get(&id)
    }

    /// Assigns (or removes, `None`) the drawing CRS: metadata only.
    pub(super) fn set_drawing_crs(&mut self, i: usize, id: Option<String>) {
        let def = id.as_deref().and_then(|x| self.geo.catalog.get(x));
        self.update_geo_project(i, "GEOCRS", |p| {
            p.native_crs = def.as_ref().map(|d| d.id.clone());
            p.native_name = def.as_ref().map(|d| d.name.clone());
            // A custom CRS travels with the drawing.
            p.native_proj = def.as_ref().filter(|d| d.is_custom()).map(|d| d.proj.clone());
            p.crs_removed = def.is_none();
        });
    }

    fn set_display_crs(&mut self, i: usize, id: Option<String>) {
        self.update_geo_project(i, "GEOCRS", |p| p.display_crs = id);
    }

    /// Status-bar label `(name, tooltip)` of the drawing CRS, if any.
    pub(in crate::app) fn geo_status_label(&self, i: usize) -> Option<(String, String)> {
        let (def, source) = self.drawing_crs(i);
        let geodata_label = |app: &Self| {
            app.tabs
                .get(i)?
                .scene
                .geo_data()
                .map(crate::entities::object_data::geo_system_label)
        };
        match (def, source) {
            // Keep the GEODATA details (reference/design point) in the tooltip.
            (Some(def), CrsSource::Geodata) => {
                let (_, details) = geodata_label(self)?;
                Some((def.id.clone(), format!("{}\n{details}", crs_label(&def))))
            }
            (Some(def), _) => Some((
                def.id.clone(),
                format!("{}\n{}", crs_label(&def), crate::tr!("geo-crs", "source-session")),
            )),
            // A system the catalogue does not know: GEODATA's own label.
            (None, CrsSource::UnknownGeodata(_)) => geodata_label(self),
            (None, _) => None,
        }
    }

    // ── Command ─────────────────────────────────────────────────────────

    pub(in crate::app) fn dispatch_geo(&mut self, cmd: &str, i: usize) -> Option<Task<Message>> {
        let cmd = cmd.trim();
        let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        if !verb.eq_ignore_ascii_case("GEOCRS") {
            return None;
        }
        let rest = rest.trim();
        match rest.to_ascii_uppercase().as_str() {
            "" => self.open_geo_crs_dialog(),
            "?" => {
                let (def, source) = self.drawing_crs(i);
                let line = match (def, source) {
                    (Some(def), _) => crate::tr!("geo-crs", "cmd-current", crs = crs_label(&def)),
                    (None, CrsSource::UnknownGeodata(name)) => {
                        crate::tr!("geo-crs", "cmd-unknown-geodata", name = name)
                    }
                    (None, _) => crate::tr!("geo-crs", "cmd-none"),
                };
                self.command_line.push_info(&line);
            }
            "NONE" | "CLEAR" => {
                self.set_drawing_crs(i, None);
                self.command_line.push_info(&crate::tr!("geo-crs", "cmd-cleared"));
            }
            _ => match self.geo.catalog.get(rest) {
                Some(def) => {
                    self.set_drawing_crs(i, Some(def.id.clone()));
                    self.command_line
                        .push_info(&crate::tr!("geo-crs", "cmd-assigned", crs = crs_label(&def)));
                }
                None => self
                    .command_line
                    .push_error(&crate::tr!("geo-crs", "cmd-unknown", id = rest.to_string())),
            },
        }
        Some(self.finish_dispatch(cmd))
    }

    // ── Dialog ──────────────────────────────────────────────────────────

    pub(in crate::app) fn open_geo_crs_dialog(&mut self) {
        let mut state = self.geo.dialog.take().unwrap_or_default();
        let i = self.active_tab;
        state.regions = regional::regions().iter().map(|r| r.name.clone()).collect();
        state.catalog_info = crate::tr!(
            "geo-crs",
            "catalog-info",
            count = regional::len(),
            version = regional::version().to_string()
        );
        state.suggestions = self.drawing_crs_suggestions(i);
        // Start on the drawing's CRS, in its region and country, so its
        // parameters show at once; without one, on the suggestions.
        match self.drawing_crs(i) {
            (Some(def), _) => {
                if def.is_custom() {
                    state.group = Group::Custom;
                } else if let Some(country) = def.epsg().and_then(regional::home_country) {
                    if let Some(r) = regional::region_of_country(country) {
                        state.group = Group::Region(r);
                        state.country = Some(country.to_string());
                    }
                }
                state.selected = Some(def.id);
            }
            (None, _) if !state.suggestions.is_empty() => {
                state.group = Group::Suggested;
                state.selected = state.suggestions.first().map(|r| r.id.clone());
            }
            _ => {}
        }
        self.geo.dialog = Some(state);
        self.refresh_geo_crs_dialog();
        self.active_modal = Some(ModalKind::GeoCrs);
        self.reset_modal_geometry();
    }

    pub(in crate::app) fn on_geo_crs(&mut self, m: GeoCrsMsg) -> Task<Message> {
        let i = self.active_tab;
        let Some(mut state) = self.geo.dialog.take() else {
            return Task::none();
        };
        match m {
            GeoCrsMsg::Query(q) => state.query = q,
            GeoCrsMsg::Group(g) => {
                if state.group != g {
                    state.country = None;
                    state.country_filter.clear();
                }
                state.group = g;
                state.query.clear();
            }
            GeoCrsMsg::Country(c) => {
                state.country = Some(c);
                state.query.clear();
            }
            GeoCrsMsg::CountryFilter(f) => state.country_filter = f,
            GeoCrsMsg::ListFilter(f) => state.list_filter = f,
            GeoCrsMsg::Kind(k) => state.kind = k,
            GeoCrsMsg::Select(id) => state.selected = Some(id),
            GeoCrsMsg::SetDrawing => {
                if let Some(id) = state.selected.clone() {
                    self.set_drawing_crs(i, Some(id));
                }
            }
            GeoCrsMsg::ClearDrawing => self.set_drawing_crs(i, None),
            GeoCrsMsg::SetDisplay => {
                if let Some(id) = state.selected.clone() {
                    self.set_display_crs(i, Some(id));
                }
            }
            GeoCrsMsg::ClearDisplay => self.set_display_crs(i, None),
            GeoCrsMsg::TransformDrawing => {
                if let Some(id) = state.selected.clone() {
                    // The same command as typed: refuses (and says why) when
                    // a move / rotate / scale cannot represent the change.
                    let errors = self.command_line.error_revision;
                    let _ = self.dispatch_command(&format!("GEOREF TRANSFORM {id}"));
                    state.transform_note = Some(if self.command_line.error_revision != errors {
                        Note {
                            ok: false,
                            text: self.command_line.last_error.clone().unwrap_or_default(),
                        }
                    } else {
                        Note {
                            ok: true,
                            text: crate::tr!("geo-crs", "transform-done", id = id),
                        }
                    });
                }
            }
            GeoCrsMsg::Lon(s) => state.lon = s,
            GeoCrsMsg::Lat(s) => state.lat = s,
            GeoCrsMsg::DetectUtm => {
                state.detect_note = Some(match (parse_number(&state.lon), parse_number(&state.lat)) {
                    (Some(lon), Some(lat)) => match utm_zone(lon, lat) {
                        Ok(zone) => {
                            state.selected = Some(format!("EPSG:{}", zone.epsg));
                            Note {
                                ok: true,
                                text: crate::tr!(
                                    "geo-crs",
                                    "detected",
                                    zone = zone.label(),
                                    epsg = zone.epsg.to_string()
                                ),
                            }
                        }
                        Err(e) => Note { ok: false, text: e.to_string() },
                    },
                    _ => Note {
                        ok: false,
                        text: crate::tr!("geo-crs", "invalid-number"),
                    },
                });
            }
            GeoCrsMsg::CustomName(s) => state.custom_name = s,
            GeoCrsMsg::CustomProj(s) => state.custom_proj = s,
            GeoCrsMsg::AddCustom => {
                let result = self
                    .geo
                    .catalog
                    .register_custom(&state.custom_name, &state.custom_proj);
                state.custom_note = Some(match result {
                    Ok(def) => {
                        state.selected = Some(def.id.clone());
                        state.custom_name.clear();
                        state.custom_proj.clear();
                        match self.geo.save_custom() {
                            Ok(()) => Note {
                                ok: true,
                                text: crate::tr!("geo-crs", "custom-added", crs = crs_label(&def)),
                            },
                            Err(e) => Note {
                                ok: false,
                                text: crate::tr!("geo-crs", "custom-not-saved", reason = e),
                            },
                        }
                    }
                    Err(e) => Note { ok: false, text: e.to_string() },
                });
            }
            GeoCrsMsg::RemoveCustom => {
                if let Some(id) = state.selected.clone() {
                    if self.geo.catalog.remove_custom(&id) {
                        state.selected = None;
                        state.custom_note = Some(match self.geo.save_custom() {
                            Ok(()) => Note {
                                ok: true,
                                text: crate::tr!("geo-crs", "custom-removed", id = id),
                            },
                            Err(e) => Note {
                                ok: false,
                                text: crate::tr!("geo-crs", "custom-not-saved", reason = e),
                            },
                        });
                    }
                }
            }
            GeoCrsMsg::TestX(s) => state.test_x = s,
            GeoCrsMsg::TestY(s) => state.test_y = s,
        }
        self.geo.dialog = Some(state);
        self.refresh_geo_crs_dialog();
        Task::none()
    }

    /// Recomputes every derived field of the open dialog.
    fn refresh_geo_crs_dialog(&mut self) {
        let i = self.active_tab;
        let (drawing, source) = self.drawing_crs(i);
        let display = self.display_crs(i);
        let Some(mut state) = self.geo.dialog.take() else {
            return;
        };

        state.drawing_assigned = drawing.is_some();
        state.drawing_label = drawing
            .as_ref()
            .map(crs_label)
            .unwrap_or_else(|| crate::tr!("geo-crs", "not-assigned"));
        state.drawing_source = match &source {
            CrsSource::Drawing => crate::tr!("geo-crs", "source-session"),
            CrsSource::Geodata => crate::tr!("geo-crs", "source-geodata"),
            CrsSource::UnknownGeodata(name) => {
                crate::tr!("geo-crs", "source-unknown-geodata", name = name.clone())
            }
            CrsSource::None => String::new(),
        };
        state.display_assigned = display.is_some();
        state.display_label = display
            .as_ref()
            .map(crs_label)
            .unwrap_or_else(|| crate::tr!("geo-crs", "same-as-drawing"));

        let catalog = &self.geo.catalog;

        // Countries of the selected region.
        state.countries = match state.group {
            Group::Region(r) => {
                let f = regional::normalize(state.country_filter.trim());
                regional::regions()
                    .get(r)
                    .map(|region| {
                        region
                            .countries
                            .iter()
                            .filter(|c| f.is_empty() || regional::normalize(&c.name).contains(&f))
                            .map(|c| CountryRow { id: c.id.clone(), name: c.name.clone(), count: c.count })
                            .collect()
                    })
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        };

        // Systems: the global search when typed, else the selected group.
        let words = filter_words(&state.list_filter);
        let kind_ok = |geographic: bool| match state.kind {
            KindFilter::All => true,
            KindFilter::Projected => !geographic,
            KindFilter::Geographic => geographic,
        };
        let (title, matches): (String, Vec<ResultRow>) = if !state.query.trim().is_empty() {
            let q = state.query.trim();
            // Custom and curated entries first (they carry aliases such as
            // UTM84-14N), then the whole EPSG catalogue.
            let mut rows: Vec<ResultRow> = catalog
                .search(q)
                .iter()
                .filter(|d| kind_ok(d.is_geographic()))
                .map(def_row)
                .collect();
            for e in regional::search(q, state.kind, MAX_RESULTS * 2) {
                if !rows.iter().any(|r| r.id == e.id()) {
                    rows.push(regional_row(e));
                }
            }
            (crate::tr!("geo-crs", "search-results", query = q.to_string()), rows)
        } else {
            match state.group {
                Group::Suggested => (
                    crate::tr!("geo-crs", "suggested", count = state.suggestions.len()),
                    state
                        .suggestions
                        .iter()
                        .filter(|r| catalog.get(&r.id).is_some_and(|d| kind_ok(d.is_geographic())))
                        .cloned()
                        .collect(),
                ),
                Group::Custom => (
                    crate::tr!("geo-crs", "custom-group"),
                    catalog.custom().iter().filter(|d| kind_ok(d.is_geographic())).map(def_row).collect(),
                ),
                Group::Region(_) => match &state.country {
                    Some(c) => (
                        // A country's id is its name, but for the worldwide group.
                        regional::regions()
                            .iter()
                            .flat_map(|r| r.countries.iter())
                            .find(|x| &x.id == c)
                            .map(|x| x.name.clone())
                            .unwrap_or_else(|| c.clone()),
                        regional::list(c, state.kind, "").into_iter().map(regional_row).collect(),
                    ),
                    None => (crate::tr!("geo-crs", "systems"), Vec::new()),
                },
                Group::None => (crate::tr!("geo-crs", "systems"), Vec::new()),
            }
        };
        let matches: Vec<ResultRow> = matches.into_iter().filter(|r| row_matches(r, &words)).collect();
        state.list_title = format!("{title} ({})", matches.len());
        state.hidden_results = matches.len().saturating_sub(MAX_RESULTS);
        state.results = matches.into_iter().take(MAX_RESULTS).collect();

        let selected = state.selected.as_deref().and_then(|id| catalog.get(id));
        state.selected_is_custom = selected.as_ref().is_some_and(CrsDef::is_custom);
        state.details = selected.as_ref().map(details_rows).unwrap_or_default();

        // Test transformation: from the drawing CRS (WGS 84 when none) to the
        // selected CRS.
        let from = drawing.clone().or_else(|| catalog.get("EPSG:4326"));
        state.test_label = match (&from, &selected) {
            (Some(f), Some(t)) => format!("{} → {}", f.id, t.id),
            _ => String::new(),
        };
        let typed = !state.test_x.trim().is_empty() || !state.test_y.trim().is_empty();
        let xy = parse_number(&state.test_x).zip(parse_number(&state.test_y));
        state.test_result = match (&from, &selected, xy) {
            (Some(f), Some(t), Some((x, y))) => {
                Some(match Transformer::new(f, t).and_then(|tr| tr.transform(x, y)) {
                    Ok(out) => Note { ok: true, text: format_xy(t, out) },
                    Err(e) => Note { ok: false, text: e.to_string() },
                })
            }
            (_, _, None) if typed => Some(Note {
                ok: false,
                text: crate::tr!("geo-crs", "invalid-number"),
            }),
            _ => None,
        };

        self.geo.dialog = Some(state);
    }
}

/// Label / value rows of a CRS for the details panel.
fn details_rows(def: &CrsDef) -> Vec<(String, String)> {
    let mut rows = vec![
        (crate::tr!("geo-crs", "id"), def.id.clone()),
        (crate::tr!("geo-crs", "name"), def.name.clone()),
        (
            crate::tr!("geo-crs", "kind"),
            if def.is_geographic() {
                crate::tr!("geo-crs", "geographic")
            } else {
                crate::tr!("geo-crs", "projected")
            },
        ),
    ];
    if let Some(area) = &def.area {
        rows.push((crate::tr!("geo-crs", "area"), area.clone()));
    }
    if let Some(e) = def.epsg().and_then(regional::get) {
        let countries = e.countries();
        if e.world {
            rows.push((crate::tr!("geo-crs", "countries"), crate::tr!("geo-crs", "worldwide")));
        } else if !countries.is_empty() {
            let mut list = countries.iter().take(12).copied().collect::<Vec<_>>().join(", ");
            if countries.len() > 12 {
                list.push('…');
            }
            rows.push((crate::tr!("geo-crs", "countries"), list));
        }
        let [w, s, e_, n] = e.bbox;
        rows.push((
            crate::tr!("geo-crs", "bbox"),
            format!("{w}° / {s}° / {e_}° / {n}°"),
        ));
        if let Some(note) = e.note {
            rows.push((
                crate::tr!("geo-crs", "datum"),
                match note {
                    regional::DatumNote::Grid => crate::tr!("geo-crs", "datum-grid"),
                    regional::DatumNote::Approximate => crate::tr!("geo-crs", "datum-approx"),
                },
            ));
        }
    }
    if !def.aliases.is_empty() {
        rows.push((crate::tr!("geo-crs", "aliases"), def.aliases.join(", ")));
    }
    match def.parameters() {
        Ok(p) => {
            rows.push((crate::tr!("geo-crs", "units"), p.units));
            rows.push((crate::tr!("geo-crs", "projection"), p.projection));
            rows.push((
                crate::tr!("geo-crs", "ellipsoid"),
                match p.inverse_flattening {
                    Some(rf) => format!("a = {:.3} m, 1/f = {rf:.9}", p.semi_major_axis),
                    None => format!("a = {:.3} m ({})", p.semi_major_axis, crate::tr!("geo-crs", "sphere")),
                },
            ));
            if !def.is_geographic() {
                rows.push((crate::tr!("geo-crs", "lon-origin"), format!("{}°", p.longitude_of_origin_deg)));
                rows.push((crate::tr!("geo-crs", "lat-origin"), format!("{}°", p.latitude_of_origin_deg)));
                rows.push((crate::tr!("geo-crs", "scale-factor"), format!("{}", p.scale_factor)));
                rows.push((
                    crate::tr!("geo-crs", "false-origin"),
                    format!("E {} m, N {} m", p.false_easting, p.false_northing),
                ));
            }
        }
        Err(e) => rows.push((crate::tr!("geo-crs", "error"), e.to_string())),
    }
    rows.push(("PROJ".to_string(), def.proj.clone()));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::window::geo_crs::GeoCrsMsg as M;

    fn fresh() -> OpenCADStudio {
        let mut app = OpenCADStudio::new_for_test();
        app.automation_op(r#"{"op":"new"}"#);
        app
    }

    fn drawing_id(app: &OpenCADStudio) -> Option<String> {
        app.drawing_crs(app.active_tab).0.map(|d| d.id)
    }

    fn dialog(app: &OpenCADStudio) -> &State {
        app.geo.dialog.as_ref().expect("GEOCRS dialog open")
    }

    #[test]
    fn a_new_drawing_has_no_crs() {
        let app = fresh();
        assert_eq!(app.drawing_crs(app.active_tab), (None, CrsSource::None));
        assert_eq!(app.geo_status_label(app.active_tab), None);
    }

    #[test]
    fn command_assigns_reports_and_clears_the_drawing_crs() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOCRS EPSG:32614");
        assert_eq!(drawing_id(&app).as_deref(), Some("EPSG:32614"));
        assert_eq!(app.drawing_crs(app.active_tab).1, CrsSource::Drawing);
        let (label, tooltip) = app.geo_status_label(app.active_tab).unwrap();
        assert_eq!(label, "EPSG:32614");
        assert!(tooltip.contains("UTM zone 14N"));

        // The Autodesk name and a bare code work too.
        let _ = app.dispatch_command("GEOCRS UTM84-15N");
        assert_eq!(drawing_id(&app).as_deref(), Some("EPSG:32615"));
        let _ = app.dispatch_command("geocrs 32616");
        assert_eq!(drawing_id(&app).as_deref(), Some("EPSG:32616"));

        // An unknown id is reported and leaves the assignment alone.
        let _ = app.dispatch_command("GEOCRS EPSG:1");
        assert_eq!(drawing_id(&app).as_deref(), Some("EPSG:32616"));
        assert!(app.command_line.history_plain_text().contains("EPSG:1"));

        let _ = app.dispatch_command("GEOCRS NONE");
        assert_eq!(drawing_id(&app), None);
        assert_eq!(app.geo_status_label(app.active_tab), None);
    }

    #[test]
    fn assigning_a_crs_is_metadata_only_saved_and_undoable() {
        let mut app = fresh();
        let i = app.active_tab;
        let entities = |app: &OpenCADStudio| app.tabs[i].scene.session.document.entities().count();
        let before = entities(&app);
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEOCRS");
        let _ = app.on_geo_crs(M::Select("EPSG:3857".into()));
        let _ = app.on_geo_crs(M::SetDisplay);
        assert_eq!(entities(&app), before, "no entity is touched");
        assert!(app.tabs[i].dirty, "the drawing has unsaved metadata");
        let p = geo_project::read(&app.tabs[i].scene.session.document);
        assert_eq!(p.native_crs.as_deref(), Some("EPSG:32614"));
        assert_eq!(p.display_crs.as_deref(), Some("EPSG:3857"));
        assert!(p.reference.is_some(), "reference point recorded");
        // Undo brings the previous state back, one step at a time.
        let _ = app.update(Message::CloseModal);
        let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
        assert_eq!(app.display_crs(i), None);
        let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
        assert_eq!(drawing_id(&app), None);
    }

    #[test]
    fn the_crs_belongs_to_one_drawing_tab() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOCRS 32614");
        let first_id = app.tabs[app.active_tab].id;
        // NEW replaces the drawing in the same tab (same id): the new
        // drawing must not inherit the old one's CRS.
        app.automation_op(r#"{"op":"new"}"#);
        assert_eq!(app.tabs[app.active_tab].id, first_id);
        assert_eq!(drawing_id(&app), None);

        // CLEAR replaces it too.
        let _ = app.dispatch_command("GEOCRS 32615");
        assert_eq!(drawing_id(&app).as_deref(), Some("EPSG:32615"));
        let _ = app.update(Message::DocumentFile(crate::ui::messages::DocumentFileMsg::ClearScene));
        assert_eq!(drawing_id(&app), None);

        // A second drawing tab starts without a CRS of its own.
        let _ = app.dispatch_command("GEOCRS 32614");
        let first = app.active_tab;
        app.tabs.push(crate::app::tab_document::DocumentTab::new_drawing(2));
        let second = app.tabs.len() - 1;
        assert_eq!(app.drawing_crs(second).0, None);
        assert_eq!(app.drawing_crs(first).0.map(|d| d.id).as_deref(), Some("EPSG:32614"));
    }

    #[test]
    fn dialog_search_select_assign_detect_and_test() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOCRS");
        assert_eq!(app.active_modal, Some(ModalKind::GeoCrs));
        // An empty drawing: nothing to suggest, nothing listed yet.
        assert!(dialog(&app).suggestions.is_empty());
        assert!(dialog(&app).results.is_empty());
        assert!(dialog(&app).regions.len() >= 8);

        // The global search puts the curated entry (alias UTM84-14N) first,
        // then the rest of the EPSG catalogue.
        let _ = app.on_geo_crs(M::Query("utm zone 14n".into()));
        let ids: Vec<&str> = dialog(&app).results.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids[0], "EPSG:32614");
        assert!(ids.contains(&"EPSG:26914"), "NAD83 / UTM zone 14N from the full catalogue");
        let _ = app.on_geo_crs(M::Select("EPSG:32614".into()));
        assert!(dialog(&app).details.iter().any(|(_, v)| v.contains("0.9996")));
        let _ = app.on_geo_crs(M::SetDrawing);
        assert_eq!(drawing_id(&app).as_deref(), Some("EPSG:32614"));
        assert!(dialog(&app).drawing_assigned);

        // UTM detection selects the zone of Boca del Río, Veracruz.
        let _ = app.on_geo_crs(M::Select("EPSG:4326".into()));
        let _ = app.on_geo_crs(M::Lon("-96.14".into()));
        let _ = app.on_geo_crs(M::Lat("19,13".into())); // decimal comma accepted
        let _ = app.on_geo_crs(M::DetectUtm);
        assert_eq!(dialog(&app).selected.as_deref(), Some("EPSG:32614"));
        assert!(dialog(&app).detect_note.as_ref().is_some_and(|n| n.ok));

        // Test transformation: drawing CRS (UTM 14N) → selected (WGS 84).
        let _ = app.on_geo_crs(M::Select("EPSG:4326".into()));
        let _ = app.on_geo_crs(M::TestX("800878.943383686".into()));
        let _ = app.on_geo_crs(M::TestY("2117674.134664664".into()));
        let result = dialog(&app).test_result.clone().unwrap();
        assert!(result.ok, "{}", result.text);
        assert!(result.text.starts_with("-96.140000000, 19.130000000"), "{}", result.text);
        let _ = app.on_geo_crs(M::TestY("abc".into()));
        assert!(!dialog(&app).test_result.as_ref().unwrap().ok);

        // The display CRS is independent of the drawing CRS.
        let _ = app.on_geo_crs(M::Select("EPSG:3857".into()));
        let _ = app.on_geo_crs(M::SetDisplay);
        assert_eq!(app.display_crs(app.active_tab).map(|d| d.id).as_deref(), Some("EPSG:3857"));
        assert_eq!(drawing_id(&app).as_deref(), Some("EPSG:32614"));
        let _ = app.on_geo_crs(M::ClearDisplay);
        assert!(app.display_crs(app.active_tab).is_none());
    }

    #[test]
    fn dialog_region_country_system_cascade() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOCRS");
        let europe = dialog(&app).regions.iter().position(|r| r == "Europa").expect("Europa");
        let _ = app.on_geo_crs(M::Group(Group::Region(europe)));
        assert!(dialog(&app).countries.iter().any(|c| c.id == "España"));
        assert!(dialog(&app).results.is_empty(), "no country chosen yet");
        let _ = app.on_geo_crs(M::CountryFilter("espa".into()));
        assert_eq!(dialog(&app).countries.len(), 1);
        let _ = app.on_geo_crs(M::Country("España".into()));
        assert!(dialog(&app).results.iter().any(|r| r.id == "EPSG:25830"));
        assert!(dialog(&app).list_title.starts_with("España"));

        // Narrow the list, then by kind.
        let _ = app.on_geo_crs(M::ListFilter("utm 30n".into()));
        assert!(dialog(&app).results.iter().all(|r| r.name.contains("30N")));
        let _ = app.on_geo_crs(M::ListFilter(String::new()));
        let _ = app.on_geo_crs(M::Kind(KindFilter::Geographic));
        let rows = dialog(&app).results.clone();
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|r| app.geo.catalog.get(&r.id).is_some_and(|d| d.is_geographic())));
        let _ = app.on_geo_crs(M::Kind(KindFilter::All));

        // Assigning a system of the full catalogue.
        let _ = app.on_geo_crs(M::Select("EPSG:25830".into()));
        assert!(dialog(&app).details.iter().any(|(_, v)| v.contains("España")));
        let _ = app.on_geo_crs(M::SetDrawing);
        assert_eq!(drawing_id(&app).as_deref(), Some("EPSG:25830"));

        // Reopened, the dialog starts on the drawing CRS's country.
        let _ = app.update(Message::CloseModal);
        let _ = app.dispatch_command("GEOCRS");
        assert_eq!(dialog(&app).group, Group::Region(europe));
        assert!(dialog(&app).country.is_some());
        assert_eq!(dialog(&app).selected.as_deref(), Some("EPSG:25830"));

        // The worldwide group.
        let _ = app.on_geo_crs(M::Group(Group::Region(0)));
        let _ = app.on_geo_crs(M::Country(regional::WORLD.into()));
        assert!(dialog(&app).results.iter().any(|r| r.id == "EPSG:3857"));
    }

    #[test]
    fn dialog_suggests_systems_for_a_drawing_without_crs() {
        let mut app = fresh();
        let i = app.active_tab;
        // A drawing in UTM 14N coordinates (Veracruz), no CRS yet.
        app.tabs[i].scene.add_entity(document::EntityType::Line(document::entities::Line::from_points(
            document::types::Vector3::new(796_000.0, 2_115_000.0, 0.0),
            document::types::Vector3::new(797_000.0, 2_116_000.0, 0.0),
        )));
        let _ = app.dispatch_command("GEOCRS");
        let d = dialog(&app);
        assert!(!d.suggestions.is_empty());
        assert_eq!(d.group, Group::Suggested);
        assert!(d.selected.is_some());
        assert!(d.results.iter().all(|r| !app.geo.catalog.get(&r.id).unwrap().is_geographic()));
        // UTM 14N is among them.
        assert!(d.suggestions.iter().any(|r| r.name.contains("UTM zone 14N")));
    }

    #[test]
    fn dialog_custom_crs_add_and_remove() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOCRS");
        let _ = app.on_geo_crs(M::CustomName("Obra".into()));
        let _ = app.on_geo_crs(M::CustomProj("+proj=nonsense".into()));
        let _ = app.on_geo_crs(M::AddCustom);
        assert!(!dialog(&app).custom_note.as_ref().unwrap().ok);
        assert!(app.geo.catalog.custom().is_empty());

        let _ = app.on_geo_crs(M::CustomProj(
            "+proj=tmerc +lat_0=19 +lon_0=-96.14 +k=1 +x_0=1000 +y_0=1000 +ellps=WGS84 +units=m +no_defs".into(),
        ));
        let _ = app.on_geo_crs(M::AddCustom);
        assert!(dialog(&app).custom_note.as_ref().unwrap().ok, "{:?}", dialog(&app).custom_note);
        assert_eq!(dialog(&app).selected.as_deref(), Some("USER:Obra"));
        assert!(dialog(&app).selected_is_custom);
        let _ = app.on_geo_crs(M::SetDrawing);
        assert_eq!(drawing_id(&app).as_deref(), Some("USER:Obra"));

        let _ = app.on_geo_crs(M::RemoveCustom);
        assert!(app.geo.catalog.custom().is_empty());
    }
}
