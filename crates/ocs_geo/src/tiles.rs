//! Tile grids ("tile matrix sets"): the geometry of a tiled map service.
//!
//! A grid is read from the service's own metadata (ArcGIS `tileInfo`, WMTS
//! `TileMatrixSet`, …) — never assumed. Rows grow **downwards** from the
//! grid origin (the top-left corner), as in ArcGIS, XYZ and WMTS.
//!
//! All coordinates here are in the grid's own CRS ([`TileGrid::crs_epsg`]).

use serde::{Deserialize, Serialize};

/// An axis-aligned rectangle in one CRS.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Extent {
    pub xmin: f64,
    pub ymin: f64,
    pub xmax: f64,
    pub ymax: f64,
}

impl Extent {
    pub fn new(xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> Self {
        Self {
            xmin: xmin.min(xmax),
            ymin: ymin.min(ymax),
            xmax: xmin.max(xmax),
            ymax: ymin.max(ymax),
        }
    }

    pub fn width(&self) -> f64 {
        self.xmax - self.xmin
    }

    pub fn height(&self) -> f64 {
        self.ymax - self.ymin
    }

    pub fn center(&self) -> (f64, f64) {
        ((self.xmin + self.xmax) / 2.0, (self.ymin + self.ymax) / 2.0)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        (self.xmin..=self.xmax).contains(&x) && (self.ymin..=self.ymax).contains(&y)
    }

    /// The overlap of two extents, if any.
    pub fn intersection(&self, other: &Extent) -> Option<Extent> {
        let e = Extent {
            xmin: self.xmin.max(other.xmin),
            ymin: self.ymin.max(other.ymin),
            xmax: self.xmax.min(other.xmax),
            ymax: self.ymax.min(other.ymax),
        };
        (e.xmin < e.xmax && e.ymin < e.ymax).then_some(e)
    }

    pub fn is_finite(&self) -> bool {
        [self.xmin, self.ymin, self.xmax, self.ymax].iter().all(|v| v.is_finite())
    }
}

/// One level of detail.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Lod {
    pub level: u32,
    /// Ground size of one pixel, in grid CRS units.
    pub resolution: f64,
    /// Map scale denominator as the service states it (informative).
    pub scale: f64,
}

/// A tile address. `row` counts down from the grid origin, `col` to the right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TileId {
    pub level: u32,
    pub row: u32,
    pub col: u32,
}

/// An inclusive block of tiles of one level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileRange {
    pub level: u32,
    pub row_min: u32,
    pub row_max: u32,
    pub col_min: u32,
    pub col_max: u32,
}

impl TileRange {
    pub fn len(&self) -> usize {
        (self.row_max - self.row_min + 1) as usize * (self.col_max - self.col_min + 1) as usize
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn iter(&self) -> impl Iterator<Item = TileId> + '_ {
        (self.row_min..=self.row_max).flat_map(move |row| {
            (self.col_min..=self.col_max).map(move |col| TileId {
                level: self.level,
                row,
                col,
            })
        })
    }
}

/// The tiling scheme of a service.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TileGrid {
    /// EPSG code of the grid's CRS (an ESRI wkid already translated).
    pub crs_epsg: u32,
    /// Top-left corner of tile (0, 0) at every level.
    pub origin: (f64, f64),
    pub tile_width: u32,
    pub tile_height: u32,
    /// Levels, ordered from coarsest to finest.
    pub lods: Vec<Lod>,
    /// Area the grid holds data for, if the service states it. Tiles outside
    /// it are never requested.
    pub extent: Option<Extent>,
}

impl TileGrid {
    /// The standard Web Mercator grid of XYZ ("slippy map") services:
    /// 256-px tiles, level 0 = one tile covering the world.
    pub fn web_mercator(max_level: u32) -> Self {
        const HALF: f64 = 20_037_508.342_789_244;
        let base = 2.0 * HALF / 256.0;
        Self {
            crs_epsg: 3857,
            origin: (-HALF, HALF),
            tile_width: 256,
            tile_height: 256,
            lods: (0..=max_level)
                .map(|level| {
                    let resolution = base / 2f64.powi(level as i32);
                    Lod {
                        level,
                        resolution,
                        scale: resolution / 0.000_28,
                    }
                })
                .collect(),
            extent: Some(Extent::new(-HALF, -HALF, HALF, HALF)),
        }
    }

