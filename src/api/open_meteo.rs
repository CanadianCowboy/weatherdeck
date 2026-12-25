//! Open-Meteo forecast and geocoding clients.
//!
//! Why Open-Meteo: free for non-commercial use, no API key, no sign-up, global
//! coverage, hourly + multi-day forecast and a geocoder that returns the
//! timezone and country (needed for units and for picking the alert source).
//! Data is requested in metric units and converted locally.

use chrono::{NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};

use crate::api::{status_error, USER_AGENT};

const FORECAST_URL: &str = "https://api.open-meteo.com/v1/forecast";
const GEOCODE_URL: &str = "https://geocoding-api.open-meteo.com/v1/search";

const CURRENT_FIELDS: &str = "temperature_2m,relative_humidity_2m,apparent_temperature,is_day,precipitation,rain,snowfall,weather_code,cloud_cover,pressure_msl,wind_speed_10m,wind_direction_10m,wind_gusts_10m";
const HOURLY_FIELDS: &str = "temperature_2m,apparent_temperature,precipitation_probability,precipitation,rain,snowfall,weather_code,cloud_cover,visibility,wind_speed_10m,wind_gusts_10m,wind_direction_10m,uv_index";
const DAILY_FIELDS: &str = "weather_code,temperature_2m_max,temperature_2m_min,sunrise,sunset,uv_index_max,precipitation_sum,rain_sum,snowfall_sum,precipitation_probability_max,wind_speed_10m_max,wind_gusts_10m_max,wind_direction_10m_dominant";

// ---------- Geocoding ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GeocodeResult {
    pub name: String,
    #[serde(default)]
    pub latitude: f64,
    #[serde(default)]
    pub longitude: f64,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub country_code: String,
    #[serde(default)]
    pub admin1: String,
    #[serde(default)]
    pub timezone: String,
}

#[derive(Debug, Deserialize)]
struct GeocodeResponse {
    #[serde(default)]
    results: Option<Vec<GeocodeResult>>,
}

