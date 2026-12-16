//! Phase 8 — final validation of the geospatial subsystem, end to end
//! through the application (tests only).
//!
//! * Every geospatial operation that is not an explicit georeferencing
//!   (`GEOREF`) leaves the CAD coordinates bit-for-bit unchanged.
//! * The CRS, the map choice and its settings survive saving and reopening
//!   DWG and DXF, and the reopened entities are exactly those of a drawing
//!   saved without any geospatial data.
//! * A drawing without geospatial data is written as before (no record).
//! * The CAD still works on a georeferenced drawing (draw, undo).

#[cfg(test)]
mod tests {
    use crate::app::{geo_project, Message, OpenCADStudio};
    use document::entities::{Circle, Line};
    use document::types::Vector3;
    use document::EntityType;

    /// Boca del Río in UTM 14N, with sub-millimetre digits.
    const E: f64 = 800_878.943_383_686;
    const N: f64 = 2_117_674.134_664_664;

    fn drawing() -> OpenCADStudio {
        let mut app = OpenCADStudio::new_for_test();
        app.automation_op(r#"{"op":"new"}"#);
        let i = app.active_tab;
        let scene = &mut app.tabs[i].scene;
        scene.add_entity(EntityType::Line(Line::from_points(Vector3::new(E, N, 0.0), Vector3::new(E + 123.456_789, N + 98.765_432_1, 0.0))));
        scene.add_entity(EntityType::Line(Line::from_points(Vector3::new(E - 0.000_1, N, 1.5), Vector3::new(E, N - 250.0, 1.5))));
        scene.add_entity(EntityType::Circle(Circle::from_center_radius(Vector3::new(E + 10.0, N + 10.0, 0.0), 7.25)));
        app
    }

    /// Every coordinate of the drawing, exactly (bit patterns).
    fn fingerprint(app: &OpenCADStudio) -> Vec<u64> {
        let mut out = Vec::new();
        let v = |out: &mut Vec<u64>, p: &Vector3| out.extend([p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]);
        for e in app.tabs[app.active_tab].scene.session.document.entities() {
            match e {
                EntityType::Line(l) => {
                    v(&mut out, &l.start);
                    v(&mut out, &l.end);
                }
                EntityType::Circle(c) => {
                    v(&mut out, &c.center);
                    out.push(c.radius.to_bits());
                }
                _ => {}
            }
        }
        out
    }

    fn temp(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ocs_geo_validation_{tag}_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn save(app: &mut OpenCADStudio, path: &std::path::Path) {
        let r = app.automation_op(&serde_json::json!({"op": "save", "path": path}).to_string());
        assert_eq!(r["ok"], true, "save {}: {r}", path.display());
    }

    fn open(path: &std::path::Path) -> OpenCADStudio {
        let mut app = OpenCADStudio::new_for_test();
        let r = app.automation_op(&serde_json::json!({"op": "open", "path": path}).to_string());
        assert_eq!(r["ok"], true, "open {}: {r}", path.display());
        app
    }

    #[test]
    fn geospatial_operations_never_move_the_drawing() {
        let mut app = drawing();
        let before = fingerprint(&app);
        assert_eq!(before.len(), 2 * 6 + 4, "two lines and a circle");
        for cmd in [
            "GEOCRS 32614",
            "GEOCRS",
            "GEOMAP AERIAL",
            "GEOMAP carto.voyager",
            "GEOMAP esri.world_topo_map",
            "GEOMAP OPACITY 40",
            "GEOMAP TOGGLE",
            "GEOMAP TOGGLE",
            "GEOMAP REFRESH",
            "GEOINFO CENTER",
            "GEOLAYERS",
            "GEOCACHE",
            "GEOLOCATE -96.10 19.10 500",
            "GEOZOOM -96.14 19.13 300",
            "GEOCRS ?",
        ] {
            let _ = app.dispatch_command(cmd);
            let _ = app.update(Message::CloseModal);
            assert_eq!(fingerprint(&app), before, "{cmd} moved the drawing");
        }
        // Changing the map / display CRS is metadata only.
        let _ = app.dispatch_command("GEOCRS");
        let _ = app.on_geo_crs(crate::ui::window::geo_crs::GeoCrsMsg::Select("EPSG:3857".into()));
        let _ = app.on_geo_crs(crate::ui::window::geo_crs::GeoCrsMsg::SetDisplay);
        let _ = app.update(Message::CloseModal);
        assert_eq!(fingerprint(&app), before, "the display CRS moved the drawing");
        // Even reassigning the drawing CRS only relabels it.
        let _ = app.dispatch_command("GEOCRS 32615");
        assert_eq!(fingerprint(&app), before, "reassigning the CRS moved the drawing");
    }

    #[test]
    fn crs_and_map_survive_saving_and_the_entities_are_untouched() {
        for ext in ["dwg", "dxf"] {
            let dir = temp(ext);
            // The same drawing saved without and with geospatial data.
            let mut plain = drawing();
            save(&mut plain, &dir.join(format!("plain.{ext}")));
            let mut geo = drawing();
            for cmd in ["GEOCRS 32614", "GEOMAP carto.voyager", "GEOMAP OPACITY 60"] {
                let _ = geo.dispatch_command(cmd);
            }
            save(&mut geo, &dir.join(format!("geo.{ext}")));

            let plain = open(&dir.join(format!("plain.{ext}")));
            let geo = open(&dir.join(format!("geo.{ext}")));
            let i = geo.active_tab;
            assert_eq!(geo.drawing_crs(i).0.map(|d| d.id).as_deref(), Some("EPSG:32614"), "{ext}");
            assert_eq!(geo.map_setting(i), (Some("carto.voyager".into()), true), "{ext}");
            assert!((geo.geo_project(i).map_opacity - 0.6).abs() < 1e-9, "{ext}");
            assert_eq!(fingerprint(&geo), fingerprint(&plain), "{ext}: geospatial data changed the entities");
            // A drawing without geospatial data carries no record.
            assert_eq!(geo_project::read(&plain.tabs[plain.active_tab].scene.session.document), Default::default(), "{ext}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn the_cad_still_works_on_a_georeferenced_drawing() {
        let mut app = drawing();
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEOMAP carto.voyager");
        let i = app.active_tab;
        let count = |app: &OpenCADStudio| app.tabs[i].scene.session.document.entities().count();
        let n = count(&app);
        let r = app.automation_op(&serde_json::json!({"op": "run", "cmd": format!("CIRCLE {},{} 3", E + 1.0, N + 1.0)}).to_string());
        assert_eq!(r["ok"], true, "{r}");
        assert!(count(&app) > n, "drawing commands work");
        let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
        assert_eq!(count(&app), n, "undo works");
        assert_eq!(app.drawing_crs(i).0.map(|d| d.id).as_deref(), Some("EPSG:32614"));
    }
}
