//! Offline map underlay: Natural Earth 1:50m coastlines, lakes, country and
//! state/province borders (USA/CAN/MEX) and cities (`data/ne_map.bin`),
//! Natural Earth 1:10m major roads (`data/roads.bin`) and NOAA ETOPO 2022
//! shaded relief (`data/relief.bin`). All data is embedded, so the underlay
//! works with no network. The data is free to use: Natural Earth is public
//! domain; ETOPO 2022 is CC0 1.0 (NOAA NCEI, not for navigation).
//!
//! `render` rasterises the data onto the same 96x26 character grid as the
//! radar, so the underlay lines up exactly with the echo cells.

use std::io::Read;
use std::sync::OnceLock;

use flate2::read::ZlibDecoder;

use crate::config::MapSetting;
use crate::radar::{self, RadarView};

pub const MAP_ATTRIBUTION: &str = "Natural Earth 1:50m/1:10m (public domain) + ETOPO 2022 (CC0 1.0, NOAA NCEI)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapKind {
    /// Hillshade glyph on a slope; blank on flat prairie and over water.
    Relief,
    /// Thin dim line from Natural Earth 1:10m roads.
    Road,
    Water,
    Admin1,
    Coast,
    Border,
    City,
}

impl MapKind {
    /// Higher value wins when two features share one character cell.
    fn priority(self) -> u8 {
        match self {
            MapKind::Relief => 1,
            MapKind::Road => 2,
            MapKind::Water => 3,
            MapKind::Admin1 => 4,
            MapKind::Coast => 5,
            MapKind::Border => 6,
            MapKind::City => 7,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapCell {
    pub glyph: char,
    pub kind: MapKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapLabel {
    pub col: usize,
    pub row: usize,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct MapRender {
    /// `cols * rows` cells, row-major; `None` where the map has no feature.
    pub cells: Vec<Option<MapCell>>,
    /// City marker cells (screen grid col, row) and tier (1 = major).
    pub city_marks: Vec<(usize, usize, u8)>,
    /// City labels that fit without overlapping each other.
    pub labels: Vec<MapLabel>,
}

impl MapRender {
    pub fn cell(&self, cols: usize, col: usize, row: usize) -> Option<MapCell> {
        self.cells.get(row * cols + col).copied().flatten()
    }
}

#[derive(Debug, Clone)]
pub struct City {
    pub name: String,
    pub lon: f32,
    pub lat: f32,
    pub tier: u8,
    pub pop: u32,
}

#[derive(Debug, Clone, Default)]
pub struct MapData {
    /// Polylines as (lon, lat) degrees.
    pub coast: Vec<Vec<(f32, f32)>>,
    /// Lake polygons: features -> rings -> points (lon, lat).
    pub lakes: Vec<Vec<Vec<(f32, f32)>>>,
    pub borders: Vec<Vec<(f32, f32)>>,
    pub admin1: Vec<Vec<(f32, f32)>>,
    pub cities: Vec<City>,
    /// Natural Earth 1:10m roads (public domain), with per-line visibility.
    pub roads: Vec<Road>,
    /// ETOPO 2022 height grids, finest first, for offline hillshade.
    pub relief: Vec<ReliefGrid>,
}

/// One Natural Earth road polyline. `min_zoom` is tenths of a map zoom level
/// (for example 30 = zoom 3.0, 71 = zoom 7.1).
#[derive(Debug, Clone)]
pub struct Road {
    pub min_zoom: u8,
    /// 1 = major highway/expressway, 2 = secondary/other road.
    pub class: u8,
    pub pts: Vec<(f32, f32)>,
}

/// Regular lon/lat elevation grid sampled from NOAA ETOPO 2022 (CC0 1.0).
/// Row 0 is the southernmost row and column 0 is the westernmost column.
#[derive(Debug, Clone)]
pub struct ReliefGrid {
    pub lon0: f32,
    pub lat0: f32,
    pub lon_step: f32,
    pub lat_step: f32,
    pub cols: usize,
    pub rows: usize,
    /// Metres above sea level, row-major from the south-west corner.
    pub elev: Vec<f32>,
}

/// Minimum slope (rise in metres per metre of ground) needed for a hillshade
/// cell. 0.015 is about 15 m/km: flat prairie and gentle city terrain stay
/// blank, while foothills, mountains and valleys get shaded relief cells.
pub const RELIEF_MIN_SLOPE: f64 = 0.015;

/// Road visibility threshold for a radar zoom level, in tenths of a Natural
/// Earth zoom. Zoom 0 shows major highways (min_zoom 3.0), each step in shows
/// a denser tier, and zoom 4 and above show all stored roads (up to 8.0).
pub fn road_zoom_limit(zoom: u8) -> u8 {
    match zoom {
        0 => 30,
        1 => 40,
        2 => 50,
        3 => 60,
        _ => 80,
    }
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn u8(&mut self) -> Result<u8, String> {
        let v = *self.b.get(self.i).ok_or("map data: unexpected end")?;
        self.i += 1;
        Ok(v)
    }
    fn u16(&mut self) -> Result<u16, String> {
        let s = self.b.get(self.i..self.i + 2).ok_or("map data: unexpected end")?;
        self.i += 2;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let s = self.b.get(self.i..self.i + 4).ok_or("map data: unexpected end")?;
        self.i += 4;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn f32(&mut self) -> Result<f32, String> {
        let s = self.b.get(self.i..self.i + 4).ok_or("map data: unexpected end")?;
        self.i += 4;
        Ok(f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn varint(&mut self) -> Result<u64, String> {
        let mut out = 0u64;
        let mut shift = 0u32;
        loop {
            let b = self.u8()?;
            out |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(out);
            }
            shift += 7;
            if shift > 63 {
                return Err("map data: bad varint".into());
            }
        }
    }
    fn sint(&mut self) -> Result<i64, String> {
        let v = self.varint()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }
    fn polyline(&mut self) -> Result<Vec<(f32, f32)>, String> {
        let n = self.u32()? as usize;
        if n == 0 || n > 2_000_000 {
            return Err("map data: bad point count".into());
        }
        let mut lon = self.sint()?;
        let mut lat = self.sint()?;
        let mut pts = Vec::with_capacity(n);
        pts.push((lon as f32 / 1000.0, lat as f32 / 1000.0));
        for _ in 1..n {
            lon += self.sint()?;
            lat += self.sint()?;
            pts.push((lon as f32 / 1000.0, lat as f32 / 1000.0));
        }
        Ok(pts)
    }
    fn polylines(&mut self) -> Result<Vec<Vec<(f32, f32)>>, String> {
        let n = self.u32()? as usize;
        if n > 1_000_000 {
            return Err("map data: bad line count".into());
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.polyline()?);
        }
        Ok(out)
    }
    fn polygons(&mut self) -> Result<Vec<Vec<Vec<(f32, f32)>>>, String> {
        let n = self.u32()? as usize;
        if n > 1_000_000 {
            return Err("map data: bad polygon count".into());
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let rings = self.u8()? as usize;
            let mut feature = Vec::with_capacity(rings);
            for _ in 0..rings {
                feature.push(self.polyline()?);
            }
            out.push(feature);
        }
        Ok(out)
    }
}

impl MapData {
    pub fn parse(bytes: &[u8]) -> Result<MapData, String> {
        if bytes.len() < 6 || &bytes[..6] != b"NEMAP1" {
            return Err("map data: bad magic".into());
        }
        let mut r = Reader { b: bytes, i: 6 };
        let coast = r.polylines()?;
        let lakes = r.polygons()?;
        let borders = r.polylines()?;
        let admin1 = r.polylines()?;
        let n = r.u32()? as usize;
        if n > 100_000 {
            return Err("map data: bad city count".into());
        }
        let mut cities = Vec::with_capacity(n);
        for _ in 0..n {
            let len = r.u8()? as usize;
            let name_bytes = r.b.get(r.i..r.i + len).ok_or("map data: unexpected end")?;
            r.i += len;
            let name = String::from_utf8_lossy(name_bytes).to_string();
            let tier = r.u8()?;
            let pop = r.varint()? as u32;
            let lon = r.sint()? as f32 / 1000.0;
            let lat = r.sint()? as f32 / 1000.0;
            cities.push(City { name, lon, lat, tier, pop });
        }
        Ok(MapData { coast, lakes, borders, admin1, cities, ..Default::default() })
    }

    fn relief_grid_at(&self, lat: f64, lon: f64) -> Option<&ReliefGrid> {
        self.relief.iter().find(|g| g.contains(lat, lon))
    }

    /// Bilinear land elevation in metres from the finest embedded grid.
    pub fn elevation(&self, lat: f64, lon: f64) -> Option<f32> {
        self.relief_grid_at(lat, lon).map(|g| g.sample(lat, lon))
    }

    /// Hillshade class for a map cell: 0 = shadow, 1 = neutral slope, 2 = lit
    /// slope. Returns `None` on water, missing data and flat ground (slope
    /// below `RELIEF_MIN_SLOPE`), so prairie stays clean. Light comes from the
    /// north-west at 45 degrees, matching common terrain maps.
    pub fn relief_shade(&self, lat: f64, lon: f64, step_km: f64) -> Option<u8> {
        let grid = self.relief_grid_at(lat, lon)?;
        let center = grid.sample(lat, lon);
        if center <= 0.0 {
            return None;
        }
        let step = step_km.max(0.25);
        let coslat = lat.to_radians().cos().max(0.15);
        let dlat = step / 111.32;
        let dlon = step / (111.32 * coslat);
        let e = grid.sample(lat, lon + dlon);
        let w = grid.sample(lat, lon - dlon);
        let n = grid.sample(lat + dlat, lon);
        let s = grid.sample(lat - dlat, lon);
        let dx = (e - w) as f64 / (2.0 * step * 1000.0);
        let dy = (n - s) as f64 / (2.0 * step * 1000.0);
        let slope = (dx * dx + dy * dy).sqrt();
        if slope < RELIEF_MIN_SLOPE {
            return None;
        }
        let norm = (dx * dx + dy * dy + 1.0).sqrt();
        // Normal = (-dx, -dy, 1); light vector points to the NW at 45 deg.
        let light = ((-dx) * (-0.5) + (-dy) * 0.5 + 0.70710678) / norm;
        Some(if light < 0.687 {
            0
        } else if light > 0.727 {
            2
        } else {
            1
        })
    }

    /// Rasterise the map onto the radar character grid for `view`.
    pub fn render(&self, view: &RadarView, cols: usize, rows: usize, style: MapSetting) -> MapRender {
        let mut out = MapRender { cells: vec![None; cols * rows], ..Default::default() };
        if style == MapSetting::Off || cols == 0 || rows == 0 {
            return out;
        }
        let km = view.cell_km();
        let coslat = view.center_lat.to_radians().cos().max(0.15);
        let lat_margin = (rows as f64 / 2.0 + 1.0) * km / 111.32;
        let lon_margin = (cols as f64 / 2.0 + 1.0) * km / (111.32 * coslat);
        let lat_lo = view.center_lat - lat_margin;
        let lat_hi = view.center_lat + lat_margin;
        let lon_lo = view.center_lon - lon_margin;
        let lon_hi = view.center_lon + lon_margin;
        let lat_span_deg = rows as f64 * km / 111.32;
        let lon_span_deg = cols as f64 * km / (111.32 * coslat);
        let _ = (lat_span_deg, lon_span_deg);

        let project = |lat: f64, lon: f64| -> (f64, f64) {
            let mut dlon = lon - view.center_lon;
            while dlon > 180.0 {
                dlon -= 360.0;
            }
            while dlon < -180.0 {
                dlon += 360.0;
            }
            let east = dlon * 111.32 * coslat;
            let north = (lat - view.center_lat) * 111.32;
            (east / km + cols as f64 / 2.0 - 0.5, rows as f64 / 2.0 - north / km - 0.5)
        };

        // 1. Fill lakes (even-odd point-in-polygon on cell centres).
        for feature in &self.lakes {
            let mut b = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
            for ring in feature {
                for &(lo, la) in ring {
                    b.0 = b.0.min(lo as f64);
                    b.1 = b.1.max(lo as f64);
                    b.2 = b.2.min(la as f64);
                    b.3 = b.3.max(la as f64);
                }
            }
            if b.1 < lon_lo || b.0 > lon_hi || b.3 < lat_lo || b.2 > lat_hi {
                continue;
            }
            let (ca, ra) = project(b.2, b.0);
            let (cb, rb) = project(b.3, b.1);
            let cmin = (ca.min(cb).floor() as i64 - 1).clamp(0, cols as i64 - 1);
            let cmax = (ca.max(cb).ceil() as i64 + 1).clamp(0, cols as i64 - 1);
            let rmin = (ra.min(rb).floor() as i64 - 1).clamp(0, rows as i64 - 1);
            let rmax = (ra.max(rb).ceil() as i64 + 1).clamp(0, rows as i64 - 1);
            for r in rmin..=rmax {
                for c in cmin..=cmax {
                    let (lat, lon) = radar::cell_latlon(view, cols, rows, c as usize, r as usize);
                    if point_in_rings(feature, lon, lat) {
                        put(&mut out.cells, cols, c as usize, r as usize, '~', MapKind::Water);
                    }
                }
            }
        }

        let detail = matches!(style, MapSetting::Borders | MapSetting::Full);

        // 2. Terrain hillshade and roads, then coastlines and borders.
        if detail {
            self.plot_relief(view, cols, rows, &mut out.cells);
        }
        // 3. Coastlines.
        if style != MapSetting::Off {
            self.plot_lines(&self.coast, view, cols, rows, MapKind::Coast, &mut out.cells);
        }

        // 4. Borders + state/province lines (North America) and major roads.
        if detail {
            self.plot_lines(&self.admin1, view, cols, rows, MapKind::Admin1, &mut out.cells);
            self.plot_lines(&self.borders, view, cols, rows, MapKind::Border, &mut out.cells);
            self.plot_roads(view, cols, rows, &mut out.cells);
        }

        // 5. Cities + labels for the full style.
        if style == MapSetting::Full {
            layout_cities(&self.cities, view, cols, rows, &mut out);
        }
        out
    }

    fn plot_relief(&self, view: &RadarView, cols: usize, rows: usize, cells: &mut [Option<MapCell>]) {
        if self.relief.is_empty() {
            return;
        }
        let step_km = (view.cell_km() * 0.5).max(2.0);
        for r in 0..rows {
            for c in 0..cols {
                let (lat, lon) = radar::cell_latlon(view, cols, rows, c, r);
                if let Some(shade) = self.relief_shade(lat, lon, step_km) {
                    put(cells, cols, c, r, relief_glyph(shade), MapKind::Relief);
                }
            }
        }
    }

    fn plot_roads(&self, view: &RadarView, cols: usize, rows: usize, cells: &mut [Option<MapCell>]) {
        if self.roads.is_empty() {
            return;
        }
        let proj = GridProjection::new(view, cols, rows);
        let limit = road_zoom_limit(view.zoom);
        for road in &self.roads {
            if road.min_zoom > limit || road.pts.len() < 2 {
                continue;
            }
            plot_polyline(&road.pts, &proj, MapKind::Road, cells);
        }
    }

    fn plot_lines(
        &self,
        lines: &[Vec<(f32, f32)>],
        view: &RadarView,
        cols: usize,
        rows: usize,
        kind: MapKind,
        cells: &mut [Option<MapCell>],
    ) {
        let proj = GridProjection::new(view, cols, rows);
        for line in lines {
            plot_polyline(line, &proj, kind, cells);
        }
    }
}

/// Glyph for a hillshade class returned by `MapData::relief_shade`.
pub fn relief_glyph(shade: u8) -> char {
    match shade {
        0 => '▓',
        1 => '▒',
        _ => '░',
    }
}

impl ReliefGrid {
    fn is_global(&self) -> bool {
        self.cols as f32 * self.lon_step >= 359.0
    }

    fn contains(&self, lat: f64, lon: f64) -> bool {
        let lat = lat as f32;
        let lat_lo = self.lat0 - self.lat_step * 0.5;
        let lat_hi = self.lat0 + (self.rows.saturating_sub(1)) as f32 * self.lat_step + self.lat_step * 0.5;
        if lat < lat_lo || lat > lat_hi {
            return false;
        }
        if self.is_global() {
            return true;
        }
        let lon = lon as f32;
        let lon_lo = self.lon0 - self.lon_step * 0.5;
        let lon_hi = self.lon0 + (self.cols.saturating_sub(1)) as f32 * self.lon_step + self.lon_step * 0.5;
        lon >= lon_lo && lon <= lon_hi
    }

    fn sample(&self, lat: f64, lon: f64) -> f32 {
        if self.cols == 0 || self.rows == 0 {
            return 0.0;
        }
        let fi = ((lat as f32 - self.lat0) / self.lat_step).clamp(0.0, (self.rows - 1) as f32);
        let mut lonf = lon as f32;
        if self.is_global() {
            let lo = self.lon0 - self.lon_step * 0.5;
            let hi = self.lon0 + self.cols as f32 * self.lon_step - self.lon_step * 0.5;
            while lonf < lo {
                lonf += 360.0;
            }
            while lonf > hi {
                lonf -= 360.0;
            }
        }
        let fj = ((lonf - self.lon0) / self.lon_step).clamp(0.0, (self.cols - 1) as f32);
        let i = fi.floor() as usize;
        let j = fj.floor() as usize;
        let i1 = (i + 1).min(self.rows - 1);
        let j1 = (j + 1).min(self.cols - 1);
        let u = fi - i as f32;
        let v = fj - j as f32;
        let e = &self.elev;
        e[i * self.cols + j] * (1.0 - u) * (1.0 - v)
            + e[i1 * self.cols + j] * u * (1.0 - v)
            + e[i * self.cols + j1] * (1.0 - u) * v
            + e[i1 * self.cols + j1] * u * v
    }
}

struct GridProjection {
    center_lat: f64,
    center_lon: f64,
    km: f64,
    coslat: f64,
    cols: usize,
    rows: usize,
    lat_lo: f64,
    lat_hi: f64,
    lon_lo: f64,
    lon_hi: f64,
}

impl GridProjection {
    fn new(view: &RadarView, cols: usize, rows: usize) -> Self {
        let km = view.cell_km();
        let coslat = view.center_lat.to_radians().cos().max(0.15);
        let lat_margin = (rows as f64 / 2.0 + 1.0) * km / 111.32;
        let lon_margin = (cols as f64 / 2.0 + 1.0) * km / (111.32 * coslat);
        GridProjection {
            center_lat: view.center_lat,
            center_lon: view.center_lon,
            km,
            coslat,
            cols,
            rows,
            lat_lo: view.center_lat - lat_margin,
            lat_hi: view.center_lat + lat_margin,
            lon_lo: view.center_lon - lon_margin,
            lon_hi: view.center_lon + lon_margin,
        }
    }

    fn project(&self, lat: f64, lon: f64) -> (f64, f64) {
        let mut dlon = lon - self.center_lon;
        while dlon > 180.0 {
            dlon -= 360.0;
        }
        while dlon < -180.0 {
            dlon += 360.0;
        }
        let east = dlon * 111.32 * self.coslat;
        let north = (lat - self.center_lat) * 111.32;
        (east / self.km + self.cols as f64 / 2.0 - 0.5, self.rows as f64 / 2.0 - north / self.km - 0.5)
    }
}

fn plot_polyline(
    line: &[(f32, f32)],
    proj: &GridProjection,
    kind: MapKind,
    cells: &mut [Option<MapCell>],
) {
    for seg in line.windows(2) {
        let (x0, y0) = (seg[0].0 as f64, seg[0].1 as f64);
        let (x1, y1) = (seg[1].0 as f64, seg[1].1 as f64);
        if (x0 < proj.lon_lo && x1 < proj.lon_lo)
            || (x0 > proj.lon_hi && x1 > proj.lon_hi)
            || (y0 < proj.lat_lo && y1 < proj.lat_lo)
            || (y0 > proj.lat_hi && y1 > proj.lat_hi)
        {
            continue;
        }
        let Some((cx0, cy0, cx1, cy1)) = clip_segment(x0, y0, x1, y1, proj.lon_lo, proj.lon_hi, proj.lat_lo, proj.lat_hi) else {
            continue;
        };
        let (c0, r0) = proj.project(cy0, cx0);
        let (c1, r1) = proj.project(cy1, cx1);
        let (dc, dr) = (c1 - c0, r1 - r0);
        let glyph = if dc.abs() > 2.0 * dr.abs() {
            '─'
        } else if dr.abs() > 2.0 * dc.abs() {
            '│'
        } else if dc * dr > 0.0 {
            '╲'
        } else {
            '╱'
        };
        let steps = dc.abs().max(dr.abs()).ceil().max(1.0) as usize;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let c = (c0 + dc * t).round() as i64;
            let r = (r0 + dr * t).round() as i64;
            if c >= 0 && r >= 0 && (c as usize) < proj.cols && (r as usize) < proj.rows {
                put(cells, proj.cols, c as usize, r as usize, glyph, kind);
            }
        }
    }
}

/// Parse `data/roads.bin`: Natural Earth 1:10m roads (public domain).
pub fn parse_roads(bytes: &[u8]) -> Result<Vec<Road>, String> {
    if bytes.len() < 8 || &bytes[..8] != b"NEROADS1" {
        return Err("roads data: bad magic".into());
    }
    let mut raw = Vec::new();
    ZlibDecoder::new(&bytes[8..])
        .read_to_end(&mut raw)
        .map_err(|e| format!("roads data: bad compression: {e}"))?;
    let mut r = Reader { b: &raw, i: 0 };
    let n = r.u32()? as usize;
    if n > 1_000_000 {
        return Err("roads data: bad line count".into());
    }
    let mut roads = Vec::with_capacity(n);
    for _ in 0..n {
        let min_zoom = r.u8()?;
        let class = r.u8()?;
        let count = r.u32()? as usize;
        if count < 2 || count > 200_000 {
            return Err("roads data: bad point count".into());
        }
        let mut lon = r.sint()?;
        let mut lat = r.sint()?;
        let mut pts = Vec::with_capacity(count);
        pts.push((lon as f32 / 1000.0, lat as f32 / 1000.0));
        for _ in 1..count {
            lon += r.sint()?;
            lat += r.sint()?;
            pts.push((lon as f32 / 1000.0, lat as f32 / 1000.0));
        }
        roads.push(Road { min_zoom, class, pts });
    }
    Ok(roads)
}

/// Parse `data/relief.bin`: NOAA ETOPO 2022 elevation grids (CC0 1.0).
pub fn parse_relief(bytes: &[u8]) -> Result<Vec<ReliefGrid>, String> {
    if bytes.len() < 9 || &bytes[..8] != b"NERELIEF" {
        return Err("relief data: bad magic".into());
    }
    let mut r = Reader { b: bytes, i: 9 };
    let n = bytes[8] as usize;
    if n == 0 || n > 16 {
        return Err("relief data: bad grid count".into());
    }
    let mut grids = Vec::with_capacity(n);
    for _ in 0..n {
        let lon0 = r.f32()?;
        let lat0 = r.f32()?;
        let lon_step = r.f32()?;
        let lat_step = r.f32()?;
        let cols = r.u16()? as usize;
        let rows = r.u16()? as usize;
        let quantum_m = r.u16()? as f32;
        let comp_len = r.u32()? as usize;
        if cols == 0 || rows == 0 || cols > 10_000 || rows > 10_000 || !(lon_step > 0.0) || !(lat_step > 0.0) || quantum_m <= 0.0 {
            return Err("relief data: bad grid header".into());
        }
        let chunk = r.b.get(r.i..r.i + comp_len).ok_or("relief data: unexpected end")?;
        r.i += comp_len;
        let mut raw = Vec::new();
        ZlibDecoder::new(chunk)
            .read_to_end(&mut raw)
            .map_err(|e| format!("relief data: bad compression: {e}"))?;
        let want = cols.checked_mul(rows).and_then(|n| n.checked_mul(2)).ok_or("relief data: grid too large")?;
        if raw.len() != want {
            return Err(format!("relief data: grid is {} bytes, expected {want}", raw.len()));
        }
        let mut elev = Vec::with_capacity(cols * rows);
        for c in raw.chunks_exact(2) {
            elev.push(i16::from_le_bytes([c[0], c[1]]) as f32 * quantum_m);
        }
        grids.push(ReliefGrid { lon0, lat0, lon_step, lat_step, cols, rows, elev });
    }
    Ok(grids)
}

/// Embedded map data: Natural Earth base, Natural Earth roads and ETOPO 2022
/// relief. Everything is compiled in, so the radar underlay works offline.
pub fn embedded() -> &'static MapData {
    static DATA: OnceLock<MapData> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut map = MapData::parse(include_bytes!("../data/ne_map.bin")).unwrap_or_else(|e| {
            eprintln!("weather-tui: embedded map data invalid: {e}");
            MapData::default()
        });
        map.roads = parse_roads(include_bytes!("../data/roads.bin")).unwrap_or_else(|e| {
            eprintln!("weather-tui: embedded road data invalid: {e}");
            Vec::new()
        });
        map.relief = parse_relief(include_bytes!("../data/relief.bin")).unwrap_or_else(|e| {
            eprintln!("weather-tui: embedded relief data invalid: {e}");
            Vec::new()
        });
        map
    })
}

fn put(cells: &mut [Option<MapCell>], cols: usize, col: usize, row: usize, glyph: char, kind: MapKind) {
    let idx = row * cols + col;
    if let Some(existing) = cells[idx] {
        if existing.kind.priority() > kind.priority() {
            return;
        }
    }
    cells[idx] = Some(MapCell { glyph, kind });
}

/// Liang-Barsky clip of a segment to an axis-aligned box (x = lon, y = lat).
pub(crate) fn clip_segment(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    xmin: f64,
    xmax: f64,
    ymin: f64,
    ymax: f64,
) -> Option<(f64, f64, f64, f64)> {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let mut t0 = 0.0f64;
    let mut t1 = 1.0f64;
    for (p, q) in [(-dx, x0 - xmin), (dx, xmax - x0), (-dy, y0 - ymin), (dy, ymax - y0)] {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let t = q / p;
        if p < 0.0 {
            if t > t1 {
                return None;
            }
            if t > t0 {
                t0 = t;
            }
        } else {
            if t < t0 {
                return None;
            }
            if t < t1 {
                t1 = t;
            }
        }
    }
    Some((x0 + t0 * dx, y0 + t0 * dy, x0 + t1 * dx, y0 + t1 * dy))
}

pub(crate) fn point_in_rings(rings: &[Vec<(f32, f32)>], lon: f64, lat: f64) -> bool {
    let mut inside = false;
    for ring in rings {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        let mut j = n - 1;
        for i in 0..n {
            let (xi, yi) = (ring[i].0 as f64, ring[i].1 as f64);
            let (xj, yj) = (ring[j].0 as f64, ring[j].1 as f64);
            if ((yi > lat) != (yj > lat)) && (lon < (xj - xi) * (lat - yi) / (yj - yi) + xi) {
                inside = !inside;
            }
            j = i;
        }
    }
    inside
}

fn layout_cities(cities: &[City], view: &RadarView, cols: usize, rows: usize, out: &mut MapRender) {
    let km = view.cell_km();
    let coslat = view.center_lat.to_radians().cos().max(0.15);
    let mut cands: Vec<(u8, u32, usize, usize, &str)> = Vec::new();
    for city in cities {
        let mut dlon = city.lon as f64 - view.center_lon;
        while dlon > 180.0 {
            dlon -= 360.0;
        }
        while dlon < -180.0 {
            dlon += 360.0;
        }
        let east = dlon * 111.32 * coslat;
        let north = (city.lat as f64 - view.center_lat) * 111.32;
        let col = (east / km + cols as f64 / 2.0 - 0.5).round() as i64;
        let row = (rows as f64 / 2.0 - north / km - 0.5).round() as i64;
        if col >= 0 && row >= 0 && (col as usize) < cols && (row as usize) < rows {
            cands.push((city.tier, city.pop, col as usize, row as usize, city.name.as_str()));
        }
    }
    cands.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.4.cmp(b.4)));
    let mut marker_used = vec![false; cols * rows];
    let mut kept: Vec<(usize, usize, &str)> = Vec::new();
    for (tier, _pop, c, r, name) in cands {
        let idx = r * cols + c;
        if marker_used[idx] {
            continue; // another city already sits on this cell
        }
        marker_used[idx] = true;
        out.city_marks.push((c, r, tier));
        kept.push((c, r, name));
    }
    // Labels: keep clear of every marker and every earlier label.
    let mut used = marker_used.clone();
    for (c, r, name) in kept {
        let text: String = name.chars().take(12).collect();
        let len = text.chars().count();
        if len == 0 {
            continue;
        }
        let fits = |start: i64, used: &[bool]| -> bool {
            if start < 1 || start + len as i64 >= cols as i64 {
                return false;
            }
            (0..len as i64).all(|k| !used[r * cols + (start + k) as usize])
        };
        let mut start = c as i64 + 2;
        if !fits(start, &used) {
            start = c as i64 - 1 - len as i64;
            if !fits(start, &used) {
                continue;
            }
        }
        for k in 0..len as i64 {
            used[r * cols + (start + k) as usize] = true;
        }
        out.labels.push(MapLabel { col: start as usize, row: r, text });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MapSetting;

    fn winnipeg_view() -> RadarView {
        RadarView::new(49.8951, -97.1384, 2)
    }

    #[test]
    fn embedded_map_parses_with_expected_layers() {
        let d = embedded();
        assert!(d.coast.len() > 1000, "coast lines: {}", d.coast.len());
        assert!(d.lakes.len() > 300, "lakes: {}", d.lakes.len());
        assert!(d.borders.len() > 300, "borders: {}", d.borders.len());
        assert!(!d.admin1.is_empty());
        assert_eq!(d.cities.len(), 800);
        let wpg = d.cities.iter().find(|c| c.name == "Winnipeg").expect("Winnipeg in city list");
        assert!((wpg.lat - 49.883).abs() < 0.05 && (wpg.lon + 97.166).abs() < 0.05);
        assert!(d.cities.iter().any(|c| c.name == "Toronto"));
        assert!(d.cities.iter().any(|c| c.name == "Minneapolis"));
        // Bad input is rejected, not panicking.
        assert!(MapData::parse(b"nope").is_err());
        assert!(MapData::parse(b"NEMAP1").is_err());
    }

    #[test]
    fn off_style_draws_nothing() {
        let r = embedded().render(&winnipeg_view(), 96, 26, MapSetting::Off);
        assert!(r.cells.iter().all(|c| c.is_none()));
        assert!(r.city_marks.is_empty());
        assert!(r.labels.is_empty());
    }

    #[test]
    fn winnipeg_view_has_city_marker_and_label() {
        let r = embedded().render(&winnipeg_view(), 96, 26, MapSetting::Full);
        // Winnipeg sits close to the view centre (48, 13).
        let near = r.city_marks.iter().any(|&(c, rr, _)| (c as i64 - 48).abs() <= 3 && (rr as i64 - 13).abs() <= 2);
        assert!(near, "no city marker near centre: {:?}", r.city_marks);
        assert!(r.labels.iter().any(|l| l.text == "Winnipeg"), "labels: {:?}", r.labels);
        // The full style labels cities; the coast style must not.
        let coast = embedded().render(&winnipeg_view(), 96, 26, MapSetting::Coast);
        assert!(coast.city_marks.is_empty());
        assert!(coast.labels.is_empty());
    }

    #[test]
    fn lake_winnipeg_is_filled_water_in_coast_style() {
        // Centred on Lake Winnipeg with a wide view.
        let view = RadarView::new(52.0, -97.3, 0);
        let r = embedded().render(&view, 96, 26, MapSetting::Coast);
        let water = r.cells.iter().filter(|c| matches!(c, Some(m) if m.kind == MapKind::Water)).count();
        assert!(water > 100, "Lake Winnipeg should fill many cells, got {water}");
        // Coast style never draws borders or cities.
        assert!(r.cells.iter().all(|c| !matches!(c, Some(m) if matches!(m.kind, MapKind::Border | MapKind::Admin1 | MapKind::City))));
        // A coastal view (Vancouver) has coastline cells in coast style.
        let van = embedded().render(&RadarView::new(49.28, -123.12, 2), 96, 26, MapSetting::Coast);
        let coast = van.cells.iter().filter(|c| matches!(c, Some(m) if m.kind == MapKind::Coast)).count();
        assert!(coast > 5, "Vancouver view should show the coast, got {coast}");
    }

    #[test]
    fn borders_appear_at_the_49th_parallel_and_not_in_coast_style() {
        // Centre just south of the Canada/US border on the prairies.
        let view = RadarView::new(49.0, -97.0, 2);
        let full = embedded().render(&view, 96, 26, MapSetting::Borders);
        let border = full.cells.iter().filter(|c| matches!(c, Some(m) if m.kind == MapKind::Border)).count();
        assert!(border > 5, "49th parallel border should cross the view, got {border}");
        let coast = embedded().render(&view, 96, 26, MapSetting::Coast);
        assert!(coast.cells.iter().all(|c| !matches!(c, Some(m) if m.kind == MapKind::Border)));
    }

    #[test]
    fn clip_segment_rejects_and_clips() {
        assert!(clip_segment(0.0, 0.0, 1.0, 1.0, 2.0, 3.0, 2.0, 3.0).is_none());
        let c = clip_segment(-5.0, 0.5, 5.0, 0.5, -1.0, 1.0, 0.0, 1.0).unwrap();
        assert!((c.0 + 1.0).abs() < 1e-9 && (c.2 - 1.0).abs() < 1e-9);
        assert!((c.1 - 0.5).abs() < 1e-9);
    }

    #[test]
    fn point_in_rings_handles_holes() {
        let outer = vec![(0.0f32, 0.0f32), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)];
        let hole = vec![(4.0f32, 4.0f32), (6.0, 4.0), (6.0, 6.0), (4.0, 6.0), (4.0, 4.0)];
        let rings = vec![outer, hole];
        assert!(point_in_rings(&rings, 2.0, 2.0));
        assert!(!point_in_rings(&rings, 5.0, 5.0), "hole must be outside");
        assert!(!point_in_rings(&rings, 12.0, 2.0));
    }

