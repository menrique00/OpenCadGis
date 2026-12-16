//! OGC WMS 1.1.1 and 1.3.0: capabilities and `GetMap` requests, one per
//! tile of a regular grid.
//!
//! A WMS draws any rectangle on request, so it has no tile grid of its own.
//! The provider lays one over it: the standard Web Mercator grid when the
//! layer offers EPSG:3857, else a geographic grid (two 256-px tiles span the
//! world at level 0) when it offers EPSG:4326 or CRS:84. Tiles then go
//! through the same engine, cache and reprojection as every other service.
//!
//! The configured URL chooses the layers, styles, format and CRS with the
//! usual parameters (`LAYERS=`, `STYLES=`, `FORMAT=`, `CRS=`/`SRS=`); without
//! them the first named layer, its default style and PNG (else JPEG) are
//! used. Any other parameter is passed through to the server.

use super::ows::{self, OwsCrs, OwsUrl, METRES_PER_DEGREE, PIXEL_SIZE_M};
use super::{ProviderConfig, ProviderError, ServiceInfo};
use crate::crs::CrsCatalog;
use crate::tiles::{Extent, Lod, TileGrid, TileId};
use roxmltree::Node;

/// Parameters this crate writes itself.
const OURS: &[&str] = &[
    "SERVICE",
    "REQUEST",
    "VERSION",
    "LAYERS",
    "STYLES",
    "FORMAT",
    "CRS",
    "SRS",
    "BBOX",
    "WIDTH",
    "HEIGHT",
    "TRANSPARENT",
];

/// Finest level of the grid laid over a WMS when the configuration does not
/// state one (as for XYZ services).
const DEFAULT_MAX_LEVEL: u32 = 19;

/// Pixels of each requested image.
const TILE: u32 = 256;

/// Web Mercator half-width, metres.
const HALF: f64 = 20_037_508.342_789_244;

/// What a WMS provider needs to request tiles.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Wms {
    version: String,
    get_map: String,
    layers: String,
    styles: String,
    format: String,
    /// CRS name as sent to the server (`EPSG:3857`, `CRS:84`…).
    crs_name: String,
    crs: OwsCrs,
    extra: Vec<(String, String)>,
}

pub(super) fn metadata_url(url: &str) -> Result<String, ProviderError> {
    let u = OwsUrl::parse(url)?;
    let mut params = u.extra(OURS);
    params.extend([
        ("SERVICE".to_string(), "WMS".to_string()),
        ("REQUEST".to_string(), "GetCapabilities".to_string()),
    ]);
    Ok(ows::with_params(&u.base, &params))
}

/// One `<Layer>`, with what it inherits from its parents.
struct LayerInfo<'a, 'i> {
    node: Node<'a, 'i>,
    name: Option<String>,
    crs: Vec<String>,
    attribution: Option<String>,
}

/// Every layer, depth first, with inherited CRS and attribution.
fn layers<'a, 'i>(
    node: Node<'a, 'i>,
    crs: &[String],
    attribution: Option<&str>,
    out: &mut Vec<LayerInfo<'a, 'i>>,
) {
    for layer in ows::children(node, "Layer") {
        let mut own: Vec<String> = crs.to_vec();
        own.extend(
            layer
                .children()
                .filter(|n| n.is_element() && matches!(n.tag_name().name(), "CRS" | "SRS"))
                .filter_map(|n| n.text())
                // WMS 1.1.1 may list several codes in one SRS element.
                .flat_map(|t| t.split_whitespace().map(str::to_string).collect::<Vec<_>>()),
        );
        let attribution = ows::child(layer, "Attribution")
            .and_then(|a| ows::child_text(a, "Title"))
            .or_else(|| attribution.map(str::to_string));
        out.push(LayerInfo {
            node: layer,
            name: ows::child_text(layer, "Name"),
            crs: own.clone(),
            attribution: attribution.clone(),
        });
        layers(layer, &own, attribution.as_deref(), out);
    }
}