    pub fn lod(&self, level: u32) -> Option<&Lod> {
        self.lods.iter().find(|l| l.level == level)
    }

    pub fn min_level(&self) -> Option<u32> {
        self.lods.first().map(|l| l.level)
    }

    pub fn max_level(&self) -> Option<u32> {
        self.lods.last().map(|l| l.level)
    }

    /// Ground size of one tile at `level`, grid units.
    pub fn tile_span(&self, level: u32) -> Option<(f64, f64)> {
        let lod = self.lod(level)?;
        Some((
            self.tile_width as f64 * lod.resolution,
            self.tile_height as f64 * lod.resolution,
        ))
    }

    /// The level to draw when one screen pixel covers `units_per_pixel` grid
    /// units: the coarsest level at least as fine as the screen, so the
    /// imagery is never magnified more than necessary; the finest level when
    /// the view is finer than every level.
    pub fn level_for_resolution(&self, units_per_pixel: f64) -> Option<u32> {
        if !(units_per_pixel.is_finite() && units_per_pixel > 0.0) {
            return None;
        }
        // Tolerate rounding in the stated resolutions (0.1 %).
        self.lods
            .iter()
            .find(|l| l.resolution <= units_per_pixel * 1.001)
            .or_else(|| self.lods.last())
            .map(|l| l.level)
    }

    /// The tile containing point `(x, y)` at `level`.
    pub fn tile_at(&self, level: u32, x: f64, y: f64) -> Option<TileId> {
        let (w, h) = self.tile_span(level)?;
        let col = ((x - self.origin.0) / w).floor();
        let row = ((self.origin.1 - y) / h).floor();
        if col < 0.0 || row < 0.0 || !col.is_finite() || !row.is_finite() || col > u32::MAX as f64 || row > u32::MAX as f64 {
            return None;
        }
        Some(TileId {
            level,
            row: row as u32,
            col: col as u32,
        })
    }

    /// Ground extent of a tile.
    pub fn tile_extent(&self, tile: TileId) -> Option<Extent> {
        let (w, h) = self.tile_span(tile.level)?;
        let xmin = self.origin.0 + tile.col as f64 * w;
        let ymax = self.origin.1 - tile.row as f64 * h;
        Some(Extent::new(xmin, ymax - h, xmin + w, ymax))
    }