    #[test]
    fn labels_do_not_overlap_each_other_or_markers() {
        let r = embedded().render(&RadarView::new(43.3, -78.5, 0), 96, 26, MapSetting::Full);
        assert!(r.city_marks.len() > 3, "Toronto/Buffalo/Rochester area should have several cities, got {}", r.city_marks.len());
        let mut seen = vec![false; 96 * 26];
        for &(c, rr, _) in &r.city_marks {
            assert!(!seen[rr * 96 + c], "two markers on one cell");
            seen[rr * 96 + c] = true;
        }
        let marks = r.city_marks.clone();
        for l in &r.labels {
            for (k, _) in l.text.chars().enumerate() {
                let idx = l.row * 96 + l.col + k;
                assert!(!seen[idx], "label '{}' overlaps a marker or another label", l.text);
                seen[idx] = true;
            }
        }
        let _ = marks;
    }

    fn count_kind(r: &MapRender, kind: MapKind) -> usize {
        r.cells.iter().filter(|c| matches!(c, Some(m) if m.kind == kind)).count()
    }

    #[test]
    fn embedded_roads_and_relief_parse_and_cover_north_america() {
        let d = embedded();
        assert!(d.roads.len() > 50_000, "roads: {}", d.roads.len());
        assert!(d.roads.iter().any(|r| r.min_zoom <= 30 && r.class == 1), "major highways at low zoom");
        assert!(d.roads.iter().any(|r| r.min_zoom >= 70), "local tier roads for close zoom");
        assert_eq!(d.relief.len(), 2, "global coarse + North America fine relief");
        assert!(d.relief[0].cols >= 1000 && d.relief[0].rows >= 500);
        assert_eq!(d.relief[1].cols, 720);
        let wpg = d.elevation(49.8951, -97.1384).expect("Winnipeg elevation");
        assert!((120.0..500.0).contains(&wpg), "Winnipeg elevation {wpg} m");
        let foothills = d.elevation(39.8, -105.5).expect("foothills elevation");
        assert!(foothills > 1200.0, "Colorado foothills elevation {foothills} m");
        // Malformed new layers are rejected, not panicking.
        assert!(parse_roads(b"nope").is_err());
        assert!(parse_roads(b"NEROADS1").is_err());
        assert!(parse_relief(b"nope").is_err());
        assert!(parse_relief(b"NERELIEF").is_err());
    }

