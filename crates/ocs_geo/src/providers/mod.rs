//! Map providers: tiled map services the application can draw under the CAD
//! geometry.
//!
//! This module is **network-free**. A provider builds request URLs, parses
//! the service's answers and validates tile bytes; the host performs the
//! HTTP requests (native `ureq` or the browser's `fetch`). That keeps every
//! rule here testable offline and identical on desktop and web.
//!
//! Flow: [`ProviderConfig`] (what the user configured) →
//! [`Provider::metadata_url`] → host fetches → [`Provider::apply_metadata`]
//! (grid, CRS, extent, attribution taken from the service itself) →
//! [`Provider::tile_url`] → host fetches → [`validate_tile`].
//!
//! Kinds: ArcGIS MapServer (`arcgis`), XYZ templates (`xyz`), OGC WMTS
//! (`wmts`) and OGC WMS (`wms`, tiled on a regular grid). The OGC ones share
//! their URL, XML and CRS rules (`ows`).

mod arcgis;
mod ows;
mod wms;
mod wmts;
mod xyz;

pub use arcgis::{esri_wkid_to_epsg, parse_mapserver, MapServerInfo};

use crate::tiles::{Extent, TileGrid, TileId};
use serde::{Deserialize, Serialize};
use std::fmt;

/// The kinds of service a provider can be. Only the supported ones can be
/// connected today; the others are declared so configurations and the UI
/// can already name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// ArcGIS REST MapServer with a tile cache (`…/MapServer`).
    ArcGisMapServer,
    /// URL template with `{z}`, `{x}`, `{y}` on the Web Mercator grid.
    Xyz,
    /// OGC Web Map Service (1.1.1 / 1.3.0), requested tile by tile.
    Wms,
    /// OGC Web Map Tile Service 1.0.0 (KVP or RESTful).
    Wmts,
    ArcGisImageServer,
    ArcGisVectorTileServer,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 6] = [
        ProviderKind::ArcGisMapServer,
        ProviderKind::Xyz,
        ProviderKind::Wms,
        ProviderKind::Wmts,
        ProviderKind::ArcGisImageServer,
        ProviderKind::ArcGisVectorTileServer,
    ];

    pub fn is_supported(self) -> bool {
        matches!(
            self,
            ProviderKind::ArcGisMapServer | ProviderKind::Xyz | ProviderKind::Wms | ProviderKind::Wmts
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::ArcGisMapServer => "ArcGIS MapServer",
            ProviderKind::Xyz => "XYZ tiles",
            ProviderKind::Wms => "WMS",
            ProviderKind::Wmts => "WMTS",
            ProviderKind::ArcGisImageServer => "ArcGIS ImageServer",
            ProviderKind::ArcGisVectorTileServer => "ArcGIS VectorTileServer",
        }
    }
}

/// What kind of picture a provider shows, for the Aerial / Road switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MapStyle {
    Aerial,
    Road,
    Topographic,
    Hillshade,
    Other,
}

/// A provider as configured (built-in or added by the user). Serialisable,
/// so custom providers can be saved in the user's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Stable id: `esri.world_imagery`, `user.<name>`.
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    /// Service URL (`…/MapServer`), XYZ template (`…/{z}/{x}/{y}.png`) or
    /// OGC service address. For WMS and WMTS, the usual parameters in the
    /// URL choose what is shown (`LAYERS=`/`LAYER=`, `STYLES=`/`STYLE=`,
    /// `FORMAT=`, `CRS=`, `TILEMATRIXSET=`); others go to the server as they
    /// are.
    pub url: String,
    pub style: MapStyle,
    /// Attribution shown when the service does not state one (XYZ).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
    /// XYZ only: finest level the service serves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_level: Option<u32>,
    /// Built-in providers cannot be removed or edited.
    #[serde(default)]
    pub builtin: bool,
    /// XYZ only: access key, put where the URL template says `{key}`
    /// (appended as `key=` when it does not).
    /// Never stored in the drawing or in the tile cache key; the host keeps
    /// it in the user's settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

/// Provider a drawing shows when the map is turned on before one is chosen.
pub const DEFAULT_PROVIDER: &str = "carto.voyager";

