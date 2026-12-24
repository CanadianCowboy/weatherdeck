//! Radar rendering and analysis.
//!
//! The view is described by a center point and a zoom level. Each terminal
//! cell covers `cell_km` kilometres on the ground, and is drawn as two stacked
//! half-block pixels (upper + lower), so the picture keeps roughly the right
//! shape in a real terminal. For every half-cell we compute its world pixel
//! in Web Mercator, look up the RainViewer tile that holds it, and keep the
//! RGBA colour. No floating point work is needed at draw time.

use crate::api::rainviewer::{Tile, TILE_SIZE};

pub const GRID_COLS: usize = 96;
pub const GRID_ROWS: usize = 26;
pub const MAX_ZOOM: u8 = 5;
pub const MIN_ZOOM: u8 = 0;
pub const COARSE_W: usize = 24;
pub const COARSE_H: usize = 12;
/// Echo kind per half-cell: 1 = rain, 2 = snow.
pub const KIND_RAIN: u8 = 1;
pub const KIND_SNOW: u8 = 2;

const EARTH_CIRCUMFERENCE_KM: f64 = 40_075.017;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadarView {
    pub center_lat: f64,
    pub center_lon: f64,
    pub zoom: u8,
}

impl RadarView {
    pub fn new(lat: f64, lon: f64, zoom: u8) -> Self {
        RadarView { center_lat: lat, center_lon: lon, zoom: zoom.clamp(MIN_ZOOM, MAX_ZOOM) }
    }

    /// Ground distance covered by one terminal cell (width and height).
    pub fn cell_km(&self) -> f64 {
        10.0 / 2f64.powi(self.zoom as i32)
    }

    pub fn width_km(&self, cols: usize) -> f64 {
        self.cell_km() * cols as f64
    }

    pub fn height_km(&self, rows: usize) -> f64 {
        self.cell_km() * rows as f64
    }

    /// Tile zoom chosen so one tile pixel is about half a cell wide (one half-block).
    pub fn tile_zoom(&self) -> u8 {
        let km_per_cell = self.cell_km();
        let target = (313.09 * self.center_lat.to_radians().cos() / km_per_cell).max(1.0);
        (target.log2().round() as i32).clamp(2, 9) as u8
    }

    /// Move the map center by whole cells. Positive `dy_cells` moves the view north.
    pub fn pan(&mut self, dx_cells: i32, dy_cells: i32) {
        let km = self.cell_km();
        let dlat = dy_cells as f64 * km / 111.32;
        let dlon = dx_cells as f64 * km / (111.32 * self.center_lat.to_radians().cos().max(0.15));
        self.center_lat = (self.center_lat + dlat).clamp(-85.0, 85.0);
        self.center_lon = wrap_lon(self.center_lon + dlon);
    }

    pub fn zoom_in(&mut self) {
        self.zoom = (self.zoom + 1).min(MAX_ZOOM);
    }

    pub fn zoom_out(&mut self) {
        self.zoom = self.zoom.saturating_sub(1).max(MIN_ZOOM);
    }

    pub fn recenter(&mut self, lat: f64, lon: f64) {
        self.center_lat = lat;
        self.center_lon = lon;
    }

    /// Short description of the field of view, e.g. "240 km across".
    pub fn span_label(&self, cols: usize) -> String {
        let w = self.width_km(cols);
        if w >= 100.0 {
            format!("{:.0} km across", w)
        } else {
            format!("{:.0} km across", w)
        }
    }
}

pub fn wrap_lon(lon: f64) -> f64 {
    let mut l = (lon + 180.0).rem_euclid(360.0) - 180.0;
    if l == -180.0 {
        l = 180.0;
    }
    l
}

/// Web Mercator world pixel coordinates at tile zoom `z` (tile size 256).
pub fn world_px(lat: f64, lon: f64, z: u8) -> (f64, f64) {
    let n = TILE_SIZE as f64 * 2f64.powi(z as i32);
    let x = (lon + 180.0) / 360.0 * n;
    let lat_rad = lat.clamp(-85.05, 85.05).to_radians();
    let y = (1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / std::f64::consts::PI) / 2.0 * n;
    (x, y)
}

/// Inverse of `world_px` (used in tests and for the cursor position).
pub fn px_to_lat_lon(px: f64, py: f64, z: u8) -> (f64, f64) {
    let n = TILE_SIZE as f64 * 2f64.powi(z as i32);
    let lon = px / n * 360.0 - 180.0;
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * py / n)).sinh().atan().to_degrees();
    (lat, lon)
}

/// Ground kilometres covered by one tile pixel at this latitude and tile zoom.
pub fn km_per_px(lat: f64, z: u8) -> f64 {
    EARTH_CIRCUMFERENCE_KM * lat.to_radians().cos().max(0.02) / (TILE_SIZE as f64 * 2f64.powi(z as i32))
}

/// Tiles needed to cover the view.
pub fn tiles_needed(view: &RadarView, cols: usize, rows: usize) -> Vec<(u8, u32, u32)> {
    let z = view.tile_zoom();
    let (cx, cy) = world_px(view.center_lat, view.center_lon, z);
    let kpp = km_per_px(view.center_lat, z);
    let half_w = view.width_km(cols) / 2.0 / kpp;
    let half_h = view.height_km(rows) / 2.0 / kpp;
    let max_tile = (1u32 << z) - 1;
    let tx0 = ((cx - half_w) / TILE_SIZE as f64).floor() as i64;
    let tx1 = ((cx + half_w) / TILE_SIZE as f64).floor() as i64;
    let ty0 = ((cy - half_h) / TILE_SIZE as f64).floor() as i64;
    let ty1 = ((cy + half_h) / TILE_SIZE as f64).floor() as i64;
    let mut out = Vec::new();
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            if tx < 0 || ty < 0 || tx > max_tile as i64 || ty > max_tile as i64 {
                continue;
            }
            out.push((z, tx as u32, ty as u32));
        }
    }
    out
}

