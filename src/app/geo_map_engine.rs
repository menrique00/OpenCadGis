//! Map engine: keeps the background map of the active drawing in step with
//! its view.
//!
//! Every [`Message::GeoMapTick`] (100 ms, only while a map is shown):
//!
//! 1. the drawing CRS, the provider and the last drawn view
//!    (`Scene::map_view`, written by the renderer) give the tiles the view
//!    needs (`ocs_geo::map::plan_view`, nearest to the centre first);
//! 2. missing tiles are requested, at most [`MAX_IN_FLIGHT`] at a time; each
//!    request downloads, decodes and reprojects its tile on a worker thread
//!    (`io::map_tiles::fetch_then`, `ocs_geo::map::tile_mesh`);
//! 3. arriving tiles are cached and the visible set is published to
//!    `Scene::map_tiles` (coarser cached tiles fill in while finer ones load).
//!
//! The drawing's own coordinates are never touched: tiles are reprojected
//! into the drawing CRS, never the other way round.

use super::{Message, OpenCADStudio};
use crate::scene::model::image_model::{ImageModel, ImageQuadVertex};
use crate::scene::MapViewSample;
use iced::Task;
use ocs_geo::crs::Transformer;
use ocs_geo::map::{plan_view, tile_mesh, MeshVertex};
use ocs_geo::providers::{is_placeholder_tile, validate_tile};
use ocs_geo::tiles::{Extent, TileGrid, TileId};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

inventory::submit!(crate::command::CommandRegistration {
    names: &["GEOZOOM"]
});

/// Tiles one view may need at most (coarser levels beyond).
const MAX_TILES: usize = 64;
/// Concurrent tile requests per drawing.
pub(crate) const MAX_IN_FLIGHT: usize = 6;
/// Decoded tiles kept per drawing (≈ 256 KB each).
const CACHE_LIMIT: usize = 384;
/// Coarser tiles drawn under a view still loading.
const MAX_FALLBACK: usize = 24;

/// What a layer shows: one provider in one drawing CRS.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct LayerKey {
    pub provider: String,
    pub crs: String,
}

/// A downloaded, decoded and reprojected tile (built off the UI thread).
#[derive(Debug, Clone)]
pub(crate) struct DecodedTile {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    mesh: Vec<MeshVertex>,
}

/// Why a tile is not drawn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TileError {
    /// The service has no data at this level here (it answered with its
    /// "map data not yet available" placeholder).
    NoData,
    /// Network, HTTP or decoding failure.
    Failed(String),
}

/// One tile request's outcome.
#[derive(Debug, Clone)]
pub(crate) struct TileResult {
    pub tab_id: u64,
    pub layer: LayerKey,
    pub tile: TileId,
    pub result: Result<DecodedTile, TileError>,
}

enum Slot {
    Ready { model: ImageModel, used: u64 },
    Failed,
}

struct Layer {
    key: LayerKey,
    grid: TileGrid,
    to_grid: Transformer,
    to_drawing: Transformer,
    tiles: FxHashMap<TileId, Slot>,
    in_flight: FxHashSet<TileId>,
    wanted: Vec<TileId>,
    /// View in grid units, for fallback tiles.
    grid_view: Option<Extent>,
    /// Drawing units per grid unit, for the mesh tolerance.
    drawing_per_grid: f64,
    last_view: Option<MapViewSample>,
    /// Keys of the tiles last published, to publish only on change.
    published: Vec<String>,
    clock: u64,
    failures: usize,
    failure_reported: bool,
    /// Finest level with data, learnt from placeholder answers: views finer
    /// than this magnify the tiles of this level instead.
    level_cap: Option<u32>,
}

#[derive(Default)]
pub(crate) struct MapEngine {
    layers: FxHashMap<u64, Layer>,
}

impl MapEngine {
    #[cfg(test)]
    pub(crate) fn wanted(&self, tab_id: u64) -> &[TileId] {
        self.layers.get(&tab_id).map_or(&[], |l| &l.wanted)
    }

    #[cfg(test)]
    pub(crate) fn in_flight(&self, tab_id: u64) -> usize {
        self.layers.get(&tab_id).map_or(0, |l| l.in_flight.len())
    }
}