/// The layer's longitude/latitude bounds, if stated.
fn geographic_bounds(layer: Node) -> Option<Extent> {
    if let Some(b) = ows::child(layer, "EX_GeographicBoundingBox") {
        let v = |n| ows::child_text(b, n)?.parse::<f64>().ok();
        return Some(Extent::new(
            v("westBoundLongitude")?,
            v("southBoundLatitude")?,
            v("eastBoundLongitude")?,
            v("northBoundLatitude")?,
        ));
    }
    let b = ows::child(layer, "LatLonBoundingBox")?;
    let v = |n| ows::attr(b, n)?.parse::<f64>().ok();
    Some(Extent::new(v("minx")?, v("miny")?, v("maxx")?, v("maxy")?))
}

/// Longitude/latitude bounds in the grid CRS (Web Mercator or degrees).
fn bounds_in(crs: OwsCrs, b: Extent) -> Option<Extent> {
    if !b.is_finite() {
        return None;
    }
    if crs.geographic {
        return Extent::new(b.xmin, b.ymin, b.xmax, b.ymax)
            .intersection(&Extent::new(-180.0, -90.0, 180.0, 90.0));
    }
    let lat_max = 85.051_128_779_806_59_f64;
    let merc = |lon: f64, lat: f64| {
        let lat = lat.clamp(-lat_max, lat_max).to_radians();
        (
            lon.clamp(-180.0, 180.0) / 180.0 * HALF,
            (std::f64::consts::FRAC_PI_4 + lat / 2.0).tan().ln() * 6_378_137.0,
        )
    };
    let (x0, y0) = merc(b.xmin, b.ymin);
    let (x1, y1) = merc(b.xmax, b.ymax);
    let e = Extent::new(x0, y0, x1, y1);
    (e.width() > 0.0 && e.height() > 0.0).then_some(e)
}

/// The geographic grid laid over a WMS in EPSG:4326: origin (−180, 90),
/// 256-px tiles, level 0 = two tiles.
fn geographic_grid(max_level: u32) -> TileGrid {
    let base = 180.0 / TILE as f64;
    TileGrid {
        crs_epsg: 4326,
        origin: (-180.0, 90.0),
        tile_width: TILE,
        tile_height: TILE,
        lods: (0..=max_level)
            .map(|level| {
                let resolution = base / 2f64.powi(level as i32);
                Lod {
                    level,
                    resolution,
                    scale: resolution * METRES_PER_DEGREE / PIXEL_SIZE_M,
                }
            })
            .collect(),
        extent: Some(Extent::new(-180.0, -90.0, 180.0, 90.0)),
    }
}

