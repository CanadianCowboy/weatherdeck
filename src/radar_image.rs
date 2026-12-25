//! Pre-rendered radar frames for the bedside device (288x144 pixels).
//!
//! The device has no PSNG decoder, no PSRAM and little free RAM. The app
//! renders the radar picture here at the exact device area size and sends it
//! as one small header plus 8-bit palette indices, one byte per pixel. The
//! device reads the palette into a 17-entry RGB565 table once and streams the
//! pixel rows straight to the panel.
//!
//! Colours and map underlay match the TUI radar screen:
//! * echo colours: `radar::echo_color` (rain and snow ramps, levels 1..5)
//! * map underlay: Natural Earth data plus ETOPO 2022 relief and roads
//!   (`mapdata`), reusing palette slots 2 and 4 so the fixed 17-colour
//!   format and 41528-byte frame size do not change
//! * background: the active theme background
//! * location marker: the theme bright colour
//!
//! The view uses the same centre and zoom as the TUI radar (`RadarView`).
//! One pixel covers one third of a TUI radar cell, so 288 px across spans the
//! same ground distance as the 96-cell TUI grid.

use ratatui::style::Color;

use crate::config::{MapSetting, SavedLocation};
use crate::mapdata::{self, MapKind};
use crate::radar::{self, RadarView, SampledFrame, KIND_SNOW};
use crate::theme::Palette;

pub const RADAR_W: usize = 288;
pub const RADAR_H: usize = 144;

/// Header magic, four ASCII bytes: "BRD1".
pub const MAGIC: &[u8; 4] = b"BRD1";
pub const VERSION: u8 = 1;
/// Format 1 = 8-bit palette index, one byte per pixel, row-major.
pub const FORMAT_IDX8: u8 = 1;
/// Bytes before the palette: magic(4) version(1) format(1) width(2) height(2)
/// frame_index(1) frame_count(1) frame_time(4) generated(4) palette_count(2).
pub const HEADER_LEN: usize = 22;

// Palette slot numbers. These are fixed for format 1 so firmware can use
// named constants, but the palette colours are always sent in the header.
pub const IDX_BG: u8 = 0;
pub const IDX_WATER: u8 = 1;
pub const IDX_ADMIN: u8 = 2;
pub const IDX_COAST: u8 = 3;
pub const IDX_BORDER: u8 = 4;
pub const IDX_CITY: u8 = 5;
pub const IDX_MARKER: u8 = 6;
/// Rain echo levels 1..5 use slots 7..11.
pub const IDX_RAIN_BASE: u8 = 7;
/// Snow echo levels 1..5 use slots 12..16.
pub const IDX_SNOW_BASE: u8 = 12;
pub const PALETTE_LEN: usize = 17;

/// Bytes for one complete frame: header + palette + pixel indices.
pub const FRAME_BYTES: usize = HEADER_LEN + PALETTE_LEN * 2 + RADAR_W * RADAR_H;

fn rgb(c: Color) -> [u8; 3] {
    match c {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => [0, 0, 0],
    }
}

/// Convert 8-bit RGB to RGB565 (5 bits red, 6 bits green, 5 bits blue).
pub fn rgb565(rgb: [u8; 3]) -> u16 {
    (((rgb[0] as u16) >> 3) << 11) | (((rgb[1] as u16) >> 2) << 5) | ((rgb[2] as u16) >> 3)
}

/// Fixed palette for format 1. The same palette is written into every frame
/// header so the device does not need a hard-coded colour table.
pub fn palette(pal: &Palette) -> [[u8; 3]; PALETTE_LEN] {
    let mut p = [[0u8; 3]; PALETTE_LEN];
    p[IDX_BG as usize] = rgb(pal.black);
    p[IDX_WATER as usize] = [2, 22, 38];
    p[IDX_ADMIN as usize] = [96, 84, 58];
    p[IDX_COAST as usize] = [72, 152, 192];
    p[IDX_BORDER as usize] = [158, 124, 70];
    p[IDX_CITY as usize] = [208, 172, 102];
    p[IDX_MARKER as usize] = rgb(pal.bright);
    for level in 1..=5u8 {
        p[(IDX_RAIN_BASE + level - 1) as usize] = radar::echo_color(level, radar::KIND_RAIN);
        p[(IDX_SNOW_BASE + level - 1) as usize] = radar::echo_color(level, KIND_SNOW);
    }
    p
}

/// Ground kilometres per device pixel. One pixel is a third of a TUI radar
/// cell, so the 288-pixel-wide picture covers the same width as 96 cells.
pub fn km_per_px(view: &RadarView) -> f64 {
    view.cell_km() / 3.0
}