/// Decodes and reprojects tile bytes (runs on the request's worker thread).
fn decode_tile(
    bytes: Vec<u8>,
    grid: &TileGrid,
    tile: TileId,
    to_drawing: &Transformer,
    tolerance: f64,
) -> Result<DecodedTile, TileError> {
    let failed = |e: String| TileError::Failed(e);
    validate_tile(&bytes).map_err(|e| failed(e.to_string()))?;
    let image = image::load_from_memory(&bytes).map_err(|e| failed(e.to_string()))?.to_rgba8();
    if is_placeholder_tile(image.as_raw()) {
        return Err(TileError::NoData);
    }
    let (width, height) = image.dimensions();
    let mesh = tile_mesh(grid, tile, to_drawing, tolerance).map_err(|e| failed(e.to_string()))?;
    Ok(DecodedTile {
        width,
        height,
        rgba: image.into_raw(),
        mesh: mesh.vertices,
    })
}

/// Splits an f64 coordinate into the double-single pair the shaders use.
fn split(v: f64) -> (f32, f32) {
    let high = v as f32;
    (high, (v - high as f64) as f32)
}

fn tile_model(key: &LayerKey, tile: TileId, decoded: DecodedTile) -> ImageModel {
    let verts: Vec<ImageQuadVertex> = decoded
        .mesh
        .iter()
        .map(|v| {
            let (hx, lx) = split(v.pos[0]);
            let (hy, ly) = split(v.pos[1]);
            ImageQuadVertex {
                pos: [hx, hy, 0.0],
                uv: v.uv,
                pos_low: [lx, ly, 0.0],
            }
        })
        .collect();
    let (mut xmin, mut ymin, mut xmax, mut ymax) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for v in &decoded.mesh {
        xmin = xmin.min(v.pos[0]);
        ymin = ymin.min(v.pos[1]);
        xmax = xmax.max(v.pos[0]);
        ymax = ymax.max(v.pos[1]);
    }
    let corner = |x: f64, y: f64| {
        let (hx, lx) = split(x);
        let (hy, ly) = split(y);
        ([hx, hy, 0.0], [lx, ly, 0.0])
    };
    let c = [corner(xmin, ymin), corner(xmax, ymin), corner(xmax, ymax), corner(xmin, ymax)];
    ImageModel {
        render_instance: None,
        file_path: format!("map:{}:{}:{}/{}/{}", key.provider, key.crs, tile.level, tile.row, tile.col),
        pixels: Arc::new(decoded.rgba),
        width: decoded.width,
        height: decoded.height,
        opacity: 1.0,
        corners: c.map(|p| p.0),
        corners_low: c.map(|p| p.1),
        draw_depth: 0.0,
        verts,
        pixelated: false,
        use_alpha: false,
    }
}

impl OpenCADStudio {
    /// Whether the map engine needs its tick (the active drawing shows a map).
    pub(in crate::app) fn geo_map_wants_tick(&self) -> bool {
        self.map_setting(self.active_tab).1
    }

    /// Removes the background map of tab `i` from the view.
    fn clear_map_layer(&mut self, i: usize) {
        let Some(tab) = self.tabs.get_mut(i) else {
            return;
        };
        self.geo.map.engine.layers.remove(&tab.id);
        if !tab.scene.map_tiles.is_empty() {
            tab.scene.map_tiles = Arc::default();
        }
    }

