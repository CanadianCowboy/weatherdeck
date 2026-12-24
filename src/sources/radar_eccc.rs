//! Official radar: ECCC GeoMet WMS "North American radar composite [1 km]".
//!
//! Two layers: `RADAR_1KM_RRAI` (rain rate) and `RADAR_1KM_RSNO` (snow rate).
//! GeoMet does not allow multiple LAYERS in one request, so each frame is two
//! GetMap requests composited here. Images are requested in EPSG:4326 for the
//! current view, with TIME set to an exact product time (6-minute grid).

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::api::rainviewer::{decode_png, Tile};
use crate::config::RadarProduct;
use crate::radar::{
    self, classify_geomet_rgb, RadarView, SampledFrame, COARSE_H, COARSE_W, KIND_RAIN, KIND_SNOW,
};

pub const GEOMET_WMS: &str = "https://geo.weather.gc.ca/geomet";
pub const LAYER_RAIN: &str = "RADAR_1KM_RRAI";
pub const LAYER_SNOW: &str = "RADAR_1KM_RSNO";
/// Animation frames step back two product steps (12 minutes) so every frame
/// time stays on the 6-minute product grid (GeoMet rejects off-grid TIME).
pub const FRAME_STEP_S: i64 = 720;
pub const PRODUCT_STEP_S: i64 = 360;
pub const MAX_FRAMES: usize = 6;
const REQUEST_WIDTH_PX: u32 = 480;

#[derive(Debug, Clone, PartialEq)]
pub struct WmsImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub lat_min: f64,
    pub lat_max: f64,
    pub lon_min: f64,
    pub lon_max: f64,
}

impl WmsImage {
    pub fn from_tile(tile: Tile, lat_min: f64, lat_max: f64, lon_min: f64, lon_max: f64) -> Self {
        WmsImage { width: tile.size, height: tile.size, rgba: tile.rgba, lat_min, lat_max, lon_min, lon_max }
    }

    /// Pixel for a coordinate (equirectangular EPSG:4326), `None` if transparent/outside.
    pub fn sample(&self, lat: f64, lon: f64) -> Option<[u8; 4]> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        if lat < self.lat_min || lat > self.lat_max || lon < self.lon_min || lon > self.lon_max {
            return None;
        }
        let fx = (lon - self.lon_min) / (self.lon_max - self.lon_min) * self.width as f64;
        let fy = (self.lat_max - lat) / (self.lat_max - self.lat_min) * self.height as f64;
        let x = (fx.floor() as i64).clamp(0, self.width as i64 - 1) as u32;
        let y = (fy.floor() as i64).clamp(0, self.height as i64 - 1) as u32;
        let i = ((y * self.width + x) * 4) as usize;
        if i + 3 >= self.rgba.len() {
            return None;
        }
        let px = [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]];
        if px[3] >= 20 {
            Some(px)
        } else {
            None
        }
    }

    /// Overlay `top` on `base` (snow on rain). Same grid required; otherwise the
    /// first available image is returned unchanged.
    pub fn composite(base: Option<WmsImage>, top: Option<WmsImage>) -> Option<WmsImage> {
        match (base, top) {
            (Some(mut b), Some(t)) if b.width == t.width && b.height == t.height && b.rgba.len() == t.rgba.len() => {
                for (bp, tp) in b.rgba.chunks_exact_mut(4).zip(t.rgba.chunks_exact(4)) {
                    if tp[3] >= 20 {
                        bp.copy_from_slice(tp);
                    }
                }
                Some(b)
            }
            (Some(b), _) => Some(b),
            (None, Some(t)) => Some(t),
            (None, None) => None,
        }
    }
}

/// Does the GeoMet North American composite cover this point?
pub fn covers(lat: f64, lon: f64) -> bool {
    (15.0..=85.0).contains(&lat) && (-170.0..=-40.0).contains(&lon)
}

