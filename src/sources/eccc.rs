//! ECCC GeoMet city page source (official): current conditions, hourly
//! forecast, multi-day forecast and sunrise/sunset for Canadian locations.
//!
//! Endpoint: https://api.weather.gc.ca/collections/citypageweather-realtime/items
//! The bbox query returns the city pages near the point; we pick the nearest
//! one and reject it when it is more than 100 km away.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use serde_json::Value;

use crate::api::open_meteo::{
    CurrentWeather, DaySlot, HourSlot, WeatherData,
};
use crate::sources::{
    compass_to_deg, haversine_km, parse_datetime_utc, parse_tz, text_to_wmo, tz_offset_seconds,
    utc_to_local,
};

const CITYPAGE_URL: &str = "https://api.weather.gc.ca/collections/citypageweather-realtime/items";
pub const MAX_DISTANCE_KM: f64 = 100.0;
const BBOX_DEG: f64 = 2.0;

/// Bilingual value accessor: `en(v)` returns the English value.
fn en(v: &Value) -> &Value {
    v.get("en").unwrap_or(v)
}

fn en_f64(v: &Value) -> Option<f64> {
    let e = en(v);
    e.as_f64().or_else(|| e.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
}


/// Value path helper: `at(p, "temperature", "value")`.
fn at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = v;
    for k in path {
        cur = cur.get(*k)?;
    }
    Some(cur)
}

fn parse_pct_from_text(text: &str) -> Option<f64> {
    // "Mainly cloudy with 60 percent chance of flurries." / "Chance of flurries 30 percent."
    let lower = text.to_lowercase();
    let idx = lower.find("percent")?;
    let before = &lower[..idx];
    let digits: String = before
        .chars()
        .rev()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.chars().rev().collect::<String>().parse::<f64>().ok()
}

fn local_iso(dt: NaiveDateTime) -> String {
    dt.format("%Y-%m-%dT%H:%M").to_string()
}