/// Geographic position (lat, lon) of the centre of grid cell (col, row).
pub fn cell_latlon(view: &RadarView, cols: usize, rows: usize, col: usize, row: usize) -> (f64, f64) {
    let km = view.cell_km();
    let east = (col as f64 + 0.5 - cols as f64 / 2.0) * km;
    let north = (rows as f64 / 2.0 - (row as f64 + 0.5)) * km;
    let lat = (view.center_lat + north / 111.32).clamp(-85.0, 85.0);
    let lon = wrap_lon(view.center_lon + east / (111.32 * view.center_lat.to_radians().cos().max(0.15)));
    (lat, lon)
}

/// Terminal cell (col, row) that holds the given point, if it is inside the view.
pub fn location_cell(view: &RadarView, cols: usize, rows: usize, lat: f64, lon: f64) -> Option<(usize, usize)> {
    let z = view.tile_zoom();
    let (cx, cy) = world_px(view.center_lat, view.center_lon, z);
    let (lx, ly) = world_px(lat, lon, z);
    let cell_px = view.cell_km() / km_per_px(view.center_lat, z);
    let col = ((lx - cx) / cell_px + cols as f64 / 2.0).floor() as i64;
    let row = ((ly - cy) / cell_px + rows as f64 / 2.0).floor() as i64;
    if col >= 0 && row >= 0 && (col as usize) < cols && (row as usize) < rows {
        Some((col as usize, row as usize))
    } else {
        None
    }
}

/// Rough precipitation level (0 = none, 1 light .. 5 very heavy) from a tile pixel.
///
/// RainViewer tiles encode echo strength mostly in the alpha band and use warm
/// colours (yellow/orange/red) for the strongest rain, blue/white for snow.
/// This mapping is an approximation for text summaries; the picture itself
/// uses the original tile colours.
pub fn classify_rgba(px: [u8; 4]) -> u8 {
    let a = px[3];
    if a < 20 {
        return 0;
    }
    let [r, _g, b, _] = px;
    let mut level = if a < 60 {
        1
    } else if a < 120 {
        2
    } else if a < 185 {
        3
    } else if a < 245 {
        4
    } else {
        5
    };
    let warm = r as i32 - b as i32;
    if warm > 90 {
        level = (level + 1).min(5);
    }
    level.clamp(1, 5)
}

/// Heuristic echo kind from a generic radar pixel: blue/white family = snow,
/// everything else = rain. GeoMet frames carry exact kinds from the layer.
pub fn kind_from_rgba(px: [u8; 4]) -> u8 {
    if px[3] < 20 {
        return 0;
    }
    let (r, g, b) = (px[0] as i32, px[1] as i32, px[2] as i32);
    if (b > r + 25 && b + 15 >= g) || (r > 215 && g > 215 && b > 215) {
        KIND_SNOW
    } else {
        KIND_RAIN
    }
}

/// Display colour for an echo half-block. Rain uses the classic blue ->
/// green -> yellow -> orange -> red ramp; snow uses a pale cyan -> blue ->
/// violet -> magenta ramp so the two are easy to tell apart. Weak echo (level
/// 1) is kept bright against the dark background.
pub fn echo_color(level: u8, kind: u8) -> [u8; 3] {
    if level == 0 {
        return [6, 10, 16];
    }
    if kind == KIND_SNOW {
        match level {
            1 => [210, 245, 255],
            2 => [120, 222, 250],
            3 => [120, 175, 255],
            4 => [190, 120, 255],
            _ => [255, 110, 220],
        }
    } else {
        match level {
            1 => [70, 155, 255],
            2 => [0, 220, 110],
            3 => [255, 225, 50],
            4 => [255, 135, 30],
            _ => [255, 50, 70],
        }
    }
}

/// dBZ-like class label for an echo level (1..5).
pub fn dbz_class(level: u8) -> &'static str {
    match level {
        1 => "<20",
        2 => "20-30",
        3 => "30-40",
        4 => "40-50",
        5 => "50+",
        _ => "0",
    }
}

/// Approximate precipitation level from an ECCC GeoMet radar pixel (opaque
/// colour ramp: light blue/white = snow or very light rain, green = light
/// rain, yellow = moderate, orange/red = heavy, magenta/purple = very heavy).
pub fn classify_geomet_rgb(px: [u8; 4]) -> u8 {
    if px[3] < 20 {
        return 0;
    }
    let [r, g, b, _] = px;
    let (r, g, b) = (r as i32, g as i32, b as i32);
    if b >= r && b >= g {
        // Blue family: snow / light rates. Lighter blues are weaker.
        if r > 200 && g > 200 {
            return 2; // white core
        }
        if r > 110 && b > 180 {
            return 3; // purple-ish (heavier snow)
        }
        if b - r < 70 && g > 170 {
            return 1; // pale blue (very light)
        }
        if r > 60 {
            return 2;
        }
        return 1;
    }
    if g >= r && g >= b {
        if r > 170 && g > 170 {
            return 3; // yellow
        }
        if r > 120 {
            return 2; // yellow-green
        }
        return 2; // green
    }
    // Red dominant: orange / red / magenta.
    if b > 150 && g < 120 {
        return 5; // magenta
    }
    if g > 150 {
        return 3; // orange-yellow
    }
    if g > 70 {
        return 4; // orange / red-orange
    }
    5 // deep red
}

/// Share of cells with any echo (0..100).
pub fn frame_coverage_pct(frame: &SampledFrame) -> f64 {
    let total = frame.cols * frame.rows;
    if total == 0 {
        return 0.0;
    }
    let mut hit = 0usize;
    for row in 0..frame.rows {
        for col in 0..frame.cols {
            if frame.cell_level(col, row) > 0 {
                hit += 1;
            }
        }
    }
    hit as f64 / total as f64 * 100.0
}

pub fn level_label(level: u8) -> &'static str {
    match level {
        0 => "none",
        1 => "light",
        2 => "light to moderate",
        3 => "moderate",
        4 => "heavy",
        _ => "very heavy",
    }
}

