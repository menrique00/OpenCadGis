use super::*;

/// UTM-sized origin (Boca del Río), so precision is tested at real magnitudes.
const E0: f64 = 800_000.0;
const N0: f64 = 2_117_000.0;

/// Deterministic pseudo-random numbers in [0, 1).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Jittered grid of `n × n` points spaced `step`, elevation from `f`.
fn grid(n: usize, step: f64, f: impl Fn(f64, f64) -> f64) -> Vec<[f64; 3]> {
    let mut rng = Lcg(7);
    let mut pts = Vec::new();
    for i in 0..n {
        for j in 0..n {
            let jitter = |r: &mut Lcg| if i == 0 || j == 0 || i == n - 1 || j == n - 1 { 0.0 } else { (r.next() - 0.5) * step * 0.4 };
            let x = E0 + i as f64 * step + jitter(&mut rng);
            let y = N0 + j as f64 * step + jitter(&mut rng);
            pts.push([x, y, f(x - E0, y - N0)]);
        }
    }
    pts
}

fn plane(x: f64, y: f64) -> f64 {
    100.0 + 0.05 * x + 0.02 * y
}

#[test]
fn a_plane_is_reproduced_exactly() {
    let pts = grid(21, 5.0, plane);
    let (tin, report) = Tin::build(&pts, &BuildOptions::default()).unwrap();
    assert_eq!(report.input, 441);
    assert_eq!((report.duplicates, report.invalid), (0, 0));
    assert_eq!(tin.vertices.len(), 441);
    // A convex point set of n points with h on the hull has 2n − h − 2 triangles.
    assert_eq!(tin.triangles.len(), 2 * 441 - 80 - 2);
    let mut rng = Lcg(3);
    for _ in 0..500 {
        let (x, y) = (E0 + rng.next() * 100.0, N0 + rng.next() * 100.0);
        let z = tin.elevation_at(x, y).expect("inside");
        assert!((z - plane(x - E0, y - N0)).abs() < 1e-9, "{z}");
        let s = tin.slope_at(x, y).unwrap();
        assert!((s.grade - 0.05f64.hypot(0.02)).abs() < 1e-9, "{s:?}");
        // Downhill points to −x (west) and a little to −y (south): ≈ 248.2°.
        let expected = (-0.05f64).atan2(-0.02).to_degrees().rem_euclid(360.0);
        assert!((s.aspect_deg - expected).abs() < 1e-6, "{s:?} vs {expected}");
    }
    let st = tin.stats();
    assert!((st.area_2d - 100.0 * 100.0).abs() < 1e-6, "{}", st.area_2d);
    let k = (1.0 + 0.05f64 * 0.05 + 0.02 * 0.02).sqrt();
    assert!((st.area_3d - 10_000.0 * k).abs() < 1e-6, "{}", st.area_3d);
    assert!((st.min_z - 100.0).abs() < 1e-12 && (st.max_z - plane(100.0, 100.0)).abs() < 1e-12);
    assert_eq!(st.extents, [E0, N0, E0 + 100.0, N0 + 100.0]);
}

#[test]
fn vertices_keep_the_input_coordinates_bit_for_bit() {
    let pts = grid(15, 3.3, plane);
    let (tin, _) = Tin::build(&pts, &BuildOptions::default()).unwrap();
    let input: std::collections::HashSet<[u64; 3]> = pts.iter().map(|p| p.map(f64::to_bits)).collect();
    assert!(tin.vertices.iter().all(|v| input.contains(&v.map(f64::to_bits))));
}

#[test]
fn queries_outside_the_surface_answer_none() {
    let (tin, _) = Tin::build(&grid(5, 10.0, plane), &BuildOptions::default()).unwrap();
    assert_eq!(tin.elevation_at(E0 - 0.5, N0 + 5.0), None);
    assert_eq!(tin.elevation_at(E0 + 50.0, N0 + 5.0), None);
    assert_eq!(tin.elevation_at(f64::NAN, N0), None);
    // On the border and on a vertex.
    assert!((tin.elevation_at(E0, N0 + 20.0).unwrap() - plane(0.0, 20.0)).abs() < 1e-9);
    assert!((tin.elevation_at(E0 + 40.0, N0 + 40.0).unwrap() - plane(40.0, 40.0)).abs() < 1e-9);
}