    pub(in crate::app) fn on_geo_map_tick(&mut self) -> Task<Message> {
        let i = self.active_tab;
        let (provider_id, on) = self.map_setting(i);
        let (crs, _) = self.drawing_crs(i);
        let (Some(provider_id), true, Some(crs)) = (provider_id, on, crs) else {
            self.clear_map_layer(i);
            return Task::none();
        };
        // Read the service description first (once).
        let Some(provider) = self.geo.map.provider_by_id(&provider_id) else {
            self.clear_map_layer(i);
            return Task::none();
        };
        let Some(grid) = provider.grid().cloned() else {
            return if self.geo.map.never_connected(&provider_id) {
                self.connect_provider_task(&provider_id)
            } else {
                Task::none()
            };
        };
        let tab_id = self.tabs[i].id;
        let key = LayerKey {
            provider: provider_id.clone(),
            crs: crs.id.clone(),
        };

        // (Re)build the layer when the provider or the drawing CRS changed.
        if self.geo.map.engine.layers.get(&tab_id).is_none_or(|l| l.key != key) {
            let grid_crs = match self.geo.catalog.by_epsg(grid.crs_epsg) {
                Some(def) => def,
                None => {
                    self.clear_map_layer(i);
                    return Task::none();
                }
            };
            let (Ok(to_grid), Ok(to_drawing)) = (Transformer::new(&crs, &grid_crs), Transformer::new(&grid_crs, &crs))
            else {
                self.clear_map_layer(i);
                return Task::none();
            };
            self.clear_map_layer(i);
            self.geo.map.engine.layers.insert(
                tab_id,
                Layer {
                    key: key.clone(),
                    grid,
                    to_grid,
                    to_drawing,
                    tiles: FxHashMap::default(),
                    in_flight: FxHashSet::default(),
                    wanted: Vec::new(),
                    grid_view: None,
                    drawing_per_grid: 1.0,
                    last_view: None,
                    published: Vec::new(),
                    clock: 0,
                    failures: 0,
                    failure_reported: false,
                    level_cap: None,
                },
            );
        }

        // Plan the tiles of the view the renderer last drew.
        let view = self.tabs[i].scene.map_view.get();
        let layer = self.geo.map.engine.layers.get_mut(&tab_id).expect("layer just ensured");
        if let Some(view) = view.filter(|v| layer.last_view != Some(*v)) {
            layer.last_view = Some(view);
            let [xmin, ymin, xmax, ymax] = view.extent;
            let extent = Extent::new(xmin, ymin, xmax, ymax);
            // Above the finest level with data, plan on the capped grid: the
            // tiles of that level are magnified (over-zoom).
            let grid = match layer.level_cap {
                Some(cap) => {
                    let mut g = layer.grid.clone();
                    g.lods.retain(|l| l.level <= cap);
                    g
                }
                None => layer.grid.clone(),
            };
            match plan_view(&grid, &layer.to_grid, &extent, view.pixels, MAX_TILES) {
                Ok(Some(plan)) => {
                    layer.drawing_per_grid = (extent.width() / plan.grid_extent.width().max(1e-12)).clamp(1e-9, 1e9);
                    layer.wanted = plan.tiles;
                    layer.grid_view = Some(plan.grid_extent);
                }
                _ => {
                    layer.wanted.clear();
                    layer.grid_view = None;
                }
            }
        }
        self.publish_map_tiles(i);
        self.request_missing_tiles(i)
    }

    /// Starts requests for wanted tiles not cached or in flight.
    fn request_missing_tiles(&mut self, i: usize) -> Task<Message> {
        let tab_id = self.tabs[i].id;
        let Some(layer) = self.geo.map.engine.layers.get(&tab_id) else {
            return Task::none();
        };
        let Some(provider) = self.geo.map.provider_by_id(&layer.key.provider) else {
            return Task::none();
        };
        let free = MAX_IN_FLIGHT.saturating_sub(layer.in_flight.len());
        let todo: Vec<TileId> = layer
            .wanted
            .iter()
            .filter(|t| !layer.tiles.contains_key(t) && !layer.in_flight.contains(t))
            .take(free)
            .copied()
            .collect();
        let mut tasks = Vec::new();
        let mut started = Vec::new();
        for tile in todo {
            let Ok(url) = provider.tile_url(tile) else {
                continue;
            };
            let resolution = layer.grid.lod(tile.level).map_or(1.0, |l| l.resolution);
            // Half a tile pixel in drawing units: an invisible deformation.
            let tolerance = 0.5 * resolution * layer.drawing_per_grid;
            let grid = layer.grid.clone();
            let to_drawing = layer.to_drawing.clone();
            let key = layer.key.clone();
            tasks.push(Task::perform(
                crate::io::map_tiles::fetch_then(url, move |bytes| {
                    Ok(decode_tile(bytes, &grid, tile, &to_drawing, tolerance))
                }),
                move |fetched| {
                    Message::GeoMapTile(Box::new(TileResult {
                        tab_id,
                        layer: key.clone(),
                        tile,
                        result: fetched.map_err(TileError::Failed).and_then(|decoded| decoded),
                    }))
                },
            ));
            started.push(tile);
        }
        if let Some(layer) = self.geo.map.engine.layers.get_mut(&tab_id) {
            layer.in_flight.extend(started);
        }
        Task::batch(tasks)
    }