/// One frame sampled onto the character grid.
#[derive(Debug, Clone)]
pub struct SampledFrame {
    pub time: i64,
    pub is_forecast: bool,
    pub cols: usize,
    pub rows: usize,
    /// `rows * 2 * cols` RGBA pixels; index = (row * 2 + seg) * cols + col.
    pub segs: Vec<Option<[u8; 4]>>,
    /// Intensity level (0..5) per half-cell, from the source's own classifier.
    /// Empty in hand-built frames, which fall back to `classify_rgba`.
    pub levels: Vec<u8>,
    /// Echo kind per half-cell (`KIND_RAIN` / `KIND_SNOW`, 0 = none).
    /// Empty in hand-built frames, which fall back to `kind_from_rgba`.
    pub kinds: Vec<u8>,
    /// Coarse level sums used for motion estimation.
    pub coarse: Vec<f32>,
    pub cell_km: f64,
    pub km_per_px: f64,
    pub tile_z: u8,
    pub view: RadarView,
}

impl SampledFrame {
    /// Level (0..5) of one half-cell pixel (index = (row * 2 + seg) * cols + col).
    pub fn half_level(&self, idx: usize) -> u8 {
        if self.levels.len() == self.segs.len() {
            self.levels[idx]
        } else {
            self.segs.get(idx).copied().flatten().map(classify_rgba).unwrap_or(0)
        }
    }

    /// Kind (rain/snow) of one half-cell pixel.
    pub fn half_kind(&self, idx: usize) -> u8 {
        if self.kinds.len() == self.segs.len() && self.levels.len() == self.segs.len() {
            let k = self.kinds[idx];
            if k != 0 || self.levels[idx] == 0 {
                return k;
            }
        }
        self.segs.get(idx).copied().flatten().map(kind_from_rgba).unwrap_or(0)
    }

    /// Level (0..5) of a terminal cell: the stronger of its two half-block pixels.
    pub fn cell_level(&self, col: usize, row: usize) -> u8 {
        let top = (row * 2) * self.cols + col;
        let bottom = (row * 2 + 1) * self.cols + col;
        self.half_level(top).max(self.half_level(bottom))
    }

    /// Kind (rain/snow) of a cell: kind of the stronger half-block pixel.
    pub fn cell_kind(&self, col: usize, row: usize) -> u8 {
        let top = (row * 2) * self.cols + col;
        let bot = (row * 2 + 1) * self.cols + col;
        let (tl, bl) = (self.half_level(top), self.half_level(bot));
        if tl == 0 && bl == 0 {
            return 0;
        }
        if tl >= bl { self.half_kind(top) } else { self.half_kind(bot) }
    }

    /// Number of terminal cells whose strongest echo has this kind.
    pub fn cells_kind_count(&self, kind: u8) -> usize {
        let mut n = 0;
        for row in 0..self.rows {
            for col in 0..self.cols {
                if self.cell_level(col, row) > 0 && self.cell_kind(col, row) == kind {
                    n += 1;
                }
            }
        }
        n
    }

    /// Ground position of a cell center relative to view center: (east km, north km).
    pub fn cell_pos(&self, col: usize, row: usize) -> (f64, f64) {
        let east = (col as f64 + 0.5 - self.cols as f64 / 2.0) * self.cell_km;
        let north = (self.rows as f64 / 2.0 - (row as f64 + 0.5)) * self.cell_km;
        (east, north)
    }

    /// Point's position relative to view center: (east km, north km).
    pub fn offset_km(&self, lat: f64, lon: f64) -> (f64, f64) {
        let z = self.tile_z;
        let (cx, cy) = world_px(self.view.center_lat, self.view.center_lon, z);
        let (px, py) = world_px(lat, lon, z);
        ((px - cx) * self.km_per_px, -(py - cy) * self.km_per_px)
    }
}

/// Sample the tiles onto the character grid. `get_tile(z, x, y)` returns a
/// decoded tile or `None` if it is missing (missing = transparent).
pub fn sample_frame<'a, F>(
    view: &RadarView,
    cols: usize,
    rows: usize,
    time: i64,
    is_forecast: bool,
    get_tile: F,
) -> SampledFrame
where
    F: Fn(u8, u32, u32) -> Option<&'a Tile>,
{
    sample_frame_product(view, cols, rows, time, is_forecast, get_tile, crate::config::RadarProduct::Composite)
}

/// Sample RainViewer tiles, filtered by the selected radar product. RainViewer
/// has one mixed layer, so `Rain` / `Snow` keep cells by the colour heuristic.
pub fn sample_frame_product<'a, F>(
    view: &RadarView,
    cols: usize,
    rows: usize,
    time: i64,
    is_forecast: bool,
    get_tile: F,
    product: crate::config::RadarProduct,
) -> SampledFrame
where
    F: Fn(u8, u32, u32) -> Option<&'a Tile>,
{
    use crate::config::RadarProduct;
    let z = view.tile_zoom();
    let (cx, cy) = world_px(view.center_lat, view.center_lon, z);
    let kpp = km_per_px(view.center_lat, z);
    let cell_km = view.cell_km();
    let mut segs = vec![None; rows * 2 * cols];
    let mut levels = vec![0u8; rows * 2 * cols];
    let mut kinds = vec![0u8; rows * 2 * cols];
    let mut coarse = vec![0f32; COARSE_W * COARSE_H];

    for row in 0..rows {
        for col in 0..cols {
            let east = (col as f64 + 0.5 - cols as f64 / 2.0) * cell_km;
            let mut cell_max = 0u8;
            for seg in 0..2 {
                let north = (rows as f64 / 2.0 - (row as f64 + (seg as f64 + 0.5) / 2.0)) * cell_km;
                let px = (cx + east / kpp).floor();
                let py = (cy - north / kpp).floor();
                if px < 0.0 || py < 0.0 {
                    continue;
                }
                let (px, py) = (px as i64, py as i64);
                let (tx, ty) = (px.div_euclid(TILE_SIZE as i64), py.div_euclid(TILE_SIZE as i64));
                let max_tile = (1i64 << z) - 1;
                if tx < 0 || ty < 0 || tx > max_tile || ty > max_tile {
                    continue;
                }
                if let Some(tile) = get_tile(z, tx as u32, ty as u32) {
                    let lx = px.rem_euclid(TILE_SIZE as i64) as u32;
                    let ly = py.rem_euclid(TILE_SIZE as i64) as u32;
                    let rgba = tile.pixel(lx, ly);
                    let lvl = classify_rgba(rgba);
                    let kind = kind_from_rgba(rgba);
                    let keep = match product {
                        RadarProduct::Composite => true,
                        RadarProduct::Rain => kind == KIND_RAIN,
                        RadarProduct::Snow => kind == KIND_SNOW,
                    };
                    if rgba[3] >= 20 && lvl > 0 && keep {
                        segs[(row * 2 + seg) * cols + col] = Some(rgba);
                        levels[(row * 2 + seg) * cols + col] = lvl;
                        kinds[(row * 2 + seg) * cols + col] = kind;
                        cell_max = cell_max.max(lvl);
                    }
                }
            }
            if cell_max > 0 {
                let bx = col * COARSE_W / cols.max(1);
                let by = row * COARSE_H / rows.max(1);
                coarse[bx + by * COARSE_W] += cell_max as f32;
            }
        }
    }

    SampledFrame {
        time,
        is_forecast,
        cols,
        rows,
        segs,
        levels,
        kinds,
        coarse,
        cell_km,
        km_per_px: kpp,
        tile_z: z,
        view: *view,
    }
}

