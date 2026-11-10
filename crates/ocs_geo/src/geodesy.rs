//! Measurements on the WGS 84 ellipsoid, as opposed to the planar
//! measurements of the drawing (grid distances): what a surveyor calls
//! "ground" (here: ellipsoid) distance and area.
//!
//! * [`inverse`] — geodesic distance and azimuths between two points
//!   (Vincenty's inverse formula, sub-millimetre; nearly antipodal points
//!   that do not converge are reported as an error).
//! * [`polygon_area`] — area of a lon/lat polygon on the ellipsoid, computed
//!   in a Lambert azimuthal **equal-area** projection centred on it (exact
//!   areas by construction; edges are densified).

use crate::crs::{CrsDef, CrsKind, Transformer};
use crate::GeoError;

pub const WGS84_A: f64 = 6_378_137.0;
pub const WGS84_F: f64 = 1.0 / 298.257_223_563;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geodesic {
    /// Metres on the ellipsoid.
    pub distance: f64,
    /// Forward azimuth at the first point, degrees clockwise from north.
    pub azimuth1: f64,
    /// Forward azimuth at the second point.
    pub azimuth2: f64,
}

/// Geodesic between (lon1, lat1) and (lon2, lat2), degrees.
pub fn inverse(lon1: f64, lat1: f64, lon2: f64, lat2: f64) -> Result<Geodesic, GeoError> {
    let (a, f) = (WGS84_A, WGS84_F);
    let b = a * (1.0 - f);
    let l = (lon2 - lon1).to_radians();
    let u1 = ((1.0 - f) * lat1.to_radians().tan()).atan();
    let u2 = ((1.0 - f) * lat2.to_radians().tan()).atan();
    let (su1, cu1) = u1.sin_cos();
    let (su2, cu2) = u2.sin_cos();
    if (lon1 - lon2).abs() < 1e-15 && (lat1 - lat2).abs() < 1e-15 {
        return Ok(Geodesic {
            distance: 0.0,
            azimuth1: 0.0,
            azimuth2: 0.0,
        });
    }
    let mut lambda = l;
    for _ in 0..200 {
        let (sl, cl) = lambda.sin_cos();
        let sin_sigma = ((cu2 * sl).powi(2) + (cu1 * su2 - su1 * cu2 * cl).powi(2)).sqrt();
        if sin_sigma == 0.0 {
            return Ok(Geodesic {
                distance: 0.0,
                azimuth1: 0.0,
                azimuth2: 0.0,
            });
        }
        let cos_sigma = su1 * su2 + cu1 * cu2 * cl;
        let sigma = sin_sigma.atan2(cos_sigma);
        let sin_alpha = cu1 * cu2 * sl / sin_sigma;
        let cos2_alpha = 1.0 - sin_alpha * sin_alpha;
        let cos_2sm = if cos2_alpha != 0.0 { cos_sigma - 2.0 * su1 * su2 / cos2_alpha } else { 0.0 };
        let c = f / 16.0 * cos2_alpha * (4.0 + f * (4.0 - 3.0 * cos2_alpha));
        let prev = lambda;
        lambda = l + (1.0 - c) * f * sin_alpha * (sigma + c * sin_sigma * (cos_2sm + c * cos_sigma * (-1.0 + 2.0 * cos_2sm * cos_2sm)));
        if (lambda - prev).abs() < 1e-12 {
            let u_sq = cos2_alpha * (a * a - b * b) / (b * b);
            let aa = 1.0 + u_sq / 16384.0 * (4096.0 + u_sq * (-768.0 + u_sq * (320.0 - 175.0 * u_sq)));
            let bb = u_sq / 1024.0 * (256.0 + u_sq * (-128.0 + u_sq * (74.0 - 47.0 * u_sq)));
            let d_sigma = bb
                * sin_sigma
                * (cos_2sm
                    + bb / 4.0
                        * (cos_sigma * (-1.0 + 2.0 * cos_2sm * cos_2sm)
                            - bb / 6.0 * cos_2sm * (-3.0 + 4.0 * sin_sigma * sin_sigma) * (-3.0 + 4.0 * cos_2sm * cos_2sm)));
            let (sl, cl) = lambda.sin_cos();
            let az1 = (cu2 * sl).atan2(cu1 * su2 - su1 * cu2 * cl).to_degrees();
            let az2 = (cu1 * sl).atan2(-su1 * cu2 + cu1 * su2 * cl).to_degrees();
            return Ok(Geodesic {
                distance: b * aa * (sigma - d_sigma),
                azimuth1: az1.rem_euclid(360.0),
                azimuth2: az2.rem_euclid(360.0),
            });
        }
    }
    Err(GeoError::Transform("geodesic did not converge (nearly antipodal points)".into()))
}

