#!/usr/bin/env python3
"""Build data/ne_map.bin from Natural Earth 50m GeoJSON (public domain).

Input files (download from https://github.com/nvkelso/natural-earth-vector/tree/master/geojson):
  ne_50m_coastline.geojson
  ne_50m_lakes.geojson
  ne_50m_admin_0_boundary_lines_land.geojson
  ne_50m_admin_1_states_provinces_lines.geojson
  ne_50m_populated_places_simple.geojson

Output: compact binary with delta-encoded polylines (0.001 degree units) and a
filtered city list.  Embedded into the binary with include_bytes!.

Usage: python3 scripts/gen_map.py <geojson-dir> data/ne_map.bin
"""

import json
import math
import os
import stat
import sys

QUANT = 1000.0  # 0.001 degree ~ 100 m


def simplify(points, tol):
    """Douglas-Peucker, iterative, on (lon, lat) tuples."""
    if len(points) < 3 or tol <= 0:
        return points
    keep = [False] * len(points)
    keep[0] = keep[-1] = True
    stack = [(0, len(points) - 1)]
    while stack:
        a, b = stack.pop()
        if b <= a + 1:
            continue
        x1, y1 = points[a]
        x2, y2 = points[b]
        dx, dy = x2 - x1, y2 - y1
        den = math.hypot(dx, dy)
        best, idx = -1.0, -1
        for i in range(a + 1, b):
            px, py = points[i]
            if den == 0:
                d = math.hypot(px - x1, py - y1)
            else:
                d = abs(dy * px - dx * py + x2 * y1 - y2 * x1) / den
            if d > best:
                best, idx = d, i
        if best > tol:
            keep[idx] = True
            stack.append((a, idx))
            stack.append((idx, b))
    return [p for p, k in zip(points, keep) if k]


def quant(pts):
    out = []
    for lon, lat in pts:
        q = (int(round(lon * QUANT)), int(round(lat * QUANT)))
        if not out or out[-1] != q:
            out.append(q)
    return out


def read_lines(path, tol, filt=None):
    d = json.load(open(path))
    out = []
    for f in d["features"]:
        if filt and not filt(f["properties"]):
            continue
        g = f["geometry"]
        if not g:
            continue
        t = g["type"]
        if t == "LineString":
            lines = [g["coordinates"]]
        elif t == "MultiLineString":
            lines = g["coordinates"]
        else:
            continue
        for line in lines:
            q = quant(simplify([(p[0], p[1]) for p in line], tol))
            if len(q) >= 2:
                out.append(q)
    return out


def read_polygons(path, tol):
    d = json.load(open(path))
    out = []  # list of features, each a list of rings (list of points)
    for f in d["features"]:
        g = f["geometry"]
        if not g:
            continue
        if g["type"] == "Polygon":
            polys = [g["coordinates"]]
        elif g["type"] == "MultiPolygon":
            polys = g["coordinates"]
        else:
            continue
        for poly in polys:
            rings = []
            for ring in poly:
                q = quant(simplify([(p[0], p[1]) for p in ring], tol))
                if len(q) >= 4:
                    rings.append(q)
            if rings:
                out.append(rings)
    return out


def read_cities(path):
    d = json.load(open(path))
    rows = []
    for f in d["features"]:
        p = f["properties"]
        pop = p.get("pop_max") or 0
        name = p.get("nameascii") or p.get("name") or ""
        name = "".join(ch for ch in name if 32 <= ord(ch) < 127).strip()
        if not name:
            continue
        cap = int(p.get("adm0cap") or 0)
        if pop < 200_000 and not cap:
            continue
        lon, lat = f["geometry"]["coordinates"][:2]
        tier = 1 if (cap or pop >= 1_500_000) else (2 if pop >= 400_000 else 3)
        rows.append((pop, name, lon, lat, tier))
    rows.sort(key=lambda r: -r[0])
    rows = rows[:800]
    rows.sort(key=lambda r: r[1])
    return rows


class Writer:
    def __init__(self):
        self.b = bytearray()

    def u8(self, v):
        self.b.append(v & 0xFF)

    def u32(self, v):
        self.b += int(v).to_bytes(4, "little", signed=False)

    def varint(self, v):
        v = int(v)
        while True:
            byte = v & 0x7F
            v >>= 7
            if v:
                self.b.append(byte | 0x80)
            else:
                self.b.append(byte)
                return

    def sint(self, v):
        self.varint((v << 1) ^ (v >> 63) if v < 0 else (v << 1))

    def polyline(self, pts):
        self.u32(len(pts))
        lon, lat = pts[0]
        self.sint(lon)
        self.sint(lat)
        plon, plat = lon, lat
        for lon, lat in pts[1:]:
            self.sint(lon - plon)
            self.sint(lat - plat)
            plon, plat = lon, lat

    def polylines(self, lines):
        self.u32(len(lines))
        for ln in lines:
            self.polyline(ln)

    def polygons(self, polys):
        self.u32(len(polys))
        for rings in polys:
            self.u8(len(rings))
            for ring in rings:
                self.polyline(ring)


def main():
    src, dst = sys.argv[1], sys.argv[2]
    j = lambda n: os.path.join(src, n)
    coast = read_lines(j("ne_50m_coastline.geojson"), 0.004)
    lakes = read_polygons(j("ne_50m_lakes.geojson"), 0.003)
    borders = read_lines(j("ne_50m_admin_0_boundary_lines_land.geojson"), 0.004)
    admin1 = read_lines(
        j("ne_50m_admin_1_states_provinces_lines.geojson"),
        0.006,
        filt=lambda p: (p.get("ADM0_A3") or "") in ("USA", "CAN", "MEX"),
    )
    cities = read_cities(j("ne_50m_populated_places_simple.geojson"))
    w = Writer()
    w.b += b"NEMAP1"
    w.polylines(coast)
    w.polygons(lakes)
    w.polylines(borders)
    w.polylines(admin1)
    w.u32(len(cities))
    for pop, name, lon, lat, tier in cities:
        raw = name.encode("ascii")
        w.u8(len(raw))
        w.b += raw
        w.u8(tier)
        w.varint(pop)
        w.sint(int(round(lon * QUANT)))
        w.sint(int(round(lat * QUANT)))
    os.makedirs(os.path.dirname(dst) or ".", exist_ok=True)
    open(dst, "wb").write(w.b)
    npts = lambda ls: sum(len(x) for x in ls)
    print(f"coast lines={len(coast)} pts={npts(coast)}")
    print(f"lakes polys={len(lakes)} pts={npts([r for p in lakes for r in p])}")
    print(f"borders lines={len(borders)} pts={npts(borders)}")
    print(f"admin1 lines={len(admin1)} pts={npts(admin1)} (USA/CAN/MEX)")
    print(f"cities={len(cities)}")
    print(f"wrote {dst}: {len(w.b)} bytes")


if __name__ == "__main__":
    main()
