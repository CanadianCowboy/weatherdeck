//! Offline map underlay: Natural Earth 1:50m coastlines, lakes, country and
//! state/province borders (USA/CAN/MEX) and major cities, embedded as a
//! compact delta-encoded binary (`data/ne_map.bin`, built by
//! `scripts/gen_map.py`). Public domain data, no network at runtime.
//!
//! `render` rasterises the vector data onto the same 96x26 character grid as
//! the radar, so the underlay lines up exactly with the echo cells.

use std::sync::OnceLock;

use crate::config::MapSetting;
use crate::radar::{self, RadarView};

pub const MAP_ATTRIBUTION: &str = "Natural Earth 1:50m (public domain)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapKind {
    Water,
    Admin1,
    Coast,
    Border,
    City,
}

impl MapKind {
    fn priority(self) -> u8 {
        match self {
            MapKind::Water => 1,
            MapKind::Admin1 => 2,
            MapKind::Coast => 3,
            MapKind::Border => 4,
            MapKind::City => 5,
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
    fn u32(&mut self) -> Result<u32, String> {
        let s = self.b.get(self.i..self.i + 4).ok_or("map data: unexpected end")?;
        self.i += 4;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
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
        Ok(MapData { coast, lakes, borders, admin1, cities })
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

        // 2. Coastlines.
        if style != MapSetting::Off {
            self.plot_lines(&self.coast, view, cols, rows, MapKind::Coast, &mut out.cells);
        }

        // 3. Borders + state/province lines (North America).
        if matches!(style, MapSetting::Borders | MapSetting::Full) {
            self.plot_lines(&self.admin1, view, cols, rows, MapKind::Admin1, &mut out.cells);
            self.plot_lines(&self.borders, view, cols, rows, MapKind::Border, &mut out.cells);
        }

        // 4. Cities + labels for the full style.
        if style == MapSetting::Full {
            layout_cities(&self.cities, view, cols, rows, &mut out);
        }
        out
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
        let km = view.cell_km();
        let coslat = view.center_lat.to_radians().cos().max(0.15);
        let lat_margin = (rows as f64 / 2.0 + 1.0) * km / 111.32;
        let lon_margin = (cols as f64 / 2.0 + 1.0) * km / (111.32 * coslat);
        let (lat_lo, lat_hi) = (view.center_lat - lat_margin, view.center_lat + lat_margin);
        let (lon_lo, lon_hi) = (view.center_lon - lon_margin, view.center_lon + lon_margin);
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
        for line in lines {
            for seg in line.windows(2) {
                let (x0, y0) = (seg[0].0 as f64, seg[0].1 as f64);
                let (x1, y1) = (seg[1].0 as f64, seg[1].1 as f64);
                if (x0 < lon_lo && x1 < lon_lo)
                    || (x0 > lon_hi && x1 > lon_hi)
                    || (y0 < lat_lo && y1 < lat_lo)
                    || (y0 > lat_hi && y1 > lat_hi)
                {
                    continue;
                }
                let Some((cx0, cy0, cx1, cy1)) = clip_segment(x0, y0, x1, y1, lon_lo, lon_hi, lat_lo, lat_hi) else {
                    continue;
                };
                let (c0, r0) = project(cy0, cx0);
                let (c1, r1) = project(cy1, cx1);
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
                    if c >= 0 && r >= 0 && (c as usize) < cols && (r as usize) < rows {
                        put(cells, cols, c as usize, r as usize, glyph, kind);
                    }
                }
            }
        }
    }
}

/// Embedded Natural Earth map data.
pub fn embedded() -> &'static MapData {
    static DATA: OnceLock<MapData> = OnceLock::new();
    DATA.get_or_init(|| {
        MapData::parse(include_bytes!("../data/ne_map.bin")).unwrap_or_else(|e| {
            eprintln!("weather-tui: embedded map data invalid: {e}");
            MapData::default()
        })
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
}
