//! Georeferencing tools. Unlike GEOCRS (which only states which CRS the
//! coordinates already are in), these **move the entities**, explicitly and
//! as one undoable edit:
//!
//! | Input | Effect |
//! |---|---|
//! | `GEOREF POINT x,y E,N` | translate so drawing point (x, y) lands on (E, N) of the native CRS |
//! | `GEOREF POINT x,y LL lon,lat` | the same with a WGS 84 target |
//! | `GEOREF 2P x1,y1 E1,N1 x2,y2 E2,N2 [RIGID]` | two control points: translation + rotation (+ scale unless RIGID) |
//! | `GEOREF TRANSFORM <crs> [FORCE]` | move the whole drawing into another CRS and assign it — refused when a rigid move cannot represent it within [`TRANSFORM_TOLERANCE`] |
//! | `GEOINFO [x,y | CENTER]` | geographic coordinates of a point, of the view centre, or (no argument) of picked points |
//!
//! All of model space is moved (locked layers excepted, as every edit does).

use super::{Message, OpenCADStudio};
use crate::command::EntityTransform;
use glam::DVec3;
use iced::Task;
use ocs_geo::crs::{utm_zone, Transformer};
use ocs_geo::georef::{reprojection_similarity, Similarity};
use ocs_geo::tiles::Extent;

inventory::submit!(crate::command::CommandRegistration {
    names: &["GEOREF", "GEOINFO"]
});

/// Largest residual (drawing units) GEOREF TRANSFORM accepts without FORCE.
pub(crate) const TRANSFORM_TOLERANCE: f64 = 0.01;

fn parse_point(s: &str) -> Option<(f64, f64)> {
    // "x,y" with a decimal point; "x;y" also accepted (decimal commas).
    let (a, b) = s.split_once(';').or_else(|| s.split_once(','))?;
    let num = |v: &str| v.trim().replace(',', ".").parse::<f64>().ok().filter(|f| f.is_finite());
    Some((num(a)?, num(b)?))
}

/// `-96.140000` → `96°08'24.00" W`.
fn dms(value: f64, pos: char, neg: char) -> String {
    let hemi = if value < 0.0 { neg } else { pos };
    let v = value.abs();
    let d = v.floor();
    let m = ((v - d) * 60.0).floor();
    let s = (v - d - m / 60.0) * 3600.0;
    format!("{d:.0}°{m:02.0}'{s:05.2}\" {hemi}")
}

impl OpenCADStudio {
    pub(in crate::app) fn dispatch_georef(&mut self, cmd: &str, i: usize) -> Option<Task<Message>> {
        let cmd = cmd.trim();
        let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        let words: Vec<&str> = rest.split_whitespace().collect();
        if verb.eq_ignore_ascii_case("GEOINFO") {
            match words.first() {
                Some(w) if w.eq_ignore_ascii_case("CENTER") || w.eq_ignore_ascii_case("C") => self.geo_info(i, None),
                Some(w) => self.geo_info(i, Some(w)),
                // No point: pick points on the drawing.
                None => self.start_geo_info(i),
            }
            return Some(self.finish_dispatch(cmd));
        }
        if !verb.eq_ignore_ascii_case("GEOREF") {
            return None;
        }
        let sub = words.first().map(|w| w.to_ascii_uppercase()).unwrap_or_default();
        match sub.as_str() {
            "POINT" => self.georef_point(i, &words[1..]),
            "2P" => self.georef_two_points(i, &words[1..]),
            "TRANSFORM" => self.georef_transform(i, &words[1..]),
            _ => self.command_line.push_info(&crate::tr!("geo-ref", "usage")),
        }
        Some(self.finish_dispatch(cmd))
    }

    fn model_space_handles(&self, i: usize) -> Vec<document::Handle> {
        self.tabs[i]
            .scene
            .session.document
            .block_records
            .get("*Model_Space")
            .map(|r| r.entity_handles.clone())
            .unwrap_or_default()
    }

    /// Applies `sim` to every model-space entity as one undo step.
    /// Returns how many entities were handed to the transform.
    fn apply_similarity(&mut self, i: usize, sim: &Similarity, label: &'static str) -> usize {
        let handles = self.model_space_handles(i);
        if handles.is_empty() {
            return 0;
        }
        let pending = self.begin_undo(i, label, handles.len(), true);
        let scene = &mut self.tabs[i].scene;
        if sim.rotation.abs() > 1e-15 {
            scene.transform_entities(
                &handles,
                &EntityTransform::Rotate {
                    center: DVec3::ZERO,
                    axis: DVec3::Z,
                    angle_rad: sim.rotation,
                },
            );
        }
        if (sim.scale - 1.0).abs() > 1e-15 {
            scene.transform_entities(
                &handles,
                &EntityTransform::Scale {
                    center: DVec3::ZERO,
                    factor: sim.scale,
                },
            );
        }
        if sim.tx != 0.0 || sim.ty != 0.0 {
            scene.transform_entities(&handles, &EntityTransform::Translate(DVec3::new(sim.tx, sim.ty, 0.0)));
        }
        self.tabs[i].dirty = true;
        self.refresh_properties();
        if let Some(pending) = pending {
            self.commit_undo_delta(i, pending);
        }
        handles.len()
    }

