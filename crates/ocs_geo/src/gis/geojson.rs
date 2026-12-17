//! GeoJSON (RFC 7946) reading and writing.
//!
//! Reading accepts a FeatureCollection, a single Feature or a bare geometry.
//! Coordinates are WGS 84 lon/lat unless the file carries the pre-RFC
//! `"crs"` member (`EPSG:32614`, `urn:ogc:def:crs:EPSG::32614`, `CRS84`),
//! which is still common in files exported from desktop GIS.
//!
//! Writing produces RFC 7946: WGS 84 lon/lat, no `"crs"` member; the caller
//! reprojects first.

use super::{fmt_err, Coord, Dataset, Feature, Field, FieldKind, Geometry, GisError, SourceCrs, Value};
use serde_json::{json, Value as J};

/// Properties in file order (`serde_json::Map` would sort them).
#[derive(Default)]
struct Props(Vec<(String, J)>);

impl Props {
    fn get(&self, k: &str) -> Option<&J> {
        self.0.iter().find(|(n, _)| n == k).map(|(_, v)| v)
    }
}

impl<'de> serde::Deserialize<'de> for Props {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Props;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a properties object or null")
            }
            fn visit_unit<E>(self) -> Result<Props, E> {
                Ok(Props::default())
            }
            fn visit_none<E>(self) -> Result<Props, E> {
                Ok(Props::default())
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(self, mut m: M) -> Result<Props, M::Error> {
                let mut v = Vec::new();
                while let Some((k, val)) = m.next_entry::<String, J>()? {
                    v.push((k, val));
                }
                Ok(Props(v))
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(serde::Deserialize)]
struct FeatureIn {
    #[serde(default)]
    geometry: J,
    #[serde(default)]
    properties: Props,
}

#[derive(serde::Deserialize)]
struct Root {
    #[serde(rename = "type", default)]
    ty: Option<String>,
    #[serde(default)]
    features: Option<Vec<FeatureIn>>,
    #[serde(default)]
    geometry: J,
    #[serde(default)]
    properties: Props,
    #[serde(default)]
    crs: J,
    #[serde(default)]
    coordinates: J,
    #[serde(default)]
    geometries: J,
}

pub fn read(text: &str, name: &str) -> Result<Dataset, GisError> {
    let root: Root = serde_json::from_str(text).map_err(|e| fmt_err(format!("JSON: {e}")))?;
    let mut ds = Dataset::new(name);
    ds.crs = crs_member(&root.crs).unwrap_or(SourceCrs::epsg(4326));
    let opt_geom = |g: &J| -> Result<Option<Geometry>, GisError> {
        if g.is_null() {
            Ok(None)
        } else {
            geometry(g).map(Some)
        }
    };
    let raw: Vec<(Option<Geometry>, Props)> = match root.ty.as_deref() {
        Some("FeatureCollection") => root
            .features
            .ok_or_else(|| fmt_err("FeatureCollection without \"features\""))?
            .into_iter()
            .map(|f| Ok((opt_geom(&f.geometry)?, f.properties)))
            .collect::<Result<_, GisError>>()?,
        Some("Feature") => vec![(opt_geom(&root.geometry)?, root.properties)],
        Some(ty) => {
            let g = json!({"type": ty, "coordinates": root.coordinates, "geometries": root.geometries});
            vec![(Some(geometry(&g)?), Props::default())]
        }
        None => return Err(fmt_err("not a GeoJSON object (no \"type\")")),
    };

    // Schema: every property name in order of first appearance; the kind is
    // the narrowest that holds every non-null value.
    for (_, props) in &raw {
        for (k, v) in &props.0 {
            let kind = kind_of(v);
            match ds.fields.iter_mut().find(|f| &f.name == k) {
                Some(f) => {
                    if let Some(kind) = kind {
                        f.kind = widen(f.kind, kind);
                    }
                }
                None => ds.fields.push(Field {
                    name: k.clone(),
                    kind: kind.unwrap_or(FieldKind::Integer),
                }),
            }
        }
    }
    // A column that was null everywhere is text.
    for f in &mut ds.fields {
        let all_null = raw.iter().all(|(_, p)| p.get(&f.name).is_none_or(J::is_null));
        if all_null {
            f.kind = FieldKind::Text;
        }
    }
    for (geometry, props) in raw {
        let attributes = ds
            .fields
            .iter()
            .map(|f| props.get(&f.name).map(|v| value(v, f.kind)).unwrap_or(Value::Null))
            .collect();
        ds.features.push(Feature { geometry, attributes });
    }
    // RFC 7946 data is WGS 84, but files exported from CAD / GIS without a
    // "crs" member often carry projected coordinates: outside the degree
    // range, the CRS is unknown (the caller may guess it).
    if root.crs.is_null() {
        let degrees = ds
            .bounds()
            .is_none_or(|b| b[0] >= -180.0 && b[2] <= 180.0 && b[1] >= -90.0 && b[3] <= 90.0);
        if !degrees {
            ds.crs = SourceCrs::default();
        }
    }
    Ok(ds)
}

fn crs_member(crs: &J) -> Option<SourceCrs> {
    let name = crs.get("properties")?.get("name")?.as_str()?;
    if name.ends_with("CRS84") {
        return Some(SourceCrs::epsg(4326));
    }
    let code = name.rsplit([':', '/']).find(|s| !s.is_empty())?.parse().ok()?;
    Some(SourceCrs {
        epsg: Some(code),
        proj: None,
        name: Some(name.to_string()),
    })
}

fn coord(v: &J) -> Result<Coord, GisError> {
    let a = v.as_array().ok_or_else(|| fmt_err("a position must be an array"))?;
    let n = |i: usize| a.get(i).and_then(J::as_f64);
    match (n(0), n(1)) {
        (Some(x), Some(y)) => Ok([x, y, n(2).unwrap_or(0.0)]),
        _ => Err(fmt_err("a position needs two numbers")),
    }
}

fn coords(v: &J) -> Result<Vec<Coord>, GisError> {
    v.as_array().ok_or_else(|| fmt_err("expected an array of positions"))?.iter().map(coord).collect()
}

fn rings(v: &J) -> Result<Vec<Vec<Coord>>, GisError> {
    v.as_array().ok_or_else(|| fmt_err("expected an array of rings"))?.iter().map(coords).collect()
}

pub(crate) fn geometry(g: &J) -> Result<Geometry, GisError> {
    let ty = g.get("type").and_then(J::as_str).ok_or_else(|| fmt_err("geometry without \"type\""))?;
    if ty == "GeometryCollection" {
        let parts = g.get("geometries").and_then(J::as_array).ok_or_else(|| fmt_err("collection without geometries"))?;
        return Ok(Geometry::Collection(parts.iter().map(geometry).collect::<Result<_, _>>()?));
    }
    let c = g.get("coordinates").ok_or_else(|| fmt_err(format!("{ty} without coordinates")))?;
    Ok(match ty {
        "Point" => Geometry::Point(coord(c)?),
        "MultiPoint" => Geometry::MultiPoint(coords(c)?),
        "LineString" => Geometry::LineString(coords(c)?),
        "MultiLineString" => Geometry::MultiLineString(rings(c)?),
        "Polygon" => Geometry::Polygon(rings(c)?),
        "MultiPolygon" => Geometry::MultiPolygon(
            c.as_array().ok_or_else(|| fmt_err("bad MultiPolygon"))?.iter().map(rings).collect::<Result<_, _>>()?,
        ),
        other => return Err(GisError::Unsupported(format!("geometry type {other}"))),
    })
}

fn kind_of(v: &J) -> Option<FieldKind> {
    Some(match v {
        J::Null => return None,
        J::Bool(_) => FieldKind::Boolean,
        J::Number(n) if n.is_i64() => FieldKind::Integer,
        J::Number(_) => FieldKind::Real,
        _ => FieldKind::Text,
    })
}

fn widen(a: FieldKind, b: FieldKind) -> FieldKind {
    use FieldKind::*;
    match (a, b) {
        (x, y) if x == y => x,
        (Integer, Real) | (Real, Integer) => Real,
        _ => Text,
    }
}

fn value(v: &J, kind: FieldKind) -> Value {
    match (v, kind) {
        (J::Null, _) => Value::Null,
        (J::Bool(b), FieldKind::Boolean) => Value::Bool(*b),
        (J::Number(n), FieldKind::Integer) => n.as_i64().map(Value::Int).unwrap_or(Value::Null),
        (J::Number(n), FieldKind::Real) => n.as_f64().map(Value::Real).unwrap_or(Value::Null),
        (J::String(s), _) => Value::Text(s.clone()),
        (other, _) => Value::Text(other.to_string()),
    }
}

// ── Writing ─────────────────────────────────────────────────────────────

fn round(v: f64) -> J {
    // 1e-9° ≈ 0.1 mm: enough for survey data, keeps files readable.
    json!((v * 1e9).round() / 1e9)
}

fn pos(c: &Coord) -> J {
    if c[2] != 0.0 {
        json!([round(c[0]), round(c[1]), (c[2] * 1e4).round() / 1e4])
    } else {
        json!([round(c[0]), round(c[1])])
    }
}

fn line(v: &[Coord]) -> J {
    J::Array(v.iter().map(pos).collect())
}

fn poly(v: &[Vec<Coord>]) -> J {
    J::Array(v.iter().map(|r| line(r)).collect())
}

pub fn geometry_json(g: &Geometry) -> J {
    let coords = match g {
        Geometry::Point(c) => pos(c),
        Geometry::MultiPoint(v) | Geometry::LineString(v) => line(v),
        Geometry::MultiLineString(v) | Geometry::Polygon(v) => poly(v),
        Geometry::MultiPolygon(v) => J::Array(v.iter().map(|p| poly(p)).collect()),
        Geometry::Collection(v) => {
            return json!({"type": "GeometryCollection", "geometries": v.iter().map(geometry_json).collect::<Vec<_>>()})
        }
    };
    json!({"type": g.type_name(), "coordinates": coords})
}

fn value_json(v: &Value) -> J {
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) => json!(i),
        Value::Real(r) => json!(r),
        Value::Text(t) => json!(t),
    }
}