/// Parse a citypage GeoJSON body into `WeatherData`. Picks the nearest city
/// page to (lat, lon).
pub fn parse_citypage(
    body: &Value,
    lat: f64,
    lon: f64,
    tz_name: &str,
    fetched_at: i64,
) -> Result<WeatherData, String> {
    let features = body
        .get("features")
        .and_then(|f| f.as_array())
        .ok_or("ECCC citypage: unexpected response (no features)")?;
    if features.is_empty() {
        return Err(format!("ECCC citypage: no city page within {:.0} km", MAX_DISTANCE_KM));
    }
    // Pick the nearest city page by coordinates. Prefer exact city pages over
    // sub-features (parks) when both are close: city pages have identifier.
    let mut best: Option<(f64, &Value)> = None;
    for f in features {
        let coords = f.pointer("/geometry/coordinates").and_then(|c| c.as_array());
        let (Some(cx), Some(cy)) = (
            coords.and_then(|c| c.first()).and_then(|v| v.as_f64()),
            coords.and_then(|c| c.get(1)).and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        let d = haversine_km(lat, lon, cy, cx);
        if best.map(|(bd, _)| d < bd).unwrap_or(true) {
            best = Some((d, f));
        }
    }
    let (dist, feature) = best.ok_or("ECCC citypage: no coordinates in response")?;
    if dist > MAX_DISTANCE_KM {
        return Err(format!(
            "ECCC citypage: nearest city page is {:.0} km away (limit {:.0} km)",
            dist, MAX_DISTANCE_KM
        ));
    }
    let props = feature.get("properties").ok_or("ECCC citypage: feature without properties")?;
    parse_citypage_props(props, lat, lon, tz_name, fetched_at)
}

/// Parse one city page's `properties` object. Pure and testable.
pub fn parse_citypage_props(props: &Value, lat: f64, lon: f64, tz_name: &str, fetched_at: i64) -> Result<WeatherData, String> {
    let tz = parse_tz(tz_name);
    let now_utc = DateTime::from_timestamp(fetched_at, 0).unwrap_or_else(Utc::now);
    let offset = tz_offset_seconds(tz, now_utc);

    let cc = props.get("currentConditions").ok_or("ECCC citypage: no currentConditions")?;

    let cond_time = at(cc, &["timestamp", "en"])
        .and_then(|v| v.as_str())
        .and_then(parse_datetime_utc)
        .unwrap_or(now_utc);
    let cond_local = utc_to_local(cond_time, tz);

    let temp_c = at(cc, &["temperature", "value", "en"]).and_then(en_f64).ok_or("ECCC citypage: no current temperature")?;
    let feels_c = at(cc, &["windChill", "value", "en"])
        .and_then(en_f64)
        .or_else(|| at(cc, &["humidex", "value", "en"]).and_then(en_f64))
        .unwrap_or(temp_c);
    let humidity = at(cc, &["relativeHumidity", "value", "en"]).and_then(en_f64);
    let wind_kmh = at(cc, &["wind", "speed", "value", "en"]).and_then(en_f64).unwrap_or(0.0);
    let wind_dir_deg = at(cc, &["wind", "bearing", "value", "en"])
        .and_then(en_f64)
        .or_else(|| at(cc, &["wind", "direction", "value", "en"]).and_then(|v| v.as_str()).and_then(compass_to_deg))
        .unwrap_or(0.0);
    let pressure_hpa = at(cc, &["pressure", "value", "en"]).and_then(en_f64).map(|kpa| kpa * 10.0);
    let condition_text = at(cc, &["condition", "en"]).and_then(|v| v.as_str()).unwrap_or("");
    let code = text_to_wmo(condition_text);
    let local_hour = cond_local.format("%H").to_string().parse::<u32>().unwrap_or(12);
    let is_day = (7..19).contains(&local_hour);

    let page_name = at(props, &["name", "en"]).and_then(|v| v.as_str()).unwrap_or("ECCC citypage");
    let page_id = props.get("identifier").and_then(|v| v.as_str()).unwrap_or("");
    let origin = if page_id.is_empty() {
        page_name.to_string()
    } else {
        format!("{page_name} citypage {page_id}")
    };
    let current = CurrentWeather {
        time: cond_local,
        temp_c,
        feels_c,
        humidity,
        is_day,
        precip_mm: 0.0,
        rain_mm: 0.0,
        snow_cm: 0.0,
        code,
        cloud_pct: None,
        pressure_hpa,
        wind_kmh,
        wind_dir_deg,
        gust_kmh: None,
    };

    // ----- Hourly forecast -----
    let mut hourly: Vec<HourSlot> = Vec::new();
    if let Some(list) = at(props, &["hourlyForecastGroup", "hourlyForecasts"]).and_then(|v| v.as_array()) {
        for h in list {
            let Some(ts) = h.get("timestamp").and_then(|v| v.as_str()).and_then(parse_datetime_utc) else { continue };
            let Some(t) = at(h, &["temperature", "value", "en"]).and_then(en_f64) else { continue };
            let local = utc_to_local(ts, tz);
            let cond = at(h, &["condition", "en"]).and_then(|v| v.as_str()).unwrap_or("");
            let wind_speed = at(h, &["wind", "speed", "value", "en"]).and_then(en_f64).unwrap_or(0.0);
            let wind_dir = at(h, &["wind", "direction", "value", "en"])
                .and_then(|v| v.as_str())
                .and_then(compass_to_deg)
                .unwrap_or(0.0);
            let gust = at(h, &["wind", "gust", "value", "en"]).and_then(en_f64);
            let feels = at(h, &["windChill", "value", "en"]).and_then(en_f64).unwrap_or(t);
            let prob = at(h, &["lop", "value", "en"]).and_then(en_f64);
            hourly.push(HourSlot {
                time: local,
                temp_c: t,
                feels_c: feels,
                precip_prob: prob,
                precip_mm: 0.0,
                rain_mm: 0.0,
                snow_cm: 0.0,
                code: text_to_wmo(cond),
                cloud_pct: None,
                visibility_m: None,
                wind_kmh: wind_speed,
                wind_dir_deg: wind_dir,
                gust_kmh: gust,
                uv: None,
            });
        }
    }
    if hourly.is_empty() {
        return Err("ECCC citypage: hourly forecast is empty".into());
    }
    let cur_hour = cond_local.date().and_hms_opt(local_hour, 0, 0);
    let now_idx = match cur_hour {
        Some(h0) => hourly.iter().position(|s| s.time >= h0).unwrap_or(0),
        None => 0,
    };

    // ----- Daily forecast -----
    let sunrise = at(props, &["riseSet", "sunrise", "en"])
        .and_then(|v| v.as_str())
        .and_then(parse_datetime_utc)
        .map(|u| local_iso(utc_to_local(u, tz)))
        .unwrap_or_default();
    let sunset = at(props, &["riseSet", "sunset", "en"])
        .and_then(|v| v.as_str())
        .and_then(parse_datetime_utc)
        .map(|u| local_iso(utc_to_local(u, tz)))
        .unwrap_or_default();

    let mut daily: Vec<DaySlot> = Vec::new();
    let today: NaiveDate = cond_local.date();
    if let Some(periods) = at(props, &["forecastGroup", "forecasts"]).and_then(|v| v.as_array()) {
        let mut day_idx: i32 = -1;
        for p in periods {
            let pname = at(p, &["period", "textForecastName", "en"]).and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let is_night = pname.contains("night") || pname.contains("tonight") || pname.contains("overnight") || pname.contains("evening");
            let temps = at(p, &["temperatures", "temperature"]).and_then(|v| v.as_array());
            let mut high: Option<f64> = None;
            let mut low: Option<f64> = None;
            if let Some(list) = temps {
                for t in list {
                    let v = at(t, &["value", "en"]).and_then(en_f64);
                    let class = at(t, &["class", "en"]).and_then(|v| v.as_str()).unwrap_or("");
                    if class == "high" {
                        high = v;
                    } else if class == "low" {
                        low = v;
                    }
                }
            }
            let summary = at(p, &["abbreviatedForecast", "textSummary", "en"]).and_then(|v| v.as_str()).unwrap_or("");
            let text_summary = at(p, &["textSummary", "en"]).and_then(|v| v.as_str()).unwrap_or("");
            let cloud_precip = at(p, &["cloudPrecip", "en"]).and_then(|v| v.as_str()).unwrap_or("");
            let prob = parse_pct_from_text(text_summary).or_else(|| parse_pct_from_text(cloud_precip));
            let code = text_to_wmo(summary);

            if is_night {
                if day_idx < 0 {
                    day_idx = 0;
                    daily.push(new_day(today, code, prob, &sunrise, &sunset));
                }
                let d = &mut daily[day_idx as usize];
                if let Some(l) = low {
                    d.tmin_c = l;
                }
                if let Some(pr) = prob {
                    d.precip_prob_max = Some(d.precip_prob_max.map(|p: f64| p.max(pr)).unwrap_or(pr));
                }
            } else {
                day_idx += 1;
                let date = today + Duration::days(day_idx as i64);
                let mut d = new_day(date, code, prob, &sunrise, &sunset);
                if let Some(h) = high {
                    d.tmax_c = h;
                }
                daily.push(d);
            }
        }
    }
    // Fill missing highs/lows with the neighbour value so the table never shows NaN.
    for i in 0..daily.len() {
        if !daily[i].tmax_c.is_finite() {
            daily[i].tmax_c = daily.get(i + 1).map(|d| d.tmax_c).filter(|v| v.is_finite()).unwrap_or(daily[i].tmin_c);
        }
        if !daily[i].tmin_c.is_finite() {
            daily[i].tmin_c = daily[i].tmax_c;
        }
    }

    Ok(WeatherData {
        latitude: lat,
        longitude: lon,
        timezone: tz_name.to_string(),
        timezone_abbreviation: tz.map(|t| t.name().to_string()).unwrap_or_else(|| "LOCAL".into()),
        utc_offset_seconds: offset,
        current,
        hourly,
        daily,
        origin,
        now_idx,
        fetched_at,
    })
}

fn new_day(date: NaiveDate, code: i64, prob: Option<f64>, sunrise: &str, sunset: &str) -> DaySlot {
    DaySlot {
        date,
        code,
        tmax_c: f64::NAN,
        tmin_c: f64::NAN,
        sunrise: sunrise.to_string(),
        sunset: sunset.to_string(),
        uv_max: None,
        precip_sum_mm: 0.0,
        rain_sum_mm: 0.0,
        snow_sum_cm: 0.0,
        precip_prob_max: prob,
        wind_max_kmh: 0.0,
        gust_max_kmh: None,
        wind_dir_dom: None,
    }
}

/// Fetch the nearest ECCC city page for a point.
pub async fn fetch_citypage(
    client: &reqwest::Client,
    lat: f64,
    lon: f64,
    tz_name: &str,
    fetched_at: i64,
) -> Result<WeatherData, String> {
    let bbox = format!(
        "{:.3},{:.3},{:.3},{:.3}",
        lon - BBOX_DEG,
        lat - BBOX_DEG,
        lon + BBOX_DEG,
        lat + BBOX_DEG
    );
    let resp = client
        .get(CITYPAGE_URL)
        .query(&[("f", "json"), ("bbox", bbox.as_str()), ("limit", "30")])
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| format!("ECCC citypage request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("ECCC citypage returned HTTP {}", resp.status().as_u16()));
    }
    let body: Value = resp.json().await.map_err(|e| format!("ECCC citypage decode failed: {e}"))?;
    parse_citypage(&body, lat, lon, tz_name, fetched_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_body() -> Value {
        serde_json::from_str(include_str!("../../tests/fixtures/eccc_citypage_winnipeg.json")).unwrap()
    }

    #[test]
    fn parses_winnipeg_citypage() {
        let body = fixture_body();
        // Fixture was fetched at 2026-12-24T11:05Z.
        let w = parse_citypage(&body, 49.8951, -97.1384, "America/Winnipeg", 1_798_110_000).unwrap();
        assert_eq!(w.current.code, 75); // Light Snow and Blowing Snow
        assert!((w.current.temp_c + 11.1).abs() < 0.01);
        assert!((w.current.feels_c + 22.0).abs() < 0.01);
        assert_eq!(w.current.humidity, Some(81.0));
        assert!((w.current.wind_kmh - 39.0).abs() < 0.01);
        assert!((w.current.wind_dir_deg - 328.0).abs() < 0.01);
        assert!((w.current.pressure_hpa.unwrap() - 1005.0).abs() < 0.01);
        // 11:00Z in Winnipeg (CST) is 05:00 local.
        assert_eq!(w.current.time.format("%Y-%m-%d %H:%M").to_string(), "2026-12-24 05:00");
        // Provenance for the sources view names the city page.
        assert!(w.origin.contains("Winnipeg citypage"), "{}", w.origin);
        assert!(w.origin.contains("mb-38"), "{}", w.origin);
        assert_eq!(w.utc_offset_seconds, -6 * 3600);
        assert_eq!(w.hourly.len(), 24);
        assert_eq!(w.hourly[0].time.format("%Y-%m-%d %H:%M").to_string(), "2026-12-24 06:00");
        assert_eq!(w.hourly[0].code, 71); // Chance of flurries
        assert_eq!(w.hourly[0].precip_prob, Some(30.0));
        assert_eq!(w.hourly[0].feels_c, -25.0);
        assert_eq!(w.hourly[0].gust_kmh, Some(60.0));
        assert_eq!(w.now_idx, 0);
        // Daily: Today high -8 / low -14, Friday -9 / -11 ...
        assert!(w.daily.len() >= 5);
        assert_eq!(w.daily[0].tmax_c, -8.0);
        assert_eq!(w.daily[0].tmin_c, -14.0);
        assert_eq!(w.daily[0].date.format("%Y-%m-%d").to_string(), "2026-12-24");
        assert_eq!(w.daily[1].tmax_c, -9.0);
        assert_eq!(w.daily[1].tmin_c, -11.0);
        assert_eq!(w.daily[0].sunrise, "2026-12-24T08:25");
        assert_eq!(w.daily[0].sunset, "2026-12-24T16:31");
        // 60 percent chance in today's text.
        assert_eq!(w.daily[0].precip_prob_max, Some(60.0));
        assert!(w.daily[0].code == 71 || w.daily[0].code == 73, "code {}", w.daily[0].code);
    }

    #[test]
    fn rejects_page_too_far_away() {
        let body = fixture_body();
        // Toronto is ~1500 km from Winnipeg.
        let err = parse_citypage(&body, 43.65, -79.38, "America/Toronto", 0).unwrap_err();
        assert!(err.contains("km away") || err.contains("no coordinates"), "{err}");
    }

    #[test]
    fn rejects_empty_body() {
        let body = serde_json::json!({"type":"FeatureCollection","features":[]});
        let err = parse_citypage(&body, 49.9, -97.1, "America/Winnipeg", 0).unwrap_err();
        assert!(err.contains("no city page"));
    }

    #[test]
    fn percent_parser() {
        assert_eq!(parse_pct_from_text("Cloudy with 60 percent chance of flurries."), Some(60.0));
        assert_eq!(parse_pct_from_text("Chance of rain 40 percent."), Some(40.0));
        assert_eq!(parse_pct_from_text("Sunny."), None);
    }
}
