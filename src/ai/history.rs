//! Cached refresh history per location. Every weather refresh records one
//! compact sample; the rules use the saved samples to describe what changed
//! since the last refresh and to detect trends over time.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::api::open_meteo::WeatherData;

/// Maximum samples kept per location (oldest dropped first).
pub const MAX_SAMPLES: usize = 48;

/// One observed snapshot from a refresh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub at_unix: i64,
    pub temp_c: f64,
    pub feels_c: f64,
    pub wind_kmh: f64,
    pub gust_kmh: f64,
    pub precip_mm: f64,
    pub pressure_hpa: f64,
    pub humidity_pct: f64,
    pub cloud_pct: f64,
    pub code: i64,
}

impl Sample {
    /// Build a sample from the current conditions of a weather payload.
    pub fn from_weather(w: &WeatherData, at_unix: i64) -> Self {
        let c = &w.current;
        Sample {
            at_unix,
            temp_c: c.temp_c,
            feels_c: c.feels_c,
            wind_kmh: c.wind_kmh,
            gust_kmh: c.gust_kmh.unwrap_or(0.0),
            precip_mm: c.precip_mm,
            pressure_hpa: c.pressure_hpa.unwrap_or(f64::NAN),
            humidity_pct: c.humidity.unwrap_or(f64::NAN),
            cloud_pct: c.cloud_pct.unwrap_or(f64::NAN),
            code: c.code,
        }
    }
}

/// Refresh samples keyed by location key (`name|lat|lon`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub locations: BTreeMap<String, Vec<Sample>>,
}

/// Trend computed from the saved samples of one location.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryTrend {
    pub samples: usize,
    pub span_min: i64,
    pub temp_start_c: f64,
    pub temp_latest_c: f64,
    pub temp_change_c: f64,
    pub temp_min_c: f64,
    pub temp_max_c: f64,
    /// rising | falling | steady
    pub temp_trend: &'static str,
    pub pressure_change_hpa: f64,
    /// rising | falling | steady
    pub pressure_trend: &'static str,
    pub wind_change_kmh: f64,
    pub wind_latest_kmh: f64,
    pub precip_total_mm: f64,
}

impl History {
    /// Save a sample. A sample for the same timestamp replaces the old one;
    /// samples older than the newest `MAX_SAMPLES` are dropped.
    pub fn record(&mut self, loc_key: &str, sample: Sample) {
        let list = self.locations.entry(loc_key.to_string()).or_default();
        if let Some(existing) = list.iter_mut().find(|s| s.at_unix == sample.at_unix) {
            *existing = sample;
        } else {
            list.push(sample);
        }
        list.sort_by_key(|s| s.at_unix);
        if list.len() > MAX_SAMPLES {
            let drop_n = list.len() - MAX_SAMPLES;
            list.drain(0..drop_n);
        }
    }