/// lat_min, lat_max, lon_min, lon_max of the current view (3% margin).
pub fn view_bbox_deg(view: &RadarView, cols: usize, rows: usize) -> (f64, f64, f64, f64) {
    let z = 6u8;
    let kpp = radar::km_per_px(view.center_lat, z);
    let (cx, cy) = radar::world_px(view.center_lat, view.center_lon, z);
    let half_w = view.width_km(cols) / 2.0 / kpp;
    let half_h = view.height_km(rows) / 2.0 / kpp;
    let (lat_hi, lon_lo) = radar::px_to_lat_lon(cx - half_w, cy - half_h, z);
    let (lat_lo, lon_hi) = radar::px_to_lat_lon(cx + half_w, cy + half_h, z);
    let dlat = (lat_hi - lat_lo) * 0.03;
    let dlon = (lon_hi - lon_lo) * 0.03;
    (lat_lo - dlat, lat_hi + dlat, lon_lo - dlon, lon_hi + dlon)
}

/// Image size for the WMS request: fixed width, height from the ground aspect.
pub fn image_dims(view: &RadarView, bbox: (f64, f64, f64, f64)) -> (u32, u32) {
    let (lat_min, lat_max, lon_min, lon_max) = bbox;
    let lat_km = (lat_max - lat_min) * 111.32;
    let lon_km = (lon_max - lon_min) * 111.32 * view.center_lat.to_radians().cos().max(0.05);
    let h = (REQUEST_WIDTH_PX as f64 * lat_km / lon_km.max(1.0)).round() as i64;
    let h = h.clamp(48, 1024) as u32;
    (REQUEST_WIDTH_PX, h)
}

pub fn wms_url(layer: &str, time_unix: i64, bbox: (f64, f64, f64, f64), width: u32, height: u32) -> String {
    let (lat_min, lat_max, lon_min, lon_max) = bbox;
    let t = DateTime::from_timestamp(time_unix, 0)
        .unwrap_or_else(Utc::now)
        .format("%Y-%m-%dT%H:%M:%SZ");
    format!(
        "{GEOMET_WMS}?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS={layer}&STYLES=&CRS=EPSG:4326&BBOX={lat_min:.5},{lon_min:.5},{lat_max:.5},{lon_max:.5}&WIDTH={width}&HEIGHT={height}&FORMAT=image/png&TRANSPARENT=TRUE&TIME={t}"
    )
}

/// Candidate product times, newest first: the latest 6-minute step that is
/// already published (one step of publication delay), then every 10 minutes.
pub fn frame_times(now: i64) -> Vec<i64> {
    let base = now.div_euclid(PRODUCT_STEP_S) * PRODUCT_STEP_S - PRODUCT_STEP_S;
    (0..MAX_FRAMES as i64).map(|k| base - k * FRAME_STEP_S).collect()
}

fn is_png(content_type: &str) -> bool {
    content_type.to_lowercase().contains("image/png")
}

fn xml_error_snippet(text: &str) -> String {
    // Pull ServiceException text out of a WMS exception report.
    if let Some(i) = text.find("ServiceException") {
        let tail = &text[i..];
        let msg: String = tail.chars().filter(|c| *c != '<' && *c != '>' && *c != '\n' && *c != '\r').take(160).collect();
        return msg.trim().to_string();
    }
    text.chars().take(120).collect()
}

pub async fn fetch_layer(
    client: &reqwest::Client,
    layer: &str,
    time_unix: i64,
    bbox: (f64, f64, f64, f64),
    width: u32,
    height: u32,
) -> Result<WmsImage, String> {
    let url = wms_url(layer, time_unix, bbox, width, height);
    let resp = client.get(&url).send().await.map_err(|e| format!("GeoMet radar request failed: {e}"))?;
    let status = resp.status();
    let ct = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let bytes = resp.bytes().await.map_err(|e| format!("GeoMet radar read failed: {e}"))?;
    if !status.is_success() {
        return Err(format!("GeoMet radar returned HTTP {}", status.as_u16()));
    }
    if !is_png(&ct) {
        let text = String::from_utf8_lossy(&bytes);
        return Err(format!("GeoMet radar {layer}: {}", xml_error_snippet(&text)));
    }
    let tile = decode_png(&bytes)?;
    let (lat_min, lat_max, lon_min, lon_max) = bbox;
    Ok(WmsImage::from_tile(tile, lat_min, lat_max, lon_min, lon_max))
}

