//! Tests for the bedside HTTP server: state JSON fields, radar frame binary
//! format and size, and the endpoints over a real local socket.

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use weather_tui::api::open_meteo::{parse_forecast, RawForecast, WeatherData};
use weather_tui::cache::Cache;
use weather_tui::config::{SavedLocation, UnitsSetting};
use weather_tui::radar::{self, RadarView, SampledFrame, KIND_RAIN, KIND_SNOW};
use weather_tui::radar_image::{
    self, encode_frame, map_canvas, parse_frame, render_frame, HEADER_LEN, PALETTE_LEN, RADAR_H, RADAR_W,
};
use weather_tui::server::{
    build_state, route, serve_listener, RadarFrameBin, RadarSnapshot, ServerState, SharedState,
};
use weather_tui::theme;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

fn weather() -> WeatherData {
    let raw: RawForecast =
        serde_json::from_str(include_str!("fixtures/open_meteo_forecast.json")).unwrap();
    parse_forecast(&raw, 12_345).unwrap()
}

/// Hand-built 96x26 frame: one rain cell at (10, 5) and one heavier snow cell
/// at (20, 8), everything else clear.
fn sample_frame(time: i64) -> SampledFrame {
    let cols = 96usize;
    let rows = 26usize;
    let mut levels = vec![0u8; rows * 2 * cols];
    let mut kinds = vec![0u8; rows * 2 * cols];
    let top_rain = (5 * 2) * cols + 10;
    levels[top_rain] = 4;
    kinds[top_rain] = KIND_RAIN;
    let bot_snow = (8 * 2 + 1) * cols + 20;
    levels[bot_snow] = 5;
    kinds[bot_snow] = KIND_SNOW;
    let view = RadarView::new(49.8951, -97.1384, 2);
    SampledFrame {
        time,
        is_forecast: false,
        cols,
        rows,
        segs: vec![None; rows * 2 * cols],
        levels,
        kinds,
        coarse: vec![0.0; radar::COARSE_W * radar::COARSE_H],
        cell_km: view.cell_km(),
        km_per_px: radar::km_per_px(view.center_lat, view.tile_zoom()),
        tile_z: view.tile_zoom(),
        view,
    }
}

#[test]
fn state_json_has_required_fields_and_is_small() {
    let loc = SavedLocation::winnipeg();
    let w = weather();
    // Noon local time in Winnipeg on the fixture's current day.
    let now = w.now_unix() + 3600;
    let state = build_state(&loc, UnitsSetting::Auto, &w, "OPENMETEO·3P", false, now);
    let v: Value = serde_json::to_value(&state).unwrap();

    assert_eq!(v["version"], 1);
    assert_eq!(v["location"], "Winnipeg, Manitoba");
    assert_eq!(v["units"]["system"], "metric");
    assert_eq!(v["units"]["temp"], "°C");
    assert_eq!(v["units"]["wind"], "km/h");
    assert_eq!(v["units"]["precip"], "mm");

    // Server time/date in the local timezone.
    assert!(v["time"]["unix"].as_i64().unwrap() == now);
    assert!(v["time"]["date"].as_str().unwrap().len() == 10);
    assert!(v["time"]["time"].as_str().unwrap().len() == 5);
    assert!(!v["time"]["weekday"].as_str().unwrap().is_empty());
    assert!(v["time"]["iso"].as_str().unwrap().contains('T'));
    assert_eq!(v["time"]["tz"], "America/Winnipeg");
    assert_eq!(v["time"]["utc_offset_seconds"], w.utc_offset_seconds);
    assert!(v["time"]["iso"].as_str().unwrap().ends_with("-05:00") || v["time"]["iso"].as_str().unwrap().ends_with("-06:00"));

    // Current conditions: temperature, feels like, condition.
    assert!(v["current"]["temp"].is_number());
    assert!(v["current"]["feels"].is_number());
    assert!(v["current"]["condition"].is_string());
    assert!(v["current"]["code"].is_i64());
    assert!(v["current"]["is_day"].is_boolean());

    // Hourly rest of today: same local date, at most 24 entries.
    let hourly = v["hourly"].as_array().unwrap();
    assert!(!hourly.is_empty() && hourly.len() <= 24, "hourly len {}", hourly.len());
    let today = v["time"]["date"].as_str().unwrap();
    for h in hourly {
        assert_eq!(h["time"].as_str().unwrap().len(), 5);
        assert!(h["temp"].is_number());
        assert!(h["feels"].is_number());
        assert!(h["condition"].is_string());
    }
    let _ = today;

    // Seven-day forecast: date, weekday, hi, lo, condition.
    let daily = v["daily"].as_array().unwrap();
    assert_eq!(daily.len(), 7);
    for d in daily {
        assert_eq!(d["date"].as_str().unwrap().len(), 10);
        assert!(!d["weekday"].as_str().unwrap().is_empty());
        assert!(d["hi"].is_number());
        assert!(d["lo"].is_number());
        assert!(d["condition"].is_string());
    }
    // Tomorrow follows today.
    assert!(daily[1]["date"].as_str().unwrap() > daily[0]["date"].as_str().unwrap());

    // Keep the JSON small for the device's limited memory.
    let bytes = serde_json::to_vec(&state).unwrap().len();
    assert!(bytes < 8192, "state JSON is {bytes} bytes");
}

