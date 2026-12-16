use super::*;
use crate::app::Message;

const E0: f64 = 800_000.0;
const N0: f64 = 2_117_000.0;

fn fresh() -> OpenCADStudio {
    let mut app = OpenCADStudio::new_for_test();
    app.automation_op(r#"{"op":"new"}"#);
    app
}

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ocs_surface_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir.join(name)
}

/// A PNEZD file of an `n × n` grid (spacing 5 m) on a tilted plane with a
/// mound, at UTM 14N magnitudes.
fn pnezd(name: &str, n: usize) -> std::path::PathBuf {
    let mut s = String::new();
    let mut k = 1;
    for i in 0..n {
        for j in 0..n {
            let (x, y) = (i as f64 * 5.0, j as f64 * 5.0);
            let z = 10.0 + 0.02 * x + 0.01 * y + 4.0 * (-((x - 50.0).powi(2) + (y - 50.0).powi(2)) / 800.0).exp();
            s.push_str(&format!("{k},{:.3},{:.3},{:.3},TN\n", N0 + y, E0 + x, z));
            k += 1;
        }
    }
    let p = temp(name);
    std::fs::write(&p, s).unwrap();
    p
}

fn surface_entities(app: &OpenCADStudio, name: &str) -> Vec<(String, &'static str)> {
    app.tabs[app.active_tab]
        .scene
        .session.document
        .entities()
        .filter(|e| drawn_by(&app.tabs[app.active_tab].scene.session.document, name).contains(&e.common().handle))
        .map(|e| {
            let kind = match e {
                EntityType::PolyfaceMesh(_) => "mesh",
                EntityType::Polyline3D(_) => "border",
                EntityType::LwPolyline(_) => "contour",
                _ => "other",
            };
            (e.common().layer.clone(), kind)
        })
        .collect()
}

fn errors(app: &OpenCADStudio) -> String {
    app.command_line.last_error.clone().unwrap_or_default()
}

#[test]
fn create_from_pnezd_stores_and_draws_the_surface() {
    let mut app = fresh();
    let i = app.active_tab;
    let _ = app.dispatch_command("GEOCRS 32614");
    let file = pnezd("terreno.csv", 21);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Terreno \"{}\" INTERVAL 0.5 MAJOR 4 MAXEDGE 20", file.display()));
    assert_eq!(errors(&app), "");
    let def = read(&app.tabs[i].scene.session.document, "Terreno").expect("stored");
    assert_eq!(def.points.len(), 441);
    assert_eq!((def.format.as_str(), def.interval, def.major_every, def.max_edge_length), ("PNEZD", 0.5, 4, Some(20.0)));
    // Points are the file's (E, N) in drawing coordinates, untouched.
    assert!(def.points.iter().any(|p| p[0] == E0 + 5.0 && p[1] == N0 + 10.0));
    let ents = surface_entities(&app, "Terreno");
    assert_eq!(ents.iter().filter(|e| e.1 == "mesh").count(), 1);
    assert_eq!(ents.iter().filter(|e| e.1 == "border").count(), 1, "one closed border");
    assert!(ents.iter().filter(|e| e.1 == "contour").count() > 10);
    assert!(ents.iter().all(|(l, _)| l.starts_with("SURF-Terreno-")));
    assert!(ents.iter().any(|(l, k)| l == "SURF-Terreno-MAJOR" && *k == "contour"));
    // The mesh holds every triangle.
    let mesh = app.tabs[i].scene.session.document.entities().find_map(|e| match e {
        EntityType::PolyfaceMesh(m) if m.common.layer == "SURF-Terreno-TIN" => Some(m),
        _ => None,
    });
    assert_eq!(mesh.unwrap().faces.len(), 800);
    // Contours carry their elevation.
    assert!(app.tabs[i].scene.session.document.entities().any(|e| matches!(e, EntityType::LwPolyline(p) if p.common.layer == "SURF-Terreno-MAJOR" && p.elevation == 12.0)));
    let _ = app.dispatch_command("GEOSURFACE ? Terreno");
    assert_eq!(errors(&app), "");
}

#[test]
fn longitude_latitude_points_give_the_drawing_its_utm_zone() {
    let mut app = fresh();
    let i = app.active_tab;
    let p = temp("ll.csv");
    std::fs::write(&p, "lon,lat,z\n-96.140,19.130,10\n-96.139,19.130,11\n-96.140,19.131,12\n-96.139,19.131,13\n").unwrap();
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE LL \"{}\"", p.display()));
    assert_eq!(errors(&app), "");
    assert_eq!(app.drawing_crs(i).0.map(|d| d.id).as_deref(), Some("EPSG:32614"));
    let def = read(&app.tabs[i].scene.session.document, "LL").unwrap();
    assert!(def.points.iter().all(|p| (800_000.0..801_000.0).contains(&p[0]) && (2_117_000.0..2_118_000.0).contains(&p[1])), "{:?}", def.points);
    assert_eq!(def.points[0][2], 10.0, "elevations unchanged");
}

#[test]
fn rebuild_changes_options_and_undo_restores_one_step() {
    let mut app = fresh();
    let i = app.active_tab;
    let file = pnezd("rebuild.csv", 15);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE S \"{}\" INTERVAL 1", file.display()));
    let before = surface_entities(&app, "S").len();
    let _ = app.dispatch_command("GEOSURFACE REBUILD S INTERVAL 0.25 MAJOR 0");
    assert_eq!(errors(&app), "");
    let after = surface_entities(&app, "S");
    assert!(after.len() > before, "more contours");
    assert!(!after.iter().any(|(l, _)| l == "SURF-S-MAJOR"), "no major contours");
    assert_eq!(read(&app.tabs[i].scene.session.document, "S").unwrap().interval, 0.25);
    let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
    assert_eq!(surface_entities(&app, "S").len(), before);
    assert_eq!(read(&app.tabs[i].scene.session.document, "S").unwrap().interval, 1.0);
}