/// Estimate the motion of the precipitation pattern between two frames using
/// coarse-grid correlation. Returns (east km/h, north km/h), or None when
/// there is not enough precipitation to tell.
pub fn estimate_motion(
    prev: &[f32],
    cur: &[f32],
    gw: usize,
    gh: usize,
    cell_km_x: f64,
    cell_km_y: f64,
    dt_hours: f64,
) -> Option<(f64, f64)> {
    if dt_hours <= 0.0 || prev.len() != gw * gh || cur.len() != gw * gh {
        return None;
    }
    let mass_prev: f32 = prev.iter().sum();
    let mass_cur: f32 = cur.iter().sum();
    if mass_prev < 1.0 || mass_cur < 1.0 {
        return None;
    }
    let max_shift: i32 = 4;
    // Try small shifts first so ties prefer the smallest movement.
    let mut candidates: Vec<(i32, i32)> = Vec::new();
    for dy in -max_shift..=max_shift {
        for dx in -max_shift..=max_shift {
            candidates.push((dx, dy));
        }
    }
    candidates.sort_by_key(|(dx, dy)| dx * dx + dy * dy);

    let mut best_score = 0f32;
    let mut best = (0i32, 0i32);
    for (dx, dy) in candidates {
        let mut score = 0f32;
        for y in 0..gh {
            for x in 0..gw {
                let px = x as i32 - dx;
                let py = y as i32 - dy;
                if px < 0 || py < 0 || px >= gw as i32 || py >= gh as i32 {
                    continue;
                }
                score += cur[x + y * gw] * prev[px as usize + py as usize * gw];
            }
        }
        if score > best_score + 1e-6 {
            best_score = score;
            best = (dx, dy);
        }
    }
    if best_score <= 0.0 {
        return None;
    }
    let east = (best.0 as f64 * cell_km_x / dt_hours) / 1.0;
    let north = -(best.1 as f64 * cell_km_y / dt_hours);
    Some((east, north))
}

