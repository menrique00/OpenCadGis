//! GIS vector data: a small, format-neutral model and its readers/writers.
//!
//! * [`Dataset`] — one layer of features sharing an attribute schema and a
//!   source CRS ([`SourceCrs`]).
//! * [`geojson`] (read + write), [`csv`] (points from X/Y columns),
//!   [`shp`] (ESRI Shapefile `.shp` + `.dbf` + `.prj` + `.cpg`),
//!   [`wkb`] (Well-Known Binary, and the GeoPackage geometry blob),
//!   [`prj`] (ESRI / OGC WKT coordinate systems → catalogue or PROJ).
//!
//! The model is deliberately not the CAD one: features keep their typed
//! attribute table and their GIS geometry; the application decides how to
//! represent them in a drawing. Coordinates are `[x, y, z]` in the source
//! CRS (geographic = lon, lat); `z` is 0 when the source has none.

pub mod csv;
pub mod geojson;
pub mod prj;
pub mod shp;
pub mod wkb;

use crate::crs::{CrsCatalog, CrsDef};

pub type Coord = [f64; 3];
/// A closed ring: first and last coordinates may or may not repeat.
pub type Ring = Vec<Coord>;

#[derive(Debug, Clone, PartialEq)]
pub enum Geometry {
    Point(Coord),
    MultiPoint(Vec<Coord>),
    LineString(Vec<Coord>),
    MultiLineString(Vec<Vec<Coord>>),
    /// Outer ring first, then holes.
    Polygon(Vec<Ring>),
    MultiPolygon(Vec<Vec<Ring>>),
    Collection(Vec<Geometry>),
}

impl Geometry {
    /// Every coordinate, mutably (reprojection).
    pub fn coords_mut(&mut self) -> Vec<&mut Coord> {
        match self {
            Geometry::Point(c) => vec![c],
            Geometry::MultiPoint(v) | Geometry::LineString(v) => v.iter_mut().collect(),
            Geometry::MultiLineString(v) | Geometry::Polygon(v) => v.iter_mut().flatten().collect(),
            Geometry::MultiPolygon(v) => v.iter_mut().flatten().flatten().collect(),
            Geometry::Collection(v) => v.iter_mut().flat_map(|g| g.coords_mut()).collect(),
        }
    }

    pub fn coords(&self) -> Vec<Coord> {
        let mut g = self.clone();
        g.coords_mut().into_iter().map(|c| *c).collect()
    }

    /// `[xmin, ymin, xmax, ymax]`, `None` when empty.
    pub fn bounds(&self) -> Option<[f64; 4]> {
        bounds_of(self.coords().iter())
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Geometry::Point(_) => "Point",
            Geometry::MultiPoint(_) => "MultiPoint",
            Geometry::LineString(_) => "LineString",
            Geometry::MultiLineString(_) => "MultiLineString",
            Geometry::Polygon(_) => "Polygon",
            Geometry::MultiPolygon(_) => "MultiPolygon",
            Geometry::Collection(_) => "GeometryCollection",
        }
    }
}