#[test]
fn duplicates_follow_the_policy_and_bad_points_are_counted() {
    // An exact 4 × 4 grid (the `grid` helper jitters interior points).
    let mut pts: Vec<[f64; 3]> = (0..16).map(|k| [E0 + (k / 4) as f64 * 10.0, N0 + (k % 4) as f64 * 10.0, 50.0]).collect();
    pts.push([E0 + 10.0005, N0 + 10.0, 60.0]); // within 1 mm of a grid point
    pts.push([E0 + 10.0, N0 + 10.0004, 70.0]);
    pts.push([f64::NAN, N0, 1.0]);
    pts.push([E0, N0, f64::INFINITY]);
    let at = |policy| {
        let opts = BuildOptions { duplicates: policy, ..Default::default() };
        let (tin, r) = Tin::build(&pts, &opts).unwrap();
        assert_eq!((r.input, r.invalid, r.duplicates), (20, 2, 2));
        assert_eq!(tin.vertices.len(), 16);
        tin.elevation_at(E0 + 10.0, N0 + 10.0).unwrap()
    };
    assert!((at(DuplicatePolicy::First) - 50.0).abs() < 1e-9);
    assert!((at(DuplicatePolicy::Last) - 70.0).abs() < 1e-9);
    assert!((at(DuplicatePolicy::Average) - 60.0).abs() < 1e-9);
}

#[test]
fn degenerate_inputs_are_refused() {
    assert_eq!(Tin::build(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]], &BuildOptions::default()).unwrap_err(), SurfaceError::TooFewPoints(2));
    let dup = [[E0, N0, 1.0], [E0, N0, 2.0], [E0 + 1.0, N0, 3.0]];
    assert_eq!(Tin::build(&dup, &BuildOptions::default()).unwrap_err(), SurfaceError::TooFewPoints(2));
    let line: Vec<[f64; 3]> = (0..10).map(|i| [E0 + i as f64, N0 + 2.0 * i as f64, 0.0]).collect();
    assert_eq!(Tin::build(&line, &BuildOptions::default()).unwrap_err(), SurfaceError::Collinear);
}

#[test]
fn the_maximum_edge_length_stops_the_hull_bridging_gaps() {
    // Two 30 m patches 200 m apart: the plain triangulation joins them.
    let mut pts = grid(4, 10.0, plane);
    pts.extend(grid(4, 10.0, plane).into_iter().map(|p| [p[0] + 230.0, p[1], p[2]]));
    let (all, _) = Tin::build(&pts, &BuildOptions::default()).unwrap();
    assert!(all.elevation_at(E0 + 130.0, N0 + 15.0).is_some(), "bridged");
    let opts = BuildOptions { max_edge_length: Some(20.0), ..Default::default() };
    let (tin, r) = Tin::build(&pts, &opts).unwrap();
    assert!(r.removed_by_edge_length > 0);
    assert_eq!(tin.elevation_at(E0 + 130.0, N0 + 15.0), None, "gap left open");
    assert!((tin.stats().area_2d - 2.0 * 900.0).abs() < 1e-6);
    let opts = BuildOptions { max_edge_length: Some(1.0), ..Default::default() };
    assert_eq!(Tin::build(&pts, &opts).unwrap_err(), SurfaceError::Empty);
}

#[test]
fn outer_boundary_and_holes_remove_triangles() {
    let pts = grid(11, 10.0, plane); // 100 × 100 m, no jitter at the border
    let square = |x0: f64, y0: f64, s: f64| vec![[E0 + x0, N0 + y0], [E0 + x0 + s, N0 + y0], [E0 + x0 + s, N0 + y0 + s], [E0 + x0, N0 + y0 + s]];
    let opts = BuildOptions { boundary: Some(square(0.0, 0.0, 50.0)), holes: vec![square(20.0, 20.0, 10.0)], ..Default::default() };
    let (tin, r) = Tin::build(&pts, &opts).unwrap();
    assert!(r.removed_by_boundary > 0);
    assert!(tin.elevation_at(E0 + 10.0, N0 + 10.0).is_some());
    assert_eq!(tin.elevation_at(E0 + 75.0, N0 + 75.0), None, "outside the boundary");
    assert_eq!(tin.elevation_at(E0 + 25.0, N0 + 25.0), None, "inside the hole");
    // The jittered interior makes the clipped area approximate.
    let a = tin.stats().area_2d;
    assert!((a - (2500.0 - 100.0)).abs() < 400.0, "{a}");
    // Border: the outer outline and the hole's.
    assert!(tin.border_edges().len() >= 8);
}

#[test]
fn plane_contours_are_exact_straight_lines() {
    let (tin, _) = Tin::build(&grid(21, 5.0, plane), &BuildOptions::default()).unwrap();
    let opts = ContourOptions { interval: 0.5, base: 0.0, major_every: 4 };
    let c = tin.contours(&opts).unwrap();
    // z goes from 100 to 107. Levels 100.0 and 107.0 only touch a corner
    // vertex, which is not a line: 100.5 … 106.5, one polyline each.
    assert_eq!(c.first().unwrap().elevation, 100.5);
    assert_eq!(c.last().unwrap().elevation, 106.5);
    assert_eq!(c.len(), 13, "one polyline per level");
    for line in &c {
        assert!(!line.closed);
        assert_eq!(line.major, (line.elevation * 2.0) as i64 % 4 == 0);
        for p in &line.points {
            assert_eq!(p[2], line.elevation);
            assert!((plane(p[0] - E0, p[1] - N0) - line.elevation).abs() < 1e-9, "{p:?}");
        }
    }
}

