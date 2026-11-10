//! Georeferencing: the planar similarity (translation, rotation, uniform
//! scale) that carries drawing coordinates onto real coordinates.
//!
//! * [`Similarity::from_two_points`] — two control points, exact (or rigid,
//!   scale fixed to 1, best fit).
//! * [`Similarity::fit`] — any number of control points, least squares.
//! * [`reprojection_similarity`] — the similarity that best approximates a
//!   CRS → CRS transformation over an area, with its measured residual, so a
//!   whole drawing can be moved into another CRS with the drawing's own
//!   move / rotate / scale operations — and refused when the error is too
//!   large for that to be honest.
//!
//! A similarity is `p' = s·R(θ)·p + t`.
//!
//! * [`Affine`] / [`reprojection_affine`] — the general 6-parameter affine
//!   map, for things that can carry one (a raster image has independent
//!   u / v pixel vectors): it also absorbs a CRS change that scales north
//!   and east differently, such as Web Mercator → UTM (≈ 0.6 % at 19°N).

use crate::crs::Transformer;
use crate::tiles::Extent;
use crate::GeoError;

/// A control point: drawing position and its real position.
pub type ControlPair = ((f64, f64), (f64, f64));

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Similarity {
    pub scale: f64,
    /// Counter-clockwise, radians.
    pub rotation: f64,
    pub tx: f64,
    pub ty: f64,
}

/// A fitted similarity and how well it fits its control points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub similarity: Similarity,
    /// Largest distance between a transformed control point and its target.
    pub max_residual: f64,
    /// Root mean square of those distances.
    pub rms_residual: f64,
}

impl Similarity {
    pub const IDENTITY: Similarity = Similarity {
        scale: 1.0,
        rotation: 0.0,
        tx: 0.0,
        ty: 0.0,
    };

    pub fn apply(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let (s, c) = self.rotation.sin_cos();
        (
            self.scale * (c * x - s * y) + self.tx,
            self.scale * (s * x + c * y) + self.ty,
        )
    }

    pub fn inverse(&self) -> Similarity {
        let scale = 1.0 / self.scale;
        let rotation = -self.rotation;
        let (s, c) = rotation.sin_cos();
        Similarity {
            scale,
            rotation,
            tx: -scale * (c * self.tx - s * self.ty),
            ty: -scale * (s * self.tx + c * self.ty),
        }
    }

    pub fn rotation_degrees(&self) -> f64 {
        self.rotation.to_degrees()
    }

    /// The similarity carrying `src[0]` onto `dst[0]` and `src[1]` onto
    /// `dst[1]`. With `rigid`, the scale is fixed to 1: rotation from the two
    /// directions, translation so the midpoints coincide (both points then
    /// miss by half the length difference).
    pub fn from_two_points(src: [(f64, f64); 2], dst: [(f64, f64); 2], rigid: bool) -> Result<Fit, GeoError> {
        let (dsx, dsy) = (src[1].0 - src[0].0, src[1].1 - src[0].1);
        let (ddx, ddy) = (dst[1].0 - dst[0].0, dst[1].1 - dst[0].1);
        let ls = dsx.hypot(dsy);
        let ld = ddx.hypot(ddy);
        if !(ls > 1e-12 && ld > 1e-12) || ![dsx, dsy, ddx, ddy].iter().all(|v| v.is_finite()) {
            return Err(GeoError::InvalidCoordinate {
                x: dsx,
                y: dsy,
                reason: "the two control points must be distinct",
            });
        }
        let rotation = ddy.atan2(ddx) - dsy.atan2(dsx);
        let scale = if rigid { 1.0 } else { ld / ls };
        let mut sim = Similarity {
            scale,
            rotation,
            tx: 0.0,
            ty: 0.0,
        };
        let mid_s = ((src[0].0 + src[1].0) / 2.0, (src[0].1 + src[1].1) / 2.0);
        let mid_d = ((dst[0].0 + dst[1].0) / 2.0, (dst[0].1 + dst[1].1) / 2.0);
        let m = sim.apply(mid_s);
        sim.tx = mid_d.0 - m.0;
        sim.ty = mid_d.1 - m.1;
        Ok(fit_report(sim, &src, &dst))
    }