    pub(in crate::app) fn on_geo_map_tile(&mut self, r: TileResult) -> Task<Message> {
        let Some(i) = self.tabs.iter().position(|t| t.id == r.tab_id) else {
            return Task::none();
        };
        let Some(layer) = self.geo.map.engine.layers.get_mut(&r.tab_id) else {
            return Task::none();
        };
        // A tile of a provider / CRS the drawing no longer shows is dropped.
        if layer.key != r.layer {
            return Task::none();
        }
        layer.in_flight.remove(&r.tile);
        layer.clock += 1;
        match r.result {
            Ok(decoded) => {
                let model = tile_model(&layer.key, r.tile, decoded);
                layer.tiles.insert(r.tile, Slot::Ready { model, used: layer.clock });
            }
            Err(TileError::NoData) => {
                // No data this fine here: cap the layer one level coarser and
                // plan again on the next tick (coarser tiles fill meanwhile).
                layer.tiles.insert(r.tile, Slot::Failed);
                let cap = r.tile.level.saturating_sub(1);
                if layer.level_cap.is_none_or(|c| cap < c) {
                    layer.level_cap = Some(cap);
                    layer.last_view = None;
                }
            }
            Err(TileError::Failed(e)) => {
                log::warn!("map tile {}/{}/{}: {e}", r.tile.level, r.tile.row, r.tile.col);
                layer.tiles.insert(r.tile, Slot::Failed);
                layer.failures += 1;
                if !layer.failure_reported && layer.failures >= 4 {
                    layer.failure_reported = true;
                    let note = crate::tr!("geo-map", "tiles-failed", reason = e);
                    self.command_line.push_error(&note);
                }
            }
        }
        self.evict_map_tiles(r.tab_id);
        self.publish_map_tiles(i);
        self.request_missing_tiles(i)
    }

    /// Drops the least recently used tiles beyond [`CACHE_LIMIT`], never a
    /// wanted one.
    fn evict_map_tiles(&mut self, tab_id: u64) {
        let Some(layer) = self.geo.map.engine.layers.get_mut(&tab_id) else {
            return;
        };
        let ready = layer.tiles.values().filter(|s| matches!(s, Slot::Ready { .. })).count();
        if ready <= CACHE_LIMIT {
            return;
        }
        let wanted: FxHashSet<TileId> = layer.wanted.iter().copied().collect();
        let mut candidates: Vec<(u64, TileId)> = layer
            .tiles
            .iter()
            .filter_map(|(t, s)| match s {
                Slot::Ready { used, .. } if !wanted.contains(t) => Some((*used, *t)),
                _ => None,
            })
            .collect();
        candidates.sort_unstable();
        for (_, t) in candidates.into_iter().take(ready - CACHE_LIMIT) {
            layer.tiles.remove(&t);
        }
    }

    /// Publishes the visible tiles to the scene, coarse fill-ins first.
    fn publish_map_tiles(&mut self, i: usize) {
        let tab_id = self.tabs[i].id;
        let Some(layer) = self.geo.map.engine.layers.get_mut(&tab_id) else {
            return;
        };
        layer.clock += 1;
        let clock = layer.clock;
        let level = layer.wanted.first().map(|t| t.level);
        let mut models: Vec<ImageModel> = Vec::new();
        let missing = layer
            .wanted
            .iter()
            .any(|t| !matches!(layer.tiles.get(t), Some(Slot::Ready { .. })));
        // Coarser tiles already cached cover the holes while the view loads.
        if let (true, Some(level), Some(view)) = (missing, level, layer.grid_view) {
            let mut fill: Vec<(u32, &ImageModel, TileId)> = layer
                .tiles
                .iter()
                .filter_map(|(t, s)| match s {
                    Slot::Ready { model, .. } if t.level < level => {
                        let e = layer.grid.tile_extent(*t)?;
                        e.intersection(&view).map(|_| (t.level, model, *t))
                    }
                    _ => None,
                })
                .collect();
            fill.sort_by_key(|(l, _, t)| (*l, *t));
            let skip = fill.len().saturating_sub(MAX_FALLBACK);
            models.extend(fill.into_iter().skip(skip).map(|(_, m, _)| m.clone()));
        }
        for t in &layer.wanted {
            if let Some(Slot::Ready { model, used }) = layer.tiles.get_mut(t) {
                *used = clock;
                models.push(model.clone());
            }
        }
        let keys: Vec<String> = models.iter().map(|m| m.file_path.clone()).collect();
        if keys != layer.published {
            layer.published = keys;
            self.tabs[i].scene.map_tiles = Arc::new(models);
        }
    }