    pub fn samples(&self, loc_key: &str) -> &[Sample] {
        self.locations.get(loc_key).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn last(&self, loc_key: &str) -> Option<&Sample> {
        self.samples(loc_key).last()
    }

    /// Trend from the oldest to the newest saved sample. Needs at least two
    /// samples that are at least one minute apart.
    pub fn trend(&self, loc_key: &str) -> Option<HistoryTrend> {
        let s = self.samples(loc_key);
        if s.len() < 2 {
            return None;
        }
        let first = s.first()?;
        let last = s.last()?;
        let span_min = (last.at_unix - first.at_unix) / 60;
        if span_min < 1 {
            return None;
        }
        let temp_change = last.temp_c - first.temp_c;
        let temp_trend = if temp_change >= 1.5 {
            "rising"
        } else if temp_change <= -1.5 {
            "falling"
        } else {
            "steady"
        };
        let dp = last.pressure_hpa - first.pressure_hpa;
        let pressure_trend = if dp >= 0.8 {
            "rising"
        } else if dp <= -0.8 {
            "falling"
        } else {
            "steady"
        };
        let temps: Vec<f64> = s.iter().map(|x| x.temp_c).filter(|t| t.is_finite()).collect();
        let temp_min = temps.iter().copied().fold(f64::INFINITY, f64::min);
        let temp_max = temps.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let precip_total: f64 = s.iter().skip(1).map(|x| x.precip_mm.max(0.0)).sum();
        Some(HistoryTrend {
            samples: s.len(),
            span_min,
            temp_start_c: first.temp_c,
            temp_latest_c: last.temp_c,
            temp_change_c: temp_change,
            temp_min_c: temp_min,
            temp_max_c: temp_max,
            temp_trend,
            pressure_change_hpa: dp,
            pressure_trend,
            wind_change_kmh: last.wind_kmh - first.wind_kmh,
            wind_latest_kmh: last.wind_kmh,
            precip_total_mm: precip_total,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::open_meteo::{parse_forecast, RawForecast};

    fn sample(at: i64, temp: f64) -> Sample {
        Sample {
            at_unix: at,
            temp_c: temp,
            feels_c: temp - 2.0,
            wind_kmh: 10.0,
            gust_kmh: 15.0,
            precip_mm: 0.0,
            pressure_hpa: 1015.0,
            humidity_pct: 70.0,
            cloud_pct: 40.0,
            code: 1,
        }
    }

    #[test]
    fn record_dedupes_sorts_and_caps_samples() {
        let mut h = History::default();
        h.record("a", sample(2000, -10.0));
        h.record("a", sample(1000, -12.0));
        h.record("a", sample(2000, -9.0)); // replaces the 2000 sample
        let s = h.samples("a");
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].at_unix, 1000);
        assert_eq!(s[1].temp_c, -9.0);
        for i in 0..(MAX_SAMPLES + 10) {
            h.record("a", sample(10_000 + i as i64 * 60, -5.0));
        }
        assert_eq!(h.samples("a").len(), MAX_SAMPLES);
        assert_eq!(h.samples("a").last().unwrap().at_unix, 10_000 + (MAX_SAMPLES as i64 + 9) * 60);
        assert!(h.samples("missing").is_empty());
    }

    #[test]
    fn trend_reports_direction_and_totals() {
        let mut h = History::default();
        h.record("a", sample(0, -14.0));
        let mut s2 = sample(3600, -12.0);
        s2.pressure_hpa = 1011.0;
        s2.wind_kmh = 22.0;
        s2.precip_mm = 0.8;
        h.record("a", s2);
        let mut s3 = sample(7200, -10.0);
        s3.pressure_hpa = 1009.0;
        s3.wind_kmh = 26.0;
        s3.precip_mm = 0.4;
        h.record("a", s3);
        let t = h.trend("a").unwrap();
        assert_eq!(t.samples, 3);
        assert_eq!(t.span_min, 120);
        assert_eq!(t.temp_trend, "rising");
        assert!((t.temp_change_c - 4.0).abs() < 1e-9);
        assert_eq!(t.temp_min_c, -14.0);
        assert_eq!(t.temp_max_c, -10.0);
        assert_eq!(t.pressure_trend, "falling");
        assert!((t.pressure_change_hpa + 6.0).abs() < 1e-9);
        assert!((t.wind_change_kmh - 16.0).abs() < 1e-9);
        assert!((t.precip_total_mm - 1.2).abs() < 1e-9);
        assert!(h.trend("none").is_none());
        // A single sample is not a trend yet.
        let mut one = History::default();
        one.record("b", sample(0, 1.0));
        assert!(one.trend("b").is_none());
    }

    #[test]
    fn sample_from_weather_reads_current_conditions() {
        let raw: RawForecast =
            serde_json::from_str(include_str!("../../tests/fixtures/open_meteo_forecast.json")).unwrap();
        let w = parse_forecast(&raw, 12_345).unwrap();
        let s = Sample::from_weather(&w, 500);
        assert_eq!(s.at_unix, 500);
        assert!((s.temp_c - (-12.3)).abs() < 1e-9);
        assert!(s.pressure_hpa > 900.0);
        assert!(s.wind_kmh > 0.0);
    }
}