#[test]
fn cone_contours_are_closed_rings() {
    // z = distance to the centre: contours are circles of radius z.
    let (cx, cy) = (100.0, 100.0);
    let pts = grid(81, 2.5, |x, y| (x - cx).hypot(y - cy));
    let (tin, _) = Tin::build(&pts, &BuildOptions::default()).unwrap();
    let c = tin.contours(&ContourOptions { interval: 10.0, base: 0.0, major_every: 5 }).unwrap();
    for level in [10.0, 20.0, 50.0, 90.0] {
        let rings: Vec<_> = c.iter().filter(|c| c.elevation == level).collect();
        assert_eq!(rings.len(), 1, "{level}");
        assert!(rings[0].closed, "{level}");
        for p in &rings[0].points {
            let r = (p[0] - E0 - cx).hypot(p[1] - N0 - cy);
            // Linear facets under-estimate a cone only near its apex.
            assert!((r - level).abs() < 0.03 * level + 0.5, "{level}: r = {r}");
        }
    }
    assert!(c.iter().find(|c| c.elevation == 50.0).unwrap().major);
    // Beyond the inscribed circle the contours are cut by the square border.
    assert!(c.iter().any(|c| c.elevation == 120.0 && !c.closed));
    assert_eq!(tin.contours(&ContourOptions { interval: 0.0, ..Default::default() }).unwrap_err(), SurfaceError::InvalidInterval(0.0));
}

#[test]
fn contours_through_vertices_and_flat_areas_stay_whole() {
    // Integer elevations on a regular grid: levels pass exactly through
    // vertices, and a flat terrace sits at a contour level.
    let pts = grid(11, 1.0, |x, y| (x.round() + y.round()).min(12.0));
    let (tin, _) = Tin::build(&pts, &BuildOptions::default()).unwrap();
    let c = tin.contours(&ContourOptions { interval: 1.0, base: 0.0, major_every: 0 }).unwrap();
    for level in 1..=12 {
        let n = c.iter().filter(|c| c.elevation == level as f64).count();
        assert_eq!(n, 1, "level {level}: {n} pieces");
    }
    assert!(c.iter().all(|c| !c.major));
}

#[test]
fn large_point_clouds_build_quickly() {
    let mut rng = Lcg(11);
    let n = 200_000;
    let pts: Vec<[f64; 3]> = (0..n)
        .map(|_| {
            let (x, y) = (rng.next() * 2000.0, rng.next() * 2000.0);
            [E0 + x, N0 + y, 50.0 + 10.0 * (x / 150.0).sin() * (y / 200.0).cos()]
        })
        .collect();
    let t0 = std::time::Instant::now();
    let (tin, r) = Tin::build(&pts, &BuildOptions::default()).unwrap();
    let build = t0.elapsed();
    let t1 = std::time::Instant::now();
    let contours = tin.contours(&ContourOptions { interval: 1.0, base: 0.0, major_every: 5 }).unwrap();
    let contour_time = t1.elapsed();
    let t2 = std::time::Instant::now();
    let mut q = Lcg(5);
    let hits = (0..100_000).filter(|_| tin.elevation_at(E0 + q.next() * 2000.0, N0 + q.next() * 2000.0).is_some()).count();
    let query = t2.elapsed();
    eprintln!(
        "{n} points ({} duplicates): {} triangles in {build:?}; {} contours in {contour_time:?}; 100 000 queries in {query:?}",
        r.duplicates,
        tin.triangles.len(),
        contours.len()
    );
    assert!(tin.triangles.len() > 2 * (n - r.duplicates) - 2000);
    assert!(hits > 99_000);
}

#[test]
fn smoothing_rounds_corners_and_keeps_ends_and_elevation() {
    let open = Contour { elevation: 12.0, major: true, points: vec![[0.0, 0.0, 12.0], [10.0, 0.0, 12.0], [10.0, 10.0, 12.0]], closed: false };
    let s = open.smoothed(2);
    assert_eq!(s.points.first(), open.points.first());
    assert_eq!(s.points.last(), open.points.last());
    assert!(s.points.len() > open.points.len());
    assert!(s.points.iter().all(|p| p[2] == 12.0) && s.major && s.elevation == 12.0);
    // The corner (10, 0) is cut off.
    assert!(!s.points.contains(&[10.0, 0.0, 12.0]));
    let square = Contour { elevation: 1.0, major: false, points: vec![[0.0, 0.0, 1.0], [4.0, 0.0, 1.0], [4.0, 4.0, 1.0], [0.0, 4.0, 1.0]], closed: true };
    let s = square.smoothed(1);
    assert_eq!(s.points.len(), 8);
    assert!(s.closed && s.points.iter().all(|p| (0.0..=4.0).contains(&p[0]) && (0.0..=4.0).contains(&p[1])));
    assert_eq!(square.smoothed(0), square);
}