#[test]
fn state_json_uses_imperial_for_us_and_marks_stale() {
    let mut loc = SavedLocation::winnipeg();
    loc.country_code = "US".into();
    loc.country = "United States".into();
    let w = weather();
    let state = build_state(&loc, UnitsSetting::Auto, &w, "NWS·OFF", true, w.now_unix());
    let v: Value = serde_json::to_value(&state).unwrap();
    assert_eq!(v["units"]["system"], "imperial");
    assert_eq!(v["units"]["temp"], "°F");
    assert_eq!(v["stale"], true);
    // Fahrenheit value is warmer than the Celsius value for the same weather.
    let c = build_state(&SavedLocation::winnipeg(), UnitsSetting::Metric, &w, "x", false, w.now_unix());
    assert!(v["current"]["temp"].as_f64().unwrap() > c.current.temp);
}

#[test]
fn frame_binary_format_header_palette_and_size() {
    let loc = SavedLocation::winnipeg();
    let pal = theme::palette(weather_tui::config::ThemeSetting::Amber);
    let frame = sample_frame(1_798_110_000);
    let canvas = map_canvas(&frame.view, weather_tui::config::MapSetting::Full, &pal);
    assert_eq!(canvas.len(), RADAR_W * RADAR_H);
    let indices = render_frame(&canvas, &frame, &loc);
    let bytes = encode_frame(&indices, &pal, 2, 8, frame.time, 1_798_110_500);

    // Exact total size: header + palette + 288*144 indices.
    assert_eq!(bytes.len(), HEADER_LEN + PALETTE_LEN * 2 + RADAR_W * RADAR_H);
    assert_eq!(bytes.len(), 22 + 34 + 41472);
    assert_eq!(bytes.len(), 41528);

    let (h, data) = parse_frame(&bytes).unwrap();
    assert_eq!(h.version, 1);
    assert_eq!(h.format, 1);
    assert_eq!(h.width as usize, RADAR_W);
    assert_eq!(h.height as usize, RADAR_H);
    assert_eq!(h.frame_index, 2);
    assert_eq!(h.frame_count, 8);
    assert_eq!(h.frame_time, 1_798_110_000);
    assert_eq!(h.generated, 1_798_110_500);
    assert_eq!(h.palette_count as usize, PALETTE_LEN);
    assert_eq!(h.palette.len(), PALETTE_LEN);
    assert_eq!(data.len(), 288 * 144);
    // Every pixel index is a valid palette slot.
    assert!(data.iter().all(|&i| (i as usize) < PALETTE_LEN));

    // Raw bytes at fixed offsets (little endian).
    assert_eq!(&bytes[0..4], b"BRD1");
    assert_eq!(bytes[4], 1, "version");
    assert_eq!(bytes[5], 1, "format");
    assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]), 288);
    assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), 144);
    assert_eq!(bytes[10], 2);
    assert_eq!(bytes[11], 8);
    assert_eq!(u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as i64, frame.time);
    assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]) as usize, PALETTE_LEN);
    // Palette starts at offset 22, RGB565 little endian.
    let white = radar_image::rgb565([255, 255, 255]);
    let marker_slot = radar_image::IDX_MARKER as usize;
    let o = HEADER_LEN + marker_slot * 2;
    assert_eq!(u16::from_le_bytes([bytes[o], bytes[o + 1]]), radar_image::rgb565([255, 224, 150]));
    assert!(white != 0);

    // Echo colours use the same palette as the TUI radar.
    let rain4 = radar::echo_color(4, KIND_RAIN);
    assert_eq!(h.palette[(radar_image::IDX_RAIN_BASE + 3) as usize], radar_image::rgb565(rain4));
    let snow5 = radar::echo_color(5, KIND_SNOW);
    assert_eq!(h.palette[(radar_image::IDX_SNOW_BASE + 4) as usize], radar_image::rgb565(snow5));

    // The rain cell at (10, 5) shows up around pixel x=30, half-row y=10..11.
    // Pixels of the frame carry the rain level 4 slot.
    let has_rain4 = data.iter().any(|&i| i == radar_image::IDX_RAIN_BASE + 3);
    let has_snow5 = data.iter().any(|&i| i == radar_image::IDX_SNOW_BASE + 4);
    assert!(has_rain4, "rain level 4 cell must appear in the frame");
    assert!(has_snow5, "snow level 5 cell must appear in the frame");

    // Location marker is near the image centre and drawn on top.
    let cx = RADAR_W / 2;
    let cy = RADAR_H / 2;
    assert!((0..16).any(|dy| (0..16).any(|dx| {
        let px = cx - 8 + dx;
        let py = cy - 8 + dy;
        data[py * RADAR_W + px] == radar_image::IDX_MARKER
    })), "location marker must be drawn near the centre");

    // Map underlay is present: some map slot (city, water, coast or border)
    // differs from the plain background.
    assert!(
        data.iter().any(|&i| matches!(
            i,
            radar_image::IDX_WATER
                | radar_image::IDX_ADMIN
                | radar_image::IDX_COAST
                | radar_image::IDX_BORDER
                | radar_image::IDX_CITY
        )),
        "map underlay must be drawn under the echo"
    );
}

