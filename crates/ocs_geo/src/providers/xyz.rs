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

/// Percent-encodes a key for a query string.
fn encode(key: &str) -> String {
    key.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// The template without the query parameter whose value is `{key}`.
fn drop_key_param(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.replace("{key}", "");
    };
    let kept: Vec<&str> = query.split('&').filter(|p| !p.contains("{key}")).collect();
    if kept.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", kept.join("&"))
    }
}

/// XYZ uses x = column, y = row (top-down), z = level.
///
/// The access key goes where the template says `{key}` (each service names
/// its parameter: CARTO `?key={key}`, others `?apikey={key}` …); without a
/// key that parameter is left out. A template without `{key}` gets the key
/// appended as `key=`.
pub(super) fn tile_url(template: &str, tile: TileId, api_key: Option<&str>) -> String {
    let key = api_key.map(str::trim).filter(|k| !k.is_empty());
    let template = template.trim();
    let mut url = match key {
        Some(k) if template.contains("{key}") => template.replace("{key}", &encode(k)),
        Some(_) => template.to_string(),
        None => drop_key_param(template),
    }
    .replace("{z}", &tile.level.to_string())
    .replace("{x}", &tile.col.to_string())
    .replace("{y}", &tile.row.to_string());
    if let Some(k) = key.filter(|_| !template.contains("{key}")) {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str("key=");
        url.push_str(&encode(k));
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
        assert_eq!(Provider::new(c).unwrap().tile_url(t).unwrap(), "https://tiles.example.com/16/15266/29218.png?key=cb1_ab%2Fc");
        let mut c = cfg("https://tiles.example.com/{z}/{x}/{y}.png?lang=es");
        c.api_key = Some(" k ".into());
        assert_eq!(Provider::new(c).unwrap().tile_url(t).unwrap(), "https://tiles.example.com/16/15266/29218.png?lang=es&key=k");
        let mut c = cfg("https://tiles.example.com/{z}/{x}/{y}.png");
        c.api_key = Some(String::new());
        assert_eq!(Provider::new(c).unwrap().tile_url(t).unwrap(), "https://tiles.example.com/16/15266/29218.png");
    }

    #[test]
    fn the_template_names_the_key_parameter() {
        let t = TileId { level: 16, row: 29218, col: 15266 };
        let mut c = cfg("https://tiles.example.com/{z}/{x}/{y}.png?apikey={key}&lang=es");
        c.api_key = Some("abc".into());
        assert_eq!(Provider::new(c.clone()).unwrap().tile_url(t).unwrap(), "https://tiles.example.com/16/15266/29218.png?apikey=abc&lang=es");
        c.api_key = None;
        assert_eq!(Provider::new(c).unwrap().tile_url(t).unwrap(), "https://tiles.example.com/16/15266/29218.png?lang=es", "no key: parameter left out");
        let c = cfg("https://tiles.example.com/{z}/{x}/{y}.png?key={key}");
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
