//! Coordinate transformation between two CRS, on top of `proj4rs`.

use super::{CrsCatalog, CrsDef};
use crate::GeoError;
use proj4rs::transform::{transform, Transform, TransformClosure};
use proj4rs::Proj;

/// A ready-to-use transformation from one CRS to another.
///
/// Input and output follow the crate convention: geographic CRS take and
/// return `(longitude, latitude)` in degrees, projected CRS `(X, Y)` in their
/// linear unit.
#[derive(Clone)]
pub struct Transformer {
    source: CrsDef,
    target: CrsDef,
    source_proj: Proj,
    target_proj: Proj,
}

impl std::fmt::Debug for Transformer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transformer")
            .field("source", &self.source.id)
            .field("target", &self.target.id)
            .finish()
    }
}

/// One point handed to `proj4rs`.
struct Point3 {
    x: f64,
    y: f64,
    z: f64,
}

impl Transform for Point3 {
    fn transform_coordinates<F: TransformClosure>(&mut self, f: &mut F) -> proj4rs::errors::Result<()> {
        f(self.x, self.y, self.z).map(|(x, y, z)| {
            self.x = x;
            self.y = y;
            self.z = z;
        })
    }
}

impl Transformer {
    pub fn new(source: &CrsDef, target: &CrsDef) -> Result<Self, GeoError> {
        Ok(Self {
            source_proj: source.to_proj()?,
            target_proj: target.to_proj()?,
            source: source.clone(),
            target: target.clone(),
        })
    }

    /// Builds a transformer from catalogue identifiers (`EPSG:4326`, `32614`,
    /// `UTM84-14N`, `USER:…`).
    pub fn from_ids(catalog: &CrsCatalog, source: &str, target: &str) -> Result<Self, GeoError> {
        let find = |id: &str| catalog.get(id).ok_or_else(|| GeoError::UnknownCrs(id.to_string()));
        Self::new(&find(source)?, &find(target)?)
    }

    pub fn source(&self) -> &CrsDef {
        &self.source
    }

    pub fn target(&self) -> &CrsDef {
        &self.target
    }

    /// The reverse transformation.
    pub fn inverse(&self) -> Self {
        Self {
            source: self.target.clone(),
            target: self.source.clone(),
            source_proj: self.target_proj.clone(),
            target_proj: self.source_proj.clone(),
        }
    }

    /// Transforms one point.
    pub fn transform(&self, x: f64, y: f64) -> Result<(f64, f64), GeoError> {
        if !x.is_finite() || !y.is_finite() {
            return Err(GeoError::InvalidCoordinate {
                x,
                y,
                reason: "coordinates must be finite",
            });
        }
        let mut p = if self.source_proj.is_latlong() {
            if y.abs() > 90.0 {
                return Err(GeoError::InvalidCoordinate {
                    x,
                    y,
                    reason: "latitude must lie within ±90°",
                });
            }
            Point3 {
                x: x.to_radians(),
                y: y.to_radians(),
                z: 0.0,
            }
        } else {
            Point3 { x, y, z: 0.0 }
        };
        transform(&self.source_proj, &self.target_proj, &mut p)
            .map_err(|e| GeoError::Transform(e.to_string()))?;
        let (ox, oy) = if self.target_proj.is_latlong() {
            (p.x.to_degrees(), p.y.to_degrees())
        } else {
            (p.x, p.y)
        };
        if ox.is_finite() && oy.is_finite() {
            Ok((ox, oy))
        } else {
            Err(GeoError::Transform(format!(
                "({x}, {y}) has no finite image in {}",
                self.target.id
            )))
        }
    }

