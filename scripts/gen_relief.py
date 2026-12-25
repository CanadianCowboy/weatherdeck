#!/usr/bin/env python3
"""Build data/relief.bin from NOAA NCEI ETOPO 2022 elevation data (CC0 1.0).

Source:
  NOAA National Centers for Environmental Information. 2022: ETOPO 2022
  15 Arc-Second Global Relief Model. NOAA National Centers for Environmental
  Information. doi:10.25921/fd45-gt74. CC0 1.0 Universal (public domain).
  Not to be used for navigation.

The two grids are subsets of the ETOPO_2022_v1_15s dataset served by NOAA
ERDDAP at coastwatch.pfeg.noaa.gov:
  global 0.5 degree: z[( -90):120:(90)][(-180):120:(180)]   (720 x 360)
  North America 0.1 degree: z[(15):24:(75)][(-170):24:(-50)] (1201 x 601)
The 0.1 degree grid covers Canada, the United States and Mexico; the 0.5
degree grid covers the rest of the world. Heights are metres above sea level,
quantized to 20 m and clamped to -400..9000 m.

Output format: 8-byte magic `NERELIEF`, then u8 grid count. Each grid:
  f32 lon0, f32 lat0, f32 lon_step, f32 lat_step (centres of first column/row)
  u16 cols, u16 rows, u16 quantum_m, u32 compressed_len
  zlib-compressed row-major i16 little-endian heights in quantum units,
  row 0 = southernmost latitude, column 0 = westernmost longitude.
Fine grids are written first so the renderer can pick them before coarse ones.

Usage: python3 scripts/gen_relief.py data/relief.bin
       python3 scripts/gen_relief.py data/relief.bin --global-csv FILE --na-csv FILE
"""

import csv
import os
import struct
import sys
import tempfile
import urllib.request
import zlib

MAGIC = b"NERELIEF"
QUANTUM_M = 20
CLAMP_LO, CLAMP_HI = -400, 9000
BASE = "https://coastwatch.pfeg.noaa.gov/erddap/griddap/ETOPO_2022_v1_15s.csv?z"
GLOBAL_URL = BASE + "%5B(-90):120:(90)%5D%5B(-180):120:(180)%5D"
NA_URL = BASE + "%5B(15):24:(75)%5D%5B(-170):24:(-50)%5D"


def load_csv(path, want_cols, want_rows):
    """Read ERDDAP CSV rows (lat, lon, z) into a south-to-north grid."""
    rows = []
    cur_lat = None
    row = []
    with open(path, newline="", encoding="utf-8") as f:
        r = csv.reader(f)
        next(r)
        next(r)
        for lat_s, _lon_s, z_s in r:
            lat = float(lat_s)
            if cur_lat is None:
                cur_lat = lat
            if lat != cur_lat:
                rows.append(row)
                row = []
                cur_lat = lat
            row.append(float(z_s))
        if row:
            rows.append(row)
    if len(rows) != want_rows or any(len(x) != want_cols for x in rows):
        raise SystemExit(
            f"{path}: grid is {len(rows)}x{len(rows[0]) if rows else 0}, expected {want_rows}x{want_cols}"
        )
    return rows


def pack_grid(rows, cols, quantum_m):
    vals = []
    for row in rows:
        for v in row:
            q = int(round(max(CLAMP_LO, min(CLAMP_HI, v)) / quantum_m))
            vals.append(q)
    raw = struct.pack("<%dh" % len(vals), *vals)
    return zlib.compress(raw, 9)


def grid_header(lon0, lat0, lon_step, lat_step, cols, rows, quantum_m, packed):
    return struct.pack(
        "<ffffHHHI", lon0, lat0, lon_step, lat_step, cols, rows, quantum_m, len(packed)
    ) + packed


def download(url):
    fd, path = tempfile.mkstemp(prefix="etopo-", suffix=".csv")
    os.close(fd)
    print(f"downloading {url.split('?')[0]} ...")
    with urllib.request.urlopen(url, timeout=300) as r, open(path, "wb") as out:
        while True:
            chunk = r.read(1 << 16)
            if not chunk:
                break
            out.write(chunk)
    return path


def main():
    args = sys.argv[1:]
    if not args:
        print(__doc__.strip().splitlines()[-2], file=sys.stderr)
        sys.exit(2)
    dst = args[0]
    opts = {}
    i = 1
    while i < len(args):
        if args[i] in ("--global-csv", "--na-csv") and i + 1 < len(args):
            opts[args[i]] = args[i + 1]
            i += 2
        else:
            raise SystemExit(f"unknown option: {args[i]}")
    tmp_paths = []
    gpath = opts.get("--global-csv")
    if not gpath:
        gpath = download(GLOBAL_URL)
        tmp_paths.append(gpath)
    npath = opts.get("--na-csv")
    if not npath:
        npath = download(NA_URL)
        tmp_paths.append(npath)

    # ERDDAP grid coordinates: global lon -179.9979167 + 0.5*j, lat
    # -89.9979167 + 0.5*i; North America lon -169.9979167 + 0.1*j, lat
    # 15.0020833 + 0.1*i.
    grids = [
        # lon0, lat0, lon_step, lat_step, cols, rows, csv path
        (-169.99791666666667, 15.002083333333333, 0.1, 0.1, 1201, 601, npath),
        (-179.99791666666667, -89.99791666666667, 0.5, 0.5, 720, 360, gpath),
    ]
    out = bytearray(MAGIC)
    out.append(len(grids))
    for lon0, lat0, lon_step, lat_step, cols, rows, path in grids:
        data = load_csv(path, cols, rows)
        packed = pack_grid(data, cols, QUANTUM_M)
        out += grid_header(lon0, lat0, lon_step, lat_step, cols, rows, QUANTUM_M, packed)
        print(f"grid {cols}x{rows} step {lon_step} deg packed={len(packed)}")
    os.makedirs(os.path.dirname(dst) or ".", exist_ok=True)
    with open(dst, "wb") as f:
        f.write(out)
    print(f"wrote {dst}: {len(out)} bytes")
    for p in tmp_paths:
        try:
            os.remove(p)
        except OSError:
            pass


if __name__ == "__main__":
    main()