#[test]
fn erase_removes_everything_and_undo_brings_it_back() {
    let mut app = fresh();
    let i = app.active_tab;
    let file = pnezd("erase.csv", 8);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE E \"{}\"", file.display()));
    let n = surface_entities(&app, "E").len();
    let _ = app.dispatch_command("GEOSURFACE ERASE E");
    assert!(read(&app.tabs[i].scene.session.document, "E").is_none());
    assert!(surface_entities(&app, "E").is_empty());
    let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
    assert!(read(&app.tabs[i].scene.session.document, "E").is_some());
    assert_eq!(surface_entities(&app, "E").len(), n);
}

#[test]
fn surfaces_survive_saving_dwg_and_dxf_exactly() {
    for ext in ["dwg", "dxf"] {
        let mut app = fresh();
        let file = pnezd(&format!("save_{ext}.csv"), 12);
        let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Obra \"{}\" INTERVAL 0.5", file.display()));
        let before = read(&app.tabs[app.active_tab].scene.session.document, "Obra").unwrap();
        let n = surface_entities(&app, "Obra").len();
        let path = temp(&format!("surface.{ext}"));
        let r = app.automation_op(&serde_json::json!({"op": "save", "path": path}).to_string());
        assert_eq!(r["ok"], true, "{r}");
        let mut back = OpenCADStudio::new_for_test();
        let r = back.automation_op(&serde_json::json!({"op": "open", "path": path}).to_string());
        assert_eq!(r["ok"], true, "{r}");
        let after = read(&back.tabs[back.active_tab].scene.session.document, "Obra").expect(ext);
        assert_eq!(after, before, "{ext}: definition");
        assert_eq!(surface_entities(&back, "Obra").len(), n, "{ext}: drawing");
        // Rebuilding the reopened surface gives the same drawing.
        let _ = back.dispatch_command("GEOSURFACE REBUILD Obra");
        assert_eq!(surface_entities(&back, "Obra").len(), n, "{ext}: rebuilt");
    }
}

#[test]
fn large_surfaces_split_into_meshes_within_the_format_limit() {
    let mut app = fresh();
    let i = app.active_tab;
    let file = pnezd("large.csv", 200); // 40 000 points
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Big \"{}\" INTERVAL 1", file.display()));
    assert_eq!(errors(&app), "");
    let meshes: Vec<&PolyfaceMesh> = app.tabs[i]
        .scene
        .session.document
        .entities()
        .filter_map(|e| match e {
            EntityType::PolyfaceMesh(m) => Some(m),
            _ => None,
        })
        .collect();
    assert!(meshes.len() >= 2, "{} meshes", meshes.len());
    assert!(meshes.iter().all(|m| m.vertices.len() <= MAX_MESH_VERTICES));
    let faces: usize = meshes.iter().map(|m| m.faces.len()).sum();
    assert_eq!(faces, 2 * 199 * 199, "every triangle once");
}

#[test]
fn mistakes_are_reported() {
    let mut app = fresh();
    let file = pnezd("bad.csv", 6);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE A \"{}\"", file.display()));
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE A \"{}\"", file.display()));
    assert!(errors(&app).contains('A'), "exists: {}", errors(&app));
    app.command_line.last_error = None;
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE \"a/b\" \"{}\"", file.display()));
    assert!(!errors(&app).is_empty(), "bad name");
    app.command_line.last_error = None;
    let _ = app.dispatch_command("GEOSURFACE REBUILD Nope");
    assert!(!errors(&app).is_empty(), "not found");
    app.command_line.last_error = None;
    let _ = app.dispatch_command("GEOSURFACE REBUILD A INTERVAL -1");
    assert!(!errors(&app).is_empty(), "bad interval");
    app.command_line.last_error = None;
    let _ = app.dispatch_command("GEOSURFACE REBUILD A INTERVAL 0.0001");
    assert!(!errors(&app).is_empty(), "too many contours");
    app.command_line.last_error = None;
    let _ = app.dispatch_command("GEOSURFACE CREATE B \"C:/no/such/file.csv\"");
    assert!(!errors(&app).is_empty(), "missing file");
    app.command_line.last_error = None;
    let _ = app.dispatch_command("GEOSURFACE");
    assert!(!app.command_line.last_error.as_deref().is_some_and(|e| e.contains("Unknown command")));
}

#[test]
fn other_entities_never_move() {
    let mut app = fresh();
    let i = app.active_tab;
    app.tabs[i].scene.add_entity(EntityType::Line(document::entities::Line::from_points(
        Vector3::new(E0 + 1.234_567, N0 + 7.654_321, 3.0),
        Vector3::new(E0 + 50.5, N0 + 60.25, 4.0),
    )));
    let snapshot = |app: &OpenCADStudio| {
        app.tabs[i]
            .scene
            .session.document
            .entities()
            .filter_map(|e| match e {
                EntityType::Line(l) => Some([l.start.x, l.start.y, l.start.z, l.end.x, l.end.y, l.end.z].map(f64::to_bits)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let before = snapshot(&app);
    let file = pnezd("other.csv", 10);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE T \"{}\"", file.display()));
    let _ = app.dispatch_command("GEOSURFACE REBUILD T INTERVAL 0.5");
    let _ = app.dispatch_command("GEOSURFACE ERASE T");
    assert_eq!(snapshot(&app), before);
}

// ── Phase S3: style, status bar, dialog ─────────────────────────────────

fn contour_vertices(app: &OpenCADStudio, name: &str) -> usize {
    app.tabs[app.active_tab]
        .scene
        .session.document
        .entities()
        .filter_map(|e| match e {
            EntityType::LwPolyline(p) if p.common.layer.starts_with(&format!("SURF-{name}-M")) => Some(p.vertices.len()),
            _ => None,
        })
        .sum()
}

#[test]
fn show_and_smooth_style_the_drawing_and_are_stored() {
    assert_eq!(parse_show("tin, border"), Some(SHOW_TIN | SHOW_BORDER));
    assert_eq!(parse_show("ALL"), Some(SHOW_ALL));
    assert_eq!(parse_show("none"), Some(0));
    assert_eq!(parse_show("TIN,FOO"), None);
    assert_eq!(show_text(SHOW_MAJOR | SHOW_TIN), "TIN,MAJOR");
    let mut app = fresh();
    let i = app.active_tab;
    let file = pnezd("style.csv", 15);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE St \"{}\" INTERVAL 0.5", file.display()));
    let plain = contour_vertices(&app, "St");
    let _ = app.dispatch_command("GEOSURFACE REBUILD St SMOOTH 2");
    assert!(contour_vertices(&app, "St") > 2 * plain, "smoothed contours have more vertices");
    let _ = app.dispatch_command("GEOSURFACE REBUILD St SHOW TIN,BORDER");
    let ents = surface_entities(&app, "St");
    assert!(ents.iter().all(|(_, k)| *k != "contour"), "contours hidden");
    assert!(ents.iter().any(|(_, k)| *k == "mesh"));
    let def = read(&app.tabs[i].scene.session.document, "St").unwrap();
    assert_eq!((def.show, def.smooth), (SHOW_TIN | SHOW_BORDER, 2));
    let _ = app.dispatch_command("GEOSURFACE REBUILD St SHOW NONE");
    assert!(surface_entities(&app, "St").is_empty(), "nothing drawn, definition kept");
    assert!(read(&app.tabs[i].scene.session.document, "St").is_some());
    app.command_line.last_error = None;
    let _ = app.dispatch_command("GEOSURFACE REBUILD St SMOOTH 9");
    assert!(!errors(&app).is_empty());
}