struct PixelMap<'a> {
    view: &'a RadarView,
    km_px: f64,
    coslat: f64,
    lat_lo: f64,
    lat_hi: f64,
    lon_lo: f64,
    lon_hi: f64,
}

impl<'a> PixelMap<'a> {
    fn new(view: &'a RadarView) -> Self {
        let km_px = km_per_px(view);
        let coslat = view.center_lat.to_radians().cos().max(0.15);
        let half_h = RADAR_H as f64 / 2.0 * km_px;
        let half_w = RADAR_W as f64 / 2.0 * km_px;
        let lat_margin = half_h / 111.32 + 1.0;
        let lon_margin = half_w / (111.32 * coslat) + 1.0;
        PixelMap {
            view,
            km_px,
            coslat,
            lat_lo: view.center_lat - lat_margin,
            lat_hi: view.center_lat + lat_margin,
            lon_lo: view.center_lon - lon_margin,
            lon_hi: view.center_lon + lon_margin,
        }
    }

    /// Pixel position (may be outside the image) of a geographic point.
    fn project(&self, lat: f64, lon: f64) -> (f64, f64) {
        let mut dlon = lon - self.view.center_lon;
        while dlon > 180.0 {
            dlon -= 360.0;
        }
        while dlon < -180.0 {
            dlon += 360.0;
        }
        let east = dlon * 111.32 * self.coslat;
        let north = (lat - self.view.center_lat) * 111.32;
        (
            RADAR_W as f64 / 2.0 + east / self.km_px,
            RADAR_H as f64 / 2.0 - north / self.km_px,
        )
    }

    /// Geographic position of the centre of pixel (px, py).
    fn unproject(&self, px: usize, py: usize) -> (f64, f64) {
        let east = (px as f64 + 0.5 - RADAR_W as f64 / 2.0) * self.km_px;
        let north = (RADAR_H as f64 / 2.0 - (py as f64 + 0.5)) * self.km_px;
        let lat = (self.view.center_lat + north / 111.32).clamp(-85.0, 85.0);
        let lon = radar::wrap_lon(self.view.center_lon + east / (111.32 * self.coslat));
        (lat, lon)
    }
}

fn set_px(buf: &mut [u8], x: i32, y: i32, idx: u8) {
    if x >= 0 && y >= 0 && (x as usize) < RADAR_W && (y as usize) < RADAR_H {
        buf[y as usize * RADAR_W + x as usize] = idx;
    }
}