    /// Transforms points in place. All-or-nothing: on the first failure the
    /// slice is left unchanged and the error names the failing index.
    pub fn transform_points(&self, points: &mut [(f64, f64)]) -> Result<(), GeoError> {
        let mut out = Vec::with_capacity(points.len());
        for (i, &(x, y)) in points.iter().enumerate() {
            out.push(
                self.transform(x, y)
                    .map_err(|e| GeoError::Transform(format!("point {i}: {e}")))?,
            );
        }
        points.copy_from_slice(&out);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WGS84_A: f64 = 6_378_137.0;
    const WGS84_F: f64 = 1.0 / 298.257_223_563;
    /// Boca del Río, Veracruz (lon, lat).
    const BOCA: (f64, f64) = (-96.14, 19.13);

    fn tr(from: &str, to: &str) -> Transformer {
        Transformer::from_ids(&CrsCatalog::builtin(), from, to).unwrap()
    }

    fn close(a: (f64, f64), b: (f64, f64), tol: f64) -> bool {
        (a.0 - b.0).abs() <= tol && (a.1 - b.1).abs() <= tol
    }

    /// Spherical Web Mercator, written out independently of PROJ.
    fn web_mercator(lon: f64, lat: f64) -> (f64, f64) {
        let x = WGS84_A * lon.to_radians();
        let y = WGS84_A * (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0).tan().ln();
        (x, y)
    }

    /// Meridian arc length from the equator (Snyder, eq. 3-21), metres.
    fn meridian_arc(lat: f64) -> f64 {
        let e2 = WGS84_F * (2.0 - WGS84_F);
        let (e4, e6) = (e2 * e2, e2 * e2 * e2);
        let p = lat.to_radians();
        WGS84_A
            * ((1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0) * p
                - (3.0 * e2 / 8.0 + 3.0 * e4 / 32.0 + 45.0 * e6 / 1024.0) * (2.0 * p).sin()
                + (15.0 * e4 / 256.0 + 45.0 * e6 / 1024.0) * (4.0 * p).sin()
                - (35.0 * e6 / 3072.0) * (6.0 * p).sin())
    }

    #[test]
    fn wgs84_to_web_mercator_matches_the_closed_form() {
        let t = tr("EPSG:4326", "EPSG:3857");
        for (lon, lat) in [(0.0, 0.0), BOCA, (-180.0, 0.0), (139.69, 35.69), (-58.38, -34.6), (0.0, 85.0)] {
            let got = t.transform(lon, lat).unwrap();
            let want = web_mercator(lon, lat);
            assert!(close(got, want, 1e-6), "({lon}, {lat}): {got:?} vs {want:?}");
        }
    }

    #[test]
    fn web_mercator_to_wgs84_inverts() {
        let t = tr("EPSG:3857", "EPSG:4326");
        let (x, y) = web_mercator(BOCA.0, BOCA.1);
        let got = t.transform(x, y).unwrap();
        assert!(close(got, BOCA, 1e-9), "{got:?}");
    }

    #[test]
    fn wgs84_to_utm_on_the_central_meridian_matches_the_meridian_arc() {
        let t = tr("EPSG:4326", "EPSG:32614");
        // On the central meridian E = 500 000 and N = k0 · M(φ).
        for lat in [0.0, 10.0, 19.13, 45.0] {
            let (e, n) = t.transform(-99.0, lat).unwrap();
            assert!((e - 500_000.0).abs() < 1e-6, "lat {lat}: E {e}");
            let want = 0.9996 * meridian_arc(lat);
            assert!((n - want).abs() < 1e-3, "lat {lat}: N {n} vs {want}");
        }
        // Southern hemisphere: false northing 10 000 km.
        let (_, n) = tr("EPSG:4326", "EPSG:32714").transform(-99.0, -10.0).unwrap();
        assert!((n - (10_000_000.0 - 0.9996 * meridian_arc(10.0))).abs() < 1e-3);
    }

    /// Mandatory check of the specification: Boca del Río in UTM 14N.
    #[test]
    fn boca_del_rio_in_utm_14n() {
        let (e, n) = tr("EPSG:4326", "EPSG:32614").transform(BOCA.0, BOCA.1).unwrap();
        // 2.86° east of the central meridian at 19°N ≈ 300 km east of 500 000.
        assert!((795_000.0..806_000.0).contains(&e), "E {e}");
        assert!((2_110_000.0..2_125_000.0).contains(&n), "N {n}");
    }

    #[test]
    fn round_trips_stay_within_tolerance() {
        // Geographic tolerance 1e-9° ≈ 0.1 mm; planar 1 mm.
        let geo_tol = 1e-9;
        let m_tol = 1e-3;
        let pairs = [
            ("EPSG:4326", "EPSG:3857"),
            ("EPSG:4326", "EPSG:32614"),
            ("EPSG:4326", "EPSG:32615"),
            ("EPSG:4326", "EPSG:32616"),
            ("EPSG:4326", "EPSG:6372"),
        ];
        let points = [BOCA, (-99.13, 19.43), (-89.62, 20.97), (-93.1, 16.75)];
        for (a, b) in pairs {
            let fwd = tr(a, b);
            let back = fwd.inverse();
            for p in points {
                let q = fwd.transform(p.0, p.1).unwrap();
                let r = back.transform(q.0, q.1).unwrap();
                assert!(close(r, p, geo_tol), "{a}->{b}->{a} {p:?} -> {r:?}");
                let s = fwd.transform(r.0, r.1).unwrap();
                assert!(close(s, q, m_tol), "{b} drift {q:?} -> {s:?}");
            }
        }
    }

    #[test]
    fn utm_and_web_mercator_compose_through_wgs84() {
        let utm = tr("EPSG:4326", "EPSG:32614").transform(BOCA.0, BOCA.1).unwrap();
        let merc_direct = tr("EPSG:32614", "EPSG:3857").transform(utm.0, utm.1).unwrap();
        let merc_via = web_mercator(BOCA.0, BOCA.1);
        assert!(close(merc_direct, merc_via, 1e-3), "{merc_direct:?} vs {merc_via:?}");

        let utm_back = tr("EPSG:3857", "EPSG:32614").transform(merc_direct.0, merc_direct.1).unwrap();
        assert!(close(utm_back, utm, 1e-3), "{utm_back:?} vs {utm:?}");
    }

    #[test]
    fn neighbouring_zones_agree_on_the_same_place() {
        // The same point expressed in zones 14 and 15 maps back to one lon/lat.
        let geo = (-96.0, 19.0);
        for zone in ["EPSG:32614", "EPSG:32615"] {
            let t = tr("EPSG:4326", zone);
            let p = t.transform(geo.0, geo.1).unwrap();
            let r = t.inverse().transform(p.0, p.1).unwrap();
            assert!(close(r, geo, 1e-9));
        }
    }

    #[test]
    fn transform_points_is_all_or_nothing() {
        let t = tr("EPSG:4326", "EPSG:3857");
        let mut pts = [BOCA, (0.0, 0.0)];
        t.transform_points(&mut pts).unwrap();
        assert!(close(pts[1], (0.0, 0.0), 1e-9));

        let original = [BOCA, (0.0, 95.0)];
        let mut bad = original;
        assert!(t.transform_points(&mut bad).is_err());
        assert_eq!(bad, original);
    }

    #[test]
    fn invalid_input_is_rejected() {
        let t = tr("EPSG:4326", "EPSG:32614");
        assert!(matches!(t.transform(f64::NAN, 0.0), Err(GeoError::InvalidCoordinate { .. })));
        assert!(matches!(t.transform(0.0, 91.0), Err(GeoError::InvalidCoordinate { .. })));
        // The pole has no finite Web Mercator image.
        assert!(tr("EPSG:4326", "EPSG:3857").transform(0.0, 90.0).is_err());
        assert!(matches!(
            Transformer::from_ids(&CrsCatalog::builtin(), "EPSG:4326", "EPSG:1"),
            Err(GeoError::UnknownCrs(_))
        ));
    }

    #[test]
    fn identity_transformation() {
        let t = tr("EPSG:32614", "EPSG:32614");
        let p = (802_000.123, 2_117_000.456);
        assert!(close(t.transform(p.0, p.1).unwrap(), p, 1e-9));
    }

    #[test]
    fn units_and_parameters() {
        let cat = CrsCatalog::builtin();
        let utm = cat.get("EPSG:32614").unwrap().parameters().unwrap();
        assert_eq!(utm.projection, "utm");
        assert_eq!(utm.units, "m");
        assert!((utm.longitude_of_origin_deg + 99.0).abs() < 1e-9);
        assert!((utm.scale_factor - 0.9996).abs() < 1e-12);
        assert!((utm.false_easting - 500_000.0).abs() < 1e-9);
        assert!((utm.semi_major_axis - WGS84_A).abs() < 1e-6);
        assert!((utm.inverse_flattening.unwrap() - 298.257_223_563).abs() < 1e-6);

        let geo = cat.get("EPSG:4326").unwrap();
        assert_eq!(geo.units().unwrap(), "degrees");
        let merc = cat.get("EPSG:3857").unwrap().parameters().unwrap();
        assert_eq!(merc.projection, "merc");
        assert!(merc.inverse_flattening.is_none(), "Web Mercator uses a sphere");
    }
}