#[test]
fn the_status_bar_shows_the_surface_elevation_under_the_cursor() {
    let mut app = fresh();
    let i = app.active_tab;
    let file = pnezd("status.csv", 11);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Terreno \"{}\"", file.display()));
    // Drawing without CRS: the pill shows the surface alone.
    let at = glam::DVec3::new(E0 + 12.5, N0 + 20.0, 0.0);
    let (label, _) = app.geo_status_with_cursor(i, at).expect("surface under the cursor");
    let (_, z) = app.surface_elevation(i, at.x, at.y).unwrap();
    assert!(label.contains(&format!("{z:.3}")) && label.contains("Terreno"), "{label}");
    assert!(app.geo_status_with_cursor(i, glam::DVec3::new(E0 - 100.0, N0, 0.0)).is_none());
    // With a CRS, after the latitude / longitude.
    let _ = app.dispatch_command("GEOCRS 32614");
    let (label, _) = app.geo_status_with_cursor(i, at).unwrap();
    // Fluent wraps placeables in Unicode isolation marks.
    let label: String = label.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect();
    assert!(label.starts_with("EPSG:32614") && label.contains('°') && label.ends_with("Terreno"), "{label}");
    // The cache follows erase and undo.
    let _ = app.dispatch_command("GEOSURFACE ERASE Terreno");
    assert!(app.surface_elevation(i, at.x, at.y).is_none());
    let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
    assert!(app.surface_elevation(i, at.x, at.y).is_some());
    // And a reopened drawing (no cache yet) builds it on first use.
    let path = temp("status.dxf");
    let r = app.automation_op(&serde_json::json!({"op": "save", "path": path}).to_string());
    assert_eq!(r["ok"], true);
    let mut back = OpenCADStudio::new_for_test();
    let _ = back.automation_op(&serde_json::json!({"op": "open", "path": path}).to_string());
    let (_, z2) = back.surface_elevation(back.active_tab, at.x, at.y).unwrap();
    assert_eq!(z2, z);
}

#[test]
fn the_dialog_creates_restyles_and_erases_surfaces() {
    use crate::ui::window::geo_surface::{FormatChoice, SurfaceMsg as M};
    let mut app = fresh();
    let i = app.active_tab;
    let _ = app.dispatch_command("GEOSURFACE");
    assert_eq!(app.active_modal, Some(crate::app::ModalKind::GeoSurface));
    assert!(app.geo.surface_panel.as_ref().unwrap().creating, "no surface yet: the new form");
    let file = pnezd("dialog.csv", 12);
    let _ = app.update(Message::GeoSurface(M::Picked(Some(file.clone()))));
    assert_eq!(app.geo.surface_panel.as_ref().unwrap().name, "dialog", "name from the file");
    let _ = app.update(Message::GeoSurface(M::Name("Obra 1".into())));
    let _ = app.update(Message::GeoSurface(M::Format(FormatChoice(PointFormat::Pnezd))));
    let _ = app.update(Message::GeoSurface(M::Interval("0,5".into())));
    let _ = app.update(Message::GeoSurface(M::Create));
    let st = app.geo.surface_panel.as_ref().unwrap();
    assert_eq!(st.note.as_ref().map(|n| n.0), Some(true), "{:?}", st.note);
    assert_eq!(st.selected.as_deref(), Some("Obra 1"));
    assert_eq!(st.rows.len(), 1);
    assert_eq!(st.rows[0].points, 144);
    assert_eq!(read(&app.tabs[i].scene.session.document, "Obra 1").unwrap().interval, 0.5);
    // Restyle: hide the triangles, smooth, new interval.
    let _ = app.update(Message::GeoSurface(M::Show(SHOW_TIN, false)));
    let _ = app.update(Message::GeoSurface(M::Smooth(1)));
    let _ = app.update(Message::GeoSurface(M::Interval("1".into())));
    let _ = app.update(Message::GeoSurface(M::Apply));
    assert_eq!(app.geo.surface_panel.as_ref().unwrap().note.as_ref().map(|n| n.0), Some(true));
    let def = read(&app.tabs[i].scene.session.document, "Obra 1").unwrap();
    assert_eq!((def.interval, def.smooth, def.show & SHOW_TIN), (1.0, 1, 0));
    let _ = app.update(Message::GeoSurface(M::Zoom));
    // A bad value is reported in the dialog, nothing changes.
    let _ = app.update(Message::GeoSurface(M::Interval("x".into())));
    let _ = app.update(Message::GeoSurface(M::Apply));
    assert_eq!(app.geo.surface_panel.as_ref().unwrap().note.as_ref().map(|n| n.0), Some(false));
    assert_eq!(read(&app.tabs[i].scene.session.document, "Obra 1").unwrap().interval, 1.0);
    // Erase.
    let _ = app.update(Message::GeoSurface(M::Erase));
    assert!(read(&app.tabs[i].scene.session.document, "Obra 1").is_none());
    let st = app.geo.surface_panel.as_ref().unwrap();
    assert!(st.rows.is_empty() && st.creating);
    // A missing file is reported, not a panic.
    let _ = app.update(Message::GeoSurface(M::Name("X".into())));
    let _ = app.update(Message::GeoSurface(M::File("C:/no/such.csv".into())));
    let _ = app.update(Message::GeoSurface(M::Create));
    assert_eq!(app.geo.surface_panel.as_ref().unwrap().note.as_ref().map(|n| n.0), Some(false));
    let _ = app.update(Message::CloseModal);
    assert!(app.geo.surface_panel.is_none());
}

