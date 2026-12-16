//! Spatial tools on a georeferenced drawing.
//!
//! | Command | Effect |
//! |---|---|
//! | `GEOIMAGE <file> [CRS id] [FORCE]` | inserts a georeferenced raster (GeoTIFF tags or world file) at its place, moved into the drawing CRS when it declares another one |
//! | `GEOGRID [UTM|LL] [interval]` / `GEOGRID ERASE` | coordinate grid (projected E/N or geographic graticule) with labels, as drawing objects that plot |
//! | `GEODIST` | grid and ellipsoid distance, azimuth and scale factor between two picked points |
//! | `GEOAREA` | grid and ellipsoid area and perimeter of a picked polygon |
//! | `GEOINFO` (no point) | geographic coordinates of picked points |
//!
//! The status bar shows the cursor's longitude / latitude next to the CRS.

use super::{Message, OpenCADStudio};
use crate::command::{CadCommand, CmdResult};
use crate::scene::model::wire_model::WireModel;
use document::types::Vector3;
use document::EntityType;
use glam::DVec3;
use iced::Task;
use ocs_geo::crs::{utm_zone, CrsDef, Transformer};
use ocs_geo::geodesy;
use ocs_geo::georef::reprojection_affine;
use ocs_geo::tiles::Extent;

inventory::submit!(crate::command::CommandRegistration {
    names: &["GEOIMAGE", "GEOGRID", "GEODIST", "GEOAREA"]
});

/// XDATA application marking the objects GEOGRID draws (to replace them).
pub(crate) const GRID_APP: &str = "OCS_GEOGRID";
pub(crate) const GRID_LAYER: &str = "GEO-GRID";
pub(crate) const RASTER_LAYER: &str = "GIS-RASTER";

/// `19.13°` → `19°07'48.0"N`.
fn dms(v: f64, pos: char, neg: char, decimals: usize) -> String {
    let h = if v < 0.0 { neg } else { pos };
    let mut a = v.abs();
    // Round first so 59.99" does not print as 60".
    let scale = 10f64.powi(decimals as i32);
    a = (a * 3600.0 * scale).round() / (3600.0 * scale);
    let d = a.floor();
    let m = ((a - d) * 60.0 + 1e-9).floor();
    let s = ((a - d) * 60.0 - m) * 60.0;
    format!("{d:.0}°{m:02.0}'{s:0w$.p$}\"{h}", w = if decimals > 0 { decimals + 3 } else { 2 }, p = decimals)
}

fn azimuth_dms(az: f64) -> String {
    let a = az.rem_euclid(360.0);
    let d = a.floor();
    let m = ((a - d) * 60.0).floor();
    let s = ((a - d) * 60.0 - m) * 60.0;
    format!("{d:.0}°{m:02.0}'{s:04.1}\"")
}

/// A "nice" step (1, 2, 5 × 10ⁿ) giving about `lines` lines over `span`.
fn nice_step(span: f64, lines: f64) -> f64 {
    let raw = (span / lines).max(1e-9);
    let p = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * p).find(|s| *s >= raw).unwrap_or(10.0 * p)
}

/// A graticule step in degrees: whole degrees, minutes or seconds.
fn nice_degrees(span: f64, lines: f64) -> f64 {
    const STEPS: &[f64] = &[
        30.0, 15.0, 10.0, 5.0, 2.0, 1.0,
        30.0 / 60.0, 15.0 / 60.0, 10.0 / 60.0, 5.0 / 60.0, 2.0 / 60.0, 1.0 / 60.0,
        30.0 / 3600.0, 15.0 / 3600.0, 10.0 / 3600.0, 5.0 / 3600.0, 2.0 / 3600.0, 1.0 / 3600.0,
    ];
    STEPS.iter().copied().find(|s| span / s >= lines).unwrap_or(1.0 / 3600.0)
}

/// `1'`, `30"`, `0.5` → degrees.
fn parse_degrees(s: &str) -> Option<f64> {
    let s = s.trim();
    let (num, div) = if let Some(n) = s.strip_suffix('\'') {
        (n, 60.0)
    } else if let Some(n) = s.strip_suffix('"') {
        (n, 3600.0)
    } else {
        (s.strip_suffix('°').unwrap_or(s), 1.0)
    };
    num.replace(',', ".").parse::<f64>().ok().filter(|v| *v > 0.0).map(|v| v / div)
}

/// Geospatial commands that read their arguments from the command line
/// themselves, so the command driver hands them the whole line instead of
/// starting the bare verb first.
pub(crate) fn takes_inline_arguments(verb: &str) -> bool {
    const VERBS: &[&str] = &[
        "GEOCRS", "GEOMAP", "GEOZOOM", "GEOCACHE", "GEOREF", "GEOINFO", "GEOIMPORT", "GEOATTR", "GEOEXPORT", "GEOIMAGE", "GEOGRID",
        "GEOLAYERS", "GEOLOCATE", "GEOSURFACE",
    ];
    VERBS.iter().any(|v| v.eq_ignore_ascii_case(verb))
}

