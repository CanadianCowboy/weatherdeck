//! Local HTTP server for the bedside display (`weather-tui --serve`).
//!
//! Serves the same data the TUI shows, on the local network only:
//!
//! * `GET /api/state`           - small JSON: current, rest-of-today hourly,
//!                                7-day forecast, server time/date, units, place
//! * `GET /api/radar`           - JSON: frame count, frame times, image format
//! * `GET /api/radar/frame/<i>` - one pre-rendered 288x144 radar frame
//!                                (header + RGB565 palette + 8-bit indices)
//!
//! Forecasts come from `sources::fetch_forecast_sources`, radar from
//! `radar_fetch::build_radar`: the same fetch, cache and colours as the TUI.
//! Nothing here writes to the board. No keys or network details are stored.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;

use crate::api::now_unix;
use crate::api::open_meteo::WeatherData;
use crate::app::RadarRequest;
use crate::cache::Cache;
use crate::config::{Config, SavedLocation, UnitsSetting};
use crate::crosscheck;
use crate::radar::RadarView;
use crate::radar_fetch;
use crate::radar_image::{self, FRAME_BYTES, RADAR_H, RADAR_W};
use crate::sources;
use crate::theme;
use crate::units::Units;
use crate::wmo;

/// Default listen port for `--serve`.
pub const DEFAULT_PORT: u16 = 8765;
/// Keep the device frame count modest (8 frames).
pub const MAX_DEVICE_FRAMES: usize = 8;

