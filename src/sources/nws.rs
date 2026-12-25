//! NWS (api.weather.gov) official source for US locations:
//! `points` -> hourly forecast + raw gridpoint series (precip amounts, apparent
//! temperature) + nearest station observation (current conditions).

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use serde_json::Value;

use crate::api::open_meteo::{CurrentWeather, DaySlot, HourSlot, WeatherData};
use crate::api::USER_AGENT;
use crate::sources::{
    compass_to_deg, haversine_km, parse_datetime_utc, parse_tz, text_to_wmo, tz_offset_seconds,
    utc_to_local,
};

const NWS_BASE: &str = "https://api.weather.gov";
/// Stations further than this from the point are not used for observations.
pub const MAX_STATION_KM: f64 = 150.0;

#[derive(Debug, Clone, PartialEq)]
pub struct PointsInfo {
    pub grid_id: String,
    pub grid_x: i64,
    pub grid_y: i64,
    pub hourly_url: String,
    pub grid_url: String,
    pub stations_url: String,
    pub time_zone: String,
    pub radar_station: String,
    pub city: String,
    pub state: String,
}

pub fn parse_points(body: &Value) -> Result<PointsInfo, String> {
    let p = body.get("properties").ok_or("NWS points: missing properties")?;
    let s = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let info = PointsInfo {
        grid_id: s("gridId"),
        grid_x: p.get("gridX").and_then(|v| v.as_i64()).unwrap_or(0),
        grid_y: p.get("gridY").and_then(|v| v.as_i64()).unwrap_or(0),
        hourly_url: s("forecastHourly"),
        grid_url: s("forecastGridData"),
        stations_url: s("observationStations"),
        time_zone: s("timeZone"),
        radar_station: s("radarStation"),
        city: p.pointer("/relativeLocation/properties/city").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        state: p.pointer("/relativeLocation/properties/state").and_then(|v| v.as_str()).unwrap_or("").to_string(),
    };
    if info.hourly_url.is_empty() || info.grid_url.is_empty() {
        return Err("NWS points: no forecast grid for this point (outside NWS coverage?)".into());
    }
    Ok(info)
}

/// ISO-8601 duration ("PT1H", "P1DT6H", "PT30M") to seconds.
pub fn parse_iso8601_duration(s: &str) -> Option<i64> {
    let s = s.trim();
    let rest = s.strip_prefix('P')?;
    let (date_part, time_part) = match rest.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (rest, None),
    };
    let mut total = 0i64;
    let mut num = String::new();
    for c in date_part.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else {
            let n: i64 = num.parse().ok()?;
            num.clear();
            total += match c {
                'D' => n * 86_400,
                'W' => n * 604_800,
                _ => return None,
            };
        }
    }
    if !num.is_empty() {
        return None;
    }
    if let Some(tp) = time_part {
        for c in tp.chars() {
            if c.is_ascii_digit() {
                num.push(c);
            } else {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += match c {
                    'H' => n * 3600,
                    'M' => n * 60,
                    'S' => n,
                    _ => return None,
                };
            }
        }
        if !num.is_empty() {
            return None;
        }
    }
    Some(total)
}

/// Expand an NWS gridpoint series (`{"uom":..., "values":[{"validTime":"start/duration","value":n}]}`)
/// into a map from UTC hour start (unix seconds) to value.
pub fn expand_series(prop: &Value) -> HashMap<i64, f64> {
    let mut out = HashMap::new();
    let Some(values) = prop.get("values").and_then(|v| v.as_array()) else { return out };
    for e in values {
        let Some(vt) = e.get("validTime").and_then(|v| v.as_str()) else { continue };
        let Some(val) = e.get("value").and_then(|v| v.as_f64()) else { continue };
        let Some((start_s, dur_s)) = vt.split_once('/') else { continue };
        let Some(start) = parse_datetime_utc(start_s) else { continue };
        let Some(dur) = parse_iso8601_duration(dur_s) else { continue };
        let start_u = start.timestamp();
        let hours = ((dur + 3599) / 3600).max(1);
        for h in 0..hours {
            out.insert(start_u + h * 3600, val);
        }
    }
    out
}

