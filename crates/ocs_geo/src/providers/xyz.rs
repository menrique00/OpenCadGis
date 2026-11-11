//! XYZ ("slippy map") tile services: a URL template on the Web Mercator grid.

use super::{ProviderConfig, ProviderError, ServiceInfo};
use crate::tiles::{TileGrid, TileId};

/// Finest level assumed when the configuration does not state one.
const DEFAULT_MAX_LEVEL: u32 = 19;

pub(super) fn info(config: &ProviderConfig) -> Result<ServiceInfo, ProviderError> {
    let url = config.url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(ProviderError::InvalidUrl("it must start with https:// or http://".into()));
    }
    for key in ["{z}", "{x}", "{y}"] {
        if !url.contains(key) {
            return Err(ProviderError::InvalidUrl(format!(
                "an XYZ template needs {{z}}, {{x}} and {{y}}; {key} is missing"
            )));
        }
    }
    let max_level = config.max_level.unwrap_or(DEFAULT_MAX_LEVEL).min(30);
    let grid = TileGrid::web_mercator(max_level);
    Ok(ServiceInfo {
        title: config.name.clone(),
        full_extent: grid.extent,
        grid,
        attribution: config.attribution.clone().unwrap_or_default(),
        export_tiles_allowed: None,
    })
}

/// XYZ uses x = column, y = row (top-down), z = level. An access key is
/// appended as the `api_key` query parameter.
pub(super) fn tile_url(template: &str, tile: TileId, api_key: Option<&str>) -> String {
    let mut url = template
        .trim()
        .replace("{z}", &tile.level.to_string())
        .replace("{x}", &tile.col.to_string())
        .replace("{y}", &tile.row.to_string());
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str("api_key=");
        for b in key.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                url.push(b as char);
            } else {
                url.push_str(&format!("%{b:02X}"));
            }
        }
    }
    url
}

#[cfg(test)]
mod tests {
    use super::super::{MapStyle, Provider, ProviderKind};
    use super::*;

    fn cfg(url: &str) -> ProviderConfig {
        ProviderConfig {
            id: "user.osm".into(),
            name: "Test XYZ".into(),
            kind: ProviderKind::Xyz,
            url: url.into(),
            style: MapStyle::Road,
            attribution: Some("© contributors".into()),
            max_level: Some(18),
            builtin: false,
            api_key: None,
        }
    }

    #[test]
    fn the_access_key_is_sent_with_each_tile() {
        let t = TileId { level: 16, row: 29218, col: 15266 };
        let mut c = cfg("https://tiles.example.com/{z}/{x}/{y}.png");
        c.api_key = Some("cb1_ab/c".into());
        assert_eq!(Provider::new(c).unwrap().tile_url(t).unwrap(), "https://tiles.example.com/16/15266/29218.png?api_key=cb1_ab%2Fc");
        let mut c = cfg("https://tiles.example.com/{z}/{x}/{y}.png?lang=es");
        c.api_key = Some(" k ".into());
        assert_eq!(Provider::new(c).unwrap().tile_url(t).unwrap(), "https://tiles.example.com/16/15266/29218.png?lang=es&api_key=k");
        let mut c = cfg("https://tiles.example.com/{z}/{x}/{y}.png");
        c.api_key = Some(String::new());
        assert_eq!(Provider::new(c).unwrap().tile_url(t).unwrap(), "https://tiles.example.com/16/15266/29218.png");
    }

    #[test]
    fn carto_voyager_is_built_in_and_the_default() {
        let all = super::super::builtin_providers();
        let v = all.iter().find(|c| c.id == super::super::DEFAULT_PROVIDER).expect("default is built in");
        assert_eq!(v.kind, ProviderKind::Xyz);
        assert!(v.builtin && v.attribution.as_deref().unwrap().contains("CARTO"));
        let p = Provider::new(v.clone()).unwrap();
        assert!(p.is_connected());
        let t = TileId { level: 16, row: 29218, col: 15266 };
        assert_eq!(p.tile_url(t).unwrap(), "https://basemaps.cartocdn.com/rastertiles/voyager/16/15266/29218.png");
        assert!(all.iter().any(|c| c.id == "esri.world_topo_map"), "ESRI topographic map");
    }

    #[test]
    fn xyz_template_and_grid() {
        let p = Provider::new(cfg("https://tiles.example.com/{z}/{x}/{y}.png")).unwrap();
        assert!(p.is_connected(), "an XYZ grid needs no metadata request");
        assert_eq!(p.metadata_url(), None);
        assert_eq!(p.grid().unwrap().max_level(), Some(18));
        assert_eq!(p.attribution(), "© contributors");
        let t = TileId { level: 16, row: 29218, col: 15266 };
        assert_eq!(p.tile_url(t).unwrap(), "https://tiles.example.com/16/15266/29218.png");
        assert!(matches!(p.tile_url(TileId { level: 19, row: 0, col: 0 }), Err(ProviderError::TileOutOfRange(_))));
    }

    #[test]
    fn xyz_template_validation() {
        assert!(matches!(Provider::new(cfg("https://t.example.com/{z}/{x}.png")), Err(ProviderError::InvalidUrl(_))));
        assert!(matches!(Provider::new(cfg("file:///{z}/{x}/{y}")), Err(ProviderError::InvalidUrl(_))));
    }
}
