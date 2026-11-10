//! Map engine logic: which tiles a view needs, and the reprojected mesh each
//! tile is drawn with in the drawing's CRS.
//!
//! The drawing never moves: tiles are reprojected **into** the drawing CRS.
//! A tile is a rectangle in the service CRS (usually Web Mercator) but not in
//! the drawing CRS (e.g. UTM 14N), so it is drawn as a grid of small
//! triangles whose vertices are transformed exactly; the subdivision is
//! chosen so the straight edges between vertices stay within a tolerance of
//! the true curved image of the tile ([`tile_mesh`]).

use crate::crs::Transformer;
use crate::tiles::{Extent, TileGrid, TileId};
use crate::GeoError;

/// Boundary samples per view edge when mapping a view into the grid CRS (a
/// rectangle in one CRS is curved in another).
const EDGE_SAMPLES: usize = 8;
/// Finest subdivision of a tile mesh (16 × 16 cells = 512 triangles).
pub const MAX_SUBDIVISIONS: u32 = 16;

/// The tiles one view needs.
#[derive(Debug, Clone, PartialEq)]
pub struct TilePlan {
    pub level: u32,
    /// Nearest to the view centre first, so the middle of the screen loads
    /// first.
    pub tiles: Vec<TileId>,
    /// The view in grid CRS units (bounding box of its reprojected outline).
    pub grid_extent: Extent,
    /// Grid units per screen pixel at the view centre.
    pub grid_units_per_pixel: f64,
}

/// The tiles covering `view` (drawing CRS) displayed on `pixels` (width,
/// height) of screen. The level follows the screen resolution; when that
/// would need more than `max_tiles`, coarser levels are used. `Ok(None)` when
/// the view does not reach the service's grid at all.
pub fn plan_view(
    grid: &TileGrid,
    drawing_to_grid: &Transformer,
    view: &Extent,
    pixels: (u32, u32),
    max_tiles: usize,
) -> Result<Option<TilePlan>, GeoError> {
    if pixels.0 == 0 || pixels.1 == 0 || !view.is_finite() || view.width() <= 0.0 || view.height() <= 0.0 {
        return Ok(None);
    }
    // Outline of the view, sampled, into the grid CRS. Points without an
    // image (beyond the projection's domain) are skipped.
    let mut xs = Vec::with_capacity(EDGE_SAMPLES * 4 + 1);
    let mut ys = Vec::with_capacity(EDGE_SAMPLES * 4 + 1);
    let mut push = |x: f64, y: f64| {
        if let Ok((gx, gy)) = drawing_to_grid.transform(x, y) {
            xs.push(gx);
            ys.push(gy);
        }
    };
    for k in 0..=EDGE_SAMPLES {
        let t = k as f64 / EDGE_SAMPLES as f64;
        let x = view.xmin + t * view.width();
        let y = view.ymin + t * view.height();
        push(x, view.ymin);
        push(x, view.ymax);
        push(view.xmin, y);
        push(view.xmax, y);
    }
    let (cx, cy) = view.center();
    push(cx, cy);
    if xs.len() < 2 {
        return Ok(None);
    }
    let fold = |v: &[f64], f: fn(f64, f64) -> f64, init| v.iter().copied().fold(init, f);
    let grid_extent = Extent::new(
        fold(&xs, f64::min, f64::INFINITY),
        fold(&ys, f64::min, f64::INFINITY),
        fold(&xs, f64::max, f64::NEG_INFINITY),
        fold(&ys, f64::max, f64::NEG_INFINITY),
    );
    let grid_extent = match &grid.extent {
        Some(data) => match data.intersection(&grid_extent) {
            Some(e) => e,
            None => return Ok(None),
        },
        None => grid_extent,
    };
    // Resolution from the reprojected view at its centre (the scale factor
    // between two conformal projections changes slowly across one view).
    let (gw, gh) = (grid_extent.width(), grid_extent.height());
    let grid_units_per_pixel = (gw / pixels.0 as f64).max(gh / pixels.1 as f64);
    let Some(mut level) = grid.level_for_resolution(grid_units_per_pixel) else {
        return Ok(None);
    };
    let min_level = grid.min_level().unwrap_or(level);
    loop {
        let Some(range) = grid.tiles_covering(level, &grid_extent) else {
            return Ok(None);
        };
        if range.len() <= max_tiles || level <= min_level {
            let (gcx, gcy) = grid_extent.center();
            let mut tiles: Vec<TileId> = range.iter().collect();
            tiles.sort_by(|a, b| {
                let d = |t: &TileId| {
                    grid.tile_extent(*t)
                        .map(|e| {
                            let (x, y) = e.center();
                            (x - gcx).powi(2) + (y - gcy).powi(2)
                        })
                        .unwrap_or(f64::INFINITY)
                };
                d(a).total_cmp(&d(b))
            });
            tiles.truncate(max_tiles.max(1));
            return Ok(Some(TilePlan {
                level,
                tiles,
                grid_extent,
                grid_units_per_pixel,
            }));
        }
        // Too many tiles at this level: step to the next coarser one.
        level = grid
            .lods
            .iter()
            .rev()
            .map(|l| l.level)
            .find(|&l| l < level)
            .unwrap_or(min_level);
    }
}