    #[test]
    fn relief_grid_bilinear_sample_and_slope_filter() {
        let grid = ReliefGrid {
            lon0: 0.0,
            lat0: 0.0,
            lon_step: 1.0,
            lat_step: 1.0,
            cols: 2,
            rows: 2,
            elev: vec![100.0, 2100.0, 4100.0, 6100.0],
        };
        let map = MapData { relief: vec![grid], ..Default::default() };
        let mid = map.elevation(0.5, 0.5).unwrap();
        assert!((mid - 3100.0).abs() < 1e-3, "bilinear mid {mid}");
        assert!(map.elevation(2.0, 2.0).is_none());
        // This synthetic grid rises 2000 m per degree: steep enough for hillshade.
        assert!(map.relief_shade(0.5, 0.5, 2.0).is_some());
        let flat = MapData {
            relief: vec![ReliefGrid {
                lon0: 0.0,
                lat0: 0.0,
                lon_step: 1.0,
                lat_step: 1.0,
                cols: 2,
                rows: 2,
                elev: vec![200.0; 4],
            }],
            ..Default::default()
        };
        assert!(flat.relief_shade(0.5, 0.5, 2.0).is_none(), "flat ground must stay blank");
        assert_eq!(relief_glyph(0), '▓');
        assert_eq!(relief_glyph(1), '▒');
        assert_eq!(relief_glyph(2), '░');
    }