// ── Phase S4: analysis bands, triangle edges ────────────────────────────

fn hatches<'a>(app: &'a OpenCADStudio, name: &str) -> Vec<&'a document::entities::Hatch> {
    app.tabs[app.active_tab]
        .scene
        .session.document
        .entities()
        .filter_map(|e| match e {
            EntityType::Hatch(h) if h.common.layer == layer(name, "ANALYSIS") => Some(&**h),
            _ => None,
        })
        .collect()
}

#[test]
fn elevation_analysis_draws_coloured_bands_that_cover_the_surface() {
    let mut app = fresh();
    let i = app.active_tab;
    let file = pnezd("elev.csv", 21);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE A \"{}\" ANALYSIS ELEVATION BANDS 5", file.display()));
    assert_eq!(errors(&app), "");
    let def = read(&app.tabs[i].scene.session.document, "A").unwrap();
    assert_eq!((def.analysis, def.bands), (Analysis::Elevation, 5));
    let hs = hatches(&app, "A");
    assert_eq!(hs.len(), 5);
    assert!(hs.iter().all(|h| h.is_solid && !h.paths.is_empty() && matches!(h.common.color, document::types::Color::Rgb { .. })));
    // Distinct colours, low blue to high red.
    let colors: std::collections::HashSet<_> = hs.iter().map(|h| format!("{:?}", h.common.color)).collect();
    assert_eq!(colors.len(), 5);
    // The bands cover the surface exactly.
    let tin = app.surface_tins(i).remove(0).1;
    let total: f64 = surface_bands(&tin, &def).iter().map(|b| b.area_2d).sum();
    assert!((total - tin.stats().area_2d).abs() < 1e-6 * total, "{total}");
    let lay = app.tabs[i].scene.session.document.layers.get(&layer("A", "ANALYSIS")).unwrap();
    assert!(lay.transparency != document::types::Transparency::BY_LAYER, "see-through bands");
    // Turning the analysis off removes the hatches.
    let _ = app.dispatch_command("GEOSURFACE REBUILD A ANALYSIS NONE");
    assert!(hatches(&app, "A").is_empty());
}

#[test]
fn slope_analysis_uses_the_given_ranges() {
    let mut app = fresh();
    let i = app.active_tab;
    let file = pnezd("slope.csv", 21);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE B \"{}\" ANALYSIS SLOPE SLOPES \"0,2,4,8\"", file.display()));
    assert_eq!(errors(&app), "");
    let def = read(&app.tabs[i].scene.session.document, "B").unwrap();
    assert_eq!((def.analysis, def.slopes.as_str()), (Analysis::Slope, "0,2,4,8"));
    let tin = app.surface_tins(i).remove(0).1;
    let bands = surface_bands(&tin, &def);
    assert_eq!(bands.len(), 4);
    assert_eq!(band_label(Analysis::Slope, &bands[3]), "≥ 8 %");
    assert_eq!(band_label(Analysis::Slope, &bands[1]), "2 – 4 %");
    assert_eq!(hatches(&app, "B").len(), bands.iter().filter(|b| !b.loops.is_empty()).count());
    let total: f64 = bands.iter().map(|b| b.area_2d).sum();
    assert!((total - tin.stats().area_2d).abs() < 1e-6 * total);
    for bad in ["SLOPES \"5,2\"", "SLOPES x", "BANDS 1", "BANDS 50", "ANALYSIS HEAT"] {
        app.command_line.last_error = None;
        let _ = app.dispatch_command(&format!("GEOSURFACE REBUILD B {bad}"));
        assert!(!errors(&app).is_empty(), "{bad}");
    }
    assert!(parse_slopes("0, 2.5 ,5").is_some() && parse_slopes("3").is_none());
}

#[test]
fn triangle_edges_are_drawn_as_runs_covering_every_edge() {
    let mut app = fresh();
    let i = app.active_tab;
    let file = pnezd("edges.csv", 12);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE C \"{}\" SHOW BORDER,EDGES", file.display()));
    assert_eq!(errors(&app), "");
    let runs: Vec<&Polyline3D> = app.tabs[i]
        .scene
        .session.document
        .entities()
        .filter_map(|e| match e {
            EntityType::Polyline3D(p) if p.common.layer == layer("C", "EDGES") => Some(p),
            _ => None,
        })
        .collect();
    let tin = app.surface_tins(i).remove(0).1;
    let segments: usize = runs.iter().map(|p| p.vertices.len() - 1).sum();
    assert_eq!(segments, tin.edges().len());
    assert!(runs.len() < segments / 3);
    assert!(show_text(SHOW_DEFAULT) == "TIN,BORDER,MAJOR,MINOR", "edges off by default");
}

#[test]
fn analysis_survives_dwg_and_dxf_and_the_status_shows_slope() {
    for ext in ["dwg", "dxf"] {
        let mut app = fresh();
        let file = pnezd(&format!("an_{ext}.csv"), 14);
        let _ = app.dispatch_command(&format!("GEOSURFACE CREATE D \"{}\" ANALYSIS ELEVATION BANDS 3 SHOW ALL", file.display()));
        let n = surface_entities(&app, "D").len();
        let path = temp(&format!("analysis.{ext}"));
        let r = app.automation_op(&serde_json::json!({"op": "save", "path": path}).to_string());
        assert_eq!(r["ok"], true, "{r}");
        let mut back = OpenCADStudio::new_for_test();
        let _ = back.automation_op(&serde_json::json!({"op": "open", "path": path}).to_string());
        let d = read(&back.tabs[back.active_tab].scene.session.document, "D").unwrap();
        assert_eq!((d.analysis, d.bands, d.show), (Analysis::Elevation, 3, SHOW_ALL), "{ext}");
        assert_eq!(hatches(&back, "D").len(), 3, "{ext}");
        assert_eq!(surface_entities(&back, "D").len(), n, "{ext}");
        let at = glam::DVec3::new(E0 + 20.0, N0 + 20.0, 0.0);
        let (label, _) = back.geo_status_with_cursor(back.active_tab, at).unwrap();
        assert!(label.contains('%') && label.contains('D'), "{label}");
    }
}