/// Every built-in provider: the ESRI basemaps, then CARTO.
pub fn builtin_providers() -> Vec<ProviderConfig> {
    let mut all = esri_defaults();
    all.extend(carto_defaults());
    all
}

/// CARTO basemaps (XYZ on Web Mercator). Their terms require the
/// OpenStreetMap and CARTO attribution.
pub fn carto_defaults() -> Vec<ProviderConfig> {
    vec![ProviderConfig {
        id: "carto.voyager".into(),
        name: "CARTO Voyager".into(),
        kind: ProviderKind::Xyz,
        url: "https://basemaps.cartocdn.com/rastertiles/voyager/{z}/{x}/{y}.png?key={key}".into(),
        style: MapStyle::Road,
        attribution: Some("© OpenStreetMap contributors © CARTO".into()),
        max_level: Some(20),
        builtin: true,
        api_key: None,
    }]
}

/// ArcGIS Online basemaps named by the specification. Public services;
/// their terms of use require the attribution each one states.
pub fn esri_defaults() -> Vec<ProviderConfig> {
    let esri = |id: &str, name: &str, path: &str, style| ProviderConfig {
        id: format!("esri.{id}"),
        name: name.to_string(),
        kind: ProviderKind::ArcGisMapServer,
        url: format!("https://server.arcgisonline.com/ArcGIS/rest/services/{path}/MapServer"),
        style,
        attribution: None,
        max_level: None,
        builtin: true,
        api_key: None,
    };
    vec![
        esri("world_imagery", "ESRI World Imagery", "World_Imagery", MapStyle::Aerial),
        esri("world_street_map", "ESRI World Street Map", "World_Street_Map", MapStyle::Road),
        esri("world_topo_map", "ESRI World Topographic Map", "World_Topo_Map", MapStyle::Topographic),
        esri(
            "world_hillshade",
            "ESRI World Hillshade",
            "Elevation/World_Hillshade",
            MapStyle::Hillshade,
        ),
    ]
}

/// Errors of a provider (configuration, service answers, tiles).
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderError {
    /// The URL is not usable for this kind of provider.
    InvalidUrl(String),
    /// This kind of service is declared but not implemented yet.
    Unsupported(ProviderKind),
    /// The service answered with an error document.
    Service { code: Option<i64>, message: String },
    /// The answer is not the expected document.
    InvalidMetadata(String),
    /// The service is not tiled (dynamic export only), or its grid is unusable.
    NotTiled(String),
    /// The grid's CRS is not one this application can reproject.
    UnsupportedCrs { wkid: i64 },
    /// `tile_url` before the metadata was applied.
    NotConnected,
    /// The tile is outside the grid or its level does not exist.
    TileOutOfRange(TileId),
    /// The downloaded bytes are not an image.
    InvalidTile(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProviderError::InvalidUrl(why) => write!(f, "invalid service URL: {why}"),
            ProviderError::Unsupported(kind) => {
                write!(f, "{} services are not supported yet", kind.label())
            }
            ProviderError::Service { code: Some(c), message } => {
                write!(f, "the service answered with error {c}: {message}")
            }
            ProviderError::Service { code: None, message } => {
                write!(f, "the service answered with an error: {message}")
            }
            ProviderError::InvalidMetadata(why) => write!(f, "unexpected service description: {why}"),
            ProviderError::NotTiled(why) => write!(f, "the service has no usable tile cache: {why}"),
            ProviderError::UnsupportedCrs { wkid } => {
                write!(f, "the service uses coordinate system wkid {wkid}, which is not supported")
            }
            ProviderError::NotConnected => write!(f, "the service description has not been read yet"),
            ProviderError::TileOutOfRange(t) => {
                write!(f, "tile {}/{}/{} is outside the service's grid", t.level, t.row, t.col)
            }
            ProviderError::InvalidTile(why) => write!(f, "the downloaded tile is not an image: {why}"),
        }
    }
}

impl std::error::Error for ProviderError {}

