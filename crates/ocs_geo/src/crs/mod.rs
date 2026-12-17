//! Coordinate reference systems (the "CRS Manager" engine).
//!
//! * [`CrsDef`] — one CRS: identifier, name, kind and PROJ definition.
//! * [`CrsCatalog`] — built-in EPSG catalogue (embedded JSON), generated WGS 84
//!   UTM zones, search, and user-defined (custom) CRS.
//! * [`Transformer`] — coordinate transformation between two CRS.
//! * [`utm`] — automatic UTM zone detection from longitude/latitude.
//! * [`regional`] — the full EPSG catalogue by region and country, and CRS
//!   suggestions for coordinates of unknown CRS.
//!
//! Axis order and units follow the crate-wide convention documented in the
//! crate root: geographic = (lon, lat) in degrees, projected = (X, Y).

mod catalog;
pub mod regional;
mod transform;
pub mod utm;

pub use catalog::CrsCatalog;
pub use transform::Transformer;
pub use utm::{utm_zone, Hemisphere, UtmZone};

use crate::GeoError;
use proj4rs::Proj;
use serde::{Deserialize, Serialize};

/// Prefix of identifiers taken from the EPSG registry (`EPSG:4326`).
pub const EPSG_PREFIX: &str = "EPSG:";
/// Prefix of user-defined CRS identifiers (`USER:Site grid`).
pub const USER_PREFIX: &str = "USER:";

/// Whether coordinates are angles on the ellipsoid or planar map units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CrsKind {
    /// Longitude/latitude in degrees.
    Geographic,
    /// Planar easting/northing in a linear unit.
    Projected,
}

/// One coordinate reference system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrsDef {
    /// Stable identifier: `EPSG:<code>` or `USER:<name>`.
    pub id: String,
    /// Human-readable name, e.g. `WGS 84 / UTM zone 14N`.
    pub name: String,
    pub kind: CrsKind,
    /// PROJ.4 definition string (`+proj=… +no_defs`).
    pub proj: String,
    /// Alternative names searched by [`CrsCatalog::search`], e.g. the
    /// Autodesk coordinate-system code (`UTM84-14N`) that AutoCAD writes into
    /// a drawing's GEODATA object.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Area of use, informative only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
}

impl CrsDef {
    /// The EPSG code, for a CRS taken from the EPSG registry.
    pub fn epsg(&self) -> Option<u32> {
        self.id.strip_prefix(EPSG_PREFIX)?.parse().ok()
    }

    /// Whether the user defined this CRS (not from the EPSG registry).
    pub fn is_custom(&self) -> bool {
        self.id.starts_with(USER_PREFIX)
    }

    pub fn is_geographic(&self) -> bool {
        self.kind == CrsKind::Geographic
    }

    /// Units of the coordinates, as PROJ names them (`degrees`, `m`, `us-ft`…).
    pub fn units(&self) -> Result<String, GeoError> {
        Ok(self.to_proj()?.units().to_string())
    }

    /// Projection parameters, for display in the CRS manager.
    pub fn parameters(&self) -> Result<ProjectionParams, GeoError> {
        let p = self.to_proj()?;
        let (a, b) = p.ellipse_parameters();
        Ok(ProjectionParams {
            projection: p.projname().to_string(),
            units: p.units().to_string(),
            to_meter: p.to_meter(),
            semi_major_axis: a,
            semi_minor_axis: b,
            inverse_flattening: if a == b { None } else { Some(a / (a - b)) },
            longitude_of_origin_deg: p.longitude_of_origin().to_degrees(),
            latitude_of_origin_deg: p.latitude_of_origin().to_degrees(),
            false_easting: p.false_easting(),
            false_northing: p.false_northing(),
            scale_factor: p.scaling_factor(),
        })
    }

    /// Parses the PROJ definition.
    pub(crate) fn to_proj(&self) -> Result<Proj, GeoError> {
        parse_proj(&self.proj)
    }
}

/// Projection parameters of a CRS, as resolved by PROJ.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectionParams {
    /// PROJ projection name (`longlat`, `merc`, `utm`, `lcc`, …).
    pub projection: String,
    pub units: String,
    /// Factor from the linear unit to metres (1 for metres).
    pub to_meter: f64,
    /// Ellipsoid semi-major axis `a`, metres.
    pub semi_major_axis: f64,
    /// Ellipsoid semi-minor axis `b`, metres.
    pub semi_minor_axis: f64,
    /// `1/f`; `None` for a sphere.
    pub inverse_flattening: Option<f64>,
    pub longitude_of_origin_deg: f64,
    pub latitude_of_origin_deg: f64,
    pub false_easting: f64,
    pub false_northing: f64,
    pub scale_factor: f64,
}

pub(crate) fn parse_proj(definition: &str) -> Result<Proj, GeoError> {
    Proj::from_proj_string(definition.trim()).map_err(|e| GeoError::InvalidDefinition {
        definition: definition.to_string(),
        reason: e.to_string(),
    })
}

/// Normalises a user-typed identifier: `EPSG:32614`, `epsg:32614`,
/// `EPSG 32614` and `32614` all become `EPSG:32614`; anything else is
/// returned trimmed.
pub fn normalize_id(id: &str) -> String {
    let id = id.trim();
    let upper = id.to_ascii_uppercase();
    let digits = upper
        .strip_prefix("EPSG")
        .map(|rest| rest.trim_start_matches([':', ' ']))
        .unwrap_or(&upper);
    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
        format!("{EPSG_PREFIX}{digits}")
    } else {
        id.to_string()
    }
}
