//! ESRI Shapefile: `.shp` geometry, `.dbf` attributes, `.prj` coordinate
//! system (ESRI Shapefile Technical Description, July 1998; dBase III).
//!
//! Supported shapes: Point, MultiPoint, PolyLine, Polygon and their Z and M
//! variants (M values are dropped). MultiPatch is refused. Polygon rings are
//! grouped as the format defines: clockwise rings are outer boundaries,
//! counter-clockwise rings are holes of the outer ring that contains them.
//! Text attributes are UTF-8 when valid (or declared by `.cpg`), else
//! Windows-1252 / Latin-1 — the usual encodings of shapefiles.

use super::{fmt_err, Coord, Dataset, Feature, Field, FieldKind, Geometry, GisError, Ring, Value};

fn be_i32(b: &[u8], at: usize) -> Result<i32, GisError> {
    b.get(at..at + 4)
        .map(|s| i32::from_be_bytes(s.try_into().expect("4 bytes")))
        .ok_or_else(|| fmt_err("shapefile truncated"))
}
fn le_i32(b: &[u8], at: usize) -> Result<i32, GisError> {
    b.get(at..at + 4)
        .map(|s| i32::from_le_bytes(s.try_into().expect("4 bytes")))
        .ok_or_else(|| fmt_err("shapefile truncated"))
}
fn le_f64(b: &[u8], at: usize) -> Result<f64, GisError> {
    b.get(at..at + 8)
        .map(|s| f64::from_le_bytes(s.try_into().expect("8 bytes")))
        .ok_or_else(|| fmt_err("shapefile truncated"))
}

fn count(b: &[u8], at: usize, limit: usize) -> Result<usize, GisError> {
    let n = le_i32(b, at)?;
    if n < 0 || n as usize > limit {
        return Err(fmt_err("shapefile count out of range"));
    }
    Ok(n as usize)
}

/// Signed area ×2 (shoelace): negative for clockwise rings.
pub(crate) fn signed_area2(r: &[Coord]) -> f64 {
    let mut s = 0.0;
    for w in r.windows(2) {
        s += w[0][0] * w[1][1] - w[1][0] * w[0][1];
    }
    if let (Some(a), Some(b)) = (r.last(), r.first()) {
        s += a[0] * b[1] - b[0] * a[1];
    }
    s
}