/// What a connected provider knows about its service.
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceInfo {
    /// Name the service gives itself.
    pub title: String,
    pub grid: TileGrid,
    /// Full extent in the grid CRS, as the service states it.
    pub full_extent: Option<Extent>,
    pub attribution: String,
    /// Whether the service allows exporting tiles for offline use. Bulk
    /// download for offline caching must respect it.
    pub export_tiles_allowed: Option<bool>,
}

/// What an OGC provider read from its capabilities to build tile requests.
#[derive(Debug, Clone, PartialEq)]
enum Ogc {
    Wms(wms::Wms),
    Wmts(wmts::Wmts),
}

/// A configured provider, with the service description once applied.
#[derive(Debug, Clone, PartialEq)]
pub struct Provider {
    pub config: ProviderConfig,
    info: Option<ServiceInfo>,
    ogc: Option<Ogc>,
}

impl Provider {
    /// Validates the configuration. XYZ providers are connected at once
    /// (their grid is the standard one); ArcGIS, WMS and WMTS ones after
    /// [`Self::apply_metadata`].
    pub fn new(config: ProviderConfig) -> Result<Self, ProviderError> {
        if !config.kind.is_supported() {
            return Err(ProviderError::Unsupported(config.kind));
        }
        let info = match config.kind {
            ProviderKind::ArcGisMapServer => {
                arcgis::service_url(&config.url)?;
                None
            }
            ProviderKind::Xyz => Some(xyz::info(&config)?),
            ProviderKind::Wms => {
                wms::metadata_url(&config.url)?;
                None
            }
            ProviderKind::Wmts => {
                wmts::metadata_url(&config.url)?;
                None
            }
            _ => unreachable!("checked by is_supported"),
        };
        Ok(Self { config, info, ogc: None })
    }

    /// The URL of the service description, or `None` when the provider
    /// needs none (XYZ).
    pub fn metadata_url(&self) -> Option<String> {
        match self.config.kind {
            ProviderKind::ArcGisMapServer => arcgis::service_url(&self.config.url)
                .ok()
                .map(|base| format!("{base}?f=json")),
            ProviderKind::Wms => wms::metadata_url(&self.config.url).ok(),
            ProviderKind::Wmts => wmts::metadata_url(&self.config.url).ok(),
            _ => None,
        }
    }

    /// Reads the service description fetched from [`Self::metadata_url`].
    pub fn apply_metadata(&mut self, body: &[u8]) -> Result<&ServiceInfo, ProviderError> {
        let (info, ogc) = match self.config.kind {
            ProviderKind::ArcGisMapServer => (arcgis::service_info(body)?, None),
            ProviderKind::Wms => {
                let (info, wms) = wms::service_info(&self.config, body)?;
                (info, Some(Ogc::Wms(wms)))
            }
            ProviderKind::Wmts => {
                let (info, wmts) = wmts::service_info(&self.config.url, body)?;
                (info, Some(Ogc::Wmts(wmts)))
            }
            _ => return Err(ProviderError::Unsupported(self.config.kind)),
        };
        self.ogc = ogc;
        Ok(self.info.insert(info))
    }

    pub fn info(&self) -> Option<&ServiceInfo> {
        self.info.as_ref()
    }

    pub fn is_connected(&self) -> bool {
        self.info.is_some()
    }

    pub fn grid(&self) -> Option<&TileGrid> {
        self.info.as_ref().map(|i| &i.grid)
    }

    /// The attribution to display while this provider's tiles are visible.
    pub fn attribution(&self) -> String {
        self.info
            .as_ref()
            .map(|i| i.attribution.clone())
            .filter(|a| !a.trim().is_empty())
            .or_else(|| self.config.attribution.clone())
            .unwrap_or_else(|| self.config.name.clone())
    }

