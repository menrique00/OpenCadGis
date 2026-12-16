//! OGC WMTS 1.0.0: capabilities, tile matrix sets and tile requests (KVP or
//! RESTful `ResourceURL` templates).
//!
//! The service's own `TileMatrixSet` is read, never assumed: its CRS, the
//! top-left corner and the scale of each matrix become a [`TileGrid`].
//!
//! The user chooses the layer, matrix set, style and format with the usual
//! parameters in the configured URL (`LAYER=`, `TILEMATRIXSET=`, `STYLE=`,
//! `FORMAT=`); without them, the first layer, a Web Mercator set when the
//! layer has one, its default style and PNG (else JPEG) are used.

use super::ows::{self, OwsUrl, METRES_PER_DEGREE, PIXEL_SIZE_M};
use super::{ProviderError, ServiceInfo};
use crate::crs::CrsCatalog;
use crate::tiles::{Extent, Lod, TileGrid, TileId};
use roxmltree::Node;

/// Parameters this crate writes itself; any other in the configured URL is
/// passed through to the server.
const OURS: &[&str] = &[
    "SERVICE",
    "REQUEST",
    "VERSION",
    "LAYER",
    "STYLE",
    "FORMAT",
    "TILEMATRIXSET",
    "TILEMATRIX",
    "TILEROW",
    "TILECOL",
];

/// What a WMTS provider needs to request tiles, read from the capabilities.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Wmts {
    layer: String,
    style: String,
    format: String,
    matrix_set: String,
    /// `TileMatrix` identifier of each level of the grid (index = level).
    matrices: Vec<String>,
    /// RESTful tile template, when the service offers one.
    template: Option<String>,
    /// KVP `GetTile` endpoint.
    kvp_base: String,
    /// Extra parameters of the configured URL, sent with every request.
    extra: Vec<(String, String)>,
    /// `{Dimension}` → default value, for RESTful templates.
    dimensions: Vec<(String, String)>,
}

/// URL of the capabilities document. A URL to a static document
/// (`…/WMTSCapabilities.xml`) is used as it is.
pub(super) fn metadata_url(url: &str) -> Result<String, ProviderError> {
    let u = OwsUrl::parse(url)?;
    if u.base.to_ascii_lowercase().ends_with(".xml") {
        return Ok(url.trim().to_string());
    }
    let mut params = u.extra(OURS);
    params.extend([
        ("SERVICE".to_string(), "WMTS".to_string()),
        ("REQUEST".to_string(), "GetCapabilities".to_string()),
        ("VERSION".to_string(), "1.0.0".to_string()),
    ]);
    Ok(ows::with_params(&u.base, &params))
}