/// Bearing in degrees clockwise from north for a vector (east, north).
pub fn bearing_deg(east: f64, north: f64) -> f64 {
    east.atan2(north).to_degrees().rem_euclid(360.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    /// No precipitation detected in or near the view.
    None,
    /// Precipitation is at the location now.
    AtLocation,
    /// The precip area is moving toward the location and lines up well.
    Likely,
    /// It could reach the location, but the track is less certain.
    Possible,
    /// Precipitation exists, but it does not look like it will reach the location.
    Unlikely,
}

#[derive(Debug, Clone)]
pub struct RadarAnalysis {
    pub view: RadarView,
    pub frame_time: i64,
    pub is_forecast: bool,
    pub frame_count: usize,
    /// Minutes between the first and the last loaded frame.
    pub frame_span_min: i64,
    pub coverage_pct: f64,
    pub max_level: u8,
    pub at_location_level: u8,
    pub nearest_km: Option<f64>,
    pub nearest_bearing_deg: Option<f64>,
    pub motion_dir_deg: Option<f64>,
    pub motion_speed_kmh: Option<f64>,
    /// Along-track distance from the precipitation area to the location.
    pub precip_distance_km: Option<f64>,
    /// Estimated minutes until the precipitation area reaches the location.
    pub precip_eta_min: Option<f64>,
    pub track: Track,
}

/// Analyze the loaded frames (last frame = "now") for the given location.
pub fn analyze(frames: &[SampledFrame], loc_lat: f64, loc_lon: f64) -> Option<RadarAnalysis> {
    let last = frames.last()?;
    let past: Vec<&SampledFrame> = frames.iter().filter(|f| !f.is_forecast).collect();
    let cur = past.last().copied().unwrap_or(last);
    let prev = if past.len() >= 2 { Some(past[past.len() - 2]) } else { None };

    let cols = cur.cols;
    let rows = cur.rows;
    let (loc_east, loc_north) = cur.offset_km(loc_lat, loc_lon);

    let mut precip_cells = 0usize;
    let mut max_level = 0u8;
    let mut nearest: Option<(f64, f64)> = None;
    let mut mass = 0.0f64;
    let mut cx = 0.0f64;
    let mut cy = 0.0f64;

    for row in 0..rows {
        for col in 0..cols {
            let lvl = cur.cell_level(col, row);
            if lvl == 0 {
                continue;
            }
            precip_cells += 1;
            max_level = max_level.max(lvl);
            let (east, north) = cur.cell_pos(col, row);
            let de = east - loc_east;
            let dn = north - loc_north;
            let dist = (de * de + dn * dn).sqrt();
            if nearest.map(|(d, _)| dist < d).unwrap_or(true) {
                nearest = Some((dist, bearing_deg(de, dn)));
            }
            let w = lvl as f64;
            mass += w;
            cx += east * w;
            cy += north * w;
        }
    }
    // Also account for cells whose center is outside the view edge.
    let coverage_pct = if cols * rows > 0 { precip_cells as f64 / (cols * rows) as f64 * 100.0 } else { 0.0 };

    let at_location_level = location_cell(&cur.view, cols, rows, loc_lat, loc_lon)
        .map(|(c, r)| cur.cell_level(c, r))
        .unwrap_or(0);

    let dt_hours = match prev {
        Some(p) => (cur.time - p.time) as f64 / 3600.0,
        None => 0.0,
    };
    let motion = match prev {
        Some(p) if dt_hours > 0.0 => {
            let gx = cols as f64 * cur.cell_km / COARSE_W as f64;
            let gy = rows as f64 * cur.cell_km / COARSE_H as f64;
            estimate_motion(&p.coarse, &cur.coarse, COARSE_W, COARSE_H, gx, gy, dt_hours)
        }
        _ => None,
    };
    let (motion_dir_deg, motion_speed_kmh) = match motion {
        Some((e, n)) => {
            let speed = (e * e + n * n).sqrt();
            if speed >= 1.0 {
                (Some(bearing_deg(e, n)), Some(speed))
            } else {
                (None, None)
            }
        }
        None => (None, None),
    };

    let mut track = Track::None;
    let mut precip_distance_km = None;
    let mut precip_eta_min = None;
    let has_precip = precip_cells > 0 && mass > 0.0;
    if at_location_level >= 1 {
        track = Track::AtLocation;
        precip_distance_km = Some(0.0);
        precip_eta_min = Some(0.0);
    } else if has_precip {
        let (ce, cn) = (cx / mass, cy / mass);
        let de = loc_east - ce;
        let dn = loc_north - cn;
        match motion {
            Some((ve, vn)) if (ve * ve + vn * vn).sqrt() >= 5.0 => {
                let speed = (ve * ve + vn * vn).sqrt();
                let (ue, un) = (ve / speed, vn / speed);
                let along = de * ue + dn * un;
                let cross = (de - along * ue).abs().max((dn - along * un).abs());
                let cross_km = ((de - along * ue).powi(2) + (dn - along * un).powi(2)).sqrt();
                let _ = cross;
                let eta = along / speed * 60.0;
                if along > 0.0 && eta <= 240.0 {
                    precip_distance_km = Some(along);
                    precip_eta_min = Some(eta);
                    track = if cross_km <= 25.0 {
                        Track::Likely
                    } else if cross_km <= 80.0 {
                        Track::Possible
                    } else {
                        Track::Unlikely
                    };
                } else {
                    track = Track::Unlikely;
                }
            }
            _ => {
                track = Track::Unlikely;
            }
        }
    }

    let frame_span_min = match (frames.first(), frames.last()) {
        (Some(a), Some(b)) => (b.time - a.time) / 60,
        _ => 0,
    };

    Some(RadarAnalysis {
        view: cur.view,
        frame_time: cur.time,
        is_forecast: cur.is_forecast,
        frame_count: frames.len(),
        frame_span_min,
        coverage_pct,
        max_level,
        at_location_level,
        nearest_km: nearest.map(|(d, _)| d),
        nearest_bearing_deg: nearest.map(|(_, b)| b),
        motion_dir_deg,
        motion_speed_kmh,
        precip_distance_km,
        precip_eta_min,
        track,
    })
}

/// Confidence in the radar motion nowcast, with the reasons behind the score.
#[derive(Debug, Clone, PartialEq)]
pub struct NowcastConfidence {
    pub score: u8,
    /// HIGH | MEDIUM | LOW
    pub label: &'static str,
    pub reasons: Vec<String>,
    /// Short track line: state, direction/speed and ETA when known.
    pub track_line: String,
}

/// Score the radar nowcast from frame count, frame span, motion strength and
/// how well the track lines up with the saved location.
pub fn nowcast_confidence(an: &RadarAnalysis) -> NowcastConfidence {
    let mut score: i32 = 35;
    let mut reasons: Vec<String> = Vec::new();
    if an.frame_count >= 4 {
        score += 15;
        reasons.push(format!("{} frames", an.frame_count));
    } else {
        reasons.push(format!("only {} frame(s)", an.frame_count.max(1)));
    }
    if an.frame_span_min >= 30 {
        score += 15;
        reasons.push(format!("{} min of frames", an.frame_span_min));
    } else if an.frame_span_min >= 15 {
        score += 8;
        reasons.push(format!("{} min of frames", an.frame_span_min));
    } else {
        reasons.push(format!("short {} min frame span", an.frame_span_min.max(0)));
    }
    let speed = an.motion_speed_kmh.unwrap_or(0.0);
    if an.motion_dir_deg.is_some() && speed >= 5.0 {
        score += 15;
        reasons.push(format!("steady motion {:.0} km/h", speed));
    } else {
        score -= 5;
        reasons.push("no clear motion".into());
    }
    match an.track {
        Track::AtLocation => {
            score += 20;
            reasons.push("precipitation is over the location now".into());
        }
        Track::Likely => {
            score += 15;
            reasons.push("track lines up with the location".into());
        }
        Track::Possible => {
            score += 3;
            reasons.push("track only partly lines up".into());
        }
        Track::Unlikely => reasons.push("precipitation is not tracking toward the location".into()),
        Track::None => reasons.push("no precipitation in view".into()),
    }
    if let Some(eta) = an.precip_eta_min {
        if an.frame_span_min > 0 && eta <= an.frame_span_min as f64 * 2.0 {
            score += 5;
            reasons.push(format!("ETA {} min is near-term", eta.round()));
        }
    }
    let score = score.clamp(0, 100) as u8;
    let label = if score >= 70 {
        "HIGH"
    } else if score >= 45 {
        "MEDIUM"
    } else {
        "LOW"
    };
    let motion = match (an.motion_dir_deg, an.motion_speed_kmh) {
        (Some(dir), Some(sp)) if sp >= 5.0 => format!(", moving {} at {:.0} km/h", compass_word(dir), sp),
        _ => String::new(),
    };
    let track_line = match an.track {
        Track::None => "No precipitation in view".into(),
        Track::AtLocation => format!("Precipitation over the location now{motion}"),
        Track::Likely | Track::Possible => {
            let state = if an.track == Track::Likely { "on track" } else { "partly on track" };
            match an.precip_eta_min {
                Some(m) if an.precip_distance_km.is_some() => format!(
                    "Echo {:.0} km away, {state}{motion}, ETA {} min",
                    an.precip_distance_km.unwrap_or(0.0),
                    m.round() as i64
                ),
                _ => format!("Precipitation {state}{motion}"),
            }
        }
        Track::Unlikely => format!("Precipitation in view, not tracking toward the location{motion}"),
    };
    NowcastConfidence { score, label, reasons, track_line }
}

fn compass_word(deg: f64) -> &'static str {
    const NAMES: [&str; 16] = [
        "north", "north-northeast", "northeast", "east-northeast", "east", "east-southeast", "southeast",
        "south-southeast", "south", "south-southwest", "southwest", "west-southwest", "west", "west-northwest",
        "northwest", "north-northwest",
    ];
    let idx = ((deg.rem_euclid(360.0) + 11.25) / 22.5).floor() as usize % 16;
    NAMES[idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_tile(rgba: [u8; 4]) -> Tile {
        Tile { size: TILE_SIZE, rgba: rgba.iter().copied().cycle().take((TILE_SIZE * TILE_SIZE * 4) as usize).collect() }
    }

    #[test]
    fn mercator_round_trip() {
        for &(lat, lon) in &[(49.8951, -97.1384), (0.0, 0.0), (-33.9, 151.2), (64.8, -147.7)] {
            let z = 6;
            let (x, y) = world_px(lat, lon, z);
            let (lat2, lon2) = px_to_lat_lon(x, y, z);
            assert!((lat - lat2).abs() < 1e-6, "{lat} vs {lat2}");
            assert!((lon - lon2).abs() < 1e-6, "{lon} vs {lon2}");
        }
    }

    #[test]
    fn zoom_changes_cell_size_and_tile_zoom() {
        let z0 = RadarView::new(49.9, -97.1, 0);
        let z3 = RadarView::new(49.9, -97.1, 3);
        assert_eq!(z0.cell_km(), 10.0);
        assert_eq!(z3.cell_km(), 1.25);
        assert!(z3.tile_zoom() > z0.tile_zoom());
        assert!((z0.width_km(100) - 1000.0).abs() < 1e-9);
        let mut v = z0;
        v.zoom_in();
        assert_eq!(v.zoom, 1);
        v.zoom_out();
        v.zoom_out();
        assert_eq!(v.zoom, 0);
        for _ in 0..20 {
            v.zoom_in();
        }
        assert_eq!(v.zoom, MAX_ZOOM);
    }

    #[test]
    fn pan_moves_center_in_expected_direction() {
        let mut v = RadarView::new(49.9, -97.1, 2); // 2.5 km per cell
        let (lat0, lon0) = (v.center_lat, v.center_lon);
        v.pan(0, 10); // north
        assert!(v.center_lat > lat0);
        assert!((v.center_lon - lon0).abs() < 1e-9);
        let lat1 = v.center_lat;
        v.pan(10, 0); // east
        assert!(v.center_lon > lon0);
        assert!((v.center_lat - lat1).abs() < 1e-9);
        // 10 cells north = 25 km = 0.2246 deg
        assert!((lat1 - lat0 - 25.0 / 111.32).abs() < 1e-9);
    }

    #[test]
    fn location_stays_in_center_cell_when_centered() {
        let view = RadarView::new(49.8951, -97.1384, 2);
        let (c, r) = location_cell(&view, GRID_COLS, GRID_ROWS, 49.8951, -97.1384).unwrap();
        assert!((c as i64 - (GRID_COLS / 2) as i64).abs() <= 1);
        assert!((r as i64 - (GRID_ROWS / 2) as i64).abs() <= 1);
        // Far away location is outside the view.
        assert!(location_cell(&view, GRID_COLS, GRID_ROWS, 40.71, -74.0).is_none());
    }

    #[test]
    fn tiles_needed_covers_view() {
        let view = RadarView::new(49.8951, -97.1384, 2);
        let tiles = tiles_needed(&view, GRID_COLS, GRID_ROWS);
        assert!(!tiles.is_empty());
        assert!(tiles.len() <= 9, "too many tiles: {}", tiles.len());
        let (c, r) = location_cell(&view, GRID_COLS, GRID_ROWS, 49.8951, -97.1384).unwrap();
        // The tile under the location must be in the list.
        let z = view.tile_zoom();
        let (cx, cy) = world_px(view.center_lat, view.center_lon, z);
        let kpp = km_per_px(view.center_lat, z);
        let px = cx + (c as f64 + 0.5 - GRID_COLS as f64 / 2.0) * view.cell_km() / kpp;
        let py = cy - (GRID_ROWS as f64 / 2.0 - (r as f64 + 0.5)) * view.cell_km() / kpp;
        let key = (z, (px / 256.0).floor() as u32, (py / 256.0).floor() as u32);
        assert!(tiles.contains(&key), "missing tile {key:?} in {tiles:?}");
    }

    #[test]
    fn classify_levels() {
        assert_eq!(classify_rgba([0, 0, 0, 0]), 0);
        assert_eq!(classify_rgba([10, 10, 10, 10]), 0);
        assert_eq!(classify_rgba([0, 90, 140, 30]), 1); // faint blue
        assert_eq!(classify_rgba([0, 120, 180, 100]), 2);
        assert_eq!(classify_rgba([0, 140, 200, 160]), 3);
        assert_eq!(classify_rgba([255, 210, 0, 255]), 5); // bright yellow/red
        assert!(classify_rgba([255, 80, 0, 200]) >= 4);
        assert_eq!(level_label(0), "none");
        assert_eq!(level_label(5), "very heavy");
    }

    #[test]
    fn sample_frame_maps_tile_pixels_and_transparency() {
        let view = RadarView::new(49.8951, -97.1384, 2);
        let cols = 20;
        let rows = 10;
        let rain = [255, 200, 0, 255];
        let tile = solid_tile(rain);
        let frame = sample_frame(&view, cols, rows, 1000, false, |_, _, _| Some(&tile));
        // Every half-cell is filled and classified as precipitation.
        assert!(frame.segs.iter().all(|s| s.is_some()));
        assert_eq!(frame.cell_level(5, 5), 5);
        assert!((frame.coarse.iter().sum::<f32>() - (cols * rows * 5) as f32).abs() < 1e-3);
        // With no tiles, everything is transparent.
        let empty = sample_frame(&view, cols, rows, 1000, false, |_, _, _| -> Option<&Tile> { None });
        assert!(empty.segs.iter().all(|s| s.is_none()));
        assert_eq!(empty.cell_level(0, 0), 0);
    }

    #[test]
    fn motion_detection_finds_eastward_shift() {
        let (gw, gh) = (COARSE_W, COARSE_H);
        let mut prev = vec![0f32; gw * gh];
        let mut cur = vec![0f32; gw * gh];
        // A blob at columns 8..12 moves 2 columns east (and 1 south) per 10 minutes.
        for y in 4..7 {
            for x in 8..12 {
                prev[x + y * gw] = 5.0;
            }
        }
        for y in 4..7 {
            for x in 10..14 {
                cur[x + (y + 1) * gw] = 5.0;
            }
        }
        let cell_km_x = 96.0 * 2.5 / gw as f64; // 10 km bins for a 96-cell view at 2.5 km/cell
        let motion = estimate_motion(&prev, &cur, gw, gh, cell_km_x, cell_km_x, 10.0 / 60.0).unwrap();
        assert!(motion.0 > 0.0, "expected eastward motion, got {motion:?}");
        // 2 bins of 10 km in 10 minutes = 120 km/h east, 1 bin south = 60 km/h south.
        assert!((motion.0 - 120.0).abs() < 1.0, "motion {motion:?}");
        assert!((motion.1 + 60.0).abs() < 1.0, "motion {motion:?}");
        // No precipitation at all: no motion estimate.
        assert!(estimate_motion(&vec![0.0; gw * gh], &vec![0.0; gw * gh], gw, gh, 10.0, 10.0, 0.1).is_none());
    }

    #[test]
    fn analyze_reports_rain_at_location_and_stationary_track() {
        let view = RadarView::new(49.8951, -97.1384, 2);
        let cols = 48;
        let rows = 24;
        let rain = [255, 200, 0, 255];
        let tile = solid_tile(rain);
        let f1 = sample_frame(&view, cols, rows, 1000, false, |_, _, _| Some(&tile));
        let f2 = sample_frame(&view, cols, rows, 1600, false, |_, _, _| Some(&tile));
        let a = analyze(&[f1, f2], 49.8951, -97.1384).unwrap();
        assert_eq!(a.at_location_level, 5);
        assert_eq!(a.track, Track::AtLocation);
        assert!(a.coverage_pct > 99.0);
        assert_eq!(a.max_level, 5);
        assert_eq!(a.frame_count, 2);
        assert_eq!(a.frame_span_min, 10);
        // Identical frames: pattern does not move.
        assert!(a.motion_speed_kmh.map(|s| s < 1.0).unwrap_or(true));
    }

    #[test]
    fn analyze_clear_sky() {
        let view = RadarView::new(49.8951, -97.1384, 2);
        let f = sample_frame(&view, 48, 24, 1000, false, |_, _, _| -> Option<&Tile> { None });
        let a = analyze(&[f], 49.8951, -97.1384).unwrap();
        assert_eq!(a.track, Track::None);
        assert_eq!(a.coverage_pct, 0.0);
        assert!(a.nearest_km.is_none());
        assert!(analyze(&[], 0.0, 0.0).is_none());
    }

    #[test]
    fn track_likely_when_blob_approaches_from_west() {
        // Two synthetic frames: a full-height band of rain moves 15 km east in
        // 10 minutes (90 km/h) and stops short of the location. The analysis
        // should see eastward motion and say the rain may reach the location.
        let view = RadarView::new(49.8951, -97.1384, 2);
        let cols = 48;
        let rows = 24;
        let rain = [255, 200, 0, 255];
        let z = view.tile_zoom();
        let kpp = km_per_px(view.center_lat, z);
        let band = |west_edge_km: f64, width_km: f64| -> Vec<Option<[u8; 4]>> {
            let mut segs = vec![None; rows * 2 * cols];
            for row in 0..rows {
                for col in 0..cols {
                    let east = (col as f64 + 0.5 - cols as f64 / 2.0) * view.cell_km();
                    if east <= -west_edge_km + width_km && east >= -west_edge_km {
                        segs[(row * 2) * cols + col] = Some(rain);
                        segs[(row * 2 + 1) * cols + col] = Some(rain);
                    }
                }
            }
            segs
        };
        let mk = |segs: Vec<Option<[u8; 4]>>, time: i64| {
            let mut coarse = vec![0f32; COARSE_W * COARSE_H];
            for row in 0..rows {
                for col in 0..cols {
                    let t = segs[(row * 2) * cols + col].map(classify_rgba).unwrap_or(0);
                    let b = segs[(row * 2 + 1) * cols + col].map(classify_rgba).unwrap_or(0);
                    let lvl = t.max(b);
                    if lvl > 0 {
                        let bx = col * COARSE_W / cols;
                        let by = row * COARSE_H / rows;
                        coarse[bx + by * COARSE_W] += lvl as f32;
                    }
                }
            }
            SampledFrame {
                time,
                is_forecast: false,
                cols,
                rows,
                segs,
                levels: Vec::new(),
                kinds: Vec::new(),
                coarse,
                cell_km: view.cell_km(),
                km_per_px: kpp,
                tile_z: z,
                view,
            }
        };
        // prev: rain between 50 and 25 km west of center.
        // cur:  rain between 35 and 10 km west of center (moved 15 km east).
        let prev = mk(band(50.0, 25.0), 1000);
        let cur = mk(band(35.0, 25.0), 1600);
        let a = analyze(&[prev, cur], 49.8951, -97.1384).unwrap();
        // Rain is still west of the location.
        assert_eq!(a.at_location_level, 0);
        assert_eq!(a.track, Track::Likely, "expected likely track, got {:?}", a.track);
        assert!(a.motion_speed_kmh.is_some(), "motion should be estimated");
        let dir = a.motion_dir_deg.unwrap();
        assert!(dir > 45.0 && dir < 135.0, "moving east, got {dir}");
        let speed = a.motion_speed_kmh.unwrap();
        assert!((speed - 90.0).abs() < 25.0, "expected about 90 km/h, got {speed}");
        let eta = a.precip_eta_min.unwrap();
        assert!(eta > 0.0 && eta < 60.0, "eta {eta}");
        assert!(a.nearest_km.is_some());
        assert!(a.coverage_pct > 0.0);
    }


    #[test]
    fn echo_palette_separates_rain_and_snow_and_matches_dbz_classes() {
        for lvl in 1..=5u8 {
            let r = echo_color(lvl, KIND_RAIN);
            let sn = echo_color(lvl, KIND_SNOW);
            assert_ne!(r, sn, "level {lvl}: rain and snow colours must differ");
            assert_ne!(r, [6, 10, 16]);
            assert_ne!(sn, [6, 10, 16]);
            // Weak echo stays bright (sum of channels well above background).
            let sum = |c: [u8; 3]| c[0] as u32 + c[1] as u32 + c[2] as u32;
            assert!(sum(r) > 300, "rain level {lvl} too dim");
            assert!(sum(sn) > 300, "snow level {lvl} too dim");
        }
        assert_eq!(dbz_class(1), "<20");
        assert_eq!(dbz_class(5), "50+");
        assert_eq!(dbz_class(0), "0");
        assert_eq!(echo_color(0, KIND_RAIN), [6, 10, 16]);
    }

    #[test]
    fn kind_heuristic_recognises_snow_blue_and_white_families() {
        assert_eq!(kind_from_rgba([0, 150, 255, 255]), KIND_SNOW);
        assert_eq!(kind_from_rgba([220, 240, 255, 255]), KIND_SNOW);
        assert_eq!(kind_from_rgba([255, 255, 255, 255]), KIND_SNOW);
        assert_eq!(kind_from_rgba([0, 210, 90, 255]), KIND_RAIN);
        assert_eq!(kind_from_rgba([255, 220, 40, 255]), KIND_RAIN);
        assert_eq!(kind_from_rgba([255, 60, 60, 255]), KIND_RAIN);
        assert_eq!(kind_from_rgba([0, 0, 0, 0]), 0);
    }

    #[test]
    fn cell_kind_uses_the_stronger_half_when_kinds_are_known() {
        let view = RadarView::new(49.8951, -97.1384, 2);
        let frame_half = |top_level: u8, top_kind: u8, bot_level: u8, bot_kind: u8| -> SampledFrame {
            let mut segs = vec![None; 4 * 2 * 2];
            let mut levels = vec![0u8; 4 * 2 * 2];
            let mut kinds = vec![0u8; 4 * 2 * 2];
            let set = |segs: &mut Vec<Option<[u8; 4]>>, levels: &mut Vec<u8>, kinds: &mut Vec<u8>, idx: usize, lvl: u8, k: u8| {
                if lvl > 0 {
                    segs[idx] = Some([255, 255, 255, 255]);
                    levels[idx] = lvl;
                    kinds[idx] = k;
                }
            };
            set(&mut segs, &mut levels, &mut kinds, 0, top_level, top_kind);
            set(&mut segs, &mut levels, &mut kinds, 4, bot_level, bot_kind);
            SampledFrame {
                time: 0, is_forecast: false, cols: 4, rows: 2, segs, levels, kinds,
                coarse: vec![0.0; COARSE_W * COARSE_H], cell_km: view.cell_km(),
                km_per_px: 1.0, tile_z: 2, view,
            }
        };
        // top = stronger snow, bottom = weaker rain -> snow
        let f = frame_half(4, KIND_SNOW, 2, KIND_RAIN);
        assert_eq!(f.cell_level(0, 0), 4);
        assert_eq!(f.cell_kind(0, 0), KIND_SNOW);
        // bottom = stronger rain -> rain
        let f = frame_half(1, KIND_SNOW, 3, KIND_RAIN);
        assert_eq!(f.cell_kind(0, 0), KIND_RAIN);
        // no echo -> 0
        let f = frame_half(0, 0, 0, 0);
        assert_eq!(f.cell_level(0, 0), 0);
        assert_eq!(f.cell_kind(0, 0), 0);
    }

    fn analysis_for(track: Track, frames: usize, span_min: i64, motion: Option<(f64, f64)>, eta: Option<f64>, dist: Option<f64>) -> RadarAnalysis {
        let view = RadarView::new(49.8951, -97.1384, 2);
        RadarAnalysis {
            view,
            frame_time: 1000,
            is_forecast: false,
            frame_count: frames,
            frame_span_min: span_min,
            coverage_pct: 10.0,
            max_level: 3,
            at_location_level: 0,
            nearest_km: Some(12.0),
            nearest_bearing_deg: Some(200.0),
            motion_dir_deg: motion.map(|m| m.0),
            motion_speed_kmh: motion.map(|m| m.1),
            precip_distance_km: dist,
            precip_eta_min: eta,
            track,
        }
    }

    #[test]
    fn nowcast_confidence_rewards_frames_motion_and_alignment() {
        let strong = analysis_for(Track::Likely, 6, 40, Some((45.0, 30.0)), Some(25.0), Some(12.0));
        let c = nowcast_confidence(&strong);
        assert_eq!(c.label, "HIGH", "{c:?}");
        assert!(c.score >= 70, "{c:?}");
        assert!(c.track_line.contains("on track"), "{}", c.track_line);
        assert!(c.track_line.contains("northeast"), "{}", c.track_line);
        assert!(c.track_line.contains("ETA 25 min"), "{}", c.track_line);
        assert!(c.reasons.iter().any(|r| r.contains("6 frames")));
        assert!(c.reasons.iter().any(|r| r.contains("lines up")));

        let weak = analysis_for(Track::Possible, 2, 8, None, Some(60.0), Some(40.0));
        let w = nowcast_confidence(&weak);
        assert_eq!(w.label, "LOW", "{w:?}");
        assert!(w.score < 45, "{w:?}");
        assert!(w.reasons.iter().any(|r| r.contains("only 2 frame")));
        assert!(w.reasons.iter().any(|r| r.contains("no clear motion")));
        assert!(w.reasons.iter().any(|r| r.contains("partly")));

        let overhead = analysis_for(Track::AtLocation, 4, 20, Some((90.0, 20.0)), Some(0.0), Some(0.0));
        let o = nowcast_confidence(&overhead);
        assert!(o.score >= 45, "{o:?}");
        assert!(o.track_line.contains("over the location now"));
        let clear = analysis_for(Track::None, 3, 20, None, None, None);
        let cl = nowcast_confidence(&clear);
        assert_eq!(cl.track_line, "No precipitation in view");
        assert!(cl.reasons.iter().any(|r| r.contains("no precipitation in view")));
    }
}
