//! GIS vector files on disk → [`ocs_geo::gis::Dataset`]s.
//!
//! | Extension | Reader |
//! |---|---|
//! | `.geojson`, `.json` | [`ocs_geo::gis::geojson`] |
//! | `.csv`, `.txt`, `.tsv` | [`ocs_geo::gis::csv`] (points from X/Y columns) |
//! | `.shp` (+ `.dbf`, `.prj`, `.cpg` beside it) | [`ocs_geo::gis::shp`] |
//! | `.gpkg` | GeoPackage through SQLite (desktop only): every feature table |
//!
//! Parsing lives in the headless `ocs_geo` crate; this module only finds the
//! companion files and, for GeoPackage, runs the SQL.

use ocs_geo::gis::{self, csv::CsvOptions, Dataset};
use std::path::{Path, PathBuf};


fn stem(path: &Path) -> String {
    path.file_stem().and_then(|s| s.to_str()).unwrap_or("GIS").to_string()
}

/// A companion file (`.dbf` beside `.shp`), in either letter case.
fn sibling(path: &Path, ext: &str) -> Option<std::path::PathBuf> {
    [ext.to_ascii_lowercase(), ext.to_ascii_uppercase()]
        .into_iter()
        .map(|e| path.with_extension(e))
        .find(|p| p.exists())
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

/// The file picker of GEOIMPORT / GEOIMAGE / GEOEXPORT run without a path.
#[cfg(not(target_arch = "wasm32"))]
pub async fn pick(kind: GeoFileKind) -> Option<PathBuf> {
    let d = crate::sys::file_dialog();
    let handle = match kind {
        GeoFileKind::Import => {
            d.set_title(crate::tr!("geo-gis", "pick-import"))
                .add_filter(crate::tr!("geo-gis", "filter-gis"), &["geojson", "json", "shp", "gpkg", "csv", "txt", "tsv"])
                .add_filter("GeoJSON", &["geojson", "json"])
                .add_filter("Shapefile", &["shp"])
                .add_filter("GeoPackage", &["gpkg"])
                .add_filter("CSV", &["csv", "txt", "tsv"])
                .pick_file()
                .await?
        }
        GeoFileKind::Image => {
            d.set_title(crate::tr!("geo-gis", "pick-image"))
                .add_filter(crate::tr!("geo-gis", "filter-raster"), &["tif", "tiff", "png", "jpg", "jpeg", "bmp", "webp", "gif"])
                .pick_file()
                .await?
        }
        GeoFileKind::Surface => {
            d.set_title(crate::ui::window::geo_surface::tr("pick-title"))
                .add_filter(crate::ui::window::geo_surface::tr("filter-points"), &["csv", "txt", "xyz", "pnezd", "tsv"])
                .pick_file()
                .await?
        }
        GeoFileKind::Export => {
            d.set_title(crate::tr!("geo-gis", "pick-export"))
                .add_filter("GeoJSON", &["geojson"])
                .set_file_name("export.geojson")
                .save_file()
                .await?
        }
    };
    Some(crate::sys::handle_path(&handle))
}

/// Reads every dataset of a GIS file.
pub fn read(path: &Path, csv: &CsvOptions) -> Result<Vec<Dataset>, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let name = stem(path);
    let text = || std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()));
    let result = match ext.as_str() {
        "geojson" | "json" => gis::geojson::read(&text()?, &name).map(|d| vec![d]),
        "csv" | "txt" | "tsv" => {
            // Latin-1 files are common for CSV from spreadsheets.
            let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let text = String::from_utf8(bytes.clone()).unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect());
            gis::csv::read(&text, &name, csv).map(|d| vec![d])
        }
        "shp" => {
            let shp = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let dbf = sibling(path, "dbf").and_then(|p| std::fs::read(p).ok());
            let prj = sibling(path, "prj").and_then(|p| std::fs::read_to_string(p).ok());
            let cpg = sibling(path, "cpg").and_then(|p| std::fs::read_to_string(p).ok());
            gis::shp::read(&shp, dbf.as_deref(), prj.as_deref(), cpg.as_deref(), &name).map(|d| vec![d])
        }
        #[cfg(not(target_arch = "wasm32"))]
        "gpkg" => return gpkg::read(path),
        other => return Err(format!("unsupported GIS format .{other}")),
    };
    result.map_err(|e| e.to_string())
}

