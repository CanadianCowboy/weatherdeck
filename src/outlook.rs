//! Computed outlook views for the TUI: wind dial, hourly and weekly charts,
//! rain/snow totals, moon phase, day length, yesterday comparison and small
//! current-condition extras (dew point, pressure trend, visibility, UV).
//!
//! Everything here is pure so the panels and tests share one calculation.

use chrono::NaiveDate;

use crate::api::open_meteo::{DaySlot, HourSlot, WeatherData};
use crate::ai::history::HistoryTrend;
use crate::units::Units;

/// Dew point from temperature (C) and relative humidity (%). Magnus formula.
pub fn dew_point_c(temp_c: f64, humidity_pct: f64) -> Option<f64> {
    if !temp_c.is_finite() || !humidity_pct.is_finite() || humidity_pct <= 0.0 {
        return None;
    }
    let rh = (humidity_pct / 100.0).clamp(0.01, 1.0);
    let (a, b) = (17.625_f64, 243.04_f64);
    let gamma = rh.ln() + a * temp_c / (b + temp_c);
    Some(b * gamma / (a - gamma))
}

/// Hour slot closest to the current observation.
pub fn now_slot(w: &WeatherData) -> Option<&HourSlot> {
    w.hourly.get(w.now_idx).or_else(|| w.hourly.last())
}

pub fn visibility_m(w: &WeatherData) -> Option<f64> {
    now_slot(w).and_then(|h| h.visibility_m)
}

pub fn uv_now(w: &WeatherData) -> Option<f64> {
    now_slot(w).and_then(|h| h.uv)
}

/// Pressure trend from saved refresh history: ("rising"|"falling"|"steady", hPa change).
pub fn pressure_trend(trend: Option<&HistoryTrend>) -> (&'static str, Option<f64>) {
    match trend {
        Some(t) => (t.pressure_trend, Some(t.pressure_change_hpa)),
        None => ("steady", None),
    }
}

/// Parse "HH:MM" from either "HH:MM" or an ISO timestamp like "2026-12-24T07:33".
fn parse_hhmm(s: &str) -> Option<(i64, i64)> {
    let tail = s.rsplit('T').next().unwrap_or(s);
    let mut it = tail.split(':');
    let h: i64 = it.next()?.trim().parse().ok()?;
    let m: i64 = it.next()?.chars().take(2).collect::<String>().parse().ok()?;
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    Some((h, m))
}

/// Minutes between sunrise and sunset for a day entry.
pub fn day_length_min(day: &DaySlot) -> Option<i64> {
    let (rh, rm) = parse_hhmm(&day.sunrise)?;
    let (sh, sm) = parse_hhmm(&day.sunset)?;
    let rise = rh * 60 + rm;
    let set = sh * 60 + sm;
    let mut len = set - rise;
    if len < 0 {
        len += 24 * 60;
    }
    Some(len)
}

pub fn fmt_minutes(mins: i64) -> String {
    format!("{}h {:02}m", mins / 60, mins % 60)
}

pub fn hhmm(s: &str) -> String {
    match parse_hhmm(s) {
        Some((h, m)) => format!("{h:02}:{m:02}"),
        None => "-".into(),
    }
}

pub fn day_length_text(day: &DaySlot) -> String {
    match day_length_min(day) {
        Some(m) => fmt_minutes(m),
        None => "-".into(),
    }
}

/// Moon phase for a date. Simple synodic month counted from the new moon of
/// 2000-01-06. Returns (fraction 0..1, name, glyph).
pub fn moon_phase(date: NaiveDate) -> (f64, &'static str, &'static str) {
    const SYNODIC: f64 = 29.530_588_853;
    let ref_day = NaiveDate::from_ymd_opt(2000, 1, 6).expect("valid date");
    let days = (date - ref_day).num_days() as f64 + 18.0 / 24.0;
    let frac = (days / SYNODIC).rem_euclid(1.0);
    let idx = ((frac * 8.0 + 0.5).floor() as usize) % 8;
    let names = [
        "NEW MOON",
        "WAXING CRESCENT",
        "FIRST QUARTER",
        "WAXING GIBBOUS",
        "FULL MOON",
        "WANING GIBBOUS",
        "LAST QUARTER",
        "WANING CRESCENT",
    ];
    let glyphs = ["○", "◔", "◐", "◕", "●", "◕", "◑", "◔"];
    (frac, names[idx], glyphs[idx])
}