#[test]
fn the_dialog_sets_the_analysis_and_shows_its_legend() {
    use crate::ui::window::geo_surface::{AnalysisChoice, SurfaceMsg as M};
    let mut app = fresh();
    let file = pnezd("legend.csv", 15);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE L \"{}\"", file.display()));
    let _ = app.dispatch_command("GEOSURFACE");
    let _ = app.update(Message::GeoSurface(M::Select("L".into())));
    assert!(app.geo.surface_panel.as_ref().unwrap().rows[0].legend.is_empty());
    let _ = app.update(Message::GeoSurface(M::Analysis(AnalysisChoice(1))));
    let _ = app.update(Message::GeoSurface(M::Bands("4".into())));
    let _ = app.update(Message::GeoSurface(M::Apply));
    let st = app.geo.surface_panel.as_ref().unwrap();
    assert_eq!(st.note.as_ref().map(|n| n.0), Some(true), "{:?}", st.note);
    let legend = &st.rows[0].legend;
    assert_eq!(legend.len(), 4);
    assert!((legend.iter().map(|l| l.percent).sum::<f64>() - 100.0).abs() < 1e-6);
    assert_eq!(st.analysis, AnalysisChoice(1));
    let _ = app.update(Message::GeoSurface(M::Analysis(AnalysisChoice(2))));
    let _ = app.update(Message::GeoSurface(M::Slopes("0,3,6".into())));
    let _ = app.update(Message::GeoSurface(M::Apply));
    assert_eq!(app.geo.surface_panel.as_ref().unwrap().rows[0].legend.len(), 3);
}

// ── Phase S5: volume surfaces ───────────────────────────────────────────

use super::volume::Comparison;

/// A PENZ file (no header) of an `n × n` grid with spacing `step`, starting
/// `dx` east of the origin, elevations `f(x, y)`.
fn penz(name: &str, n: usize, step: f64, dx: f64, f: impl Fn(f64, f64) -> f64) -> std::path::PathBuf {
    let mut s = String::new();
    for i in 0..n {
        for j in 0..n {
            let (x, y) = (dx + i as f64 * step, j as f64 * step);
            s.push_str(&format!("{},{:.3},{:.3},{:.4}\n", i * n + j + 1, E0 + x, N0 + y, f(x, y)));
        }
    }
    let p = temp(name);
    std::fs::write(&p, s).unwrap();
    p
}

/// Ground (the mound of [`pnezd`], 100 × 100 m) and a sloping platform
/// design on a coarser grid shifted 20 m east (overlap 80 × 100 m).
fn ground_and_design(app: &mut OpenCADStudio, tag: &str) {
    let ground = pnezd(&format!("vol_ground_{tag}.csv"), 21);
    let design = penz(&format!("vol_design_{tag}.csv"), 11, 10.0, 20.0, |x, _| 11.0 + 0.01 * x);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Terreno \"{}\"", ground.display()));
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Proyecto \"{}\" FORMAT PENZ", design.display()));
    assert_eq!(errors(app), "");
}

fn hatch_area(h: &document::entities::Hatch) -> f64 {
    h.paths
        .iter()
        .flat_map(|p| p.edges.iter())
        .map(|e| match e {
            document::entities::BoundaryEdge::Polyline(pl) => {
                let v = &pl.vertices;
                let n = v.len();
                (0..n).map(|k| v[k].x * v[(k + 1) % n].y - v[(k + 1) % n].x * v[k].y).sum::<f64>() / 2.0
            }
            _ => 0.0,
        })
        .sum::<f64>()
        .abs()
}

#[test]
fn volume_between_two_surfaces_is_stored_drawn_and_exact() {
    let mut app = fresh();
    let i = app.active_tab;
    ground_and_design(&mut app, "two");
    let _ = app.dispatch_command("GEOSURFACE VOLUME Movimiento Terreno Proyecto");
    assert_eq!(errors(&app), "");
    let def = read_volume(&app.tabs[i].scene.session.document, "Movimiento").expect("stored");
    assert_eq!((def.base.as_str(), def.comparison.clone()), ("Terreno", Comparison::Surface("Proyecto".into())));
    // The results are the engine's, on the cached surfaces.
    let tins = app.surface_tins(i);
    let get = |n: &str| tins.iter().find(|(m, _)| m == n).unwrap().1.clone();
    let expect = get("Terreno").difference(ocs_geo::surface::Reference::Surface(&get("Proyecto"))).unwrap().cut_fill();
    assert_eq!(def.result, expect);
    let r = def.result;
    assert!((r.area_2d - 80.0 * 100.0).abs() < 1e-6, "{r:?}");
    assert!(r.cut > 100.0 && r.fill > 100.0, "the mound is cut, the edges filled: {r:?}");
    assert!((r.cut_area + r.fill_area - r.area_2d).abs() < 1e-6);
    // Drawn: one cut and one fill hatch whose areas are the results, a border.
    let h: Vec<&document::entities::Hatch> = app.tabs[i]
        .scene
        .session.document
        .entities()
        .filter_map(|e| match e {
            EntityType::Hatch(h) => Some(&**h),
            _ => None,
        })
        .collect();
    let on = |l: &str| h.iter().filter(|x| x.common.layer == l).collect::<Vec<_>>();
    assert_eq!((on("SURF-Movimiento-CUT").len(), on("SURF-Movimiento-FILL").len()), (1, 1));
    assert!((hatch_area(on("SURF-Movimiento-CUT")[0]) - r.cut_area).abs() < 1e-3);
    assert!((hatch_area(on("SURF-Movimiento-FILL")[0]) - r.fill_area).abs() < 1e-3);
    assert!(surface_entities(&app, "Movimiento").iter().any(|(l, _)| l == "SURF-Movimiento-BORDER"));
    // The volume is not a surface.
    assert!(read(&app.tabs[i].scene.session.document, "Movimiento").is_none());
    assert_eq!(app.surface_tins(i).len(), 2);
    assert_eq!(app.volume_tins(i).len(), 1);
}