// ── Interactive commands ────────────────────────────────────────────────

/// Drawing CRS → WGS 84, and whether drawing units are metres on a projection.
struct GeoContext {
    to_ll: Transformer,
    crs_id: String,
    projected: bool,
}

fn rubber(points: &[DVec3], cursor: Option<DVec3>, close: bool) -> Option<WireModel> {
    let mut pts: Vec<[f64; 3]> = points.iter().map(|p| p.to_array()).collect();
    if let Some(c) = cursor {
        pts.push(c.to_array());
    }
    if close && pts.len() > 2 {
        pts.push(pts[0]);
    }
    (pts.len() >= 2).then(|| WireModel::solid_f64("geo_measure".into(), pts, WireModel::CYAN, false))
}

pub(crate) struct GeoDistCommand {
    ctx: GeoContext,
    first: Option<DVec3>,
}

impl GeoDistCommand {
    fn report(&self, a: DVec3, b: DVec3) -> Result<String, String> {
        let (lon1, lat1) = self.ctx.to_ll.transform(a.x, a.y).map_err(|e| e.to_string())?;
        let (lon2, lat2) = self.ctx.to_ll.transform(b.x, b.y).map_err(|e| e.to_string())?;
        let g = geodesy::inverse(lon1, lat1, lon2, lat2).map_err(|e| e.to_string())?;
        let mut msg = crate::tr!(
            "geo-tools",
            "dist-ellipsoid",
            distance = format!("{:.4}", g.distance),
            azimuth = azimuth_dms(g.azimuth1)
        )
        .to_string();
        if self.ctx.projected {
            let grid = (b - a).truncate().length();
            let scale = if g.distance > 0.0 { grid / g.distance } else { 1.0 };
            msg = format!(
                "{}\n{}",
                crate::tr!("geo-tools", "dist-grid", distance = format!("{grid:.4}"), crs = self.ctx.crs_id.clone()),
                crate::tr!("geo-tools", "dist-scale", scale = format!("{scale:.8}"), ppm = format!("{:+.1}", (scale - 1.0) * 1e6))
            ) + "\n" + &msg;
        }
        Ok(msg)
    }
}

impl CadCommand for GeoDistCommand {
    fn name(&self) -> &'static str {
        "GEODIST"
    }
    fn prompt(&self) -> String {
        if self.first.is_none() {
            crate::tr!("geo-tools", "pick-first").to_string()
        } else {
            crate::tr!("geo-tools", "pick-second").to_string()
        }
    }
    fn on_point(&mut self, pt: DVec3) -> CmdResult {
        match self.first {
            None => {
                self.first = Some(pt);
                CmdResult::NeedPoint
            }
            Some(a) => match self.report(a, pt) {
                Ok(m) => CmdResult::Measurement(m),
                Err(e) => CmdResult::ReportError(e),
            },
        }
    }
    fn on_enter(&mut self) -> CmdResult {
        CmdResult::Cancel
    }
    fn on_mouse_move(&mut self, pt: DVec3) -> Option<WireModel> {
        rubber(&[self.first?], Some(pt), false)
    }
}

pub(crate) struct GeoAreaCommand {
    ctx: GeoContext,
    points: Vec<DVec3>,
}

impl GeoAreaCommand {
    fn report(&self) -> Result<String, String> {
        let ll: Vec<(f64, f64)> = self
            .points
            .iter()
            .map(|p| self.ctx.to_ll.transform(p.x, p.y))
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        let area = geodesy::polygon_area(&ll).map_err(|e| e.to_string())?;
        let mut perimeter = 0.0;
        for k in 0..ll.len() {
            let (a, b) = (ll[k], ll[(k + 1) % ll.len()]);
            perimeter += geodesy::inverse(a.0, a.1, b.0, b.1).map_err(|e| e.to_string())?.distance;
        }
        let mut msg = crate::tr!(
            "geo-tools",
            "area-ellipsoid",
            area = format!("{area:.2}"),
            ha = format!("{:.4}", area / 10_000.0),
            perimeter = format!("{perimeter:.3}")
        )
        .to_string();
        if self.ctx.projected {
            let pts: Vec<(f64, f64)> = self.points.iter().map(|p| (p.x, p.y)).collect();
            let grid = geodesy::planar_area(&pts).abs();
            let gp: f64 = (0..pts.len())
                .map(|k| {
                    let (a, b) = (pts[k], pts[(k + 1) % pts.len()]);
                    (b.0 - a.0).hypot(b.1 - a.1)
                })
                .sum();
            msg = crate::tr!(
                "geo-tools",
                "area-grid",
                area = format!("{grid:.2}"),
                perimeter = format!("{gp:.3}"),
                crs = self.ctx.crs_id.clone()
            )
            .to_string()
                + "\n"
                + &msg;
        }
        Ok(msg)
    }
}

