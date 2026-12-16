//! Delimited text with coordinate columns → point features.
//!
//! * Delimiter detected from the header: `,` `;` tab or `|`.
//! * Quoted fields (`"a, b"`, `""` for a quote) as RFC 4180.
//! * With `;` or tab as delimiter, a decimal comma is accepted (`800000,5`).
//! * Coordinate columns found by name (`x`/`y`, `lon`/`lat`, `este`/`norte`,
//!   `easting`/`northing` …, optional `z`/`cota`/`elevation`) unless given.
//! * CRS: lon/lat column names, or every value within ±180 / ±90, mean
//!   WGS 84; otherwise unknown (the caller decides, usually the drawing CRS).

use super::{fmt_err, Dataset, Feature, Field, FieldKind, Geometry, GisError, SourceCrs, Value};

#[derive(Debug, Clone, Default)]
pub struct CsvOptions {
    pub x: Option<String>,
    pub y: Option<String>,
    pub z: Option<String>,
}

pub(crate) const X_NAMES: &[&str] = &["x", "lon", "long", "lng", "longitude", "longitud", "este", "easting", "e", "coord_x", "xcoord", "utm_x", "east"];
pub(crate) const Y_NAMES: &[&str] = &["y", "lat", "latitude", "latitud", "norte", "northing", "n", "coord_y", "ycoord", "utm_y", "north"];
pub(crate) const Z_NAMES: &[&str] = &["z", "cota", "elev", "elevation", "elevacion", "altura", "height", "h", "alt", "altitude"];
const GEO_NAMES: &[&str] = &["lon", "long", "lng", "longitude", "longitud", "lat", "latitude", "latitud"];

pub(crate) fn split_line(line: &str, delim: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            c if c == delim && !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_string()).collect()
}