pub(crate) fn point_in_ring(p: [f64; 2], r: &[Coord]) -> bool {
    let mut inside = false;
    let n = r.len();
    for i in 0..n {
        let (a, b) = (r[i], r[(i + n - 1) % n]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
    }
    inside
}

fn group_rings(rings: Vec<Ring>) -> Geometry {
    let mut polys: Vec<Vec<Ring>> = Vec::new();
    let mut holes = Vec::new();
    for r in rings {
        if signed_area2(&r) <= 0.0 {
            polys.push(vec![r]);
        } else {
            holes.push(r);
        }
    }
    for h in holes {
        let probe = [h[0][0], h[0][1]];
        match polys.iter_mut().find(|p| point_in_ring(probe, &p[0])) {
            Some(p) => p.push(h),
            // An orphan "hole": the writer got the orientation wrong; keep
            // it as its own polygon rather than lose it.
            None => polys.push(vec![h]),
        }
    }
    if polys.len() == 1 {
        Geometry::Polygon(polys.pop().expect("one"))
    } else {
        Geometry::MultiPolygon(polys)
    }
}

/// One record's shape content (starting at its shape type).
fn shape(c: &[u8]) -> Result<Option<Geometry>, GisError> {
    let ty = le_i32(c, 0)?;
    let has_z = matches!(ty, 11 | 13 | 15 | 18);
    let limit = c.len() / 8;
    Ok(Some(match ty {
        0 => return Ok(None),
        1 | 11 | 21 => {
            let z = if ty == 11 { le_f64(c, 20)? } else { 0.0 };
            Geometry::Point([le_f64(c, 4)?, le_f64(c, 12)?, z])
        }
        8 | 18 | 28 => {
            let n = count(c, 36, limit)?;
            let pts_at = 40;
            let z_at = pts_at + 16 * n + 16;
            let pts = (0..n)
                .map(|k| {
                    let z = if has_z { le_f64(c, z_at + 8 * k)? } else { 0.0 };
                    Ok([le_f64(c, pts_at + 16 * k)?, le_f64(c, pts_at + 16 * k + 8)?, z])
                })
                .collect::<Result<Vec<_>, GisError>>()?;
            Geometry::MultiPoint(pts)
        }
        3 | 13 | 23 | 5 | 15 | 25 => {
            let parts_n = count(c, 36, limit)?;
            let pts_n = count(c, 40, limit)?;
            let parts: Vec<usize> = (0..parts_n)
                .map(|k| le_i32(c, 44 + 4 * k).map(|v| v.max(0) as usize))
                .collect::<Result<_, _>>()?;
            let pts_at = 44 + 4 * parts_n;
            let z_at = pts_at + 16 * pts_n + 16;
            let pts = (0..pts_n)
                .map(|k| {
                    let z = if has_z { le_f64(c, z_at + 8 * k)? } else { 0.0 };
                    Ok([le_f64(c, pts_at + 16 * k)?, le_f64(c, pts_at + 16 * k + 8)?, z])
                })
                .collect::<Result<Vec<Coord>, GisError>>()?;
            let mut lines = Vec::with_capacity(parts_n);
            for (k, &s) in parts.iter().enumerate() {
                let e = parts.get(k + 1).copied().unwrap_or(pts_n).min(pts_n);
                if s < e {
                    lines.push(pts[s..e].to_vec());
                }
            }
            if matches!(ty, 5 | 15 | 25) {
                group_rings(lines)
            } else if lines.len() == 1 {
                Geometry::LineString(lines.pop().expect("one"))
            } else {
                Geometry::MultiLineString(lines)
            }
        }
        31 => return Err(GisError::Unsupported("MultiPatch shapes".into())),
        t => return Err(fmt_err(format!("unknown shape type {t}"))),
    }))
}

pub fn read_shp(b: &[u8]) -> Result<Vec<Option<Geometry>>, GisError> {
    if b.len() < 100 || be_i32(b, 0)? != 9994 {
        return Err(fmt_err("not a shapefile (.shp)"));
    }
    let end = ((be_i32(b, 24)?.max(0) as usize) * 2).min(b.len());
    let mut at = 100;
    let mut out = Vec::new();
    while at + 8 <= end {
        let len = be_i32(b, at + 4)?.max(0) as usize * 2;
        let content = b.get(at + 8..at + 8 + len).ok_or_else(|| fmt_err("shapefile record truncated"))?;
        out.push(shape(content)?);
        at += 8 + len;
    }
    Ok(out)
}

fn decode(bytes: &[u8], utf8: bool) -> String {
    let s = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) if utf8 => String::from_utf8_lossy(bytes).into_owned(),
        // Latin-1 maps bytes to the first 256 code points (close to 1252).
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    };
    s.trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string()
}

/// `(fields, rows)` from a dBase table. `utf8`: the `.cpg` says UTF-8.
pub fn read_dbf(b: &[u8], utf8: bool) -> Result<(Vec<Field>, Vec<Vec<Value>>), GisError> {
    if b.len() < 32 {
        return Err(fmt_err("dBase file truncated"));
    }
    let n = u32::from_le_bytes(b[4..8].try_into().expect("4")) as usize;
    let header = u16::from_le_bytes(b[8..10].try_into().expect("2")) as usize;
    let rec = u16::from_le_bytes(b[10..12].try_into().expect("2")) as usize;
    let mut fields = Vec::new();
    let mut specs = Vec::new(); // (type, offset, length)
    let mut off = 1;
    let mut at = 32;
    while at + 32 <= header.min(b.len()) && b[at] != 0x0D {
        let d = &b[at..at + 32];
        let name_end = d[..11].iter().position(|&c| c == 0).unwrap_or(11);
        let name = decode(&d[..name_end], utf8);
        let ty = d[11] as char;
        let len = d[16] as usize;
        let dec = d[17];
        let kind = match ty {
            'N' | 'F' if dec == 0 && len < 19 => FieldKind::Integer,
            'N' | 'F' | 'O' => FieldKind::Real,
            'L' => FieldKind::Boolean,
            'D' => FieldKind::Date,
            _ => FieldKind::Text,
        };
        fields.push(Field { name, kind });
        specs.push((ty, off, len));
        off += len;
        at += 32;
    }
    let mut rows = Vec::with_capacity(n);
    for r in 0..n {
        let start = header + r * rec;
        let Some(row) = b.get(start..start + rec) else {
            break;
        };
        if row[0] == b'*' {
            // Deleted record: keep the row so it stays aligned with .shp.
            rows.push(vec![Value::Null; fields.len()]);
            continue;
        }
        let vals = specs
            .iter()
            .zip(&fields)
            .map(|(&(ty, o, l), f)| {
                let raw = row.get(o..o + l).unwrap_or(&[]);
                let t = decode(raw, utf8);
                if t.is_empty() || t.chars().all(|c| c == '*') {
                    return Value::Null;
                }
                match (f.kind, ty) {
                    (FieldKind::Integer, _) => t.parse().map(Value::Int).unwrap_or(Value::Null),
                    (FieldKind::Real, _) => t.replace(',', ".").parse().map(Value::Real).unwrap_or(Value::Null),
                    (FieldKind::Boolean, _) => match t.chars().next() {
                        Some('T' | 't' | 'Y' | 'y') => Value::Bool(true),
                        Some('F' | 'f' | 'N' | 'n') => Value::Bool(false),
                        _ => Value::Null,
                    },
                    (FieldKind::Date, _) if t.len() == 8 => Value::Text(format!("{}-{}-{}", &t[0..4], &t[4..6], &t[6..8])),
                    _ => Value::Text(t),
                }
            })
            .collect();
        rows.push(vals);
    }
    Ok((fields, rows))
}