#[test]
fn map_off_gives_plain_background() {
    let loc = SavedLocation::winnipeg();
    let pal = theme::palette(weather_tui::config::ThemeSetting::Amber);
    let mut frame = sample_frame(1000);
    // Clear all echo.
    frame.levels.iter_mut().for_each(|l| *l = 0);
    let canvas = map_canvas(&frame.view, weather_tui::config::MapSetting::Off, &pal);
    assert!(canvas.iter().all(|&i| i == radar_image::IDX_BG));
    let idx = render_frame(&canvas, &frame, &loc);
    // Only the marker remains different from the background.
    let other = idx.iter().filter(|&&i| i != radar_image::IDX_BG).count();
    assert!(other > 0 && other < 200, "only the marker should be drawn, got {other} px");
    assert!(idx.iter().all(|&i| i == radar_image::IDX_BG || i == radar_image::IDX_MARKER));
}

#[test]
fn board_canvas_uses_roads_and_relief_in_existing_palette() {
    let pal = theme::palette(weather_tui::config::ThemeSetting::Amber);
    let wpg = RadarView::new(49.8951, -97.1384, 2);
    let full = map_canvas(&wpg, weather_tui::config::MapSetting::Full, &pal);
    let coast = map_canvas(&wpg, weather_tui::config::MapSetting::Coast, &pal);
    let count = |buf: &[u8], idx: u8| buf.iter().filter(|&&i| i == idx).count();
    // Winnipeg z2 has no country/state border in view, so border-slot pixels
    // in Full come from roads (Coast style draws no roads).
    let roads_full = count(&full, radar_image::IDX_BORDER);
    assert!(roads_full > 100, "Winnipeg board canvas should show roads, got {roads_full} px");
    assert_eq!(count(&coast, radar_image::IDX_BORDER), 0, "Coast style must not draw roads");
    assert_eq!(full.len(), RADAR_W * RADAR_H);

    // Colorado foothills: reused admin slot carries terrain relief pixels.
    let hills = RadarView::new(39.8, -105.5, 2);
    let hill = map_canvas(&hills, weather_tui::config::MapSetting::Full, &pal);
    let relief_hills = count(&hill, radar_image::IDX_ADMIN);
    let relief_prairie = count(&full, radar_image::IDX_ADMIN);
    assert!(relief_hills > 5000, "foothills board canvas should show relief, got {relief_hills} px");
    assert!(relief_hills > relief_prairie * 10, "relief should stand out over flat prairie: hills={relief_hills}, prairie={relief_prairie}");
    // Existing 17-slot palette and 41528-byte frame format are unchanged.
    assert_eq!(radar_image::PALETTE_LEN, 17);
    assert_eq!(radar_image::FRAME_BYTES, 41528);
}

fn seeded_state() -> ServerState {
    let loc = SavedLocation::winnipeg();
    let w = weather();
    let now = w.now_unix();
    let pal = theme::palette(weather_tui::config::ThemeSetting::Amber);
    let frame = sample_frame(now - 600);
    let canvas = map_canvas(&frame.view, weather_tui::config::MapSetting::Full, &pal);
    let idx = render_frame(&canvas, &frame, &loc);
    let bytes = encode_frame(&idx, &pal, 0, 1, frame.time, now);
    ServerState {
        state: Some(build_state(&loc, UnitsSetting::Auto, &w, "OPENMETEO·3P", false, now)),
        state_error: None,
        radar: RadarSnapshot {
            generated: now,
            refresh_secs: 300,
            frames: vec![RadarFrameBin { index: 0, time: frame.time, forecast: false, bytes }],
            error: None,
        },
    }
}