/// Properties in schema order.
struct PropsOut<'a>(&'a [Field], &'a [Value]);

impl serde::Serialize for PropsOut<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (f, v) in self.0.iter().zip(self.1) {
            m.serialize_entry(&f.name, &value_json(v))?;
        }
        m.end()
    }
}

#[derive(serde::Serialize)]
struct FeatureOut<'a> {
    #[serde(rename = "type")]
    ty: &'static str,
    geometry: J,
    properties: PropsOut<'a>,
}

#[derive(serde::Serialize)]
struct CollectionOut<'a> {
    #[serde(rename = "type")]
    ty: &'static str,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    bbox: Option<J>,
    features: Vec<FeatureOut<'a>>,
}

/// RFC 7946 FeatureCollection; `ds` must already be in WGS 84 lon/lat.
pub fn write(ds: &Dataset) -> String {
    let out = CollectionOut {
        ty: "FeatureCollection",
        name: &ds.name,
        bbox: ds.bounds().map(|b| json!([round(b[0]), round(b[1]), round(b[2]), round(b[3])])),
        features: ds
            .features
            .iter()
            .map(|f| FeatureOut {
                ty: "Feature",
                geometry: f.geometry.as_ref().map(geometry_json).unwrap_or(J::Null),
                properties: PropsOut(&ds.fields, &f.attributes),
            })
            .collect(),
    };
    serde_json::to_string_pretty(&out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "type": "FeatureCollection",
      "features": [
        {"type": "Feature", "geometry": {"type": "Point", "coordinates": [-96.14, 19.13]},
         "properties": {"name": "Puente", "lanes": 4, "width": 12.5, "open": true}},
        {"type": "Feature", "geometry": {"type": "LineString", "coordinates": [[-96.15, 19.12, 3.5], [-96.13, 19.14, 4]]},
         "properties": {"name": "Eje", "lanes": 2.5, "note": null}},
        {"type": "Feature", "geometry": {"type": "Polygon", "coordinates": [[[0,0],[1,0],[1,1],[0,0]],[[0.2,0.2],[0.4,0.2],[0.4,0.4],[0.2,0.2]]]},
         "properties": {"name": "Parcela", "lanes": 1}},
        {"type": "Feature", "geometry": null, "properties": {"name": "sin geometría"}}
      ]
    }"#;

    #[test]
    fn reads_schema_geometries_and_values() {
        let ds = read(SAMPLE, "obra").unwrap();
        assert_eq!(ds.crs, SourceCrs::epsg(4326));
        let names: Vec<_> = ds.fields.iter().map(|f| (f.name.as_str(), f.kind)).collect();
        assert_eq!(
            names,
            [
                ("name", FieldKind::Text),
                ("lanes", FieldKind::Real),
                ("width", FieldKind::Real),
                ("open", FieldKind::Boolean),
                ("note", FieldKind::Text)
            ]
        );
        assert_eq!(ds.features.len(), 4);
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point([-96.14, 19.13, 0.0])));
        assert_eq!(ds.features[0].attributes[1], Value::Real(4.0));
        assert_eq!(ds.features[1].attributes[4], Value::Null);
        match &ds.features[2].geometry {
            Some(Geometry::Polygon(r)) => assert_eq!(r.len(), 2, "outer + hole"),
            g => panic!("{g:?}"),
        }
        assert!(ds.features[3].geometry.is_none());
        assert_eq!(ds.features[1].geometry.as_ref().unwrap().coords()[0][2], 3.5);
    }

    #[test]
    fn projected_coordinates_without_crs_are_not_wgs84() {
        let t = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[796000.5,2115000.25]}}]}"#;
        let ds = read(t, "x").unwrap();
        assert!(ds.crs.is_unknown());
        let s = ds.guess_crs(Some((-96.11, 19.1)), 5);
        assert!(s.iter().any(|s| s.entry.name.contains("UTM zone 14N")));
    }

    #[test]
    fn legacy_crs_member() {
        let t = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::32614"}},"features":[]}"#;
        assert_eq!(read(t, "x").unwrap().crs.epsg, Some(32614));
        let t = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:OGC:1.3:CRS84"}},"features":[]}"#;
        assert_eq!(read(t, "x").unwrap().crs.epsg, Some(4326));
    }

    #[test]
    fn write_then_read_round_trip() {
        let ds = read(SAMPLE, "obra").unwrap();
        let text = write(&ds);
        let back = read(&text, "obra").unwrap();
        assert_eq!(back.features, ds.features);
        assert!(text.contains("\"bbox\""));
    }

    #[test]
    fn errors_are_reported() {
        assert!(read("{", "x").is_err());
        assert!(read("{\"a\":1}", "x").is_err());
        assert!(matches!(
            read(r#"{"type":"Curve","coordinates":[]}"#, "x"),
            Err(GisError::Unsupported(_))
        ));
    }
}