impl CadCommand for GeoAreaCommand {
    fn name(&self) -> &'static str {
        "GEOAREA"
    }
    fn prompt(&self) -> String {
        if self.points.len() < 3 {
            crate::tr!("geo-tools", "pick-vertex").to_string()
        } else {
            crate::tr!("geo-tools", "pick-vertex-or-enter").to_string()
        }
    }
    fn on_point(&mut self, pt: DVec3) -> CmdResult {
        self.points.push(pt);
        CmdResult::NeedPoint
    }
    fn on_enter(&mut self) -> CmdResult {
        if self.points.len() < 3 {
            return CmdResult::Cancel;
        }
        match self.report() {
            Ok(m) => CmdResult::Measurement(m),
            Err(e) => CmdResult::ReportError(e),
        }
    }
    fn on_mouse_move(&mut self, pt: DVec3) -> Option<WireModel> {
        if self.points.is_empty() {
            return None;
        }
        rubber(&self.points, Some(pt), true)
    }
}

pub(crate) struct GeoInfoCommand {
    ctx: GeoContext,
}

impl CadCommand for GeoInfoCommand {
    fn name(&self) -> &'static str {
        "GEOINFO"
    }
    fn prompt(&self) -> String {
        crate::tr!("geo-tools", "pick-info").to_string()
    }
    fn on_point(&mut self, pt: DVec3) -> CmdResult {
        match self.ctx.to_ll.transform(pt.x, pt.y) {
            Ok((lon, lat)) => {
                let mut m = crate::tr!(
                    "geo-tools",
                    "info-point",
                    x = format!("{:.4}", pt.x),
                    y = format!("{:.4}", pt.y),
                    lon = format!("{lon:.8}"),
                    lat = format!("{lat:.8}"),
                    dms = format!("{} {}", dms(lat, 'N', 'S', 3), dms(lon, 'E', 'W', 3))
                )
                .to_string();
                if let Ok(z) = utm_zone(lon, lat) {
                    m += &format!("  UTM {}", z.label());
                }
                CmdResult::ReportMeasurement(m)
            }
            Err(e) => CmdResult::ReportError(e.to_string()),
        }
    }
    fn on_enter(&mut self) -> CmdResult {
        CmdResult::Cancel
    }
}

impl OpenCADStudio {
    fn geo_context(&mut self, i: usize) -> Option<GeoContext> {
        let Some(native) = self.drawing_crs(i).0 else {
            self.command_line.push_error(&crate::tr!("geo-ref", "need-crs"));
            return None;
        };
        let wgs84 = self.geo.catalog.by_epsg(4326)?;
        match Transformer::new(&native, &wgs84) {
            Ok(to_ll) => Some(GeoContext {
                to_ll,
                projected: !native.is_geographic(),
                crs_id: native.id,
            }),
            Err(e) => {
                self.command_line.push_error(&e.to_string());
                None
            }
        }
    }

    fn start_geo_command(&mut self, i: usize, cmd: Box<dyn CadCommand>) {
        self.command_line.push_info(&cmd.prompt());
        self.tabs[i].active_cmd = Some(cmd);
    }

    /// `GEOINFO` without a point: pick points interactively.
    pub(in crate::app) fn start_geo_info(&mut self, i: usize) {
        if let Some(ctx) = self.geo_context(i) {
            self.start_geo_command(i, Box::new(GeoInfoCommand { ctx }));
        }
    }

    pub(in crate::app) fn dispatch_geo_tools(&mut self, cmd: &str, i: usize) -> Option<Task<Message>> {
        let cmd = cmd.trim();
        let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        let args = super::geo_gis::words(rest);
        match verb.to_ascii_uppercase().as_str() {
            "GEODIST" => {
                if let Some(ctx) = self.geo_context(i) {
                    self.start_geo_command(i, Box::new(GeoDistCommand { ctx, first: None }));
                }
            }
            "GEOAREA" => {
                if let Some(ctx) = self.geo_context(i) {
                    self.start_geo_command(i, Box::new(GeoAreaCommand { ctx, points: Vec::new() }));
                }
            }
            "GEOIMAGE" if args.is_empty() => return Some(self.geo_file_picker(crate::ui::geo_types::GeoFileKind::Image)),
            "GEOIMAGE" => self.geo_image(i, &args),
            "GEOGRID" => self.geo_grid(i, &args),
            _ => return None,
        }
        Some(self.finish_dispatch(cmd))
    }

    // ── Status bar ──────────────────────────────────────────────────────

    /// The CRS pill text with the cursor's latitude / longitude appended,
    /// and the elevation of the surface under the cursor (GEOSURFACE).
    pub(in crate::app) fn geo_status_with_cursor(&self, i: usize, cursor: DVec3) -> Option<(String, String)> {
        let surface = self.surface_status(i, cursor);
        let Some((label, tip)) = self.geo_status_with_lonlat(i, cursor) else {
            return surface.map(|s| (s, crate::tr!("geo-surface", "status-tip")));
        };
        Some(match surface {
            Some(s) => (format!("{label}  {s}"), tip),
            None => (label, tip),
        })
    }