    /// The tiles of `level` covering `area`, clipped to the grid's data
    /// extent. `None` when the area misses the grid.
    pub fn tiles_covering(&self, level: u32, area: &Extent) -> Option<TileRange> {
        let area = match &self.extent {
            Some(e) => e.intersection(area)?,
            None => *area,
        };
        let (w, h) = self.tile_span(level)?;
        // Pull both corners in by a hair (1e-6 of a tile, far below a pixel)
        // so an area lying exactly on tile edges does not pull in the
        // neighbouring rows/columns through floating-point rounding.
        let eps_x = w * 1e-6;
        let eps_y = h * 1e-6;
        let top_left = self.tile_at(
            level,
            area.xmin.max(self.origin.0) + eps_x,
            area.ymax.min(self.origin.1) - eps_y,
        )?;
        let bottom_right = self.tile_at(level, area.xmax - eps_x, area.ymin + eps_y)?;
        Some(TileRange {
            level,
            row_min: top_left.row,
            row_max: bottom_right.row.max(top_left.row),
            col_min: top_left.col,
            col_max: bottom_right.col.max(top_left.col),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esri() -> TileGrid {
        // As ArcGIS Online's World_Imagery states it (tests/fixtures).
        let mut g = TileGrid::web_mercator(23);
        g.origin = (-20_037_508.342_787, 20_037_508.342_787);
        g
    }

    #[test]
    fn web_mercator_level_zero_is_one_world_tile() {
        let g = TileGrid::web_mercator(23);
        let (w, h) = g.tile_span(0).unwrap();
        assert!((w - 40_075_016.685_578_49).abs() < 1e-6);
        assert_eq!(w, h);
        assert!((g.lod(0).unwrap().resolution - 156_543.033_928_041).abs() < 1e-6);
        assert_eq!(g.tile_at(0, 0.0, 0.0), Some(TileId { level: 0, row: 0, col: 0 }));
    }

    #[test]
    fn boca_del_rio_tile_matches_the_service() {
        // Web Mercator of (-96.14, 19.13), see crs::transform tests.
        let (x, y) = (-10_702_255.844_865_32, 2_170_247.303_489_594);
        let g = esri();
        // Checked by hand against server.arcgisonline.com: tile/16/29218/15266.
        assert_eq!(g.tile_at(16, x, y), Some(TileId { level: 16, row: 29218, col: 15266 }));
        assert_eq!(g.tile_at(12, x, y), Some(TileId { level: 12, row: 1826, col: 954 }));
        let e = g.tile_extent(TileId { level: 16, row: 29218, col: 15266 }).unwrap();
        assert!(e.contains(x, y));
        assert!((e.width() - 611.496_226_8).abs() < 1e-3);
    }

    #[test]
    fn tile_extent_and_tile_at_agree() {
        let g = esri();
        for t in [
            TileId { level: 3, row: 2, col: 5 },
            TileId { level: 16, row: 29218, col: 15266 },
            TileId { level: 20, row: 467_502, col: 244_262 },
        ] {
            let (cx, cy) = g.tile_extent(t).unwrap().center();
            assert_eq!(g.tile_at(t.level, cx, cy), Some(t));
        }
    }

    #[test]
    fn level_for_resolution_never_magnifies_more_than_needed() {
        let g = esri();
        let r16 = g.lod(16).unwrap().resolution;
        assert_eq!(g.level_for_resolution(r16), Some(16));
        assert_eq!(g.level_for_resolution(r16 * 1.5), Some(16));
        assert_eq!(g.level_for_resolution(r16 * 2.0), Some(15));
        assert_eq!(g.level_for_resolution(r16 * 0.9), Some(17));
        assert_eq!(g.level_for_resolution(1e9), Some(0));
        assert_eq!(g.level_for_resolution(1e-6), Some(23), "finer than every level");
        assert_eq!(g.level_for_resolution(0.0), None);
        assert_eq!(g.level_for_resolution(f64::NAN), None);
    }

    #[test]
    fn tiles_covering_a_view() {
        let g = esri();
        let t = g.tile_extent(TileId { level: 16, row: 29218, col: 15266 }).unwrap();
        // Exactly one tile.
        assert_eq!(g.tiles_covering(16, &t).unwrap().len(), 1);
        // A view straddling four tiles.
        let (cx, cy) = (t.xmax, t.ymin);
        let view = Extent::new(cx - 10.0, cy - 10.0, cx + 10.0, cy + 10.0);
        let r = g.tiles_covering(16, &view).unwrap();
        assert_eq!((r.row_min, r.row_max, r.col_min, r.col_max), (29218, 29219, 15266, 15267));
        assert_eq!(r.iter().count(), 4);
        // A view beyond the world is clipped to the grid; a view entirely off it is none.
        let r0 = g.tiles_covering(0, &Extent::new(-5e7, -5e7, 5e7, 5e7)).unwrap();
        assert_eq!(r0.len(), 1);
        assert!(g.tiles_covering(5, &Extent::new(3e7, 3e7, 4e7, 4e7)).is_none());
    }

    #[test]
    fn non_mercator_grids_work_the_same() {
        // A geographic grid (EPSG:4326, 2 × 1 tiles at level 0), as some
        // services publish: nothing in the math assumes Web Mercator.
        let g = TileGrid {
            crs_epsg: 4326,
            origin: (-180.0, 90.0),
            tile_width: 512,
            tile_height: 512,
            lods: vec![
                Lod { level: 0, resolution: 180.0 / 512.0, scale: 0.0 },
                Lod { level: 1, resolution: 90.0 / 512.0, scale: 0.0 },
            ],
            extent: Some(Extent::new(-180.0, -90.0, 180.0, 90.0)),
        };
        assert_eq!(g.tile_at(0, -96.14, 19.13), Some(TileId { level: 0, row: 0, col: 0 }));
        assert_eq!(g.tile_at(0, 10.0, -10.0), Some(TileId { level: 0, row: 0, col: 1 }));
        assert_eq!(g.tiles_covering(1, &Extent::new(-180.0, -90.0, 180.0, 90.0)).unwrap().len(), 8);
    }

    #[test]
    fn points_outside_the_grid_have_no_tile() {
        let g = esri();
        assert_eq!(g.tile_at(5, -3e7, 0.0), None);
        assert_eq!(g.tile_at(5, 0.0, 3e7), None);
        assert_eq!(g.tile_at(99, 0.0, 0.0), None, "no such level");
    }
}