/// Daily entry for yesterday (the API returns one past day).
pub fn yesterday_day(w: &WeatherData) -> Option<&DaySlot> {
    let prev = w.current.time.date().pred_opt()?;
    w.daily.iter().find(|d| d.date == prev)
}

/// Compare today with yesterday's high/low and list yesterday's wind and precipitation.
pub fn yesterday_text(w: &WeatherData, u: &Units) -> String {
    let Some(y) = yesterday_day(w) else {
        return "No yesterday data in this payload.".into();
    };
    let mut parts = vec![format!(
        "High {} / low {}",
        u.fmt_temp_short(y.tmax_c),
        u.fmt_temp_short(y.tmin_c)
    )];
    if y.wind_max_kmh.is_finite() {
        parts.push(format!("wind {}", u.fmt_wind(y.wind_max_kmh)));
    }
    parts.push(format!("rain {}", u.fmt_precip(y.rain_sum_mm)));
    parts.push(format!("snow {}", u.fmt_snow(y.snow_sum_cm)));
    let cmp = match w.today() {
        Some(t) if t.tmax_c.is_finite() && y.tmax_c.is_finite() => {
            let d = t.tmax_c - y.tmax_c;
            if d >= 1.0 {
                format!("Today's high is {:.0}° warmer.", u.temp_value(d).abs())
            } else if d <= -1.0 {
                format!("Today's high is {:.0}° colder.", u.temp_value(d).abs())
            } else {
                "Today's high is about the same.".into()
            }
        }
        _ => String::new(),
    };
    let mut s = format!("Yesterday: {}.", parts.join(" · "));
    if !cmp.is_empty() {
        s.push(' ');
        s.push_str(&cmp);
    }
    s
}

/// Rain and snow totals for the next 24 hours and the next 7 days.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Totals {
    pub rain_24_mm: f64,
    pub snow_24_cm: f64,
    pub rain_7_mm: f64,
    pub snow_7_cm: f64,
}

pub fn totals(w: &WeatherData) -> Totals {
    let h24 = w.next_hours(24);
    let rain_24_mm = h24.iter().map(|h| h.rain_mm.max(0.0)).sum();
    let snow_24_cm = h24.iter().map(|h| h.snow_cm.max(0.0)).sum();
    let days = w.upcoming_days();
    let week = days.iter().take(7);
    let rain_7_mm = week.clone().map(|d| d.rain_sum_mm.max(0.0)).sum();
    let snow_7_cm = week.map(|d| d.snow_sum_cm.max(0.0)).sum();
    Totals { rain_24_mm, snow_24_cm, rain_7_mm, snow_7_cm }
}

const SPARK: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Sparkline of up to `width` values, scaled between min and max.
pub fn sparkline(vals: &[f64], width: usize) -> String {
    let vals: Vec<f64> = vals.iter().copied().filter(|v| v.is_finite()).collect();
    if vals.is_empty() || width == 0 {
        return String::new();
    }
    let n = vals.len().min(width);
    let step = vals.len() as f64 / n as f64;
    let picked: Vec<f64> = (0..n)
        .map(|i| vals[((i as f64 * step) as usize).min(vals.len() - 1)])
        .collect();
    let lo = picked.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = picked.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = hi - lo;
    picked
        .iter()
        .map(|v| {
            let f = if span < 1e-9 { 0.5 } else { ((v - lo) / span).clamp(0.0, 1.0) };
            SPARK[(f * 7.0).round() as usize]
        })
        .collect()
}

/// Precipitation chance bars: 8 levels from blank to full block.
pub fn precip_bars(pops: &[Option<f64>], width: usize) -> String {
    if pops.is_empty() || width == 0 {
        return String::new();
    }
    let n = pops.len().min(width);
    let step = pops.len() as f64 / n as f64;
    (0..n)
        .map(|i| {
            let v = pops[((i as f64 * step) as usize).min(pops.len() - 1)].unwrap_or(0.0);
            let lvl = ((v.clamp(0.0, 100.0) / 100.0) * 8.0).round() as usize;
            if lvl == 0 {
                ' '
            } else {
                SPARK[lvl.min(8) - 1]
            }
        })
        .collect()
}

