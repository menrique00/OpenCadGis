//! Phase 8 — CRS validation against an independent implementation.
//!
//! `fixtures/proj_reference.csv` holds coordinates computed by PROJ (through
//! pyproj, see `fixtures/make_proj_reference.py`) for every projected system
//! of the catalogue and for all 120 UTM zones. These tests check that
//! ocs_geo (proj4rs) gives the same numbers, forward and inverse, and that
//! round trips do not drift.

use ocs_geo::crs::utm::{utm_zone, Hemisphere};
use ocs_geo::crs::{CrsCatalog, Transformer};

/// 1 mm: well below drawing precision and the map's pixel size.
const TOL_M: f64 = 0.001;
/// ≈ 1 mm on the ground.
const TOL_DEG: f64 = 1e-8;

struct Row {
    crs: String,
    lon: f64,
    lat: f64,
    x: f64,
    y: f64,
}

fn reference() -> Vec<Row> {
    let text = include_str!("fixtures/proj_reference.csv");
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("crs,"))
        .map(|l| {
            let f: Vec<&str> = l.split(',').collect();
            Row {
                crs: f[0].to_string(),
                lon: f[1].parse().unwrap(),
                lat: f[2].parse().unwrap(),
                x: f[3].parse().unwrap(),
                y: f[4].parse().unwrap(),
            }
        })
        .collect()
}

fn transformers(cat: &CrsCatalog, id: &str) -> (Transformer, Transformer) {
    let fwd = Transformer::from_ids(cat, "EPSG:4326", id).unwrap_or_else(|e| panic!("{id}: {e}"));
    let inv = fwd.inverse();
    (fwd, inv)
}

#[test]
fn every_reference_point_matches_proj_forward_and_inverse() {
    let cat = CrsCatalog::builtin();
    let rows = reference();
    assert!(rows.len() > 1400, "fixture has {} rows", rows.len());
    let (mut worst_m, mut worst_deg) = (0.0f64, 0.0f64);
    let mut systems = std::collections::BTreeSet::new();
    for r in &rows {
        systems.insert(r.crs.clone());
        let (fwd, inv) = transformers(&cat, &r.crs);
        let (x, y) = fwd.transform(r.lon, r.lat).unwrap();
        let d = (x - r.x).abs().max((y - r.y).abs());
        assert!(d < TOL_M, "{} ({}, {}): ({x}, {y}) vs PROJ ({}, {}), {d} m", r.crs, r.lon, r.lat, r.x, r.y);
        let (lon, lat) = inv.transform(r.x, r.y).unwrap();
        let e = (lon - r.lon).abs().max((lat - r.lat).abs());
        assert!(e < TOL_DEG, "{} inverse ({}, {}): ({lon}, {lat}), {e}°", r.crs, r.x, r.y);
        worst_m = worst_m.max(d);
        worst_deg = worst_deg.max(e);
    }
    // 120 UTM zones + the projected systems of the catalogue.
    assert!(systems.len() >= 124, "{} systems", systems.len());
    eprintln!("{} points, {} systems: worst forward {worst_m:.2e} m, worst inverse {worst_deg:.2e}°", rows.len(), systems.len());
}

#[test]
fn web_mercator_and_wgs84_known_values() {
    let cat = CrsCatalog::builtin();
    let (fwd, inv) = transformers(&cat, "EPSG:3857");
    // Exact values of the spherical Mercator on the WGS 84 semi-major axis.
    let half = std::f64::consts::PI * 6_378_137.0;
    for (lon, lat, x, y) in [
        (0.0, 0.0, 0.0, 0.0),
        (180.0, 0.0, half, 0.0),
        (-180.0, 0.0, -half, 0.0),
        (90.0, 0.0, half / 2.0, 0.0),
        (0.0, 85.051_128_779_806_59, 0.0, half),
    ] {
        let (gx, gy) = fwd.transform(lon, lat).unwrap();
        assert!((gx - x).abs() < 1e-6 && (gy - y).abs() < 1e-3, "({lon}, {lat}) → ({gx}, {gy})");
        let (glon, glat) = inv.transform(x, y).unwrap();
        assert!((glon - lon).abs() < 1e-9 && (glat - lat).abs() < 1e-9, "({x}, {y}) → ({glon}, {glat})");
    }
}

#[test]
fn round_trips_do_not_drift_over_the_world() {
    let cat = CrsCatalog::builtin();
    let (merc, merc_inv) = transformers(&cat, "EPSG:3857");
    let mut worst = 0.0f64;
    for lat in (-80..=84).step_by(4) {
        for lon in (-177..=177).step_by(6) {
            let (lon, lat) = (lon as f64 + 0.123_456, (lat as f64 + 0.654_321).min(84.0));
            let zone = utm_zone(lon, lat).unwrap();
            let utm = Transformer::new(&cat.get("EPSG:4326").unwrap(), &zone.crs_def()).unwrap();
            let back = utm.inverse();
            // 100 round trips: errors must not accumulate.
            let (mut a, mut b) = (lon, lat);
            for _ in 0..100 {
                let (x, y) = utm.transform(a, b).unwrap();
                (a, b) = back.transform(x, y).unwrap();
            }
            worst = worst.max((a - lon).abs().max((b - lat).abs()));
            let (mut a, mut b) = (lon, lat);
            for _ in 0..100 {
                let (x, y) = merc.transform(a, b).unwrap();
                (a, b) = merc_inv.transform(x, y).unwrap();
            }
            worst = worst.max((a - lon).abs().max((b - lat).abs()));
        }
    }
    assert!(worst < 1e-9, "worst drift after 100 round trips: {worst:e}°");
}

#[test]
fn detected_zone_and_hemisphere_are_the_ones_proj_projects_best() {
    // For points across the globe, the detected zone is the one whose
    // central meridian is nearest (outside the Norway/Svalbard exceptions),
    // and its projection is on the right side of the equator.
    let cat = CrsCatalog::builtin();
    let wgs = cat.get("EPSG:4326").unwrap();
    for lat in [-79.0, -45.0, -0.1, 0.0, 0.1, 23.5, 50.0, 55.9, 64.1, 71.9] {
        for lon in (-179..180).step_by(7) {
            let lon = lon as f64 + 0.5;
            let z = utm_zone(lon, lat).unwrap();
            assert_eq!(z.hemisphere, if lat >= 0.0 { Hemisphere::North } else { Hemisphere::South });
            assert!((lon - z.central_meridian()).abs() <= 3.0 + 1e-9, "({lon}, {lat}) → {}", z.label());
            let (x, y) = Transformer::new(&wgs, &z.crs_def()).unwrap().transform(lon, lat).unwrap();
            assert!((166_000.0..834_000.0).contains(&x), "{}: E {x}", z.label());
            assert!((0.0..10_000_000.0).contains(&y), "{}: N {y}", z.label());
        }
    }
}