/// Reads the capabilities document for the layer the configured URL names.
pub(super) fn service_info(url: &str, body: &[u8]) -> Result<(ServiceInfo, Wmts), ProviderError> {
    if let Some(err) = ows::exception_in(body) {
        return Err(err);
    }
    let u = OwsUrl::parse(url)?;
    let doc = ows::parse_xml(body)?;
    let root = doc.root_element();
    if root.tag_name().name() != "Capabilities" {
        return Err(ProviderError::InvalidMetadata(format!(
            "expected WMTS Capabilities, found <{}>",
            root.tag_name().name()
        )));
    }
    let contents = ows::child(root, "Contents")
        .ok_or_else(|| ProviderError::InvalidMetadata("no <Contents>".into()))?;
    let layers: Vec<Node> = ows::children(contents, "Layer").collect();
    let layer = match u.get("LAYER") {
        Some(wanted) => layers
            .iter()
            .find(|l| ows::child_text(**l, "Identifier").as_deref() == Some(wanted))
            .ok_or_else(|| {
                ProviderError::InvalidMetadata(format!("the service has no layer '{wanted}'"))
            })?,
        None => layers
            .first()
            .ok_or_else(|| ProviderError::InvalidMetadata("the service lists no layer".into()))?,
    };
    let layer_id = ows::child_text(*layer, "Identifier")
        .ok_or_else(|| ProviderError::InvalidMetadata("a layer has no identifier".into()))?;

    let catalog = CrsCatalog::builtin();
    let sets: Vec<Node> = ows::children(contents, "TileMatrixSet").collect();
    let set_crs = |id: &str| {
        sets.iter()
            .find(|s| ows::child_text(**s, "Identifier").as_deref() == Some(id))
            .and_then(|s| ows::child_text(*s, "SupportedCRS"))
            .and_then(|c| ows::parse_crs(&c, &catalog))
    };
    let linked: Vec<String> = ows::children(*layer, "TileMatrixSetLink")
        .filter_map(|l| ows::child_text(l, "TileMatrixSet"))
        .collect();
    let set_id = match u.get("TILEMATRIXSET") {
        Some(wanted) if linked.iter().any(|l| l == wanted) => wanted.to_string(),
        Some(wanted) => {
            return Err(ProviderError::InvalidMetadata(format!(
                "layer '{layer_id}' has no tile matrix set '{wanted}'"
            )))
        }
        // Web Mercator first (the usual basemap grid), then any set whose
        // CRS this application knows, then the first one.
        None => linked
            .iter()
            .find(|id| set_crs(id).is_some_and(|c| c.epsg == 3857))
            .or_else(|| {
                linked
                    .iter()
                    .find(|id| set_crs(id).is_some_and(|c| catalog.by_epsg(c.epsg).is_some()))
            })
            .or_else(|| linked.first())
            .cloned()
            .ok_or_else(|| {
                ProviderError::InvalidMetadata(format!(
                    "layer '{layer_id}' links no tile matrix set"
                ))
            })?,
    };
    let set = sets
        .iter()
        .find(|s| ows::child_text(**s, "Identifier").as_deref() == Some(set_id.as_str()))
        .ok_or_else(|| {
            ProviderError::InvalidMetadata(format!("tile matrix set '{set_id}' is not described"))
        })?;
    let crs_name = ows::child_text(*set, "SupportedCRS").ok_or_else(|| {
        ProviderError::InvalidMetadata(format!("tile matrix set '{set_id}' states no CRS"))
    })?;
    let crs = ows::parse_crs(&crs_name, &catalog).ok_or_else(|| {
        ProviderError::InvalidMetadata(format!("unknown coordinate system '{crs_name}'"))
    })?;
    let (grid, matrices) = grid(*set, crs)?;

    let formats: Vec<String> = ows::children(*layer, "Format")
        .filter_map(|f| f.text().map(|t| t.trim().to_string()))
        .collect();
    let format = match u.get("FORMAT") {
        Some(f) => f.to_string(),
        None => ["image/png", "image/jpeg", "image/jpg"]
            .iter()
            .find_map(|want| formats.iter().find(|f| f.eq_ignore_ascii_case(want)))
            .or_else(|| formats.first())
            .cloned()
            .unwrap_or_else(|| "image/png".into()),
    };
    let style = match u.get("STYLE") {
        Some(s) => s.to_string(),
        None => {
            let styles: Vec<Node> = ows::children(*layer, "Style").collect();
            styles
                .iter()
                .find(|s| ows::attr(**s, "isDefault") == Some("true"))
                .or_else(|| styles.first())
                .and_then(|s| ows::child_text(*s, "Identifier"))
                .unwrap_or_else(|| "default".into())
        }
    };
    let resources: Vec<(String, String)> = ows::children(*layer, "ResourceURL")
        .filter(|r| ows::attr(*r, "resourceType") == Some("tile"))
        .filter_map(|r| {
            Some((
                ows::attr(r, "format")?.to_string(),
                ows::attr(r, "template")?.to_string(),
            ))
        })
        .collect();
    let template = resources
        .iter()
        .find(|(f, _)| f.eq_ignore_ascii_case(&format))
        .or_else(|| resources.first())
        .map(|(_, t)| t.clone());
    let dimensions = ows::children(*layer, "Dimension")
        .filter_map(|d| {
            Some((
                ows::child_text(d, "Identifier")?,
                ows::child_text(d, "Default")?,
            ))
        })
        .collect();
    let kvp_base = get_tile_href(root).unwrap_or_else(|| u.base.clone());

    let title = ows::child_text(*layer, "Title")
        .or_else(|| {
            ows::child(root, "ServiceIdentification").and_then(|s| ows::child_text(s, "Title"))
        })
        .unwrap_or_else(|| layer_id.clone());
    let attribution = ows::child(root, "ServiceProvider")
        .and_then(|p| ows::child_text(p, "ProviderName"))
        .unwrap_or_default();
    let info = ServiceInfo {
        title,
        full_extent: grid.extent,
        grid,
        attribution,
        export_tiles_allowed: None,
    };
    let wmts = Wmts {
        layer: layer_id,
        style,
        format,
        matrix_set: set_id,
        matrices,
        template,
        kvp_base,
        extra: u.extra(OURS),
        dimensions,
    };
    Ok((info, wmts))
}