    /// The request URL of one tile.
    pub fn tile_url(&self, tile: TileId) -> Result<String, ProviderError> {
        let grid = self.grid().ok_or(ProviderError::NotConnected)?;
        let extent = grid
            .tile_extent(tile)
            .ok_or(ProviderError::TileOutOfRange(tile))?;
        if let Some(data) = &grid.extent {
            if data.intersection(&extent).is_none() {
                return Err(ProviderError::TileOutOfRange(tile));
            }
        }
        match self.config.kind {
            ProviderKind::ArcGisMapServer => {
                let base = arcgis::service_url(&self.config.url)?;
                Ok(format!("{base}/tile/{}/{}/{}", tile.level, tile.row, tile.col))
            }
            ProviderKind::Xyz => Ok(xyz::tile_url(&self.config.url, tile, self.config.api_key.as_deref())),
            ProviderKind::Wms | ProviderKind::Wmts => match &self.ogc {
                Some(Ogc::Wms(wms)) => wms.tile_url(grid, tile),
                Some(Ogc::Wmts(wmts)) => wmts.tile_url(tile),
                None => Err(ProviderError::NotConnected),
            },
            kind => Err(ProviderError::Unsupported(kind)),
        }
    }
}

/// Image format of a downloaded tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileFormat {
    Jpeg,
    Png,
    Webp,
}

/// Checks downloaded tile bytes by their signature (the HTTP status alone is
/// not enough: ArcGIS answers some errors with HTTP 200 and a JSON body, WMS
/// and WMTS servers with an XML exception report).
pub fn validate_tile(bytes: &[u8]) -> Result<TileFormat, ProviderError> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok(TileFormat::Jpeg);
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Ok(TileFormat::Png);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok(TileFormat::Webp);
    }
    if let Some(err) = arcgis::error_in(bytes).or_else(|| ows::exception_in(bytes)) {
        return Err(err);
    }
    Err(ProviderError::InvalidTile(if bytes.is_empty() {
        "empty response".into()
    } else {
        format!("{} bytes of unknown content", bytes.len())
    }))
}

