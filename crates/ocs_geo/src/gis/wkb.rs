//! Well-Known Binary geometry (OGC SFA, ISO Z/M codes and EWKB flags), and
//! the GeoPackage geometry blob (`GP` header + WKB).

use super::{fmt_err, Coord, Geometry, GisError};

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self, le: bool) -> Result<[u8; N], GisError> {
        let s = self.b.get(self.at..self.at + N).ok_or_else(|| fmt_err("WKB truncated"))?;
        self.at += N;
        let mut a: [u8; N] = s.try_into().expect("length checked");
        if !le {
            a.reverse();
        }
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, GisError> {
        Ok(self.take::<1>(true)?[0])
    }
    fn u32(&mut self, le: bool) -> Result<u32, GisError> {
        Ok(u32::from_le_bytes(self.take(le)?))
    }
    fn f64(&mut self, le: bool) -> Result<f64, GisError> {
        Ok(f64::from_le_bytes(self.take(le)?))
    }
}

struct Dims {
    z: bool,
    m: bool,
}

fn read_coord(r: &mut Reader, le: bool, d: &Dims) -> Result<Coord, GisError> {
    let x = r.f64(le)?;
    let y = r.f64(le)?;
    let z = if d.z { r.f64(le)? } else { 0.0 };
    if d.m {
        r.f64(le)?;
    }
    Ok([x, y, if z.is_nan() { 0.0 } else { z }])
}

fn read_coords(r: &mut Reader, le: bool, d: &Dims) -> Result<Vec<Coord>, GisError> {
    let n = r.u32(le)? as usize;
    if n > r.b.len() {
        return Err(fmt_err("WKB count larger than the data"));
    }
    (0..n).map(|_| read_coord(r, le, d)).collect()
}

fn read_rings(r: &mut Reader, le: bool, d: &Dims) -> Result<Vec<Vec<Coord>>, GisError> {
    let n = r.u32(le)? as usize;
    if n > r.b.len() {
        return Err(fmt_err("WKB count larger than the data"));
    }
    (0..n).map(|_| read_coords(r, le, d)).collect()
}

fn read_geometry(r: &mut Reader, depth: u32) -> Result<Geometry, GisError> {
    if depth > 32 {
        return Err(fmt_err("WKB nesting too deep"));
    }
    let le = match r.u8()? {
        0 => false,
        1 => true,
        o => return Err(fmt_err(format!("WKB byte order {o}"))),
    };
    let raw = r.u32(le)?;
    // EWKB flags (PostGIS), then ISO 1000/2000/3000 offsets.
    let mut d = Dims {
        z: raw & 0x8000_0000 != 0,
        m: raw & 0x4000_0000 != 0,
    };
    if raw & 0x2000_0000 != 0 {
        r.u32(le)?; // SRID
    }
    let code = raw & 0x0FFF_FFFF;
    let (base, iso) = (code % 1000, code / 1000);
    match iso {
        1 => d.z = true,
        2 => d.m = true,
        3 => {
            d.z = true;
            d.m = true
        }
        _ => {}
    }
    let many = |r: &mut Reader, depth: u32| -> Result<Vec<Geometry>, GisError> {
        let n = r.u32(le)? as usize;
        if n > r.b.len() {
            return Err(fmt_err("WKB count larger than the data"));
        }
        (0..n).map(|_| read_geometry(r, depth + 1)).collect()
    };
    Ok(match base {
        1 => Geometry::Point(read_coord(r, le, &d)?),
        2 => Geometry::LineString(read_coords(r, le, &d)?),
        3 => Geometry::Polygon(read_rings(r, le, &d)?),
        4 => Geometry::MultiPoint(
            many(r, depth)?
                .into_iter()
                .filter_map(|g| match g {
                    Geometry::Point(c) => Some(c),
                    _ => None,
                })
                .collect(),
        ),
        5 => Geometry::MultiLineString(
            many(r, depth)?
                .into_iter()
                .filter_map(|g| match g {
                    Geometry::LineString(c) => Some(c),
                    _ => None,
                })
                .collect(),
        ),
        6 => Geometry::MultiPolygon(
            many(r, depth)?
                .into_iter()
                .filter_map(|g| match g {
                    Geometry::Polygon(c) => Some(c),
                    _ => None,
                })
                .collect(),
        ),
        7 => Geometry::Collection(many(r, depth)?),
        other => return Err(super::GisError::Unsupported(format!("WKB geometry type {other}"))),
    })
}

/// Parses WKB. An empty point (NaN coordinates) is `None`.
pub fn read(bytes: &[u8]) -> Result<Option<Geometry>, GisError> {
    let g = read_geometry(&mut Reader { b: bytes, at: 0 }, 0)?;
    Ok(match g {
        Geometry::Point(c) if c[0].is_nan() || c[1].is_nan() => None,
        g => Some(g),
    })
}