// ---------- State JSON ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UnitsJson {
    pub system: String,
    pub temp: String,
    pub wind: String,
    pub precip: String,
    pub snow: String,
    pub distance: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TimeJson {
    /// Unix seconds (UTC).
    pub unix: i64,
    /// Local time at the place, ISO 8601 with offset.
    pub iso: String,
    pub date: String,
    pub time: String,
    pub weekday: String,
    pub tz: String,
    pub utc_offset_seconds: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CurrentJson {
    pub temp: f64,
    pub feels: f64,
    pub condition: String,
    pub code: i64,
    pub is_day: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub humidity: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wind: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wind_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HourJson {
    pub time: String,
    pub temp: f64,
    pub feels: f64,
    pub code: i64,
    pub condition: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pop: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DayJson {
    pub date: String,
    pub weekday: String,
    pub hi: f64,
    pub lo: f64,
    pub code: i64,
    pub condition: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatePayload {
    pub version: u8,
    pub location: String,
    pub units: UnitsJson,
    pub time: TimeJson,
    pub current: CurrentJson,
    /// Hourly entries for the rest of the local day (up to 24).
    pub hourly: Vec<HourJson>,
    /// Seven days starting today.
    pub daily: Vec<DayJson>,
    pub source: String,
    pub stale: bool,
}

/// Round to 1 decimal place and keep JSON valid when a value is missing.
fn num(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10.0).round() / 10.0
    } else {
        0.0
    }
}

fn offset_string(secs: i64) -> String {
    let sign = if secs < 0 { '-' } else { '+' };
    let a = secs.abs();
    format!("{sign}{:02}:{:02}", a / 3600, (a % 3600) / 60)
}

/// Build the state JSON for the device from one shared `WeatherData`.
/// All temperatures and speeds are already converted to the display units.
pub fn build_state(
    loc: &SavedLocation,
    units_setting: UnitsSetting,
    weather: &WeatherData,
    source: &str,
    stale: bool,
    now_unix: i64,
) -> StatePayload {
    let units = Units::for_location(units_setting, loc);
    let system = match units.system {
        crate::units::UnitSystem::Metric => "metric",
        crate::units::UnitSystem::Imperial => "imperial",
    };
    let (precip, snow) = match units.system {
        crate::units::UnitSystem::Metric => ("mm", "cm"),
        crate::units::UnitSystem::Imperial => ("in", "in"),
    };
    let offset = weather.utc_offset_seconds;
    let local = chrono::DateTime::from_timestamp(now_unix + offset, 0)
        .map(|d| d.naive_utc())
        .unwrap_or(weather.current.time);
    let tz = if loc.timezone.is_empty() { weather.timezone.clone() } else { loc.timezone.clone() };
    let today = local.date();

    let c = &weather.current;
    let current = CurrentJson {
        temp: num(units.temp_value(c.temp_c)),
        feels: num(units.temp_value(c.feels_c)),
        condition: wmo::describe(c.code).to_string(),
        code: c.code,
        is_day: c.is_day,
        humidity: c.humidity.map(num),
        wind: Some(num(units.wind_value(c.wind_kmh))),
        wind_dir: Some(crate::units::compass(c.wind_dir_deg).to_string()),
    };

    let hourly: Vec<HourJson> = weather
        .next_hours(weather.hourly.len())
        .iter()
        .filter(|h| h.time.date() == today)
        .take(24)
        .map(|h| HourJson {
            time: h.time.format("%H:%M").to_string(),
            temp: num(units.temp_value(h.temp_c)),
            feels: num(units.temp_value(h.feels_c)),
            code: h.code,
            condition: wmo::describe(h.code).to_string(),
            pop: h.precip_prob.map(num),
        })
        .collect();

    let daily: Vec<DayJson> = weather
        .upcoming_days()
        .into_iter()
        .take(7)
        .map(|d| DayJson {
            date: d.date.format("%Y-%m-%d").to_string(),
            weekday: d.date.format("%a").to_string(),
            hi: num(units.temp_value(d.tmax_c)),
            lo: num(units.temp_value(d.tmin_c)),
            code: d.code,
            condition: wmo::describe(d.code).to_string(),
        })
        .collect();

    StatePayload {
        version: 1,
        location: loc.label(),
        units: UnitsJson {
            system: system.to_string(),
            temp: units.temp_unit().to_string(),
            wind: units.wind_unit().to_string(),
            precip: precip.to_string(),
            snow: snow.to_string(),
            distance: units.distance_unit().to_string(),
        },
        time: TimeJson {
            unix: now_unix,
            iso: format!("{}T{}{}", local.format("%Y-%m-%d"), local.format("%H:%M:%S"), offset_string(offset)),
            date: local.format("%Y-%m-%d").to_string(),
            time: local.format("%H:%M").to_string(),
            weekday: local.format("%a").to_string(),
            tz,
            utc_offset_seconds: offset,
        },
        current,
        hourly,
        daily,
        source: source.to_string(),
        stale,
    }
}

// ---------- Radar snapshot ----------

#[derive(Debug, Clone)]
pub struct RadarFrameBin {
    pub index: u8,
    pub time: i64,
    pub forecast: bool,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct RadarSnapshot {
    pub generated: i64,
    pub refresh_secs: u32,
    pub frames: Vec<RadarFrameBin>,
    pub error: Option<String>,
}

impl Default for RadarSnapshot {
    fn default() -> Self {
        RadarSnapshot { generated: 0, refresh_secs: 0, frames: Vec::new(), error: None }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ServerState {
    pub state: Option<StatePayload>,
    pub state_error: Option<String>,
    pub radar: RadarSnapshot,
}

pub type SharedState = Arc<RwLock<ServerState>>;

#[derive(Debug, Serialize)]
struct FrameInfoJson {
    index: u8,
    time: i64,
    forecast: bool,
}

#[derive(Debug, Serialize)]
struct RadarIndexJson {
    width: usize,
    height: usize,
    format: &'static str,
    format_id: u8,
    header_bytes: usize,
    palette_count: usize,
    frame_bytes: usize,
    frame_count: usize,
    refresh_secs: u32,
    generated: i64,
    frames: Vec<FrameInfoJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn radar_index(radar: &RadarSnapshot) -> RadarIndexJson {
    RadarIndexJson {
        width: RADAR_W,
        height: RADAR_H,
        format: "idx8",
        format_id: radar_image::FORMAT_IDX8,
        header_bytes: radar_image::HEADER_LEN,
        palette_count: radar_image::PALETTE_LEN,
        frame_bytes: FRAME_BYTES,
        frame_count: radar.frames.len(),
        refresh_secs: radar.refresh_secs,
        generated: radar.generated,
        frames: radar
            .frames
            .iter()
            .map(|f| FrameInfoJson { index: f.index, time: f.time, forecast: f.forecast })
            .collect(),
        error: radar.error.clone(),
    }
}

// ---------- HTTP ----------

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn json_response(status: u16, value: &impl Serialize) -> HttpResponse {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{\"error\":\"encode failed\"}".to_vec());
    HttpResponse { status, content_type: "application/json", body }
}

fn error_json(status: u16, msg: &str) -> HttpResponse {
    json_response(status, &serde_json::json!({ "error": msg }))
}

const ROOT_TEXT: &str = "\
weather-tui bedside server

GET /api/state            JSON: current, hourly (rest of today), 7-day, server time
GET /api/radar            JSON: radar frame count, times and image format
GET /api/radar/frame/<i>  binary radar frame (288x144, palette indices)
";

/// Route one request. Pure function, so tests can call it directly.
pub fn route(state: &ServerState, method: &str, target: &str) -> HttpResponse {
    if method != "GET" && method != "HEAD" {
        return HttpResponse { status: 405, content_type: "text/plain", body: b"method not allowed\n".to_vec() };
    }
    let path = target.split('?').next().unwrap_or(target);
    match path {
        "/" | "/api" => HttpResponse { status: 200, content_type: "text/plain", body: ROOT_TEXT.as_bytes().to_vec() },
        "/api/state" => match &state.state {
            Some(payload) => json_response(200, payload),
            None => error_json(503, state.state_error.as_deref().unwrap_or("state not ready yet")),
        },
        "/api/radar" => json_response(200, &radar_index(&state.radar)),
        other => {
            if let Some(rest) = other.strip_prefix("/api/radar/frame/") {
                let parsed = rest.parse::<usize>().ok();
                if let Some(i) = parsed {
                    if let Some(f) = state.radar.frames.iter().find(|f| f.index as usize == i) {
                        return HttpResponse { status: 200, content_type: "application/octet-stream", body: f.bytes.clone() };
                    }
                }
                return error_json(404, "no such radar frame");
            }
            error_json(404, "not found")
        }
    }
}

async fn serve_connection(mut sock: TcpStream, peer: std::net::SocketAddr, shared: SharedState) {
    // Read the whole request head: small prints can arrive as several segments.
    let mut buf = vec![0u8; 4096];
    let mut n = 0usize;
    loop {
        let r = match tokio::time::timeout(Duration::from_secs(3), sock.read(&mut buf[n..])).await {
            Ok(Ok(r)) if r > 0 => r,
            _ => break,
        };
        n += r;
        if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") || n == buf.len() {
            break;
        }
    }
    if n == 0 {
        return;
    }
    let text = String::from_utf8_lossy(&buf[..n]);
    let line = text.lines().next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    println!("weather-tui --serve: {method} {target} from {}", peer.ip());
    let resp = {
        let guard = shared.read().await;
        route(&guard, method, target)
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        resp.status,
        reason(resp.status),
        resp.content_type,
        resp.body.len()
    );
    let _ = sock.write_all(head.as_bytes()).await;
    if method != "HEAD" {
        let _ = sock.write_all(&resp.body).await;
    }
    let _ = sock.shutdown().await;
}

/// Accept connections until the listener fails.
pub async fn serve_listener(listener: TcpListener, shared: SharedState) -> std::io::Result<()> {
    loop {
        let (sock, peer) = listener.accept().await?;
        let shared = shared.clone();
        tokio::spawn(async move { serve_connection(sock, peer, shared).await });
    }
}

// ---------- Background refresh ----------

async fn refresh_state(client: &reqwest::Client, cache: &Cache, shared: &SharedState, config: &Config, loc: &SavedLocation) {
    let now = now_unix();
    let chain = sources::fetch_forecast_sources(client, cache, loc, config.official_first, now).await;
    if chain.sources.is_empty() {
        let msg = chain.errors.iter().map(|(s, e)| format!("{}: {e}", s.name)).collect::<Vec<_>>().join(" | ");
        let msg = format!("all forecast sources failed ({msg})");
        eprintln!("weather-tui --serve: state refresh failed: {msg}");
        let mut w = shared.write().await;
        if w.state.is_none() {
            w.state_error = Some(msg);
        }
        return;
    }
    let now_ref = crosscheck::reference_time(&chain.sources);
    let cc = crosscheck::build_crosscheck(&chain.sources, None, now_ref);
    let primary = cc
        .preferred
        .and_then(|p| chain.sources.iter().find(|s| s.source.id == p.id))
        .unwrap_or(&chain.sources[0]);
    let payload = build_state(loc, config.units, &primary.data, &primary.source.tag(), primary.stale, now);
    let mut w = shared.write().await;
    w.state = Some(payload);
    w.state_error = None;
    println!("weather-tui --serve: state updated from {}", primary.source.tag());
}

async fn refresh_radar(
    client: &reqwest::Client,
    cache: &Cache,
    shared: &SharedState,
    config: &Config,
    loc: &SavedLocation,
    tiles: &mut HashMap<(String, u8, u32, u32), crate::api::rainviewer::Tile>,
    index: &mut Option<(i64, crate::api::rainviewer::RadarIndex)>,
) {
    let req = RadarRequest {
        loc: loc.clone(),
        view: RadarView::new(loc.latitude, loc.longitude, config.radar_zoom),
        product: config.radar_product,
        official_first: config.official_first,
    };
    match radar_fetch::build_radar(client, cache, &req, tiles, index).await {
        Ok(ready) => {
            let mut frames = ready.frames;
            if frames.len() > MAX_DEVICE_FRAMES {
                frames.drain(0..frames.len() - MAX_DEVICE_FRAMES);
            }
            let view = frames.last().map(|f| f.view).unwrap_or(req.view);
            let pal = theme::palette(config.theme);
            let canvas = radar_image::map_canvas(&view, config.map, &pal);
            let generated = now_unix();
            let count = frames.len() as u8;
            let bins: Vec<RadarFrameBin> = frames
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let indices = radar_image::render_frame(&canvas, f, loc);
                    let bytes = radar_image::encode_frame(&indices, &pal, i as u8, count, f.time, generated);
                    RadarFrameBin { index: i as u8, time: f.time, forecast: f.is_forecast, bytes }
                })
                .collect();
            println!(
                "weather-tui --serve: radar updated from {} ({} frames)",
                ready.source.tag(),
                bins.len()
            );
            let mut w = shared.write().await;
            w.radar = RadarSnapshot {
                generated,
                refresh_secs: config.radar_refresh_secs as u32,
                frames: bins,
                error: None,
            };
        }
        Err(e) => {
            eprintln!("weather-tui --serve: radar refresh failed: {e}");
            let mut w = shared.write().await;
            w.radar.error = Some(e);
            w.radar.refresh_secs = config.radar_refresh_secs as u32;
        }
    }
}

/// Run the bedside HTTP server until Ctrl-C / SIGTERM. Binds all interfaces
/// on `port` (local network only; do not expose it to the internet).
pub async fn run_serve(
    client: reqwest::Client,
    cache: Cache,
    config: Config,
    loc: SavedLocation,
    port: u16,
) -> Result<(), String> {
    let shared: SharedState = Arc::new(RwLock::new(ServerState::default()));

    // First weather load, then open the port straight away. Radar tiles take
    // longer, so radar loads and refreshes in its own background task.
    refresh_state(&client, &cache, &shared, &config, &loc).await;

    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
        .map_err(|e| format!("cannot listen on port {port}: {e}"))?;
    println!("weather-tui --serve: listening on http://0.0.0.0:{port} (all interfaces)");
    println!("  state: http://<this-pc-ip>:{port}/api/state");
    println!("  radar: http://<this-pc-ip>:{port}/api/radar");

    // Announce on the LAN so the bedside display finds the server by itself.
    let announcement = match crate::mdns_announce::publish(port) {
        Ok(a) => {
            println!(
                "  mDNS: {} on {} (TXT version=1, port={port})",
                a.fullname(),
                crate::mdns_announce::SERVICE_TYPE
            );
            Some(a)
        }
        Err(e) => {
            eprintln!("weather-tui --serve: mDNS announcement failed: {e}");
            None
        }
    };
    let serve_shared = shared.clone();
    tokio::spawn(async move {
        if let Err(e) = serve_listener(listener, serve_shared).await {
            eprintln!("weather-tui --serve: listener stopped: {e}");
        }
    });

    // Radar loop: same interval as the TUI radar refresh; tiles stay cached.
    {
        let client = client.clone();
        let cache = cache.clone();
        let config = config.clone();
        let loc = loc.clone();
        let shared = shared.clone();
        tokio::spawn(async move {
            let mut tiles = HashMap::new();
            let mut index = None;
            let interval = Duration::from_secs(config.radar_refresh_secs.max(60));
            loop {
                refresh_radar(&client, &cache, &shared, &config, &loc, &mut tiles, &mut index).await;
                tokio::time::sleep(interval).await;
            }
        });
    }

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| format!("signal handler: {e}"))?;
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut next_state = now_unix() + config.refresh_secs as i64;
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let now = now_unix();
                if now >= next_state {
                    next_state = now + config.refresh_secs as i64;
                    refresh_state(&client, &cache, &shared, &config, &loc).await;
                }
            }
            _ = sigterm.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    if let Some(a) = announcement {
        a.withdraw();
    }
    Ok(())
}