/// The `GetTile` address of the KVP encoding, if the service states one.
fn get_tile_href(root: Node) -> Option<String> {
    let ops = ows::child(root, "OperationsMetadata")?;
    let op = ows::children(ops, "Operation").find(|o| ows::attr(*o, "name") == Some("GetTile"))?;
    op.descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "Get")
        .find(|get| {
            // A Get endpoint restricted to RESTful encoding is not for KVP.
            !get.descendants().any(|v| {
                v.is_element() && v.tag_name().name() == "Value" && v.text() == Some("RESTful")
            })
        })
        .and_then(|get| ows::attr(get, "href"))
        .map(str::to_string)
}

/// The tile grid of one `TileMatrixSet`, and the matrix identifier of each
/// of its levels (coarse to fine).
///
/// Matrices whose top-left corner or tile size differ from the coarsest one
/// are left out: a [`TileGrid`] has one origin and one tile size.
fn grid(set: Node, crs: ows::OwsCrs) -> Result<(TileGrid, Vec<String>), ProviderError> {
    let per_unit = if crs.geographic {
        METRES_PER_DEGREE
    } else {
        1.0
    };
    struct Matrix {
        id: String,
        resolution: f64,
        scale: f64,
        origin: (f64, f64),
        size: (u32, u32),
        count: (u32, u32),
    }
    let mut matrices: Vec<Matrix> = ows::children(set, "TileMatrix")
        .filter_map(|m| {
            let scale: f64 = ows::child_text(m, "ScaleDenominator")?.parse().ok()?;
            let (a, b) = ows::pair(&ows::child_text(m, "TopLeftCorner")?)?;
            let origin = if crs.lat_first { (b, a) } else { (a, b) };
            let num = |name| {
                ows::child_text(m, name)?
                    .parse::<u32>()
                    .ok()
                    .filter(|v| *v > 0)
            };
            Some(Matrix {
                id: ows::child_text(m, "Identifier")?,
                resolution: scale * PIXEL_SIZE_M / per_unit,
                scale,
                origin,
                size: (num("TileWidth")?, num("TileHeight")?),
                count: (num("MatrixWidth")?, num("MatrixHeight")?),
            })
        })
        .filter(|m| m.resolution.is_finite() && m.resolution > 0.0)
        .collect();
    matrices.sort_by(|a, b| b.resolution.total_cmp(&a.resolution));
    let first = matrices.first().ok_or_else(|| {
        ProviderError::NotTiled("the tile matrix set has no usable matrix".into())
    })?;
    let (origin, size) = (first.origin, first.size);
    let tolerance = first.resolution * 1e-3;
    let extent = Extent::new(
        origin.0,
        origin.1 - first.count.1 as f64 * size.1 as f64 * first.resolution,
        origin.0 + first.count.0 as f64 * size.0 as f64 * first.resolution,
        origin.1,
    );
    matrices.retain(|m| {
        m.size == size
            && (m.origin.0 - origin.0).abs() <= tolerance
            && (m.origin.1 - origin.1).abs() <= tolerance
    });
    let lods = matrices
        .iter()
        .enumerate()
        .map(|(level, m)| Lod {
            level: level as u32,
            resolution: m.resolution,
            scale: m.scale,
        })
        .collect();
    let grid = TileGrid {
        crs_epsg: crs.epsg,
        origin,
        tile_width: size.0,
        tile_height: size.1,
        lods,
        extent: Some(extent),
    };
    Ok((grid, matrices.into_iter().map(|m| m.id).collect()))
}