/// Ellipsoidal area (m²) of a lon/lat ring (degrees; closing point
/// optional). Always positive.
pub fn polygon_area(ring: &[(f64, f64)]) -> Result<f64, GeoError> {
    if ring.len() < 3 {
        return Ok(0.0);
    }
    let n = ring.len() as f64;
    let lon0 = ring.iter().map(|p| p.0).sum::<f64>() / n;
    let lat0 = ring.iter().map(|p| p.1).sum::<f64>() / n;
    let laea = CrsDef {
        id: "LAEA".into(),
        name: "Local equal-area".into(),
        kind: CrsKind::Projected,
        proj: format!("+proj=laea +lat_0={lat0} +lon_0={lon0} +x_0=0 +y_0=0 +ellps=WGS84 +units=m +no_defs"),
        aliases: Vec::new(),
        area: None,
    };
    let wgs84 = CrsDef {
        id: "EPSG:4326".into(),
        name: "WGS 84".into(),
        kind: CrsKind::Geographic,
        proj: "+proj=longlat +datum=WGS84 +no_defs".into(),
        aliases: Vec::new(),
        area: None,
    };
    let t = Transformer::new(&wgs84, &laea)?;
    // Densify: 16 steps per edge, so long edges follow the surface.
    let mut pts = Vec::with_capacity(ring.len() * 16);
    for k in 0..ring.len() {
        let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
        for s in 0..16 {
            let u = s as f64 / 16.0;
            pts.push(t.transform(a.0 + u * (b.0 - a.0), a.1 + u * (b.1 - a.1))?);
        }
    }
    Ok(planar_area(&pts).abs())
}

/// Signed shoelace area of a planar ring (positive counter-clockwise).
pub fn planar_area(pts: &[(f64, f64)]) -> f64 {
    let n = pts.len();
    if n < 3 {
        return 0.0;
    }
    // Relative to the first vertex: survey-scale coordinates lose digits otherwise.
    let o = pts[0];
    let mut s = 0.0;
    for k in 0..n {
        let (a, b) = (pts[k], pts[(k + 1) % n]);
        s += (a.0 - o.0) * (b.1 - o.1) - (b.0 - o.0) * (a.1 - o.1);
    }
    s / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vincenty_reference_values() {
        // Flinders Peak → Buninyong (Vincenty 1975 / Geoscience Australia):
        // 54 972.271 m, azimuth 306°52'05.37".
        let g = inverse(144.424_867_888_9, -37.951_033_416_7, 143.926_495_527_8, -37.652_821_138_9).unwrap();
        assert!((g.distance - 54_972.271).abs() < 0.001, "{}", g.distance);
        assert!((g.azimuth1 - (306.0 + 52.0 / 60.0 + 5.37 / 3600.0)).abs() < 1e-5, "{}", g.azimuth1);
        // One degree of longitude on the equator: a·π/180.
        let e = inverse(0.0, 0.0, 1.0, 0.0).unwrap();
        assert!((e.distance - WGS84_A * std::f64::consts::PI / 180.0).abs() < 1e-6);
        assert!((e.azimuth1 - 90.0).abs() < 1e-9);
        assert_eq!(inverse(5.0, 5.0, 5.0, 5.0).unwrap().distance, 0.0);
    }

    /// Area between the equator and `lat` per radian of longitude, closed form.
    fn zone(lat: f64) -> f64 {
        let e2 = WGS84_F * (2.0 - WGS84_F);
        let e = e2.sqrt();
        let s = lat.to_radians().sin();
        WGS84_A * WGS84_A * (1.0 - e2) / 2.0 * (s / (1.0 - e2 * s * s) + (1.0 / (2.0 * e)) * ((1.0 + e * s) / (1.0 - e * s)).ln())
    }

    #[test]
    fn equal_area_matches_the_closed_form() {
        // A 0.01° cell near Boca del Río (~1.1 km²).
        let (lon, lat, d) = (-96.14, 19.13, 0.01);
        let expected = (zone(lat + d) - zone(lat)) * d.to_radians();
        let ring = [(lon, lat), (lon + d, lat), (lon + d, lat + d), (lon, lat + d)];
        let a = polygon_area(&ring).unwrap();
        assert!((a - expected).abs() / expected < 1e-6, "{a} vs {expected}");
        assert_eq!(polygon_area(&ring[..2]).unwrap(), 0.0);
    }

    #[test]
    fn planar_area_sign_and_precision() {
        let sq = [(800_000.0, 2_117_000.0), (800_100.0, 2_117_000.0), (800_100.0, 2_117_100.0), (800_000.0, 2_117_100.0)];
        assert!((planar_area(&sq) - 10_000.0).abs() < 1e-9);
        let rev: Vec<_> = sq.iter().rev().copied().collect();
        assert!((planar_area(&rev) + 10_000.0).abs() < 1e-9);
    }
}