/// The rain and/or snow WMS layers of one frame (per the selected product).
#[derive(Debug, Clone, Default)]
pub struct RadarLayers {
    pub rain: Option<WmsImage>,
    pub snow: Option<WmsImage>,
}

/// Fetch one frame's layers in parallel. `RainProduct::Rain` requests only the
/// rain layer, `Snow` only the snow layer, `Composite` both.
pub async fn fetch_frame_layers(
    client: &reqwest::Client,
    view: &RadarView,
    cols: usize,
    rows: usize,
    time_unix: i64,
    product: RadarProduct,
) -> Result<RadarLayers, String> {
    let bbox = view_bbox_deg(view, cols, rows);
    let (w, h) = image_dims(view, bbox);
    let want_rain = product != RadarProduct::Snow;
    let want_snow = product != RadarProduct::Rain;
    let (rain, snow) = tokio::join!(
        async {
            if want_rain {
                Some(fetch_layer(client, LAYER_RAIN, time_unix, bbox, w, h).await)
            } else {
                None
            }
        },
        async {
            if want_snow {
                Some(fetch_layer(client, LAYER_SNOW, time_unix, bbox, w, h).await)
            } else {
                None
            }
        }
    );
    let mut errs = Vec::new();
    let rain = match rain {
        Some(Ok(r)) => Some(r),
        Some(Err(e)) => {
            errs.push(e);
            None
        }
        None => None,
    };
    let snow = match snow {
        Some(Ok(s)) => Some(s),
        Some(Err(e)) => {
            errs.push(e);
            None
        }
        None => None,
    };
    if rain.is_none() && snow.is_none() {
        return Err(if errs.is_empty() { "GeoMet radar: no layers returned".to_string() } else { errs.join(" | ") });
    }
    Ok(RadarLayers { rain, snow })
}

/// Backwards-compatible wrapper: one WMS image treated as the rain layer.
pub fn sample_wms_frame(
    view: &RadarView,
    cols: usize,
    rows: usize,
    time: i64,
    is_forecast: bool,
    image: Option<&WmsImage>,
) -> SampledFrame {
    sample_wms_layers(view, cols, rows, time, is_forecast, image, None, RadarProduct::Composite)
}