/// Parse an NWS wind speed string ("25 mph", "10 to 15 mph", "20 km/h") into km/h (max value).
pub fn parse_wind_kmh(s: &str) -> Option<f64> {
    let lower = s.to_lowercase();
    let mph = lower.contains("mph");
    let factor = if mph { 1.609_344 } else { 1.0 };
    let mut best: Option<f64> = None;
    let mut num = String::new();
    for c in lower.chars() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
        } else if !num.is_empty() {
            if let Ok(v) = num.parse::<f64>() {
                best = Some(best.map(|b: f64| b.max(v)).unwrap_or(v));
            }
            num.clear();
        }
    }
    if !num.is_empty() {
        if let Ok(v) = num.parse::<f64>() {
            best = Some(best.map(|b: f64| b.max(v)).unwrap_or(v));
        }
    }
    best.map(|v| v * factor)
}

fn uom_value(v: Option<&Value>) -> Option<f64> {
    v.and_then(|x| x.get("value")).and_then(|x| x.as_f64())
}

fn f_to_c(v: f64) -> f64 {
    (v - 32.0) * 5.0 / 9.0
}

/// Standard wind chill (Environment Canada / NWS formula), °C and km/h.
pub fn wind_chill_c(temp_c: f64, wind_kmh: f64) -> f64 {
    if temp_c > 10.0 || wind_kmh < 4.8 {
        return temp_c;
    }
    let v = wind_kmh.powf(0.16);
    13.12 + 0.6215 * temp_c - 11.37 * v + 0.3965 * temp_c * v
}

/// Parse a station `observations/latest` body into current conditions.
pub fn parse_obs(obs: &Value, tz: Option<Tz>) -> Option<CurrentWeather> {
    let p = obs.get("properties")?;
    let ts = p.get("timestamp").and_then(|v| v.as_str()).and_then(parse_datetime_utc)?;
    let local = utc_to_local(ts, tz);
    let temp_c = uom_value(p.get("temperature"))?;
    let feels_c = uom_value(p.get("windChill"))
        .or_else(|| uom_value(p.get("heatIndex")))
        .unwrap_or(temp_c);
    let humidity = uom_value(p.get("relativeHumidity"));
    let wind_kmh = uom_value(p.get("windSpeed")).unwrap_or(0.0);
    let gust_kmh = uom_value(p.get("windGust"));
    let wind_dir_deg = uom_value(p.get("windDirection")).unwrap_or(0.0);
    let pressure_hpa = uom_value(p.get("barometricPressure")).map(|pa| pa / 100.0);
    let precip_mm = uom_value(p.get("precipitationLastHour")).unwrap_or(0.0);
    let text = p.get("textDescription").and_then(|v| v.as_str()).unwrap_or("");
    let code = text_to_wmo(text);
    let hour = local.format("%H").to_string().parse::<u32>().unwrap_or(12);
    Some(CurrentWeather {
        time: local,
        temp_c,
        feels_c,
        humidity,
        is_day: (7..19).contains(&hour),
        precip_mm,
        rain_mm: precip_mm,
        snow_cm: 0.0,
        code,
        cloud_pct: None,
        pressure_hpa,
        wind_kmh,
        wind_dir_deg,
        gust_kmh,
    })
}

/// Daily code: the code at local noon if present, otherwise the most severe of the day.
fn daily_code(slots: &[&HourSlot]) -> i64 {
    if let Some(noon) = slots.iter().find(|s| s.time.format("%H").to_string().parse::<u32>().unwrap_or(0) == 12) {
        return noon.code;
    }
    fn severity(code: i64) -> u8 {
        match crate::wmo::precip_kind(code) {
            crate::wmo::PrecipKind::Mixed => 6,
            crate::wmo::PrecipKind::Freezing => 5,
            crate::wmo::PrecipKind::Snow => 4,
            crate::wmo::PrecipKind::Rain => 3,
            crate::wmo::PrecipKind::None => {
                if crate::wmo::is_fog(code) {
                    2
                } else if code == 3 {
                    1
                } else {
                    0
                }
            }
        }
    }
    slots
        .iter()
        .max_by_key(|s| severity(s.code))
        .map(|s| s.code)
        .unwrap_or(2)
}