#[cfg(not(target_arch = "wasm32"))]
pub mod gpkg {
    //! OGC GeoPackage 1.x: `gpkg_contents` (feature tables),
    //! `gpkg_geometry_columns`, `gpkg_spatial_ref_sys` and the geometry blob.

    use ocs_geo::gis::{self, Dataset, Feature, Field, FieldKind, SourceCrs, Value};
    use rusqlite::{types::ValueRef, Connection, OpenFlags};
    use std::path::Path;

    fn quote(id: &str) -> String {
        format!("\"{}\"", id.replace('"', "\"\""))
    }

    fn srs(conn: &Connection, id: i64) -> SourceCrs {
        let row: Option<(String, i64, String, String)> = conn
            .query_row(
                "SELECT organization, organization_coordsys_id, srs_name, definition FROM gpkg_spatial_ref_sys WHERE srs_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok();
        match row {
            Some((org, code, _, _)) if org.eq_ignore_ascii_case("EPSG") && code > 0 => SourceCrs::epsg(code as u32),
            Some((_, _, name, def)) => {
                let mut c = gis::prj::read(&def);
                c.name.get_or_insert(name);
                c
            }
            None => SourceCrs::default(),
        }
    }

    fn kind(decl: &str) -> FieldKind {
        let d = decl.to_ascii_uppercase();
        if d.contains("INT") {
            FieldKind::Integer
        } else if d.contains("REAL") || d.contains("FLOAT") || d.contains("DOUBLE") {
            FieldKind::Real
        } else if d.contains("BOOL") {
            FieldKind::Boolean
        } else if d.starts_with("DATE") {
            FieldKind::Date
        } else {
            FieldKind::Text
        }
    }

    pub fn read(path: &Path) -> Result<Vec<Dataset>, String> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| e.to_string())?;
        let err = |e: rusqlite::Error| format!("GeoPackage {}: {e}", path.display());
        let mut st = conn
            .prepare(
                "SELECT c.table_name, g.column_name, g.srs_id FROM gpkg_contents c \
                 JOIN gpkg_geometry_columns g ON g.table_name = c.table_name \
                 WHERE c.data_type = 'features' ORDER BY c.table_name",
            )
            .map_err(err)?;
        let tables: Vec<(String, String, i64)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        let mut out = Vec::new();
        for (table, geom_col, srs_id) in tables {
            let mut ds = Dataset::new(table.clone());
            ds.crs = srs(&conn, srs_id);
            // Attribute columns: all but the geometry and the integer primary key.
            let mut info = conn.prepare(&format!("PRAGMA table_info({})", quote(&table))).map_err(err)?;
            let cols: Vec<(String, String, i64)> = info
                .query_map([], |r| Ok((r.get(1)?, r.get(2)?, r.get(5)?)))
                .map_err(err)?
                .collect::<Result<_, _>>()
                .map_err(err)?;
            let attrs: Vec<&(String, String, i64)> = cols
                .iter()
                .filter(|(n, _, pk)| !n.eq_ignore_ascii_case(&geom_col) && *pk == 0)
                .collect();
            ds.fields = attrs
                .iter()
                .map(|(n, decl, _)| Field {
                    name: n.clone(),
                    kind: kind(decl),
                })
                .collect();
            let select: Vec<String> = std::iter::once(quote(&geom_col)).chain(attrs.iter().map(|(n, _, _)| quote(n))).collect();
            let mut q = conn
                .prepare(&format!("SELECT {} FROM {}", select.join(", "), quote(&table)))
                .map_err(err)?;
            let mut rows = q.query([]).map_err(err)?;
            while let Some(row) = rows.next().map_err(err)? {
                let geometry = match row.get_ref(0).map_err(err)? {
                    ValueRef::Blob(b) => gis::wkb::read_gpkg(b).map_err(|e| format!("{table}: {e}"))?.0,
                    _ => None,
                };
                let attributes = (0..attrs.len())
                    .map(|k| match row.get_ref(k + 1) {
                        Ok(ValueRef::Integer(i)) if ds.fields[k].kind == FieldKind::Boolean => Value::Bool(i != 0),
                        Ok(ValueRef::Integer(i)) => Value::Int(i),
                        Ok(ValueRef::Real(r)) => Value::Real(r),
                        Ok(ValueRef::Text(t)) => Value::Text(String::from_utf8_lossy(t).into_owned()),
                        _ => Value::Null,
                    })
                    .collect();
                ds.features.push(Feature { geometry, attributes });
            }
            out.push(ds);
        }
        if out.is_empty() {
            return Err(format!("{}: no feature tables", path.display()));
        }
        Ok(out)
    }

    /// A minimal GeoPackage (one feature table) for tests.
    #[cfg(test)]
    pub fn write_fixture(path: &Path, table: &str, epsg: i64, rows: &[(gis::Geometry, &str, i64)]) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT NOT NULL, srs_id INTEGER PRIMARY KEY, organization TEXT NOT NULL, organization_coordsys_id INTEGER NOT NULL, definition TEXT NOT NULL, description TEXT);
             CREATE TABLE gpkg_contents (table_name TEXT PRIMARY KEY, data_type TEXT NOT NULL, identifier TEXT);
             CREATE TABLE gpkg_geometry_columns (table_name TEXT NOT NULL, column_name TEXT NOT NULL, geometry_type_name TEXT NOT NULL, srs_id INTEGER NOT NULL, z TINYINT NOT NULL, m TINYINT NOT NULL);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO gpkg_spatial_ref_sys VALUES ('x', ?1, 'EPSG', ?1, 'undefined', NULL)",
            [epsg],
        )
        .unwrap();
        conn.execute("INSERT INTO gpkg_contents VALUES (?1, 'features', ?1)", [table]).unwrap();
        conn.execute(
            "INSERT INTO gpkg_geometry_columns VALUES (?1, 'geom', 'GEOMETRY', ?2, 1, 0)",
            rusqlite::params![table, epsg],
        )
        .unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE {} (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom BLOB, nombre TEXT, carriles INTEGER);",
            quote(table)
        ))
        .unwrap();
        for (g, name, n) in rows {
            conn.execute(
                &format!("INSERT INTO {} (geom, nombre, carriles) VALUES (?1, ?2, ?3)", quote(table)),
                rusqlite::params![gis::wkb::write_gpkg(g, epsg as i32), name, n],
            )
            .unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ocs_geo::gis::{Geometry, Value};

    #[test]
    fn geopackage_feature_table() {
        let dir = std::env::temp_dir().join(format!("ocs_gpkg_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("obra.gpkg");
        let _ = std::fs::remove_file(&path);
        gpkg::write_fixture(
            &path,
            "ejes",
            32614,
            &[
                (Geometry::LineString(vec![[800_000.0, 2_117_000.0, 0.0], [800_100.0, 2_117_000.0, 0.0]]), "Eje 1", 2),
                (Geometry::Point([800_050.0, 2_117_010.0, 5.0]), "Pilar", 0),
            ],
        );
        let ds = read(&path, &CsvOptions::default()).unwrap();
        assert_eq!(ds.len(), 1);
        let d = &ds[0];
        assert_eq!(d.name, "ejes");
        assert_eq!(d.crs.epsg, Some(32614));
        assert_eq!(d.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["nombre", "carriles"]);
        assert_eq!(d.features.len(), 2);
        assert_eq!(d.features[1].geometry, Some(Geometry::Point([800_050.0, 2_117_010.0, 5.0])));
        assert_eq!(d.features[0].attributes, vec![Value::Text("Eje 1".into()), Value::Int(2)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shapefile_with_companions_on_disk() {
        use ocs_geo::gis::shp::fixture;
        use ocs_geo::gis::FieldKind;
        let dir = std::env::temp_dir().join(format!("ocs_shp_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let shp = dir.join("pozos.shp");
        std::fs::write(&shp, fixture::shp(1, &[vec![vec![[800_000.0, 2_117_000.0, 0.0]]]])).unwrap();
        std::fs::write(dir.join("pozos.DBF"), fixture::dbf(&[("ID", FieldKind::Integer, 4, 0)], &[vec![Value::Int(7)]])).unwrap();
        std::fs::write(dir.join("pozos.prj"), r#"PROJCS["WGS_1984_UTM_Zone_14N",GEOGCS["GCS_WGS_1984"]]"#).unwrap();
        let ds = read(&shp, &CsvOptions::default()).unwrap();
        assert_eq!(ds[0].crs.epsg, Some(32614));
        assert_eq!(ds[0].features[0].attributes, vec![Value::Int(7)], "upper-case .DBF found");
        assert!(read(&dir.join("x.dwg"), &CsvOptions::default()).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
