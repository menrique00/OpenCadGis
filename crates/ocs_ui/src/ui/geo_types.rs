//! Geospatial payloads of [`crate::ui::message::Message`]: what the map engine
//! and the GIS file pickers (`app::geo_*`) send back to the application.

use ocs_geo::map::MeshVertex;
use ocs_geo::tiles::TileId;

/// What a layer shows: one provider in one drawing CRS.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LayerKey {
    pub provider: String,
    pub crs: String,
}

/// A downloaded, decoded and reprojected tile (built off the UI thread).
#[derive(Debug, Clone)]
pub struct DecodedTile {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub mesh: Vec<MeshVertex>,
    /// Served by the disk cache (no download).
    pub from_cache: bool,
}

/// Why a tile is not drawn.
#[derive(Debug, Clone, PartialEq)]
pub enum TileError {
    /// The service has no data at this level here (it answered with its
    /// "map data not yet available" placeholder).
    NoData,
    /// Offline mode and nothing usable stored.
    Offline,
    /// Network, HTTP or decoding failure.
    Failed(String),
}

/// One tile request's outcome.
#[derive(Debug, Clone)]
pub struct TileResult {
    pub tab_id: u64,
    pub layer: LayerKey,
    pub tile: TileId,
    pub result: Result<DecodedTile, TileError>,
}

/// What a geospatial file picker is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeoFileKind {
    /// GEOIMPORT: a GIS vector file.
    Import,
    /// GEOIMAGE: a georeferenced raster.
    Image,
    /// GEOEXPORT: where the GeoJSON goes.
    Export,
    /// GEOSURFACE: a CSV / TXT point file.
    Surface,
}

impl GeoFileKind {
    pub fn command(self) -> &'static str {
        match self {
            GeoFileKind::Import => "GEOIMPORT",
            GeoFileKind::Image => "GEOIMAGE",
            GeoFileKind::Export => "GEOEXPORT",
            GeoFileKind::Surface => "GEOSURFACE NEW",
        }
    }
}