/// Pure parser over the NWS payloads: hourly forecast (required), raw
/// gridpoint data (optional: precip amounts + apparent temperature), and
/// latest observation (optional: current conditions).
pub fn parse_nws(
    hourly: &Value,
    grid: Option<&Value>,
    obs: Option<&Value>,
    tz: Option<Tz>,
    fetched_at: i64,
    lat: f64,
    lon: f64,
) -> Result<WeatherData, String> {
    let periods = hourly
        .pointer("/properties/periods")
        .and_then(|v| v.as_array())
        .ok_or("NWS hourly forecast: no periods")?;

    let gp = grid.and_then(|g| g.get("properties"));
    let qpf = gp.map(|p| expand_series(p.get("quantitativePrecipitation").unwrap_or(&Value::Null))).unwrap_or_default();
    let snow = gp.map(|p| expand_series(p.get("snowfallAmount").unwrap_or(&Value::Null))).unwrap_or_default();
    let ice = gp.map(|p| expand_series(p.get("iceAccumulation").unwrap_or(&Value::Null))).unwrap_or_default();
    let apparent = gp
        .map(|p| {
            let a = expand_series(p.get("apparentTemperature").unwrap_or(&Value::Null));
            if a.is_empty() {
                expand_series(p.get("windChill").unwrap_or(&Value::Null))
            } else {
                a
            }
        })
        .unwrap_or_default();

    let mut slots: Vec<HourSlot> = Vec::new();
    let mut first_is_day = true;
    for (i, p) in periods.iter().enumerate() {
        let Some(start) = p.get("startTime").and_then(|v| v.as_str()).and_then(parse_datetime_utc) else { continue };
        let Some(t_raw) = p.get("temperature").and_then(|v| v.as_f64()) else { continue };
        let unit = p.get("temperatureUnit").and_then(|v| v.as_str()).unwrap_or("F");
        let temp_c = if unit.eq_ignore_ascii_case("F") { f_to_c(t_raw) } else { t_raw };
        let local = utc_to_local(start, tz);
        let wind_kmh = p.get("windSpeed").and_then(|v| v.as_str()).and_then(parse_wind_kmh).unwrap_or(0.0);
        let wind_dir_deg = p.get("windDirection").and_then(|v| v.as_str()).and_then(compass_to_deg).unwrap_or(0.0);
        let prob = p.pointer("/probabilityOfPrecipitation/value").and_then(|v| v.as_f64());
        let text = p.get("shortForecast").and_then(|v| v.as_str()).unwrap_or("");
        let code = text_to_wmo(text);
        let feels = apparent.get(&start.timestamp()).copied().unwrap_or_else(|| wind_chill_c(temp_c, wind_kmh));
        let rain = qpf.get(&start.timestamp()).copied().unwrap_or(0.0).max(0.0) + ice.get(&start.timestamp()).copied().unwrap_or(0.0).max(0.0);
        let snow_cm = snow.get(&start.timestamp()).copied().unwrap_or(0.0).max(0.0) / 10.0;
        if i == 0 {
            first_is_day = p.get("isDaytime").and_then(|v| v.as_bool()).unwrap_or(true);
        }
        slots.push(HourSlot {
            time: local,
            temp_c,
            feels_c: feels,
            precip_prob: prob,
            precip_mm: rain + snow_cm,
            rain_mm: rain,
            snow_cm,
            code,
            cloud_pct: None,
            visibility_m: None,
            wind_kmh,
            wind_dir_deg,
            gust_kmh: None,
            uv: None,
        });
    }
    if slots.is_empty() {
        return Err("NWS hourly forecast: no usable periods".into());
    }

    let current = obs
        .and_then(|o| parse_obs(o, tz))
        .unwrap_or_else(|| {
            let f = &slots[0];
            CurrentWeather {
                time: f.time,
                temp_c: f.temp_c,
                feels_c: f.feels_c,
                humidity: None,
                is_day: first_is_day,
                precip_mm: f.precip_mm,
                rain_mm: f.rain_mm,
                snow_cm: f.snow_cm,
                code: f.code,
                cloud_pct: None,
                pressure_hpa: None,
                wind_kmh: f.wind_kmh,
                wind_dir_deg: f.wind_dir_deg,
                gust_kmh: f.gust_kmh,
            }
        });

    // Daily forecast derived from hourly slots, grouped by local date.
    let mut by_day: BTreeMap<NaiveDate, Vec<&HourSlot>> = BTreeMap::new();
    for s in &slots {
        by_day.entry(s.time.date()).or_default().push(s);
    }
    let mut daily = Vec::new();
    for (date, day_slots) in &by_day {
        let tmax = day_slots.iter().map(|s| s.temp_c).fold(f64::NEG_INFINITY, f64::max);
        let tmin = day_slots.iter().map(|s| s.temp_c).fold(f64::INFINITY, f64::min);
        let prob = day_slots.iter().filter_map(|s| s.precip_prob).fold(None, |acc: Option<f64>, p| Some(acc.map(|a| a.max(p)).unwrap_or(p)));
        let rain: f64 = day_slots.iter().map(|s| s.rain_mm).sum();
        let snow_sum: f64 = day_slots.iter().map(|s| s.snow_cm).sum();
        let (wind_max, wind_dir, gust_max) = day_slots.iter().fold((0.0f64, None, None::<f64>), |(w, d, g), s| {
            let nd = if s.wind_kmh > w { Some(s.wind_dir_deg) } else { d };
            (w.max(s.wind_kmh), nd, Some(g.map(|x| x.max(s.gust_kmh.unwrap_or(0.0))).unwrap_or(s.gust_kmh.unwrap_or(0.0))))
        });
        daily.push(DaySlot {
            date: *date,
            code: daily_code(day_slots),
            tmax_c: tmax,
            tmin_c: tmin,
            sunrise: String::new(),
            sunset: String::new(),
            uv_max: None,
            precip_sum_mm: rain + snow_sum,
            rain_sum_mm: rain,
            snow_sum_cm: snow_sum,
            precip_prob_max: prob,
            wind_max_kmh: wind_max,
            gust_max_kmh: gust_max.filter(|g| *g > 0.0),
            wind_dir_dom: wind_dir,
        });
    }

    // First forecast hour at or after the observation time (04:53 -> 05:00).
    let now_idx = slots.iter().position(|s| s.time >= current.time).unwrap_or(0);
    let now_utc = DateTime::from_timestamp(fetched_at, 0).unwrap_or_else(Utc::now);

    Ok(WeatherData {
        latitude: lat,
        longitude: lon,
        timezone: tz.map(|t| t.name().to_string()).unwrap_or_else(|| "UTC".into()),
        timezone_abbreviation: tz.map(|t| t.name().to_string()).unwrap_or_else(|| "UTC".into()),
        utc_offset_seconds: tz_offset_seconds(tz, now_utc),
        current,
        hourly: slots,
        daily,
        origin: String::new(),
        now_idx,
        fetched_at,
    })
}