    /// A target point: `E,N` in the native CRS, or `LL lon,lat`.
    fn target_point<'a>(&mut self, i: usize, words: &mut impl Iterator<Item = &'a str>) -> Option<(f64, f64)> {
        let first = words.next()?;
        if first.eq_ignore_ascii_case("LL") {
            let (lon, lat) = parse_point(words.next()?)?;
            let Some(native) = self.drawing_crs(i).0 else {
                self.command_line.push_error(&crate::tr!("geo-ref", "need-crs"));
                return None;
            };
            let wgs84 = self.geo.catalog.by_epsg(4326)?;
            match Transformer::new(&wgs84, &native).and_then(|t| t.transform(lon, lat)) {
                Ok(p) => Some(p),
                Err(e) => {
                    self.command_line.push_error(&e.to_string());
                    None
                }
            }
        } else {
            parse_point(first)
        }
    }

    fn georef_point(&mut self, i: usize, words: &[&str]) {
        let mut it = words.iter().copied();
        let (Some(src), Some(dst)) = (it.next().and_then(parse_point), self.target_point(i, &mut it)) else {
            self.command_line.push_error(&crate::tr!("geo-ref", "bad-point"));
            return;
        };
        let sim = Similarity {
            tx: dst.0 - src.0,
            ty: dst.1 - src.1,
            ..Similarity::IDENTITY
        };
        let n = self.apply_similarity(i, &sim, "GEOREF");
        if n == 0 {
            self.command_line.push_error(&crate::tr!("geo-ref", "no-entities"));
            return;
        }
        self.command_line.push_info(&crate::tr!(
            "geo-ref",
            "point-done",
            count = n.to_string(),
            dx = format!("{:.4}", sim.tx),
            dy = format!("{:.4}", sim.ty)
        ));
    }

    fn georef_two_points(&mut self, i: usize, words: &[&str]) {
        let rigid = words.iter().any(|w| w.eq_ignore_ascii_case("RIGID"));
        let mut it = words.iter().copied().filter(|w| !w.eq_ignore_ascii_case("RIGID"));
        let s1 = it.next().and_then(parse_point);
        let d1 = self.target_point(i, &mut it);
        let s2 = it.next().and_then(parse_point);
        let d2 = self.target_point(i, &mut it);
        let (Some(s1), Some(d1), Some(s2), Some(d2)) = (s1, d1, s2, d2) else {
            self.command_line.push_error(&crate::tr!("geo-ref", "bad-point"));
            return;
        };
        let fit = match Similarity::from_two_points([s1, s2], [d1, d2], rigid) {
            Ok(fit) => fit,
            Err(e) => {
                self.command_line.push_error(&e.to_string());
                return;
            }
        };
        let n = self.apply_similarity(i, &fit.similarity, "GEOREF");
        if n == 0 {
            self.command_line.push_error(&crate::tr!("geo-ref", "no-entities"));
            return;
        }
        self.command_line.push_info(&crate::tr!(
            "geo-ref",
            "two-points-done",
            count = n.to_string(),
            scale = format!("{:.9}", fit.similarity.scale),
            rotation = format!("{:.6}", fit.similarity.rotation_degrees()),
            residual = format!("{:.4}", fit.max_residual)
        ));
    }

    fn georef_transform(&mut self, i: usize, words: &[&str]) {
        let force = words.iter().any(|w| w.eq_ignore_ascii_case("FORCE"));
        let Some(target_id) = words.iter().find(|w| !w.eq_ignore_ascii_case("FORCE")) else {
            self.command_line.push_info(&crate::tr!("geo-ref", "usage"));
            return;
        };
        let Some(native) = self.drawing_crs(i).0 else {
            self.command_line.push_error(&crate::tr!("geo-ref", "need-crs"));
            return;
        };
        let Some(target) = self.geo.catalog.get(target_id) else {
            self.command_line
                .push_error(&crate::tr!("geo-ref", "unknown-crs", id = target_id.to_string()));
            return;
        };
        if target.id == native.id {
            self.command_line.push_info(&crate::tr!("geo-ref", "same-crs"));
            return;
        }
        let Some((a, b)) = self.tabs[i].scene.model_space_extents() else {
            self.command_line.push_error(&crate::tr!("geo-ref", "no-entities"));
            return;
        };
        // A little margin so entities on the extent edge are inside the fit.
        let (w, h) = (((b.x - a.x) as f64).max(1.0), ((b.y - a.y) as f64).max(1.0));
        let area = Extent::new(a.x as f64 - 0.05 * w, a.y as f64 - 0.05 * h, b.x as f64 + 0.05 * w, b.y as f64 + 0.05 * h);
        let fit = match Transformer::new(&native, &target).and_then(|t| reprojection_similarity(&t, &area, 6)) {
            Ok(fit) => fit,
            Err(e) => {
                self.command_line.push_error(&e.to_string());
                return;
            }
        };
        if fit.max_residual > TRANSFORM_TOLERANCE && !force {
            self.command_line.push_error(&crate::tr!(
                "geo-ref",
                "transform-refused",
                residual = format!("{:.4}", fit.max_residual),
                limit = TRANSFORM_TOLERANCE.to_string()
            ));
            return;
        }
        let n = self.apply_similarity(i, &fit.similarity, "GEOREF");
        self.set_drawing_crs(i, Some(target.id.clone()));
        self.command_line.push_info(&crate::tr!(
            "geo-ref",
            "transform-done",
            count = n.to_string(),
            from = native.id.clone(),
            to = target.id.clone(),
            residual = format!("{:.4}", fit.max_residual),
            rotation = format!("{:.6}", fit.similarity.rotation_degrees()),
            scale = format!("{:.9}", fit.similarity.scale)
        ));
    }

    fn geo_info(&mut self, i: usize, arg: Option<&str>) {
        let Some(native) = self.drawing_crs(i).0 else {
            self.command_line.push_error(&crate::tr!("geo-ref", "need-crs"));
            return;
        };
        let p = match arg {
            Some(a) => match parse_point(a) {
                Some(p) => p,
                None => {
                    self.command_line.push_error(&crate::tr!("geo-ref", "bad-point"));
                    return;
                }
            },
            None => {
                let t = self.tabs[i].scene.view_state.camera.borrow().target;
                (t.x, t.y)
            }
        };
        let Some(wgs84) = self.geo.catalog.by_epsg(4326) else {
            return;
        };
        match Transformer::new(&native, &wgs84).and_then(|t| t.transform(p.0, p.1)) {
            Ok((lon, lat)) => {
                self.command_line.push_info(&crate::tr!(
                    "geo-ref",
                    "info",
                    x = format!("{:.4}", p.0),
                    y = format!("{:.4}", p.1),
                    crs = native.id.clone()
                ));
                self.command_line.push_info(&crate::tr!(
                    "geo-ref",
                    "info-ll",
                    lon = format!("{lon:.8}"),
                    lat = format!("{lat:.8}"),
                    dms = format!("{}, {}", dms(lat, 'N', 'S'), dms(lon, 'E', 'W'))
                ));
                if let Ok(z) = utm_zone(lon, lat) {
                    self.command_line.push_info(&crate::tr!(
                        "geo-ref",
                        "info-utm",
                        zone = z.label(),
                        epsg = z.epsg.to_string()
                    ));
                }
            }
            Err(e) => self.command_line.push_error(&e.to_string()),
        }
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

    /// Adds a LINE in model space.
    fn add_line(app: &mut OpenCADStudio, a: (f64, f64), b: (f64, f64)) {
        use document::types::Vector3;
        let i = app.active_tab;
        app.tabs[i].scene.add_entity(document::EntityType::Line(document::entities::Line::from_points(
            Vector3::new(a.0, a.1, 0.0),
            Vector3::new(b.0, b.1, 0.0),
        )));
    }

    fn line_ends(app: &OpenCADStudio) -> Vec<((f64, f64), (f64, f64))> {
        app.tabs[app.active_tab]
            .scene
            .session.document
            .entities()
            .filter_map(|e| match e {
                document::entities::EntityType::Line(l) => {
                    Some(((l.start.x, l.start.y), (l.end.x, l.end.y)))
                }
                _ => None,
            })
            .collect()
    }

    fn close(a: (f64, f64), b: (f64, f64), tol: f64) -> bool {
        (a.0 - b.0).abs() <= tol && (a.1 - b.1).abs() <= tol
    }

    #[test]
    fn parsing() {
        assert_eq!(parse_point("800000.5,2117000"), Some((800_000.5, 2_117_000.0)));
        assert_eq!(parse_point("800000,5;2117000,25"), Some((800_000.5, 2_117_000.25)));
        assert_eq!(parse_point("abc"), None);
        assert_eq!(dms(-96.14, 'E', 'W'), "96°08'24.00\" W");
        assert_eq!(dms(19.13, 'N', 'S'), "19°07'48.00\" N");
    }

    #[test]
    fn georef_point_moves_a_local_drawing_onto_utm_and_undoes() {
        let mut app = fresh();
        add_line(&mut app, (0.0, 0.0), (100.0, 0.0));
        let _ = app.dispatch_command("GEOREF POINT 0,0 800878.943,2117674.135");
        let l = line_ends(&app)[0];
        assert!(close(l.0, (800_878.943, 2_117_674.135), 1e-6), "{l:?}");
        assert!(close(l.1, (800_978.943, 2_117_674.135), 1e-6), "{l:?}");
        let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
        assert!(close(line_ends(&app)[0].0, (0.0, 0.0), 1e-9), "undone");
    }

    #[test]
    fn georef_point_with_a_geographic_target_needs_and_uses_the_crs() {
        let mut app = fresh();
        add_line(&mut app, (0.0, 0.0), (10.0, 0.0));
        let _ = app.dispatch_command("GEOREF POINT 0,0 LL -96.14,19.13");
        assert!(close(line_ends(&app)[0].0, (0.0, 0.0), 1e-9), "no CRS: refused");
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEOREF POINT 0,0 LL -96.14,19.13");
        let l = line_ends(&app)[0];
        assert!(close(l.0, (800_878.943_383_686, 2_117_674.134_664_664), 1e-4), "{l:?}");
    }

    #[test]
    fn georef_two_points_rotates_and_scales() {
        let mut app = fresh();
        // A drawing in millimetres, rotated 90° from north.
        add_line(&mut app, (0.0, 0.0), (100_000.0, 0.0));
        let _ = app.dispatch_command("GEOREF 2P 0,0 800000,2117000 100000,0 800000,2117100");
        let l = line_ends(&app)[0];
        assert!(close(l.0, (800_000.0, 2_117_000.0), 1e-5), "{l:?}");
        assert!(close(l.1, (800_000.0, 2_117_100.0), 1e-5), "{l:?}");
        let h = app.command_line.history_plain_text();
        assert!(h.contains("0.001000000") && h.contains("90.000000"), "{h}");
    }

    #[test]
    fn georef_transform_between_utm_zones_and_its_tolerance() {
        let mut app = fresh();
        // A 500 m site on the 14N/15N boundary, in 14N.
        add_line(&mut app, (800_000.0, 2_117_000.0), (800_500.0, 2_117_500.0));
        let _ = app.dispatch_command("GEOCRS 32614");
        let (a, b) = line_ends(&app)[0];
        let to15 = Transformer::from_ids(&app.geo.catalog, "EPSG:32614", "EPSG:32615").unwrap();
        let (ea, eb) = (to15.transform(a.0, a.1).unwrap(), to15.transform(b.0, b.1).unwrap());
        let _ = app.dispatch_command("GEOREF TRANSFORM EPSG:32615");
        let (na, nb) = line_ends(&app)[0];
        assert!(close(na, ea, 0.01) && close(nb, eb, 0.01), "{na:?} vs {ea:?}, {nb:?} vs {eb:?}");
        assert_eq!(app.drawing_crs(app.active_tab).0.map(|d| d.id).as_deref(), Some("EPSG:32615"));

        // A 300 km drawing cannot be moved rigidly to centimetres: refused.
        let mut app = fresh();
        add_line(&mut app, (650_000.0, 2_000_000.0), (950_000.0, 2_300_000.0));
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEOREF TRANSFORM 32615");
        assert_eq!(app.drawing_crs(app.active_tab).0.map(|d| d.id).as_deref(), Some("EPSG:32614"));
        assert!(close(line_ends(&app)[0].0, (650_000.0, 2_000_000.0), 1e-9), "untouched");
        assert!(app.command_line.history_plain_text().contains("FORCE"));
    }

    #[test]
    fn geoinfo_reports_geographic_coordinates_and_utm_zone() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOINFO 800878.943,2117674.135");
        assert!(app.command_line.history_plain_text().contains("GEOCRS"), "needs a CRS first");
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEOINFO 800878.943,2117674.135");
        let h = app.command_line.history_plain_text();
        assert!(h.contains("-96.14000000") && h.contains("19.13000000"), "{h}");
        assert!(h.contains("14N") && h.contains("32614"), "{h}");
    }
}