/// Whether decoded RGBA pixels are a "no data here" placeholder rather than
/// map content. ArcGIS Online answers tiles beyond its coverage with HTTP 200
/// and a valid JPEG ("Map data not yet available"): flat grey RGB(204, 204,
/// 204) over ~94 % of the pixels. Measured on World Imagery at Boca del Río:
/// levels 16–19 are imagery (0 % such pixels), levels 20–21 are the
/// placeholder. Real imagery does not come near a single exact grey.
pub fn is_placeholder_tile(rgba: &[u8]) -> bool {
    let pixels = rgba.len() / 4;
    if pixels == 0 {
        return false;
    }
    let flat_grey = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| {
            let (r, g, b) = (p[0], p[1], p[2]);
            (200..=208).contains(&r) && r.abs_diff(g) <= 2 && g.abs_diff(b) <= 2
        })
        .count();
    flat_grey * 100 >= pixels * 85
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_tiles_are_told_from_imagery() {
        let tile = |rgb: [u8; 3], share: f64| {
            let n = 256 * 256;
            let flat = (n as f64 * share) as usize;
            let mut v = Vec::with_capacity(n * 4);
            for i in 0..n {
                let c = if i < flat { rgb } else { [(i % 251) as u8, (i % 241) as u8, (i % 239) as u8] };
                v.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            v
        };
        assert!(is_placeholder_tile(&tile([204, 204, 204], 0.94)), "ESRI no-data tile");
        assert!(is_placeholder_tile(&tile([203, 204, 205], 0.9)), "JPEG noise");
        assert!(!is_placeholder_tile(&tile([204, 204, 204], 0.5)), "half grey is content");
        assert!(!is_placeholder_tile(&tile([34, 57, 31], 0.95)), "flat vegetation is content");
        assert!(!is_placeholder_tile(&tile([204, 180, 160], 0.95)), "flat sand is content");
        assert!(!is_placeholder_tile(&[]));
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn connected(id: &str, file: &str) -> Provider {
        let cfg = esri_defaults().into_iter().find(|c| c.id == id).unwrap();
        let mut p = Provider::new(cfg).unwrap();
        p.apply_metadata(&fixture(file)).unwrap();
        p
    }

    #[test]
    fn the_four_esri_services_of_the_specification() {
        let d = esri_defaults();
        let urls: Vec<&str> = d.iter().map(|c| c.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer",
                "https://server.arcgisonline.com/ArcGIS/rest/services/World_Street_Map/MapServer",
                "https://server.arcgisonline.com/ArcGIS/rest/services/World_Topo_Map/MapServer",
                "https://server.arcgisonline.com/ArcGIS/rest/services/Elevation/World_Hillshade/MapServer",
            ]
        );
        assert!(d.iter().all(|c| c.builtin && c.kind == ProviderKind::ArcGisMapServer));
    }

    #[test]
    fn real_esri_metadata_is_read_not_assumed() {
        for (id, file) in [
            ("esri.world_imagery", "World_Imagery.json"),
            ("esri.world_street_map", "World_Street_Map.json"),
            ("esri.world_topo_map", "World_Topo_Map.json"),
            ("esri.world_hillshade", "World_Hillshade.json"),
        ] {
            let p = connected(id, file);
            let info = p.info().unwrap();
            assert_eq!(info.grid.crs_epsg, 3857, "{id}: wkid 102100 → EPSG:3857");
            assert_eq!((info.grid.tile_width, info.grid.tile_height), (256, 256));
            assert_eq!(info.grid.lods.len(), 24);
            assert_eq!(info.grid.max_level(), Some(23));
            assert!((info.grid.origin.0 + 20_037_508.342_787).abs() < 1e-6);
            assert!(info.attribution.contains("Esri"), "{id}: {}", info.attribution);
            assert_eq!(info.export_tiles_allowed, Some(false));
            assert!(info.full_extent.is_some());
        }
    }

    #[test]
    fn esri_tile_urls() {
        let p = connected("esri.world_imagery", "World_Imagery.json");
        let t = TileId { level: 16, row: 29218, col: 15266 };
        assert_eq!(
            p.tile_url(t).unwrap(),
            "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/16/29218/15266"
        );
        assert_eq!(p.tile_url(TileId { level: 30, row: 0, col: 0 }), Err(ProviderError::TileOutOfRange(TileId { level: 30, row: 0, col: 0 })));
        assert!(matches!(p.tile_url(TileId { level: 2, row: 9, col: 9 }), Err(ProviderError::TileOutOfRange(_))));
    }

    #[test]
    fn metadata_url_and_not_connected() {
        let cfg = esri_defaults().remove(0);
        let p = Provider::new(cfg).unwrap();
        assert_eq!(
            p.metadata_url().unwrap(),
            "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer?f=json"
        );
        assert!(!p.is_connected());
        assert_eq!(p.tile_url(TileId { level: 0, row: 0, col: 0 }), Err(ProviderError::NotConnected));
        assert_eq!(p.attribution(), "ESRI World Imagery", "name until the service states one");
    }

    #[test]
    fn unsupported_kinds_are_rejected_clearly() {
        let mut cfg = esri_defaults().remove(0);
        for kind in ProviderKind::ALL.into_iter().filter(|k| !k.is_supported()) {
            cfg.kind = kind;
            assert_eq!(Provider::new(cfg.clone()), Err(ProviderError::Unsupported(kind)));
        }
    }

    #[test]
    fn tile_validation_by_signature() {
        assert_eq!(validate_tile(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]), Ok(TileFormat::Jpeg));
        assert_eq!(validate_tile(b"\x89PNG\r\n\x1a\n...."), Ok(TileFormat::Png));
        assert_eq!(validate_tile(b"RIFF\0\0\0\0WEBPVP8 "), Ok(TileFormat::Webp));
        assert!(matches!(
            validate_tile(br#"{"error":{"code":404,"message":"Not Found","details":[]}}"#),
            Err(ProviderError::Service { code: Some(404), .. })
        ));
        assert!(matches!(
            validate_tile(b"<ServiceExceptionReport><ServiceException>Invalid BBOX</ServiceException></ServiceExceptionReport>"),
            Err(ProviderError::Service { message, .. }) if message == "Invalid BBOX"
        ));
        assert!(matches!(validate_tile(b""), Err(ProviderError::InvalidTile(_))));
        assert!(matches!(validate_tile(b"<html>proxy login</html>"), Err(ProviderError::InvalidTile(_))));
    }

    #[test]
    fn provider_configs_round_trip_as_json() {
        let all = esri_defaults();
        let json = serde_json::to_string(&all).unwrap();
        let back: Vec<ProviderConfig> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, all);
    }
}