pub(super) fn service_info(
    config: &ProviderConfig,
    body: &[u8],
) -> Result<(ServiceInfo, Wms), ProviderError> {
    if let Some(err) = ows::exception_in(body) {
        return Err(err);
    }
    let u = OwsUrl::parse(&config.url)?;
    let doc = ows::parse_xml(body)?;
    let root = doc.root_element();
    if !matches!(
        root.tag_name().name(),
        "WMS_Capabilities" | "WMT_MS_Capabilities"
    ) {
        return Err(ProviderError::InvalidMetadata(format!(
            "expected WMS capabilities, found <{}>",
            root.tag_name().name()
        )));
    }
    let version = ows::attr(root, "version").unwrap_or("1.3.0").to_string();
    let capability = ows::child(root, "Capability")
        .ok_or_else(|| ProviderError::InvalidMetadata("no <Capability>".into()))?;
    let mut all = Vec::new();
    layers(capability, &[], None, &mut all);

    let wanted: Vec<String> = match u.get("LAYERS") {
        Some(l) => l
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        None => all
            .iter()
            .find_map(|l| l.name.clone())
            .into_iter()
            .collect(),
    };
    let first = wanted
        .first()
        .ok_or_else(|| ProviderError::InvalidMetadata("the service lists no named layer".into()))?;
    let layer = all
        .iter()
        .find(|l| l.name.as_deref() == Some(first.as_str()))
        .ok_or_else(|| {
            ProviderError::InvalidMetadata(format!("the service has no layer '{first}'"))
        })?;
    for name in &wanted[1..] {
        if !all.iter().any(|l| l.name.as_deref() == Some(name.as_str())) {
            return Err(ProviderError::InvalidMetadata(format!(
                "the service has no layer '{name}'"
            )));
        }
    }

    // CRS: as configured, else Web Mercator, else geographic.
    let catalog = CrsCatalog::builtin();
    let lat_first_axes = version.starts_with("1.3");
    let read = |name: &str| {
        ows::parse_crs(name, &catalog).map(|mut c| {
            // WMS 1.1.1 is always x = longitude; 1.3.0 follows the EPSG axes.
            c.lat_first &= lat_first_axes;
            c
        })
    };
    let (crs_name, crs) = match u.get("CRS").or_else(|| u.get("SRS")) {
        Some(name) => (
            name.to_string(),
            read(name).ok_or_else(|| {
                ProviderError::InvalidMetadata(format!("unknown coordinate system '{name}'"))
            })?,
        ),
        None => layer
            .crs
            .iter()
            .filter_map(|n| read(n).map(|c| (n.clone(), c)))
            .find(|(_, c)| c.epsg == 3857)
            .or_else(|| {
                layer
                    .crs
                    .iter()
                    .filter_map(|n| read(n).map(|c| (n.clone(), c)))
                    .find(|(_, c)| c.epsg == 4326)
            })
            .ok_or_else(|| {
                ProviderError::InvalidMetadata(format!(
                    "layer '{first}' offers neither EPSG:3857 nor EPSG:4326, which tiles need"
                ))
            })?,
    };
    let max_level = config.max_level.unwrap_or(DEFAULT_MAX_LEVEL).min(30);
    let mut grid = match crs.epsg {
        3857 => TileGrid::web_mercator(max_level),
        4326 => geographic_grid(max_level),
        other => {
            return Err(ProviderError::InvalidMetadata(format!(
                "EPSG:{other} cannot be tiled; use EPSG:3857 or EPSG:4326"
            )))
        }
    };
    if let Some(b) = geographic_bounds(layer.node).and_then(|b| bounds_in(crs, b)) {
        grid.extent = grid.extent.and_then(|g| g.intersection(&b)).or(Some(b));
    }

    let get_map = ows::child(capability, "Request").and_then(|r| ows::child(r, "GetMap"));
    let formats: Vec<String> = get_map
        .map(|g| {
            ows::children(g, "Format")
                .filter_map(|f| f.text().map(|t| t.trim().to_string()))
                .collect()
        })
        .unwrap_or_default();
    let format = match u.get("FORMAT") {
        Some(f) => f.to_string(),
        None => ["image/png", "image/jpeg"]
            .iter()
            .find_map(|want| formats.iter().find(|f| f.eq_ignore_ascii_case(want)))
            .or_else(|| formats.iter().find(|f| f.starts_with("image/")))
            .cloned()
            .unwrap_or_else(|| "image/png".into()),
    };
    let href = get_map
        .and_then(|g| {
            g.descendants()
                .find(|n| n.is_element() && n.tag_name().name() == "Get")
        })
        .and_then(|g| ows::child(g, "OnlineResource"))
        .and_then(|o| ows::attr(o, "href"))
        .map(str::to_string)
        .unwrap_or_else(|| u.base.clone());

    let service = ows::child(root, "Service");
    let title = ows::child_text(layer.node, "Title")
        .or_else(|| service.and_then(|s| ows::child_text(s, "Title")))
        .unwrap_or_else(|| first.clone());
    let attribution = layer
        .attribution
        .clone()
        .or_else(|| {
            service
                .and_then(|s| ows::child(s, "ContactInformation"))
                .and_then(|c| ows::child(c, "ContactPersonPrimary"))
                .and_then(|p| ows::child_text(p, "ContactOrganization"))
        })
        .unwrap_or_default();
    let info = ServiceInfo {
        title,
        full_extent: grid.extent,
        grid,
        attribution,
        export_tiles_allowed: None,
    };
    let wms = Wms {
        version,
        get_map: href,
        layers: wanted.join(","),
        styles: u
            .get("STYLES")
            .map(str::to_string)
            .unwrap_or_else(|| vec![""; wanted.len()].join(",")),
        format,
        crs_name,
        crs,
        extra: u.extra(OURS),
    };
    Ok((info, wms))
}