/// Logical records: a quoted field may span lines.
pub(crate) fn records(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
        if cur.matches('"').count().is_multiple_of(2) {
            if !cur.trim().is_empty() {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

pub(crate) fn number(s: &str, decimal_comma: bool) -> Option<f64> {
    let s = s.trim();
    let v = if decimal_comma { s.replace(',', ".") } else { s.to_string() };
    v.parse::<f64>().ok().filter(|f| f.is_finite())
}

fn find(header: &[String], wanted: &Option<String>, names: &[&str]) -> Option<usize> {
    let lower: Vec<String> = header.iter().map(|h| h.trim().to_lowercase()).collect();
    match wanted {
        Some(w) => lower.iter().position(|h| *h == w.to_lowercase()),
        None => names.iter().find_map(|n| lower.iter().position(|h| h == n)),
    }
}

pub fn read(text: &str, name: &str, opts: &CsvOptions) -> Result<Dataset, GisError> {
    let text = text.trim_start_matches('\u{feff}');
    let recs = records(text);
    let head = recs.first().ok_or_else(|| fmt_err("empty file"))?;
    let delim = [';', '\t', '|', ',']
        .into_iter()
        .max_by_key(|d| split_line(head, *d).len())
        .unwrap_or(',');
    let decimal_comma = delim != ',';
    let header = split_line(head, delim);
    let xi = find(&header, &opts.x, X_NAMES)
        .ok_or_else(|| fmt_err(format!("no X / longitude column among: {}", header.join(", "))))?;
    let yi = find(&header, &opts.y, Y_NAMES)
        .ok_or_else(|| fmt_err(format!("no Y / latitude column among: {}", header.join(", "))))?;
    let zi = find(&header, &opts.z, Z_NAMES).filter(|z| *z != xi && *z != yi);

    let rows: Vec<Vec<String>> = recs[1..].iter().map(|r| split_line(r, delim)).collect();
    let attr_cols: Vec<usize> = (0..header.len()).filter(|c| *c != xi && *c != yi && Some(*c) != zi).collect();
    let mut ds = Dataset::new(name);
    for &c in &attr_cols {
        let vals = rows.iter().filter_map(|r| r.get(c)).filter(|v| !v.is_empty());
        let mut kind = FieldKind::Integer;
        let mut any = false;
        for v in vals {
            any = true;
            if v.parse::<i64>().is_ok() {
                continue;
            }
            if number(v, decimal_comma).is_some() {
                kind = FieldKind::Real;
            } else {
                kind = FieldKind::Text;
                break;
            }
        }
        ds.fields.push(Field {
            name: header[c].clone(),
            kind: if any { kind } else { FieldKind::Text },
        });
    }

    let mut skipped = 0;
    for (n, r) in rows.iter().enumerate() {
        let (Some(x), Some(y)) = (
            r.get(xi).and_then(|v| number(v, decimal_comma)),
            r.get(yi).and_then(|v| number(v, decimal_comma)),
        ) else {
            skipped += 1;
            if skipped > rows.len() / 2 + 1 {
                return Err(fmt_err(format!("row {}: coordinates are not numbers", n + 2)));
            }
            continue;
        };
        let z = zi.and_then(|z| r.get(z)).and_then(|v| number(v, decimal_comma)).unwrap_or(0.0);
        let attributes = attr_cols
            .iter()
            .zip(&ds.fields)
            .map(|(&c, f)| match r.get(c).map(String::as_str) {
                None | Some("") => Value::Null,
                Some(v) => match f.kind {
                    FieldKind::Integer => v.parse().map(Value::Int).unwrap_or(Value::Null),
                    FieldKind::Real => number(v, decimal_comma).map(Value::Real).unwrap_or(Value::Null),
                    _ => Value::Text(v.to_string()),
                },
            })
            .collect();
        ds.features.push(Feature {
            geometry: Some(Geometry::Point([x, y, z])),
            attributes,
        });
    }

    let named_geo = GEO_NAMES.contains(&header[xi].to_lowercase().as_str());
    let in_range = !ds.features.is_empty()
        && ds.bounds().is_some_and(|b| b[0] >= -180.0 && b[2] <= 180.0 && b[1] >= -90.0 && b[3] <= 90.0);
    if named_geo || (in_range && opts.x.is_none()) {
        // Small "local" grids (0..100) would also fit ±180: only trust the
        // range when a coordinate has a fractional degree part.
        let fractional = ds
            .features
            .iter()
            .filter_map(|f| f.geometry.as_ref())
            .flat_map(|g| g.coords())
            .any(|c| c[0].fract() != 0.0 || c[1].fract() != 0.0);
        if named_geo || fractional {
            ds.crs = SourceCrs::epsg(4326);
        }
    }
    Ok(ds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utm_points_with_semicolons_and_decimal_commas() {
        let t = "\u{feff}PUNTO;ESTE;NORTE;COTA;DESC\n1;800878,943;2117674,135;3,25;\"Eje; PK 0+000\"\n2;800978,9;2117674,1;3,4;Estribo\n";
        let ds = read(t, "pts", &CsvOptions::default()).unwrap();
        assert_eq!(ds.features.len(), 2);
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point([800_878.943, 2_117_674.135, 3.25])));
        assert_eq!(ds.fields.iter().map(|f| (f.name.as_str(), f.kind)).collect::<Vec<_>>(), [("PUNTO", FieldKind::Integer), ("DESC", FieldKind::Text)]);
        assert_eq!(ds.features[0].attributes[1], Value::Text("Eje; PK 0+000".into()));
        assert!(ds.crs.is_unknown(), "projected coordinates: CRS not guessed");
    }

    #[test]
    fn lon_lat_columns_mean_wgs84() {
        let t = "name,lat,lon\nA,19.13,-96.14\n\"B \"\"quoted\"\"\",19.14,-96.15\n";
        let ds = read(t, "p", &CsvOptions::default()).unwrap();
        assert_eq!(ds.crs.epsg, Some(4326));
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point([-96.14, 19.13, 0.0])));
        assert_eq!(ds.features[1].attributes[0], Value::Text("B \"quoted\"".into()));
    }

    #[test]
    fn explicit_columns_and_errors() {
        let t = "id\tcx\tcy\n1\t10\t20\n";
        let opts = CsvOptions {
            x: Some("cx".into()),
            y: Some("CY".into()),
            z: None,
        };
        let ds = read(t, "p", &opts).unwrap();
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point([10.0, 20.0, 0.0])));
        assert!(ds.crs.is_unknown());
        assert!(read(t, "p", &CsvOptions::default()).is_err(), "no recognisable columns");
        assert!(read("", "p", &CsvOptions::default()).is_err());
    }
}