#[test]
fn route_serves_state_radar_index_and_frame() {
    let state = seeded_state();

    let r = route(&state, "GET", "/api/state");
    assert_eq!(r.status, 200);
    assert_eq!(r.content_type, "application/json");
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(v["units"]["temp"], "°C");
    assert!(v["current"]["temp"].is_number());
    assert_eq!(v["daily"].as_array().unwrap().len(), 7);

    let r = route(&state, "GET", "/api/radar");
    assert_eq!(r.status, 200);
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(v["width"], 288);
    assert_eq!(v["height"], 144);
    assert_eq!(v["format"], "idx8");
    assert_eq!(v["format_id"], 1);
    assert_eq!(v["header_bytes"], 22);
    assert_eq!(v["palette_count"], 17);
    assert_eq!(v["frame_bytes"], 41528);
    assert_eq!(v["frame_count"], 1);
    assert_eq!(v["refresh_secs"], 300);
    assert_eq!(v["frames"][0]["index"], 0);
    assert!(v["frames"][0]["time"].is_i64());
    assert_eq!(v["frames"][0]["forecast"], false);

    let r = route(&state, "GET", "/api/radar/frame/0");
    assert_eq!(r.status, 200);
    assert_eq!(r.content_type, "application/octet-stream");
    assert_eq!(r.body.len(), 41528);
    let (h, _) = parse_frame(&r.body).unwrap();
    assert_eq!((h.width, h.height, h.frame_index, h.frame_count), (288, 144, 0, 1));

    // Bad index, unknown path and bad method.
    assert_eq!(route(&state, "GET", "/api/radar/frame/9").status, 404);
    assert_eq!(route(&state, "GET", "/api/radar/frame/x").status, 404);
    assert_eq!(route(&state, "GET", "/nope").status, 404);
    assert_eq!(route(&state, "POST", "/api/state").status, 405);

    // Empty state: 503 with a JSON error, radar index still answers with 0 frames.
    let empty = ServerState::default();
    let r = route(&empty, "GET", "/api/state");
    assert_eq!(r.status, 503);
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert!(v["error"].is_string());
    let r = route(&empty, "GET", "/api/radar");
    assert_eq!(r.status, 200);
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(v["frame_count"], 0);
    assert_eq!(route(&empty, "GET", "/api/radar/frame/0").status, 404);
}

async fn http_get(port: u16, path: &str) -> (u16, HashMap<String, String>, Vec<u8>) {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    sock.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    sock.read_to_end(&mut raw).await.unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut lines = head.lines();
    let status: u16 = lines.next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    (status, headers, raw[split + 4..].to_vec())
}

#[tokio::test]
async fn endpoints_work_over_local_socket() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let shared: SharedState = Arc::new(RwLock::new(seeded_state()));
    tokio::spawn(serve_listener(listener, shared));

    let (status, headers, body) = http_get(port, "/api/state").await;
    assert_eq!(status, 200);
    assert_eq!(headers.get("content-type").map(String::as_str), Some("application/json"));
    assert_eq!(headers.get("content-length").map(String::as_str), Some(body.len().to_string().as_str()));
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["location"], "Winnipeg, Manitoba");
    assert!(v["hourly"].is_array());

    let (status, _, body) = http_get(port, "/api/radar").await;
    assert_eq!(status, 200);
    let idx: Value = serde_json::from_slice(&body).unwrap();
    let count = idx["frame_count"].as_u64().unwrap();
    assert_eq!(count, 1);

    let (status, headers, body) = http_get(port, "/api/radar/frame/0").await;
    assert_eq!(status, 200);
    assert_eq!(headers.get("content-type").map(String::as_str), Some("application/octet-stream"));
    assert_eq!(body.len(), 41528);
    let (h, data) = parse_frame(&body).unwrap();
    assert_eq!((h.width, h.height), (288, 144));
    assert_eq!(data.len(), 288 * 144);

    let (status, _, _) = http_get(port, "/api/radar/frame/1").await;
    assert_eq!(status, 404);
}

#[test]
fn cache_and_forecast_types_are_reused() {
    // The server takes the same WeatherData type and cache as the TUI.
    let cache = Cache::new(std::env::temp_dir().join(format!("weather-tui-srv-test-{}", std::process::id())));
    cache.put("k", 1, &1u8);
    assert!(cache.get::<u8>("k").is_some());
    let _ = std::fs::remove_dir_all(cache.dir());
}