    fn geo_status_with_lonlat(&self, i: usize, cursor: DVec3) -> Option<(String, String)> {
        let (label, tip) = self.geo_status_label(i)?;
        let native = self.drawing_crs(i).0?;
        let mut cache = self.geo.cursor_ll.borrow_mut();
        if cache.as_ref().is_none_or(|(id, _)| *id != native.id) {
            let wgs84 = self.geo.catalog.by_epsg(4326)?;
            *cache = Transformer::new(&native, &wgs84).ok().map(|t| (native.id.clone(), t));
        }
        let (_, t) = cache.as_ref()?;
        match t.transform(cursor.x, cursor.y) {
            Ok((lon, lat)) if lat.abs() <= 90.0 && cursor.is_finite() => Some((
                format!("{label}  {:.6}°{} {:.6}°{}", lat.abs(), if lat < 0.0 { 'S' } else { 'N' }, lon.abs(), if lon < 0.0 { 'W' } else { 'E' }),
                tip,
            )),
            _ => Some((label, tip)),
        }
    }

    // ── GEOIMAGE ────────────────────────────────────────────────────────

    fn geo_image(&mut self, i: usize, args: &[String]) {
        let Some(path) = args.first() else {
            self.command_line.push_info(&crate::tr!("geo-tools", "image-usage"));
            return;
        };
        let force = args.iter().any(|a| a.eq_ignore_ascii_case("FORCE"));
        let explicit = args.windows(2).find(|w| w[0].eq_ignore_ascii_case("CRS")).map(|w| w[1].clone());
        let Some(georef) = crate::io::georef::find(path) else {
            self.command_line.push_error(&crate::tr!("geo-tools", "image-no-georef"));
            return;
        };
        let (w, h) = match crate::io::image_file_size(std::path::PathBuf::from(path)) {
            Ok((_, w, h)) => (w, h),
            Err(e) => {
                self.command_line.push_error(&crate::tr!("geo-gis", "read-failed", error = e.to_string()));
                return;
            }
        };
        let source: Option<CrsDef> = match explicit {
            Some(id) => match self.geo.catalog.get(&id) {
                Some(d) => Some(d),
                None => {
                    self.command_line.push_error(&crate::tr!("geo-ref", "unknown-crs", id = id));
                    return;
                }
            },
            None => crate::io::georef::source_crs(path).resolve(&self.geo.catalog),
        };
        let (mut corner, mut u, mut v) = georef.placement(h);
        let target = match self.drawing_crs(i).0 {
            Some(t) => Some(t),
            None => {
                let adopt = match &source {
                    Some(s) if !s.is_geographic() => Some(s.clone()),
                    Some(_) => {
                        let c = corner + u * (w as f64 / 2.0) + v * (h as f64 / 2.0);
                        utm_zone(c.x, c.y).ok().map(|z| z.crs_def())
                    }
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
                // Raster pixels cannot be warped here (no GDAL), but a raster
                // carries independent u / v pixel vectors: the image takes
                // the affine map that best fits the reprojection over it,
                // which is exact enough only to within half a pixel.
                let far = corner + u * w as f64 + v * h as f64;
                let area = Extent::new(corner.x.min(far.x), corner.y.min(far.y), corner.x.max(far.x), corner.y.max(far.y));
                let fit = match Transformer::new(s, t).and_then(|tr| reprojection_affine(&tr, &area, 6)) {
                    Ok(f) => f,
                    Err(e) => {
                        self.command_line.push_error(&e.to_string());
                        return;
                    }
                };
                let map = |d: DVec3| {
                    let (x, y) = fit.affine.apply_vector((d.x, d.y));
                    DVec3::new(x, y, 0.0)
                };
                let (nu, nv) = (map(u), map(v));
                let pixel = nu.length().min(nv.length());
                if fit.max_residual > pixel / 2.0 && !force {
                    self.command_line.push_error(&crate::tr!(
                        "geo-tools",
                        "image-refused",
                        residual = format!("{:.3}", fit.max_residual),
                        pixel = format!("{pixel:.3}")
                    ));
                    return;
                }
                let c = fit.affine.apply((corner.x, corner.y));
                corner = DVec3::new(c.0, c.1, 0.0);
                u = nu;
                v = nv;
                self.command_line.push_info(&crate::tr!(
                    "geo-tools",
                    "image-reprojected",
                    from = s.id.clone(),
                    to = t.id.clone(),
                    residual = format!("{:.3}", fit.max_residual)
                ));
            }
            (None, _) => self.command_line.push_info(&crate::tr!("geo-gis", "crs-assumed")),
            _ => {}
        }
        let mut img = document::entities::RasterImage::new(
            path,
            Vector3::new(corner.x, corner.y, corner.z),
            w as f64,
            h as f64,
        );
        img.u_vector = Vector3::new(u.x, u.y, u.z);
        img.v_vector = Vector3::new(v.x, v.y, v.z);
        img.flags = document::entities::ImageDisplayFlags::SHOW_IMAGE
            | document::entities::ImageDisplayFlags::SHOW_NOT_ALIGNED
            | document::entities::ImageDisplayFlags::USE_CLIPPING_BOUNDARY;
        img.common.layer = RASTER_LAYER.into();
        let was_empty = self.tabs[i].scene.model_space_extents().is_none();
        self.push_undo_snapshot(i, "GEOIMAGE");
        if self.tabs[i].scene.session.document.layers.get(RASTER_LAYER).is_none() {
            let _ = self.tabs[i].scene.session.document.layers.add(document::tables::Layer::new(RASTER_LAYER));
        }
        self.tabs[i].scene.add_entity(EntityType::RasterImage(img));
        self.tabs[i].dirty = true;
        if was_empty {
            self.tabs[i].scene.fit_all();
        }
        self.command_line.push_info(&crate::tr!(
            "geo-tools",
            "image-done",
            width = w.to_string(),
            height = h.to_string(),
            pixel = format!("{:.4}", u.length()),
            layer = RASTER_LAYER
        ));
    }

    // ── GEOGRID ─────────────────────────────────────────────────────────

    fn grid_handles(&self, i: usize) -> Vec<document::Handle> {
        self.tabs[i]
            .scene
            .session.document
            .entities()
            .filter(|e| e.common().extended_data.get_record(GRID_APP).is_some())
            .map(|e| e.common().handle)
            .collect()
    }

    fn geo_grid(&mut self, i: usize, args: &[String]) {
        let mode = args.first().map(|a| a.to_ascii_uppercase());
        let old = self.grid_handles(i);
        if mode.as_deref() == Some("ERASE") {
            if !old.is_empty() {
                self.push_undo_snapshot(i, "GEOGRID");
                self.tabs[i].scene.erase_entities_exact(&old);
                self.tabs[i].dirty = true;
            }
            self.command_line
                .push_info(&crate::tr!("geo-tools", "grid-erased", count = old.len().to_string()));
            return;
        }
        let Some(native) = self.drawing_crs(i).0 else {
            self.command_line.push_error(&crate::tr!("geo-ref", "need-crs"));
            return;
        };
        let geographic = match mode.as_deref() {
            Some("LL") => true,
            Some("UTM") => false,
            _ => native.is_geographic(),
        };
        let interval_arg = args.iter().find(|a| !matches!(a.to_ascii_uppercase().as_str(), "LL" | "UTM"));
        // The previous grid goes first (same undo step), so the new one is
        // fitted to the drawing and not to the old grid and its labels.
        self.push_undo_snapshot(i, "GEOGRID");
        if !old.is_empty() {
            self.tabs[i].scene.erase_entities_exact(&old);
            self.tabs[i].dirty = true;
        }
        let Some((lo, hi)) = self.tabs[i].scene.model_space_extents() else {
            self.command_line.push_error(&crate::tr!("geo-tools", "grid-empty"));
            return;
        };
        let (lo, hi) = (lo.as_dvec3(), hi.as_dvec3());
        let grid_crs = if geographic {
            self.geo.catalog.by_epsg(4326)
        } else if native.is_geographic() {
            utm_zone((lo.x + hi.x) / 2.0, (lo.y + hi.y) / 2.0).ok().map(|z| z.crs_def())
        } else {
            Some(native.clone())
        };
        let Some(grid_crs) = grid_crs else {
            return;
        };
        let (to_grid, from_grid) = match (Transformer::new(&native, &grid_crs), Transformer::new(&grid_crs, &native)) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => {
                self.command_line.push_error(&e.to_string());
                return;
            }
        };
        // Bounds in grid coordinates from samples along the extent edges.
        let mut gb = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for k in 0..=16 {
            let t = k as f64 / 16.0;
            for (x, y) in [
                (lo.x + t * (hi.x - lo.x), lo.y),
                (lo.x + t * (hi.x - lo.x), hi.y),
                (lo.x, lo.y + t * (hi.y - lo.y)),
                (hi.x, lo.y + t * (hi.y - lo.y)),
            ] {
                if let Ok((gx, gy)) = to_grid.transform(x, y) {
                    gb = [gb[0].min(gx), gb[1].min(gy), gb[2].max(gx), gb[3].max(gy)];
                }
            }
        }
        let span = (gb[2] - gb[0]).max(gb[3] - gb[1]);
        let step = match interval_arg {
            Some(a) if geographic => parse_degrees(a),
            Some(a) => a.replace(',', ".").parse::<f64>().ok().filter(|v| *v > 0.0),
            None if geographic => Some(nice_degrees(span, 4.0)),
            None => Some(nice_step(span, 6.0)),
        };
        let Some(step) = step else {
            self.command_line.push_error(&crate::tr!("geo-tools", "grid-usage"));
            return;
        };
        if span / step > 400.0 {
            self.command_line.push_error(&crate::tr!("geo-tools", "grid-too-dense"));
            return;
        }
        let text_h = ((hi.x - lo.x).max(hi.y - lo.y) / 90.0).max(1e-6);
        let first = |a: f64| (a / step).ceil() * step;
        let mut lines: Vec<(Vec<[f64; 3]>, String, bool)> = Vec::new(); // (points, label, vertical)
        let label = |value: f64, vertical: bool| -> String {
            if geographic {
                if vertical {
                    dms(value, 'E', 'W', 0)
                } else {
                    dms(value, 'N', 'S', 0)
                }
            } else {
                let v = if step >= 1.0 { format!("{value:.0}") } else { format!("{value:.3}") };
                format!("{v} {}", if vertical { 'E' } else { 'N' })
            }
        };
        let densify = 32;
        let mut x = first(gb[0]);
        while x <= gb[2] + 1e-9 {
            let pts: Vec<[f64; 3]> = (0..=densify)
                .filter_map(|k| {
                    let y = gb[1] + (gb[3] - gb[1]) * k as f64 / densify as f64;
                    from_grid.transform(x, y).ok().map(|(a, b)| [a, b, 0.0])
                })
                .collect();
            lines.push((pts, label(x, true), true));
            x += step;
        }
        let mut y = first(gb[1]);
        while y <= gb[3] + 1e-9 {
            let pts: Vec<[f64; 3]> = (0..=densify)
                .filter_map(|k| {
                    let x = gb[0] + (gb[2] - gb[0]) * k as f64 / densify as f64;
                    from_grid.transform(x, y).ok().map(|(a, b)| [a, b, 0.0])
                })
                .collect();
            lines.push((pts, label(y, false), false));
            y += step;
        }

        let scene = &mut self.tabs[i].scene;
        let doc = &mut scene.session.document;
        if doc.layers.get(GRID_LAYER).is_none() {
            let _ = doc.layers.add(document::tables::Layer::with_color(GRID_LAYER, document::types::Color::from_index(8)));
        }
        if !doc.app_ids.contains(GRID_APP) {
            let mut a = document::tables::AppId::new(GRID_APP);
            a.handle = doc.allocate_handle();
            let _ = doc.app_ids.add(a);
        }
        let mark = |e: &mut EntityType| {
            let c = e.common_mut();
            c.layer = GRID_LAYER.into();
            let mut rec = document::xdata::ExtendedDataRecord::new(GRID_APP);
            rec.add_value(document::xdata::XDataValue::String(if geographic { "LL".into() } else { grid_crs.id.clone() }));
            c.extended_data.add_record(rec);
        };
        let mut entities = Vec::new();
        let count = lines.len();
        for (pts, text, vertical) in lines {
            if pts.len() < 2 {
                continue;
            }
            let mut pl = if pts.len() == 2 || !geographic && grid_crs.id == native.id {
                let (a, b) = (pts[0], pts[pts.len() - 1]);
                document::entities::LwPolyline::from_points(vec![
                    document::types::Vector2::new(a[0], a[1]),
                    document::types::Vector2::new(b[0], b[1]),
                ])
            } else {
                document::entities::LwPolyline::from_points(pts.iter().map(|p| document::types::Vector2::new(p[0], p[1])).collect())
            };
            pl.is_closed = false;
            let mut e = EntityType::LwPolyline(pl);
            mark(&mut e);
            entities.push(e);
            // Label at the line's start (bottom or left edge), outside the extent.
            let p = pts[0];
            let (pos, rotation) = if vertical {
                (Vector3::new(p[0] + text_h * 0.3, p[1] - text_h * 1.5, 0.0), std::f64::consts::FRAC_PI_2)
            } else {
                (Vector3::new(p[0] - text_h * 0.5, p[1] + text_h * 0.3, 0.0), 0.0)
            };
            let mut t = document::entities::Text::with_value(text, pos).with_height(text_h);
            t.rotation = rotation;
            // Right-aligned: the label ends at the grid line's end.
            t.horizontal_alignment = document::entities::TextHorizontalAlignment::Right;
            t.alignment_point = Some(pos);
            let mut e = EntityType::Text(t);
            mark(&mut e);
            entities.push(e);
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = scene.add_entities(entities);
        #[cfg(target_arch = "wasm32")]
        for e in entities {
            let _ = scene.add_entity(e);
        }
        self.tabs[i].dirty = true;
        let interval = if geographic { dms(step, ' ', ' ', 1).trim().to_string() } else { format!("{step}") };
        self.command_line.push_info(&crate::tr!(
            "geo-tools",
            "grid-done",
            count = count.to_string(),
            crs = if geographic { "WGS 84".to_string() } else { grid_crs.id.clone() },
            interval = interval,
            layer = GRID_LAYER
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

    fn add_line(app: &mut OpenCADStudio, a: (f64, f64), b: (f64, f64)) {
        let i = app.active_tab;
        app.tabs[i].scene.add_entity(EntityType::Line(document::entities::Line::from_points(
            Vector3::new(a.0, a.1, 0.0),
            Vector3::new(b.0, b.1, 0.0),
        )));
    }

    /// A number in a localized message (Fluent wraps arguments in isolation marks).
    fn num(w: &str) -> Option<f64> {
        w.trim_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != '-').parse().ok()
    }

    fn ctx(app: &OpenCADStudio, crs: &str) -> GeoContext {
        let native = app.geo.catalog.get(crs).unwrap();
        GeoContext {
            to_ll: Transformer::new(&native, &app.geo.catalog.by_epsg(4326).unwrap()).unwrap(),
            projected: !native.is_geographic(),
            crs_id: native.id,
        }
    }

    #[test]
    fn formatting_and_steps() {
        assert_eq!(dms(19.13, 'N', 'S', 1), "19°07'48.0\"N");
        assert_eq!(dms(-96.0 - 59.0 / 60.0 - 59.99 / 3600.0, 'E', 'W', 0), "97°00'00\"W");
        assert_eq!(nice_step(1234.0, 6.0), 500.0);
        assert_eq!(nice_step(80.0, 6.0), 20.0);
        assert_eq!(nice_degrees(0.02, 4.0), 15.0 / 3600.0);
        assert_eq!(parse_degrees("1'"), Some(1.0 / 60.0));
        assert_eq!(parse_degrees("30\""), Some(30.0 / 3600.0));
        assert_eq!(parse_degrees("0,5"), Some(0.5));
        assert_eq!(parse_degrees("x"), None);
    }

    #[test]
    fn geodist_reports_grid_ellipsoid_and_scale_factor() {
        let app = fresh();
        // 1 km east along the 14N grid, 300 km from the central meridian:
        // k ≈ k0·(1 + x²/2R²) = 0.9996 × 1.0011 ≈ 1.00072.
        let mut c = GeoDistCommand { ctx: ctx(&app, "EPSG:32614"), first: None };
        assert!(matches!(c.on_point(DVec3::new(800_000.0, 2_117_000.0, 0.0)), CmdResult::NeedPoint));
        let CmdResult::Measurement(m) = c.on_point(DVec3::new(801_000.0, 2_117_000.0, 0.0)) else {
            panic!("no measurement")
        };
        assert!(m.contains("1000.0000"), "{m}");
        // Ellipsoid distance = grid / k.
        let line = m.lines().find(|l| l.contains("WGS 84")).unwrap_or_else(|| panic!("{m}"));
        let d: f64 = line.split_whitespace().find_map(|w| num(w).filter(|v| *v > 900.0)).unwrap();
        let k = 0.9996 * (1.0 + 300_000f64.powi(2) / (2.0 * 6_378_137f64.powi(2)));
        assert!((1000.0 / d - k).abs() < 2e-5, "k = {} vs {k} ({m})", 1000.0 / d);
        // Grid north and true north differ by the convergence (~0.94° here).
        assert!(m.contains("90°56'"), "{m}");
    }

    #[test]
    fn geoarea_of_a_utm_hectare() {
        let app = fresh();
        let mut c = GeoAreaCommand { ctx: ctx(&app, "EPSG:32614"), points: Vec::new() };
        for (x, y) in [(800_000.0, 2_117_000.0), (800_100.0, 2_117_000.0), (800_100.0, 2_117_100.0), (800_000.0, 2_117_100.0)] {
            assert!(matches!(c.on_point(DVec3::new(x, y, 0.0)), CmdResult::NeedPoint));
        }
        let CmdResult::Measurement(m) = c.on_enter() else { panic!() };
        assert!(m.contains("10000.00"), "grid area: {m}");
        // Ellipsoid area = grid / k² (k ≈ 1.00072).
        let line = m.lines().find(|l| l.contains("WGS 84")).unwrap();
        let a: f64 = line.split_whitespace().find_map(|w| num(w).filter(|v| *v > 9000.0)).unwrap();
        let k = 0.9996 * (1.0 + 300_050f64.powi(2) / (2.0 * 6_378_137f64.powi(2)));
        assert!((10_000.0 / a - k * k).abs() < 5e-5, "{a} ({m})");
        // Fewer than three points: nothing to measure.
        let mut short = GeoAreaCommand { ctx: ctx(&app, "EPSG:32614"), points: vec![DVec3::ZERO] };
        assert!(matches!(short.on_enter(), CmdResult::Cancel));
    }

    #[test]
    fn geodist_needs_a_crs_and_starts_interactively() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEODIST");
        assert!(app.tabs[app.active_tab].active_cmd.is_none());
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEODIST");
        assert_eq!(app.tabs[app.active_tab].active_cmd.as_ref().map(|c| c.name()), Some("GEODIST"));
    }

    #[test]
    fn utm_grid_and_graticule_replace_each_other_and_erase() {
        let mut app = fresh();
        let i = app.active_tab;
        add_line(&mut app, (800_000.0, 2_117_000.0), (801_000.0, 2_118_000.0));
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEOGRID UTM 200");
        assert_eq!(app.command_line.history_plain_text().matches("grid lines").count(), 1, "{}", app.command_line.history_plain_text());
        let grid = app.grid_handles(i);
        // 6 eastings + 6 northings, each a line and a label.
        assert_eq!(grid.len(), 24, "{}", app.command_line.history_plain_text());
        let texts: Vec<String> = app.tabs[i]
            .scene
            .session.document
            .entities()
            .filter_map(|e| match e {
                EntityType::Text(t) => Some(t.value.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"800200 E".to_string()) && texts.contains(&"2117400 N".to_string()), "{texts:?}");

        // A graticule replaces it; lines in UTM are curves (many vertices).
        let _ = app.dispatch_command("GEOGRID LL 30\"");
        let grid2 = app.grid_handles(i);
        assert!(!grid2.is_empty() && grid2.iter().all(|h| !grid.contains(h)), "{grid:?} {grid2:?} {}", app.command_line.history_plain_text());
        let curved = app.tabs[i].scene.session.document.entities().any(|e| matches!(e, EntityType::LwPolyline(p) if p.vertices.len() > 2 && p.common.layer == GRID_LAYER));
        assert!(curved);
        assert!(app.command_line.history_plain_text().contains("WGS 84"));

        let _ = app.dispatch_command("GEOGRID ERASE");
        assert!(app.grid_handles(i).is_empty());
        let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
        assert_eq!(app.grid_handles(i).len(), grid2.len(), "erase undone");
    }

    #[test]
    fn the_command_line_hands_geo_commands_their_whole_line() {
        let mut app = fresh();
        let i = app.active_tab;
        add_line(&mut app, (800_000.0, 2_117_000.0), (801_000.0, 2_118_000.0));
        // As typed on the command line (and sent by automation `run`).
        let _ = app.run_one_command_line("GEOCRS 32614");
        let _ = app.run_one_command_line("GEOCRS ?");
        assert!(app.active_modal.is_none(), "the bare GEOCRS dialog must not open");
        let _ = app.run_one_command_line("GEOGRID UTM 200");
        let h = app.command_line.history_plain_text();
        assert_eq!(h.matches("grid lines").count(), 1, "{h}");
        assert_eq!(app.grid_handles(i).len(), 24);
    }

    #[test]
    fn status_bar_shows_cursor_latitude_longitude() {
        let mut app = fresh();
        let i = app.active_tab;
        assert!(app.geo_status_with_cursor(i, DVec3::ZERO).is_none());
        let _ = app.dispatch_command("GEOCRS 32614");
        let (label, _) = app.geo_status_with_cursor(i, DVec3::new(800_878.943, 2_117_674.135, 0.0)).unwrap();
        assert!(label.starts_with("EPSG:32614") && label.contains("19.130000°N 96.140000°W"), "{label}");
    }

    #[test]
    fn geoimage_moves_a_raster_between_utm_zones_or_refuses() {
        let dir = std::env::temp_dir().join(format!("ocs_geoimage_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A 4×4 px PNG with 0.5 m pixels in zone 15N, near the 14N boundary.
        let png = dir.join("orto.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 200, 30, 255])).save(&png).unwrap();
        std::fs::write(dir.join("orto.pgw"), "0.5\n0\n0\n-0.5\n173930.25\n2117499.75\n").unwrap();
        std::fs::write(dir.join("orto.prj"), r#"PROJCS["WGS_1984_UTM_Zone_15N",GEOGCS["GCS_WGS_1984"]]"#).unwrap();

        let mut app = fresh();
        let i = app.active_tab;
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command(&format!("GEOIMAGE \"{}\"", png.display()));
        let img = app.tabs[i]
            .scene
            .session.document
            .entities()
            .find_map(|e| match e {
                EntityType::RasterImage(r) => Some(r.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{}", app.command_line.history_plain_text()));
        // The lower-left corner, carried into 14N exactly by PROJ.
        let t = Transformer::from_ids(&app.geo.catalog, "EPSG:32615", "EPSG:32614").unwrap();
        let (ex, ey) = t.transform(173_930.0, 2_117_498.0).unwrap();
        assert!((img.insertion_point.x - ex).abs() < 0.01 && (img.insertion_point.y - ey).abs() < 0.01, "{:?} vs {ex},{ey}", img.insertion_point);
        // Rotated by the grid convergence difference (~2°), pixel ≈ 0.5 m.
        let u = DVec3::new(img.u_vector.x, img.u_vector.y, 0.0);
        assert!((u.length() - 0.5).abs() < 0.001 && u.y.abs() > 0.01, "{u:?}");
        assert_eq!(img.common.layer, RASTER_LAYER);

        // A drawing with no georeference file next to the image: refused.
        let plain = dir.join("plain.png");
        image::RgbaImage::new(2, 2).save(&plain).unwrap();
        let _ = app.dispatch_command(&format!("GEOIMAGE \"{}\"", plain.display()));
        assert!(app.command_line.history_plain_text().contains("world file"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