/// A shapefile from its parts. `cpg` is the code page file's text.
pub fn read(shp: &[u8], dbf: Option<&[u8]>, prj: Option<&str>, cpg: Option<&str>, name: &str) -> Result<Dataset, GisError> {
    let shapes = read_shp(shp)?;
    let utf8 = cpg.is_some_and(|c| {
        let c = c.trim().to_ascii_uppercase();
        c.contains("UTF") || c == "65001"
    });
    let (fields, rows) = match dbf {
        Some(b) => read_dbf(b, utf8)?,
        None => (Vec::new(), Vec::new()),
    };
    let mut ds = Dataset::new(name);
    ds.crs = prj.map(super::prj::read).unwrap_or_default();
    for (k, geometry) in shapes.into_iter().enumerate() {
        let attributes = rows.get(k).cloned().unwrap_or_else(|| vec![Value::Null; fields.len()]);
        ds.features.push(Feature { geometry, attributes });
    }
    ds.fields = fields;
    Ok(ds)
}

// ── Test fixture writer (spec layout, used by tests in this crate and the app) ──

#[doc(hidden)]
pub mod fixture {
    use super::super::{Coord, Field, FieldKind, Value};

    fn rec_header(out: &mut Vec<u8>, n: i32, content: &[u8]) {
        out.extend(n.to_be_bytes());
        out.extend(((content.len() / 2) as i32).to_be_bytes());
        out.extend(content);
    }

    /// `.shp` for shapes given as (type, parts); type 1 = Point (one part,
    /// one point), 3 = PolyLine, 5 = Polygon, 13 = PolyLineZ.
    pub fn shp(ty: i32, shapes: &[Vec<Vec<Coord>>]) -> Vec<u8> {
        let mut body = Vec::new();
        for (k, parts) in shapes.iter().enumerate() {
            let mut c = Vec::new();
            c.extend(ty.to_le_bytes());
            let pts: Vec<Coord> = parts.iter().flatten().copied().collect();
            if ty == 1 {
                c.extend(pts[0][0].to_le_bytes());
                c.extend(pts[0][1].to_le_bytes());
            } else {
                for v in [0.0f64; 4] {
                    c.extend(v.to_le_bytes()); // bbox (not used by the reader)
                }
                c.extend((parts.len() as i32).to_le_bytes());
                c.extend((pts.len() as i32).to_le_bytes());
                let mut start = 0i32;
                for p in parts {
                    c.extend(start.to_le_bytes());
                    start += p.len() as i32;
                }
                for p in &pts {
                    c.extend(p[0].to_le_bytes());
                    c.extend(p[1].to_le_bytes());
                }
                if ty == 13 {
                    c.extend(0f64.to_le_bytes());
                    c.extend(0f64.to_le_bytes());
                    for p in &pts {
                        c.extend(p[2].to_le_bytes());
                    }
                }
            }
            rec_header(&mut body, k as i32 + 1, &c);
        }
        let mut out = Vec::new();
        out.extend(9994i32.to_be_bytes());
        out.extend([0u8; 20]);
        out.extend((((100 + body.len()) / 2) as i32).to_be_bytes());
        out.extend(1000i32.to_le_bytes());
        out.extend(ty.to_le_bytes());
        out.extend([0u8; 64]);
        out.extend(body);
        out
    }

