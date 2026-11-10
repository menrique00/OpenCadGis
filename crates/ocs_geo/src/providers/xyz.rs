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

/// XYZ uses x = column, y = row (top-down), z = level.
pub(super) fn tile_url(template: &str, tile: TileId) -> String {
    template
        .trim()
        .replace("{z}", &tile.level.to_string())
        .replace("{x}", &tile.col.to_string())
        .replace("{y}", &tile.row.to_string())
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
        }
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
