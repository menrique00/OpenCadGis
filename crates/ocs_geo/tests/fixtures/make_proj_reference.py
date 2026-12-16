"""Regenerates proj_reference.csv: reference coordinates computed by PROJ
(through pyproj) for the validation tests in tests/validation_crs.rs.

    python crates/ocs_geo/tests/fixtures/make_proj_reference.py

Every row is a WGS 84 longitude/latitude and the coordinates PROJ gives for
it in one CRS, using the *same* PROJ.4 definition as ocs_geo's catalogue, so
the test measures the implementation (proj4rs) against PROJ and not datum
choices. Points are spread over each system's area of use (from the EPSG
database when the id is an EPSG code), and over all 120 UTM zones.
"""
import csv
import json
import os

import pyproj
from pyproj import CRS, Transformer

HERE = os.path.dirname(os.path.abspath(__file__))
CATALOG = os.path.join(HERE, "..", "..", "src", "crs", "catalog.json")
OUT = os.path.join(HERE, "proj_reference.csv")
WGS84 = "+proj=longlat +datum=WGS84 +no_defs"


def area(crs_id):
    if not crs_id.startswith("EPSG:"):
        return None
    try:
        a = CRS.from_epsg(int(crs_id[5:])).area_of_use
    except Exception:
        return None
    return a and (a.west, a.south, a.east, a.north)


def samples(bounds):
    w, s, e, n = bounds
    if e < w:  # crosses the antimeridian
        e += 360
    pts = []
    for fx, fy in [(0.5, 0.5), (0.2, 0.2), (0.8, 0.2), (0.2, 0.8), (0.8, 0.8)]:
        lon = w + (e - w) * fx
        lat = s + (n - s) * fy
        if lon > 180:
            lon -= 360
        lat = max(min(lat, 84.0), -80.0)
        pts.append((round(lon, 6), round(lat, 6)))
    return pts


rows = []
catalog = json.load(open(CATALOG, encoding="utf-8"))["crs"]
for c in catalog:
    if c["kind"] != "projected":
        continue
    b = area(c["id"])
    if not b:
        continue
    if c["id"] == "EPSG:3857":
        b = (-180, -85, 180, 85)
    t = Transformer.from_crs(WGS84, c["proj"], always_xy=True)
    for lon, lat in samples(b):
        x, y = t.transform(lon, lat)
        if abs(x) < 1e15 and abs(y) < 1e15:
            rows.append((c["id"], lon, lat, x, y))

for zone in range(1, 61):
    cm = -183 + 6 * zone
    for south in (False, True):
        proj = f"+proj=utm +zone={zone}{' +south' if south else ''} +datum=WGS84 +units=m +no_defs"
        epsg = (32700 if south else 32600) + zone
        t = Transformer.from_crs(WGS84, proj, always_xy=True)
        lats = [-0.5, -10, -45, -79.5] if south else [0.5, 10, 45, 83.5]
        for lat in lats:
            for dlon in (-2.9, 0.0, 2.9):
                lon = round(cm + dlon, 6)
                x, y = t.transform(lon, lat)
                rows.append((f"EPSG:{epsg}", lon, lat, x, y))

with open(OUT, "w", newline="", encoding="utf-8") as f:
    f.write(f"# PROJ {pyproj.proj_version_str} via pyproj {pyproj.__version__}; regenerate with make_proj_reference.py\n")
    w = csv.writer(f)
    w.writerow(["crs", "lon", "lat", "x", "y"])
    for r in rows:
        w.writerow([r[0], r[1], r[2], f"{r[3]:.6f}", f"{r[4]:.6f}"])
print(len(rows), "rows ->", OUT)