#[test]
fn volume_against_a_level_matches_the_integral() {
    let mut app = fresh();
    let i = app.active_tab;
    let ground = pnezd("vol_level.csv", 21);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Terreno \"{}\"", ground.display()));
    let _ = app.dispatch_command("GEOSURFACE VOLUME Explanada Terreno 11,5 INTERVAL 0.5");
    assert_eq!(errors(&app), "");
    let def = read_volume(&app.tabs[i].scene.session.document, "Explanada").unwrap();
    assert_eq!(def.comparison, Comparison::Level(11.5));
    // Net = integral of (11.5 - z) over the surface = 11.5 A - V(z).
    let tin = app.surface_tins(i)[0].1.clone();
    let vz: f64 = tin
        .triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|k| tin.vertices[k as usize]);
            let area = ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() / 2.0;
            area * (a[2] + b[2] + c[2]) / 3.0
        })
        .sum();
    let net = 11.5 * tin.stats().area_2d - vz;
    assert!((def.result.net() - net).abs() < 1e-6 * net.abs().max(1.0), "{} vs {net}", def.result.net());
    // INTERVAL draws lines of equal dz.
    assert!(surface_entities(&app, "Explanada").iter().any(|(l, _)| l == "SURF-Explanada-DZ"));
}

#[test]
fn volume_rebuild_restyles_follows_the_surfaces_and_undoes_in_one_step() {
    let mut app = fresh();
    let i = app.active_tab;
    ground_and_design(&mut app, "rebuild");
    let _ = app.dispatch_command("GEOSURFACE VOLUME V Terreno Proyecto");
    let first = read_volume(&app.tabs[i].scene.session.document, "V").unwrap();
    let n = surface_entities(&app, "V").len();
    let _ = app.dispatch_command("GEOSURFACE REBUILD V INTERVAL 0.25 SHOW CUTFILL,CONTOURS");
    assert_eq!(errors(&app), "");
    let ents = surface_entities(&app, "V");
    assert!(ents.iter().any(|(l, _)| l == "SURF-V-DZ") && !ents.iter().any(|(l, _)| l == "SURF-V-BORDER"));
    let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
    assert_eq!(surface_entities(&app, "V").len(), n);
    assert_eq!(read_volume(&app.tabs[i].scene.session.document, "V").unwrap(), first);
    // The design changes (a platform 1 m higher): REBUILD recomputes from it.
    let higher = penz("vol_design_higher.csv", 11, 10.0, 20.0, |x, _| 12.0 + 0.01 * x);
    let _ = app.dispatch_command("GEOSURFACE ERASE Proyecto");
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Proyecto \"{}\" FORMAT PENZ", higher.display()));
    let _ = app.dispatch_command("GEOSURFACE REBUILD V");
    assert_eq!(errors(&app), "");
    let again = read_volume(&app.tabs[i].scene.session.document, "V").unwrap().result;
    // One metre higher over 8 000 m2: the net grows by 8 000 m3.
    assert!((again.net() - first.result.net() - 8000.0).abs() < 1e-6, "{again:?}");
    // Erase the volume: its drawing goes, the surfaces stay.
    let _ = app.dispatch_command("GEOSURFACE ERASE V");
    assert!(read_volume(&app.tabs[i].scene.session.document, "V").is_none() && surface_entities(&app, "V").is_empty());
    assert_eq!(read_all(&app.tabs[i].scene.session.document).len(), 2);
}

#[test]
fn volume_mistakes_are_reported() {
    let mut app = fresh();
    ground_and_design(&mut app, "bad");
    for (cmd, what) in [
        ("GEOSURFACE VOLUME V Terreno Terreno", "same surface"),
        ("GEOSURFACE VOLUME V Nada Proyecto", "no base"),
        ("GEOSURFACE VOLUME V Terreno Nada", "no comparison"),
        ("GEOSURFACE VOLUME Terreno Terreno Proyecto", "name taken"),
        ("GEOSURFACE VOLUME V Terreno Proyecto INTERVAL -1", "bad interval"),
        ("GEOSURFACE VOLUME V Terreno Proyecto SHOW FOO", "bad show"),
    ] {
        app.command_line.last_error = None;
        let n = app.tabs[app.active_tab].scene.session.document.entities().count();
        let _ = app.dispatch_command(cmd);
        assert!(!errors(&app).is_empty(), "{what}");
        assert_eq!(app.tabs[app.active_tab].scene.session.document.entities().count(), n, "{what}: nothing drawn");
    }
    // Too few words: the usage, nothing drawn.
    let n = app.tabs[app.active_tab].scene.session.document.entities().count();
    let _ = app.dispatch_command("GEOSURFACE VOLUME V Terreno");
    assert_eq!(app.tabs[app.active_tab].scene.session.document.entities().count(), n);
    // A surface can not take a volume's name.
    let _ = app.dispatch_command("GEOSURFACE VOLUME V Terreno Proyecto");
    app.command_line.last_error = None;
    let f = pnezd("vol_bad_again.csv", 5);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE V \"{}\"", f.display()));
    assert!(!errors(&app).is_empty());
    assert!(read_volume(&app.tabs[app.active_tab].scene.session.document, "V").is_some());
    // Disjoint surfaces.
    let far = penz("vol_far.csv", 5, 10.0, 5000.0, |_, _| 0.0);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Lejos \"{}\" FORMAT PENZ", far.display()));
    app.command_line.last_error = None;
    let _ = app.dispatch_command("GEOSURFACE VOLUME W Terreno Lejos");
    assert!(!errors(&app).is_empty() && read_volume(&app.tabs[app.active_tab].scene.session.document, "W").is_none());
}