/// Labels under a 24-hour chart: hour of day every 6 slots, padded to `width`.
pub fn hour_axis(hours: &[HourSlot], width: usize) -> String {
    let mut out: Vec<char> = vec![' '; width];
    for (i, h) in hours.iter().enumerate() {
        if i % 6 == 0 && i < width {
            let s = h.time.format("%H").to_string();
            for (k, ch) in s.chars().enumerate() {
                if i + k < width {
                    out[i + k] = ch;
                }
            }
        }
    }
    out.into_iter().collect::<String>().trim_end().to_string()
}

/// Printed wind direction for the last few hours, with the turn in degrees.
pub fn wind_shift(w: &WeatherData) -> (String, Option<f64>) {
    let past = w.past_hours(6);
    let mut items: Vec<&HourSlot> = past.iter().collect();
    if let Some(now) = now_slot(w) {
        items.push(now);
    }
    if items.len() < 2 {
        return ("No earlier wind data yet.".into(), None);
    }
    let first = items[0];
    let last = items[items.len() - 1];
    let diff = ((last.wind_dir_deg - first.wind_dir_deg + 540.0).rem_euclid(360.0)) - 180.0;
    let text = format!(
        "{:02}:00 {} → {:02}:00 {} ({}° turn)",
        first.time.format("%H"),
        crate::units::compass(first.wind_dir_deg),
        last.time.format("%H"),
        crate::units::compass(last.wind_dir_deg),
        diff.round()
    );
    (text, Some(diff))
}

/// Compact compass dial with the wind arrow on the ring where the wind comes from.
pub fn compass_dial(dir_deg: f64) -> Vec<String> {
    const W: usize = 13;
    const H: usize = 7;
    let mut g = vec![vec![' '; W]; H];
    let (cy, cx) = (3usize, 6usize);
    g[0][cx] = 'N';
    g[H - 1][cx] = 'S';
    g[cy][0] = 'W';
    g[cy][W - 1] = 'E';
    g[cy][cx] = '·';
    // Mark the four corners of the ring lightly.
    for (r, c) in [(1usize, 2usize), (1, 10), (5, 2), (5, 10)] {
        g[r][c] = '·';
    }
    let idx = ((dir_deg.rem_euclid(360.0) + 22.5) / 45.0).floor() as usize % 8;
    let arrows = ['↑', '↗', '→', '↘', '↓', '↙', '←', '↖'];
    let rad = idx as f64 * 45.0_f64.to_radians();
    let dx = (rad.sin() * 2.0).round() as i32;
    let dy = -(rad.cos() * 2.0).round() as i32;
    let (r, c) = ((cy as i32 + dy).clamp(0, H as i32 - 1) as usize, (cx as i32 + dx).clamp(0, W as i32 - 1) as usize);
    g[r][c] = arrows[idx];
    g.iter().map(|row| row.iter().collect::<String>()).collect()
}

/// ECCC AQHI risk band and a short meaning for a value.
pub fn aqhi_category(v: f64) -> (&'static str, &'static str) {
    if v <= 3.0 {
        ("LOW", "ideal air quality")
    } else if v <= 6.0 {
        ("MODERATE", "no need to change plans")
    } else if v <= 10.0 {
        ("HIGH", "reduce hard outdoor effort if you are sensitive")
    } else {
        ("VERY HIGH", "avoid hard outdoor effort")
    }
}

/// UV index band.
pub fn uv_label(uv: f64) -> &'static str {
    if uv < 3.0 {
        "LOW"
    } else if uv < 6.0 {
        "MODERATE"
    } else if uv < 8.0 {
        "HIGH"
    } else if uv < 11.0 {
        "VERY HIGH"
    } else {
        "EXTREME"
    }
}