    // ── GEOZOOM ─────────────────────────────────────────────────────────

    /// `GEOZOOM <lon> <lat> [width in metres]`: centres the view on a
    /// geographic position (WGS 84), converted into the drawing CRS.
    pub(in crate::app) fn dispatch_geozoom(&mut self, cmd: &str, i: usize) -> Option<Task<Message>> {
        let cmd = cmd.trim();
        let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        if !verb.eq_ignore_ascii_case("GEOZOOM") {
            return None;
        }
        let nums: Vec<f64> = rest
            .split(|c: char| c.is_whitespace() || c == ';')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.replace(',', ".").parse().ok())
            .collect();
        let (lon, lat, width) = match nums.as_slice() {
            [lon, lat] => (*lon, *lat, 500.0),
            [lon, lat, w] if *w > 0.0 => (*lon, *lat, *w),
            _ => {
                self.command_line.push_info(&crate::tr!("geo-map", "zoom-usage"));
                return Some(self.finish_dispatch(cmd));
            }
        };
        let Some(crs) = self.drawing_crs(i).0 else {
            self.command_line.push_error(&crate::tr!("geo-map", "cmd-needs-crs"));
            return Some(self.finish_dispatch(cmd));
        };
        let wgs84 = self.geo.catalog.by_epsg(4326).expect("EPSG:4326 is built in");
        match Transformer::new(&wgs84, &crs).and_then(|t| t.transform(lon, lat)) {
            Ok((x, y)) => {
                // Width in metres → drawing units (degrees for a geographic CRS).
                let half = if crs.is_geographic() { width / 2.0 / 111_320.0 } else { width / 2.0 };
                let scene = &mut self.tabs[i].scene;
                scene.zoom_to_window(
                    glam::Vec3::new((x - half) as f32, (y - half) as f32, 0.0),
                    glam::Vec3::new((x + half) as f32, (y + half) as f32, 0.0),
                );
                self.command_line.push_info(&crate::tr!(
                    "geo-map",
                    "zoomed",
                    x = format!("{x:.3}"),
                    y = format!("{y:.3}"),
                    crs = crs.id.clone()
                ));
            }
            Err(e) => self.command_line.push_error(&e.to_string()),
        }
        Some(self.finish_dispatch(cmd))
    }

    /// The attribution to show over the active view, when a map is visible.
    pub(in crate::app) fn map_attribution(&self) -> Option<String> {
        let tab = self.tabs.get(self.active_tab)?;
        if tab.scene.map_tiles.is_empty() {
            return None;
        }
        let layer = self.geo.map.engine.layers.get(&tab.id)?;
        self.geo
            .map
            .provider_by_id(&layer.key.provider)
            .map(|p| p.attribution())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::window::geo_map::GeoMapMsg as M;

    const IMAGERY: &[u8] = include_bytes!("../../crates/ocs_geo/tests/fixtures/World_Imagery.json");
    /// Boca del Río, Veracruz, in UTM 14N.
    const BOCA_UTM: (f64, f64) = (800_878.943_383_686, 2_117_674.134_664_664);

    /// A drawing in EPSG:32614 showing ESRI World Imagery (description read),
    /// looking at Boca del Río on a 1000 × 600 px view of 600 × 360 m.
    fn boca_scenario() -> OpenCADStudio {
        let mut app = OpenCADStudio::new_for_test();
        app.automation_op(r#"{"op":"new"}"#);
        let _ = app.dispatch_command("GEOCRS EPSG:32614");
        let _ = app.dispatch_command("GEOMAP AERIAL");
        let _ = app.on_geo_map(M::Connected("esri.world_imagery".into(), Ok(IMAGERY.to_vec())));
        set_view(&mut app, BOCA_UTM, 300.0, 180.0);
        app
    }

    fn set_view(app: &mut OpenCADStudio, c: (f64, f64), hw: f64, hh: f64) {
        app.tabs[app.active_tab].scene.map_view.set(Some(MapViewSample {
            extent: [c.0 - hw, c.1 - hh, c.0 + hw, c.1 + hh],
            pixels: (1000, 600),
        }));
    }

    fn tab_id(app: &OpenCADStudio) -> u64 {
        app.tabs[app.active_tab].id
    }

    /// A synthetic decoded tile, as the worker thread would deliver it.
    fn decoded(app: &OpenCADStudio, tile: TileId) -> DecodedTile {
        let layer = &app.geo.map.engine.layers[&tab_id(app)];
        let mesh = tile_mesh(&layer.grid, tile, &layer.to_drawing, 0.3).unwrap();
        DecodedTile {
            width: 256,
            height: 256,
            rgba: vec![128; 256 * 256 * 4],
            mesh: mesh.vertices,
        }
    }

    fn deliver(app: &mut OpenCADStudio, tile: TileId) {
        let r = TileResult {
            tab_id: tab_id(app),
            layer: app.geo.map.engine.layers[&tab_id(app)].key.clone(),
            tile,
            result: Ok(decoded(app, tile)),
        };
        let _ = app.on_geo_map_tile(r);
    }

    #[test]
    fn the_boca_del_rio_view_requests_its_tiles_centre_first() {
        let mut app = boca_scenario();
        assert!(app.geo_map_wants_tick());
        let _ = app.on_geo_map_tick();
        let wanted = app.geo.map.engine.wanted(tab_id(&app)).to_vec();
        assert!(!wanted.is_empty() && wanted.len() <= MAX_TILES);
        assert!(matches!(wanted[0].level, 17 | 18), "{:?}", wanted[0]);
        assert_eq!(app.geo.map.engine.in_flight(tab_id(&app)), MAX_IN_FLIGHT.min(wanted.len()));
        // Nothing has arrived: nothing is drawn yet.
        assert!(app.tabs[app.active_tab].scene.map_tiles.is_empty());
    }

    #[test]
    fn arriving_tiles_are_drawn_where_the_drawing_has_them() {
        let mut app = boca_scenario();
        let _ = app.on_geo_map_tick();
        let first = app.geo.map.engine.wanted(tab_id(&app))[0];
        deliver(&mut app, first);
        let tiles = app.tabs[app.active_tab].scene.map_tiles.clone();
        assert_eq!(tiles.len(), 1);
        let m = &tiles[0];
        // The tile under the view centre covers Boca del Río in UTM, with
        // double-single precision (high + low ≈ f64).
        let x = |c: [f32; 3], l: [f32; 3]| (c[0] as f64 + l[0] as f64, c[1] as f64 + l[1] as f64);
        let (x0, y0) = x(m.corners[0], m.corners_low[0]);
        let (x2, y2) = x(m.corners[2], m.corners_low[2]);
        assert!(x0 <= BOCA_UTM.0 && BOCA_UTM.0 <= x2 && y0 <= BOCA_UTM.1 && BOCA_UTM.1 <= y2, "{x0},{y0} – {x2},{y2}");
        for v in &m.verts {
            let (vx, vy) = (v.pos[0] as f64 + v.pos_low[0] as f64, v.pos[1] as f64 + v.pos_low[1] as f64);
            assert!((vx - BOCA_UTM.0).abs() < 500.0 && (vy - BOCA_UTM.1).abs() < 500.0);
        }
        assert!(m.file_path.starts_with("map:esri.world_imagery:EPSG:32614:"));
        assert_eq!(app.map_attribution().as_deref().map(|a| a.contains("Esri")), Some(true));
        // A freed request slot is refilled at once.
        assert_eq!(app.geo.map.engine.in_flight(tab_id(&app)), MAX_IN_FLIGHT);
    }

    #[test]
    fn panning_requests_the_new_tiles_and_keeps_the_cached_ones() {
        let mut app = boca_scenario();
        let _ = app.on_geo_map_tick();
        let first = app.geo.map.engine.wanted(tab_id(&app)).to_vec();
        for t in first.clone() {
            deliver(&mut app, t);
        }
        assert_eq!(app.tabs[app.active_tab].scene.map_tiles.len(), first.len());
        // Pan 2 km east: new tiles, and the drawing's own data is untouched.
        set_view(&mut app, (BOCA_UTM.0 + 2000.0, BOCA_UTM.1), 300.0, 180.0);
        let _ = app.on_geo_map_tick();
        let moved = app.geo.map.engine.wanted(tab_id(&app)).to_vec();
        assert!(moved.iter().all(|t| !first.contains(t)));
        // Pan back: everything is still cached, no request needed.
        set_view(&mut app, BOCA_UTM, 300.0, 180.0);
        let _ = app.on_geo_map_tick();
        assert_eq!(app.tabs[app.active_tab].scene.map_tiles.len(), first.len());
    }

    #[test]
    fn zooming_in_keeps_coarse_tiles_as_fill_until_fine_ones_arrive() {
        let mut app = boca_scenario();
        let _ = app.on_geo_map_tick();
        let coarse = app.geo.map.engine.wanted(tab_id(&app)).to_vec();
        for t in coarse.clone() {
            deliver(&mut app, t);
        }
        set_view(&mut app, BOCA_UTM, 75.0, 45.0); // 4× zoom in
        let _ = app.on_geo_map_tick();
        let fine_level = app.geo.map.engine.wanted(tab_id(&app))[0].level;
        assert!(fine_level > coarse[0].level);
        let shown = app.tabs[app.active_tab].scene.map_tiles.clone();
        assert!(!shown.is_empty(), "coarse tiles fill the view meanwhile");
        assert!(shown.iter().all(|m| m.file_path.contains(&format!(":{}/", coarse[0].level))));
    }

    #[test]
    fn off_no_crs_or_another_crs_clear_or_rebuild_the_layer() {
        let mut app = boca_scenario();
        let _ = app.on_geo_map_tick();
        let first = app.geo.map.engine.wanted(tab_id(&app))[0];
        deliver(&mut app, first);
        assert!(!app.tabs[app.active_tab].scene.map_tiles.is_empty());

        let _ = app.dispatch_command("GEOMAP OFF");
        let _ = app.on_geo_map_tick();
        assert!(app.tabs[app.active_tab].scene.map_tiles.is_empty());
        assert!(!app.geo_map_wants_tick());

        let _ = app.dispatch_command("GEOMAP ON");
        let _ = app.dispatch_command("GEOCRS NONE");
        let _ = app.on_geo_map_tick();
        assert!(app.tabs[app.active_tab].scene.map_tiles.is_empty(), "no CRS, no map");

        // A late tile of the old layer is ignored.
        let _ = app.dispatch_command("GEOCRS 32615");
        let _ = app.on_geo_map_tick();
        let stale = TileResult {
            tab_id: tab_id(&app),
            layer: LayerKey { provider: "esri.world_imagery".into(), crs: "EPSG:32614".into() },
            tile: first,
            result: Err(TileError::Failed("late".into())),
        };
        let _ = app.on_geo_map_tile(stale);
        assert!(app.tabs[app.active_tab].scene.map_tiles.is_empty());
    }

    #[test]
    fn no_data_placeholders_cap_the_level_and_magnify_the_last_level_with_data() {
        let mut app = boca_scenario();
        // Zoom in far: 60 x 36 m on 1000 px is finer than the imagery.
        set_view(&mut app, BOCA_UTM, 30.0, 18.0);
        let _ = app.on_geo_map_tick();
        let fine = app.geo.map.engine.wanted(tab_id(&app))[0];
        assert!(fine.level >= 20, "{fine:?}");
        let r = TileResult {
            tab_id: tab_id(&app),
            layer: app.geo.map.engine.layers[&tab_id(&app)].key.clone(),
            tile: fine,
            result: Err(TileError::NoData),
        };
        let _ = app.on_geo_map_tile(r);
        // Not a failure for the user: nothing on the command line.
        assert!(!app.command_line.history_plain_text().contains("could not be loaded"));
        let _ = app.on_geo_map_tick();
        let capped = app.geo.map.engine.wanted(tab_id(&app))[0];
        assert_eq!(capped.level, fine.level - 1, "plans one level coarser");
    }

    #[test]
    fn failed_tiles_are_not_retried_in_a_loop_and_are_reported_once() {
        let mut app = boca_scenario();
        let _ = app.on_geo_map_tick();
        let wanted = app.geo.map.engine.wanted(tab_id(&app)).to_vec();
        for t in wanted.iter().take(5) {
            let r = TileResult {
                tab_id: tab_id(&app),
                layer: app.geo.map.engine.layers[&tab_id(&app)].key.clone(),
                tile: *t,
                result: Err(TileError::Failed("HTTP 503".into())),
            };
            let _ = app.on_geo_map_tile(r);
        }
        let history = app.command_line.history_plain_text();
        assert_eq!(history.matches("503").count(), 1, "{history}");
        let _ = app.on_geo_map_tick();
        let layer = &app.geo.map.engine.layers[&tab_id(&app)];
        assert!(wanted.iter().take(5).all(|t| !layer.in_flight.contains(t)));
    }
}