/// A GeoPackage geometry blob: `GP`, version, flags, srs_id, optional
/// envelope, then WKB. Returns the geometry and the blob's srs_id.
pub fn read_gpkg(blob: &[u8]) -> Result<(Option<Geometry>, i32), GisError> {
    if blob.len() < 8 || &blob[0..2] != b"GP" {
        return Err(fmt_err("not a GeoPackage geometry blob"));
    }
    let flags = blob[3];
    let le = flags & 1 == 1;
    let srs = {
        let mut a: [u8; 4] = blob[4..8].try_into().expect("length checked");
        if !le {
            a.reverse();
        }
        i32::from_le_bytes(a)
    };
    let envelope = match (flags >> 1) & 0b111 {
        0 => 0,
        1 => 32,
        2 | 3 => 48,
        4 => 64,
        e => return Err(fmt_err(format!("GeoPackage envelope code {e}"))),
    };
    if flags & 0b1_0000 != 0 {
        return Ok((None, srs)); // empty geometry
    }
    let start = 8 + envelope;
    let wkb = blob.get(start..).ok_or_else(|| fmt_err("GeoPackage blob truncated"))?;
    Ok((read(wkb)?, srs))
}

// ── Writing (tests and the GeoPackage fixtures) ─────────────────────────

fn put_coords(out: &mut Vec<u8>, v: &[Coord]) {
    out.extend((v.len() as u32).to_le_bytes());
    for c in v {
        out.extend(c[0].to_le_bytes());
        out.extend(c[1].to_le_bytes());
        out.extend(c[2].to_le_bytes());
    }
}

/// ISO WKB, little endian, always with Z.
pub fn write(g: &Geometry) -> Vec<u8> {
    let mut out = vec![1u8];
    let code = |base: u32| (base + 1000).to_le_bytes();
    match g {
        Geometry::Point(c) => {
            out.extend(code(1));
            for v in c {
                out.extend(v.to_le_bytes());
            }
        }
        Geometry::LineString(v) => {
            out.extend(code(2));
            put_coords(&mut out, v);
        }
        Geometry::Polygon(rings) => {
            out.extend(code(3));
            out.extend((rings.len() as u32).to_le_bytes());
            for r in rings {
                put_coords(&mut out, r);
            }
        }
        Geometry::MultiPoint(v) => {
            out.extend(code(4));
            out.extend((v.len() as u32).to_le_bytes());
            for c in v {
                out.extend(write(&Geometry::Point(*c)));
            }
        }
        Geometry::MultiLineString(v) => {
            out.extend(code(5));
            out.extend((v.len() as u32).to_le_bytes());
            for l in v {
                out.extend(write(&Geometry::LineString(l.clone())));
            }
        }
        Geometry::MultiPolygon(v) => {
            out.extend(code(6));
            out.extend((v.len() as u32).to_le_bytes());
            for p in v {
                out.extend(write(&Geometry::Polygon(p.clone())));
            }
        }
        Geometry::Collection(v) => {
            out.extend(code(7));
            out.extend((v.len() as u32).to_le_bytes());
            for p in v {
                out.extend(write(p));
            }
        }
    }
    out
}

/// A GeoPackage blob (no envelope) for `g` in `srs_id`.
pub fn write_gpkg(g: &Geometry, srs_id: i32) -> Vec<u8> {
    let mut out = vec![b'G', b'P', 0, 1];
    out.extend(srs_id.to_le_bytes());
    out.extend(write(g));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_endian_2d_point_from_the_spec() {
        // POINT(1 2), XDR.
        let mut b = vec![0u8, 0, 0, 0, 1];
        b.extend(1f64.to_be_bytes());
        b.extend(2f64.to_be_bytes());
        assert_eq!(read(&b).unwrap(), Some(Geometry::Point([1.0, 2.0, 0.0])));
    }

    #[test]
    fn ewkb_with_srid_and_z() {
        // SRID=32614;POINT Z(800000 2117000 3), NDR.
        let mut b = vec![1u8];
        b.extend((1u32 | 0x8000_0000 | 0x2000_0000).to_le_bytes());
        b.extend(32614u32.to_le_bytes());
        for v in [800_000f64, 2_117_000.0, 3.0] {
            b.extend(v.to_le_bytes());
        }
        assert_eq!(read(&b).unwrap(), Some(Geometry::Point([800_000.0, 2_117_000.0, 3.0])));
    }

    #[test]
    fn round_trip_all_types_and_gpkg_blob() {
        let ring = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 0.0, 0.0]];
        let geoms = [
            Geometry::Point([1.0, 2.0, 3.0]),
            Geometry::LineString(vec![[0.0, 0.0, 1.0], [5.0, 5.0, 2.0]]),
            Geometry::Polygon(vec![ring.clone()]),
            Geometry::MultiPoint(vec![[1.0, 1.0, 0.0], [2.0, 2.0, 0.0]]),
            Geometry::MultiLineString(vec![vec![[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]]]),
            Geometry::MultiPolygon(vec![vec![ring.clone()], vec![ring]]),
            Geometry::Collection(vec![Geometry::Point([9.0, 9.0, 0.0])]),
        ];
        for g in geoms {
            assert_eq!(read(&write(&g)).unwrap().as_ref(), Some(&g));
            let (back, srs) = read_gpkg(&write_gpkg(&g, 4326)).unwrap();
            assert_eq!((back.as_ref(), srs), (Some(&g), 4326));
        }
        assert!(read(&[1, 1, 0]).is_err(), "truncated");
        assert!(read_gpkg(b"XX").is_err());
    }
}
