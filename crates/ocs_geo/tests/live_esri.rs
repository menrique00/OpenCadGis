//! Live checks against ArcGIS Online. Ignored by default (no network in CI):
//!
//! ```text
//! cargo test -p ocs_geo --test live_esri -- --ignored --nocapture
//! ```

use ocs_geo::crs::{CrsCatalog, Transformer};
use ocs_geo::providers::{esri_defaults, validate_tile, Provider, TileFormat};

fn get(url: &str) -> Vec<u8> {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .tls_config(tls)
        .build()
        .into();
    agent
        .get(url)
        .header("User-Agent", "OpenCADStudio-ocs_geo-tests")
        .call()
        .unwrap_or_else(|e| panic!("GET {url}: {e}"))
        .body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_to_vec()
        .unwrap()
}

#[test]
#[ignore = "needs network access to server.arcgisonline.com"]
fn connect_and_download_boca_del_rio_from_every_esri_service() {
    let cat = CrsCatalog::builtin();
    for config in esri_defaults() {
        let mut provider = Provider::new(config).unwrap();
        let body = get(&provider.metadata_url().unwrap());
        provider.apply_metadata(&body).unwrap();
        let grid = provider.grid().unwrap().clone();

        // Boca del Río into the service's own CRS, whatever it is.
        let to_grid = Transformer::new(
            &cat.get("EPSG:4326").unwrap(),
            &cat.by_epsg(grid.crs_epsg).expect("grid CRS in catalogue"),
        )
        .unwrap();
        let (x, y) = to_grid.transform(-96.14, 19.13).unwrap();
        let level = 16.min(grid.max_level().unwrap());
        let tile = grid.tile_at(level, x, y).unwrap();
        let url = provider.tile_url(tile).unwrap();
        let bytes = get(&url);
        let format = validate_tile(&bytes).unwrap_or_else(|e| panic!("{url}: {e}"));
        assert!(matches!(format, TileFormat::Jpeg | TileFormat::Png));
        println!(
            "{:<28} EPSG:{} levels {}–{}  tile {}/{}/{}  {:?} {} B\n  © {}",
            provider.config.name,
            grid.crs_epsg,
            grid.min_level().unwrap(),
            grid.max_level().unwrap(),
            tile.level,
            tile.row,
            tile.col,
            format,
            bytes.len(),
            provider.attribution()
        );
    }
}