pub(crate) fn bounds_of<'a>(coords: impl Iterator<Item = &'a Coord>) -> Option<[f64; 4]> {
    coords.fold(None, |acc, c| {
        Some(match acc {
            None => [c[0], c[1], c[0], c[1]],
            Some([a, b, x, y]) => [a.min(c[0]), b.min(c[1]), x.max(c[0]), y.max(c[1])],
        })
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Integer,
    Real,
    Boolean,
    /// ISO date (`YYYY-MM-DD`), kept as text.
    Date,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub kind: FieldKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Text(String),
}

impl Value {
    pub fn to_text(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Real(r) => r.to_string(),
            Value::Text(t) => t.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Feature {
    /// `None`: a feature without geometry (attribute-only row).
    pub geometry: Option<Geometry>,
    /// One value per [`Dataset::fields`] entry.
    pub attributes: Vec<Value>,
}

/// What a file says about its coordinate system, before resolving it
/// against the catalogue.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceCrs {
    pub epsg: Option<u32>,
    /// A PROJ definition derived from WKT parameters.
    pub proj: Option<String>,
    /// The name the file gives (`WGS_1984_UTM_Zone_14N`).
    pub name: Option<String>,
}

impl SourceCrs {
    pub fn epsg(code: u32) -> Self {
        SourceCrs {
            epsg: Some(code),
            ..Default::default()
        }
    }

    pub fn is_unknown(&self) -> bool {
        self.epsg.is_none() && self.proj.is_none()
    }

    /// The catalogue entry (by EPSG code), else a CRS built from the PROJ
    /// definition (not registered: the caller may register it).
    pub fn resolve(&self, catalog: &CrsCatalog) -> Option<CrsDef> {
        if let Some(def) = self.epsg.and_then(|c| catalog.by_epsg(c)) {
            return Some(def);
        }
        let proj = self.proj.as_ref()?;
        let geographic = proj.contains("+proj=longlat");
        Some(CrsDef {
            id: match self.epsg {
                Some(c) => format!("{}{c}", crate::crs::EPSG_PREFIX),
                None => format!("{}{}", crate::crs::USER_PREFIX, self.name.as_deref().unwrap_or("GIS")),
            },
            name: self.name.clone().unwrap_or_else(|| "GIS source".into()),
            kind: if geographic {
                crate::crs::CrsKind::Geographic
            } else {
                crate::crs::CrsKind::Projected
            },
            proj: proj.clone(),
            aliases: Vec::new(),
            area: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dataset {
    pub name: String,
    pub fields: Vec<Field>,
    pub features: Vec<Feature>,
    pub crs: SourceCrs,
}

impl Dataset {
    pub fn new(name: impl Into<String>) -> Self {
        Dataset {
            name: name.into(),
            fields: Vec::new(),
            features: Vec::new(),
            crs: SourceCrs::default(),
        }
    }

    pub fn bounds(&self) -> Option<[f64; 4]> {
        let all: Vec<Coord> = self
            .features
            .iter()
            .filter_map(|f| f.geometry.as_ref())
            .flat_map(|g| g.coords())
            .collect();
        bounds_of(all.iter())
    }

    /// Reprojects every coordinate with `t` (x, y only; z kept).
    pub fn reproject(&mut self, t: &crate::crs::Transformer) -> Result<(), crate::GeoError> {
        for f in &mut self.features {
            if let Some(g) = &mut f.geometry {
                for c in g.coords_mut() {
                    let (x, y) = t.transform(c[0], c[1])?;
                    c[0] = x;
                    c[1] = y;
                }
            }
        }
        Ok(())
    }

    /// Up to `limit` (x, y) coordinates spread over the dataset, for
    /// guessing its CRS.
    pub fn sample_xy(&self, limit: usize) -> Vec<(f64, f64)> {
        let all: Vec<(f64, f64)> = self
            .features
            .iter()
            .filter_map(|f| f.geometry.as_ref())
            .flat_map(|g| g.coords())
            .map(|c| (c[0], c[1]))
            .collect();
        crate::crs::regional::sample(&all, limit)
    }

    /// Systems of the EPSG catalogue that could be this dataset's CRS when
    /// the file does not say (see [`crate::crs::regional::suggest`]).
    /// `reference` is a (lon, lat) where the data is expected, such as the
    /// drawing's location.
    pub fn guess_crs(&self, reference: Option<(f64, f64)>, limit: usize) -> Vec<crate::crs::regional::Suggestion> {
        crate::crs::regional::suggest(&self.sample_xy(200), reference, limit)
    }

    /// Index of a field by case-insensitive name.
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name.eq_ignore_ascii_case(name))
    }
}

/// Reading failures, with enough context to tell the user what is wrong.
#[derive(Debug, Clone, PartialEq)]
pub enum GisError {
    Format(String),
    Unsupported(String),
}

impl std::fmt::Display for GisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GisError::Format(m) => write!(f, "invalid file: {m}"),
            GisError::Unsupported(m) => write!(f, "not supported: {m}"),
        }
    }
}

impl std::error::Error for GisError {}

pub(crate) fn fmt_err(m: impl Into<String>) -> GisError {
    GisError::Format(m.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_and_reprojection() {
        let mut d = Dataset::new("t");
        d.features.push(Feature {
            geometry: Some(Geometry::LineString(vec![[-96.15, 19.12, 5.0], [-96.13, 19.14, 6.0]])),
            attributes: vec![],
        });
        assert_eq!(d.bounds(), Some([-96.15, 19.12, -96.13, 19.14]));
        let cat = CrsCatalog::builtin();
        let t = crate::crs::Transformer::from_ids(&cat, "EPSG:4326", "EPSG:32614").unwrap();
        d.reproject(&t).unwrap();
        let c = d.features[0].geometry.as_ref().unwrap().coords();
        assert!(c[0][0] > 790_000.0 && c[0][1] > 2_100_000.0, "{c:?}");
        assert_eq!(c[1][2], 6.0, "z kept");
    }

    #[test]
    fn source_crs_resolution() {
        let cat = CrsCatalog::builtin();
        assert_eq!(SourceCrs::epsg(32614).resolve(&cat).unwrap().id, "EPSG:32614");
        let custom = SourceCrs {
            epsg: None,
            proj: Some("+proj=tmerc +lat_0=0 +lon_0=-99 +k=1 +x_0=500000 +y_0=0 +ellps=GRS80 +units=m +no_defs".into()),
            name: Some("Local".into()),
        };
        let def = custom.resolve(&cat).unwrap();
        assert_eq!(def.id, "USER:Local");
        assert!(!def.is_geographic());
        assert!(SourceCrs::default().resolve(&cat).is_none());
    }
}