#[test]
fn volumes_survive_dwg_and_dxf_and_the_status_shows_dz() {
    for ext in ["dwg", "dxf"] {
        let mut app = fresh();
        ground_and_design(&mut app, ext);
        let _ = app.dispatch_command("GEOSURFACE VOLUME Mov Terreno Proyecto INTERVAL 0.5");
        let before = read_volume(&app.tabs[app.active_tab].scene.session.document, "Mov").unwrap();
        let n = surface_entities(&app, "Mov").len();
        let path = temp(&format!("volume.{ext}"));
        let r = app.automation_op(&serde_json::json!({"op": "save", "path": path}).to_string());
        assert_eq!(r["ok"], true, "{r}");
        let mut back = OpenCADStudio::new_for_test();
        let r = back.automation_op(&serde_json::json!({"op": "open", "path": path}).to_string());
        assert_eq!(r["ok"], true, "{r}");
        let i = back.active_tab;
        assert_eq!(read_volume(&back.tabs[i].scene.session.document, "Mov").expect(ext), before, "{ext}");
        assert_eq!(surface_entities(&back, "Mov").len(), n, "{ext}");
        // The status bar: the surface elevation, then the volume's dz.
        let at = glam::DVec3::new(E0 + 50.0, N0 + 50.0, 0.0);
        let (label, _) = back.geo_status_with_cursor(i, at).unwrap();
        let label: String = label.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect();
        let tins = back.surface_tins(i);
        let z = |n: &str| tins.iter().find(|(m, _)| m == n).unwrap().1.elevation_at(at.x, at.y).unwrap();
        let dz = z("Proyecto") - z("Terreno");
        assert!(label.contains("Terreno") && label.contains(&volume::signed(dz)) && label.ends_with("Mov"), "{ext}: {label}");
        // Recomputing the reopened volume gives the same results.
        let _ = back.dispatch_command("GEOSURFACE REBUILD Mov");
        assert_eq!(read_volume(&back.tabs[i].scene.session.document, "Mov").unwrap(), before, "{ext}: recomputed");
    }
}

#[test]
fn the_dialog_computes_shows_and_erases_volumes() {
    use crate::ui::window::geo_surface::{CompareChoice, SurfaceMsg as M};
    let mut app = fresh();
    let i = app.active_tab;
    ground_and_design(&mut app, "dialog");
    // The ribbon's command opens the dialog on the new-volume form.
    let _ = app.dispatch_command("GEOSURFACE VOLUME");
    assert_eq!(app.active_modal, Some(crate::app::ModalKind::GeoSurface));
    let st = app.geo.surface_panel.as_ref().unwrap();
    assert!(st.creating_volume && !st.creating);
    assert_eq!((st.vol_base.as_deref(), st.vol_compare.clone()), (Some("Terreno"), Some(CompareChoice(Some("Proyecto".into())))));
    let _ = app.update(Message::GeoSurface(M::VolName("Balance".into())));
    let _ = app.update(Message::GeoSurface(M::VolInterval("1".into())));
    let _ = app.update(Message::GeoSurface(M::VolShow(volume::SHOW_CONTOURS, true)));
    let _ = app.update(Message::GeoSurface(M::VolCreate));
    let st = app.geo.surface_panel.as_ref().unwrap();
    assert_eq!(st.note.as_ref().map(|n| n.0), Some(true), "{:?}", st.note);
    assert_eq!((st.selected.as_deref(), st.creating_volume), (Some("Balance"), false));
    assert_eq!(st.volumes.len(), 1);
    let row = &st.volumes[0];
    let def = read_volume(&app.tabs[i].scene.session.document, "Balance").unwrap();
    assert_eq!((row.cut, row.fill, row.comparison.as_str()), (def.result.cut, def.result.fill, "Proyecto"));
    assert!(surface_entities(&app, "Balance").iter().any(|(l, _)| l == "SURF-Balance-DZ"));
    // Against a level, from the form.
    let _ = app.update(Message::GeoSurface(M::NewVolume));
    let _ = app.update(Message::GeoSurface(M::VolName("Plataforma".into())));
    let _ = app.update(Message::GeoSurface(M::VolCompare(CompareChoice(None))));
    let _ = app.update(Message::GeoSurface(M::VolLevel("12,25".into())));
    let _ = app.update(Message::GeoSurface(M::VolCreate));
    assert_eq!(app.geo.surface_panel.as_ref().unwrap().note.as_ref().map(|n| n.0), Some(true));
    assert_eq!(read_volume(&app.tabs[i].scene.session.document, "Plataforma").unwrap().comparison, Comparison::Level(12.25));
    // Restyle the selected volume, then erase it.
    let _ = app.update(Message::GeoSurface(M::VolShow(volume::SHOW_VBORDER, false)));
    let _ = app.update(Message::GeoSurface(M::VolApply));
    assert_eq!(read_volume(&app.tabs[i].scene.session.document, "Plataforma").unwrap().show & volume::SHOW_VBORDER, 0);
    let _ = app.update(Message::GeoSurface(M::Erase));
    assert!(read_volume(&app.tabs[i].scene.session.document, "Plataforma").is_none());
    assert_eq!(app.geo.surface_panel.as_ref().unwrap().volumes.len(), 1);
    // A missing name is reported.
    let _ = app.update(Message::GeoSurface(M::NewVolume));
    let _ = app.update(Message::GeoSurface(M::VolCreate));
    assert_eq!(app.geo.surface_panel.as_ref().unwrap().note.as_ref().map(|n| n.0), Some(false));
}

// ── Phase S6: large surfaces (measurement, run on demand in release) ────