/// Search for places by name. Returns up to `count` matches, best first.
pub async fn geocode(
    client: &reqwest::Client,
    query: &str,
    count: u8,
) -> Result<Vec<GeocodeResult>, String> {
    let resp = client
        .get(GEOCODE_URL)
        .query(&[
            ("name", query),
            ("count", &count.to_string()),
            ("language", "en"),
            ("format", "json"),
        ])
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .send()
        .await
        .map_err(|e| format!("Geocoding failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(status_error("Open-Meteo geocoding", resp.status()));
    }
    let body: GeocodeResponse = resp.json().await.map_err(|e| format!("Geocoding decode failed: {e}"))?;
    Ok(body.results.unwrap_or_default())
}

// ---------- Raw API shapes ----------

#[derive(Debug, Clone, Deserialize)]
pub struct RawForecast {
    #[serde(default)]
    pub latitude: f64,
    #[serde(default)]
    pub longitude: f64,
    #[serde(default)]
    pub utc_offset_seconds: i64,
    #[serde(default)]
    pub timezone: String,
    #[serde(default)]
    pub timezone_abbreviation: String,
    pub current: RawCurrent,
    pub hourly: RawHourly,
    pub daily: RawDaily,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawCurrent {
    pub time: String,
    #[serde(default)]
    pub temperature_2m: Option<f64>,
    #[serde(default)]
    pub relative_humidity_2m: Option<f64>,
    #[serde(default)]
    pub apparent_temperature: Option<f64>,
    #[serde(default)]
    pub is_day: Option<i64>,
    #[serde(default)]
    pub precipitation: Option<f64>,
    #[serde(default)]
    pub rain: Option<f64>,
    #[serde(default)]
    pub snowfall: Option<f64>,
    #[serde(default)]
    pub weather_code: Option<i64>,
    #[serde(default)]
    pub cloud_cover: Option<f64>,
    #[serde(default)]
    pub pressure_msl: Option<f64>,
    #[serde(default)]
    pub wind_speed_10m: Option<f64>,
    #[serde(default)]
    pub wind_direction_10m: Option<f64>,
    #[serde(default)]
    pub wind_gusts_10m: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RawHourly {
    #[serde(default)]
    pub time: Vec<String>,
    #[serde(default)]
    pub temperature_2m: Vec<Option<f64>>,
    #[serde(default)]
    pub apparent_temperature: Vec<Option<f64>>,
    #[serde(default)]
    pub precipitation_probability: Vec<Option<f64>>,
    #[serde(default)]
    pub precipitation: Vec<Option<f64>>,
    #[serde(default)]
    pub rain: Vec<Option<f64>>,
    #[serde(default)]
    pub snowfall: Vec<Option<f64>>,
    #[serde(default)]
    pub weather_code: Vec<Option<i64>>,
    #[serde(default)]
    pub cloud_cover: Vec<Option<f64>>,
    #[serde(default)]
    pub visibility: Vec<Option<f64>>,
    #[serde(default)]
    pub wind_speed_10m: Vec<Option<f64>>,
    #[serde(default)]
    pub wind_gusts_10m: Vec<Option<f64>>,
    #[serde(default)]
    pub wind_direction_10m: Vec<Option<f64>>,
    #[serde(default)]
    pub uv_index: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RawDaily {
    #[serde(default)]
    pub time: Vec<String>,
    #[serde(default)]
    pub weather_code: Vec<Option<i64>>,
    #[serde(default)]
    pub temperature_2m_max: Vec<Option<f64>>,
    #[serde(default)]
    pub temperature_2m_min: Vec<Option<f64>>,
    #[serde(default)]
    pub sunrise: Vec<Option<String>>,
    #[serde(default)]
    pub sunset: Vec<Option<String>>,
    #[serde(default)]
    pub uv_index_max: Vec<Option<f64>>,
    #[serde(default)]
    pub precipitation_sum: Vec<Option<f64>>,
    #[serde(default)]
    pub rain_sum: Vec<Option<f64>>,
    #[serde(default)]
    pub snowfall_sum: Vec<Option<f64>>,
    #[serde(default)]
    pub precipitation_probability_max: Vec<Option<f64>>,
    #[serde(default)]
    pub wind_speed_10m_max: Vec<Option<f64>>,
    #[serde(default)]
    pub wind_gusts_10m_max: Vec<Option<f64>>,
    #[serde(default)]
    pub wind_direction_10m_dominant: Vec<Option<f64>>,
}

// ---------- Domain shapes ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CurrentWeather {
    /// Local time at the location (no timezone attached; `utc_offset_seconds` gives the offset).
    pub time: NaiveDateTime,
    pub temp_c: f64,
    pub feels_c: f64,
    pub humidity: Option<f64>,
    pub is_day: bool,
    pub precip_mm: f64,
    pub rain_mm: f64,
    pub snow_cm: f64,
    pub code: i64,
    pub cloud_pct: Option<f64>,
    pub pressure_hpa: Option<f64>,
    pub wind_kmh: f64,
    pub wind_dir_deg: f64,
    pub gust_kmh: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HourSlot {
    pub time: NaiveDateTime,
    pub temp_c: f64,
    pub feels_c: f64,
    pub precip_prob: Option<f64>,
    pub precip_mm: f64,
    pub rain_mm: f64,
    pub snow_cm: f64,
    pub code: i64,
    pub cloud_pct: Option<f64>,
    pub visibility_m: Option<f64>,
    pub wind_kmh: f64,
    pub wind_dir_deg: f64,
    pub gust_kmh: Option<f64>,
    pub uv: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DaySlot {
    pub date: NaiveDate,
    pub code: i64,
    pub tmax_c: f64,
    pub tmin_c: f64,
    pub sunrise: String,
    pub sunset: String,
    pub uv_max: Option<f64>,
    pub precip_sum_mm: f64,
    pub rain_sum_mm: f64,
    pub snow_sum_cm: f64,
    pub precip_prob_max: Option<f64>,
    pub wind_max_kmh: f64,
    pub gust_max_kmh: Option<f64>,
    pub wind_dir_dom: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherData {
    pub latitude: f64,
    pub longitude: f64,
    pub timezone: String,
    pub timezone_abbreviation: String,
    pub utc_offset_seconds: i64,
    pub current: CurrentWeather,
    pub hourly: Vec<HourSlot>,
    pub daily: Vec<DaySlot>,
    /// Station, city page or model grid name for the provenance view.
    #[serde(default)]
    pub origin: String,
    /// Index in `hourly` of the first hour at or after the current observation time.
    pub now_idx: usize,
    /// Unix time when this data was fetched (set by the caller).
    pub fetched_at: i64,
}

impl WeatherData {
    /// Unix timestamp of the current observation (local time minus offset).
    pub fn now_unix(&self) -> i64 {
        self.current.time.and_utc().timestamp() - self.utc_offset_seconds
    }

    /// Unix timestamp for a local naive time at this location.
    pub fn local_to_unix(&self, local: NaiveDateTime) -> i64 {
        local.and_utc().timestamp() - self.utc_offset_seconds
    }

    /// Local naive time for a unix timestamp.
    pub fn unix_to_local(&self, unix: i64) -> NaiveDateTime {
        chrono::DateTime::from_timestamp(unix + self.utc_offset_seconds, 0)
            .map(|d| d.naive_utc())
            .unwrap_or_else(|| self.current.time)
    }

    pub fn fmt_local_hhmm(&self, unix: i64) -> String {
        self.unix_to_local(unix).format("%H:%M").to_string()
    }

    /// Next `n` hourly slots starting at the current hour.
    pub fn next_hours(&self, n: usize) -> &[HourSlot] {
        let start = self.now_idx.min(self.hourly.len());
        let end = (start + n).min(self.hourly.len());
        &self.hourly[start..end]
    }

    /// The `n` hourly slots before the current hour (most recent last).
    pub fn past_hours(&self, n: usize) -> &[HourSlot] {
        let end = self.now_idx.min(self.hourly.len());
        let start = end.saturating_sub(n);
        &self.hourly[start..end]
    }

    /// Daily entries from the current local date onward.
    pub fn upcoming_days(&self) -> Vec<&DaySlot> {
        let today = self.current.time.date();
        self.daily.iter().filter(|d| d.date >= today).collect()
    }

    /// Today's daily entry, if present.
    pub fn today(&self) -> Option<&DaySlot> {
        let today = self.current.time.date();
        self.daily.iter().find(|d| d.date == today)
    }
}

// ---------- Parsing ----------

fn parse_local(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
        .ok()
}

fn get<'a>(v: &'a [Option<f64>], i: usize) -> Option<f64> {
    v.get(i).copied().flatten()
}

fn get_i(v: &[Option<i64>], i: usize) -> Option<i64> {
    v.get(i).copied().flatten()
}

/// Convert a raw Open-Meteo response into the app's domain model.
pub fn parse_forecast(raw: &RawForecast, fetched_at: i64) -> Result<WeatherData, String> {
    let cur_time = parse_local(&raw.current.time)
        .ok_or_else(|| format!("Bad current time from Open-Meteo: {}", raw.current.time))?;
    let c = &raw.current;
    let current = CurrentWeather {
        time: cur_time,
        temp_c: c.temperature_2m.unwrap_or(f64::NAN),
        feels_c: c.apparent_temperature.unwrap_or_else(|| c.temperature_2m.unwrap_or(f64::NAN)),
        humidity: c.relative_humidity_2m,
        is_day: c.is_day.unwrap_or(1) != 0,
        precip_mm: c.precipitation.unwrap_or(0.0),
        rain_mm: c.rain.unwrap_or(0.0),
        snow_cm: c.snowfall.unwrap_or(0.0),
        code: c.weather_code.unwrap_or(-1),
        cloud_pct: c.cloud_cover,
        pressure_hpa: c.pressure_msl,
        wind_kmh: c.wind_speed_10m.unwrap_or(0.0),
        wind_dir_deg: c.wind_direction_10m.unwrap_or(0.0),
        gust_kmh: c.wind_gusts_10m,
    };

    let h = &raw.hourly;
    let mut hourly = Vec::with_capacity(h.time.len());
    for (i, ts) in h.time.iter().enumerate() {
        let Some(time) = parse_local(ts) else { continue };
        hourly.push(HourSlot {
            time,
            temp_c: get(&h.temperature_2m, i).unwrap_or(f64::NAN),
            feels_c: get(&h.apparent_temperature, i).unwrap_or(f64::NAN),
            precip_prob: get(&h.precipitation_probability, i),
            precip_mm: get(&h.precipitation, i).unwrap_or(0.0),
            rain_mm: get(&h.rain, i).unwrap_or(0.0),
            snow_cm: get(&h.snowfall, i).unwrap_or(0.0),
            code: get_i(&h.weather_code, i).unwrap_or(-1),
            cloud_pct: get(&h.cloud_cover, i),
            visibility_m: get(&h.visibility, i),
            wind_kmh: get(&h.wind_speed_10m, i).unwrap_or(0.0),
            wind_dir_deg: get(&h.wind_direction_10m, i).unwrap_or(0.0),
            gust_kmh: get(&h.wind_gusts_10m, i),
            uv: get(&h.uv_index, i),
        });
    }
    if hourly.is_empty() {
        return Err("Open-Meteo returned no hourly data".into());
    }

    let d = &raw.daily;
    let mut daily = Vec::with_capacity(d.time.len());
    for (i, ds) in d.time.iter().enumerate() {
        let Ok(date) = NaiveDate::parse_from_str(ds, "%Y-%m-%d") else { continue };
        daily.push(DaySlot {
            date,
            code: get_i(&d.weather_code, i).unwrap_or(-1),
            tmax_c: get(&d.temperature_2m_max, i).unwrap_or(f64::NAN),
            tmin_c: get(&d.temperature_2m_min, i).unwrap_or(f64::NAN),
            sunrise: d.sunrise.get(i).cloned().flatten().unwrap_or_default(),
            sunset: d.sunset.get(i).cloned().flatten().unwrap_or_default(),
            uv_max: get(&d.uv_index_max, i),
            precip_sum_mm: get(&d.precipitation_sum, i).unwrap_or(0.0),
            rain_sum_mm: get(&d.rain_sum, i).unwrap_or(0.0),
            snow_sum_cm: get(&d.snowfall_sum, i).unwrap_or(0.0),
            precip_prob_max: get(&d.precipitation_probability_max, i),
            wind_max_kmh: get(&d.wind_speed_10m_max, i).unwrap_or(0.0),
            gust_max_kmh: get(&d.wind_gusts_10m_max, i),
            wind_dir_dom: get(&d.wind_direction_10m_dominant, i),
        });
    }

    // First hour >= current observation hour.
    let cur_hour = cur_time
        .date()
        .and_hms_opt(cur_time.time().format("%H").to_string().parse().unwrap_or(0), 0, 0);
    let now_idx = match cur_hour {
        Some(h0) => hourly.iter().position(|s| s.time >= h0).unwrap_or(hourly.len()),
        None => hourly.iter().position(|s| s.time >= cur_time).unwrap_or(hourly.len()),
    };

    Ok(WeatherData {
        latitude: raw.latitude,
        longitude: raw.longitude,
        timezone: raw.timezone.clone(),
        timezone_abbreviation: raw.timezone_abbreviation.clone(),
        utc_offset_seconds: raw.utc_offset_seconds,
        current,
        hourly,
        daily,
        origin: format!("model grid {:.2}, {:.2}", raw.latitude, raw.longitude),
        now_idx,
        fetched_at,
    })
}

/// Fetch the forecast for a point.
pub async fn fetch_forecast(
    client: &reqwest::Client,
    latitude: f64,
    longitude: f64,
    fetched_at: i64,
) -> Result<WeatherData, String> {
    let resp = client
        .get(FORECAST_URL)
        .query(&[
            ("latitude", format!("{latitude:.4}")),
            ("longitude", format!("{longitude:.4}")),
            ("timezone", "auto".to_string()),
            ("forecast_days", "7".to_string()),
            ("past_days", "1".to_string()),
            ("current", CURRENT_FIELDS.to_string()),
            ("hourly", HOURLY_FIELDS.to_string()),
            ("daily", DAILY_FIELDS.to_string()),
        ])
        .send()
        .await
        .map_err(|e| format!("Open-Meteo forecast failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(status_error("Open-Meteo", resp.status()));
    }
    let raw: RawForecast = resp.json().await.map_err(|e| format!("Open-Meteo decode failed: {e}"))?;
    parse_forecast(&raw, fetched_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> WeatherData {
        let text = include_str!("../../tests/fixtures/open_meteo_forecast.json");
        let raw: RawForecast = serde_json::from_str(text).unwrap();
        parse_forecast(&raw, 1_700_000_000).unwrap()
    }

    #[test]
    fn parses_forecast_fixture() {
        let w = fixture();
        assert_eq!(w.timezone, "America/Winnipeg");
        assert_eq!(w.utc_offset_seconds, -5 * 3600);
        assert_eq!(w.current.code, 1);
        assert!((w.current.temp_c + 12.3).abs() < 1e-6);
        assert!(w.current.feels_c < w.current.temp_c);
        assert_eq!(w.hourly.len(), 192);
        assert_eq!(w.daily.len(), 8);
        assert_eq!(w.daily[1].date, NaiveDate::from_ymd_opt(2026, 12, 24).unwrap());
    }

    #[test]
    fn now_index_points_at_current_hour() {
        let w = fixture();
        assert_eq!(w.hourly[w.now_idx].time.format("%Y-%m-%d %H:%M").to_string(), "2026-12-24 06:00");
        assert_eq!(w.next_hours(12).len(), 12);
        assert_eq!(w.next_hours(12)[0].time, w.current.time);
        assert_eq!(w.past_hours(3).len(), 3);
        assert!(w.past_hours(3).last().unwrap().time < w.current.time);
    }

    #[test]
    fn upcoming_days_skips_past_day() {
        let w = fixture();
        let days = w.upcoming_days();
        assert_eq!(days.len(), 7);
        assert_eq!(days[0].date, w.current.time.date());
        assert_eq!(w.today().unwrap().date, w.current.time.date());
    }

    #[test]
    fn local_and_unix_time_round_trip() {
        let w = fixture();
        // 2026-12-24 06:00 local at UTC-5 is 11:00 UTC.
        let expect = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(11, 0, 0).unwrap().and_utc().timestamp();
        assert_eq!(w.now_unix(), expect);
        assert_eq!(w.fmt_local_hhmm(expect), "06:00");
        assert_eq!(w.local_to_unix(w.current.time), expect);
    }

    #[test]
    fn missing_optional_fields_do_not_fail() {
        let raw: RawForecast = serde_json::from_str(
            r#"{"current":{"time":"2026-01-01T00:00","temperature_2m":-5},
                "hourly":{"time":["2026-01-01T00:00"],"temperature_2m":[-5]},
                "daily":{"time":["2026-01-01"],"temperature_2m_max":[-2],"temperature_2m_min":[-8]}}"#,
        )
        .unwrap();
        let w = parse_forecast(&raw, 0).unwrap();
        assert_eq!(w.current.temp_c, -5.0);
        assert_eq!(w.current.feels_c, -5.0);
        assert_eq!(w.hourly[0].precip_mm, 0.0);
        assert_eq!(w.daily[0].tmin_c, -8.0);
    }

    #[test]
    fn parses_geocoding_fixture() {
        let text = include_str!("../../tests/fixtures/geocoding.json");
        let body: GeocodeResponse = serde_json::from_str(text).unwrap();
        let results = body.results.unwrap();
        assert_eq!(results[0].name, "Winnipeg");
        assert_eq!(results[0].country_code, "CA");
        assert_eq!(results[0].admin1, "Manitoba");
        assert_eq!(results[0].timezone, "America/Winnipeg");
        assert!((results[0].latitude - 49.8844).abs() < 0.01);
    }
}