    /// Least-squares similarity over `pairs` (source, target); at least two.
    pub fn fit(pairs: &[ControlPair]) -> Result<Fit, GeoError> {
        let n = pairs.len() as f64;
        if pairs.len() < 2 {
            return Err(GeoError::InvalidCoordinate {
                x: n,
                y: 0.0,
                reason: "at least two control points are needed",
            });
        }
        let (mut sx, mut sy, mut dx, mut dy) = (0.0, 0.0, 0.0, 0.0);
        for ((x, y), (u, v)) in pairs {
            sx += x;
            sy += y;
            dx += u;
            dy += v;
        }
        let (sx, sy, dx, dy) = (sx / n, sy / n, dx / n, dy / n);
        // Centred sums for a = s·cosθ, b = s·sinθ.
        let (mut num_a, mut num_b, mut den) = (0.0, 0.0, 0.0);
        for ((x, y), (u, v)) in pairs {
            let (x, y, u, v) = (x - sx, y - sy, u - dx, v - dy);
            num_a += x * u + y * v;
            num_b += x * v - y * u;
            den += x * x + y * y;
        }
        if den <= 1e-24 {
            return Err(GeoError::InvalidCoordinate {
                x: sx,
                y: sy,
                reason: "the control points must not all coincide",
            });
        }
        let (a, b) = (num_a / den, num_b / den);
        let sim = Similarity {
            scale: a.hypot(b),
            rotation: b.atan2(a),
            tx: dx - (a * sx - b * sy),
            ty: dy - (b * sx + a * sy),
        };
        let (src, dst): (Vec<_>, Vec<_>) = pairs.iter().copied().unzip();
        Ok(fit_report(sim, &src, &dst))
    }
}

fn fit_report(sim: Similarity, src: &[(f64, f64)], dst: &[(f64, f64)]) -> Fit {
    let mut max: f64 = 0.0;
    let mut sum = 0.0;
    for (s, d) in src.iter().zip(dst) {
        let p = sim.apply(*s);
        let e = (p.0 - d.0).hypot(p.1 - d.1);
        max = max.max(e);
        sum += e * e;
    }
    Fit {
        similarity: sim,
        max_residual: max,
        rms_residual: (sum / src.len().max(1) as f64).sqrt(),
    }
}

/// `samples × samples` points over `area` (with `offset` cells inside the
/// edges) and their images under `transformer`.
fn sample_pairs(transformer: &Transformer, area: &Extent, k: usize, offset: f64) -> Result<Vec<ControlPair>, GeoError> {
    let mut pts = Vec::with_capacity(k * k);
    for j in 0..k {
        for i in 0..k {
            let fx = (i as f64 + offset) / (k as f64 - 1.0 + 2.0 * offset);
            let fy = (j as f64 + offset) / (k as f64 - 1.0 + 2.0 * offset);
            pts.push((area.xmin + fx * area.width(), area.ymin + fy * area.height()));
        }
    }
    pts.into_iter()
        .map(|p| transformer.transform(p.0, p.1).map(|q| (p, q)))
        .collect()
}

/// The similarity best approximating `transformer` over `area` (sampled on
/// a `samples × samples` grid), with the residual measured on a finer,
/// offset grid. Over a construction site the residual is millimetres; over
/// a whole UTM zone it is metres — the caller decides what is acceptable.
pub fn reprojection_similarity(transformer: &Transformer, area: &Extent, samples: usize) -> Result<Fit, GeoError> {
    let n = samples.max(2);
    let fit = Similarity::fit(&sample_pairs(transformer, area, n, 0.0)?)?;
    // Check on other points than the fitted ones (cell centres).
    let (src, dst): (Vec<_>, Vec<_>) = sample_pairs(transformer, area, n * 2, 0.5)?.into_iter().unzip();
    let verified = fit_report(fit.similarity, &src, &dst);
    Ok(Fit {
        similarity: fit.similarity,
        max_residual: verified.max_residual.max(fit.max_residual),
        rms_residual: verified.rms_residual,
    })
}