fn draw_line(buf: &mut [u8], x0: i32, y0: i32, x1: i32, y1: i32, idx: u8) {
    let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
    let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
    let mut err = dx + dy;
    let (mut x, mut y) = (x0, y0);
    loop {
        set_px(buf, x, y, idx);
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

fn map_index(kind: MapKind) -> u8 {
    match kind {
        // The board palette is fixed at 17 slots; reuse the dim admin/border
        // slots for terrain relief and roads. Echo colours sit above both.
        MapKind::Relief => IDX_ADMIN,
        MapKind::Road => IDX_BORDER,
        MapKind::Water => IDX_WATER,
        MapKind::Admin1 => IDX_ADMIN,
        MapKind::Coast => IDX_COAST,
        MapKind::Border => IDX_BORDER,
        MapKind::City => IDX_CITY,
    }
}

fn draw_polyline_pixels(buf: &mut [u8], pm: &PixelMap<'_>, line: &[(f32, f32)], idx: u8) {
    for seg in line.windows(2) {
        let (x0, y0) = (seg[0].0 as f64, seg[0].1 as f64);
        let (x1, y1) = (seg[1].0 as f64, seg[1].1 as f64);
        if (x0 < pm.lon_lo && x1 < pm.lon_lo)
            || (x0 > pm.lon_hi && x1 > pm.lon_hi)
            || (y0 < pm.lat_lo && y1 < pm.lat_lo)
            || (y0 > pm.lat_hi && y1 > pm.lat_hi)
        {
            continue;
        }
        // Split long segments so wrap-around and clipping stay correct.
        let steps = ((x1 - x0).abs().max((y1 - y0).abs()) / 0.5).ceil().max(1.0) as usize;
        let mut prev: Option<(i32, i32)> = None;
        for k in 0..=steps {
            let t = k as f64 / steps as f64;
            let (px, py) = pm.project(y0 + (y1 - y0) * t, x0 + (x1 - x0) * t);
            let p = (px.round() as i32, py.round() as i32);
            if let Some(q) = prev {
                draw_line(buf, q.0, q.1, p.0, p.1, idx);
            }
            prev = Some(p);
        }
    }
}

/// Rasterise the map underlay for `view` into a palette-index buffer.
/// Lakes are filled first, then terrain hillshade and roads, then coastlines,
/// state/province lines, borders and city dots, in the same priority order as
/// the TUI radar. Relief and roads reuse the existing admin/border slots so
/// the device palette format stays exactly 17 entries.
pub fn map_canvas(view: &RadarView, style: MapSetting, pal: &Palette) -> Vec<u8> {
    let _ = pal; // background slot 0 already carries the theme colour
    let mut buf = vec![IDX_BG; RADAR_W * RADAR_H];
    let map = mapdata::embedded();
    let pm = PixelMap::new(view);
    if style == MapSetting::Off {
        return buf;
    }

    // 1. Lakes: filled water polygons (point-in-polygon on pixel centres).
    for feature in &map.lakes {
        let mut b = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for ring in feature {
            for &(lo, la) in ring {
                b.0 = b.0.min(lo as f64);
                b.1 = b.1.max(lo as f64);
                b.2 = b.2.min(la as f64);
                b.3 = b.3.max(la as f64);
            }
        }
        if b.1 < pm.lon_lo || b.0 > pm.lon_hi || b.3 < pm.lat_lo || b.2 > pm.lat_hi {
            continue;
        }
        let (ax, ay) = pm.project(b.2, b.0);
        let (bx, by) = pm.project(b.3, b.1);
        let xmin = (ax.min(bx).floor() as i64 - 1).clamp(0, RADAR_W as i64 - 1) as usize;
        let xmax = (ax.max(bx).ceil() as i64 + 1).clamp(0, RADAR_W as i64 - 1) as usize;
        let ymin = (ay.min(by).floor() as i64 - 1).clamp(0, RADAR_H as i64 - 1) as usize;
        let ymax = (ay.max(by).ceil() as i64 + 1).clamp(0, RADAR_H as i64 - 1) as usize;
        for py in ymin..=ymax {
            for px in xmin..=xmax {
                let (lat, lon) = pm.unproject(px, py);
                if mapdata::point_in_rings(feature, lon, lat) {
                    buf[py * RADAR_W + px] = IDX_WATER;
                }
            }
        }
    }

    let detail = matches!(style, MapSetting::Borders | MapSetting::Full);
    if detail {
        // 2. Hillshade relief: dim pixels on slopes, skipped on water and
        // flat prairie. Reuses IDX_ADMIN; roads and lines draw over it.
        let step_km = (pm.km_px * 2.0).max(1.0);
        for py in 0..RADAR_H {
            for px in 0..RADAR_W {
                let idx = py * RADAR_W + px;
                if buf[idx] == IDX_WATER {
                    continue;
                }
                let (lat, lon) = pm.unproject(px, py);
                if map.relief_shade(lat, lon, step_km).is_some() {
                    buf[idx] = IDX_ADMIN;
                }
            }
        }
        // 3. Roads: one-pixel dim lines, visibility grows with radar zoom.
        let limit = mapdata::road_zoom_limit(view.zoom);
        for road in &map.roads {
            if road.min_zoom > limit || road.pts.len() < 2 {
                continue;
            }
            draw_polyline_pixels(&mut buf, &pm, &road.pts, IDX_BORDER);
        }
    }

    // 4. Line layers, in priority order: coast, then admin lines, then borders.
    let mut lines: Vec<(&[Vec<(f32, f32)>], u8)> = vec![(&map.coast, IDX_COAST)];
    if detail {
        lines.push((&map.admin1, IDX_ADMIN));
        lines.push((&map.borders, IDX_BORDER));
    }
    for (polylines, idx) in lines {
        for line in polylines {
            draw_polyline_pixels(&mut buf, &pm, line, idx);
        }
    }

    // 5. City dots for the full style.
    if style == MapSetting::Full {
        for city in &map.cities {
            let (lat, lon) = (city.lat as f64, city.lon as f64);
            if lat < pm.lat_lo || lat > pm.lat_hi || lon < pm.lon_lo || lon > pm.lon_hi {
                continue;
            }
            let (px, py) = pm.project(lat, lon);
            let (x, y) = (px.round() as i32, py.round() as i32);
            for dy in 0..2 {
                for dx in 0..2 {
                    set_px(&mut buf, x + dx, y + dy, map_index(MapKind::City));
                }
            }
        }
    }
    buf
}

/// Overlay one radar frame's echo on a copy of the map canvas and add the
/// location marker on top. Echo cells are upsampled from the TUI sampling
/// grid (96x26 cells, two half-cells per cell) with nearest-neighbour lookup.
pub fn render_frame(canvas: &[u8], frame: &SampledFrame, loc: &SavedLocation) -> Vec<u8> {
    let mut buf = canvas.to_vec();
    let cols = frame.cols.max(1);
    let half_rows = frame.rows.max(1) * 2;
    for py in 0..RADAR_H {
        let hy = py * half_rows / RADAR_H;
        for px in 0..RADAR_W {
            let gx = px * cols / RADAR_W;
            let idx = hy * cols + gx;
            let level = frame.half_level(idx).min(5);
            if level == 0 {
                continue;
            }
            let kind = frame.half_kind(idx);
            buf[py * RADAR_W + px] = if kind == KIND_SNOW {
                IDX_SNOW_BASE + level - 1
            } else {
                IDX_RAIN_BASE + level - 1
            };
        }
    }

    // Location marker: ring of radius 6 px plus a 3x3 centre dot.
    let pm = PixelMap::new(&frame.view);
    let (mx, my) = pm.project(loc.latitude, loc.longitude);
    let (cx, cy) = (mx.round() as i32, my.round() as i32);
    for dy in -7..=7 {
        for dx in -7..=7 {
            let d2 = dx * dx + dy * dy;
            if (25..=49).contains(&d2) || d2 <= 2 {
                set_px(&mut buf, cx + dx, cy + dy, IDX_MARKER);
            }
        }
    }
    buf
}

/// Build the complete binary frame: header, palette (RGB565 little endian),
/// then `RADAR_W * RADAR_H` palette indices row-major from top-left.
pub fn encode_frame(
    indices: &[u8],
    pal: &Palette,
    frame_index: u8,
    frame_count: u8,
    frame_time: i64,
    generated: i64,
) -> Vec<u8> {
    assert_eq!(indices.len(), RADAR_W * RADAR_H, "frame must be {RADAR_W}x{RADAR_H}");
    let mut out = Vec::with_capacity(FRAME_BYTES);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(FORMAT_IDX8);
    out.extend_from_slice(&(RADAR_W as u16).to_le_bytes());
    out.extend_from_slice(&(RADAR_H as u16).to_le_bytes());
    out.push(frame_index);
    out.push(frame_count);
    out.extend_from_slice(&(frame_time.max(0) as u32).to_le_bytes());
    out.extend_from_slice(&(generated.max(0) as u32).to_le_bytes());
    out.extend_from_slice(&(PALETTE_LEN as u16).to_le_bytes());
    for c in palette(pal) {
        out.extend_from_slice(&rgb565(c).to_le_bytes());
    }
    out.extend_from_slice(indices);
    out
}

/// Parsed frame header, used by tests and handy for tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameHeader {
    pub version: u8,
    pub format: u8,
    pub width: u16,
    pub height: u16,
    pub frame_index: u8,
    pub frame_count: u8,
    pub frame_time: i64,
    pub generated: i64,
    pub palette_count: u16,
    pub palette: Vec<u16>,
}

/// Read and check a frame produced by `encode_frame`.
pub fn parse_frame(bytes: &[u8]) -> Result<(FrameHeader, &[u8]), String> {
    if bytes.len() < HEADER_LEN || &bytes[..4] != MAGIC {
        return Err("bad frame magic or short header".into());
    }
    let h = FrameHeader {
        version: bytes[4],
        format: bytes[5],
        width: u16::from_le_bytes([bytes[6], bytes[7]]),
        height: u16::from_le_bytes([bytes[8], bytes[9]]),
        frame_index: bytes[10],
        frame_count: bytes[11],
        frame_time: u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as i64,
        generated: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as i64,
        palette_count: u16::from_le_bytes([bytes[20], bytes[21]]),
        palette: Vec::new(),
    };
    if h.version != VERSION || h.format != FORMAT_IDX8 {
        return Err(format!("unsupported frame version/format {}/{}", h.version, h.format));
    }
    let pal_end = HEADER_LEN + h.palette_count as usize * 2;
    if bytes.len() < pal_end {
        return Err("frame shorter than palette".into());
    }
    let mut palette = Vec::with_capacity(h.palette_count as usize);
    for i in 0..h.palette_count as usize {
        let o = HEADER_LEN + i * 2;
        palette.push(u16::from_le_bytes([bytes[o], bytes[o + 1]]));
    }
    let mut h = h;
    h.palette = palette;
    let data = &bytes[pal_end..];
    if data.len() != h.width as usize * h.height as usize {
        return Err(format!(
            "frame pixel data is {} bytes, expected {}",
            data.len(),
            h.width as usize * h.height as usize
        ));
    }
    Ok((h, data))
}