impl Wms {
    pub(super) fn tile_url(&self, grid: &TileGrid, tile: TileId) -> Result<String, ProviderError> {
        let e = grid
            .tile_extent(tile)
            .ok_or(ProviderError::TileOutOfRange(tile))?;
        let bbox = if self.crs.lat_first {
            format!("{},{},{},{}", e.ymin, e.xmin, e.ymax, e.xmax)
        } else {
            format!("{},{},{},{}", e.xmin, e.ymin, e.xmax, e.ymax)
        };
        let crs_key = if self.version.starts_with("1.3") {
            "CRS"
        } else {
            "SRS"
        };
        let mut params = self.extra.clone();
        for (k, v) in [
            ("SERVICE", "WMS".to_string()),
            ("VERSION", self.version.clone()),
            ("REQUEST", "GetMap".to_string()),
            ("LAYERS", self.layers.clone()),
            ("STYLES", self.styles.clone()),
            (crs_key, self.crs_name.clone()),
            ("BBOX", bbox),
            ("WIDTH", grid.tile_width.to_string()),
            ("HEIGHT", grid.tile_height.to_string()),
            ("FORMAT", self.format.clone()),
        ] {
            params.push((k.to_string(), v));
        }
        if self.format.to_ascii_lowercase().contains("png") {
            params.push(("TRANSPARENT".into(), "TRUE".into()));
        }
        Ok(ows::with_params(&self.get_map, &params))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{MapStyle, Provider, ProviderKind};
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn config(url: &str) -> ProviderConfig {
        ProviderConfig {
            id: "user.wms".into(),
            name: "WMS".into(),
            kind: ProviderKind::Wms,
            url: url.into(),
            style: MapStyle::Other,
            attribution: None,
            max_level: None,
            builtin: false,
            api_key: None,
        }
    }

    fn provider(url: &str, file: &str) -> Provider {
        let mut p = Provider::new(config(url)).unwrap();
        p.apply_metadata(&fixture(file)).unwrap();
        p
    }

    #[test]
    fn capabilities_url() {
        let p = Provider::new(config("https://h/ows?map=/m.map&LAYERS=a&request=GetMap")).unwrap();
        assert_eq!(
            p.metadata_url().unwrap(),
            "https://h/ows?map=/m.map&SERVICE=WMS&REQUEST=GetCapabilities"
        );
        assert!(!p.is_connected());
    }

    #[test]
    fn web_mercator_tiles_from_wms_1_3_0() {
        let p = provider("https://ows.example.org/wms", "wms_130.xml");
        let info = p.info().unwrap();
        assert_eq!(info.title, "Roads");
        assert_eq!(info.attribution, "© Example contributors");
        let g = &info.grid;
        assert_eq!(g.crs_epsg, 3857, "EPSG:3857 is preferred over EPSG:4326");
        assert_eq!(g.max_level(), Some(19));
        // Extent limited to the layer's bounds (Mexico), in metres.
        let e = g.extent.unwrap();
        assert!((e.xmin - (-118.5 / 180.0 * HALF)).abs() < 1e-6);
        assert!(e.ymin > 1_600_000.0 && e.ymax < 3_900_000.0, "{e:?}");
        let t = g.tile_at(16, -10_702_163.0, 2_170_437.0).unwrap();
        let url = p.tile_url(t).unwrap();
        let x = g.tile_extent(t).unwrap();
        assert_eq!(
            url,
            format!(
                "https://ows.example.org/cgi-bin/wms?map=roads&SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=roads&STYLES=&CRS=EPSG:3857&BBOX={},{},{},{}&WIDTH=256&HEIGHT=256&FORMAT=image/png&TRANSPARENT=TRUE",
                x.xmin, x.ymin, x.xmax, x.ymax
            )
        );
        // Outside Mexico nothing is requested.
        assert!(p
            .tile_url(TileId {
                level: 2,
                row: 0,
                col: 0
            })
            .is_err());
    }

    #[test]
    fn wms_1_3_0_epsg_4326_puts_latitude_first() {
        let p = provider(
            "https://ows.example.org/wms?LAYERS=rivers,roads&CRS=EPSG:4326&FORMAT=image/jpeg",
            "wms_130.xml",
        );
        let g = p.grid().unwrap();
        assert_eq!(g.crs_epsg, 4326);
        assert_eq!(g.origin, (-180.0, 90.0));
        assert!((g.lods[0].resolution - 180.0 / 256.0).abs() < 1e-12);
        let url = p
            .tile_url(TileId {
                level: 1,
                row: 0,
                col: 1,
            })
            .unwrap();
        assert!(
            url.contains("LAYERS=rivers,roads&STYLES=,&CRS=EPSG:4326&BBOX=0,-90,90,0&"),
            "{url}"
        );
        assert!(
            url.ends_with("FORMAT=image/jpeg"),
            "no TRANSPARENT for JPEG: {url}"
        );
        let p = provider(
            "https://ows.example.org/wms?LAYERS=rivers&CRS=CRS:84",
            "wms_130.xml",
        );
        assert!(p
            .tile_url(TileId {
                level: 1,
                row: 0,
                col: 1
            })
            .unwrap()
            .contains("&CRS=CRS:84&BBOX=-90,0,0,90&"));
    }

    #[test]
    fn wms_1_1_1_with_srs_and_dtd() {
        let p = provider("https://old.example.org/wms", "wms_111.xml");
        let info = p.info().unwrap();
        assert_eq!(info.title, "Topography");
        assert_eq!(info.grid.crs_epsg, 4326, "only EPSG:4326 offered");
        let url = p
            .tile_url(TileId {
                level: 1,
                row: 0,
                col: 1,
            })
            .unwrap();
        assert!(url.starts_with("https://old.example.org/wms?SERVICE=WMS&VERSION=1.1.1&REQUEST=GetMap&LAYERS=topo&STYLES=&SRS=EPSG:4326&BBOX=-90,0,0,90&"), "{url}");
    }

    #[test]
    fn errors_are_reported() {
        let mut p = Provider::new(config("https://h/wms?LAYERS=nope")).unwrap();
        assert!(
            matches!(p.apply_metadata(&fixture("wms_130.xml")), Err(ProviderError::InvalidMetadata(m)) if m.contains("nope"))
        );
        let mut p = Provider::new(config("https://h/wms?LAYERS=utm_only")).unwrap();
        assert!(
            matches!(p.apply_metadata(&fixture("wms_130.xml")), Err(ProviderError::InvalidMetadata(m)) if m.contains("3857"))
        );
        let mut p = Provider::new(config("https://h/wms")).unwrap();
        let exc = br#"<?xml version="1.0"?><ServiceExceptionReport version="1.1.1"><ServiceException>Service unavailable</ServiceException></ServiceExceptionReport>"#;
        assert!(matches!(
            p.apply_metadata(exc),
            Err(ProviderError::Service { .. })
        ));
        assert!(matches!(
            p.apply_metadata(b"{}"),
            Err(ProviderError::InvalidMetadata(_))
        ));
    }
}