/// One vertex of a tile mesh: drawing-CRS position and texture coordinate
/// (`uv` (0, 0) = the tile's top-left pixel).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshVertex {
    pub pos: [f64; 2],
    pub uv: [f32; 2],
}

/// A tile's mesh in the drawing CRS: a triangle list (3 vertices per
/// triangle) and the subdivision used.
#[derive(Debug, Clone, PartialEq)]
pub struct TileMesh {
    pub vertices: Vec<MeshVertex>,
    pub subdivisions: u32,
    /// Largest distance, in drawing units, between the mesh and the true
    /// reprojected tile, measured at the cell centres.
    pub max_error: f64,
}

/// The mesh of `tile` reprojected with `grid_to_drawing`, subdivided until
/// the mesh is within `tolerance` (drawing units) of the true image of the
/// tile, up to [`MAX_SUBDIVISIONS`]. Pass about half a tile pixel as the
/// tolerance so the deformation stays invisible.
pub fn tile_mesh(
    grid: &TileGrid,
    tile: TileId,
    grid_to_drawing: &Transformer,
    tolerance: f64,
) -> Result<TileMesh, GeoError> {
    let extent = grid.tile_extent(tile).ok_or_else(|| {
        GeoError::Transform(format!("tile {}/{}/{} is not in the grid", tile.level, tile.row, tile.col))
    })?;
    let same_crs = grid_to_drawing.source().id == grid_to_drawing.target().id;
    let mut n = 1;
    loop {
        let points = mesh_points(&extent, n, grid_to_drawing)?;
        let error = if same_crs { 0.0 } else { mesh_error(&extent, n, &points, grid_to_drawing)? };
        if error <= tolerance || n >= MAX_SUBDIVISIONS {
            return Ok(TileMesh {
                vertices: triangulate(&points, n),
                subdivisions: n,
                max_error: error,
            });
        }
        n *= 2;
    }
}

/// `(n + 1)²` transformed lattice points, row-major from the top-left.
fn mesh_points(extent: &Extent, n: u32, t: &Transformer) -> Result<Vec<[f64; 2]>, GeoError> {
    let mut out = Vec::with_capacity(((n + 1) * (n + 1)) as usize);
    for j in 0..=n {
        let y = extent.ymax - extent.height() * j as f64 / n as f64;
        for i in 0..=n {
            let x = extent.xmin + extent.width() * i as f64 / n as f64;
            let (dx, dy) = t.transform(x, y)?;
            out.push([dx, dy]);
        }
    }
    Ok(out)
}

/// Distance at each cell centre between the bilinear interpolation of the
/// cell's corners (what the GPU draws) and the exactly transformed centre.
fn mesh_error(extent: &Extent, n: u32, points: &[[f64; 2]], t: &Transformer) -> Result<f64, GeoError> {
    let stride = (n + 1) as usize;
    let mut worst: f64 = 0.0;
    for j in 0..n as usize {
        for i in 0..n as usize {
            let c = |di: usize, dj: usize| points[(j + dj) * stride + i + di];
            let (a, b, cc, d) = (c(0, 0), c(1, 0), c(0, 1), c(1, 1));
            let mid = [(a[0] + b[0] + cc[0] + d[0]) / 4.0, (a[1] + b[1] + cc[1] + d[1]) / 4.0];
            let x = extent.xmin + extent.width() * (i as f64 + 0.5) / n as f64;
            let y = extent.ymax - extent.height() * (j as f64 + 0.5) / n as f64;
            let (ex, ey) = t.transform(x, y)?;
            worst = worst.max(((mid[0] - ex).powi(2) + (mid[1] - ey).powi(2)).sqrt());
        }
    }
    Ok(worst)
}