/// Sample rain and snow WMS images onto the character grid. Snow wins where
/// both layers have echo (matching the composite). `product` filters layers.
pub fn sample_wms_layers(
    view: &RadarView,
    cols: usize,
    rows: usize,
    time: i64,
    is_forecast: bool,
    rain: Option<&WmsImage>,
    snow: Option<&WmsImage>,
    product: RadarProduct,
) -> SampledFrame {
    let z = 6u8;
    let kpp = radar::km_per_px(view.center_lat, z);
    let (cx, cy) = radar::world_px(view.center_lat, view.center_lon, z);
    let cell_km = view.cell_km();
    let mut segs = vec![None; rows * 2 * cols];
    let mut levels = vec![0u8; rows * 2 * cols];
    let mut kinds = vec![0u8; rows * 2 * cols];
    let mut coarse = vec![0f32; COARSE_W * COARSE_H];
    let use_rain = product != RadarProduct::Snow;
    let use_snow = product != RadarProduct::Rain;
    for row in 0..rows {
        for col in 0..cols {
            let east = (col as f64 + 0.5 - cols as f64 / 2.0) * cell_km;
            let mut cell_max = 0u8;
            for seg in 0..2 {
                let north = (rows as f64 / 2.0 - (row as f64 + (seg as f64 + 0.5) / 2.0)) * cell_km;
                let (lat, lon) = radar::px_to_lat_lon(cx + east / kpp, cy - north / kpp, z);
                let idx = (row * 2 + seg) * cols + col;
                let snow_px = if use_snow { snow.and_then(|im| im.sample(lat, lon)) } else { None };
                let rain_px = if use_rain { rain.and_then(|im| im.sample(lat, lon)) } else { None };
                let chosen = match (snow_px, rain_px) {
                    (Some(sp), _) => Some((sp, KIND_SNOW)),
                    (None, Some(rp)) => Some((rp, KIND_RAIN)),
                    _ => None,
                };
                if let Some((px, kind)) = chosen {
                    let lvl = classify_geomet_rgb(px);
                    if lvl > 0 {
                        segs[idx] = Some(px);
                        levels[idx] = lvl;
                        kinds[idx] = kind;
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

/// Fetch the last few official radar frames for the current view, oldest first.
/// Each candidate time is tried; a candidate that fails is retried one product
/// step (6 min) earlier, because GeoMet only accepts exact product times.
pub async fn fetch_radar_frames(
    client: &reqwest::Client,
    view: &RadarView,
    cols: usize,
    rows: usize,
    now: i64,
    product: RadarProduct,
) -> Result<Vec<SampledFrame>, String> {
    let candidates = frame_times(now);
    let mut frames: Vec<SampledFrame> = Vec::new();
    let mut last_err = String::from("no radar frames");
    for t in candidates {
        match fetch_frame_layers(client, view, cols, rows, t, product).await {
            Ok(layers) => frames.push(sample_wms_layers(
                view,
                cols,
                rows,
                t,
                false,
                layers.rain.as_ref(),
                layers.snow.as_ref(),
                product,
            )),
            Err(e) => {
                last_err = e;
                if let Ok(layers) = fetch_frame_layers(client, view, cols, rows, t - PRODUCT_STEP_S, product).await {
                    frames.push(sample_wms_layers(
                        view,
                        cols,
                        rows,
                        t - PRODUCT_STEP_S,
                        false,
                        layers.rain.as_ref(),
                        layers.snow.as_ref(),
                        product,
                    ));
                }
            }
        }
    }
    if frames.is_empty() {
        return Err(format!("GeoMet radar unavailable: {last_err}"));
    }
    frames.sort_by_key(|f| f.time);
    Ok(frames)
}

pub fn parse_exception(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    v.get("description").and_then(|d| d.as_str()).map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radar::{GRID_COLS, GRID_ROWS};

    fn winnipeg_view() -> RadarView {
        RadarView::new(49.8951, -97.1384, 2)
    }

    fn solid_image(rgba: [u8; 4], w: u32, h: u32) -> WmsImage {
        WmsImage {
            width: w,
            height: h,
            rgba: rgba.iter().copied().cycle().take((w * h * 4) as usize).collect(),
            lat_min: 49.0,
            lat_max: 51.0,
            lon_min: -99.0,
            lon_max: -95.0,
        }
    }

    #[test]
    fn wms_image_samples_geography() {
        let img = WmsImage {
            width: 4,
            height: 2,
            rgba: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, // top row: lat 50..51
                0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, // bottom row: lat 49..50
            ],
            lat_min: 49.0,
            lat_max: 51.0,
            lon_min: -99.0,
            lon_max: -95.0,
        };
        // Top-left quadrant -> red.
        assert_eq!(img.sample(50.5, -98.5), Some([255, 0, 0, 255]));
        // Top, second column -> green.
        assert_eq!(img.sample(50.5, -97.5), Some([0, 255, 0, 255]));
        // Bottom, second column -> blue.
        assert_eq!(img.sample(49.5, -97.5), Some([0, 0, 255, 255]));
        // Transparent pixel.
        assert_eq!(img.sample(49.5, -98.5), None);
        // Outside bbox.
        assert_eq!(img.sample(55.0, -97.0), None);
        assert_eq!(img.sample(50.5, -90.0), None);
    }

    #[test]
    fn composite_overlays_snow_on_rain() {
        let rain = solid_image([0, 150, 255, 255], 4, 4);
        let mut snow = solid_image([0, 0, 0, 0], 4, 4);
        // Snow only in the first pixel.
        snow.rgba[0..4].copy_from_slice(&[255, 255, 255, 255]);
        let c = WmsImage::composite(Some(rain.clone()), Some(snow)).unwrap();
        assert_eq!(&c.rgba[0..4], &[255, 255, 255, 255]);
        assert_eq!(&c.rgba[4..8], &[0, 150, 255, 255]);
        // Missing layers fall back to the available one.
        assert!(WmsImage::composite(None, None).is_none());
        assert_eq!(WmsImage::composite(None, Some(rain.clone())).unwrap().width, 4);
        assert_eq!(WmsImage::composite(Some(rain.clone()), None).unwrap().width, 4);
        // Mismatched grids: base wins.
        let other = solid_image([1, 2, 3, 255], 9, 9);
        let c = WmsImage::composite(Some(rain), Some(other)).unwrap();
        assert_eq!(c.width, 4);
    }

    #[test]
    fn coverage_and_bbox() {
        assert!(covers(49.9, -97.1));
        assert!(covers(46.9, -96.8));
        assert!(!covers(51.5, -0.1));
        assert!(!covers(-33.9, 151.2));
        let view = winnipeg_view();
        let (lat_min, lat_max, lon_min, lon_max) = view_bbox_deg(&view, GRID_COLS, GRID_ROWS);
        assert!(lat_min < 49.8951 && lat_max > 49.8951);
        assert!(lon_min < -97.1384 && lon_max > -97.1384);
        // 96 cells * 2.5 km = 240 km wide (+ margin) -> roughly 3.1..3.6 deg lon at this latitude.
        let span = lon_max - lon_min;
        assert!(span > 3.0 && span < 3.8, "lon span {span}");
        let (w, h) = image_dims(&view, (lat_min, lat_max, lon_min, lon_max));
        assert_eq!(w, REQUEST_WIDTH_PX);
        // View is 240 km x 65 km; image should be a bit taller than 65/240*480 = 130 (+ margins).
        assert!(h > 110 && h < 180, "h={h}");
    }

    #[test]
    fn url_uses_single_layer_epsg4326_and_time() {
        let bbox = (49.0, 51.0, -99.0, -95.0);
        let t = DateTime::from_timestamp(1_798_110_000, 0).unwrap().timestamp();
        let url = wms_url(LAYER_SNOW, t, bbox, 480, 130);
        assert!(url.starts_with(GEOMET_WMS));
        assert!(url.contains("LAYERS=RADAR_1KM_RSNO"));
        assert!(url.contains("CRS=EPSG:4326"));
        assert!(url.contains("BBOX=49.00000,-99.00000,51.00000,-95.00000"));
        assert!(url.contains("WIDTH=480&HEIGHT=130"));
        assert!(url.contains("FORMAT=image/png"));
        let time_str = DateTime::from_timestamp(t, 0).unwrap().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        assert!(url.contains(&format!("TIME={time_str}")));
        // Only one LAYERS value (GeoMet rejects multiple).
        assert_eq!(url.matches("LAYERS=").count(), 1);
    }

    #[test]
    fn frame_times_are_on_six_minute_grid() {
        // 11:12:20Z -> base is 11:06Z (latest published step), then 10:54, 10:42 ...
        let now = DateTime::parse_from_rfc3339("2026-12-24T11:12:20Z").unwrap().timestamp();
        let times = frame_times(now);
        assert_eq!(times.len(), MAX_FRAMES);
        let first = DateTime::from_timestamp(times[0], 0).unwrap();
        assert_eq!(first.format("%H:%M:%S").to_string(), "11:06:00");
        for w in times.windows(2) {
            assert_eq!(w[0] - w[1], FRAME_STEP_S);
        }
        for t in &times {
            assert_eq!(t.rem_euclid(PRODUCT_STEP_S), 0, "not on 6-min grid: {t}");
        }
    }

    #[test]
    fn samples_wms_frame_like_tile_sampler() {
        let view = winnipeg_view();
        let img = solid_image([255, 255, 255, 255], 8, 4);
        // Fill the image bbox properly around the view.
        let bbox = view_bbox_deg(&view, GRID_COLS, GRID_ROWS);
        let big = WmsImage {
            width: 64,
            height: 32,
            rgba: [255, 240, 150, 255].iter().copied().cycle().take(64 * 32 * 4).collect(),
            lat_min: bbox.0,
            lat_max: bbox.1,
            lon_min: bbox.2,
            lon_max: bbox.3,
        };
        let frame = sample_wms_frame(&view, GRID_COLS, GRID_ROWS, 1000, false, Some(&big));
        assert!(frame.segs.iter().all(|s| s.is_some()));
        assert_eq!(frame.levels.len(), GRID_COLS * GRID_ROWS * 2);
        assert!(frame.cell_level(10, 5) >= 1);
        // Yellow-ish -> level 3 (moderate) per classify_geomet_rgb.
        assert_eq!(frame.cell_level(10, 5), 3);
        // No image -> empty frame.
        let empty = sample_wms_frame(&view, GRID_COLS, GRID_ROWS, 1000, false, None);
        assert!(empty.segs.iter().all(|s| s.is_none()));
        assert_eq!(empty.cell_level(0, 0), 0);
        // The interior of the view maps well inside the image bbox.
        assert!(big.sample(49.8951, -97.1384).is_some());
        let _ = img;
    }

    #[test]
    fn xml_error_snippet_extracts_message() {
        let xml = "<?xml version='1.0' encoding=\"utf-8\"?><ogc:ServiceExceptionReport><ogc:ServiceException code=\"InvalidTime\">Time out of range</ogc:ServiceException></ogc:ServiceExceptionReport>";
        let s = xml_error_snippet(xml);
        assert!(s.contains("Time out of range"), "{s}");
    }

    #[test]
    fn products_filter_rain_and_snow_layers() {
        let view = winnipeg_view();
        let bbox = view_bbox_deg(&view, GRID_COLS, GRID_ROWS);
        let green = [0u8, 200, 100, 255];
        let white = [220u8, 244, 255, 255];
        let rain = WmsImage {
            width: 48,
            height: 26,
            rgba: green.iter().copied().cycle().take(48 * 26 * 4).collect(),
            lat_min: bbox.0, lat_max: bbox.1, lon_min: bbox.2, lon_max: bbox.3,
        };
        // Snow only in the west half of the image.
        let mut snow_rgba = vec![0u8; 48 * 26 * 4];
        for y in 0..26 {
            for x in 0..24 {
                let i = (y * 48 + x) * 4;
                snow_rgba[i..i + 4].copy_from_slice(&white);
            }
        }
        let snow = WmsImage {
            width: 48, height: 26, rgba: snow_rgba,
            lat_min: bbox.0, lat_max: bbox.1, lon_min: bbox.2, lon_max: bbox.3,
        };
        let composite = sample_wms_layers(&view, GRID_COLS, GRID_ROWS, 1000, false, Some(&rain), Some(&snow), RadarProduct::Composite);
        assert_eq!(composite.cells_kind_count(KIND_SNOW) > 50, true, "composite should contain snow cells");
        assert!(composite.cells_kind_count(KIND_RAIN) > 50, "composite should contain rain cells");
        let rain_only = sample_wms_layers(&view, GRID_COLS, GRID_ROWS, 1000, false, Some(&rain), Some(&snow), RadarProduct::Rain);
        assert_eq!(rain_only.cells_kind_count(KIND_SNOW), 0, "rain product must not show snow cells");
        assert!(rain_only.cells_kind_count(KIND_RAIN) > 100);
        let snow_only = sample_wms_layers(&view, GRID_COLS, GRID_ROWS, 1000, false, Some(&rain), Some(&snow), RadarProduct::Snow);
        assert_eq!(snow_only.cells_kind_count(KIND_RAIN), 0, "snow product must not show rain cells");
        assert!(snow_only.cells_kind_count(KIND_SNOW) > 50);
        // Snow-only product without a snow layer is empty (not rain).
        let none = sample_wms_layers(&view, GRID_COLS, GRID_ROWS, 1000, false, Some(&rain), None, RadarProduct::Snow);
        assert_eq!(none.cells_kind_count(KIND_RAIN) + none.cells_kind_count(KIND_SNOW), 0);
    }
}
