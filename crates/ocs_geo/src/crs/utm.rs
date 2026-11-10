//! WGS 84 UTM zones and their automatic detection.
//!
//! Zone number: `zone = floor((lon + 180) / 6) + 1`, EPSG `32600 + zone`
//! (north) or `32700 + zone` (south), with the two standard exceptions of the
//! UTM grid: south-west Norway (zone 32V widened to 3°E) and Svalbard (zones
//! 31X/33X/35X/37X widened, 32X/34X/36X unused).
//!
//! Detection is meant to run once, when a drawing is georeferenced or its
//! location is set — never per cursor move, since a drawing must keep one CRS
//! even where it straddles a zone boundary.

use super::{CrsDef, CrsKind, EPSG_PREFIX};
use crate::GeoError;

/// Latitude limits of the UTM grid (beyond them the polar UPS grid applies).
pub const UTM_MIN_LATITUDE: f64 = -80.0;
pub const UTM_MAX_LATITUDE: f64 = 84.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hemisphere {
    North,
    South,
}

impl Hemisphere {
    pub fn of_latitude(latitude: f64) -> Self {
        if latitude >= 0.0 {
            Hemisphere::North
        } else {
            Hemisphere::South
        }
    }

    pub fn letter(self) -> char {
        match self {
            Hemisphere::North => 'N',
            Hemisphere::South => 'S',
        }
    }
}

/// A WGS 84 UTM zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UtmZone {
    /// 1–60.
    pub zone: u8,
    pub hemisphere: Hemisphere,
    /// EPSG code of the WGS 84 / UTM CRS of this zone.
    pub epsg: u32,
}

impl UtmZone {
    /// The zone `zone` (1–60) in `hemisphere`.
    pub fn new(zone: u8, hemisphere: Hemisphere) -> Option<Self> {
        if !(1..=60).contains(&zone) {
            return None;
        }
        let base = match hemisphere {
            Hemisphere::North => 32600,
            Hemisphere::South => 32700,
        };
        Some(Self {
            zone,
            hemisphere,
            epsg: base + zone as u32,
        })
    }

    /// The zone of a WGS 84 / UTM EPSG code (32601–32660, 32701–32760).
    pub fn from_epsg(code: u32) -> Option<Self> {
        match code {
            32601..=32660 => Self::new((code - 32600) as u8, Hemisphere::North),
            32701..=32760 => Self::new((code - 32700) as u8, Hemisphere::South),
            _ => None,
        }
    }

    /// All 120 zones, north then south.
    pub fn all() -> impl Iterator<Item = UtmZone> {
        [Hemisphere::North, Hemisphere::South]
            .into_iter()
            .flat_map(|h| (1..=60).filter_map(move |z| Self::new(z, h)))
    }

    /// Longitude of the zone's central meridian, degrees.
    pub fn central_meridian(&self) -> f64 {
        self.zone as f64 * 6.0 - 183.0
    }

    /// `14N`, `21S`.
    pub fn label(&self) -> String {
        format!("{}{}", self.zone, self.hemisphere.letter())
    }

    /// Autodesk coordinate-system code, as AutoCAD writes it into GEODATA
    /// (`UTM84-14N`).
    pub fn autodesk_code(&self) -> String {
        format!("UTM84-{}", self.label())
    }

    /// The catalogue entry of this zone.
    pub fn crs_def(&self) -> CrsDef {
        let south = match self.hemisphere {
            Hemisphere::North => "",
            Hemisphere::South => " +south",
        };
        let (west, east) = (self.central_meridian() - 3.0, self.central_meridian() + 3.0);
        let side = |lon: f64| {
            if lon < 0.0 {
                format!("{}°W", -lon)
            } else {
                format!("{lon}°E")
            }
        };
        CrsDef {
            id: format!("{EPSG_PREFIX}{}", self.epsg),
            name: format!("WGS 84 / UTM zone {}", self.label()),
            kind: CrsKind::Projected,
            proj: format!(
                "+proj=utm +zone={}{south} +datum=WGS84 +units=m +no_defs",
                self.zone
            ),
            aliases: vec![self.autodesk_code()],
            area: Some(format!(
                "Between {} and {}, {} hemisphere",
                side(west),
                side(east),
                match self.hemisphere {
                    Hemisphere::North => "northern",
                    Hemisphere::South => "southern",
                }
            )),
        }
    }
}