async fn get_json(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let resp = client
        .get(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::ACCEPT, "application/geo+json, application/json")
        .send()
        .await
        .map_err(|e| format!("NWS request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("NWS returned HTTP {}", resp.status().as_u16()));
    }
    resp.json::<Value>().await.map_err(|e| format!("NWS decode failed: {e}"))
}

/// Fetch points, hourly forecast, gridpoint series and the nearest station observation.
pub async fn fetch_nws_forecast(
    client: &reqwest::Client,
    lat: f64,
    lon: f64,
    tz_name: &str,
    fetched_at: i64,
) -> Result<WeatherData, String> {
    let points = get_json(client, &format!("{NWS_BASE}/points/{lat:.4},{lon:.4}")).await?;
    let info = parse_points(&points)?;
    let hourly = get_json(client, &info.hourly_url).await?;
    let grid = get_json(client, &info.grid_url).await.ok();
    let obs = fetch_nearest_obs(client, &info.stations_url, lat, lon).await.ok();
    let tz = parse_tz(tz_name).or_else(|| parse_tz(&info.time_zone));
    let mut data = parse_nws(&hourly, grid.as_ref(), obs.as_ref(), tz, fetched_at, lat, lon)?;
    data.origin = format!("grid {} {},{} · station obs", info.grid_id, info.grid_x, info.grid_y);
    Ok(data)
}

async fn fetch_nearest_obs(client: &reqwest::Client, stations_url: &str, lat: f64, lon: f64) -> Result<Value, String> {
    let list = get_json(client, stations_url).await?;
    let features = list.get("features").and_then(|f| f.as_array()).ok_or("NWS stations: no features")?;
    let mut ranked: Vec<(f64, String)> = Vec::new();
    for f in features {
        let id = f.pointer("/properties/stationIdentifier").and_then(|v| v.as_str()).unwrap_or("");
        let coords = f.pointer("/geometry/coordinates").and_then(|c| c.as_array());
        let (Some(slon), Some(slat)) = (
            coords.and_then(|c| c.first()).and_then(|v| v.as_f64()),
            coords.and_then(|c| c.get(1)).and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        ranked.push((haversine_km(lat, lon, slat, slon), id.to_string()));
    }
    ranked.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut last_err = "NWS observations: no station nearby".to_string();
    for (dist, id) in ranked.into_iter().take(3) {
        if dist > MAX_STATION_KM {
            break;
        }
        match get_json(client, &format!("{NWS_BASE}/stations/{id}/observations/latest")).await {
            Ok(obs) => {
                if obs.pointer("/properties/temperature/value").and_then(|v| v.as_f64()).is_some() {
                    return Ok(obs);
                }
                last_err = format!("NWS station {id}: observation has no temperature");
            }
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hourly() -> Value {
        serde_json::from_str(include_str!("../../tests/fixtures/nws_hourly_fargo.json")).unwrap()
    }
    fn grid() -> Value {
        serde_json::from_str(include_str!("../../tests/fixtures/nws_grid_fargo.json")).unwrap()
    }
    fn obs() -> Value {
        serde_json::from_str(include_str!("../../tests/fixtures/nws_obs_fargo.json")).unwrap()
    }
    fn points() -> Value {
        serde_json::from_str(include_str!("../../tests/fixtures/nws_points_fargo.json")).unwrap()
    }

    #[test]
    fn parses_points_fixture() {
        let info = parse_points(&points()).unwrap();
        assert_eq!(info.grid_id, "FGF");
        assert_eq!(info.grid_x, 100);
        assert_eq!(info.grid_y, 57);
        assert_eq!(info.time_zone, "America/Chicago");
        assert_eq!(info.city, "Fargo");
        assert_eq!(info.state, "ND");
        assert!(info.hourly_url.ends_with("/gridpoints/FGF/100,57/forecast/hourly"));
        assert_eq!(info.radar_station, "KMVX");
        // Missing grid data is an error.
        assert!(parse_points(&serde_json::json!({"properties": {"gridId": "X"}})).is_err());
    }

    #[test]
    fn iso8601_duration_parser() {
        assert_eq!(parse_iso8601_duration("PT1H"), Some(3600));
        assert_eq!(parse_iso8601_duration("PT6H"), Some(6 * 3600));
        assert_eq!(parse_iso8601_duration("P1DT6H"), Some(30 * 3600));
        assert_eq!(parse_iso8601_duration("PT30M"), Some(1800));
        assert_eq!(parse_iso8601_duration("P2D"), Some(2 * 86400));
        assert_eq!(parse_iso8601_duration("bogus"), None);
        assert_eq!(parse_iso8601_duration("PT"), Some(0));
    }

    #[test]
    fn expands_gridpoint_series() {
        let prop = serde_json::json!({"uom": "wmoUnit:mm", "values": [
            {"validTime": "2026-12-24T05:00:00+00:00/PT2H", "value": 1.5},
            {"validTime": "2026-12-24T07:00:00+00:00/PT30M", "value": 0.4},
            {"validTime": "2026-12-24T09:00:00+00:00/PT1H", "value": null}
        ]});
        let m = expand_series(&prop);
        let h5 = parse_datetime_utc("2026-12-24T05:00:00Z").unwrap().timestamp();
        assert_eq!(m.get(&h5), Some(&1.5));
        assert_eq!(m.get(&(h5 + 3600)), Some(&1.5));
        assert_eq!(m.get(&(h5 + 7200)), Some(&0.4)); // partial hour rounded up
        assert_eq!(m.get(&(h5 + 4 * 3600)), None); // null skipped
        assert!(!m.contains_key(&(h5 - 3600)));
    }

    #[test]
    fn wind_speed_strings() {
        assert!((parse_wind_kmh("25 mph").unwrap() - 40.2336).abs() < 0.01);
        assert!((parse_wind_kmh("10 to 15 mph").unwrap() - 24.14016).abs() < 0.01);
        assert!((parse_wind_kmh("20 km/h").unwrap() - 20.0).abs() < 0.01);
        assert_eq!(parse_wind_kmh("calm"), None);
    }

    #[test]
    fn wind_chill_formula() {
        // -11.1 C at 38.9 km/h: about -21.7 C (matches the NWS grid value in the fixture).
        let wc = wind_chill_c(-11.1, 38.88);
        assert!((wc + 21.7).abs() < 0.6, "wc={wc}");
        // Warm or calm: unchanged.
        assert_eq!(wind_chill_c(20.0, 30.0), 20.0);
        assert_eq!(wind_chill_c(-5.0, 2.0), -5.0);
    }

    #[test]
    fn parses_obs_fixture() {
        let tz = parse_tz("America/Chicago");
        let cur = parse_obs(&obs(), tz).unwrap();
        assert!((cur.temp_c + 11.1).abs() < 0.01);
        assert!((cur.wind_kmh - 38.88).abs() < 0.01);
        assert_eq!(cur.gust_kmh, Some(55.44));
        assert!((cur.wind_dir_deg - 320.0).abs() < 0.01);
        assert!((cur.humidity.unwrap() - 66.57).abs() < 0.05);
        assert!((cur.pressure_hpa.unwrap() - 1003.4).abs() < 0.05);
        assert_eq!(cur.code, 3); // "Cloudy and Windy" -> overcast (windy is not precip)
        assert_eq!(cur.time.format("%Y-%m-%d %H:%M").to_string(), "2026-12-24 04:53");
        assert!(cur.feels_c <= cur.temp_c, "wind chill should bite: {}", cur.feels_c);
    }

    #[test]
    fn parses_nws_fixture() {
        let tz = parse_tz("America/Chicago");
        let w = parse_nws(&hourly(), Some(&grid()), Some(&obs()), tz, 1_798_110_000, 46.8772, -96.7898).unwrap();
        // Current from the observation.
        assert!((w.current.temp_c + 11.1).abs() < 0.01);
        assert_eq!(w.utc_offset_seconds, -6 * 3600);
        // 156 hourly periods.
        assert_eq!(w.hourly.len(), 156);
        let h0 = &w.hourly[0];
        assert_eq!(h0.time.format("%H:%M").to_string(), "04:00");
        assert!((h0.temp_c - (-11.667)).abs() < 0.01, "temp {}", h0.temp_c);
        assert!((h0.wind_kmh - 40.2336).abs() < 0.01);
        assert_eq!(h0.code, 71); // "Chance Snow Showers"
        assert_eq!(h0.precip_prob, Some(13.0));
        assert!(h0.feels_c < h0.temp_c);
        // now_idx points at the first hour >= current local hour (04:53 -> 05:00).
        assert_eq!(w.hourly[w.now_idx].time.format("%H:%M").to_string(), "05:00");
        // Daily grouped from hourly.
        assert!(w.daily.len() >= 6);
        assert_eq!(w.daily[0].date.format("%Y-%m-%d").to_string(), "2026-12-24");
        assert!(w.daily[0].tmax_c >= w.daily[0].tmin_c);
        assert!(w.today().is_some());
        assert_eq!(w.timezone, "America/Chicago");
    }

    #[test]
    fn parse_nws_without_grid_or_obs_still_works() {
        let tz = parse_tz("America/Chicago");
        let w = parse_nws(&hourly(), None, None, tz, 1_798_110_000, 46.8772, -96.7898).unwrap();
        assert_eq!(w.hourly.len(), 156);
        // Current falls back to the first hourly period.
        assert_eq!(w.current.code, 71);
        assert!(w.current.pressure_hpa.is_none());
        assert!(parse_nws(&serde_json::json!({"properties": {}}), None, None, tz, 0, 0.0, 0.0).is_err());
    }
}