    #[test]
    fn winnipeg_scope_has_roads_and_denser_roads_at_closer_zoom() {
        let d = embedded();
        let wpg = RadarView::new(49.8951, -97.1384, 2);
        let z2 = d.render(&wpg, 96, 26, MapSetting::Full);
        let roads2 = count_kind(&z2, MapKind::Road);
        assert!(roads2 > 50, "Winnipeg z2 should show main roads, got {roads2} cells");
        // Roads are thin box-drawing lines.
        for cell in z2.cells.iter().flatten().filter(|c| c.kind == MapKind::Road) {
            assert!(matches!(cell.glyph, '─' | '│' | '╱' | '╲'), "road glyph {:?}", cell.glyph);
        }
        let z4 = d.render(&RadarView::new(49.8951, -97.1384, 4), 96, 26, MapSetting::Full);
        let roads4 = count_kind(&z4, MapKind::Road);
        assert!(roads4 > roads2, "closer zoom should show more road cells: z2={roads2}, z4={roads4}");
        assert!(road_zoom_limit(4) > road_zoom_limit(2));
        assert!(road_zoom_limit(0) <= 30 && road_zoom_limit(5) >= 80);
        // Coast style keeps coast and lakes only; Borders/Full carry roads and relief.
        let coast = d.render(&wpg, 96, 26, MapSetting::Coast);
        assert_eq!(count_kind(&coast, MapKind::Road), 0);
        assert_eq!(count_kind(&coast, MapKind::Relief), 0);
        let borders = d.render(&wpg, 96, 26, MapSetting::Borders);
        assert!(count_kind(&borders, MapKind::Road) > 50);
    }

    #[test]
    fn mountains_show_hillshade_but_flat_prairie_stays_clear() {
        let d = embedded();
        let prairie = d.render(&RadarView::new(49.8951, -97.1384, 2), 96, 26, MapSetting::Full);
        let mountain = d.render(&RadarView::new(39.8, -105.5, 2), 96, 26, MapSetting::Full);
        let pr = count_kind(&prairie, MapKind::Relief);
        let mr = count_kind(&mountain, MapKind::Relief);
        assert_eq!(pr, 0, "flat prairie should have no hillshade cells, got {pr}");
        assert!(mr > 200, "Colorado foothills should show hillshade, got {mr} cells");
        let mut shadow = false;
        let mut lit = false;
        for cell in mountain.cells.iter().flatten().filter(|c| c.kind == MapKind::Relief) {
            shadow |= cell.glyph == '▓';
            lit |= cell.glyph == '░';
        }
        assert!(shadow && lit, "hillshade should show both shadow and lit slopes");
        assert!(count_kind(&mountain, MapKind::Road) > 0, "foothills view should still show roads");
    }
}