impl Wmts {
    pub(super) fn tile_url(&self, tile: TileId) -> Result<String, ProviderError> {
        let matrix = self
            .matrices
            .get(tile.level as usize)
            .ok_or(ProviderError::TileOutOfRange(tile))?;
        if let Some(template) = &self.template {
            let mut url = template
                .replace("{TileMatrixSet}", &ows::encode(&self.matrix_set))
                .replace("{TileMatrix}", &ows::encode(matrix))
                .replace("{TileRow}", &tile.row.to_string())
                .replace("{TileCol}", &tile.col.to_string())
                .replace("{Style}", &ows::encode(&self.style))
                .replace("{style}", &ows::encode(&self.style));
            for (name, value) in &self.dimensions {
                url = url.replace(&format!("{{{name}}}"), &ows::encode(value));
            }
            return Ok(ows::with_params(&url, &self.extra));
        }
        let mut params = self.extra.clone();
        for (k, v) in [
            ("SERVICE", "WMTS".to_string()),
            ("REQUEST", "GetTile".to_string()),
            ("VERSION", "1.0.0".to_string()),
            ("LAYER", self.layer.clone()),
            ("STYLE", self.style.clone()),
            ("FORMAT", self.format.clone()),
            ("TILEMATRIXSET", self.matrix_set.clone()),
            ("TILEMATRIX", matrix.clone()),
            ("TILEROW", tile.row.to_string()),
            ("TILECOL", tile.col.to_string()),
        ] {
            params.push((k.to_string(), v));
        }
        Ok(ows::with_params(&self.kvp_base, &params))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{MapStyle, Provider, ProviderConfig, ProviderKind};
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn provider(url: &str, file: &str) -> Provider {
        let mut p = Provider::new(ProviderConfig {
            id: "user.wmts".into(),
            name: "WMTS".into(),
            kind: ProviderKind::Wmts,
            url: url.into(),
            style: MapStyle::Other,
            attribution: None,
            max_level: None,
            builtin: false,
            api_key: None,
        })
        .unwrap();
        p.apply_metadata(&fixture(file)).unwrap();
        p
    }

    const ESRI: &str = "https://server.arcgisonline.com/arcgis/rest/services/World_Imagery/MapServer/WMTS/1.0.0/WMTSCapabilities.xml";

    #[test]
    fn metadata_urls() {
        assert_eq!(metadata_url(ESRI).unwrap(), ESRI, "static document as is");
        assert_eq!(
            metadata_url("https://h/wmts?LAYER=a&apikey=k").unwrap(),
            "https://h/wmts?apikey=k&SERVICE=WMTS&REQUEST=GetCapabilities&VERSION=1.0.0"
        );
        assert!(metadata_url("h/wmts").is_err());
    }

    #[test]
    fn web_mercator_set_with_restful_tiles() {
        let p = provider(ESRI, "wmts_web_mercator.xml");
        let info = p.info().unwrap();
        assert_eq!(info.title, "World_Imagery");
        assert_eq!(info.attribution, "Esri");
        let g = &info.grid;
        assert_eq!(g.crs_epsg, 3857);
        assert_eq!((g.tile_width, g.tile_height), (256, 256));
        assert_eq!(g.lods.len(), 4);
        // Scale 559082264.0287178 · 0.28 mm = 156543.0339 m/px at level 0.
        assert!(
            (g.lods[0].resolution - 156_543.033_928).abs() < 1e-3,
            "{}",
            g.lods[0].resolution
        );
        // Each level halves the resolution, like the standard grid.
        let std = TileGrid::web_mercator(3);
        for (a, b) in g.lods.iter().zip(&std.lods) {
            assert!((a.resolution / b.resolution - 1.0).abs() < 1e-6);
        }
        assert!((g.origin.0 + 20_037_508.342_789).abs() < 1e-3);
        // The GoogleMapsCompatible set is chosen over the default 4326 one.
        assert_eq!(
            p.tile_url(TileId { level: 3, row: 3, col: 1 }).unwrap(),
            "https://server.arcgisonline.com/arcgis/rest/services/World_Imagery/MapServer/WMTS/tile/1.0.0/World_Imagery/default/GoogleMapsCompatible/3/3/1.jpg"
        );
        // Same tile as the XYZ / ArcGIS grid: Boca del Río.
        let (x, y) = (-10_702_163.0, 2_170_437.0);
        assert_eq!(g.tile_at(3, x, y), std.tile_at(3, x, y));
    }

    #[test]
    fn geographic_set_reads_latitude_first_corners() {
        let p = provider(
            "https://h/wmts?TILEMATRIXSET=EPSG4326&apikey=k",
            "wmts_web_mercator.xml",
        );
        let g = p.grid().unwrap();
        assert_eq!(g.crs_epsg, 4326);
        assert_eq!(
            g.origin,
            (-180.0, 90.0),
            "TopLeftCorner '90 -180' is lat, lon"
        );
        // 279541132.0143589 · 0.28 mm / 111319.49 m/° = 0.703125 °/px: two
        // 256-px tiles span the world.
        assert!(
            (g.lods[0].resolution - 0.703_125).abs() < 1e-9,
            "{}",
            g.lods[0].resolution
        );
        let e = g.extent.unwrap();
        for (a, b) in [
            (e.xmin, -180.0),
            (e.ymin, -90.0),
            (e.xmax, 180.0),
            (e.ymax, 90.0),
        ] {
            assert!((a - b).abs() < 1e-9, "{e:?}");
        }
        assert_eq!(
            p.tile_url(TileId { level: 1, row: 0, col: 2 }).unwrap(),
            "https://server.arcgisonline.com/arcgis/rest/services/World_Imagery/MapServer/WMTS/tile/1.0.0/World_Imagery/default/EPSG4326/1/0/2.jpg?apikey=k"
        );
    }

    #[test]
    fn kvp_requests_with_layer_and_default_style() {
        let p = provider(
            "https://maps.example.org/wmts?LAYER=elevation&map=/srv/m.map",
            "wmts_kvp.xml",
        );
        let info = p.info().unwrap();
        assert_eq!(info.title, "Elevation shading");
        assert_eq!(info.attribution, "Example Mapping Agency");
        let g = &info.grid;
        assert_eq!(g.crs_epsg, 32614);
        assert_eq!((g.tile_width, g.tile_height), (512, 512));
        // The matrix with another corner is left out; levels sorted coarse → fine.
        assert_eq!(g.lods.len(), 2);
        assert!((g.lods[0].resolution - 100.0).abs() < 1e-9);
        assert!((g.lods[1].resolution - 50.0).abs() < 1e-9);
        assert_eq!(g.origin, (700_000.0, 2_200_000.0));
        assert_eq!(
            p.tile_url(TileId { level: 1, row: 4, col: 2 }).unwrap(),
            "https://maps.example.org/cgi/wmts?map=/srv/m.map&SERVICE=WMTS&REQUEST=GetTile&VERSION=1.0.0&LAYER=elevation&STYLE=hillshade&FORMAT=image/png&TILEMATRIXSET=utm14&TILEMATRIX=fine%201&TILEROW=4&TILECOL=2"
        );
        assert_eq!(
            p.tile_url(TileId {
                level: 2,
                row: 0,
                col: 0
            }),
            Err(ProviderError::TileOutOfRange(TileId {
                level: 2,
                row: 0,
                col: 0
            }))
        );
    }

    #[test]
    fn errors_are_reported() {
        let cfg = |url: &str| ProviderConfig {
            id: "user.wmts".into(),
            name: "WMTS".into(),
            kind: ProviderKind::Wmts,
            url: url.into(),
            style: MapStyle::Other,
            attribution: None,
            max_level: None,
            builtin: false,
            api_key: None,
        };
        let mut p = Provider::new(cfg("https://h/wmts?LAYER=nope")).unwrap();
        assert!(
            matches!(p.apply_metadata(&fixture("wmts_kvp.xml")), Err(ProviderError::InvalidMetadata(m)) if m.contains("nope"))
        );
        assert!(matches!(
            p.apply_metadata(b"<html/>"),
            Err(ProviderError::InvalidMetadata(_))
        ));
        assert!(matches!(
            p.apply_metadata(br#"<ExceptionReport><Exception exceptionCode="InvalidParameterValue"/></ExceptionReport>"#),
            Err(ProviderError::Service { .. })
        ));
        assert!(Provider::new(cfg("not a url")).is_err());
        let mut p = Provider::new(cfg("https://h/wmts?TILEMATRIXSET=none")).unwrap();
        assert!(p.apply_metadata(&fixture("wmts_web_mercator.xml")).is_err());
    }
}