/// `cargo test --release --lib s6_large_surface_costs -- --ignored --nocapture`
#[test]
#[ignore = "measurement; run in release"]
fn s6_large_surface_costs() {
    use std::time::Instant;
    let n: usize = std::env::var("S6_N").ok().and_then(|v| v.parse().ok()).unwrap_or(500);
    let f = penz("s6_big.csv", n, 1.0, 0.0, |x, y| 10.0 + 3.0 * (x / 37.0).sin() + 2.0 * (y / 23.0).cos());
    let mut app = fresh();
    let i = app.active_tab;
    let t = Instant::now();
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Big \"{}\" FORMAT PENZ INTERVAL 0.5 SHOW TIN,BORDER,MAJOR,MINOR", f.display()));
    assert_eq!(errors(&app), "");
    eprintln!("[s6] {} points: create {:.2} s", n * n, t.elapsed().as_secs_f64());
    app.tabs[i].scene.fit_all();
    let bounds = iced::Rectangle { x: 0.0, y: 0.0, width: 1600.0, height: 900.0 };
    let (view_rot, eye) = {
        let c = app.tabs[i].scene.view_state.camera.borrow();
        (c.view_proj_rte(bounds), c.eye())
    };
    let p = iced::Point::new(800.0, 450.0);
    // First call builds the interaction caches.
    let t = Instant::now();
    let first = app.tabs[i].scene.solid_click_hit(p, view_rot, eye, bounds, None);
    eprintln!("[s6] first click {:.1} ms -> {first:?}", t.elapsed().as_secs_f64() * 1000.0);
    for (what, hover) in [("click", false), ("hover", true)] {
        let t = Instant::now();
        let k = 20;
        for j in 0..k {
            let q = iced::Point::new(500.0 + j as f32 * 30.0, 450.0);
            let _ = if hover {
                app.tabs[i].scene.solid_hover_hit(q, view_rot, eye, bounds, None)
            } else {
                app.tabs[i].scene.solid_click_hit(q, view_rot, eye, bounds, None)
            };
        }
        eprintln!("[s6] {what} {:.2} ms each", t.elapsed().as_secs_f64() * 1000.0 / k as f64);
    }
    for (ext, show) in [("dwg", ""), ("dxf", ""), ("dwg", "BORDER,MAJOR,MINOR"), ("dxf", "BORDER,MAJOR,MINOR")] {
        if !show.is_empty() {
            let _ = app.dispatch_command(&format!("GEOSURFACE REBUILD Big SHOW {show}"));
        }
        eprint!("[s6] SHOW {} ", if show.is_empty() { "TIN,BORDER,MAJOR,MINOR" } else { show });
        let path = temp(&format!("s6_big.{ext}"));
        let t = Instant::now();
        let r = app.automation_op(&serde_json::json!({"op": "save", "path": path}).to_string());
        assert_eq!(r["ok"], true);
        let save = t.elapsed().as_secs_f64();
        let size = std::fs::metadata(&path).unwrap().len() as f64 / 1e6;
        let mut back = OpenCADStudio::new_for_test();
        let t = Instant::now();
        let r = back.automation_op(&serde_json::json!({"op": "open", "path": path}).to_string());
        assert_eq!(r["ok"], true);
        eprintln!("[s6] {ext}: {size:.1} MB, save {save:.2} s, open {:.2} s", t.elapsed().as_secs_f64());
    }
    // The pieces: points stored, mesh vertices, contour vertices.
    let doc = &app.tabs[i].scene.session.document;
    let (mut mesh_v, mut mesh_f, mut lw_v) = (0usize, 0usize, 0usize);
    for e in doc.entities() {
        match e {
            EntityType::PolyfaceMesh(m) => {
                mesh_v += m.vertices.len();
                mesh_f += m.faces.len();
            }
            EntityType::LwPolyline(l) => lw_v += l.vertices.len(),
            _ => {}
        }
    }
    eprintln!("[s6] stored points {}, mesh vertices {mesh_v} faces {mesh_f}, contour vertices {lw_v}", read(doc, "Big").unwrap().points.len());
}

#[test]
fn large_surfaces_skip_the_triangle_mesh_unless_asked() {
    let n = 321; // 103 041 points > LARGE_SURFACE
    let f = penz("s6_large_default.csv", n, 1.0, 0.0, |x, y| 10.0 + 0.01 * x + 0.02 * y);
    let mut app = fresh();
    let i = app.active_tab;
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Grande \"{}\" FORMAT PENZ INTERVAL 1", f.display()));
    assert_eq!(errors(&app), "");
    let def = read(&app.tabs[i].scene.session.document, "Grande").unwrap();
    assert_eq!(def.show & SHOW_TIN, 0, "no mesh by default");
    assert_eq!(def.show, SHOW_DEFAULT & !SHOW_TIN);
    let ents = surface_entities(&app, "Grande");
    assert!(!ents.iter().any(|(_, k)| *k == "mesh") && ents.iter().any(|(_, k)| *k == "border"));
    // The surface still answers elevations (from its points, not the mesh).
    assert!(app.surface_elevation(i, E0 + 100.0, N0 + 100.0).is_some());
    // Asked for: drawn.
    let _ = app.dispatch_command("GEOSURFACE REBUILD Grande SHOW TIN,BORDER");
    assert!(surface_entities(&app, "Grande").iter().any(|(_, k)| *k == "mesh"));
    let _ = app.dispatch_command("GEOSURFACE ERASE Grande");
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Grande \"{}\" FORMAT PENZ INTERVAL 1 SHOW TIN", f.display()));
    assert_eq!(read(&app.tabs[i].scene.session.document, "Grande").unwrap().show, SHOW_TIN);
    // A small surface keeps the full default.
    let small = pnezd("s6_small_default.csv", 10);
    let _ = app.dispatch_command(&format!("GEOSURFACE CREATE Chica \"{}\"", small.display()));
    assert_eq!(read(&app.tabs[i].scene.session.document, "Chica").unwrap().show, SHOW_DEFAULT);
}

#[test]
fn the_dialog_leaves_show_to_the_large_surface_default_until_touched() {
    use crate::ui::window::geo_surface::SurfaceMsg as M;
    let mut app = fresh();
    let _ = app.dispatch_command("GEOSURFACE NEW");
    let s = app.geo.surface_panel.as_ref().unwrap();
    assert!(!panel_options(s).contains("SHOW"), "untouched new form: no SHOW");
    let _ = app.update(Message::GeoSurface(M::Show(SHOW_EDGES, true)));
    let s = app.geo.surface_panel.as_ref().unwrap();
    assert!(panel_options(s).contains(&format!("SHOW {}", show_text(SHOW_DEFAULT | SHOW_EDGES))));
}