    /// `.dbf` with fields (name, kind, length, decimals) and Latin-1 text.
    pub fn dbf(fields: &[(&str, FieldKind, u8, u8)], rows: &[Vec<Value>]) -> Vec<u8> {
        let rec_len: usize = 1 + fields.iter().map(|f| f.2 as usize).sum::<usize>();
        let header = 32 + 32 * fields.len() + 1;
        let mut out = vec![0x03, 126, 1, 1];
        out.extend((rows.len() as u32).to_le_bytes());
        out.extend((header as u16).to_le_bytes());
        out.extend((rec_len as u16).to_le_bytes());
        out.extend([0u8; 20]);
        for (name, kind, len, dec) in fields {
            let mut d = [0u8; 32];
            d[..name.len()].copy_from_slice(name.as_bytes());
            d[11] = match kind {
                FieldKind::Integer | FieldKind::Real => b'N',
                FieldKind::Boolean => b'L',
                FieldKind::Date => b'D',
                FieldKind::Text => b'C',
            };
            d[16] = *len;
            d[17] = *dec;
            out.extend(d);
        }
        out.push(0x0D);
        for r in rows {
            out.push(b' ');
            for ((_, _, len, dec), v) in fields.iter().zip(r) {
                let text = match v {
                    Value::Real(x) => format!("{x:.*}", *dec as usize),
                    Value::Bool(b) => if *b { "T" } else { "F" }.into(),
                    other => other.to_text(),
                };
                let mut bytes: Vec<u8> = text.chars().map(|c| c as u32 as u8).collect();
                bytes.resize(*len as usize, b' ');
                out.extend(bytes);
            }
        }
        out.push(0x1A);
        out
    }

    pub fn fields_of(f: &[(&str, FieldKind, u8, u8)]) -> Vec<Field> {
        f.iter()
            .map(|(n, k, _, _)| Field {
                name: n.to_string(),
                kind: *k,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::fixture;
    use super::*;

    #[test]
    fn polylines_with_z_and_attributes() {
        let shapes = vec![
            vec![vec![[800_000.0, 2_117_000.0, 10.0], [800_100.0, 2_117_050.0, 12.5]]],
            vec![vec![[0.0, 0.0, 1.0], [1.0, 1.0, 1.0]], vec![[5.0, 5.0, 2.0], [6.0, 6.0, 2.0]]],
        ];
        let spec = [("NOMBRE", FieldKind::Text, 20, 0), ("COTA", FieldKind::Real, 10, 2), ("N", FieldKind::Integer, 5, 0), ("OK", FieldKind::Boolean, 1, 0)];
        let rows = vec![
            vec![Value::Text("Curva Señal".into()), Value::Real(10.25), Value::Int(7), Value::Bool(true)],
            vec![Value::Text("Dos".into()), Value::Null, Value::Int(-3), Value::Bool(false)],
        ];
        let ds = read(&fixture::shp(13, &shapes), Some(&fixture::dbf(&spec, &rows)), None, None, "curvas").unwrap();
        assert_eq!(ds.fields, fixture::fields_of(&spec));
        assert_eq!(ds.features.len(), 2);
        assert_eq!(ds.features[0].geometry, Some(Geometry::LineString(shapes[0][0].clone())));
        assert_eq!(ds.features[1].geometry, Some(Geometry::MultiLineString(shapes[1].clone())));
        assert_eq!(ds.features[0].attributes, rows[0], "Latin-1 text decoded");
        assert_eq!(ds.features[1].attributes[1], Value::Null);
        assert!(ds.crs.is_unknown());
    }

    #[test]
    fn polygon_rings_are_grouped_by_orientation() {
        // Two outer rings (clockwise) and a hole (counter-clockwise) inside the second.
        let a = vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0]];
        let b = vec![[10.0, 10.0, 0.0], [10.0, 20.0, 0.0], [20.0, 20.0, 0.0], [20.0, 10.0, 0.0], [10.0, 10.0, 0.0]];
        let hole = vec![[12.0, 12.0, 0.0], [14.0, 12.0, 0.0], [14.0, 14.0, 0.0], [12.0, 14.0, 0.0], [12.0, 12.0, 0.0]];
        let shp = fixture::shp(5, &[vec![a.clone(), hole.clone(), b.clone()]]);
        let prj = r#"PROJCS["WGS_1984_UTM_Zone_14N",GEOGCS["GCS_WGS_1984"]]"#;
        let ds = read(&shp, None, Some(prj), None, "p").unwrap();
        assert_eq!(ds.crs.epsg, Some(32614));
        assert_eq!(ds.features[0].geometry, Some(Geometry::MultiPolygon(vec![vec![a], vec![b, hole]])));
    }

    #[test]
    fn points_and_bad_files() {
        let shp = fixture::shp(1, &[vec![vec![[1.5, 2.5, 0.0]]]]);
        let ds = read(&shp, None, None, Some("UTF-8"), "p").unwrap();
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point([1.5, 2.5, 0.0])));
        assert!(read(b"not a shapefile at all", None, None, None, "x").is_err());
        let mut cut = shp.clone();
        cut.truncate(110);
        assert!(read(&cut, None, None, None, "x").is_err());
    }
}