fn triangulate(points: &[[f64; 2]], n: u32) -> Vec<MeshVertex> {
    let stride = (n + 1) as usize;
    let v = |i: usize, j: usize| MeshVertex {
        pos: points[j * stride + i],
        uv: [i as f32 / n as f32, j as f32 / n as f32],
    };
    let mut out = Vec::with_capacity((n * n * 6) as usize);
    for j in 0..n as usize {
        for i in 0..n as usize {
            let (tl, tr, bl, br) = (v(i, j), v(i + 1, j), v(i, j + 1), v(i + 1, j + 1));
            out.extend_from_slice(&[bl, br, tr, bl, tr, tl]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crs::CrsCatalog;

    const BOCA_UTM: (f64, f64) = (800_878.943_383_686, 2_117_674.134_664_664);

    fn esri() -> TileGrid {
        let mut g = TileGrid::web_mercator(23);
        g.origin = (-20_037_508.342_787, 20_037_508.342_787);
        g
    }

    fn tr(a: &str, b: &str) -> Transformer {
        Transformer::from_ids(&CrsCatalog::builtin(), a, b).unwrap()
    }

    fn view_around(c: (f64, f64), half_w: f64, half_h: f64) -> Extent {
        Extent::new(c.0 - half_w, c.1 - half_h, c.0 + half_w, c.1 + half_h)
    }

    #[test]
    fn a_street_view_of_boca_del_rio_in_utm_plans_level_16_or_17() {
        // 1000 × 600 px showing 600 m × 360 m: 0.6 m/px in UTM, ≈0.63 m/px
        // in Web Mercator at 19°N → level 17 (0.597 m/px) or 16 (1.19).
        let view = view_around(BOCA_UTM, 300.0, 180.0);
        let plan = plan_view(&esri(), &tr("EPSG:32614", "EPSG:3857"), &view, (1000, 600), 64)
            .unwrap()
            .unwrap();
        assert!(matches!(plan.level, 17 | 18), "level {}", plan.level);
        assert!(plan.tiles.len() <= 64 && !plan.tiles.is_empty());
        // The tile under the view centre comes first.
        let (mx, my) = tr("EPSG:32614", "EPSG:3857").transform(BOCA_UTM.0, BOCA_UTM.1).unwrap();
        assert_eq!(plan.tiles[0], esri().tile_at(plan.level, mx, my).unwrap());
        assert!((plan.grid_units_per_pixel - 0.63).abs() < 0.05, "{}", plan.grid_units_per_pixel);
    }

    #[test]
    fn too_many_tiles_fall_back_to_coarser_levels() {
        // A 4K screen over 60 km: many tiles at the screen's level.
        let view = view_around(BOCA_UTM, 30_000.0, 17_000.0);
        let fine = plan_view(&esri(), &tr("EPSG:32614", "EPSG:3857"), &view, (3840, 2160), 10_000)
            .unwrap()
            .unwrap();
        let capped = plan_view(&esri(), &tr("EPSG:32614", "EPSG:3857"), &view, (3840, 2160), 40)
            .unwrap()
            .unwrap();
        assert!(fine.tiles.len() > 40);
        assert!(capped.tiles.len() <= 40);
        assert!(capped.level < fine.level);
    }

    #[test]
    fn whole_world_views_and_views_off_the_grid() {
        let g = esri();
        let wgs = tr("EPSG:4326", "EPSG:3857");
        let world = Extent::new(-179.0, -80.0, 179.0, 80.0);
        let plan = plan_view(&g, &wgs, &world, (800, 400), 64).unwrap().unwrap();
        assert!(plan.level <= 2);
        // Degenerate input.
        assert_eq!(plan_view(&g, &wgs, &world, (0, 400), 64).unwrap(), None);
        assert_eq!(plan_view(&g, &wgs, &Extent::new(1.0, 1.0, 1.0, 2.0), (800, 400), 64).unwrap(), None);
    }

    #[test]
    fn mesh_in_the_same_crs_is_one_exact_quad() {
        let g = esri();
        let t = TileId { level: 16, row: 29218, col: 15266 };
        let m = tile_mesh(&g, t, &tr("EPSG:3857", "EPSG:3857"), 0.01).unwrap();
        assert_eq!(m.subdivisions, 1);
        assert_eq!(m.vertices.len(), 6);
        let e = g.tile_extent(t).unwrap();
        let tl = m.vertices.iter().find(|v| v.uv == [0.0, 0.0]).unwrap();
        assert_eq!(tl.pos, [e.xmin, e.ymax], "uv (0,0) is the top-left corner");
        let br = m.vertices.iter().find(|v| v.uv == [1.0, 1.0]).unwrap();
        assert_eq!(br.pos, [e.xmax, e.ymin]);
    }

    #[test]
    fn web_mercator_tiles_reprojected_to_utm_stay_within_tolerance() {
        let g = esri();
        let to_utm = tr("EPSG:3857", "EPSG:32614");
        let (mx, my) = to_utm.inverse().transform(BOCA_UTM.0, BOCA_UTM.1).unwrap();
        for level in [10, 13, 16, 19] {
            let t = g.tile_at(level, mx, my).unwrap();
            // Half a pixel of the tile, in metres (UTM ≈ Mercator × cos φ).
            let tol = 0.5 * g.lod(level).unwrap().resolution * 19.13f64.to_radians().cos();
            let m = tile_mesh(&g, t, &to_utm, tol).unwrap();
            assert!(m.max_error <= tol || m.subdivisions == MAX_SUBDIVISIONS, "level {level}: {m:?}");
            assert_eq!(m.vertices.len(), (m.subdivisions * m.subdivisions * 6) as usize);
            // Every vertex is the exact transform of its lattice point.
            let e = g.tile_extent(t).unwrap();
            for v in &m.vertices {
                let x = e.xmin + e.width() * v.uv[0] as f64;
                let y = e.ymax - e.height() * v.uv[1] as f64;
                let (ux, uy) = to_utm.transform(x, y).unwrap();
                assert!((ux - v.pos[0]).abs() < 1e-6 && (uy - v.pos[1]).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn subdivision_follows_the_curvature() {
        let g = esri();
        let to_utm = tr("EPSG:3857", "EPSG:32614");
        let (mx, my) = to_utm.inverse().transform(BOCA_UTM.0, BOCA_UTM.1).unwrap();
        // Measured: near the zone's central meridian Mercator → UTM is almost
        // affine. A 156 km tile (level 8) bends only ~3.5 m — invisible at its
        // own 611 m pixels, but not straight to 1 m; a 150 m tile is.
        let coarse = tile_mesh(&g, g.tile_at(8, mx, my).unwrap(), &to_utm, 1.0).unwrap();
        let fine = tile_mesh(&g, g.tile_at(18, mx, my).unwrap(), &to_utm, 1.0).unwrap();
        assert!(coarse.subdivisions > 1 && coarse.max_error <= 1.0, "{coarse:?}");
        assert_eq!(fine.subdivisions, 1, "{fine:?}");
        // Continental tiles are strongly curved: the cap is used.
        let world = tile_mesh(&g, g.tile_at(3, mx, my).unwrap(), &to_utm, 1.0).unwrap();
        assert_eq!(world.subdivisions, MAX_SUBDIVISIONS);
        assert!(world.max_error > 1.0);
    }

    #[test]
    fn the_mapped_point_lands_where_the_drawing_has_it() {
        // The core spatial check: a point of the map at Boca del Río, carried
        // through the mesh by its texture coordinate, lands on the UTM
        // coordinate the CAD drawing uses for the same place.
        let g = esri();
        let to_utm = tr("EPSG:3857", "EPSG:32614");
        let (mx, my) = to_utm.inverse().transform(BOCA_UTM.0, BOCA_UTM.1).unwrap();
        let t = g.tile_at(17, mx, my).unwrap();
        let e = g.tile_extent(t).unwrap();
        let u = (mx - e.xmin) / e.width();
        let v = (e.ymax - my) / e.height();
        let m = tile_mesh(&g, t, &to_utm, 0.05).unwrap();
        // Interpolate the mesh at (u, v) inside its triangle.
        let n = m.subdivisions as f64;
        let (ci, cj) = ((u * n).floor(), (v * n).floor());
        let corner = |di: f64, dj: f64| {
            let (uu, vv) = (((ci + di) / n) as f32, ((cj + dj) / n) as f32);
            m.vertices.iter().find(|p| p.uv == [uu, vv]).unwrap().pos
        };
        let (fu, fv) = (u * n - ci, v * n - cj);
        let (tl, tr_, bl, br) = (corner(0., 0.), corner(1., 0.), corner(0., 1.), corner(1., 1.));
        let lerp = |a: [f64; 2], b: [f64; 2], s: f64| [a[0] + (b[0] - a[0]) * s, a[1] + (b[1] - a[1]) * s];
        let p = lerp(lerp(tl, tr_, fu), lerp(bl, br, fu), fv);
        let err = ((p[0] - BOCA_UTM.0).powi(2) + (p[1] - BOCA_UTM.1).powi(2)).sqrt();
        assert!(err < 0.05, "map point {p:?} vs drawing {BOCA_UTM:?}: {err} m");
    }
}