/// The plain zone number of a longitude: `floor((lon + 180) / 6) + 1`, with the
/// longitude first wrapped to [-180, 180) (so 180°E is the same meridian as
/// 180°W and lands in zone 1).
pub fn zone_number(longitude: f64) -> u8 {
    let lon = (longitude + 180.0).rem_euclid(360.0) - 180.0;
    let zone = ((lon + 180.0) / 6.0).floor() as i32 + 1;
    zone.clamp(1, 60) as u8
}

/// The UTM zone containing `(longitude, latitude)` (degrees, WGS 84),
/// including the Norway and Svalbard exceptions.
///
/// Errors for non-finite input, latitude beyond ±90°, and latitudes outside
/// the UTM grid (south of 80°S or north of 84°N).
pub fn utm_zone(longitude: f64, latitude: f64) -> Result<UtmZone, GeoError> {
    if !longitude.is_finite() || !latitude.is_finite() {
        return Err(GeoError::InvalidCoordinate {
            x: longitude,
            y: latitude,
            reason: "coordinates must be finite",
        });
    }
    if latitude.abs() > 90.0 {
        return Err(GeoError::InvalidCoordinate {
            x: longitude,
            y: latitude,
            reason: "latitude must lie within ±90°",
        });
    }
    if !(UTM_MIN_LATITUDE..=UTM_MAX_LATITUDE).contains(&latitude) {
        return Err(GeoError::OutsideUtm { latitude });
    }
    let lon = (longitude + 180.0).rem_euclid(360.0) - 180.0;
    let mut zone = zone_number(lon);
    // Norway: band V (56°N–64°N) zone 32 extends west to 3°E.
    if (56.0..64.0).contains(&latitude) && (3.0..12.0).contains(&lon) {
        zone = 32;
    }
    // Svalbard: band X (72°N–84°N) uses 31, 33, 35, 37 only.
    if (72.0..=84.0).contains(&latitude) {
        zone = match lon {
            l if (0.0..9.0).contains(&l) => 31,
            l if (9.0..21.0).contains(&l) => 33,
            l if (21.0..33.0).contains(&l) => 35,
            l if (33.0..42.0).contains(&l) => 37,
            _ => zone,
        };
    }
    Ok(UtmZone::new(zone, Hemisphere::of_latitude(latitude)).expect("zone within 1..=60"))
}

