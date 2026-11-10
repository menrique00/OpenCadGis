//! ArcGIS REST MapServer: service URL, `?f=json` description and errors.
//!
//! Only the fields the tile engine needs are read; anything else in the
//! document is ignored, so newer server versions keep working.

use super::{ProviderError, ServiceInfo};
use crate::tiles::{Extent, Lod, TileGrid};
use serde::Deserialize;

/// The fields of a MapServer description this crate reads.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapServerInfo {
    #[serde(default)]
    pub map_name: Option<String>,
    #[serde(default)]
    pub copyright_text: Option<String>,
    #[serde(default)]
    pub spatial_reference: Option<SpatialReference>,
    #[serde(default)]
    pub single_fused_map_cache: Option<bool>,
    #[serde(default)]
    pub tile_info: Option<TileInfo>,
    #[serde(default)]
    pub full_extent: Option<EsriExtent>,
    #[serde(default)]
    pub export_tiles_allowed: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpatialReference {
    #[serde(default)]
    pub wkid: Option<i64>,
    #[serde(default)]
    pub latest_wkid: Option<i64>,
    #[serde(default)]
    pub wkt: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TileInfo {
    pub rows: u32,
    pub cols: u32,
    #[serde(default)]
    pub format: Option<String>,
    pub origin: EsriPoint,
    #[serde(default)]
    pub spatial_reference: Option<SpatialReference>,
    #[serde(default)]
    pub lods: Vec<EsriLod>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct EsriPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct EsriLod {
    pub level: u32,
    pub resolution: f64,
    #[serde(default)]
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct EsriExtent {
    pub xmin: f64,
    pub ymin: f64,
    pub xmax: f64,
    pub ymax: f64,
}

#[derive(Deserialize)]
struct ErrorDoc {
    error: ErrorBody,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    code: Option<i64>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    details: Vec<String>,
}

/// ESRI's own well-known ids for CRS that also have an EPSG code.
/// `latestWkid`, when present, is preferred by [`service_info`].
pub fn esri_wkid_to_epsg(wkid: i64) -> Option<u32> {
    match wkid {
        // Web Mercator (Auxiliary Sphere) and its historical ids.
        102100 | 102113 | 900913 | 3857 => Some(3857),
        // EPSG range: the wkid is the EPSG code.
        1..=32767 => Some(wkid as u32),
        _ => None,
    }
}

/// The normalised service URL: `…/MapServer`, without query or trailing
/// slash, `http`/`https` only.
pub(super) fn service_url(url: &str) -> Result<String, ProviderError> {
    let url = url.trim();
    let url = url.split(['?', '#']).next().unwrap_or(url).trim_end_matches('/');
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(ProviderError::InvalidUrl("it must start with https:// or http://".into()));
    }
    let lower = url.to_ascii_lowercase();
    match lower.rfind("/mapserver") {
        Some(at) if lower[at..].len() == "/mapserver".len() => Ok(url.to_string()),
        // `…/MapServer/tile/…` or `…/MapServer/0`: keep up to MapServer.
        Some(at) => Ok(url[..at + "/mapserver".len()].to_string()),
        None => Err(ProviderError::InvalidUrl(
            "an ArcGIS MapServer URL ends in /MapServer".into(),
        )),
    }
}

/// An ArcGIS error document (`{"error": {...}}`), if `body` is one.
pub(super) fn error_in(body: &[u8]) -> Option<ProviderError> {
    let doc: ErrorDoc = serde_json::from_slice(body).ok()?;
    let mut message = doc.error.message.unwrap_or_default();
    if !doc.error.details.is_empty() {
        message = format!("{message} ({})", doc.error.details.join("; "));
    }
    Some(ProviderError::Service {
        code: doc.error.code,
        message,
    })
}

/// Parses a MapServer `?f=json` description.
pub fn parse_mapserver(body: &[u8]) -> Result<MapServerInfo, ProviderError> {
    if let Some(err) = error_in(body) {
        return Err(err);
    }
    serde_json::from_slice(body).map_err(|e| ProviderError::InvalidMetadata(e.to_string()))
}

/// The tile grid, CRS, extent and attribution of a MapServer description.
pub(super) fn service_info(body: &[u8]) -> Result<ServiceInfo, ProviderError> {
    let doc = parse_mapserver(body)?;
    let tile = doc
        .tile_info
        .ok_or_else(|| ProviderError::NotTiled("the description has no tileInfo".into()))?;
    if doc.single_fused_map_cache == Some(false) {
        return Err(ProviderError::NotTiled(
            "the service is not a single fused map cache".into(),
        ));
    }
    let sr = tile
        .spatial_reference
        .as_ref()
        .or(doc.spatial_reference.as_ref())
        .ok_or_else(|| ProviderError::InvalidMetadata("no spatialReference".into()))?;
    let wkid = sr.latest_wkid.or(sr.wkid).unwrap_or(0);
    let crs_epsg = sr
        .latest_wkid
        .and_then(esri_wkid_to_epsg)
        .or_else(|| sr.wkid.and_then(esri_wkid_to_epsg))
        .ok_or(ProviderError::UnsupportedCrs { wkid })?;

    let mut lods: Vec<Lod> = tile
        .lods
        .iter()
        .filter(|l| l.resolution.is_finite() && l.resolution > 0.0)
        .map(|l| Lod {
            level: l.level,
            resolution: l.resolution,
            scale: l.scale,
        })
        .collect();
    lods.sort_by(|a, b| b.resolution.total_cmp(&a.resolution));
    if lods.is_empty() {
        return Err(ProviderError::NotTiled("tileInfo lists no levels".into()));
    }
    if tile.rows == 0 || tile.cols == 0 || !tile.origin.x.is_finite() || !tile.origin.y.is_finite() {
        return Err(ProviderError::NotTiled("invalid tile size or origin".into()));
    }
    let full_extent = doc
        .full_extent
        .map(|e| Extent::new(e.xmin, e.ymin, e.xmax, e.ymax))
        .filter(Extent::is_finite);

    Ok(ServiceInfo {
        title: doc.map_name.unwrap_or_default(),
        grid: TileGrid {
            crs_epsg,
            origin: (tile.origin.x, tile.origin.y),
            tile_width: tile.cols,
            tile_height: tile.rows,
            lods,
            extent: full_extent,
        },
        full_extent,
        attribution: doc.copyright_text.unwrap_or_default().trim().to_string(),
        export_tiles_allowed: doc.export_tiles_allowed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_url_normalisation() {
        let base = "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer";
        for input in [
            base.to_string(),
            format!("{base}/"),
            format!("{base}?f=json"),
            format!("  {base}?f=pjson#x "),
            format!("{base}/tile/16/29218/15266"),
            format!("{base}/0"),
        ] {
            assert_eq!(service_url(&input).unwrap(), base, "{input}");
        }
        assert!(service_url("ftp://x/MapServer").is_err());
        assert!(service_url("https://example.com/ImageServer").is_err());
        assert!(service_url("server.arcgisonline.com/MapServer").is_err());
    }

    #[test]
    fn esri_wkids() {
        assert_eq!(esri_wkid_to_epsg(102100), Some(3857));
        assert_eq!(esri_wkid_to_epsg(102113), Some(3857));
        assert_eq!(esri_wkid_to_epsg(4326), Some(4326));
        assert_eq!(esri_wkid_to_epsg(32614), Some(32614));
        assert_eq!(esri_wkid_to_epsg(102003), None, "ESRI-only CRS");
    }

    #[test]
    fn error_documents_and_garbage() {
        let err = br#"{"error":{"code":499,"message":"Token Required","details":["sign in"]}}"#;
        assert_eq!(
            service_info(err),
            Err(ProviderError::Service {
                code: Some(499),
                message: "Token Required (sign in)".into()
            })
        );
        assert!(matches!(service_info(b"<html></html>"), Err(ProviderError::InvalidMetadata(_))));
        assert!(matches!(
            service_info(br#"{"mapName":"Dynamic","spatialReference":{"wkid":4326}}"#),
            Err(ProviderError::NotTiled(_))
        ));
    }

    #[test]
    fn non_mercator_and_unknown_crs() {
        let geographic = br#"{
            "mapName": "Geo", "copyrightText": "Someone",
            "spatialReference": {"wkid": 4326},
            "tileInfo": {"rows": 512, "cols": 512, "format": "PNG",
                "origin": {"x": -180, "y": 90},
                "lods": [{"level": 1, "resolution": 0.17578125, "scale": 0},
                         {"level": 0, "resolution": 0.3515625, "scale": 0}]}
        }"#;
        let info = service_info(geographic).unwrap();
        assert_eq!(info.grid.crs_epsg, 4326);
        assert_eq!(info.grid.tile_width, 512);
        assert_eq!(info.grid.min_level(), Some(0), "levels sorted coarse → fine");
        assert_eq!(info.attribution, "Someone");

        let unknown = String::from_utf8_lossy(geographic).replace("4326", "102003");
        assert_eq!(service_info(unknown.as_bytes()), Err(ProviderError::UnsupportedCrs { wkid: 102003 }));
    }
}