/// `x' = a·x + b·y + c`, `y' = d·x + e·y + f`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Affine {
    pub fn apply(&self, (x, y): (f64, f64)) -> (f64, f64) {
        (self.a * x + self.b * y + self.c, self.d * x + self.e * y + self.f)
    }

    /// The linear part only (directions and lengths, no translation).
    pub fn apply_vector(&self, (x, y): (f64, f64)) -> (f64, f64) {
        (self.a * x + self.b * y, self.d * x + self.e * y)
    }

    /// Least squares over `pairs` (source, target); at least three points
    /// not on one line.
    pub fn fit(pairs: &[ControlPair]) -> Result<AffineFit, GeoError> {
        let n = pairs.len() as f64;
        let bad = |reason| GeoError::InvalidCoordinate { x: n, y: 0.0, reason };
        if pairs.len() < 3 {
            return Err(bad("at least three control points are needed"));
        }
        let mean = |f: &dyn Fn(&ControlPair) -> f64| pairs.iter().map(f).sum::<f64>() / n;
        let (sx, sy) = (mean(&|p| p.0 .0), mean(&|p| p.0 .1));
        let (dx, dy) = (mean(&|p| p.1 .0), mean(&|p| p.1 .1));
        let (mut xx, mut xy, mut yy, mut xu, mut yu, mut xv, mut yv) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for ((x, y), (u, v)) in pairs {
            let (x, y, u, v) = (x - sx, y - sy, u - dx, v - dy);
            xx += x * x;
            xy += x * y;
            yy += y * y;
            xu += x * u;
            yu += y * u;
            xv += x * v;
            yv += y * v;
        }
        let det = xx * yy - xy * xy;
        if det.abs() <= 1e-24 * (xx * yy).max(1e-300) {
            return Err(bad("the control points must not lie on one line"));
        }
        let (a, b) = ((xu * yy - yu * xy) / det, (yu * xx - xu * xy) / det);
        let (d, e) = ((xv * yy - yv * xy) / det, (yv * xx - xv * xy) / det);
        let affine = Affine {
            a,
            b,
            c: dx - (a * sx + b * sy),
            d,
            e,
            f: dy - (d * sx + e * sy),
        };
        Ok(affine.report(pairs))
    }

    fn report(self, pairs: &[ControlPair]) -> AffineFit {
        let (mut max, mut sum): (f64, f64) = (0.0, 0.0);
        for (s, d) in pairs {
            let p = self.apply(*s);
            let e = (p.0 - d.0).hypot(p.1 - d.1);
            max = max.max(e);
            sum += e * e;
        }
        AffineFit {
            affine: self,
            max_residual: max,
            rms_residual: (sum / pairs.len().max(1) as f64).sqrt(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AffineFit {
    pub affine: Affine,
    pub max_residual: f64,
    pub rms_residual: f64,
}

/// The affine map best approximating `transformer` over `area`, with the
/// residual measured on other points than the fitted ones.
pub fn reprojection_affine(transformer: &Transformer, area: &Extent, samples: usize) -> Result<AffineFit, GeoError> {
    let n = samples.max(2);
    let fit = Affine::fit(&sample_pairs(transformer, area, n, 0.0)?)?;
    let check = fit.affine.report(&sample_pairs(transformer, area, n * 2, 0.5)?);
    Ok(AffineFit {
        affine: fit.affine,
        max_residual: check.max_residual.max(fit.max_residual),
        rms_residual: check.rms_residual,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crs::CrsCatalog;

    fn close(a: (f64, f64), b: (f64, f64), tol: f64) -> bool {
        (a.0 - b.0).abs() <= tol && (a.1 - b.1).abs() <= tol
    }

    #[test]
    fn two_points_free_and_rigid() {
        // A local site grid: (0,0)→(800 000, 2 117 000) and (100,0)→ a point
        // 100 m away at 30°.
        let a = (800_000.0, 2_117_000.0);
        let r = 30f64.to_radians();
        let b = (a.0 + 100.0 * r.cos(), a.1 + 100.0 * r.sin());
        let fit = Similarity::from_two_points([(0.0, 0.0), (100.0, 0.0)], [a, b], false).unwrap();
        assert!((fit.similarity.scale - 1.0).abs() < 1e-12);
        assert!((fit.similarity.rotation_degrees() - 30.0).abs() < 1e-9);
        assert!(fit.max_residual < 1e-6);
        assert!(close(fit.similarity.apply((0.0, 0.0)), a, 1e-6));
        assert!(close(fit.similarity.apply((50.0, 0.0)), ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0), 1e-6));

        // Drawing in millimetres: free fit finds scale 0.001.
        let mm = Similarity::from_two_points([(0.0, 0.0), (100_000.0, 0.0)], [a, b], false).unwrap();
        assert!((mm.similarity.scale - 0.001).abs() < 1e-12);

        // Rigid: scale 1, the 0.1 m length mismatch is split between points.
        let b2 = (a.0 + 100.1 * r.cos(), a.1 + 100.1 * r.sin());
        let rigid = Similarity::from_two_points([(0.0, 0.0), (100.0, 0.0)], [a, b2], true).unwrap();
        assert_eq!(rigid.similarity.scale, 1.0);
        assert!((rigid.max_residual - 0.05).abs() < 1e-6, "{}", rigid.max_residual);

        assert!(Similarity::from_two_points([(1.0, 1.0), (1.0, 1.0)], [a, b], false).is_err());
    }

    #[test]
    fn least_squares_and_inverse() {
        let truth = Similarity {
            scale: 0.9996,
            rotation: (-1.2f64).to_radians(),
            tx: 500_000.0,
            ty: 2_000_000.0,
        };
        let src = [(0.0, 0.0), (1000.0, 0.0), (0.0, 1000.0), (700.0, 900.0), (-300.0, 400.0)];
        let pairs: Vec<_> = src.iter().map(|p| (*p, truth.apply(*p))).collect();
        let fit = Similarity::fit(&pairs).unwrap();
        assert!((fit.similarity.scale - truth.scale).abs() < 1e-12);
        assert!((fit.similarity.rotation - truth.rotation).abs() < 1e-12);
        assert!(fit.max_residual < 1e-6);
        let inv = fit.similarity.inverse();
        for p in src {
            assert!(close(inv.apply(fit.similarity.apply(p)), p, 1e-6));
        }
        assert!(Similarity::fit(&pairs[..1]).is_err());
    }

    #[test]
    fn reprojecting_a_site_between_utm_zones_is_a_similarity_to_millimetres() {
        // A 1 km site on the 14N / 15N boundary near Boca del Río.
        let cat = CrsCatalog::builtin();
        let t = Transformer::from_ids(&cat, "EPSG:32614", "EPSG:32615").unwrap();
        let site = Extent::new(800_000.0, 2_117_000.0, 801_000.0, 2_118_000.0);
        let fit = reprojection_similarity(&t, &site, 5).unwrap();
        assert!(fit.max_residual < 0.005, "site: {} m", fit.max_residual);
        // Rotation is the change of grid convergence between the zones (~2°).
        assert!((fit.similarity.rotation_degrees().abs() - 1.95).abs() < 0.3, "{}", fit.similarity.rotation_degrees());
        // The same over 100 km is no longer a similarity: metres of error.
        let region = Extent::new(750_000.0, 2_070_000.0, 850_000.0, 2_170_000.0);
        let big = reprojection_similarity(&t, &region, 5).unwrap();
        assert!(big.max_residual > 1.0, "region: {} m", big.max_residual);
    }

    #[test]
    fn affine_fit_and_web_mercator_anisotropy() {
        let truth = Affine { a: 0.94, b: 0.01, c: 1.0e6, d: -0.02, e: 0.95, f: -9.0e6 };
        let src = [(0.0, 0.0), (500.0, 0.0), (0.0, 400.0), (300.0, 250.0)];
        let pairs: Vec<_> = src.iter().map(|p| (*p, truth.apply(*p))).collect();
        let fit = Affine::fit(&pairs).unwrap();
        assert!(fit.max_residual < 1e-6);
        assert!((fit.affine.a - 0.94).abs() < 1e-12 && (fit.affine.f + 9.0e6).abs() < 1e-6);
        assert!(Affine::fit(&pairs[..2]).is_err());
        let line = [((0.0, 0.0), (0.0, 0.0)), ((1.0, 1.0), (1.0, 1.0)), ((2.0, 2.0), (2.0, 2.0))];
        assert!(Affine::fit(&line).is_err(), "collinear");

        // A 600 m Web Mercator image near Boca del Río into UTM 14N: a
        // similarity misses by about a metre (EPSG:3857 is not conformal on
        // the ellipsoid), the affine map by millimetres.
        let cat = CrsCatalog::builtin();
        let t = Transformer::from_ids(&cat, "EPSG:3857", "EPSG:32614").unwrap();
        let img = Extent::new(-10_702_712.7, 2_170_200.0, -10_702_101.2, 2_170_658.7);
        let sim = reprojection_similarity(&t, &img, 6).unwrap();
        let aff = reprojection_affine(&t, &img, 6).unwrap();
        assert!(sim.max_residual > 0.5, "similarity {}", sim.max_residual);
        assert!(aff.max_residual < 0.01, "affine {}", aff.max_residual);
    }
}