/// The UTM CRS of an Autodesk code such as `UTM84-14N`.
pub(crate) fn def_from_autodesk_code(code: &str) -> Option<CrsDef> {
    let rest = code.trim().to_ascii_uppercase();
    let rest = rest.strip_prefix("UTM84-")?;
    let (digits, letter) = rest.split_at(rest.len().checked_sub(1)?);
    let hemisphere = match letter {
        "N" => Hemisphere::North,
        "S" => Hemisphere::South,
        _ => return None,
    };
    UtmZone::new(digits.parse().ok()?, hemisphere).map(|z| z.crs_def())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(lon: f64, lat: f64) -> (u8, Hemisphere, u32) {
        let z = utm_zone(lon, lat).unwrap();
        (z.zone, z.hemisphere, z.epsg)
    }

    /// Mandatory check of the specification: Boca del Río, Veracruz.
    #[test]
    fn boca_del_rio_is_utm_14n_epsg_32614() {
        let z = utm_zone(-96.14, 19.13).unwrap();
        assert_eq!(z.zone, 14);
        assert_eq!(z.hemisphere, Hemisphere::North);
        assert_eq!(z.epsg, 32614);
        assert_eq!(z.label(), "14N");
        assert_eq!(z.autodesk_code(), "UTM84-14N");
        assert_eq!(z.central_meridian(), -99.0);
    }

    #[test]
    fn formula_and_hemispheres() {
        assert_eq!(zone(-99.13, 19.43), (14, Hemisphere::North, 32614)); // CDMX
        assert_eq!(zone(-89.62, 20.97), (16, Hemisphere::North, 32616)); // Mérida
        assert_eq!(zone(-93.1, 16.75), (15, Hemisphere::North, 32615)); // Tuxtla
        assert_eq!(zone(-58.38, -34.60), (21, Hemisphere::South, 32721)); // Buenos Aires
        assert_eq!(zone(-3.70, 40.42), (30, Hemisphere::North, 32630)); // Madrid
        assert_eq!(zone(151.21, -33.87), (56, Hemisphere::South, 32756)); // Sydney
    }

    #[test]
    fn boundaries() {
        assert_eq!(zone(-180.0, 0.0).0, 1);
        assert_eq!(zone(179.999, 0.0).0, 60);
        assert_eq!(zone(180.0, 0.0).0, 1, "180°E wraps to -180°");
        assert_eq!(zone(0.0, 10.0).0, 31);
        assert_eq!(zone(-0.000001, 10.0).0, 30);
        // Zone 14/15 limit is 96°W: −96.0 belongs to 15 (west edge inclusive).
        assert_eq!(zone(-96.0, 19.0).0, 15);
        assert_eq!(zone(-96.000001, 19.0).0, 14);
        // Equator belongs to the north.
        assert_eq!(zone(-96.14, 0.0).1, Hemisphere::North);
        assert_eq!(zone(-96.14, -0.000001).1, Hemisphere::South);
        // Wrapped longitudes.
        assert_eq!(zone(-96.14 + 360.0, 19.13).0, 14);
        assert_eq!(zone(-96.14 - 360.0, 19.13).0, 14);
    }

    #[test]
    fn norway_and_svalbard_exceptions() {
        assert_eq!(zone(5.32, 60.39).0, 32, "Bergen is 32V, not 31V");
        assert_eq!(zone(2.0, 60.0).0, 31);
        assert_eq!(zone(15.6, 78.2).0, 33, "Longyearbyen");
        assert_eq!(zone(8.0, 79.0).0, 31);
        assert_eq!(zone(25.0, 80.0).0, 35);
        assert_eq!(zone(40.0, 80.0).0, 37);
    }

    #[test]
    fn invalid_and_polar_input() {
        assert!(matches!(utm_zone(0.0, 84.5), Err(GeoError::OutsideUtm { .. })));
        assert!(matches!(utm_zone(0.0, -80.5), Err(GeoError::OutsideUtm { .. })));
        assert!(utm_zone(0.0, 84.0).is_ok());
        assert!(utm_zone(0.0, -80.0).is_ok());
        assert!(matches!(utm_zone(0.0, 91.0), Err(GeoError::InvalidCoordinate { .. })));
        assert!(matches!(utm_zone(f64::NAN, 0.0), Err(GeoError::InvalidCoordinate { .. })));
        assert!(matches!(utm_zone(0.0, f64::INFINITY), Err(GeoError::InvalidCoordinate { .. })));
    }

    #[test]
    fn epsg_round_trip_for_every_zone() {
        assert_eq!(UtmZone::all().count(), 120);
        for z in UtmZone::all() {
            assert_eq!(UtmZone::from_epsg(z.epsg), Some(z));
            assert_eq!(def_from_autodesk_code(&z.autodesk_code()).unwrap().epsg(), Some(z.epsg));
        }
        assert!(UtmZone::from_epsg(32600).is_none());
        assert!(UtmZone::from_epsg(32661).is_none());
        assert!(UtmZone::new(0, Hemisphere::North).is_none());
        assert!(def_from_autodesk_code("UTM84-61N").is_none());
        assert!(def_from_autodesk_code("UTM27-14N").is_none());
    }
}
