#!/usr/bin/env python3
"""Build data/roads.bin from Natural Earth 1:10m roads (public domain).

Source:
  https://raw.githubusercontent.com/nvkelso/natural-earth-vector/master/geojson/ne_10m_roads.geojson
  Natural Earth 1:10m Cultural Vectors, Roads. Public domain, no permission
  needed; credit "Made with Natural Earth" is optional.

The file keeps the road class and the Natural Earth `min_zoom` value for each
line. The radar underlay shows lines whose `min_zoom` fits the current radar
zoom, so main highways appear first and denser roads appear as you zoom in.
Ferry routes and tracks are dropped.

Output format: 8-byte magic `NEROADS1`, then a zlib-compressed body:
  u32 line count
  per line: u8 min_zoom_tenths, u8 kind (1 = major highway, 2 = other road),
            u32 point count, then delta-encoded (0.001 degree) lon/lat as
            zigzag varints. The first point is absolute, later points are
            relative to the previous point.

Usage: python3 scripts/gen_roads.py <ne_10m_roads.geojson> data/roads.bin
"""

import json
import math
import os
import sys
import zlib

QUANT = 1000.0  # 0.001 degree
SIMPLIFY_TOL = 0.012  # degrees, about 1 km; keeps highway shape at radar zooms
MAGIC = b"NEROADS1"


def simplify(points, tol):
    """Iterative Douglas-Peucker on (lon, lat) tuples."""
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


def varint(out, v):
    v = int(v)
    while True:
        b = v & 0x7F
        v >>= 7
        if v:
            out.append(b | 0x80)
        else:
            out.append(b)
            return


def sint(v):
    v = int(v)
    return (v << 1) if v >= 0 else ((-v << 1) - 1)


def lines_of(geom):
    if not geom:
        return []
    if geom["type"] == "LineString":
        return [geom["coordinates"]]
    if geom["type"] == "MultiLineString":
        return geom["coordinates"]
    return []


def build(src):
    data = json.load(open(src, encoding="utf-8"))
    lines = bytearray()
    count = 0
    points = 0
    for feature in data["features"]:
        props = feature["properties"]
        kind_name = props.get("type") or ""
        if kind_name in ("Ferry Route", "Ferry, seasonal", "Track"):
            continue
        try:
            min_zoom = float(props.get("min_zoom") or 7.6)
        except (TypeError, ValueError):
            min_zoom = 7.6
        min_zoom_tenths = max(0, min(255, int(round(min_zoom * 10))))
        major = (
            props.get("expressway") == 1
            or kind_name in ("Major Highway", "Beltway", "Bypass")
            or (props.get("scalerank") or 9) <= 4
        )
        kind = 1 if major else 2
        for line in lines_of(feature["geometry"]):
            pts = simplify([(p[0], p[1]) for p in line], SIMPLIFY_TOL)
            q = []
            for lon, lat in pts:
                t = (int(round(lon * QUANT)), int(round(lat * QUANT)))
                if not q or q[-1] != t:
                    q.append(t)
            if len(q) < 2:
                continue
            lines.append(min_zoom_tenths)
            lines.append(kind)
            lines += len(q).to_bytes(4, "little")
            plon, plat = q[0]
            varint(lines, sint(plon))
            varint(lines, sint(plat))
            for lon, lat in q[1:]:
                varint(lines, sint(lon - plon))
                varint(lines, sint(lat - plat))
                plon, plat = lon, lat
            count += 1
            points += len(q)
    body = bytearray(count.to_bytes(4, "little")) + lines
    return bytes(body), count, points


def main():
    if len(sys.argv) != 3:
        print(__doc__.strip().splitlines()[-1], file=sys.stderr)
        sys.exit(2)
    src, dst = sys.argv[1], sys.argv[2]
    body, count, points = build(src)
    packed = MAGIC + zlib.compress(body, 9)
    os.makedirs(os.path.dirname(dst) or ".", exist_ok=True)
    with open(dst, "wb") as f:
        f.write(packed)
    print(f"roads lines={count} pts={points} body={len(body)} packed={len(packed)} -> {dst}")


if __name__ == "__main__":
    main()