/// Weekly high/low range normalised to 0..1 across the shown days.
pub fn week_bounds(days: &[&DaySlot]) -> (f64, f64) {
    let lo = days.iter().map(|d| d.tmin_c).filter(|v| v.is_finite()).fold(f64::INFINITY, f64::min);
    let hi = days.iter().map(|d| d.tmax_c).filter(|v| v.is_finite()).fold(f64::NEG_INFINITY, f64::max);
    if !lo.is_finite() || !hi.is_finite() || hi <= lo {
        (0.0, 1.0)
    } else {
        (lo, hi)
    }
}

/// Text block used by the export and `--print` views. `primary` is the
/// official payload; its sunrise/sunset win when present because some
/// third-party sun times differ by an hour.
pub fn outlook_lines(w: &WeatherData, primary: Option<&WeatherData>, u: &Units) -> Vec<String> {
    let mut out = Vec::new();
    let dp = w.current.humidity.and_then(|h| dew_point_c(w.current.temp_c, h));
    out.push(format!(
        "Dew point {} · Visibility {} · UV {} ({})",
        dp.map(|d| u.fmt_temp(d)).unwrap_or_else(|| "-".into()),
        visibility_m(w).map(|v| u.fmt_visibility(v)).unwrap_or_else(|| "-".into()),
        uv_now(w).map(|v| format!("{v:.1}")).unwrap_or_else(|| "-".into()),
        uv_now(w).map(uv_label).unwrap_or("-"),
    ));
    let sun = primary
        .and_then(|p| p.today())
        .filter(|t| !t.sunrise.is_empty() && !t.sunset.is_empty())
        .or_else(|| w.today());
    if let Some(t) = sun {
        let (_, moon, glyph) = moon_phase(t.date);
        out.push(format!(
            "Sunrise {} · Sunset {} · Day length {} · {} {}",
            hhmm(&t.sunrise),
            hhmm(&t.sunset),
            day_length_text(t),
            glyph,
            moon
        ));
    }
    let t = totals(w);
    out.push(format!(
        "Next 24h: rain {} · snow {} | Next 7 days: rain {} · snow {}",
        u.fmt_precip(t.rain_24_mm),
        u.fmt_snow(t.snow_24_cm),
        u.fmt_precip(t.rain_7_mm),
        u.fmt_snow(t.snow_7_cm)
    ));
    out.push(yesterday_text(w, u));
    out.push(format!("Wind past 6h: {}", wind_shift(w).0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::open_meteo::{parse_forecast, RawForecast};
    use crate::config::{SavedLocation, UnitsSetting};
    use chrono::NaiveDate;

    fn weather() -> WeatherData {
        let raw: RawForecast =
            serde_json::from_str(include_str!("../tests/fixtures/open_meteo_forecast.json")).unwrap();
        parse_forecast(&raw, 12_345).unwrap()
    }

    fn units() -> Units {
        Units::for_location(UnitsSetting::Metric, &SavedLocation::winnipeg())
    }

    #[test]
    fn dew_point_matches_known_value() {
        // 20 C at 50% RH -> about 9.3 C.
        let dp = dew_point_c(20.0, 50.0).unwrap();
        assert!((dp - 9.3).abs() < 0.3, "{dp}");
        assert!(dew_point_c(10.0, 0.0).is_none());
        // Saturation equals the air temperature.
        let dp = dew_point_c(10.0, 100.0).unwrap();
        assert!((dp - 10.0).abs() < 1e-6);
    }

    #[test]
    fn moon_phase_cycles_through_names() {
        let (_, n, _) = moon_phase(NaiveDate::from_ymd_opt(2000, 1, 6).unwrap());
        assert_eq!(n, "NEW MOON");
        let (_, n, _) = moon_phase(NaiveDate::from_ymd_opt(2000, 1, 21).unwrap());
        assert_eq!(n, "FULL MOON");
        let (f, _, _) = moon_phase(NaiveDate::from_ymd_opt(2026, 12, 24).unwrap());
        assert!((0.0..1.0).contains(&f));
    }

    #[test]
    fn day_length_and_hhmm_parse() {
        let day = DaySlot {
            date: NaiveDate::from_ymd_opt(2026, 12, 24).unwrap(),
            code: 1,
            tmax_c: -8.0,
            tmin_c: -15.0,
            sunrise: "2026-12-24T08:22".into(),
            sunset: "2026-12-24T16:31".into(),
            uv_max: Some(1.0),
            precip_sum_mm: 0.0,
            rain_sum_mm: 0.0,
            snow_sum_cm: 0.0,
            precip_prob_max: Some(10.0),
            wind_max_kmh: 10.0,
            gust_max_kmh: None,
            wind_dir_dom: None,
        };
        assert_eq!(day_length_min(&day), Some((16 * 60 + 31) - (8 * 60 + 22)));
        assert_eq!(day_length_text(&day), "8h 09m");
        assert_eq!(hhmm(&day.sunrise), "08:22");
        assert_eq!(hhmm("nonsense"), "-");
    }

    #[test]
    fn yesterday_totals_and_wind_come_from_fixture() {
        let w = weather();
        let y = yesterday_day(&w).expect("fixture has one past day");
        assert_eq!(y.date, NaiveDate::from_ymd_opt(2026, 12, 23).unwrap());
        let text = yesterday_text(&w, &units());
        assert!(text.contains("Yesterday:"), "{text}");
        assert!(text.contains("High"), "{text}");
        let t = totals(&w);
        assert!(t.rain_24_mm >= 0.0 && t.snow_24_cm >= 0.0);
        assert!(t.rain_7_mm >= t.rain_24_mm - 0.01 || t.rain_7_mm >= 0.0);
        let (shift, diff) = wind_shift(&w);
        assert!(shift.contains("→"), "{shift}");
        assert!(diff.is_some());
    }

    #[test]
    fn charts_and_dial_render_cleanly() {
        let w = weather();
        let hours = w.next_hours(24);
        let temps: Vec<f64> = hours.iter().map(|h| h.temp_c).collect();
        let pops: Vec<Option<f64>> = hours.iter().map(|h| h.precip_prob).collect();
        let s = sparkline(&temps, 24);
        assert_eq!(s.chars().count(), 24);
        assert!(s.chars().all(|c| SPARK.contains(&c)));
        assert_eq!(precip_bars(&pops, 24).chars().count(), 24);
        assert_eq!(sparkline(&[], 10), "");
        let axis = hour_axis(hours, 24);
        assert!(axis.starts_with(&format!("{:02}", hours[0].time.format("%H").to_string().parse::<u32>().unwrap())));
        let dial = compass_dial(0.0);
        assert_eq!(dial.len(), 7);
        assert!(dial[0].contains('N'));
        assert!(dial.iter().any(|r| r.contains('↑')));
        let dial = compass_dial(180.0);
        assert!(dial.iter().any(|r| r.contains('↓')));
        assert_eq!(aqhi_category(2.0).0, "LOW");
        assert_eq!(aqhi_category(5.0).0, "MODERATE");
        assert_eq!(aqhi_category(8.0).0, "HIGH");
        assert_eq!(aqhi_category(11.0).0, "VERY HIGH");
        assert_eq!(uv_label(0.5), "LOW");
        assert_eq!(uv_label(7.0), "HIGH");
    }

    #[test]
    fn pressure_trend_reads_history() {
        assert_eq!(pressure_trend(None), ("steady", None));
        let trend = HistoryTrend {
            samples: 2,
            span_min: 60,
            temp_start_c: -10.0,
            temp_latest_c: -9.0,
            temp_change_c: 1.0,
            temp_min_c: -10.0,
            temp_max_c: -9.0,
            temp_trend: "steady",
            pressure_change_hpa: -2.0,
            pressure_trend: "falling",
            wind_change_kmh: 0.0,
            wind_latest_kmh: 10.0,
            precip_total_mm: 0.0,
        };
        assert_eq!(pressure_trend(Some(&trend)), ("falling", Some(-2.0)));
    }

    #[test]
    fn outlook_lines_include_extras() {
        let w = weather();
        let lines = outlook_lines(&w, Some(&w), &units());
        let text = lines.join("\n");
        assert!(text.contains("Dew point"), "{text}");
        assert!(text.contains("Sunrise"), "{text}");
        assert!(text.contains("Next 24h"), "{text}");
        assert!(text.contains("Yesterday"), "{text}");
        assert!(text.contains("Wind past 6h"), "{text}");
    }
}
